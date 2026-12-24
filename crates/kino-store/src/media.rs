//! Media library metadata, sidecar tracking, share-link access checks, and reference-counted
//! retention.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kino_schema::{Animation, Document};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::atomic::{ensure_private_dir, write_atomic};
use crate::error::{StoreError, StoreResult};
use crate::lock::KeyedSerialQueue;
use crate::shares::Access;

/// Known static sidecar suffixes stored beside `<mediaRoot>/<uuid>.<ext>`.
pub const MEDIA_SIDECAR_SUFFIXES: [&str; 10] = [
    ".peaks",
    ".lufs",
    ".bands",
    ".beats",
    ".song",
    ".sync",
    ".heroes-v1",
    ".people-v1",
    ".subjects-v1",
    ".sounds-v1",
];

/// Dynamic sidecar suffix prefixes (such as `.footage-v2`, `.loudness-v1`, `.lang-base`, `.words-base`).
const DYNAMIC_SIDECAR_PREFIXES: [&str; 7] = [
    ".looks-v",
    ".footage-v",
    ".loudness-v",
    ".heroes-v",
    ".music-v",
    ".lang-",
    ".words-",
];

/// Parsed `/api/media/...` reference from a document layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMediaSource {
    pub id: String,
    pub frame: Option<u32>,
}

/// Media reference summary for one project or piece (`{ id, mediaIds }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaProjectRef {
    pub id: String,
    pub media_ids: Vec<String>,
}

/// Persisted `<mediaRoot>/<id>.json` metadata record (preserves unknown fields losslessly).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_in_projects: Option<Vec<String>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Result of planning media release when a project is permanently deleted.
#[derive(Debug, Clone, PartialEq)]
pub enum ReleaseDecision {
    DeleteFile,
    KeepUpdated(MediaRecord),
}

/// Summary returned by [`MediaLibrary::release_project_media`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseMediaReport {
    pub deleted_media_ids: Vec<String>,
    pub deleted_sidecars: Vec<String>,
    pub cleanup_errors: Vec<String>,
}

/// What knowledge a derived stem/file inherits from its source.
#[derive(Debug, Clone, Copy, Default)]
pub struct CarryHolds {
    pub picture: bool,
    pub language: bool,
    pub words: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CarriedKnowledge {
    pub sidecars: Vec<String>,
    pub fields: Vec<String>,
    pub record_fields: BTreeMap<String, Value>,
}

/// Validate `<uuid>.<ext>` media file ID (`MEDIA_FILE_PATTERN = /^[a-f0-9-]+\.[a-z0-9]+$/`).
pub fn is_valid_media_id(id: &str) -> bool {
    let Some((stem, ext)) = id.split_once('.') else {
        return false;
    };
    if stem.is_empty() || ext.is_empty() || ext.contains('.') {
        return false;
    }
    stem.bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
        && ext.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z'))
}

fn is_valid_share_query_val(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'))
}

/// Parse `/api/media/<id>` or `/api/media/<id>.gif/frames/<n>.png`.
pub fn parse_media_source(source: &str) -> Option<ParsedMediaSource> {
    let rest = source.strip_prefix("/api/media/")?;
    let (path_part, query_part) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };

    if let Some((gif_id, frame_rest)) = path_part.split_once("/frames/") {
        if !gif_id.ends_with(".gif") || !is_valid_media_id(gif_id) {
            return None;
        }
        let num_str = frame_rest.strip_suffix(".png")?;
        if num_str.is_empty() || num_str.len() > 6 {
            return None;
        }
        if num_str.len() > 1 && num_str.starts_with('0') {
            return None;
        }
        if !num_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let frame = num_str.parse::<u32>().ok()?;
        if let Some(q) = query_part {
            let valid_q = if let Some(after_dec) = q.strip_prefix("decoder=") {
                match after_dec.split_once("&share=") {
                    Some((d, s)) => {
                        (1..=4).contains(&d.len())
                            && d.bytes().all(|b| b.is_ascii_digit())
                            && is_valid_share_query_val(s)
                    }
                    None => {
                        (1..=4).contains(&after_dec.len())
                            && after_dec.bytes().all(|b| b.is_ascii_digit())
                    }
                }
            } else if let Some(s) = q.strip_prefix("share=") {
                is_valid_share_query_val(s)
            } else {
                false
            };
            if !valid_q {
                return None;
            }
        }
        return Some(ParsedMediaSource {
            id: gif_id.to_string(),
            frame: Some(frame),
        });
    }

    if !is_valid_media_id(path_part) {
        return None;
    }
    if let Some(q) = query_part {
        let s = q.strip_prefix("share=")?;
        if !is_valid_share_query_val(s) {
            return None;
        }
    }
    Some(ParsedMediaSource {
        id: path_part.to_string(),
        frame: None,
    })
}

fn collect_media_ids_from_value(val: &Value, ids: &mut BTreeSet<String>) {
    match val {
        Value::String(s) => {
            if let Some(parsed) = parse_media_source(s) {
                ids.insert(parsed.id);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_media_ids_from_value(item, ids);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_media_ids_from_value(v, ids);
            }
        }
        _ => {}
    }
}

/// Media an animation reads: a LUT effect's `.cube` file, a program's 3D models, a picture used
/// as a fill.
fn collect_media_ids_from_animations(animations: &[Animation], ids: &mut BTreeSet<String>) {
    for animation in animations {
        match animation {
            Animation::Effect(effect) => {
                for value in effect
                    .to
                    .values()
                    .chain(effect.from.iter().flatten().map(|(_, v)| v))
                {
                    collect_media_ids_from_value(value, ids);
                }
                let models = effect
                    .models
                    .values()
                    .filter_map(|src| parse_media_source(src));
                ids.extend(models.map(|media| media.id));
            }
            Animation::In(timed) | Animation::Out(timed) | Animation::Custom(timed) => {
                for value in timed.from.values().chain(timed.to.values()) {
                    collect_media_ids_from_value(value, ids);
                }
            }
            Animation::Composed(group) => {
                collect_media_ids_from_animations(&group.animations, ids);
            }
            _ => {}
        }
    }
}

/// Extract every uploaded media ID referenced anywhere in `document`.
/// Includes layer `src`, `fontSource`, `textStyleRanges`, `lineArt.src`, LUT `.cube` effects,
/// script layer image inputs, and `componentOverrides`.
pub fn document_media_ids(document: &Document) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for scene in &document.scenes {
        collect_media_ids_from_animations(&scene.background_animations, &mut ids);
        for layer in &scene.layers {
            if let Some(parsed) = parse_media_source(&layer.src) {
                ids.insert(parsed.id);
            }
            if let Some(parsed) = parse_media_source(&layer.font_source) {
                ids.insert(parsed.id);
            }
            if let Some(ref ranges) = layer.text_style_ranges {
                for r in ranges {
                    if let Some(ref fs) = r.style.font_source
                        && let Some(parsed) = parse_media_source(fs)
                    {
                        ids.insert(parsed.id);
                    }
                }
            }
            if let Some(line_art_src) = layer
                .extra
                .get("lineArt")
                .and_then(|v| v.get("src"))
                .and_then(Value::as_str)
                && let Some(parsed) = parse_media_source(line_art_src)
            {
                ids.insert(parsed.id);
            }
            collect_media_ids_from_animations(&layer.animations, &mut ids);
            if let Some(effects) = layer.extra.get("effects") {
                collect_media_ids_from_value(effects, &mut ids);
            }
            if let Some(ref values) = layer.values {
                for v in values.values() {
                    collect_media_ids_from_value(v, &mut ids);
                }
            }
            if let Some(ref overrides) = layer.component_overrides {
                for fields in overrides.values() {
                    for v in fields.values() {
                        collect_media_ids_from_value(v, &mut ids);
                    }
                }
            }
        }
    }
    ids
}

/// True when a share link for `project_id` is allowed to read/use this media record.
pub fn media_allowed_in(entry: &MediaRecord, project_id: &str) -> bool {
    entry.project_id.as_deref() == Some(project_id)
        || entry
            .used_in_projects
            .as_deref()
            .is_some_and(|list| list.iter().any(|p| p == project_id))
}

/// Return an updated record with `project_id` appended to `used_in_projects`, or `None` when
/// the record already grants `project_id` permission (skipping unnecessary writes).
pub fn record_project_use(entry: &MediaRecord, project_id: &str) -> Option<MediaRecord> {
    if media_allowed_in(entry, project_id) {
        return None;
    }
    let mut updated = entry.clone();
    let used = updated.used_in_projects.get_or_insert_with(Vec::new);
    used.push(project_id.to_string());
    Some(updated)
}

/// Plan retention or deletion of a media record after `project_id` is permanently deleted.
pub fn released_media_record(
    entry: &MediaRecord,
    project_id: &str,
    surviving_refs: &[MediaProjectRef],
    removed_ids: &BTreeSet<String>,
) -> Option<ReleaseDecision> {
    let used = entry.used_in_projects.as_deref().unwrap_or(&[]);
    let touched = entry.project_id.as_deref() == Some(project_id)
        || used.iter().any(|p| p == project_id)
        || removed_ids.contains(&entry.id);
    if !touched {
        return None;
    }

    let live_ids: HashSet<&str> = surviving_refs.iter().map(|p| p.id.as_str()).collect();
    let mut retained: Vec<String> = Vec::new();
    let mut retained_set: HashSet<String> = HashSet::new();

    if let Some(ref owner) = entry.project_id
        && owner != project_id
        && live_ids.contains(owner.as_str())
        && retained_set.insert(owner.clone())
    {
        retained.push(owner.clone());
    }
    for id in used {
        if id != project_id && live_ids.contains(id.as_str()) && retained_set.insert(id.clone()) {
            retained.push(id.clone());
        }
    }
    for proj in surviving_refs {
        if proj.media_ids.iter().any(|m| m == &entry.id) && retained_set.insert(proj.id.clone()) {
            retained.push(proj.id.clone());
        }
    }

    if retained.is_empty() {
        return Some(ReleaseDecision::DeleteFile);
    }

    let mut updated = entry.clone();
    let keep_owner = entry
        .project_id
        .as_deref()
        .filter(|owner| *owner != project_id && live_ids.contains(*owner))
        .map(str::to_string);
    updated.project_id = keep_owner;
    updated.used_in_projects = Some(retained);
    Some(ReleaseDecision::KeepUpdated(updated))
}

/// True when `file_name` is a known or dynamic sidecar file belonging to `media_id`.
pub fn is_sidecar_of(media_id: &str, file_name: &str) -> bool {
    let Some(suffix) = file_name.strip_prefix(media_id) else {
        return false;
    };
    if suffix.is_empty() || suffix == ".json" || suffix.ends_with(".tmp") {
        return false;
    }
    MEDIA_SIDECAR_SUFFIXES.contains(&suffix)
        || DYNAMIC_SIDECAR_PREFIXES
            .iter()
            .any(|prefix| suffix.starts_with(prefix))
}

/// Serialized media library backed by `<dataRoot>/media/`.
#[derive(Debug, Clone)]
pub struct MediaLibrary {
    media_root: PathBuf,
    record_writes: Arc<KeyedSerialQueue>,
}

impl MediaLibrary {
    pub fn open(media_root: impl Into<PathBuf>) -> StoreResult<Self> {
        let root = media_root.into();
        ensure_private_dir(&root)?;
        Ok(Self {
            media_root: root,
            record_writes: Arc::new(KeyedSerialQueue::new()),
        })
    }

    pub fn media_root(&self) -> &Path {
        &self.media_root
    }

    pub fn media_path(&self, id: &str) -> PathBuf {
        self.media_root.join(id)
    }

    pub fn record_path(&self, id: &str) -> PathBuf {
        self.media_root.join(format!("{id}.json"))
    }

    pub fn sidecar_path(&self, id: &str, suffix: &str) -> PathBuf {
        self.media_root.join(format!("{id}{suffix}"))
    }

    /// Atomically write `<mediaRoot>/<id>.json` (`0o600`).
    pub async fn write_record(&self, id: &str, record: &MediaRecord) -> StoreResult<()> {
        if !is_valid_media_id(id) {
            return Err(StoreError::media("Invalid media ID."));
        }
        let path = self.record_path(id);
        let bytes = serde_json::to_vec(record)?;
        self.record_writes
            .run(id, || async move {
                write_atomic(&path, &bytes)?;
                Ok(())
            })
            .await
    }

    /// Read a single `<mediaRoot>/<id>.json` record (`Ok(None)` when missing).
    pub fn read_record(&self, id: &str) -> StoreResult<Option<MediaRecord>> {
        if !is_valid_media_id(id) {
            return Err(StoreError::media("Invalid media ID."));
        }
        let path = self.record_path(id);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let record: MediaRecord = serde_json::from_str(&text)?;
        Ok(Some(record))
    }

    /// List all readable `<id>.json` records in `media_root`, skipping corrupted entries gracefully.
    /// They come sorted by id: a folder is listed in another order on each disk and system.
    pub fn read_all_records(&self) -> StoreResult<Vec<MediaRecord>> {
        let entries = match fs::read_dir(&self.media_root) {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let mut records = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.ends_with(".json") {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path()) else {
                continue;
            };
            if let Ok(rec) = serde_json::from_str::<MediaRecord>(&text) {
                records.push(rec);
            }
        }
        records.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(records)
    }

    /// Per-ID serialized atomic read-modify-rename update for `<mediaRoot>/<id>.json`.
    pub async fn update_record<F>(&self, id: &str, transform: F) -> StoreResult<Option<MediaRecord>>
    where
        F: FnOnce(&MediaRecord) -> Option<MediaRecord>,
    {
        if !is_valid_media_id(id) {
            return Err(StoreError::media("Invalid media ID."));
        }
        let path = self.record_path(id);
        self.record_writes
            .run(id, || async move {
                let text = match fs::read_to_string(&path) {
                    Ok(t) => t,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(err) => return Err(err.into()),
                };
                let current: MediaRecord = serde_json::from_str(&text)?;
                let Some(next) = transform(&current) else {
                    return Ok(Some(current));
                };
                let bytes = serde_json::to_vec(&next)?;
                write_atomic(&path, &bytes)?;
                Ok(Some(next))
            })
            .await
    }

    /// Record that `project_id` uses each media ID in `ids`.
    pub async fn note_media_use(
        &self,
        project_id: &str,
        ids: &BTreeSet<String>,
    ) -> StoreResult<()> {
        for id in ids {
            if !is_valid_media_id(id) {
                continue;
            }
            let _ = self
                .update_record(id, |entry| record_project_use(entry, project_id))
                .await;
        }
        Ok(())
    }

    /// Record all media references used across `documents` for `project_id`.
    pub async fn remember_media_use(
        &self,
        project_id: &str,
        documents: &[&Document],
    ) -> StoreResult<()> {
        let mut all = BTreeSet::new();
        for doc in documents {
            all.extend(document_media_ids(doc));
        }
        self.note_media_use(project_id, &all).await
    }

    /// Compute the set of media IDs a share link may access (`None` for the local owner).
    pub fn allowed_media(
        &self,
        access: &Access,
        project_document: Option<&Document>,
    ) -> StoreResult<Option<BTreeSet<String>>> {
        if access.manage_shares {
            return Ok(None);
        }
        let Some(ref project_id) = access.project_id else {
            return Ok(Some(BTreeSet::new()));
        };
        let mut ids = match project_document {
            Some(doc) => document_media_ids(doc),
            None => BTreeSet::new(),
        };
        for rec in self.read_all_records()? {
            if media_allowed_in(&rec, project_id) {
                ids.insert(rec.id);
            }
        }
        Ok(Some(ids))
    }

    /// Verify that every media ID referenced in `document` is permitted for `access`.
    pub fn assert_media_access(
        &self,
        document: &Document,
        access: &Access,
        current_project_document: Option<&Document>,
    ) -> StoreResult<()> {
        let Some(allowed) = self.allowed_media(access, current_project_document)? else {
            return Ok(());
        };
        for id in document_media_ids(document) {
            if !allowed.contains(&id) {
                return Err(StoreError::forbidden(
                    "This link cannot use media from another file.",
                ));
            }
        }
        Ok(())
    }

    /// Reference-counted cleanup after a project is permanently deleted.
    /// Deletes unreferenced media bytes, `<id>.json`, ALL known/dynamic sidecars
    /// (`.peaks`, `.lufs`, `.bands`, `.beats`, `.song`, `.sync`, `.heroes-v1`, `.people-v1`,
    /// `.subjects-v1`, `.sounds-v1`, `.footage-v*`, `.loudness-v*`, `.heroes-v*`, `.lang-*`, `.words-*`),
    /// and `<dataRoot>/media-frames/<id>`.
    pub async fn release_project_media(
        &self,
        project_id: &str,
        removed_ids: &BTreeSet<String>,
        surviving_refs: &[MediaProjectRef],
    ) -> StoreResult<ReleaseMediaReport> {
        let mut report = ReleaseMediaReport::default();
        let entries = match fs::read_dir(&self.media_root) {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(report),
            Err(err) => return Err(err.into()),
        };

        let mut all_names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        all_names.sort();

        let record_names: Vec<String> = all_names
            .iter()
            .filter(|name| name.strip_suffix(".json").is_some_and(is_valid_media_id))
            .cloned()
            .collect();

        for rec_name in record_names {
            let id = rec_name.trim_end_matches(".json").to_string();
            let media_root = self.media_root.clone();
            let all_names_snapshot = all_names.clone();

            let outcome: StoreResult<Option<(bool, Vec<String>)>> = self
                .record_writes
                .run(&id, || async {
                    let rec_path = media_root.join(format!("{id}.json"));
                    let text = match fs::read_to_string(&rec_path) {
                        Ok(t) => t,
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                        Err(err) => return Err(err.into()),
                    };
                    let entry: MediaRecord = serde_json::from_str(&text)?;
                    if entry.id != id {
                        return Err(StoreError::media(format!(
                            "Media record {id} has a different ID."
                        )));
                    }
                    let Some(decision) =
                        released_media_record(&entry, project_id, surviving_refs, removed_ids)
                    else {
                        return Ok(None);
                    };
                    match decision {
                        ReleaseDecision::DeleteFile => {
                            let base = media_root.join(&id);
                            let _ = fs::remove_file(&base);
                            let _ = fs::remove_file(&rec_path);
                            let mut deleted_sidecars = Vec::new();
                            // Remove all known static sidecars explicitly
                            for suffix in MEDIA_SIDECAR_SUFFIXES {
                                let sidecar = media_root.join(format!("{id}{suffix}"));
                                if sidecar.exists() && fs::remove_file(&sidecar).is_ok() {
                                    deleted_sidecars.push(format!("{id}{suffix}"));
                                }
                            }
                            // Remove any dynamic sidecars discovered in media_root
                            for candidate in &all_names_snapshot {
                                if is_sidecar_of(&id, candidate) {
                                    let p = media_root.join(candidate);
                                    if p.exists() && fs::remove_file(&p).is_ok() {
                                        deleted_sidecars.push(candidate.clone());
                                    }
                                }
                            }
                            // Remove decoded frame cache `<dataRoot>/media-frames/<id>`
                            if let Some(data_root) = media_root.parent() {
                                let frames_dir = data_root.join("media-frames").join(&id);
                                if frames_dir.exists() {
                                    let _ = fs::remove_dir_all(&frames_dir);
                                }
                            }
                            Ok(Some((true, deleted_sidecars)))
                        }
                        ReleaseDecision::KeepUpdated(updated) => {
                            let bytes = serde_json::to_vec(&updated)?;
                            write_atomic(&rec_path, &bytes)?;
                            Ok(Some((false, Vec::new())))
                        }
                    }
                })
                .await;

            match outcome {
                Ok(Some((true, sidecars))) => {
                    report.deleted_media_ids.push(id);
                    report.deleted_sidecars.extend(sidecars);
                }
                Ok(_) => {}
                Err(_) => {
                    report.cleanup_errors.push(format!(
                        "Could not release media {id}. Its remaining files were kept for recovery."
                    ));
                }
            }
        }

        Ok(report)
    }

    /// Copy valid picture/language/word sidecars and fields from `from_id` to `to_id`.
    pub fn carry_knowledge(
        &self,
        from_id: &str,
        to_id: &str,
        holds: CarryHolds,
    ) -> StoreResult<CarriedKnowledge> {
        let mut carried = CarriedKnowledge::default();
        if from_id.is_empty() || to_id.is_empty() || from_id == to_id {
            return Ok(carried);
        }
        let entries = match fs::read_dir(&self.media_root) {
            Ok(rd) => rd,
            Err(_) => return Ok(carried),
        };
        let names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        let existing: HashSet<&str> = names.iter().map(String::as_str).collect();
        let prefix = format!("{from_id}.");

        for file in &names {
            let Some(suffix) = file.strip_prefix(&prefix) else {
                continue;
            };
            if suffix.ends_with(".tmp") {
                continue;
            }
            let keep_sidecar = (holds.picture
                && (suffix.starts_with("footage-v")
                    || suffix.starts_with("people-v")
                    || suffix.starts_with("subjects-v")))
                || (holds.language && suffix.starts_with("lang-"))
                || (holds.words && suffix.starts_with("words-"));
            if !keep_sidecar {
                continue;
            }
            let target_name = format!("{to_id}.{suffix}");
            if existing.contains(target_name.as_str()) {
                continue;
            }
            if fs::copy(
                self.media_root.join(file),
                self.media_root.join(&target_name),
            )
            .is_ok()
            {
                carried.sidecars.push(suffix.to_string());
            }
        }

        if holds.picture
            && let Ok(Some(rec)) = self.read_record(from_id)
        {
            for field in ["busy", "edges", "flat", "burnedText", "shots", "shotCuts"] {
                if let Some(val) = rec.extra.get(field) {
                    carried.fields.push(field.to_string());
                    carried.record_fields.insert(field.to_string(), val.clone());
                }
            }
        }

        Ok(carried)
    }

    /// Remove library files, records, and all sidecars for uncommitted generated media IDs.
    pub fn drop_made_media(&self, ids: &[String]) -> StoreResult<Vec<String>> {
        let entries = match fs::read_dir(&self.media_root) {
            Ok(rd) => rd,
            Err(_) => return Ok(Vec::new()),
        };
        let names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        let mut removed = Vec::new();
        let mut seen = HashSet::new();
        for id in ids {
            if !is_valid_media_id(id) || !seen.insert(id.as_str()) {
                continue;
            }
            let prefix = format!("{id}.");
            for file in &names {
                if file == id || file.starts_with(&prefix) {
                    let _ = fs::remove_file(self.media_root.join(file));
                }
            }
            removed.push(id.clone());
        }
        Ok(removed)
    }
}
