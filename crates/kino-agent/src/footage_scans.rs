//! The footage finder's kept scans (`backend/footage-finder/score.mjs` readScan, scanFootage's
//! save, pruneScans) and the media the cue and variety lines read from them
//! (`service-soundtrack.mjs cueMediaFor`).
//!
//! A scan is the candidate shots found in one found video: `<data>/footage/scans/<id>.json` (the
//! original's shape: `{version, id, title, want, scannedAt, windows, vision, model, drawn, marks,
//! matchShown, matchBest, matchBar, skipped, sheet, shots: [{n, start, end, motion, face, match,
//! score, base, flags, luma?, subject?, figure?, moving?, vector?}]}`) beside its sheet `<id>.jpg`.
//! The folder holds at most 300 files and 200 MB: whole scans go, the least recently used first
//! (reading a scan marks it used), and the ids a project noted or imported stay.
//!
//! A parsed scan is kept in memory while its file's size and modified time stay the same (the
//! newest 32 scans), so a check and a look of one project parse each scan once.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use kino_schema::{Document, LayerType};
use kino_store::{AgentState, MediaRecord};
use serde_json::{Value, json};

use crate::AgentService;

/// The saved scan's shape version (`score.mjs SCAN_VERSION`); the footage finder's scans
/// (`footage_finder`) are saved in it.
pub(crate) const SCAN_VERSION: u64 = 5;
/// Most files the scans folder keeps (`SCAN_FILES_MOST`).
pub(crate) const SCAN_FILES_MOST: usize = 300;
/// Most bytes the scans folder keeps (`SCAN_BYTES_MOST`).
pub(crate) const SCAN_BYTES_MOST: u64 = 200 * 1024 * 1024;
/// Parsed scans kept in memory.
const KEPT_MOST: usize = 32;
/// Flags a clean shot may carry (`TAG_ONLY`): a tag, never a reason to skip it.
const TAG_ONLY: [&str; 2] = ["logo", "dark"];

/// The folder saved scans live in (`scansFolder`).
pub(crate) fn scans_folder(data_dir: &Path) -> PathBuf {
    data_dir.join("footage").join("scans")
}

/// `SCAN_ID`: 1 to 64 letters, digits, `_` or `-`.
pub(crate) fn is_scan_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A found video's scan id: its candidate id without `clip:` (`scanIdOf`).
pub(crate) fn scan_id_of(candidate_id: &str) -> &str {
    candidate_id.strip_prefix("clip:").unwrap_or(candidate_id)
}

fn scan_path(data_dir: &Path, id: &str, extension: &str) -> Option<PathBuf> {
    is_scan_id(id).then(|| scans_folder(data_dir).join(format!("{id}.{extension}")))
}

/// A scan's sheet, `<id>.jpg` beside its json: pruned with it as one scan.
pub(crate) fn sheet_path(data_dir: &Path, id: &str) -> Option<PathBuf> {
    scan_path(data_dir, id, "jpg")
}

struct Kept {
    size: u64,
    modified: SystemTime,
    used: u64,
    scan: Arc<Value>,
}

/// Parsed scans by file, with the size and modified time they were read at.
static KEPT: LazyLock<Mutex<(u64, HashMap<PathBuf, Kept>)>> =
    LazyLock::new(|| Mutex::new((0, HashMap::new())));

fn stamp(file: &Path) -> Option<(u64, SystemTime)> {
    let meta = fs::metadata(file).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// A saved scan, or `None` (`readScan`). Reading it marks it used, so the cap removes it last.
pub(crate) fn read_scan(data_dir: &Path, id: &str) -> Option<Arc<Value>> {
    let file = scan_path(data_dir, id, "json")?;
    let (size, modified) = stamp(&file)?;
    let kept = {
        let kept = KEPT.lock().ok()?;
        kept.1
            .get(&file)
            .filter(|entry| entry.size == size && entry.modified == modified)
            .map(|entry| Arc::clone(&entry.scan))
    };
    let scan = match kept {
        Some(scan) => scan,
        None => Arc::new(serde_json::from_slice(&fs::read(&file).ok()?).ok()?),
    };
    let now = SystemTime::now();
    let _ = fs::File::options()
        .write(true)
        .open(&file)
        .and_then(|handle| {
            handle.set_times(fs::FileTimes::new().set_accessed(now).set_modified(now))
        });
    if let (Some((size, modified)), Ok(mut kept)) = (stamp(&file), KEPT.lock()) {
        kept.0 += 1;
        let used = kept.0;
        kept.1.insert(
            file,
            Kept {
                size,
                modified,
                used,
                scan: Arc::clone(&scan),
            },
        );
        if kept.1.len() > KEPT_MOST
            && let Some(oldest) = kept
                .1
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(path, _)| path.clone())
        {
            kept.1.remove(&oldest);
        }
    }
    Some(scan)
}

/// Saves `scan` as `id` (`<id>.json`, written whole then renamed) and keeps the folder within its
/// limits, leaving `keep` and `id` (scanFootage's save). Answers the ids the cap removed.
pub(crate) fn keep_scan(
    data_dir: &Path,
    id: &str,
    scan: &Value,
    keep: &[String],
) -> std::io::Result<Vec<String>> {
    let file = scan_path(data_dir, id, "json").ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("\"{id}\" is not a scan id."),
        )
    })?;
    fs::create_dir_all(scans_folder(data_dir))?;
    let part = file.with_extension("json.part");
    fs::write(&part, serde_json::to_vec(scan)?)?;
    fs::rename(&part, &file)?;
    let mut kept: Vec<String> = keep.to_vec();
    kept.push(id.to_string());
    Ok(prune_scans(
        data_dir,
        &kept,
        SCAN_FILES_MOST,
        SCAN_BYTES_MOST,
    ))
}

/// Keeps the scans folder within `max_files` and `max_bytes`: whole scans (the .json and its
/// sheet) go, the least recently used first; ids in `keep` never go (`pruneScans`). Answers the
/// ids removed.
pub(crate) fn prune_scans(
    data_dir: &Path,
    keep: &[String],
    max_files: usize,
    max_bytes: u64,
) -> Vec<String> {
    let folder = scans_folder(data_dir);
    let Ok(names) = fs::read_dir(&folder) else {
        return Vec::new();
    };
    // id -> (files, bytes, used)
    let mut scans: HashMap<String, (Vec<PathBuf>, u64, SystemTime)> = HashMap::new();
    for entry in names.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name
            .strip_suffix(".json")
            .or_else(|| name.strip_suffix(".jpg"))
            .filter(|id| is_scan_id(id))
        else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let scan = scans
            .entry(id.to_string())
            .or_insert_with(|| (Vec::new(), 0, SystemTime::UNIX_EPOCH));
        scan.0.push(entry.path());
        scan.1 += meta.len();
        if name.ends_with(".json") {
            scan.2 = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        }
    }
    let mut files: usize = scans.values().map(|scan| scan.0.len()).sum();
    let mut bytes: u64 = scans.values().map(|scan| scan.1).sum();
    let mut order: Vec<_> = scans.into_iter().collect();
    order.sort_by(|a, b| (a.1).2.cmp(&(b.1).2).then(a.0.cmp(&b.0)));
    let mut removed = Vec::new();
    for (id, (paths, size, _)) in order {
        if files <= max_files && bytes <= max_bytes {
            break;
        }
        if keep.contains(&id) {
            continue;
        }
        for path in &paths {
            let _ = fs::remove_file(path);
        }
        files -= paths.len();
        bytes -= size;
        removed.push(id);
    }
    removed
}

/// A shot with no flag but a tag (`cleanShot`).
fn clean_shot(shot: &Value) -> bool {
    shot["flags"].as_array().is_none_or(|flags| {
        flags
            .iter()
            .all(|flag| flag.as_str().is_some_and(|f| TAG_ONLY.contains(&f)))
    })
}

/// A scanned shot's tags `{light, size, face}` (cueMediaFor's `tags`).
fn shot_tags(shot: &Value) -> Value {
    let luma = shot["luma"].as_f64().filter(|v| v.is_finite());
    let subject = shot
        .get("subject")
        .filter(|s| !s.is_null() && s != &&Value::Bool(false));
    let face_kind = subject.is_some_and(|s| s["kind"] == "face");
    let face = shot["face"].as_f64().filter(|v| v.is_finite());
    let size = subject.map(|s| {
        s["share"]
            .as_f64()
            .map_or(Value::Null, |share| json!(share * 100.0))
    });
    json!({
        "light": luma.map(|l| (l * 255.0 + 0.5).floor()),
        "size": size.unwrap_or(Value::Null),
        "face": (face.is_some() || face_kind).then(|| face.is_some_and(|f| f > 0.0) || face_kind),
    })
}

/// `${value}` of a JSON number or word.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number
            .as_f64()
            .map(kino_blocks::footage_plan::js_num)
            .unwrap_or_default(),
        Value::Null => "undefined".to_string(),
        other => other.to_string(),
    }
}

/// What the cue and variety lines read from the kept scans (`cueMediaFor`).
#[derive(Debug, Default)]
pub(crate) struct CueMedia {
    /// The scan tags of the shot each read media ref was imported from.
    tags: HashMap<String, Value>,
    /// The scanned shots of this video's found videos that no file of the board or the main scene
    /// plays: `[{label, tags}]`.
    pub pool: Vec<Value>,
}

impl CueMedia {
    /// The scan tags of the shot `src` was imported from, or `None`.
    pub(crate) fn tags_of(&self, src: &str) -> Option<Value> {
        self.tags.get(src).cloned()
    }

    /// The pool's labels (`gs shot 4`).
    pub(crate) fn labels(&self) -> Vec<String> {
        self.pool
            .iter()
            .filter_map(|entry| entry["label"].as_str().map(str::to_string))
            .collect()
    }
}

/// A media ref's record: a library src (`/api/media/<id>`) or a bare id.
pub(crate) fn record_of(svc: &AgentService, src: &str) -> Option<MediaRecord> {
    let id = kino_store::parse_media_source(src)
        .map(|parsed| parsed.id)
        .unwrap_or_else(|| src.to_string());
    if !kino_store::is_valid_media_id(&id) {
        return None;
    }
    svc.media().read_record(&id).ok().flatten()
}

/// The footage record of a media ref: `(found video id, shot number)`.
fn footage_of(record: &MediaRecord) -> Option<(String, Value)> {
    let footage = record.extra.get("footage").filter(|f| f.is_object())?;
    Some((text_of(&footage["candidate"]), footage["shot"].clone()))
}

/// A JSON value JS reads as true: not null, false, 0 or "".
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// The scene's variety line, or "" with nothing to say (`varietyLineFor`). The style bible's moves
/// and moments are the declared motifs. Files are named from their saved records (only the files
/// the scene plays); the scanned shots no layer plays are read only when the edit is narrow. A
/// receipt (`only_narrow`) prints it only when the edit is narrow, so a small edit's answer stays
/// small.
pub(crate) fn variety_line_for(
    svc: &AgentService,
    doc: &Document,
    state: &AgentState,
    scene: &kino_schema::Scene,
    only_narrow: bool,
) -> String {
    let first = kino_quality::variety_facts(scene, &[], &|_| None);
    if first.shots == 0 && first.cards.is_empty() {
        return String::new();
    }
    // Where each footage file came from, read once from its saved media record (no decoding): a
    // found video's id and title, and where the file starts in it.
    let last_part = |src: &str| src.rsplit('/').next().unwrap_or(src).to_string();
    let mut names: HashMap<String, String> = HashMap::new();
    let mut origins: HashMap<String, kino_quality::Origin> = HashMap::new();
    for file in first
        .breadth
        .iter()
        .flat_map(|breadth| breadth.files.iter())
    {
        let record = record_of(svc, &file.src);
        let name = record
            .as_ref()
            .and_then(|record| record.name.clone())
            .unwrap_or_else(|| last_part(&file.src));
        names.insert(file.src.clone(), name);
        let Some(record) = record else {
            continue;
        };
        let footage = record.extra.get("footage").filter(|f| truthy(f));
        let credit = record.extra.get("credit").cloned().unwrap_or(Value::Null);
        let id = footage
            .map(|footage| &footage["candidate"])
            .filter(|id| !id.is_null())
            .unwrap_or(&credit["id"]);
        if !truthy(id) {
            continue;
        }
        let offset = match footage {
            Some(footage) => footage["start"].as_f64().filter(|start| start.is_finite()),
            None => Some(0.0),
        };
        origins.insert(
            file.src.clone(),
            kino_quality::Origin {
                id: text_of(id),
                title: credit["title"].as_str().map(str::to_string),
                offset,
            },
        );
    }
    let origin_of = |src: &str| origins.get(src).cloned();
    if only_narrow
        && kino_quality::variety_narrow(&kino_quality::variety_facts(scene, &[], &origin_of))
            .is_empty()
    {
        return String::new();
    }
    let style = state.brief.as_ref().map(|brief| &brief["style"]);
    let declared: Vec<String> = ["moves", "moments"]
        .iter()
        .flat_map(|key| {
            style
                .and_then(|style| style[*key].as_array())
                .into_iter()
                .flatten()
        })
        .filter(|entry| truthy(&entry["tag"]))
        .map(|entry| text_of(&entry["tag"]))
        .collect();
    let facts = kino_quality::variety_facts(scene, &declared, &origin_of);
    let pool = if kino_quality::variety_narrow(&facts).is_empty() {
        Vec::new()
    } else {
        cue_media_for(svc, doc, state).labels()
    };
    let name_of = |src: &str| names.get(src).cloned().unwrap_or_else(|| last_part(src));
    kino_quality::variety_line(&facts, &name_of, &pool)
}

/// The tags, and the scanned shots no file of the board or the main scene plays, from the saved
/// scans of the project's found videos (saved scans only, never a scan): `cueMediaFor`. Reads
/// nothing when the project found no scanned video.
pub(crate) fn cue_media_for(svc: &AgentService, doc: &Document, state: &AgentState) -> CueMedia {
    let candidates: Vec<&Value> = state
        .extra
        .get("footage")
        .and_then(|footage| footage["candidates"].as_array())
        .map(|list| {
            list.iter()
                .filter(|entry| {
                    entry
                        .get("scan")
                        .is_some_and(|scan| !scan.is_null() && scan != &Value::Bool(false))
                })
                .collect()
        })
        .unwrap_or_default();
    if candidates.is_empty() {
        return CueMedia::default();
    }
    let data_dir = &svc.config().data_dir;
    let mut scans: Vec<(String, String, Arc<Value>)> = Vec::new();
    for candidate in candidates {
        let id = text_of(&candidate["id"]);
        let Some(scan) = read_scan(data_dir, scan_id_of(&id)) else {
            continue;
        };
        if scan["shots"]
            .as_array()
            .is_some_and(|shots| !shots.is_empty())
        {
            scans.retain(|(other, _, _)| *other != id);
            scans.push((id, text_of(&candidate["code"]), scan));
        }
    }
    // The board's shots and the main scene's clips, each read once.
    let main = doc.scenes.iter().find(|scene| !scene.is_component);
    let refs: Vec<&str> = doc
        .board
        .iter()
        .flat_map(|board| board.shots.iter().map(|shot| shot.media.as_str()))
        .chain(main.into_iter().flat_map(|scene| {
            scene
                .layers
                .iter()
                .filter(|layer| layer.layer_type == LayerType::Video)
                .map(|layer| layer.src.as_str())
        }))
        .collect();
    let mut footage: HashMap<&str, Option<(String, Value)>> = HashMap::new();
    for src in &refs {
        footage
            .entry(src)
            .or_insert_with(|| record_of(svc, src).as_ref().and_then(footage_of));
    }
    let used: Vec<String> = footage
        .values()
        .flatten()
        .map(|(candidate, shot)| format!("{candidate}#{}", text_of(shot)))
        .collect();
    let same_n = |a: &Value, b: &Value| match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b && !a.is_null(),
    };
    let mut media = CueMedia::default();
    for (src, found) in &footage {
        let Some((candidate, n)) = found else {
            continue;
        };
        let shot = scans
            .iter()
            .find(|(id, _, _)| id == candidate)
            .and_then(|(_, _, scan)| {
                scan["shots"]
                    .as_array()?
                    .iter()
                    .find(|shot| same_n(&shot["n"], n))
                    .cloned()
            });
        if let Some(shot) = shot {
            media.tags.insert((*src).to_string(), shot_tags(&shot));
        }
    }
    for (id, code, scan) in &scans {
        for shot in scan["shots"].as_array().into_iter().flatten() {
            let n = text_of(&shot["n"]);
            if used.contains(&format!("{id}#{n}")) || !clean_shot(shot) {
                continue;
            }
            media
                .pool
                .push(json!({"label": format!("{code} shot {n}"), "tags": shot_tags(shot)}));
        }
    }
    media
}
