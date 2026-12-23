//! O(1) `store.json` persistence engine.
//!
//! Key guarantees:
//! - In-memory frozen cache keyed by `FileStamp` (`ino:size:mtime_nsec`), avoiding re-parses.
//! - Per-project document JSON cached as `Arc<Box<RawValue>>`, so editing 1 project in a
//!   20-project store serializes ONLY that 1 document (`storeDocumentTexts == 1`).
//! - Optimistic concurrency (`expected_revision`) with optional 3-way merge callback (`MergeFn`)
//!   and built-in field/scene/layer merge fallback.
//! - Idempotent `operationReceipts` keyed by `{id, scope, fingerprint}`.
//! - Durable revision history archiving (`project-history/<historyId>/<rev>.json`) before commit,
//!   pruned post-commit to `historyRevisions U deletedScenes U operationReceipts`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use chrono::Utc;
use kino_schema::{
    CommentRecord, DELETED_SCENES_LIMIT, DOCUMENT_VERSION, DeletedScenes, Document, EasingSpec,
    FolderRecord, HISTORY_LIMIT, MAX_EASING_NAME, MAX_EASINGS, MAX_FOLDER_NAME, MAX_PROJECT_NAME,
    MAX_TEXT_EFFECT_RECORD_BYTES, MAX_TEXT_EFFECTS, OperationReceipt, ProjectRecord, REQUEST_LIMIT,
    STORE_VERSION, SavedEasingRecord, SavedTextEffectRecord, StoreFile, migrate_document_value,
    parse_document_value, parse_store_value,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::atomic::{FileStamp, ensure_private_dir, file_stamp, write_atomic};
use crate::comments::{
    CommentActor, CommentPatch, NewCommentInput, change_comment, new_comment, public_comment,
    public_comments, remove_comment,
};
use crate::error::{StoreError, StoreResult};
use crate::history::{ProjectHistory, validate_history_id};
use crate::lock::run_root_serialized;
use crate::media::{MediaProjectRef, document_media_ids};
use crate::perf::global_perf_counters;

const STORE_FILE: &str = "store.json";
const STORE_LOCK_FILE: &str = ".store.lock";

/// Result returned by a 3-way merge callback (`MergeFn`).
#[derive(Debug, Clone)]
pub struct MergeResult {
    pub document: Document,
    pub conflicts: Vec<Value>,
}

/// Optional 3-way merge hook `(base, ours, theirs) -> Result<MergeResult, StoreError>`.
/// Can be wired to `kino_ops::merge_documents` or [`default_merge_documents`].
pub type MergeFn =
    Box<dyn Fn(&Document, &Document, &Document) -> StoreResult<MergeResult> + Send + Sync>;

/// Public project view returned by `get_project`, `create_project`, `update_project`, etc.
/// Comments always have `author_key_hash` stripped.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    pub document: Document,
    pub revision: u64,
    pub folder_id: Option<String>,
    pub updated_at: String,
    pub created_at: String,
    pub comments: Vec<CommentRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed_at: Option<String>,
}

/// Zero-copy read-only view of a cached project (`Arc<Document>` shared without deep-cloning).
#[derive(Debug, Clone)]
pub struct ReadonlyProjectEntry {
    pub document: Arc<Document>,
    pub revision: u64,
    pub folder_id: Option<String>,
    pub updated_at: String,
    pub created_at: String,
    pub trashed_at: Option<String>,
    /// Versions kept from just before a scene was deleted, oldest first.
    pub deleted_scenes: Vec<DeletedScenes>,
}

/// Summary row returned by `list_projects` and `list_trashed_projects`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub folder_id: Option<String>,
    pub updated_at: String,
    pub scene_count: usize,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed_at: Option<String>,
}

/// Summary row returned by folder CRUD endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderSummary {
    pub id: String,
    pub name: String,
}

/// Result of deleting a folder (contains IDs of active projects moved to Trash).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteFolderResult {
    pub id: String,
    pub trashed_project_ids: Vec<String>,
}

/// Stable, scope-bound idempotency identity for an operations request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationRequest {
    pub id: String,
    pub scope: String,
    pub fingerprint: String,
}

/// Options accepted by [`ProjectStore::update_project`].
#[derive(Default)]
pub struct UpdateProjectOptions {
    pub merge: Option<MergeFn>,
    pub request: Option<OperationRequest>,
    pub result_metadata: BTreeMap<String, Value>,
}

impl UpdateProjectOptions {
    /// Configure options using `kino_ops::merge_documents` as the 3-way merge callback.
    pub fn with_ops_merge() -> Self {
        Self {
            merge: Some(kino_ops_merge_fn()),
            ..Default::default()
        }
    }
}

/// Result of [`ProjectStore::update_project`] and [`ProjectStore::apply_project_operations`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProjectResult {
    #[serde(flatten)]
    pub entry: ProjectEntry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicts: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_document: Option<Document>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebased: Option<bool>,
    #[serde(flatten)]
    pub metadata: BTreeMap<String, Value>,
}

/// Input for [`ProjectStore::apply_project_operations`].
#[derive(Debug, Clone)]
pub struct ApplyOperationsInput {
    pub revision: u64,
    pub operations: Value,
    pub request_id: Option<String>,
    pub scope: String,
}

/// Input for saving a custom easing.
#[derive(Debug, Clone)]
pub struct SaveEasingInput {
    pub name: String,
    pub easing: Value,
    pub intensity: Option<u32>,
}

/// Input for saving a reusable text effect.
#[derive(Debug, Clone)]
pub struct SaveTextEffectInput {
    pub name: String,
    pub animation: Value,
    pub rest: Value,
}

/// Input validation helpers.
pub fn validate_id(id: &str, label: &str) -> StoreResult<String> {
    let valid = (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !valid {
        return Err(StoreError::invalid_id(label));
    }
    Ok(id.to_string())
}

pub fn validate_name(value: &str, label: &str, max_len: usize) -> StoreResult<String> {
    let trimmed = value.trim();
    let has_forbidden = trimmed
        .chars()
        .any(|c| c == '/' || c == '\\' || (c as u32) <= 0x1F || (c as u32) == 0x7F);
    if trimmed.is_empty() || trimmed.len() > max_len || has_forbidden {
        return Err(StoreError::invalid_name(label, max_len));
    }
    Ok(trimmed.to_string())
}

fn validate_trimmed_name(
    value: &str,
    label: &str,
    max_len: usize,
    code: &'static str,
) -> StoreResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err(StoreError::coded(
            code,
            400,
            format!("{label} must be 1 to {max_len} characters."),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_request_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn valid_operation_request(req: &OperationRequest) -> bool {
    validate_request_id(&req.id)
        && (req.scope == "owner" || validate_history_id(&req.scope).is_ok())
        && is_sha256_hex(&req.fingerprint)
}

fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json).collect()),
        Value::Object(map) => {
            let mut sorted = serde_json::Map::new();
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for k in keys {
                sorted.insert(k.clone(), canonicalize_json(&map[k]));
            }
            Value::Object(sorted)
        }
        other => other.clone(),
    }
}

/// Build the stable, authorization-scoped identity for one operations request.
pub fn create_operation_request(
    request_id: Option<&str>,
    scope: &str,
    revision: u64,
    operations: &Value,
) -> StoreResult<Option<OperationRequest>> {
    let Some(id) = request_id else {
        return Ok(None);
    };
    if !validate_request_id(id) {
        return Err(StoreError::invalid_request(
            "requestId must be 1 to 128 letters, digits, underscores, periods, colons, or hyphens.",
        ));
    }
    let normalized_scope = if scope == "owner" {
        "owner".to_string()
    } else {
        validate_history_id(scope).map_err(|_| {
            StoreError::invalid_request("Operation request scope must be owner or a grant UUID.")
        })?
    };

    let payload = canonicalize_json(&serde_json::json!({
        "revision": revision,
        "operations": operations,
    }));
    let text = serde_json::to_string(&payload)?;
    let digest = Sha256::digest(text.as_bytes());
    let mut fingerprint = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(fingerprint, "{b:02x}");
    }
    Ok(Some(OperationRequest {
        id: id.to_string(),
        scope: normalized_scope,
        fingerprint,
    }))
}

/// Validate and normalize a document.
pub fn validate_document(document: &Document) -> StoreResult<Document> {
    let raw = serde_json::to_value(document)?;
    let migrated = migrate_document_value(raw);
    let mut parsed = parse_document_value(migrated)?;
    validate_id(&parsed.id, "Project ID")?;
    parsed.name = validate_name(&parsed.name, "Project name", MAX_PROJECT_NAME)?;
    Ok(parsed)
}

/// Copy a project document for duplication.
pub fn copy_project_document(
    document: &Document,
    new_id: &str,
    name: Option<&str>,
) -> StoreResult<Document> {
    let mut copy = document.clone();
    copy.id = new_id.to_string();
    copy.name = match name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => custom.to_string(),
        None => {
            let prefix: String = document.name.chars().take(113).collect();
            format!("{prefix} [copy]")
        }
    };
    validate_document(&copy)
}

/// Three-way document merge wired directly to `kino_ops::merge_documents(base, ours, theirs)`.
///
/// `ours` wins conflicting property values; non-conflicting edits to scenes, layers, animations,
/// and ordering (LIS patience merge) are combined cleanly.
pub fn default_merge_documents(
    base: &Document,
    ours: &Document,
    theirs: &Document,
) -> StoreResult<MergeResult> {
    let merged = kino_ops::merge_documents(base, ours, theirs)?;
    let conflicts = merged
        .conflicts
        .into_iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<Value>, _>>()?;
    Ok(MergeResult {
        document: merged.document,
        conflicts,
    })
}

/// Construct a [`MergeFn`] backed by `kino_ops::merge_documents`.
pub fn kino_ops_merge_fn() -> MergeFn {
    Box::new(default_merge_documents)
}

/// Internal per-project cache entry pairing an immutable `Arc<Document>` with its cached
/// serialized JSON slice `Arc<Box<RawValue>>`.
#[derive(Debug, Clone)]
struct CachedProject {
    document: Arc<Document>,
    /// `None` means this project's document was modified and must be serialized once on next save.
    doc_json: Option<Arc<Box<RawValue>>>,
    revision: u64,
    created_at: String,
    updated_at: String,
    folder_id: Option<String>,
    trashed_at: Option<String>,
    comments: Vec<CommentRecord>,
    history_id: Option<String>,
    history_revisions: Option<Vec<u64>>,
    deleted_scenes: Vec<DeletedScenes>,
    operation_receipts: Option<Vec<OperationReceipt>>,
    extra: BTreeMap<String, Value>,
}

impl CachedProject {
    fn from_record(record: ProjectRecord, doc_json: Option<Arc<Box<RawValue>>>) -> Self {
        Self {
            document: Arc::new(record.document),
            doc_json,
            revision: record.revision,
            created_at: record.created_at,
            updated_at: record.updated_at,
            folder_id: record.folder_id,
            trashed_at: record.trashed_at,
            comments: record.comments,
            history_id: record.history_id,
            history_revisions: record.history_revisions,
            deleted_scenes: record.deleted_scenes,
            operation_receipts: record.operation_receipts,
            extra: record.extra,
        }
    }

    fn new_record(document: Document, folder_id: Option<String>, now: String) -> Self {
        Self {
            document: Arc::new(document),
            doc_json: None,
            revision: 1,
            created_at: now.clone(),
            updated_at: now,
            folder_id,
            trashed_at: None,
            comments: Vec::new(),
            history_id: Some(Uuid::new_v4().to_string()),
            history_revisions: Some(Vec::new()),
            deleted_scenes: Vec::new(),
            operation_receipts: Some(Vec::new()),
            extra: BTreeMap::new(),
        }
    }

    fn entry(&self) -> ProjectEntry {
        ProjectEntry {
            document: (*self.document).clone(),
            revision: self.revision,
            folder_id: self.folder_id.clone(),
            updated_at: self.updated_at.clone(),
            created_at: self.created_at.clone(),
            comments: public_comments(&self.comments),
            trashed_at: self.trashed_at.clone(),
        }
    }

    fn entry_readonly(&self) -> ReadonlyProjectEntry {
        ReadonlyProjectEntry {
            document: Arc::clone(&self.document),
            revision: self.revision,
            folder_id: self.folder_id.clone(),
            updated_at: self.updated_at.clone(),
            created_at: self.created_at.clone(),
            trashed_at: self.trashed_at.clone(),
            deleted_scenes: self.deleted_scenes.clone(),
        }
    }

    fn summary(&self) -> ProjectSummary {
        ProjectSummary {
            id: self.document.id.clone(),
            name: self.document.name.clone(),
            folder_id: self.folder_id.clone(),
            updated_at: self.updated_at.clone(),
            scene_count: self.document.scenes.len(),
            revision: self.revision,
            trashed_at: self.trashed_at.clone(),
        }
    }

    /// Ensure `doc_json` is populated, counting exactly 1 `store_document_texts` when freshly
    /// serialized and 0 when reusing the cached `Arc<Box<RawValue>>`.
    fn ensure_doc_json(&mut self) -> StoreResult<Arc<Box<RawValue>>> {
        if let Some(ref cached) = self.doc_json {
            return Ok(Arc::clone(cached));
        }
        global_perf_counters().inc_store_document_texts();
        let text = serde_json::to_string(&*self.document)?;
        let raw = RawValue::from_string(text)?;
        let arc = Arc::new(raw);
        self.doc_json = Some(Arc::clone(&arc));
        Ok(arc)
    }
}

#[derive(Debug, Clone)]
struct CachedStoreState {
    version: u32,
    folders: Vec<FolderRecord>,
    projects: Vec<CachedProject>,
    easings: Vec<SavedEasingRecord>,
    text_effects: Vec<SavedTextEffectRecord>,
    extra: BTreeMap<String, Value>,
}

impl Default for CachedStoreState {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            folders: Vec::new(),
            projects: Vec::new(),
            easings: Vec::new(),
            text_effects: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WireProject<'a> {
    document: &'a RawValue,
    revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    history_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    history_revisions: Option<&'a [u64]>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    deleted_scenes: &'a [DeletedScenes],
    #[serde(skip_serializing_if = "Option::is_none")]
    operation_receipts: Option<&'a [OperationReceipt]>,
    folder_id: Option<&'a str>,
    updated_at: &'a str,
    created_at: &'a str,
    comments: &'a [CommentRecord],
    trashed_at: Option<&'a str>,
    #[serde(flatten)]
    extra: &'a BTreeMap<String, Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WireStore<'a> {
    version: u32,
    folders: &'a [FolderRecord],
    projects: Vec<WireProject<'a>>,
    easings: &'a [SavedEasingRecord],
    text_effects: &'a [SavedTextEffectRecord],
    #[serde(flatten)]
    extra: &'a BTreeMap<String, Value>,
}

/// Helper used during cold load to capture each project's original `RawValue` JSON slice so
/// untouched documents never need re-serialization on subsequent writes of other projects.
#[derive(Deserialize)]
struct RawProjectsCapture {
    #[serde(default)]
    projects: Vec<RawProjectDocOnly>,
}

#[derive(Deserialize)]
struct RawProjectDocOnly {
    document: Box<RawValue>,
}

/// Assemble `store.json` text from cached `Arc<Box<RawValue>>` document slices.
/// Only documents whose `doc_json` is `None` are serialized (`storeDocumentTexts += 1`).
fn serialize_store_state(state: &mut CachedStoreState) -> StoreResult<String> {
    let mut doc_jsons: Vec<Arc<Box<RawValue>>> = Vec::with_capacity(state.projects.len());
    for project in &mut state.projects {
        doc_jsons.push(project.ensure_doc_json()?);
    }

    let wire_projects: Vec<WireProject<'_>> = state
        .projects
        .iter()
        .zip(doc_jsons.iter())
        .map(|(p, doc_raw)| WireProject {
            document: doc_raw.as_ref().as_ref(),
            revision: p.revision,
            history_id: p.history_id.as_deref(),
            history_revisions: p.history_revisions.as_deref(),
            deleted_scenes: &p.deleted_scenes,
            operation_receipts: p.operation_receipts.as_deref(),
            folder_id: p.folder_id.as_deref(),
            updated_at: &p.updated_at,
            created_at: &p.created_at,
            comments: &p.comments,
            trashed_at: p.trashed_at.as_deref(),
            extra: &p.extra,
        })
        .collect();

    let wire = WireStore {
        version: state.version,
        folders: &state.folders,
        projects: wire_projects,
        easings: &state.easings,
        text_effects: &state.text_effects,
        extra: &state.extra,
    };

    let mut text = serde_json::to_string(&wire)?;
    text.push('\n');
    Ok(text)
}

#[derive(Debug, Clone)]
struct LoadedCache {
    stamp: FileStamp,
    state: Arc<CachedStoreState>,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Persisted workspace store (`<root>/store.json` + `<root>/project-history`).
#[derive(Debug, Clone)]
pub struct ProjectStore {
    root: PathBuf,
    store_path: PathBuf,
    history: ProjectHistory,
    loaded: Arc<StdMutex<Option<LoadedCache>>>,
}

impl ProjectStore {
    /// Open (or initialize) a project store at an absolute directory path (`0o700`).
    pub fn open(root: impl AsRef<Path>) -> StoreResult<Self> {
        let root_path = root.as_ref();
        if !root_path.is_absolute() {
            return Err(StoreError::coded(
                "ERR_INVALID_STORE_ROOT",
                400,
                "Store root must be an absolute directory path.",
            ));
        }
        ensure_private_dir(root_path)?;
        let directory = root_path.to_path_buf();
        let store_path = directory.join(STORE_FILE);
        let history = ProjectHistory::new(directory.join("project-history"))?;
        Ok(Self {
            root: directory,
            store_path,
            history,
            loaded: Arc::new(StdMutex::new(None)),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn store_path(&self) -> &Path {
        &self.store_path
    }

    pub fn history(&self) -> &ProjectHistory {
        &self.history
    }

    fn read_state_from_disk(&self) -> StoreResult<(CachedStoreState, bool)> {
        let meta = match fs::symlink_metadata(&self.store_path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok((CachedStoreState::default(), false));
            }
            Err(err) => {
                return Err(StoreError::store_io(format!(
                    "Could not inspect the project store: {err}"
                )));
            }
        };
        if !meta.is_file() {
            return Err(StoreError::coded(
                "ERR_INVALID_STORE_PATH",
                500,
                "The project store path must be a regular file.",
            ));
        }
        let raw_text = fs::read_to_string(&self.store_path).map_err(|err| {
            StoreError::store_io(format!("Could not read the project store: {err}"))
        })?;

        let raw_value: Value = serde_json::from_str(&raw_text).map_err(|_| {
            StoreError::corrupt_store("The project store could not be read as valid JSON.")
        })?;

        // Check whether any project document was at an older schema version before migration.
        let mut migrated = false;
        let original_versions: Vec<Option<u64>> = raw_value
            .get("projects")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|p| {
                        p.get("document")
                            .and_then(|d| d.get("version"))
                            .and_then(Value::as_u64)
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Capture raw JSON slices of untouched documents from the raw file text.
        let raw_capture: Option<RawProjectsCapture> = serde_json::from_str(&raw_text).ok();

        let store_file: StoreFile = parse_store_value(raw_value).map_err(|err| {
            StoreError::corrupt_store(format!(
                "The project store has an unsupported or invalid format: {err}"
            ))
        })?;

        let mut projects = Vec::with_capacity(store_file.projects.len());
        for (idx, record) in store_file.projects.into_iter().enumerate() {
            let was_old = original_versions
                .get(idx)
                .copied()
                .flatten()
                .is_some_and(|v| v != u64::from(DOCUMENT_VERSION));
            if was_old {
                migrated = true;
            }
            let cached_raw = if !was_old {
                raw_capture
                    .as_ref()
                    .and_then(|cap| cap.projects.get(idx))
                    .map(|p| Arc::new(p.document.clone()))
            } else {
                None
            };
            projects.push(CachedProject::from_record(record, cached_raw));
        }

        let state = CachedStoreState {
            version: store_file.version,
            folders: store_file.folders,
            projects,
            easings: store_file.easings,
            text_effects: store_file.text_effects,
            extra: store_file.extra,
        };
        Ok((state, migrated))
    }

    fn write_state_to_disk(&self, state: &mut CachedStoreState) -> StoreResult<FileStamp> {
        let text = serialize_store_state(state)?;
        global_perf_counters().inc_store_writes(text.len() as u64);
        write_atomic(&self.store_path, text.as_bytes())
            .map_err(|err| StoreError::store_io(format!("Could not save the project store: {err}")))
    }

    fn current_state(&self) -> StoreResult<(Arc<CachedStoreState>, bool)> {
        let stamp = file_stamp(&self.store_path).unwrap_or(None);
        {
            let guard = self.loaded.lock().expect("loaded cache poisoned");
            if let (Some(cache), Some(current_stamp)) = (guard.as_ref(), stamp)
                && cache.stamp == current_stamp
            {
                return Ok((Arc::clone(&cache.state), false));
            }
        }

        global_perf_counters().inc_store_parses();
        let (state, migrated) = self.read_state_from_disk()?;
        let arc = Arc::new(state);
        {
            let mut guard = self.loaded.lock().expect("loaded cache poisoned");
            *guard = stamp.map(|s| LoadedCache {
                stamp: s,
                state: Arc::clone(&arc),
            });
        }
        Ok((arc, migrated))
    }

    async fn read<F, T>(&self, op: F) -> StoreResult<T>
    where
        F: FnOnce(&CachedStoreState) -> StoreResult<T>,
    {
        let root = self.root.clone();
        run_root_serialized(&root, STORE_LOCK_FILE, || async {
            let (state, migrated) = self.current_state()?;
            if migrated {
                let mut draft = (*state).clone();
                if let Ok(stamp) = self.write_state_to_disk(&mut draft) {
                    let arc = Arc::new(draft);
                    let mut guard = self.loaded.lock().expect("loaded cache poisoned");
                    *guard = Some(LoadedCache {
                        stamp,
                        state: Arc::clone(&arc),
                    });
                    return op(&arc);
                }
            }
            op(&state)
        })
        .await?
    }

    async fn mutate<F, T>(&self, op: F) -> StoreResult<T>
    where
        F: FnOnce(&mut CachedStoreState) -> StoreResult<T>,
    {
        let root = self.root.clone();
        run_root_serialized(&root, STORE_LOCK_FILE, || async {
            let (prev_state, _) = self.current_state()?;
            let mut next = (*prev_state).clone();
            let result = op(&mut next)?;

            // Build lookup of previous projects by ID to archive old revisions before commit.
            let prev_by_id: BTreeMap<&str, &CachedProject> = prev_state
                .projects
                .iter()
                .map(|p| (p.document.id.as_str(), p))
                .collect();

            let mut changed_indices = Vec::new();
            for (idx, project) in next.projects.iter_mut().enumerate() {
                let Some(before) = prev_by_id.get(project.document.id.as_str()) else {
                    continue;
                };
                if before.revision == project.revision {
                    continue;
                }
                let history_id = before
                    .history_id
                    .clone()
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                let mut revs = before.history_revisions.clone().unwrap_or_default();
                revs.push(before.revision);
                if revs.len() > HISTORY_LIMIT - 1 {
                    let drop_count = revs.len() - (HISTORY_LIMIT - 1);
                    revs.drain(0..drop_count);
                }
                project.history_id = Some(history_id.clone());
                project.history_revisions = Some(revs);
                let deleted: Vec<String> = before
                    .document
                    .scenes
                    .iter()
                    .filter(|was| !project.document.scenes.iter().any(|now| now.id == was.id))
                    .map(|scene| scene.name.clone())
                    .collect();
                if !deleted.is_empty() {
                    project.deleted_scenes.push(DeletedScenes {
                        revision: before.revision,
                        scenes: deleted,
                    });
                    let extra = project
                        .deleted_scenes
                        .len()
                        .saturating_sub(DELETED_SCENES_LIMIT);
                    project.deleted_scenes.drain(..extra);
                }

                // Archive the previous revision durably before updating `store.json`.
                match self.history.read(&history_id, before.revision) {
                    Ok(None) => {
                        self.history
                            .write(&history_id, before.revision, &before.document)
                            .map_err(|_| {
                                StoreError::store_io("The previous revision could not be saved.")
                            })?;
                    }
                    Ok(Some(existing)) => {
                        let validated_existing = validate_document(&existing).map_err(|_| {
                            StoreError::store_io("The previous revision could not be saved.")
                        })?;
                        if validated_existing != *before.document {
                            return Err(StoreError::store_io(
                                "The previous revision could not be saved.",
                            ));
                        }
                    }
                    Err(_) => {
                        return Err(StoreError::store_io(
                            "The previous revision could not be saved.",
                        ));
                    }
                }
                changed_indices.push(idx);
            }

            // Atomically write the new store state and install it in the frozen cache.
            let stamp = self.write_state_to_disk(&mut next)?;
            let committed = Arc::new(next);
            {
                let mut guard = self.loaded.lock().expect("loaded cache poisoned");
                *guard = Some(LoadedCache {
                    stamp,
                    state: Arc::clone(&committed),
                });
            }

            // Post-commit best-effort pruning: historyRevisions U deletedScenes U operationReceipts
            // \ {current_rev}.
            for idx in changed_indices {
                let project = &committed.projects[idx];
                if let Some(ref hid) = project.history_id {
                    let mut keep: HashSet<u64> = project
                        .history_revisions
                        .iter()
                        .flatten()
                        .copied()
                        .chain(project.deleted_scenes.iter().map(|kept| kept.revision))
                        .collect();
                    if let Some(ref receipts) = project.operation_receipts {
                        for r in receipts {
                            keep.insert(r.revision);
                        }
                    }
                    keep.remove(&project.revision);
                    let keep_vec: Vec<u64> = keep.into_iter().collect();
                    let _ = self.history.prune(hid, &keep_vec);
                }
            }

            // Remove history directories for permanently deleted projects.
            let remaining: HashSet<&str> = committed
                .projects
                .iter()
                .map(|p| p.document.id.as_str())
                .collect();
            for old in &prev_state.projects {
                if let Some(ref hid) = old.history_id
                    && !remaining.contains(old.document.id.as_str())
                {
                    let _ = self.history.remove(hid);
                }
            }

            Ok(result)
        })
        .await?
    }

    fn archived_document(
        &self,
        project: &CachedProject,
        revision: u64,
    ) -> StoreResult<Option<Document>> {
        if revision == project.revision {
            return Ok(Some((*project.document).clone()));
        }
        let Some(ref hid) = project.history_id else {
            return Ok(None);
        };
        let doc = self
            .history
            .read(hid, revision)
            .map_err(|_| StoreError::store_io("The saved revision could not be read."))?;
        let Some(doc) = doc else {
            return Ok(None);
        };
        if doc.id != project.document.id {
            return Err(StoreError::corrupt_store(
                "The saved revision belongs to a different file.",
            ));
        }
        Ok(Some(validate_document(&doc)?))
    }

    fn operation_result(
        &self,
        project: &CachedProject,
        request: &OperationRequest,
    ) -> StoreResult<Option<UpdateProjectResult>> {
        let Some(receipt) = project
            .operation_receipts
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|item| item.id == request.id && item.scope == request.scope)
        else {
            return Ok(None);
        };
        if receipt.fingerprint != request.fingerprint {
            return Err(StoreError::request_id_reuse());
        }
        let document = self
            .archived_document(project, receipt.revision)?
            .ok_or_else(|| {
                StoreError::store_io("The first result for this request could not be read.")
            })?;

        let mut merged_val = receipt.result.clone();
        if let Some(obj) = merged_val.as_object_mut() {
            obj.insert("document".to_string(), serde_json::to_value(&document)?);
        }
        let parsed: UpdateProjectResult = serde_json::from_value(merged_val).map_err(|err| {
            StoreError::corrupt_store(format!("Corrupt operation receipt: {err}"))
        })?;
        Ok(Some(parsed))
    }

    // ---- Project Queries -------------------------------------------------------------------

    pub async fn list_projects(&self) -> StoreResult<Vec<ProjectSummary>> {
        self.read(|state| {
            let mut indexed: Vec<(usize, ProjectSummary)> = state
                .projects
                .iter()
                .enumerate()
                .filter(|(_, p)| p.trashed_at.is_none())
                .map(|(idx, p)| (idx, p.summary()))
                .collect();
            // Newest updated first; break equal-millisecond ties by most recently added.
            indexed.sort_by(|(idx_a, a), (idx_b, b)| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| idx_b.cmp(idx_a))
            });
            Ok(indexed.into_iter().map(|(_, s)| s).collect())
        })
        .await
    }

    pub async fn list_trashed_projects(&self) -> StoreResult<Vec<ProjectSummary>> {
        self.read(|state| {
            let mut list: Vec<ProjectSummary> = state
                .projects
                .iter()
                .filter(|p| p.trashed_at.is_some())
                .map(CachedProject::summary)
                .collect();
            list.sort_by(|a, b| b.trashed_at.cmp(&a.trashed_at));
            Ok(list)
        })
        .await
    }

    pub async fn project_media_references(&self) -> StoreResult<Vec<MediaProjectRef>> {
        self.read(|state| {
            Ok(state
                .projects
                .iter()
                .map(|p| MediaProjectRef {
                    id: p.document.id.clone(),
                    media_ids: document_media_ids(&p.document).into_iter().collect(),
                })
                .collect())
        })
        .await
    }

    pub async fn get_project(&self, id: &str) -> StoreResult<Option<ProjectEntry>> {
        validate_id(id, "Project ID")?;
        self.read(|state| {
            Ok(state
                .projects
                .iter()
                .find(|p| p.document.id == id)
                .map(CachedProject::entry))
        })
        .await
    }

    pub async fn get_project_readonly(
        &self,
        id: &str,
    ) -> StoreResult<Option<ReadonlyProjectEntry>> {
        validate_id(id, "Project ID")?;
        self.read(|state| {
            Ok(state
                .projects
                .iter()
                .find(|p| p.document.id == id)
                .map(CachedProject::entry_readonly))
        })
        .await
    }

    pub async fn get_project_revision(
        &self,
        id: &str,
        revision: u64,
    ) -> StoreResult<Option<Document>> {
        validate_id(id, "Project ID")?;
        if revision == 0 {
            return Err(StoreError::invalid_revision(
                "Revision must be a positive integer.",
            ));
        }
        self.read(|state| {
            let Some(project) = state.projects.iter().find(|p| p.document.id == id) else {
                return Ok(None);
            };
            let in_history = project
                .history_revisions
                .as_deref()
                .is_some_and(|revs| revs.contains(&revision))
                || project
                    .deleted_scenes
                    .iter()
                    .any(|kept| kept.revision == revision);
            if revision != project.revision && !in_history {
                return Ok(None);
            }
            self.archived_document(project, revision)
        })
        .await
    }

    pub async fn get_operation_result(
        &self,
        id: &str,
        request: &OperationRequest,
    ) -> StoreResult<Option<UpdateProjectResult>> {
        validate_id(id, "Project ID")?;
        if !valid_operation_request(request) {
            return Err(StoreError::invalid_request("Invalid operation request."));
        }
        self.read(|state| {
            let project = require_active_project(
                state,
                id,
                "A trashed project's comments cannot change. Restore the project first.",
            )?;
            self.operation_result(project, request)
        })
        .await
    }

    // ---- Project Mutations -----------------------------------------------------------------

    pub async fn create_project(
        &self,
        document: Document,
        folder_id: Option<&str>,
    ) -> StoreResult<ProjectEntry> {
        let validated_doc = validate_document(&document)?;
        let validated_folder = match folder_id {
            None => None,
            Some(fid) => Some(validate_id(fid, "Folder ID")?),
        };
        self.mutate(|state| {
            if state
                .projects
                .iter()
                .any(|p| p.document.id == validated_doc.id)
            {
                return Err(StoreError::duplicate_project(&validated_doc.id));
            }
            require_folder_exists(state, validated_folder.as_deref())?;
            let project = CachedProject::new_record(validated_doc, validated_folder, now_iso());
            let entry = project.entry();
            state.projects.push(project);
            Ok(entry)
        })
        .await
    }

    pub async fn update_project(
        &self,
        id: &str,
        document: Document,
        expected_revision: u64,
        options: UpdateProjectOptions,
    ) -> StoreResult<UpdateProjectResult> {
        validate_id(id, "Project ID")?;
        let validated_doc = validate_document(&document)?;
        if validated_doc.id != id {
            return Err(StoreError::invalid_document(
                "Document ID must match the project ID.",
            ));
        }
        if expected_revision == 0 {
            return Err(StoreError::invalid_revision(
                "Expected revision must be a positive integer.",
            ));
        }
        if let Some(ref req) = options.request
            && !valid_operation_request(req)
        {
            return Err(StoreError::invalid_request("Invalid operation request."));
        }

        self.mutate(|state| {
            let project = require_active_project_mut(
                state,
                id,
                "A trashed project must be restored before it can be updated.",
            )?;

            if let Some(ref req) = options.request
                && let Some(first_result) = self.operation_result(project, req)?
            {
                return Ok(first_result);
            }

            let mut merged_flag = None;
            let mut conflicts_out = None;
            let mut prev_doc_out = None;
            let mut prev_rev_out = None;

            if project.revision != expected_revision {
                let in_history = project
                    .history_revisions
                    .as_deref()
                    .is_some_and(|revs| revs.contains(&expected_revision));
                let Some(ref merge_fn) = options.merge else {
                    return Err(StoreError::conflict(project.entry()));
                };
                if !in_history {
                    return Err(StoreError::conflict(project.entry()));
                }
                let base = match self.archived_document(project, expected_revision) {
                    Ok(Some(doc)) => doc,
                    _ => return Err(StoreError::conflict(project.entry())),
                };
                let merge_res = match merge_fn(&base, &validated_doc, &project.document) {
                    Ok(res) => res,
                    Err(_) => return Err(StoreError::conflict(project.entry())),
                };
                let merged_doc = match validate_document(&merge_res.document) {
                    Ok(d) if d.id == id => d,
                    _ => return Err(StoreError::conflict(project.entry())),
                };
                merged_flag = Some(true);
                conflicts_out = Some(merge_res.conflicts);
                prev_doc_out = Some((*project.document).clone());
                prev_rev_out = Some(project.revision);
                project.document = Arc::new(merged_doc);
                project.doc_json = None;
            } else {
                project.document = Arc::new(validated_doc);
                project.doc_json = None;
            }

            project.revision += 1;
            project.updated_at = now_iso();

            let result = UpdateProjectResult {
                entry: project.entry(),
                merged: merged_flag,
                conflicts: conflicts_out,
                previous_document: prev_doc_out,
                previous_revision: prev_rev_out,
                rebased: None,
                metadata: options.result_metadata,
            };

            if let Some(req) = options.request {
                let mut receipt_result = serde_json::to_value(&result)?;
                if let Some(obj) = receipt_result.as_object_mut() {
                    obj.remove("document");
                }
                let receipts = project.operation_receipts.get_or_insert_with(Vec::new);
                receipts.push(OperationReceipt {
                    id: req.id,
                    scope: req.scope,
                    fingerprint: req.fingerprint,
                    revision: project.revision,
                    result: receipt_result,
                    extra: BTreeMap::new(),
                });
                if receipts.len() > REQUEST_LIMIT {
                    let drop_count = receipts.len() - REQUEST_LIMIT;
                    receipts.drain(0..drop_count);
                }
            }

            Ok(result)
        })
        .await
    }

    /// Apply operations to a project with idempotent `operationReceipts` and automatic rebase
    /// when `input.revision < current.revision`.
    pub async fn apply_project_operations<F>(
        &self,
        id: &str,
        input: ApplyOperationsInput,
        apply_ops: F,
    ) -> StoreResult<UpdateProjectResult>
    where
        F: FnOnce(&Document, &Value) -> StoreResult<Document>,
    {
        validate_id(id, "Project ID")?;
        if input.revision == 0 {
            return Err(StoreError::invalid_revision(
                "Expected revision must be a positive integer.",
            ));
        }
        let request = create_operation_request(
            input.request_id.as_deref(),
            &input.scope,
            input.revision,
            &input.operations,
        )?;

        self.mutate(|state| {
            let project = require_active_project_mut(
                state,
                id,
                "A trashed project must be restored before it can be updated.",
            )?;

            if let Some(ref req) = request
                && let Some(first_result) = self.operation_result(project, req)?
            {
                return Ok(first_result);
            }

            if input.revision > project.revision {
                return Err(StoreError::conflict(project.entry()));
            }
            let rebased = input.revision != project.revision;

            let next_doc = match apply_ops(&project.document, &input.operations)
                .and_then(|d| validate_document(&d))
            {
                Ok(doc) => {
                    if doc.id != id {
                        return Err(StoreError::invalid_document(
                            "Document ID must match the project ID.",
                        ));
                    }
                    doc
                }
                Err(err) => {
                    if rebased {
                        return Err(StoreError::conflict(project.entry()));
                    }
                    return Err(err);
                }
            };

            project.document = Arc::new(next_doc);
            project.doc_json = None;
            project.revision += 1;
            project.updated_at = now_iso();

            let result = UpdateProjectResult {
                entry: project.entry(),
                merged: None,
                conflicts: None,
                previous_document: None,
                previous_revision: None,
                rebased: if rebased { Some(true) } else { None },
                metadata: BTreeMap::new(),
            };

            if let Some(req) = request {
                let mut receipt_result = serde_json::to_value(&result)?;
                if let Some(obj) = receipt_result.as_object_mut() {
                    obj.remove("document");
                }
                let receipts = project.operation_receipts.get_or_insert_with(Vec::new);
                receipts.push(OperationReceipt {
                    id: req.id,
                    scope: req.scope,
                    fingerprint: req.fingerprint,
                    revision: project.revision,
                    result: receipt_result,
                    extra: BTreeMap::new(),
                });
                if receipts.len() > REQUEST_LIMIT {
                    let drop_count = receipts.len() - REQUEST_LIMIT;
                    receipts.drain(0..drop_count);
                }
            }

            Ok(result)
        })
        .await
    }

    pub async fn duplicate_project(
        &self,
        id: &str,
        name: Option<&str>,
    ) -> StoreResult<ProjectEntry> {
        validate_id(id, "Project ID")?;
        let copy_name = match name {
            None => None,
            Some(n) => Some(validate_name(n, "Project name", MAX_PROJECT_NAME)?),
        };
        self.mutate(|state| {
            let source = require_active_project(
                state,
                id,
                "A trashed project cannot be duplicated. Restore it first.",
            )?;
            let copied_doc = copy_project_document(
                &source.document,
                &Uuid::new_v4().to_string(),
                copy_name.as_deref(),
            )?;
            let folder_id = source.folder_id.clone();
            let project = CachedProject::new_record(copied_doc, folder_id, now_iso());
            let entry = project.entry();
            state.projects.insert(0, project);
            Ok(entry)
        })
        .await
    }

    pub async fn rename_project(&self, id: &str, name: &str) -> StoreResult<ProjectEntry> {
        validate_id(id, "Project ID")?;
        let validated_name = validate_name(name, "Project name", MAX_PROJECT_NAME)?;
        self.mutate(|state| {
            let project = require_active_project_mut(
                state,
                id,
                "A trashed project cannot be renamed. Restore it first.",
            )?;
            let mut next_doc = (*project.document).clone();
            next_doc.name = validated_name;
            project.document = Arc::new(next_doc);
            project.doc_json = None;
            project.revision += 1;
            project.updated_at = now_iso();
            Ok(project.entry())
        })
        .await
    }

    pub async fn trash_project(&self, id: &str) -> StoreResult<ProjectEntry> {
        validate_id(id, "Project ID")?;
        self.mutate(|state| {
            let project =
                require_active_project_mut(state, id, "Project is already in the trash.")?;
            let now = now_iso();
            project.trashed_at = Some(now.clone());
            project.updated_at = now;
            project.revision += 1;
            Ok(project.entry())
        })
        .await
    }

    pub async fn restore_project(&self, id: &str) -> StoreResult<ProjectEntry> {
        validate_id(id, "Project ID")?;
        self.mutate(|state| {
            let folder_ids: HashSet<String> = state.folders.iter().map(|f| f.id.clone()).collect();
            let project = require_project_mut(state, id)?;
            if project.trashed_at.is_none() {
                return Err(StoreError::project_not_trashed(
                    "Project is not in the trash.",
                ));
            }
            project.trashed_at = None;
            if let Some(ref fid) = project.folder_id
                && !folder_ids.contains(fid)
            {
                project.folder_id = None;
            }
            project.revision += 1;
            project.updated_at = now_iso();
            Ok(project.entry())
        })
        .await
    }

    pub async fn delete_project_permanent(&self, id: &str) -> StoreResult<String> {
        validate_id(id, "Project ID")?;
        self.mutate(|state| {
            let idx = state
                .projects
                .iter()
                .position(|p| p.document.id == id)
                .ok_or_else(StoreError::project_not_found)?;
            if state.projects[idx].trashed_at.is_none() {
                return Err(StoreError::project_not_trashed(
                    "Move this project to Trash before deleting it forever.",
                ));
            }
            state.projects.remove(idx);
            Ok(id.to_string())
        })
        .await
    }

    pub async fn delete_project_forever(&self, id: &str) -> StoreResult<String> {
        self.delete_project_permanent(id).await
    }

    // ---- Folders CRUD ----------------------------------------------------------------------

    pub async fn list_folders(&self) -> StoreResult<Vec<FolderSummary>> {
        self.read(|state| {
            Ok(state
                .folders
                .iter()
                .map(|f| FolderSummary {
                    id: f.id.clone(),
                    name: f.name.clone(),
                })
                .collect())
        })
        .await
    }

    pub async fn create_folder(&self, name: &str) -> StoreResult<FolderSummary> {
        let validated = validate_name(name, "Folder name", MAX_FOLDER_NAME)?;
        self.mutate(|state| {
            let folder = FolderRecord {
                id: Uuid::new_v4().to_string(),
                name: validated,
                created_at: now_iso(),
                extra: BTreeMap::new(),
            };
            let summary = FolderSummary {
                id: folder.id.clone(),
                name: folder.name.clone(),
            };
            state.folders.push(folder);
            Ok(summary)
        })
        .await
    }

    pub async fn rename_folder(&self, id: &str, name: &str) -> StoreResult<FolderSummary> {
        validate_id(id, "Folder ID")?;
        let validated = validate_name(name, "Folder name", MAX_FOLDER_NAME)?;
        self.mutate(|state| {
            let folder = state
                .folders
                .iter_mut()
                .find(|f| f.id == id)
                .ok_or_else(|| StoreError::folder_not_found("Folder does not exist."))?;
            folder.name = validated;
            Ok(FolderSummary {
                id: folder.id.clone(),
                name: folder.name.clone(),
            })
        })
        .await
    }

    pub async fn delete_folder(&self, id: &str) -> StoreResult<DeleteFolderResult> {
        validate_id(id, "Folder ID")?;
        self.mutate(|state| {
            let idx = state
                .folders
                .iter()
                .position(|f| f.id == id)
                .ok_or_else(|| StoreError::folder_not_found("Folder does not exist."))?;
            state.folders.remove(idx);
            let now = now_iso();
            let mut trashed_project_ids = Vec::new();
            for project in &mut state.projects {
                if project.folder_id.as_deref() == Some(id) {
                    project.folder_id = None;
                    if project.trashed_at.is_none() {
                        project.trashed_at = Some(now.clone());
                        project.updated_at = now.clone();
                        project.revision += 1;
                        trashed_project_ids.push(project.document.id.clone());
                    }
                }
            }
            Ok(DeleteFolderResult {
                id: id.to_string(),
                trashed_project_ids,
            })
        })
        .await
    }

    pub async fn move_project(
        &self,
        id: &str,
        folder_id: Option<&str>,
    ) -> StoreResult<ProjectEntry> {
        validate_id(id, "Project ID")?;
        let validated_folder = match folder_id {
            None => None,
            Some(fid) => Some(validate_id(fid, "Folder ID")?),
        };
        self.mutate(|state| {
            require_folder_exists(state, validated_folder.as_deref())?;
            let project =
                require_active_project_mut(state, id, "A trashed project cannot be moved.")?;
            if project.folder_id != validated_folder {
                project.folder_id = validated_folder;
                project.updated_at = now_iso();
            }
            Ok(project.entry())
        })
        .await
    }

    // ---- Saved Easings CRUD ----------------------------------------------------------------

    pub async fn list_easings(&self) -> StoreResult<Vec<SavedEasingRecord>> {
        self.read(|state| Ok(state.easings.clone())).await
    }

    pub async fn save_easing(&self, input: SaveEasingInput) -> StoreResult<SavedEasingRecord> {
        let name = validate_trimmed_name(
            &input.name,
            "Saved easing name",
            MAX_EASING_NAME,
            "ERR_INVALID_NAME",
        )?;
        let easing = EasingSpec::from_value(&input.easing).map_err(|err| {
            StoreError::coded(
                "ERR_INVALID_EASING",
                400,
                format!("Invalid easing value: {err}"),
            )
        })?;
        if let Some(intensity) = input.intensity
            && intensity > 100
        {
            return Err(StoreError::coded(
                "ERR_INVALID_EASING",
                400,
                "Invalid easing value: intensity must be 0 to 100.",
            ));
        }
        let record = SavedEasingRecord {
            id: Uuid::new_v4().to_string(),
            name,
            easing,
            intensity: input.intensity,
            extra: BTreeMap::new(),
        };
        self.mutate(|state| {
            if state.easings.len() >= MAX_EASINGS {
                return Err(StoreError::coded(
                    "ERR_EASING_LIMIT",
                    400,
                    format!("The workspace can store at most {MAX_EASINGS} easings."),
                ));
            }
            state.easings.push(record.clone());
            Ok(record)
        })
        .await
    }

    pub async fn rename_easing(&self, id: &str, name: &str) -> StoreResult<SavedEasingRecord> {
        validate_id(id, "Easing ID")?;
        let validated_name = validate_trimmed_name(
            name,
            "Saved easing name",
            MAX_EASING_NAME,
            "ERR_INVALID_NAME",
        )?;
        self.mutate(|state| {
            let record = state
                .easings
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| {
                    StoreError::coded("ERR_EASING_NOT_FOUND", 404, "Saved easing does not exist.")
                })?;
            record.name = validated_name;
            Ok(record.clone())
        })
        .await
    }

    pub async fn delete_easing(&self, id: &str) -> StoreResult<String> {
        validate_id(id, "Easing ID")?;
        self.mutate(|state| {
            let idx = state
                .easings
                .iter()
                .position(|e| e.id == id)
                .ok_or_else(|| {
                    StoreError::coded("ERR_EASING_NOT_FOUND", 404, "Saved easing does not exist.")
                })?;
            state.easings.remove(idx);
            Ok(id.to_string())
        })
        .await
    }

    // ---- Saved Text Effects CRUD -----------------------------------------------------------

    pub async fn list_text_effects(&self) -> StoreResult<Vec<SavedTextEffectRecord>> {
        self.read(|state| Ok(state.text_effects.clone())).await
    }

    pub async fn save_text_effect(
        &self,
        input: SaveTextEffectInput,
    ) -> StoreResult<SavedTextEffectRecord> {
        let name = validate_trimmed_name(
            &input.name,
            "Saved text effect name",
            120,
            "ERR_INVALID_TEXT_EFFECT",
        )?;
        if !input.animation.is_object() || !input.rest.is_object() {
            return Err(StoreError::coded(
                "ERR_INVALID_TEXT_EFFECT",
                400,
                "Saved text effect animation and rest must be JSON objects.",
            ));
        }
        let record = SavedTextEffectRecord {
            id: Uuid::new_v4().to_string(),
            name,
            animation: input.animation,
            rest: input.rest,
            extra: BTreeMap::new(),
        };
        assert_text_effect_size(&record)?;
        self.mutate(|state| {
            if state.text_effects.len() >= MAX_TEXT_EFFECTS {
                return Err(StoreError::coded(
                    "ERR_TEXT_EFFECT_LIMIT",
                    400,
                    format!("The workspace can store at most {MAX_TEXT_EFFECTS} text effects."),
                ));
            }
            state.text_effects.push(record.clone());
            Ok(record)
        })
        .await
    }

    pub async fn rename_text_effect(
        &self,
        id: &str,
        name: &str,
    ) -> StoreResult<SavedTextEffectRecord> {
        validate_id(id, "Text effect ID")?;
        let validated_name = validate_trimmed_name(
            name,
            "Saved text effect name",
            120,
            "ERR_INVALID_TEXT_EFFECT",
        )?;
        self.mutate(|state| {
            let record = state
                .text_effects
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| {
                    StoreError::coded(
                        "ERR_TEXT_EFFECT_NOT_FOUND",
                        404,
                        "Saved text effect does not exist.",
                    )
                })?;
            let mut candidate = record.clone();
            candidate.name = validated_name.clone();
            assert_text_effect_size(&candidate)?;
            record.name = validated_name;
            Ok(record.clone())
        })
        .await
    }

    pub async fn delete_text_effect(&self, id: &str) -> StoreResult<String> {
        validate_id(id, "Text effect ID")?;
        self.mutate(|state| {
            let idx = state
                .text_effects
                .iter()
                .position(|e| e.id == id)
                .ok_or_else(|| {
                    StoreError::coded(
                        "ERR_TEXT_EFFECT_NOT_FOUND",
                        404,
                        "Saved text effect does not exist.",
                    )
                })?;
            state.text_effects.remove(idx);
            Ok(id.to_string())
        })
        .await
    }

    // ---- Comments CRUD ---------------------------------------------------------------------

    pub async fn add_comment(
        &self,
        project_id: &str,
        input: &NewCommentInput,
        actor: &CommentActor,
    ) -> StoreResult<CommentRecord> {
        validate_id(project_id, "Project ID")?;
        self.mutate(|state| {
            let project = require_active_project_mut(
                state,
                project_id,
                "A trashed project's comments cannot change. Restore the project first.",
            )?;
            let comment = new_comment(
                input,
                project_id,
                &project.document,
                &project.comments,
                actor,
            )?;
            project.updated_at = comment.created_at.clone();
            let visible = public_comment(&comment);
            project.comments.push(comment);
            Ok(visible)
        })
        .await
    }

    pub async fn update_comment(
        &self,
        project_id: &str,
        comment_id: &str,
        patch: &CommentPatch,
        actor: &CommentActor,
    ) -> StoreResult<CommentRecord> {
        validate_id(project_id, "Project ID")?;
        validate_id(comment_id, "Comment ID")?;
        self.mutate(|state| {
            let project = require_active_project_mut(
                state,
                project_id,
                "A trashed project's comments cannot change. Restore the project first.",
            )?;
            let doc = Arc::clone(&project.document);
            let comment = project
                .comments
                .iter_mut()
                .find(|entry| entry.id == comment_id)
                .ok_or_else(|| StoreError::comment_not_found("This comment no longer exists."))?;
            change_comment(comment, patch, &doc, actor)?;
            let visible = public_comment(comment);
            project.updated_at = now_iso();
            Ok(visible)
        })
        .await
    }

    pub async fn delete_comment(
        &self,
        project_id: &str,
        comment_id: &str,
        actor: &CommentActor,
    ) -> StoreResult<Vec<String>> {
        validate_id(project_id, "Project ID")?;
        validate_id(comment_id, "Comment ID")?;
        self.mutate(|state| {
            let project = require_active_project_mut(
                state,
                project_id,
                "A trashed project's comments cannot change. Restore the project first.",
            )?;
            let (remaining, deleted) = remove_comment(&project.comments, comment_id, actor)?;
            project.comments = remaining;
            project.updated_at = now_iso();
            Ok(deleted)
        })
        .await
    }

    pub async fn resolve_comment(
        &self,
        project_id: &str,
        comment_id: &str,
        resolved: bool,
        actor: &CommentActor,
    ) -> StoreResult<CommentRecord> {
        let patch = CommentPatch {
            resolved: Some(resolved),
            ..Default::default()
        };
        self.update_comment(project_id, comment_id, &patch, actor)
            .await
    }
}

fn assert_text_effect_size(record: &SavedTextEffectRecord) -> StoreResult<()> {
    let bytes = serde_json::to_string(record)?.len();
    if bytes > MAX_TEXT_EFFECT_RECORD_BYTES {
        return Err(StoreError::coded(
            "ERR_TEXT_EFFECT_TOO_LARGE",
            400,
            format!("A saved text effect cannot exceed {MAX_TEXT_EFFECT_RECORD_BYTES} bytes."),
        ));
    }
    Ok(())
}

fn require_folder_exists(state: &CachedStoreState, folder_id: Option<&str>) -> StoreResult<()> {
    if let Some(fid) = folder_id
        && !state.folders.iter().any(|f| f.id == fid)
    {
        return Err(StoreError::folder_not_found(
            "Target folder does not exist.",
        ));
    }
    Ok(())
}

fn require_project<'a>(state: &'a CachedStoreState, id: &str) -> StoreResult<&'a CachedProject> {
    state
        .projects
        .iter()
        .find(|p| p.document.id == id)
        .ok_or_else(StoreError::project_not_found)
}

fn require_project_mut<'a>(
    state: &'a mut CachedStoreState,
    id: &str,
) -> StoreResult<&'a mut CachedProject> {
    state
        .projects
        .iter_mut()
        .find(|p| p.document.id == id)
        .ok_or_else(StoreError::project_not_found)
}

fn require_active_project<'a>(
    state: &'a CachedStoreState,
    id: &str,
    trashed_msg: &str,
) -> StoreResult<&'a CachedProject> {
    let project = require_project(state, id)?;
    if project.trashed_at.is_some() {
        return Err(StoreError::project_trashed(trashed_msg));
    }
    Ok(project)
}

fn require_active_project_mut<'a>(
    state: &'a mut CachedStoreState,
    id: &str,
    trashed_msg: &str,
) -> StoreResult<&'a mut CachedProject> {
    let project = require_project_mut(state, id)?;
    if project.trashed_at.is_some() {
        return Err(StoreError::project_trashed(trashed_msg));
    }
    Ok(project)
}
