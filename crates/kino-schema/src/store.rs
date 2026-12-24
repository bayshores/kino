//! Persisted workspace store schema (`store.json`).

use std::collections::{BTreeMap, HashSet};

use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::SchemaError;
use crate::animation::EasingSpec;
use crate::document::Document;
use crate::limits::{
    HISTORY_LIMIT, MAX_COMMENT_MENTIONS, MAX_EASINGS, MAX_FOLDER_NAME, MAX_PROJECT_NAME,
    MAX_TEXT_EFFECT_RECORD_BYTES, MAX_TEXT_EFFECTS, REQUEST_LIMIT, STORE_VERSION,
};
use crate::migrate::migrate_document_value;
use crate::normalize::parse_document_value;
use crate::validate::validate_json_tree;

/// Stored folder entry in `store.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderRecord {
    pub id: String,
    pub name: String,
    pub created_at: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Stored comment or reply attached to a project in `store.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentRecord {
    pub id: String,
    pub text: String,
    pub author: String,
    pub created_at: String,
    pub resolved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_end: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_key_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentions: Option<Vec<String>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Idempotent operation receipt recorded on a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationReceipt {
    pub id: String,
    pub scope: String,
    pub fingerprint: String,
    pub revision: u64,
    pub result: Value,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// The last saved version that still had these scenes, kept so a deleted scene can come back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedScenes {
    pub revision: u64,
    /// The deleted scenes' names.
    pub scenes: Vec<String>,
}

/// Stored project entry in `store.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRecord {
    pub document: Document,
    pub revision: u64,
    pub created_at: String,
    pub updated_at: String,
    pub folder_id: Option<String>,
    pub trashed_at: Option<String>,
    #[serde(default)]
    pub comments: Vec<CommentRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_revisions: Option<Vec<u64>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_scenes: Vec<DeletedScenes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_receipts: Option<Vec<OperationReceipt>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Saved custom easing in `store.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedEasingRecord {
    pub id: String,
    pub name: String,
    pub easing: EasingSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intensity: Option<u32>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Saved reusable text effect in `store.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTextEffectRecord {
    pub id: String,
    pub name: String,
    pub animation: Value,
    pub rest: Value,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Top-level persisted `store.json` state (`STORE_VERSION = 1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreFile {
    pub version: u32,
    #[serde(default)]
    pub folders: Vec<FolderRecord>,
    #[serde(default)]
    pub projects: Vec<ProjectRecord>,
    #[serde(default)]
    pub easings: Vec<SavedEasingRecord>,
    #[serde(default)]
    pub text_effects: Vec<SavedTextEffectRecord>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for StoreFile {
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

fn validate_store_id(
    value: Option<&Value>,
    label: &str,
    re: &Regex,
) -> Result<String, SchemaError> {
    let s = value.and_then(Value::as_str).ok_or_else(|| {
        SchemaError::validation(
            label,
            format!("{label} must contain 1 to 128 letters, numbers, underscores, or hyphens."),
        )
    })?;
    if !re.is_match(s) {
        return Err(SchemaError::validation(
            label,
            format!("{label} must contain 1 to 128 letters, numbers, underscores, or hyphens."),
        ));
    }
    Ok(s.to_string())
}

fn validate_store_name(
    value: Option<&Value>,
    label: &str,
    max_len: usize,
) -> Result<String, SchemaError> {
    let s = value
        .and_then(Value::as_str)
        .ok_or_else(|| SchemaError::validation(label, format!("{label} must be a string.")))?;
    let trimmed = s.trim();
    let has_forbidden = trimmed
        .chars()
        .any(|c| c == '/' || c == '\\' || (c as u32) <= 0x1f || (c as u32) == 0x7f);
    if trimmed.is_empty() || trimmed.len() > max_len || has_forbidden {
        return Err(SchemaError::validation(
            label,
            format!(
                "{label} must be 1 to {max_len} characters and cannot contain slashes or control characters."
            ),
        ));
    }
    Ok(trimmed.to_string())
}

fn valid_stored_comments(
    comments: &[Value],
    id_re: &Regex,
    scene_id_re: &Regex,
    author_id_re: &Regex,
    hash_re: &Regex,
) -> bool {
    let mut ids = HashSet::new();
    let mut roots = HashSet::new();
    for comment in comments {
        let Some(obj) = comment.as_object() else {
            return false;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            return false;
        };
        if !ids.insert(id.to_string()) {
            return false;
        }
        if !obj.get("text").is_some_and(Value::is_string)
            || !obj.get("author").is_some_and(Value::is_string)
            || !obj.get("createdAt").is_some_and(Value::is_string)
            || !obj.get("resolved").is_some_and(Value::is_boolean)
        {
            return false;
        }
        if let Some(pid) = obj.get("parentId") {
            if !pid.as_str().is_some_and(|s| id_re.is_match(s)) {
                return false;
            }
        } else {
            roots.insert(id.to_string());
        }
        if let Some(aid) = obj.get("authorId")
            && !aid.as_str().is_some_and(|s| author_id_re.is_match(s))
        {
            return false;
        }
        if let Some(hash) = obj.get("authorKeyHash")
            && !hash.as_str().is_some_and(|s| hash_re.is_match(s))
        {
            return false;
        }
        if let Some(edited) = obj.get("editedAt")
            && !edited.is_string()
        {
            return false;
        }
        let time_val = obj.get("time").and_then(Value::as_f64);
        if obj.contains_key("time") && !time_val.is_some_and(|t| t.is_finite() && t >= 0.0) {
            return false;
        }
        if let Some(end) = obj.get("timeEnd") {
            let start = time_val.unwrap_or(0.0);
            if !end.as_f64().is_some_and(|e| e.is_finite() && e > start) {
                return false;
            }
        }
        if let Some(lid) = obj.get("layerId")
            && !lid.as_str().is_some_and(|s| scene_id_re.is_match(s))
        {
            return false;
        }
        if let Some(mentions) = obj.get("mentions")
            && !mentions.as_array().is_some_and(|arr| {
                arr.len() <= MAX_COMMENT_MENTIONS && arr.iter().all(Value::is_string)
            })
        {
            return false;
        }
    }
    comments.iter().all(|c| {
        c.get("parentId")
            .and_then(Value::as_str)
            .is_none_or(|pid| roots.contains(pid))
    })
}

/// Validate and parse a persisted `store.json` string.
pub fn parse_store_file(input: &str) -> Result<StoreFile, SchemaError> {
    let raw: Value = serde_json::from_str(input)?;
    parse_store_value(raw)
}

/// Checks each project's tree against the limits by itself: many projects are not one large one.
fn validate_trees(store: &mut Value) -> Result<(), SchemaError> {
    let projects = match store.get_mut("projects") {
        Some(list) if list.is_array() => list.take(),
        _ => return validate_json_tree(store),
    };
    validate_json_tree(store)?;
    for (n, project) in projects.as_array().into_iter().flatten().enumerate() {
        validate_json_tree(project).map_err(|e| match e {
            // Which project it is in is the only way to find it.
            SchemaError::Validation { path, message } => SchemaError::validation(
                path.replacen("document", &format!("document.projects[{n}]"), 1),
                message,
            ),
            other => other,
        })?;
    }
    store["projects"] = projects;
    Ok(())
}

/// Validate and parse a persisted `store.json` value.
pub fn parse_store_value(mut value: Value) -> Result<StoreFile, SchemaError> {
    validate_trees(&mut value)?;

    let id_re = Regex::new(r"^[A-Za-z0-9_-]{1,128}$").expect("valid regex");
    let scene_id_re = Regex::new(r"^[A-Za-z0-9._:-]{1,128}$").expect("valid regex");
    let history_id_re =
        Regex::new(r"(?i)^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$").expect("valid regex");
    let request_id_re = Regex::new(r"^[A-Za-z0-9_.:-]{1,128}$").expect("valid regex");
    let sha256_re = Regex::new(r"^[a-f0-9]{64}$").expect("valid regex");
    let author_id_re = Regex::new(r"^[A-Za-z0-9_-]{8,128}$").expect("valid regex");

    let obj = value.as_object_mut().ok_or_else(|| {
        SchemaError::validation(
            "store",
            "The project store has an unsupported or invalid format.",
        )
    })?;

    if obj.get("version").and_then(Value::as_u64) != Some(u64::from(STORE_VERSION)) {
        return Err(SchemaError::validation(
            "store.version",
            "The project store has an unsupported or invalid format.",
        ));
    }

    if !obj.contains_key("easings") {
        obj.insert("easings".to_string(), Value::Array(Vec::new()));
    }
    if !obj.contains_key("textEffects") {
        obj.insert("textEffects".to_string(), Value::Array(Vec::new()));
    }

    // Validate saved easings
    {
        let easings = obj
            .get_mut("easings")
            .and_then(Value::as_array_mut)
            .filter(|a| a.len() <= MAX_EASINGS)
            .ok_or_else(|| {
                SchemaError::validation(
                    "store.easings",
                    "The project store contains an invalid saved easing list.",
                )
            })?;
        let mut ids = HashSet::new();
        for item in easings.iter_mut() {
            let rec = item.as_object_mut().ok_or_else(|| {
                SchemaError::validation(
                    "store.easings",
                    "The project store contains an invalid saved easing.",
                )
            })?;
            let id = validate_store_id(rec.get("id"), "Easing ID", &id_re)?;
            if !ids.insert(id) {
                return Err(SchemaError::validation(
                    "store.easings",
                    "The project store contains an invalid saved easing.",
                ));
            }
            let easing_val = rec.get("easing").ok_or_else(|| {
                SchemaError::validation(
                    "store.easings",
                    "The project store contains an invalid saved easing.",
                )
            })?;
            let normalized_easing = EasingSpec::from_value(easing_val).map_err(|_| {
                SchemaError::validation(
                    "store.easings",
                    "The project store contains an invalid saved easing.",
                )
            })?;
            rec.insert("easing".to_string(), normalized_easing.to_value());
            if let Some(intensity) = rec.get("intensity")
                && !intensity.as_u64().is_some_and(|n| n <= 100)
            {
                return Err(SchemaError::validation(
                    "store.easings",
                    "The project store contains an invalid saved easing.",
                ));
            }
        }
    }

    // Validate saved text effects
    {
        let effects = obj
            .get("textEffects")
            .and_then(Value::as_array)
            .filter(|a| a.len() <= MAX_TEXT_EFFECTS)
            .ok_or_else(|| {
                SchemaError::validation(
                    "store.textEffects",
                    "The project store contains an invalid saved text effect list.",
                )
            })?;
        let mut ids = HashSet::new();
        for item in effects {
            let rec = item.as_object().ok_or_else(|| {
                SchemaError::validation(
                    "store.textEffects",
                    "The project store contains an invalid saved text effect.",
                )
            })?;
            let id = validate_store_id(rec.get("id"), "Text effect ID", &id_re)?;
            if !ids.insert(id) || !rec.contains_key("animation") || !rec.contains_key("rest") {
                return Err(SchemaError::validation(
                    "store.textEffects",
                    "The project store contains an invalid saved text effect.",
                ));
            }
            if serde_json::to_string(item).map_or(true, |s| s.len() > MAX_TEXT_EFFECT_RECORD_BYTES)
            {
                return Err(SchemaError::validation(
                    "store.textEffects",
                    format!(
                        "A saved text effect cannot exceed {MAX_TEXT_EFFECT_RECORD_BYTES} bytes."
                    ),
                ));
            }
        }
    }

    // Validate folders
    let mut folder_ids = HashSet::new();
    {
        let folders = obj
            .get("folders")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                SchemaError::validation(
                    "store.folders",
                    "The project store has an unsupported or invalid format.",
                )
            })?;
        for folder in folders {
            let rec = folder.as_object().ok_or_else(|| {
                SchemaError::validation(
                    "store.folders",
                    "The project store contains an invalid folder.",
                )
            })?;
            let id = validate_store_id(rec.get("id"), "Folder ID", &id_re)?;
            validate_store_name(rec.get("name"), "Folder name", MAX_FOLDER_NAME)?;
            if !folder_ids.insert(id) {
                return Err(SchemaError::validation(
                    "store.folders",
                    "The project store contains duplicate folders.",
                ));
            }
            if !rec.get("createdAt").is_some_and(Value::is_string) {
                return Err(SchemaError::validation(
                    "store.folders",
                    "The project store contains an invalid folder timestamp.",
                ));
            }
        }
    }

    // Validate projects (including migrating & parsing embedded documents)
    let mut project_ids = HashSet::new();
    {
        let projects = obj
            .get_mut("projects")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| {
                SchemaError::validation(
                    "store.projects",
                    "The project store has an unsupported or invalid format.",
                )
            })?;
        for project in projects.iter_mut() {
            let rec = project.as_object_mut().ok_or_else(|| {
                SchemaError::validation(
                    "store.projects",
                    "The project store contains an invalid project.",
                )
            })?;
            let raw_doc = rec.get("document").cloned().ok_or_else(|| {
                SchemaError::validation(
                    "store.projects.document",
                    "Project document must be a JSON object.",
                )
            })?;
            let migrated = migrate_document_value(raw_doc);
            let parsed_doc = parse_document_value(migrated)?;
            validate_store_id(
                Some(&Value::String(parsed_doc.id.clone())),
                "Project ID",
                &id_re,
            )?;
            validate_store_name(
                Some(&Value::String(parsed_doc.name.clone())),
                "Project name",
                MAX_PROJECT_NAME,
            )?;
            if !project_ids.insert(parsed_doc.id.clone()) {
                return Err(SchemaError::validation(
                    "store.projects",
                    "The project store contains duplicate project IDs.",
                ));
            }
            let revision = rec
                .get("revision")
                .and_then(Value::as_u64)
                .filter(|&r| r >= 1)
                .ok_or_else(|| {
                    SchemaError::validation(
                        "store.projects",
                        "The project store contains invalid project metadata.",
                    )
                })?;
            if !rec.get("createdAt").is_some_and(Value::is_string)
                || !rec.get("updatedAt").is_some_and(Value::is_string)
            {
                return Err(SchemaError::validation(
                    "store.projects",
                    "The project store contains invalid project metadata.",
                ));
            }
            let comments = rec
                .get("comments")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    SchemaError::validation(
                        "store.projects",
                        "The project store contains invalid project metadata.",
                    )
                })?;
            if !valid_stored_comments(comments, &id_re, &scene_id_re, &author_id_re, &sha256_re) {
                return Err(SchemaError::validation(
                    "store.projects.comments",
                    "The project store contains an invalid comment.",
                ));
            }
            if let Some(hid) = rec.get("historyId")
                && !hid.as_str().is_some_and(|s| history_id_re.is_match(s))
            {
                return Err(SchemaError::validation(
                    "store.projects",
                    "The project store contains invalid revision history.",
                ));
            }
            if let Some(hrevs) = rec.get("historyRevisions") {
                let valid_revs = rec.contains_key("historyId")
                    && hrevs.as_array().is_some_and(|arr| {
                        if arr.len() >= HISTORY_LIMIT {
                            return false;
                        }
                        let mut seen = HashSet::new();
                        arr.iter().all(|r| {
                            r.as_u64()
                                .is_some_and(|n| n >= 1 && n < revision && seen.insert(n))
                        })
                    });
                if !valid_revs {
                    return Err(SchemaError::validation(
                        "store.projects",
                        "The project store contains invalid revision history.",
                    ));
                }
            }
            if let Some(receipts) = rec.get("operationReceipts") {
                let valid_receipts = receipts.as_array().is_some_and(|arr| {
                    arr.len() <= REQUEST_LIMIT
                        && arr.iter().all(|r| {
                            let Some(ro) = r.as_object() else {
                                return false;
                            };
                            let id_ok = ro
                                .get("id")
                                .and_then(Value::as_str)
                                .is_some_and(|s| request_id_re.is_match(s));
                            let scope_ok = ro
                                .get("scope")
                                .and_then(Value::as_str)
                                .is_some_and(|s| s == "owner" || history_id_re.is_match(s));
                            let fp_ok = ro
                                .get("fingerprint")
                                .and_then(Value::as_str)
                                .is_some_and(|s| sha256_re.is_match(s));
                            let rev_ok =
                                ro.get("revision")
                                    .and_then(Value::as_u64)
                                    .is_some_and(|rev| {
                                        rev >= 1
                                            && rev <= revision
                                            && ro
                                                .get("result")
                                                .and_then(Value::as_object)
                                                .and_then(|res| res.get("revision"))
                                                .and_then(Value::as_u64)
                                                == Some(rev)
                                    });
                            id_ok && scope_ok && fp_ok && rev_ok
                        })
                });
                if !valid_receipts {
                    return Err(SchemaError::validation(
                        "store.projects",
                        "The project store contains invalid revision history.",
                    ));
                }
            }
            match rec.get("folderId") {
                None | Some(Value::Null) => {}
                Some(Value::String(fid)) if folder_ids.contains(fid) => {}
                _ => {
                    return Err(SchemaError::validation(
                        "store.projects.folderId",
                        "The project store refers to a missing folder.",
                    ));
                }
            }
            match rec.get("trashedAt") {
                None | Some(Value::Null) | Some(Value::String(_)) => {}
                _ => {
                    return Err(SchemaError::validation(
                        "store.projects.trashedAt",
                        "The project store contains an invalid trash timestamp.",
                    ));
                }
            }
            rec.insert("document".to_string(), serde_json::to_value(&parsed_doc)?);
        }
    }

    Ok(serde_json::from_value(value)?)
}
