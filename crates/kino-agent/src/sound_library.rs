//! Built-in sound library importer, cache, and procedural sound synthesizer. The catalog,
//! `assets/sound-library.json` (the app bundle's `Resources/sound-library.json`), names each
//! sound's source: one file out of a CC0 pack (a ZIP), a whole file, or a sound kino makes in code
//! (footsteps, cloth). A source downloads on first use into `<data>/sound-library`, must match the
//! catalog's SHA-256 and is kept for next time: at most `KEPT_BYTES` there, the oldest file goes
//! first. Nothing about the project is sent, only the download of a fixed file. A sound is
//! imported once, with its credit; place_sounds reuses the record holding its credit id.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use kino_ml::catalogs::{SoundEffectEntry, SoundLibraryCatalog};
use kino_store::MediaRecord;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::AgentService;
use crate::types::AgentError;

/// The refusal when kino has no sound library (`librarySoundMedia`).
pub(crate) const NO_LIBRARY: &str = "The sound library is not available here.";
/// The downloaded sources kept in `<data>/sound-library` (the whole catalog is about 230 MB);
/// past it the least recently written file is deleted.
const KEPT_BYTES: u64 = 512 * 1024 * 1024;
/// A network error is tried again after these waits, then once with curl (`retryWaits`).
const RETRY_WAITS_MS: [u64; 2] = [1000, 3000];

/// One import at a time, so two calls never bring the same sound in twice.
static IMPORTING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

/// A library failure with the original's code (`SoundLibraryError`).
#[derive(Debug)]
pub(crate) struct LibraryError {
    pub code: &'static str,
    pub message: String,
}

fn failed(code: &'static str, message: impl Into<String>) -> LibraryError {
    LibraryError {
        code,
        message: message.into(),
    }
}

impl From<LibraryError> for AgentError {
    fn from(error: LibraryError) -> Self {
        match error.code {
            "bad_input" => AgentError::InvalidInput(error.message),
            "not_found" => AgentError::NotFound(error.message),
            _ => AgentError::Internal(error.message),
        }
    }
}

/// What a dry run would have brought into the media library: each sound once.
#[derive(Default)]
pub(crate) struct WouldImport(Mutex<Vec<String>>);

impl WouldImport {
    /// Notes a sound and gives a record that stands for it in the preview. Nothing is saved or
    /// downloaded.
    fn sound(&self, id: &str, name: &str, seconds: f64) -> Result<MediaRecord, String> {
        let said = if name == id {
            id.to_string()
        } else {
            format!("\"{name}\" ({id})")
        };
        if let Ok(mut all) = self.0.lock()
            && !all.contains(&said)
        {
            all.push(said);
        }
        serde_json::from_value(
            json!({ "id": format!("not-imported-{}", id.replace(':', "-")),
            "name": name, "mime": "audio/wav", "duration": seconds, "credit": { "id": id } }),
        )
        .map_err(|e| e.to_string())
    }

    /// The receipt's line, or none when every sound is in the library already.
    pub(crate) fn note(&self) -> Option<String> {
        let all = self.0.lock().ok()?;
        let s = if all.len() == 1 { "" } else { "s" };
        (!all.is_empty()).then(|| {
            format!(
                "the edit would import {} sound{s} into the media library: {}",
                all.len(),
                all.join(", ")
            )
        })
    }
}

/// `sfx:<id>` or `music:<id>` (`isLibraryId`).
pub(crate) fn is_library_id(value: &str) -> bool {
    split_id(value).is_some()
}

fn split_id(value: &str) -> Option<(&str, &str)> {
    let (kind, id) = value.trim().split_once(':')?;
    let fits = (kind == "sfx" || kind == "music")
        && (1..=60).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    fits.then_some((kind, id))
}

/// The catalog with the sounds kino makes itself after it (`read`), or `None` without one.
pub(crate) fn load_catalog(svc: &AgentService) -> Option<SoundLibraryCatalog> {
    let file =
        kino_platform::discover_asset("sound-library.json", svc.config().repo_root.as_deref())?;
    let mut catalog: SoundLibraryCatalog = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    for made in synth_entries() {
        if !catalog.sounds.iter().any(|s| s.id == made.id) {
            catalog.sounds.push(made);
        }
    }
    Some(catalog)
}

fn credit_id(record: &MediaRecord) -> &str {
    record
        .extra
        .get("credit")
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// A library sound's media record (`librarySoundMedia`): the one already imported (same credit
/// id), else a new import, added to `media` so the call reuses it.
pub(crate) async fn library_sound_media(
    svc: &AgentService,
    catalog: Option<&SoundLibraryCatalog>,
    id: &str,
    media: &mut Vec<MediaRecord>,
) -> Result<MediaRecord, String> {
    if let Some(known) = media.iter().find(|item| credit_id(item) == id) {
        return Ok(known.clone());
    }
    let Some(catalog) = catalog else {
        return Err(NO_LIBRARY.to_string());
    };
    if let Some(would_import) = &svc.would_import {
        let seconds = library_seconds(catalog, id)
            .ok_or_else(|| format!("kino's sound library has no {id}."))?;
        let record = would_import.sound(id, id, seconds)?;
        media.push(record.clone());
        return Ok(record);
    }
    let _one = IMPORTING.lock().await;
    // Another call may have brought it in while this one waited.
    let known = svc
        .media()
        .read_all_records()
        .unwrap_or_default()
        .into_iter()
        .find(|item| credit_id(item) == id);
    let record = match known {
        Some(record) => record,
        None => import_item(svc, catalog, id)
            .await
            .map_err(|error| error.message)?,
    };
    media.push(record.clone());
    Ok(record)
}

/// The length the catalog gives `sfx:<id>` or `music:<id>`, or none when it has no such sound.
fn library_seconds(catalog: &SoundLibraryCatalog, id: &str) -> Option<f64> {
    match split_id(id)? {
        ("music", id) => (catalog.music.iter().find(|t| t.id == id)).map(|t| t.seconds),
        (_, id) => (catalog.sounds.iter().find(|s| s.id == id)).map(|s| s.seconds),
    }
}

/// A sound effect found online (`yt:<id>`, measured, its preview on disk) as a media record, like
/// `library_sound_media`: the one already imported, else imported now with its credit.
pub(crate) async fn found_sound_media(
    svc: &AgentService,
    id: &str,
    media: &mut Vec<MediaRecord>,
) -> Result<MediaRecord, String> {
    if let Some(known) = held_found_sound(media, id) {
        return Ok(known.clone());
    }
    if let Some(would_import) = &svc.would_import {
        let sound = crate::inspire_sounds::read_sound(&svc.config().data_dir, id)
            .ok_or_else(|| format!("{id} is not a found sound."))?;
        let seconds = sound.sound.map_or(sound.duration, |s| s.length);
        let record = would_import.sound(id, &sound.title, seconds)?;
        media.push(record.clone());
        return Ok(record);
    }
    let _one = IMPORTING.lock().await;
    let all = svc.media().read_all_records().unwrap_or_default();
    let record = match held_found_sound(&all, id) {
        Some(known) => known.clone(),
        None => {
            let answer = crate::inspire_sounds::import(svc, id)
                .await
                .ok_or_else(|| format!("{id} is not a found sound."))?
                .map_err(|error| error.to_string())?;
            if !answer.ok {
                return Err(answer.text);
            }
            serde_json::from_value(answer.data["media"].clone()).map_err(|e| e.to_string())?
        }
    };
    media.push(record.clone());
    Ok(record)
}

/// The imported sound of a found sound effect. A clip or a song of the same video is not it.
pub(crate) fn held_found_sound<'a>(media: &'a [MediaRecord], id: &str) -> Option<&'a MediaRecord> {
    media.iter().find(|item| {
        let credit = item.extra.get("credit");
        credit_id(item) == id && credit.is_some_and(crate::inspire_sounds::is_found_effect)
    })
}

/// Adds `sfx:<id>` or `music:<id>` to the media library with its credit (`importItem`).
pub(crate) async fn import_item(
    svc: &AgentService,
    catalog: &SoundLibraryCatalog,
    value: &str,
) -> Result<MediaRecord, LibraryError> {
    let Some((kind, id)) = split_id(value) else {
        return Err(failed(
            "bad_input",
            "A library sound is sfx:<id> (library sounds) or music:<id> (library music).",
        ));
    };
    let value = value.trim();
    let folder = svc.config().data_dir.join("sound-library");
    let offline = crate::inspire::is_offline(svc);
    let (bytes, name, credit) = if kind == "music" {
        let Some(track) = catalog.music.iter().find(|t| t.id == id) else {
            return Err(failed(
                "not_found",
                format!("kino's sound library has no {value}."),
            ));
        };
        let ending = url_ending(&track.url).unwrap_or_else(|| ".mp3".to_string());
        let name = format!("{}{ending}", track.title);
        let file = source_file(
            &folder,
            &format!("music-{id}"),
            &track.url,
            &track.sha256,
            &name,
            offline,
        )
        .await?;
        let mut credit = json!({ "source": "kino library", "id": value, "title": track.title,
            "creator": "Kevin MacLeod", "page": track.page, "license": track.license });
        if let Some(url) = &track.license_url {
            credit["licenseUrl"] = json!(url);
        }
        credit["line"] = json!(track.credit);
        (read_file(&file)?, name, credit)
    } else {
        let Some(item) = catalog.sounds.iter().find(|s| s.id == id) else {
            return Err(failed(
                "not_found",
                format!("kino's sound library has no {value}."),
            ));
        };
        match (synth_samples(id), catalog.sources.get(&item.source)) {
            (Some(samples), None) => {
                let credit = json!({ "source": "kino library", "id": value, "title": id,
                    "creator": "kino", "page": "", "license": "made by kino", "licenseUrl": "",
                    "line": format!("\"{id}\" made by kino (synthesized, no source file)") });
                (synth_wav(&samples), format!("{id}.wav"), credit)
            }
            (_, Some(source)) => {
                let base = url_base(&source.url);
                let packed = source_file(
                    &folder,
                    &item.source,
                    &source.url,
                    &source.sha256,
                    &base,
                    offline,
                )
                .await?;
                let (path, reverse) = (item.path.clone(), item.reverse);
                let from = packed.clone();
                let bytes = tokio::task::spawn_blocking(move || {
                    let bytes = match &path {
                        Some(inside) => zip_entry(&from, inside)?,
                        None => read_file(&from)?,
                    };
                    match reverse {
                        Some(seconds) => reversed_wav(&bytes, seconds),
                        None => Ok(bytes),
                    }
                })
                .await
                .map_err(|e| {
                    failed("failed", format!("The sound library's worker failed: {e}"))
                })??;
                let ending = ending_of(item.path.as_deref().unwrap_or(&packed.to_string_lossy()));
                let mut credit = json!({ "source": "kino library", "id": value, "title": id,
                    "creator": source.author, "page": source.page, "license": source.license });
                if let Some(url) = &source.license_url {
                    credit["licenseUrl"] = json!(url);
                }
                credit["line"] = json!(format!(
                    "\"{id}\" from {} by {}, {} ({})",
                    source.title, source.author, source.license, source.page
                ));
                (bytes, format!("{id}{ending}"), credit)
            }
            (None, None) => {
                return Err(failed(
                    "not_found",
                    format!("kino's sound library has no {value}."),
                ));
            }
        }
    };
    let temp = std::env::temp_dir().join(format!("kino-sound-{}", uuid::Uuid::new_v4()));
    let file = temp.join(name.replace(['/', '\\'], "-"));
    let written = fs::create_dir_all(&temp).and_then(|()| fs::write(&file, &bytes));
    let mut fields = Map::new();
    fields.insert("credit".into(), credit);
    let made = match written {
        Ok(()) => crate::media_import::import_media_file_with(
            svc.media(),
            &file,
            Some(&name),
            None,
            fields,
        )
        .await
        .map_err(|e| failed("failed", e.to_string())),
        Err(e) => Err(failed(
            "failed",
            format!("kino could not write {name}: {e}"),
        )),
    };
    let _ = fs::remove_dir_all(&temp);
    let made = made?;
    svc.emit_event(json!({ "type": "media_imported", "projectId": null, "media": &made.record }));
    Ok(made.record)
}

fn read_file(file: &Path) -> Result<Vec<u8>, LibraryError> {
    fs::read(file).map_err(|e| {
        failed(
            "failed",
            format!("kino could not read {}: {e}", file.display()),
        )
    })
}

/// The last part of a URL's path (`path.basename(new URL(url).pathname)`).
fn url_base(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.path_segments()?.next_back().map(str::to_string))
        .unwrap_or_default()
}

/// A URL's file ending with its dot, if it has one.
fn url_ending(url: &str) -> Option<String> {
    Some(ending_of(&url_base(url))).filter(|e| !e.is_empty())
}

/// `path.extname`: the ending with its dot, "" without one.
fn ending_of(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match base.rfind('.') {
        Some(at) if at > 0 => base[at..].to_string(),
        _ => String::new(),
    }
}

/// The source file, downloaded once and checked against the catalog (`sourceFile`).
async fn source_file(
    folder: &Path,
    key: &str,
    url: &str,
    sha256: &str,
    name: &str,
    offline: bool,
) -> Result<PathBuf, LibraryError> {
    let file = folder.join(format!("{key}{}", ending_of(name)));
    if file.is_file() {
        return Ok(file);
    }
    if offline {
        return Err(failed(
            "failed",
            format!(
                "The sound library could not download {name} (kino is offline); try again later or import a sound file."
            ),
        ));
    }
    let bytes = download(url, name).await?;
    if format!("{:x}", Sha256::digest(&bytes)) != sha256 {
        return Err(failed(
            "refused",
            format!(
                "{name} changed at its source (its SHA-256 no longer matches kino's catalog), so kino does not use it."
            ),
        ));
    }
    kino_store::atomic::write_atomic_fast(&file, &bytes, kino_store::atomic::FILE_MODE)
        .map_err(|e| failed("failed", format!("kino could not keep {name}: {e}")))?;
    keep_under_limit(folder, &file, KEPT_BYTES);
    Ok(file)
}

/// Deletes the oldest files of `folder` (by modified time) until it holds `limit` bytes or less;
/// `keep` (the file just written) stays.
pub(crate) fn keep_under_limit(folder: &Path, keep: &Path, limit: u64) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|meta| meta.is_file())?;
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
    files.sort_by_key(|(modified, _, _)| *modified);
    for (_, size, path) in files {
        if total <= limit {
            break;
        }
        if path != keep && fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}

/// The bytes at `url`: a network error is tried 3 times, 1 s then 3 s apart, then once with curl
/// (`downloadBytes`); an HTTP answer that is not OK stops at once.
async fn download(url: &str, name: &str) -> Result<Vec<u8>, LibraryError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| failed("failed", format!("HTTP client init failed: {e}")))?;
    let mut failure = String::new();
    for wait in std::iter::once(0).chain(RETRY_WAITS_MS) {
        if wait > 0 {
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
        let response = match client.get(url).send().await {
            Ok(response) => response,
            Err(error) => {
                failure = error.to_string();
                continue;
            }
        };
        if !response.status().is_success() {
            return Err(failed(
                "failed",
                format!(
                    "The sound library's source answered {} for {name}.",
                    response.status().as_u16()
                ),
            ));
        }
        match response.bytes().await {
            Ok(bytes) => return Ok(bytes.to_vec()),
            Err(error) => failure = error.to_string(),
        }
    }
    let temp = std::env::temp_dir().join(format!("kino-sound-{}", uuid::Uuid::new_v4()));
    let target = temp.join("download");
    let curled = match fs::create_dir_all(&temp) {
        Ok(()) => tokio::process::Command::new("curl")
            .args(["-fsSL", "--max-time", "120", "-o"])
            .arg(&target)
            .arg(url)
            .output()
            .await
            .map_err(|e| e.to_string())
            .and_then(|out| {
                if out.status.success() {
                    fs::read(&target).map_err(|e| e.to_string())
                } else {
                    Err(String::from_utf8_lossy(&out.stderr).into_owned())
                }
            }),
        Err(e) => Err(e.to_string()),
    };
    let _ = fs::remove_dir_all(&temp);
    match curled {
        Ok(bytes) => Ok(bytes),
        Err(error) => {
            let first = error.lines().next().unwrap_or_default().to_string();
            Err(failed(
                "failed",
                format!(
                    "The sound library could not download {name} ({failure}; curl: {first}); try again later or import a sound file."
                ),
            ))
        }
    }
}

/// One file out of a ZIP archive (`zipEntry`).
fn zip_entry(zip: &Path, wanted: &str) -> Result<Vec<u8>, LibraryError> {
    let file = fs::File::open(zip)
        .map_err(|e| failed("failed", format!("kino could not read the sound pack: {e}")))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|_| failed("failed", "The sound pack is not a ZIP archive."))?;
    let mut entry = match archive.by_name(wanted) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => {
            return Err(failed(
                "not_found",
                format!("{wanted} is not in the sound pack."),
            ));
        }
        Err(zip::result::ZipError::UnsupportedArchive(why)) => {
            return Err(failed(
                "failed",
                format!("{wanted} uses a ZIP method kino does not read ({why})."),
            ));
        }
        Err(e) => {
            return Err(failed(
                "failed",
                format!("kino could not read {wanted}: {e}"),
            ));
        }
    };
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry
        .read_to_end(&mut bytes)
        .map_err(|e| failed("failed", format!("kino could not read {wanted}: {e}")))?;
    Ok(bytes)
}

/// Rounds to the nearest integer with halves rounded toward +infinity.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn wav_header(channels: u16, rate: u32, bits: u16, body: usize) -> Vec<u8> {
    let width = u32::from(channels) * u32::from(bits / 8);
    let mut header = Vec::with_capacity(44);
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&(36 + body as u32).to_le_bytes());
    header.extend_from_slice(b"WAVEfmt ");
    header.extend_from_slice(&16u32.to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&channels.to_le_bytes());
    header.extend_from_slice(&rate.to_le_bytes());
    header.extend_from_slice(&(rate * width).to_le_bytes());
    header.extend_from_slice(&(width as u16).to_le_bytes());
    header.extend_from_slice(&bits.to_le_bytes());
    header.extend_from_slice(b"data");
    header.extend_from_slice(&(body as u32).to_le_bytes());
    header
}

/// A reverse swell from a PCM WAV (`reversedWav`): its first `seconds` played backwards, faded in
/// over the first 60%, so it rises into the hit.
fn reversed_wav(wav: &[u8], seconds: f64) -> Result<Vec<u8>, LibraryError> {
    let u16_at = |at: usize| u16::from_le_bytes([wav[at], wav[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes([wav[at], wav[at + 1], wav[at + 2], wav[at + 3]]);
    if wav.len() < 12 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err(failed("failed", "The sound to reverse is not a WAV file."));
    }
    let (mut at, mut format, mut data) = (12usize, None, None);
    while at + 8 <= wav.len() {
        let size = u32_at(at + 4) as usize;
        if &wav[at..at + 4] == b"fmt " && at + 24 <= wav.len() {
            format = Some((
                u16_at(at + 8),
                u16_at(at + 10),
                u32_at(at + 12),
                u16_at(at + 22),
            ));
        }
        if &wav[at..at + 4] == b"data" {
            data = Some((at + 8, size.min(wav.len() - at - 8)));
        }
        at += 8 + size + (size % 2);
    }
    let (Some((1, channels, rate, bits)), Some((start, size))) = (format, data) else {
        return Err(failed(
            "failed",
            "kino reverses only 16 or 24-bit PCM WAV files.",
        ));
    };
    if bits != 16 && bits != 24 {
        return Err(failed(
            "failed",
            "kino reverses only 16 or 24-bit PCM WAV files.",
        ));
    }
    let bytes = usize::from(bits / 8);
    let width = bytes * usize::from(channels);
    let frames = (size / width).min(js_round(seconds * f64::from(rate)) as usize);
    let fade = (js_round(frames as f64 * 0.6) as usize).max(1);
    let max = 1i64 << (bits - 1);
    let mut body = vec![0u8; frames * width];
    for frame in 0..frames {
        let gain = if frame < fade {
            (frame as f64 / fade as f64).powi(2)
        } else {
            1.0
        };
        for channel in 0..usize::from(channels) {
            let from = start + (frames - 1 - frame) * width + channel * bytes;
            let mut raw = [0u8; 8];
            raw[..bytes].copy_from_slice(&wav[from..from + bytes]);
            let shift = 64 - 8 * bytes as u32;
            let sample = (i64::from_le_bytes(raw) << shift) >> shift;
            let value = (js_round(sample as f64 * gain) as i64).clamp(-max, max - 1);
            let to = frame * width + channel * bytes;
            body[to..to + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
        }
    }
    let mut out = wav_header(channels, rate, bits, body.len());
    out.extend_from_slice(&body);
    Ok(out)
}

// ------------------------------------------------------------------ sounds kino makes itself

const RATE: f64 = 44_100.0;
const TARGET_PEAK: f64 = 0.85;
/// The sounds kino makes (`MAKERS`) and their words (`WORDS`).
const SYNTH: [(&str, &str); 4] = [
    (
        "footstep-1",
        "footstep footsteps step steps walk walking foot feet thud scrape",
    ),
    (
        "footstep-2",
        "footstep footsteps step steps walk walking foot feet thud scrape",
    ),
    (
        "footstep-3",
        "footstep footsteps step steps walk walking foot feet thud scrape",
    ),
    ("cloth", "cloth fabric rustle clothing sleeve jacket"),
];

/// mulberry32: a small seeded noise, so a sound is the same on every computer.
fn noise(seed: u32) -> impl FnMut() -> f64 {
    let mut state = seed;
    move || {
        state = state.wrapping_add(0x6d2b_79f5);
        let mut value = (state ^ (state >> 15)).wrapping_mul(state | 1);
        value ^= value.wrapping_add((value ^ (value >> 7)).wrapping_mul(value | 61));
        f64::from(value ^ (value >> 14)) / 2f64.powi(31) - 1.0
    }
}

/// A thud: a sine that falls from `high` to `low` Hz and dies away, from `start` seconds.
fn thud(out: &mut [f64], start: f64, high: f64, low: f64, fall: f64, decay: f64, gain: f64) {
    let mut phase = 0.0;
    for (index, sample) in out
        .iter_mut()
        .enumerate()
        .skip(js_round(start * RATE) as usize)
    {
        let t = index as f64 / RATE - start;
        phase += 2.0 * std::f64::consts::PI * (low + (high - low) * (-t * fall).exp()) / RATE;
        *sample += phase.sin() * (1.0 - (-t / 0.0015).exp()) * (-t / decay).exp() * gain;
    }
}

/// A burst of noise through a low-pass and a high-pass (0 to 1), rising over `attack` seconds and
/// dying over `decay`, with an optional flutter.
struct Burst {
    start: f64,
    attack: f64,
    decay: f64,
    gain: f64,
    lowpass: f64,
    highpass: f64,
    flutter: f64,
}

fn burst(out: &mut [f64], random: &mut impl FnMut() -> f64, b: Burst) {
    let (mut low, mut high) = (0.0, 0.0);
    for (index, sample) in out
        .iter_mut()
        .enumerate()
        .skip(js_round(b.start * RATE) as usize)
    {
        let t = index as f64 / RATE - b.start;
        let white = random();
        low += (white - low) * b.lowpass;
        high += (low - high) * b.highpass;
        let body = if b.highpass != 0.0 { low - high } else { low };
        let ripple = if b.flutter != 0.0 {
            1.0 - b.flutter + b.flutter * (t * 90.0).sin().powi(2)
        } else {
            1.0
        };
        *sample += body * (1.0 - (-t / b.attack).exp()) * (-t / b.decay).exp() * b.gain * ripple;
    }
}

/// A heavy step: a low thud with a soft scrape after it; `weight` moves the pitch.
fn footstep(seed: u32, weight: f64) -> Vec<f64> {
    let mut out = vec![0.0; js_round(0.3 * RATE) as usize];
    let mut random = noise(seed);
    thud(
        &mut out,
        0.0,
        120.0 - 30.0 * weight,
        52.0 + 10.0 * (1.0 - weight),
        38.0,
        0.05,
        0.9,
    );
    let first = Burst {
        start: 0.0,
        attack: 0.0008,
        decay: 0.012,
        gain: 0.5,
        lowpass: 0.5,
        highpass: 0.0,
        flutter: 0.0,
    };
    burst(&mut out, &mut random, first);
    let scrape = Burst {
        start: 0.014,
        attack: 0.006,
        decay: 0.07,
        gain: 0.7,
        lowpass: 0.22,
        highpass: 0.02,
        flutter: 0.0,
    };
    burst(&mut out, &mut random, scrape);
    out
}

/// Cloth moving: a swell of band-limited noise with a quick flutter in it.
fn cloth() -> Vec<f64> {
    let mut out = vec![0.0; js_round(0.36 * RATE) as usize];
    let swell = Burst {
        start: 0.0,
        attack: 0.06,
        decay: 0.09,
        gain: 1.0,
        lowpass: 0.45,
        highpass: 0.08,
        flutter: 0.5,
    };
    burst(&mut out, &mut noise(5), swell);
    out
}

/// The samples of one sound kino makes, scaled so the loudest is TARGET_PEAK; `None` for others.
fn synth_samples(name: &str) -> Option<Vec<f64>> {
    let out = match name {
        "footstep-1" => footstep(11, 0.8),
        "footstep-2" => footstep(23, 0.5),
        "footstep-3" => footstep(31, 0.2),
        "cloth" => cloth(),
        _ => return None,
    };
    let largest = out.iter().fold(0.0_f64, |most, v| most.max(v.abs()));
    let largest = if largest == 0.0 { 1.0 } else { largest };
    Some(out.iter().map(|v| v * TARGET_PEAK / largest).collect())
}

/// The WAV bytes (mono, 16-bit, 44.1 kHz) of one sound kino makes (`synthWav`).
fn synth_wav(samples: &[f64]) -> Vec<u8> {
    let mut out = wav_header(1, RATE as u32, 16, samples.len() * 2);
    for value in samples {
        out.extend_from_slice(&(js_round(value * 32767.0) as i16).to_le_bytes());
    }
    out
}

/// The catalog entries of the sounds kino makes (`synthEntries`): lufs -70 (under 0.4 s, read by
/// peak), no source.
fn synth_entries() -> Vec<SoundEffectEntry> {
    SYNTH
        .iter()
        .filter_map(|(name, words)| {
            let samples = synth_samples(name)?;
            let largest = samples.iter().fold(0.0_f64, |most, v| most.max(v.abs()));
            Some(SoundEffectEntry {
                id: (*name).to_string(),
                words: (*words).to_string(),
                seconds: js_round(samples.len() as f64 / RATE * 100.0) / 100.0,
                lufs: -70.0,
                peak: js_round(20.0 * largest.log10() * 10.0) / 10.0,
                source: String::new(),
                path: None,
                reverse: None,
                fx: None,
                heard: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_sounds_match_the_original() {
        // Canonical SHA-256 digests for procedural synthesized WAV fixtures.
        for (name, sha) in [
            (
                "footstep-1",
                "f28a6c3e41905d1e3c213604da4b760db520e40f274b8ecd34e1951b44fa4eaa",
            ),
            (
                "cloth",
                "84199899a7e1d65f47f7285f1cc1ff73a4434bb33a14f998a2233111922351ad",
            ),
        ] {
            let wav = synth_wav(&synth_samples(name).expect("made"));
            assert_eq!(format!("{:x}", Sha256::digest(&wav)), sha, "{name}");
        }
        let entries = synth_entries();
        let shape: Vec<(&str, f64, f64)> = entries
            .iter()
            .map(|e| (e.id.as_str(), e.seconds, e.peak))
            .collect();
        assert_eq!(
            shape,
            [
                ("footstep-1", 0.3, -1.4),
                ("footstep-2", 0.3, -1.4),
                ("footstep-3", 0.3, -1.4),
                ("cloth", 0.36, -1.4)
            ]
        );
    }

    #[test]
    fn a_reverse_swell_plays_the_start_backwards_faded_in() {
        // 16-bit mono at 10 Hz: 1, 2, ..., 10; reversing the first 0.5 s gives 5..1, faded in
        // over the first 3 frames (gain (frame / 3)^2).
        let body: Vec<u8> = (1..=10i16).flat_map(|v| (v * 1000).to_le_bytes()).collect();
        let mut wav = wav_header(1, 10, 16, body.len());
        wav.extend_from_slice(&body);
        let out = reversed_wav(&wav, 0.5).expect("reversed");
        let samples: Vec<i16> = out[44..]
            .chunks(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(samples, [0, 444, 1333, 2000, 1000]);
        assert_eq!(
            reversed_wav(b"not a wav file", 1.0).unwrap_err().message,
            "The sound to reverse is not a WAV file."
        );
    }

    #[test]
    fn kept_sources_stay_under_their_limit_oldest_first() {
        let dir = std::env::temp_dir().join(format!("kino-sound-keep-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("dir");
        for (n, name) in ["a.zip", "b.zip", "c.zip"].iter().enumerate() {
            let file = dir.join(name);
            fs::write(&file, [0u8; 10]).expect("write");
            let when = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000 + n as u64);
            fs::File::options()
                .write(true)
                .open(&file)
                .and_then(|f| f.set_modified(when))
                .expect("time");
        }
        // c.zip was just written: a.zip (the oldest) goes; b.zip fits.
        keep_under_limit(&dir, &dir.join("c.zip"), 20);
        let left: Vec<bool> = ["a.zip", "b.zip", "c.zip"]
            .iter()
            .map(|n| dir.join(n).is_file())
            .collect();
        assert_eq!(left, [false, true, true]);
        let _ = fs::remove_dir_all(&dir);
        assert!(
            is_library_id(" sfx:swish-1 ")
                && !is_library_id("sfx:Swish")
                && !is_library_id("clip:a")
        );
        assert_eq!(
            (
                ending_of("swishes/swish-1.wav"),
                url_ending("https://x.org/a/photo.ogg")
            ),
            (".wav".to_string(), Some(".ogg".to_string()))
        );
    }
}
