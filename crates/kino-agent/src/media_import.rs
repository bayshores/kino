//! Brings a picture, clip, sound, font or LUT into the media library: checks that kino can read
//! it, keeps a private copy, measures it (a clip or sound also keeps its waveform peaks beside it,
//! `audio_peaks.rs`; a sound its beats and song shape, in the background: `audio_measure.rs`)
//! and writes its record. `project import`, the server's
//! upload route and the app's Add footage all come through here.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use kino_render_gpu::FfmpegPipeConfig;
use kino_render_gpu::ffmpeg_pipe::{
    BACKGROUND_THREADS, MediaProbe, clean_render_credits, hevc_has_alpha, lower_priority,
    probe_media, read_credits_sidecar, sidecar_path,
};
use kino_render_gpu::fit::svg_size;
use kino_render_gpu::gif_codec::GifDecoder;
use kino_render_gpu::lut::{CubeLutKind, parse_cube_lut};
use kino_render_gpu::raster_cache::decode_image_to_rgba;
use kino_render_gpu::shot_detect::{DetectedShot, ShotDetectionOptions, find_shots_telling};
use kino_schema::MAX_UPLOAD_BYTES;
use kino_store::{MediaLibrary, MediaRecord};
use kino_text::{FontRegistrationMetadata, FontRegistry};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::AgentService;
use crate::mesh_files::{OBJ_MIME, STL_MIME};
use crate::model_files::{MODEL_MIME, RIVE_MIME};
use crate::types::AgentError;

/// File endings kino imports, and the type each is kept as.
const MEDIA_TYPES: [(&str, &str); 25] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("webp", "image/webp"),
    ("gif", "image/gif"),
    ("svg", "image/svg+xml"),
    ("mp4", "video/mp4"),
    ("webm", "video/webm"),
    ("mov", "video/quicktime"),
    // Theora in Ogg: converted to MP4 on the way in (from_ogg_video).
    ("ogv", "video/ogg"),
    ("m4v", "video/x-m4v"),
    ("mp3", "audio/mpeg"),
    ("wav", "audio/wav"),
    ("ogg", "audio/ogg"),
    ("m4a", "audio/mp4"),
    ("flac", "audio/flac"),
    ("ttf", "font/ttf"),
    ("otf", "font/otf"),
    ("woff", "font/woff"),
    ("woff2", "font/woff2"),
    ("cube", "application/x-cube-lut"),
    // A 3D model and a Rive file for a script layer's model and rive inputs (model_files.rs).
    ("glb", MODEL_MIME),
    ("riv", RIVE_MIME),
    // 3D models for a GPU program (mesh_files.rs).
    ("stl", STL_MIME),
    ("obj", OBJ_MIME),
];

/// The largest clip kino keeps, whole or as a smaller copy.
pub(crate) const MAX_CLIP_BYTES: u64 = 500 * 1024 * 1024;
/// The share of the limit a smaller copy aims for.
const COPY_FILL: f64 = 0.9;
/// A picture this long plays well as it is: a wide film's copy is often 2048 across. Only a larger
/// one is kept as a copy of `COPY_LONG_EDGE`.
const KEPT_LONG_EDGE: u32 = 2048;
const COPY_LONG_EDGE: u32 = 1920;
const COPY_SOUND_RATE: f64 = 160_000.0;
/// The bits each pixel of each frame needs to keep its detail. A copy with fewer to spend gets a
/// smaller picture, down to `LEAST_LONG_EDGE`.
const COPY_BITS_PER_PIXEL: f64 = 0.06;
const LEAST_LONG_EDGE: f64 = 640.0;

/// The record field that names the library file a copy was made from (a cut-out, a steadied clip,
/// a voice taken out of its sound): the copy has that file's credit.
pub(crate) const MADE_FROM: &str = "madeFrom";
/// The record field with the SHA-256 of the file as it was given, so the same file imported
/// again keeps its credit.
const SOURCE_SHA: &str = "sourceSha";

/// [`import_media_file`] for a video of `svc`, and tells everything that watches it.
pub async fn import_for_project(
    svc: &AgentService,
    source: &Path,
    name: Option<&str>,
    project_id: Option<String>,
) -> Result<ImportedMedia, AgentError> {
    import_for_project_with(svc, source, name, project_id, Map::new()).await
}

/// [`import_for_project`] for a file kino made from another file of the library.
pub(crate) async fn import_made_from(
    svc: &AgentService,
    source: &Path,
    name: &str,
    project_id: &str,
    from: &str,
) -> Result<ImportedMedia, AgentError> {
    let fields = Map::from_iter([(MADE_FROM.to_string(), json!(from))]);
    let project_id = Some(project_id.to_string());
    import_for_project_with(svc, source, Some(name), project_id, fields).await
}

/// [`import_for_project`] with more fields for the record (`credit`).
pub(crate) async fn import_for_project_with(
    svc: &AgentService,
    source: &Path,
    name: Option<&str>,
    project_id: Option<String>,
    fields: Map<String, Value>,
) -> Result<ImportedMedia, AgentError> {
    let made =
        import_media_file_with(svc.media(), source, name, project_id.clone(), fields).await?;
    svc.emit_event(json!({
        "type": "media_imported",
        "projectId": project_id,
        "media": &made.record,
    }));
    Ok(made)
}

#[derive(Debug, Clone)]
pub struct ImportedMedia {
    pub record: MediaRecord,
    /// What kino did to the file on the way in (a conversion or a smaller copy).
    pub note: Option<String>,
}

/// The file ending kino keeps a type under, or `None` when it cannot import it.
pub fn extension_for_mime(mime: &str) -> Option<&'static str> {
    let mime = match mime {
        "audio/x-m4a" => "audio/mp4",
        "audio/x-wav" => "audio/wav",
        other => other,
    };
    MEDIA_TYPES
        .iter()
        .find(|(_, kept)| *kept == mime)
        .map(|(extension, _)| *extension)
}

/// The type an upload sent without one (or as application/octet-stream) is kept as, from the
/// ending of its file name (`UPLOAD_EXTENSION_MIMES`), such as a .glb, .riv or .cube the browser
/// has no type for.
pub fn mime_for_file_name(name: &str) -> Option<&'static str> {
    let ending = Path::new(name)
        .extension()?
        .to_string_lossy()
        .to_ascii_lowercase();
    MEDIA_TYPES
        .iter()
        .find(|(e, _)| *e == ending)
        .map(|(_, mime)| *mime)
}

/// Whether a file's first bytes are the container its type promises (`mediaSignatureMatches`);
/// a type without a known signature never matches.
pub fn media_signature_matches(mime: &str, header: &[u8]) -> bool {
    let at = |from: usize, to: usize| header.get(from..to).unwrap_or(&[]);
    let byte = |index: usize| header.get(index).copied();
    let mpeg_sync =
        |mask: u8, value: u8| byte(0) == Some(0xff) && byte(1).is_some_and(|b| b & mask == value);
    match mime {
        "image/png" => at(0, 8) == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a],
        "image/jpeg" => at(0, 3) == [0xff, 0xd8, 0xff],
        "image/webp" => at(0, 4) == b"RIFF" && at(8, 12) == b"WEBP",
        "image/gif" => at(0, 6) == b"GIF87a" || at(0, 6) == b"GIF89a",
        "video/mp4" | "audio/mp4" => at(4, 8) == b"ftyp",
        "video/webm" | "audio/webm" => at(0, 4) == [0x1a, 0x45, 0xdf, 0xa3],
        "audio/mpeg" => at(0, 3) == b"ID3" || mpeg_sync(0xe0, 0xe0),
        "audio/wav" | "audio/x-wav" => at(0, 4) == b"RIFF" && at(8, 12) == b"WAVE",
        "audio/ogg" | "video/ogg" => at(0, 4) == b"OggS",
        "audio/flac" => at(0, 4) == b"fLaC",
        "audio/aac" => mpeg_sync(0xf6, 0xf0) || at(0, 4) == b"ADIF" || at(4, 8) == b"ftyp",
        _ => false,
    }
}

/// Copies `source` into the library. The original is never changed.
pub async fn import_media_file(
    library: &MediaLibrary,
    source: &Path,
    name: Option<&str>,
    project_id: Option<String>,
) -> Result<ImportedMedia, AgentError> {
    import_media_file_with(library, source, name, project_id, Map::new()).await
}

/// [`import_media_file`] with more fields for the record (a library sound's `credit`), written
/// with it in the one record write.
pub async fn import_media_file_with(
    library: &MediaLibrary,
    source: &Path,
    name: Option<&str>,
    project_id: Option<String>,
    fields: Map<String, Value>,
) -> Result<ImportedMedia, AgentError> {
    let (root, source) = (library.media_root().to_path_buf(), source.to_path_buf());
    let name = name.map(str::to_string);
    let mut made = tokio::task::spawn_blocking(crate::import_jobs::carried(move || {
        bring_in(&root, &source, name)
    }))
    .await
    .map_err(|e| AgentError::Internal(format!("import worker failed: {e}")))??;
    made.record.project_id = project_id;
    made.record.extra.extend(fields);
    let sha = made.record.extra.get(SOURCE_SHA).and_then(Value::as_str);
    if let Some(sha) = sha
        && let Some(kept) = credit_of_same_file(library.media_root(), sha)
    {
        let merged = crate::manage::merged_credit(&kept, made.record.extra.get("credit"));
        made.record.extra.insert("credit".into(), merged);
    }
    let id = made.record.id.clone();
    if let Err(error) = library.write_record(&id, &made.record).await {
        let file = library.media_path(&id);
        let _ = fs::remove_file(format!("{}.peaks", file.display()));
        let _ = fs::remove_file(file);
        return Err(error.into());
    }
    // A sound's beats and song shape, measured once in the background (prepareImported).
    if made
        .record
        .mime
        .as_deref()
        .is_some_and(|mime| mime.starts_with("audio/"))
    {
        crate::audio_measure::measure_later(library.media_path(&id));
    }
    Ok(made)
}

/// The credit an earlier import of the same bytes kept. Only records that name the hash are
/// parsed.
fn credit_of_same_file(root: &Path, sha: &str) -> Option<Value> {
    let records = fs::read_dir(root).ok()?.flatten().filter_map(|entry| {
        let path = entry.path();
        let text = path
            .extension()
            .is_some_and(|e| e == "json")
            .then(|| fs::read_to_string(&path).ok())??;
        let record: MediaRecord = text
            .contains(sha)
            .then(|| serde_json::from_str(&text).ok())??;
        let same = record.extra.get(SOURCE_SHA)?.as_str()? == sha;
        same.then(|| record.extra.get("credit").cloned())?
    });
    // The fullest one.
    records.max_by_key(|credit| credit.as_object().map_or(0, Map::len))
}

fn file_sha(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn refused(message: impl Into<String>) -> AgentError {
    AgentError::InvalidInput(message.into())
}

/// The new file inside the media folder, deleted again unless the import finishes.
struct NewFile {
    path: PathBuf,
    keep: bool,
}

impl Drop for NewFile {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn bring_in(root: &Path, source: &Path, name: Option<String>) -> Result<ImportedMedia, AgentError> {
    let source = fs::canonicalize(source)
        .map_err(|e| refused(format!("{} could not be opened: {e}", source.display())))?;
    let facts = fs::metadata(&source)?;
    let name: String = name
        .or_else(|| Some(source.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "file".to_string())
        .chars()
        .take(200)
        .collect();
    if !facts.is_file() {
        return Err(refused(format!("{name} is not a file.")));
    }
    if facts.len() == 0 {
        return Err(refused(format!("{name} is empty.")));
    }
    let ending = source
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let model = script_file_facts(&source, &ending, facts.len())?;
    let Some(&(ending, mime)) = MEDIA_TYPES.iter().find(|(e, _)| *e == ending) else {
        let known: Vec<&str> = MEDIA_TYPES.iter().map(|(e, _)| *e).collect();
        return Err(refused(format!(
            "kino cannot import {name}. It reads: {}.",
            known.join(", ")
        )));
    };

    let ffmpeg = FfmpegPipeConfig::default();
    let kind = mime.split('/').next().unwrap_or_default();
    let timed = matches!(kind, "video" | "audio");
    let mut too_large = facts.len() > MAX_UPLOAD_BYTES as u64;
    if too_large && !timed {
        return Err(refused(format!(
            "{name} is {}, over kino's {} limit.",
            megabytes(facts.len()),
            megabytes(MAX_UPLOAD_BYTES as u64)
        )));
    }
    let probe = if timed {
        let mut probe = probe_media(&ffmpeg, &source)
            .map_err(|e| refused(format!("{name} could not be read as {kind}: {e}")))?;
        if probe.video_codec.as_deref() == Some("hevc") && !probe.has_alpha {
            probe.has_alpha = hevc_has_alpha(&ffmpeg, &source);
        }
        // A clip is kept whole up to its own limit, unless its picture is too large to play well.
        if kind == "video" && probe.width.max(probe.height) <= Some(KEPT_LONG_EDGE) {
            too_large = facts.len() > MAX_CLIP_BYTES;
        }
        if kind == "video" && probe.width.is_none() {
            return Err(refused(format!(
                "{name} has no picture. Import sound as m4a, mp3 or wav."
            )));
        }
        if kind == "audio" && !probe.has_audio {
            return Err(refused(format!("{name} has no sound in it.")));
        }
        Some(probe)
    } else {
        None
    };

    let way = match &probe {
        Some(probe) if too_large => smaller_copy(&name, facts.len(), kind, probe)?,
        Some(probe) if matches!(ending, "mov" | "m4v") || (probe.has_alpha && ending == "mp4") => {
            into_playable(&name, probe)?
        }
        Some(_) if ending == "ogv" => from_ogg_video(),
        _ => Way::AsIs,
    };
    let (ending, mime) = match &way {
        Way::AsIs => (if ending == "jpeg" { "jpg" } else { ending }, mime),
        Way::Convert { ending, mime, .. } => (*ending, *mime),
    };
    let id = format!("{}.{ending}", Uuid::new_v4());
    let mut file = NewFile {
        path: root.join(&id),
        keep: false,
    };
    let note = match way {
        Way::AsIs => {
            fs::copy(&source, &file.path)?;
            None
        }
        Way::Convert { args, note, .. } => {
            let decoder = probe.as_ref().and_then(MediaProbe::alpha_decoder);
            let seconds = probe.as_ref().and_then(|p| p.duration_secs);
            convert(&ffmpeg, &source, decoder, &args, seconds, &file.path)
                .map_err(|e| refused(format!("kino could not convert {name}: {e}")))?;
            note
        }
    };
    private(&file.path)?;

    let size = fs::metadata(&file.path)?.len();
    let limit = match kind {
        "video" => MAX_CLIP_BYTES,
        _ => MAX_UPLOAD_BYTES as u64,
    };
    if size > limit {
        return Err(refused(format!(
            "{name} is still {} after kino made it smaller. Import a shorter part of it.",
            megabytes(size)
        )));
    }
    let mut extra = measure(&ffmpeg, &file.path, mime)
        .map_err(|e| refused(format!("{name} could not be read: {e}")))?;
    extra.insert("measurementVersion".to_string(), json!(1));
    extra.insert("measurementSucceeded".to_string(), json!(true));
    extra.insert(SOURCE_SHA.to_string(), json!(file_sha(&source)?));
    if let Some(carried) = carried_credits(&source, facts.len()) {
        extra.insert("renderCredits".to_string(), carried);
    }
    if let Some(model) = model {
        extra.insert("model".to_string(), model);
    }
    // Read from the file as it came: a converted copy no longer says it.
    if let Some(camera) = probe.as_ref().and_then(|probe| probe.camera.clone()) {
        extra.insert("camera".to_string(), json!(camera));
    }
    if timed {
        // The waveform the timeline draws and the cut list hears, from the sound only.
        let has_audio = extra.get("hasAudio").and_then(Value::as_bool) == Some(true);
        crate::import_jobs::tell("reading its sound", 0, 0);
        crate::audio_peaks::keep_peaks(&ffmpeg.ffmpeg_path, &file.path, has_audio);
    }
    file.keep = true;
    Ok(ImportedMedia {
        record: MediaRecord {
            src: Some(format!("/api/media/{id}")),
            id,
            name: Some(name),
            mime: Some(mime.to_string()),
            size: Some(size),
            project_id: None,
            used_in_projects: None,
            extra,
        },
        note,
    })
}

/// Validates a 3D model (`.glb`, `.stl`, `.obj`) or Rive (`.riv`) file before import: extracts a
/// model's facts for its media record and refuses unsupported `.gltf` files with a fix hint.
/// A Rive file over the upload limit is left to the general size refusal.
fn script_file_facts(source: &Path, ending: &str, size: u64) -> Result<Option<Value>, AgentError> {
    use crate::mesh_files::{check_obj, check_stl};
    use crate::model_files::{
        MAX_MODEL_BYTES, check_glb_model, check_rive_file, gltf_refusal, model_too_large,
    };
    match ending {
        "gltf" => {
            let small = size < 8 * 1024 * 1024;
            let text = small.then(|| fs::read_to_string(source).ok()).flatten();
            Err(refused(gltf_refusal(&text.unwrap_or_default())))
        }
        "riv" if size <= MAX_UPLOAD_BYTES as u64 => {
            let checked = check_rive_file(&fs::read(source)?);
            checked.map(|_| None).map_err(refused)
        }
        "glb" | "stl" | "obj" => {
            if size > MAX_MODEL_BYTES as u64 {
                return Err(refused(model_too_large(size as usize)));
            }
            let bytes = fs::read(source)?;
            let checked = match ending {
                "stl" => check_stl(&bytes),
                "obj" => check_obj(&bytes),
                _ => check_glb_model(&bytes),
            };
            checked.map(Some).map_err(refused)
        }
        _ => Ok(None),
    }
}

/// The credits a kino render lists beside it (`<name>.credits.json`), when they are for this
/// very file (the same size): `{from: {project, rev, render}, sources}`.
/// A later render of a project that plays the file lists them.
fn carried_credits(source: &Path, size: u64) -> Option<Value> {
    let sidecar = sidecar_path(source, ".credits.json");
    if fs::metadata(&sidecar).ok()?.len() > 256 * 1024 {
        return None;
    }
    let listed = read_credits_sidecar(&sidecar).ok()?;
    if listed.kino != "render-credits" || listed.size != Some(size) {
        return None;
    }
    let sources = clean_render_credits(&listed.credits);
    if sources.is_empty() {
        return None;
    }
    Some(json!({
        "from": { "project": listed.project, "rev": listed.rev, "render": listed.render },
        "sources": sources,
    }))
}

fn private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// What the record says about the file. Reading it here also proves that kino can play it.
fn measure(
    ffmpeg: &FfmpegPipeConfig,
    path: &Path,
    mime: &str,
) -> Result<BTreeMap<String, Value>, Box<dyn std::error::Error>> {
    let mut facts = Map::new();
    match mime {
        "image/svg+xml" => {
            let (width, height) = svg_size(&fs::read_to_string(path)?)?;
            facts.insert("width".into(), json!(width));
            facts.insert("height".into(), json!(height));
        }
        "image/gif" => {
            let gif = GifDecoder::from_file(path)?;
            let info = gif.info();
            facts.insert("width".into(), json!(info.width));
            facts.insert("height".into(), json!(info.height));
            facts.insert("duration".into(), json!(info.duration_secs));
            facts.insert("frameCount".into(), json!(info.frame_count));
            facts.insert("animated".into(), json!(info.frame_count > 1));
        }
        "application/x-cube-lut" => {
            let lut = parse_cube_lut(&fs::read_to_string(path)?)?;
            let kind = if lut.kind == CubeLutKind::Lut1D {
                "1d"
            } else {
                "3d"
            };
            facts.insert("lut".into(), json!({ "type": kind, "size": lut.size }));
        }
        // Checked before the copy (script_file_facts).
        MODEL_MIME | RIVE_MIME | STL_MIME | OBJ_MIME => {}
        _ if mime.starts_with("image/") => {
            let picture = decode_image_to_rgba(&fs::read(path)?)?;
            facts.insert("width".into(), json!(picture.width));
            facts.insert("height".into(), json!(picture.height));
        }
        _ if mime.starts_with("font/") => {
            let entry =
                FontRegistry::new().register_file(path, FontRegistrationMetadata::default())?;
            facts.insert("family".into(), json!(entry.family));
        }
        _ => {
            let probe = probe_media(ffmpeg, path)?;
            facts.insert("duration".into(), json!(probe.duration_secs.unwrap_or(0.0)));
            facts.insert("hasAudio".into(), json!(probe.has_audio));
            if mime.starts_with("video/") {
                facts.insert("hasVideo".into(), json!(probe.width.is_some()));
                facts.insert("width".into(), json!(probe.width));
                facts.insert("height".into(), json!(probe.height));
                add_shots(&mut facts, ffmpeg, path, &probe);
            }
        }
    }
    Ok(facts.into_iter().collect())
}

/// Shots help the agent cut, but a clip plays without them: a failure is kept as a fact.
fn add_shots(
    facts: &mut Map<String, Value>,
    ffmpeg: &FfmpegPipeConfig,
    path: &Path,
    probe: &MediaProbe,
) {
    let options = ShotDetectionOptions {
        duration: probe.duration_secs,
        ..ShotDetectionOptions::default()
    };
    let frames = probe.duration_secs.unwrap_or(0.0) * probe.fps.unwrap_or(0.0);
    let looked = |seen: usize| {
        crate::import_jobs::tell("looking for its cuts", seen as u64, frames as u64);
    };
    match find_shots_telling(ffmpeg, path, options, looked) {
        Ok(found) => {
            let mut holds = json!(found.holds);
            holds["fps"] = json!(found.fps);
            facts.insert("shots".into(), json!(found.shots));
            facts.insert("holds".into(), holds);
            facts.insert("shotsFound".into(), json!(found.found));
        }
        Err(error) => {
            let reason = error.to_string();
            let line = reason.lines().next().unwrap_or("unknown reason");
            facts.insert("shotsError".into(), json!(line));
        }
    }
}

enum Way {
    AsIs,
    Convert {
        args: Vec<String>,
        ending: &'static str,
        mime: &'static str,
        note: Option<String>,
    },
}

/// How a transparent WebM is written: fast, and with its alpha in step with its picture.
const WEBM_ALPHA: &str = "-deadline realtime -cpu-used 8 -row-mt 1 -auto-alt-ref 0 -c:a libopus \
                          -b:a 192k -f webm";

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

/// A .mov or .m4v keeps its exact picture in an MP4. One with a see-through background becomes a
/// transparent WebM.
fn into_playable(name: &str, probe: &MediaProbe) -> Result<Way, AgentError> {
    let codec = probe.video_codec.as_deref().unwrap_or("unknown");
    if probe.has_alpha {
        return Ok(Way::Convert {
            args: words(&format!(
                "-map 0:v:0 -map 0:a:0? -map_metadata 0 -c:v libvpx-vp9 -pix_fmt yuva420p -crf 18 \
                 -b:v 0 {WEBM_ALPHA}"
            )),
            ending: "webm",
            mime: "video/webm",
            note: Some("converted to a transparent webm".to_string()),
        });
    }
    let tag = match codec {
        "h264" => "avc1",
        "hevc" => "hvc1",
        _ => {
            return Err(refused(format!(
                "{name} has a {codec} picture, which kino plays only after it is converted. \
                 Convert it first, for example: ffmpeg -i in.mov -c:v libx264 -crf 18 -c:a aac \
                 out.mp4"
            )));
        }
    };
    let sound = match probe.audio_codec.as_deref() {
        None | Some("aac" | "mp3") => "-c:a copy",
        Some(_) => "-c:a aac -b:a 192k",
    };
    Ok(Way::Convert {
        args: words(&format!(
            "-map 0:v:0 -map 0:a:0? -map_metadata 0 -c:v copy -tag:v {tag} {sound} \
             -movflags +faststart -f mp4"
        )),
        ending: "mp4",
        mime: "video/mp4",
        note: None,
    })
}

/// An .ogv picture (Theora) becomes an H.264 MP4.
fn from_ogg_video() -> Way {
    Way::Convert {
        args: words(
            "-map 0:v:0 -map 0:a:0? -map_metadata 0 -vf scale=trunc(iw/2)*2:trunc(ih/2)*2 \
             -c:v libx264 -preset fast -crf 18 -pix_fmt yuv420p -c:a aac -b:a 192k \
             -movflags +faststart -f mp4",
        ),
        ending: "mp4",
        mime: "video/mp4",
        note: Some("converted to mp4".to_string()),
    }
}

/// A clip or sound over the limit comes in as a smaller copy that fits.
fn smaller_copy(name: &str, size: u64, kind: &str, probe: &MediaProbe) -> Result<Way, AgentError> {
    let limit = match kind {
        "video" => MAX_CLIP_BYTES,
        _ => MAX_UPLOAD_BYTES as u64,
    };
    let over = match size > limit {
        true => format!(
            "{name} is {}, over kino's {} limit",
            megabytes(size),
            megabytes(limit)
        ),
        false => format!(
            "{name} has a picture over {KEPT_LONG_EDGE} pixels ({})",
            megabytes(size)
        ),
    };
    let Some(duration) = probe.duration_secs.filter(|d| *d > 0.0) else {
        return Err(refused(format!(
            "{over}, and its length could not be measured to make a smaller copy."
        )));
    };
    let budget = limit as f64 * COPY_FILL * 8.0 / duration;
    if kind == "audio" {
        let rate = budget.min(256_000.0);
        if rate < 64_000.0 {
            return Err(refused(format!("{over}. Import a shorter part of it.")));
        }
        return Ok(Way::Convert {
            args: words(&format!(
                "-vn -map 0:a:0 -map_metadata 0 -c:a aac -b:a {} -movflags +faststart -f ipod",
                rate as u64
            )),
            ending: "m4a",
            mime: "audio/mp4",
            note: Some(format!(
                "{over}, so kino imported a smaller copy. The original is unchanged"
            )),
        });
    }
    let sound = if probe.has_audio {
        COPY_SOUND_RATE
    } else {
        0.0
    };
    let rate = budget - sound;
    let (width, height) = (probe.width.unwrap_or(0), probe.height.unwrap_or(0));
    let fps = probe.fps.unwrap_or(30.0);
    let Some((width, height)) = copy_size(width, height, fps, rate) else {
        return Err(refused(format!("{over}. Import a shorter part of it.")));
    };
    // The limit is no goal: with more than the file itself had, or its picture needs, the copy of
    // a film came out larger than the film.
    let needs = COPY_BITS_PER_PIXEL * fps.clamp(1.0, 60.0) * f64::from(width * height);
    let rate = rate.min(needs.max(size as f64 * 8.0 / duration));
    let start = format!("-map 0:v:0 -map 0:a:0? -map_metadata 0 -vf scale={width}:{height}");
    let (args, ending, mime) = match probe.has_alpha {
        true => (
            format!(
                "{start} -c:v libvpx-vp9 -pix_fmt yuva420p -crf 18 -b:v {} {WEBM_ALPHA}",
                rate as u64
            ),
            "webm",
            "video/webm",
        ),
        false => (
            format!(
                "{start} -c:v libx264 -preset fast -crf 18 -maxrate {} -bufsize {} \
                 -pix_fmt yuv420p -c:a aac -b:a {COPY_SOUND_RATE} -movflags +faststart -f mp4",
                rate as u64,
                rate as u64 * 2
            ),
            "mp4",
            "video/mp4",
        ),
    };
    Ok(Way::Convert {
        args: words(&args),
        ending,
        mime,
        note: Some(format!(
            "{over}, so kino imported a {width}x{height} copy of it. The original is unchanged"
        )),
    })
}

/// The picture size of a smaller copy: at most 1080p, and small enough that `rate` bits a second
/// keep its detail. `None` when that would be too small to use.
fn copy_size(width: u32, height: u32, fps: f64, rate: f64) -> Option<(u32, u32)> {
    let (w, h) = (f64::from(width), f64::from(height));
    let long = w.max(h).max(1.0);
    let affordable = (rate.max(0.0) / (COPY_BITS_PER_PIXEL * fps.clamp(1.0, 60.0) * w * h)).sqrt();
    let share = (f64::from(COPY_LONG_EDGE) / long).min(affordable).min(1.0);
    let even = |side: f64| ((side * share / 2.0).round() as u32 * 2).max(2);
    (long * share >= LEAST_LONG_EDGE.min(long)).then(|| (even(w), even(h)))
}

/// Writes the file kino keeps, at low priority on a few threads, and says how far it is.
fn convert(
    ffmpeg: &FfmpegPipeConfig,
    source: &Path,
    decoder: Option<&str>,
    args: &[String],
    seconds: Option<f64>,
    target: &Path,
) -> Result<(), String> {
    use std::io::{BufRead, BufReader, Read};
    let mut command = Command::new(&ffmpeg.ffmpeg_path);
    lower_priority(&mut command);
    let mut child = command
        .args(["-hide_banner", "-nostdin", "-v", "error", "-y"])
        .args(["-nostats", "-progress", "pipe:1"])
        .args(["-filter_threads", "1", "-threads", BACKGROUND_THREADS])
        .args(decoder.iter().flat_map(|name| ["-c:v", *name]))
        .arg("-i")
        .arg(source)
        .args(args)
        .args(["-threads", BACKGROUND_THREADS])
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let mut errors = child.stderr.take();
    let said = std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = errors.as_mut().map(|pipe| pipe.read_to_end(&mut said));
        String::from_utf8_lossy(&said).into_owned()
    });
    let whole = (seconds.unwrap_or(0.0) * 1_000_000.0) as u64;
    let progress = child.stdout.take().map(BufReader::new);
    for line in progress
        .into_iter()
        .flat_map(|p| p.lines().map_while(Result::ok))
    {
        if let Some(at) = line
            .strip_prefix("out_time_us=")
            .and_then(|t| t.parse().ok())
        {
            crate::import_jobs::tell("making kino's copy", at, whole);
        }
    }
    let status = child.wait().map_err(|e| format!("FFmpeg stopped: {e}"))?;
    let said = said.join().unwrap_or_default();
    if status.success() {
        return Ok(());
    }
    Err(said.lines().next().unwrap_or("FFmpeg stopped").to_string())
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", (bytes as f64 / (1024.0 * 1024.0)).round())
}

/// An imported sound this long is taken for a song.
const SONG_SECONDS: f64 = 20.0;

/// The answer an agent reads: the file's facts and the edit that places it. A Rive file's edit
/// makes its layer `frame` big (the video's width and height).
pub fn imported_text(made: &ImportedMedia, frame: Option<(f64, f64)>) -> String {
    let record = &made.record;
    let number = |key: &str| {
        let n = record.extra.get(key).and_then(Value::as_f64);
        n.filter(|n| *n > 0.0)
            .map(|n| (n * 1000.0).round() / 1000.0)
    };
    let src = record.src.as_deref().unwrap_or(&record.id);
    let kind = record.mime.as_deref().and_then(|m| m.split('/').next());
    let kind = kind.unwrap_or_default();
    let timed = matches!(kind, "video" | "audio");
    let size = number("width").zip(number("height"));
    let duration = number("duration").filter(|_| timed);

    let mut facts = Vec::new();
    facts.extend(size.map(|(w, h)| format!("{w}×{h}")));
    facts.extend(duration.map(|d| format!("duration {d}s")));
    let facts = match facts.is_empty() {
        true => String::new(),
        false => format!(" ({})", facts.join(", ")),
    };
    let name = record.name.as_deref().unwrap_or("file");
    let mut text = format!("imported {name}{facts} as {src}");
    if let Some(note) = &made.note {
        text.push_str(&format!("; {note}"));
    }
    if matches!(kind, "image" | "video" | "audio") {
        let place = size.map_or_else(String::new, |(w, h)| {
            format!(", x:0, y:0, width:{w}, height:{h}")
        });
        let length = duration.map_or_else(String::new, |d| format!(", mediaSourceDuration:{d}"));
        text.push_str(&format!(
            ". Add it: edit {{ops:[{{op:\"add_layer\", layerType:\"{kind}\", name, \
             properties:{{src:\"{src}\"{place}{length}}}}}]}}"
        ));
    } else if let Some(family) = record.extra.get("family").and_then(Value::as_str) {
        text.push_str(&format!(
            ". Use it: edit {{ops:[{{op:\"update_layer\", layer, \
             properties:{{fontFamily:\"{family}\", fontSource:\"{src}\"}}}}]}}"
        ));
    } else if record.extra.contains_key("lut") {
        text.push_str(&format!(
            ". Grade a layer with it: edit {{ops:[{{op:\"add_animation\", layer, effect:\"lut\", \
             parameters:{{lut:\"{src}\"}}}}]}}"
        ));
    } else if record.mime.as_deref() == Some(RIVE_MIME) {
        text.push_str(&format!(
            ", a Rive file. Play it with kino's Rive player (the default artboard's first \
             animation; the rive reference shows how to pick another): {}",
            crate::model_files::rive_edit(src, frame)
        ));
    } else if let Some(model) = record.extra.get("model") {
        text.push_str(&crate::model_files::model_use(src, model));
    }
    if kind == "video" {
        text.push_str(&format!("\n{}", shots_line(record)));
    }
    if kind == "audio" && duration.is_some_and(|d| d >= SONG_SECONDS) {
        text.push_str(&format!(
            "\n{}",
            crate::sound_map::whole_song_call(&record.id)
        ));
    }
    if let Some(carried) = record.extra.get("renderCredits") {
        let count = carried["sources"].as_array().map_or(0, Vec::len);
        let from: Vec<&str> = ["project", "render"]
            .iter()
            .filter_map(|key| carried["from"][key].as_str())
            .collect();
        text.push_str(&format!(
            "\ncredits kept with the file: {count} from {} (render's .credits.json); a final \
             render of a project that plays it lists them.",
            from.join(" ")
        ));
    }
    text
}

/// `shots: 3: 1) 0-1.25 s 2) 1.25-3.33 s 3) 3.33-4.42 s`, at most 12 of them.
fn shots_line(record: &MediaRecord) -> String {
    if let Some(reason) = record.extra.get("shotsError").and_then(Value::as_str) {
        return format!("shots: not found ({reason})");
    }
    let shots: Vec<DetectedShot> = record
        .extra
        .get("shots")
        .and_then(|shots| serde_json::from_value(shots.clone()).ok())
        .unwrap_or_default();
    if shots.len() < 2 {
        return "shots: 1 (no cuts found)".to_string();
    }
    let seconds = |s: f64| (s * 100.0).round() / 100.0;
    let listed: Vec<String> = shots
        .iter()
        .take(12)
        .enumerate()
        .map(|(i, s)| format!("{}) {}-{} s", i + 1, seconds(s.start), seconds(s.end)))
        .collect();
    let more = match shots.len() > 12 {
        true => format!(" … ({} in all)", shots.len()),
        false => String::new(),
    };
    format!("shots: {}: {}{more}", shots.len(), listed.join(" "))
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_picture_is_copied_and_measured_and_a_broken_one_leaves_nothing() {
        let root = std::env::temp_dir().join(format!("kino-import-{}", Uuid::new_v4()));
        let library = MediaLibrary::open(root.join("media")).unwrap();
        let logo = root.join("My Logo.svg");
        fs::write(
            &logo,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"/>"#,
        )
        .unwrap();
        let broken = root.join("broken.png");
        fs::write(&broken, b"not a picture").unwrap();

        let project = Some("p1".to_string());
        let made = import_media_file(&library, &logo, None, project)
            .await
            .unwrap();
        let saved = library.read_record(&made.record.id).unwrap().unwrap();
        assert_eq!(saved.project_id.as_deref(), Some("p1"));
        assert_eq!(saved.extra["width"], json!(120));
        let text = imported_text(&made, None);
        assert!(text.contains("My Logo.svg (120×60)") && text.contains("layerType:\"image\""));

        let before = fs::read_dir(library.media_root()).unwrap().count();
        let refusal = import_media_file(&library, &broken, None, None).await;
        assert!(
            refusal
                .unwrap_err()
                .to_string()
                .contains("could not be read")
        );
        assert_eq!(fs::read_dir(library.media_root()).unwrap().count(), before);
        fs::remove_dir_all(root).unwrap();
    }

    /// Makes a red clip, see-through on its left half, with FFmpeg; false when it cannot.
    fn half_clip(to: &Path, codec: &[&str]) -> bool {
        Command::new(kino_schema::tools::media_tool("ffmpeg"))
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("color=red:s=160x90:d=0.2:r=10,format=rgba,geq=r=255:g=0:b=0:a=255*gt(X\\,80)")
            .args(codec)
            .arg(to)
            .status()
            .is_ok_and(|s| s.success())
    }

    /// The alpha at the left and the right of a clip's first frame, decoded as kino decodes it.
    fn alpha_sides(clip: &Path) -> (u8, u8) {
        let probe = probe_media(&FfmpegPipeConfig::default(), clip).unwrap();
        assert!(probe.has_alpha, "{}", clip.display());
        let out = Command::new(kino_schema::tools::media_tool("ffmpeg"))
            .args(["-v", "error"])
            .args(probe.alpha_decoder().iter().flat_map(|d| ["-c:v", *d]))
            .arg("-i")
            .arg(clip)
            .args(["-frames:v", "1", "-pix_fmt", "rgba", "-f", "rawvideo", "-"])
            .output()
            .unwrap();
        let at = |x: usize| out.stdout[(45 * 160 + x) * 4 + 3];
        (at(20), at(140))
    }

    #[tokio::test]
    async fn a_see_through_clip_stays_see_through_in_every_copy() {
        let root = std::env::temp_dir().join(format!("kino-import-{}", Uuid::new_v4()));
        let library = MediaLibrary::open(root.join("media")).unwrap();
        let vp9 = [
            "-c:v",
            "libvpx-vp9",
            "-pix_fmt",
            "yuva420p",
            "-auto-alt-ref",
            "0",
        ];
        let prores = [
            "-c:v",
            "prores_ks",
            "-profile:v",
            "4444",
            "-pix_fmt",
            "yuva444p10le",
        ];
        let hevc = [
            "-c:v",
            "hevc_videotoolbox",
            "-allow_sw",
            "1",
            "-alpha_quality",
            "1",
        ];
        let hevc = [&hevc[..], &["-pix_fmt", "bgra", "-tag:v", "hvc1"]].concat();
        for (name, codec) in [
            ("vp9.webm", &vp9[..]),
            ("prores.mov", &prores[..]),
            ("hevc.mov", &hevc[..]),
            ("hevc.mp4", &hevc[..]),
        ] {
            let clip = root.join(name);
            if !half_clip(&clip, codec) {
                println!("skipped {name}: this computer's ffmpeg cannot write it");
                continue;
            }
            let made = import_media_file(&library, &clip, None, None)
                .await
                .unwrap();
            assert!(made.record.id.ends_with(".webm"), "{name}");
            let (left, right) = alpha_sides(&library.media_path(&made.record.id));
            assert!(left < 10 && right > 245, "{name}: {left} {right}");
            // The smaller copy of a file over the limit, too.
            let ffmpeg = FfmpegPipeConfig::default();
            let mut probe = probe_media(&ffmpeg, &clip).unwrap();
            probe.has_alpha |= hevc_has_alpha(&ffmpeg, &clip);
            let Ok(Way::Convert { args, ending, .. }) =
                smaller_copy(name, MAX_CLIP_BYTES * 2, "video", &probe)
            else {
                panic!("{name}: no copy");
            };
            let copy = root.join(format!("copy.{ending}"));
            convert(&ffmpeg, &clip, probe.alpha_decoder(), &args, None, &copy).unwrap();
            let (left, right) = alpha_sides(&copy);
            assert!(left < 10 && right > 245, "copy of {name}: {left} {right}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_smaller_copy_gets_a_smaller_picture_before_it_loses_its_detail() {
        assert_eq!(copy_size(3840, 2160, 30.0, 6e6), Some((1920, 1080)));
        assert_eq!(copy_size(1280, 720, 30.0, 6e6), Some((1280, 720)));
        assert_eq!(copy_size(1920, 1080, 24.0, 638_000.0), Some((888, 500)));
        assert_eq!(copy_size(1080, 1920, 24.0, 638_000.0), Some((500, 888)));
        assert_eq!(copy_size(1920, 1080, 30.0, 100_000.0), None);

        // A 15 minute film of 300 MB: its copy has at most its own 2.8 Mbit/s, not the limit's 4.
        let film = MediaProbe {
            duration_secs: Some(900.0),
            fps: Some(24.0),
            width: Some(4096),
            height: Some(1716),
            ..MediaProbe::default()
        };
        let copy = smaller_copy("film.mp4", 300 << 20, "video", &film);
        let Ok(Way::Convert { args, .. }) = copy else {
            panic!("no copy");
        };
        let at = args.iter().position(|arg| arg == "-maxrate").unwrap();
        assert_eq!(args[at + 1], "2796202");
    }

    #[tokio::test]
    async fn a_model_and_a_rive_file_are_checked_kept_and_answered_with_their_layer() {
        use crate::model_files::cube_glb;
        let root = std::env::temp_dir().join(format!("kino-import-{}", Uuid::new_v4()));
        let library = MediaLibrary::open(root.join("media")).unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = root.join(name);
            fs::write(&path, bytes).unwrap();
            path
        };
        let cube = file("cube.glb", &cube_glb(None, None));
        let made = import_media_file(&library, &cube, None, None)
            .await
            .unwrap();
        assert_eq!(made.record.mime.as_deref(), Some(MODEL_MIME));
        assert_eq!(
            made.record.extra["model"],
            json!({ "triangles": 12, "meshes": 1, "nodes": 1, "materials": 1, "images": 0, "animations": 0 })
        );
        assert!(made.record.id.ends_with(".glb"));

        // An .stl keeps its own type and facts, and its answer says where it can go.
        let tile = file("Tile.STL", &crate::mesh_files::box_stl());
        let made = import_media_file(&library, &tile, None, None)
            .await
            .unwrap();
        assert_eq!(made.record.mime.as_deref(), Some(STL_MIME));
        assert!(made.record.id.ends_with(".stl"));
        let text = imported_text(&made, None);
        assert!(
            text.contains("a 3D model (12 triangles, 2 x 3 x 4 units)")
                && text.contains(&format!(
                    "models:{{thing:\"/api/media/{}\"}}",
                    made.record.id
                ))
                && text.contains("reads only .glb"),
            "{text}"
        );

        let truck = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/test-fixtures/rive/truck.riv");
        let made = import_media_file(&library, &truck, None, None)
            .await
            .unwrap();
        let src = made.record.src.clone().unwrap();
        assert_eq!(made.record.mime.as_deref(), Some(RIVE_MIME));
        let text = imported_text(&made, Some((320.0, 180.0)));
        let (said, edit) = text.split_once(": edit ").unwrap();
        assert_eq!(
            said,
            format!(
                "imported truck.riv as {src}, a Rive file. Play it with kino's Rive player (the \
                 default artboard's first animation; the rive reference shows how to pick another)"
            )
        );
        let op = &serde_json::from_str::<Value>(edit).unwrap()["ops"][0];
        assert_eq!(
            (&op["properties"]["width"], &op["properties"]["height"]),
            (&json!(320), &json!(180))
        );
        assert_eq!(op["properties"]["values"]["file"], json!(src));

        // Refused with the cause and the fix, and nothing is kept.
        let before = fs::read_dir(library.media_root()).unwrap().count();
        let draco = file(
            "draco.glb",
            &cube_glb(Some("KHR_draco_mesh_compression"), None),
        );
        let outside = file("outside.glb", &cube_glb(None, Some("scene.bin")));
        let gltf = file(
            "scene.gltf",
            br#"{"asset":{"version":"2.0"},"buffers":[{"uri":"scene.bin","byteLength":4}]}"#,
        );
        let mut old = fs::read(&truck).unwrap();
        old[4] = 6;
        let old = file("old.riv", &old);
        let not_rive = file("fake.riv", b"not a rive file");
        let flat = file("empty.obj", b"v 0 0 0\n");
        let huge = root.join("huge.stl");
        fs::File::create(&huge).unwrap().set_len(65 << 20).unwrap();
        let fix = "export the model again as one self-contained .glb (textures embedded, no \
                   Draco or meshopt compression, no KTX2 textures).";
        for (path, said) in [
            (draco, format!("This model uses Draco mesh compression (KHR_draco_mesh_compression), which needs a decoder kino does not ship; {fix}")),
            (outside, format!("This model points to another file (scene.bin), which a script layer can't load; {fix}")),
            (gltf, format!("This .gltf points to other files (scene.bin), which a script layer can't load; {fix}")),
            (flat, "This .obj is empty: it holds no triangle with a surface. Export the model again.".to_string()),
            (huge, "This model is 65 MB; a model may be at most 64 MB. Simplify it or shrink its textures.".to_string()),
            (old, "This .riv uses Rive format 6; kino's player reads format 7. Export it again from a current Rive editor.".to_string()),
            (not_rive, "This file is not a Rive file (.riv): it does not start with RIVE. Export it from the Rive editor as a .riv file.".to_string()),
        ] {
            let refusal = import_media_file(&library, &path, None, None).await;
            assert_eq!(
                refusal.unwrap_err().to_string(),
                format!("invalid input: {said}")
            );
        }
        assert_eq!(fs::read_dir(library.media_root()).unwrap().count(), before);

        // A piece's model or Rive file is checked the same way when the piece is imported; its
        // ending must match its type.
        use crate::pieces::piece_media_check;
        let glb = cube_glb(None, None);
        assert_eq!(
            piece_media_check("a.glb", MODEL_MIME, &glb).unwrap()["model"]["meshes"],
            json!(1)
        );
        let stl = crate::mesh_files::box_stl();
        assert_eq!(
            piece_media_check("a.stl", STL_MIME, &stl).unwrap()["model"]["triangles"],
            json!(12)
        );
        let rive = fs::read(&truck).unwrap();
        assert!(
            piece_media_check("a.riv", RIVE_MIME, &rive)
                .unwrap()
                .is_empty()
        );
        // Other kinds must start with their container's bytes, stay within the upload limit, and
        // a font must hold a face (`importPieceMedia`).
        let png = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
        assert!(
            piece_media_check("a.png", "image/png", &png)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            piece_media_check("a.png", "image/png", b"GIF89a").unwrap_err(),
            "The piece file's media/a.png is not really image/png: its first bytes do not match."
        );
        let big = vec![0u8; MAX_UPLOAD_BYTES + 1];
        assert_eq!(
            piece_media_check("a.wav", "audio/wav", &big).unwrap_err(),
            format!("The piece file's media/a.wav is larger than {MAX_UPLOAD_BYTES} bytes.")
        );
        // A clip as large as an import keeps it comes back in with its piece.
        let mut clip = big;
        clip[4..12].copy_from_slice(b"ftypisom");
        assert!(piece_media_check("a.mp4", "video/mp4", &clip).is_ok());
        assert_eq!(
            piece_media_check("a.ttf", "font/ttf", b"not a font").unwrap_err(),
            "The piece file's media/a.ttf does not contain a supported font face."
        );
        assert!(piece_media_check("a.mov", "video/quicktime", b"....ftyp").is_err());
        assert_eq!(
            piece_media_check("a.riv", RIVE_MIME, b"not a rive file").unwrap_err(),
            "This file is not a Rive file (.riv): it does not start with RIVE. Export it from the Rive editor as a .riv file."
        );
        assert_eq!(
            piece_media_check("a.png", MODEL_MIME, &glb).unwrap_err(),
            "The piece file's media/a.png is not a kind kino accepts (model/gltf-binary). Pieces hold images, video, audio, fonts, .cube LUTs, .glb, .stl and .obj models and .riv files."
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_clip_with_sound_keeps_its_waveform_peaks_beside_it() {
        let root = std::env::temp_dir().join(format!("kino-import-{}", Uuid::new_v4()));
        let library = MediaLibrary::open(root.join("media")).unwrap();
        // 1.5 s of picture and a tone (made by ffmpeg, nothing plays); skipped without ffmpeg.
        let clip = root.join("tone.mp4");
        let made = Command::new(kino_schema::tools::media_tool("ffmpeg"))
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x406080:s=160x90:d=1.5",
            ])
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1.5:sample_rate=44100",
            ])
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
            .arg(&clip)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            println!("skipped: ffmpeg is not on this computer");
            fs::remove_dir_all(root).unwrap();
            return;
        }
        let started = std::time::Instant::now();
        let made = import_media_file(&library, &clip, None, None)
            .await
            .unwrap();
        println!(
            "import of a 1.5 s clip: {} ms",
            started.elapsed().as_millis()
        );
        let file = library.media_path(&made.record.id);
        let sidecar = PathBuf::from(format!("{}.peaks", file.display()));
        let saved: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        let data = &saved["data"];
        assert_eq!(saved["retryAt"], json!(0), "{saved}");
        assert_eq!(
            (
                &data["version"],
                &data["available"],
                &data["secondsPerPeak"]
            ),
            (&json!(2), &json!(true), &json!(0.01))
        );
        let peaks = data["peaks"].as_array().unwrap();
        assert!((145..=160).contains(&peaks.len()), "{}", peaks.len());
        assert!(peaks.iter().any(|p| p == &json!(1.0)));
        // A current file is kept as it is.
        let written = fs::metadata(&sidecar).unwrap().modified().unwrap();
        let again =
            crate::audio_peaks::keep_peaks(&FfmpegPipeConfig::default().ffmpeg_path, &file, true);
        assert!(again.available);
        assert_eq!(fs::metadata(&sidecar).unwrap().modified().unwrap(), written);
        // An .ogv (Theora) comes in as an MP4.
        let ogv = root.join("tone.ogv");
        let made = Command::new(kino_schema::tools::media_tool("ffmpeg"))
            .args(["-v", "error", "-i"])
            .arg(&clip)
            .args(["-c:v", "libtheora", "-c:a", "libvorbis"])
            .arg(&ogv)
            .status()
            .is_ok_and(|s| s.success());
        if made {
            let made = import_media_file(&library, &ogv, None, None).await.unwrap();
            assert_eq!(made.record.mime.as_deref(), Some("video/mp4"));
            assert_eq!(made.note.as_deref(), Some("converted to mp4"));
        } else {
            println!("skipped: this ffmpeg writes no Theora");
        }
        fs::remove_dir_all(root).unwrap();
    }
}
