//! Comment rules, anonymous key-hash authorship, placement validation, and formatting,
//! ported 1:1 from `backend/comments.mjs`.

use std::collections::{BTreeMap, HashSet};

use chrono::Utc;
use kino_schema::{
    CommentRecord, Document, Scene, MAX_COMMENTS_PER_PROJECT, MAX_COMMENT_AUTHOR,
    MAX_COMMENT_COORDINATE, MAX_COMMENT_MENTIONS, MAX_COMMENT_TEXT, MAX_TIME,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::error::{StoreError, StoreResult};
use crate::shares::AccessRole;

pub const COMMENT_KEY_HEADER: &str = "x-kino-comment-key";
pub const MAX_COMMENT_TIME: f64 = MAX_TIME;

/// Request actor performing a comment action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentActor {
    pub role: AccessRole,
    pub key_hash: Option<String>,
}

impl CommentActor {
    pub fn local_owner() -> Self {
        Self {
            role: AccessRole::Owner,
            key_hash: None,
        }
    }

    pub fn with_key_hash(role: AccessRole, key_hash: Option<String>) -> Self {
        Self { role, key_hash }
    }
}

/// Input for creating a new comment or reply.
#[derive(Debug, Clone, Default)]
pub struct NewCommentInput {
    pub text: String,
    pub author: Option<String>,
    pub mentions: Option<Vec<String>>,
    pub parent_id: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub scene_id: Option<String>,
    pub time: Option<f64>,
    pub time_end: Option<f64>,
    pub layer_id: Option<String>,
    /// Rejected if supplied: callers must never supply `authorId` directly.
    pub author_id: Option<String>,
}

/// Tri-state field patch for updating an existing comment:
/// `None` = omitted, `Some(None)` = explicitly set to `null` (clear), `Some(Some(v))` = set value.
#[derive(Debug, Clone, Default)]
pub struct CommentPatch {
    pub text: Option<String>,
    pub mentions: Option<Vec<String>>,
    pub resolved: Option<bool>,
    pub x: Option<Option<f64>>,
    pub y: Option<Option<f64>>,
    pub scene_id: Option<Option<String>>,
    pub time: Option<Option<f64>>,
    pub time_end: Option<Option<f64>>,
    pub layer_id: Option<Option<String>>,
}

/// True when `role` is allowed to create, edit, move, resolve, or delete comments.
pub fn can_write_comments(role: AccessRole) -> bool {
    matches!(
        role,
        AccessRole::Owner | AccessRole::Edit | AccessRole::Comment
    )
}

fn is_id_str(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_scene_id_str(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_comment_key_str(s: &str) -> bool {
    (32..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn sha256_hex(input: &[u8]) -> String {
    let digest = Sha256::digest(input);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Hash a private `X-Kino-Comment-Key` header value into its stored 64-char SHA-256 hex digest.
pub fn comment_key_hash(key: Option<&str>) -> StoreResult<Option<String>> {
    match key {
        None | Some("") => Ok(None),
        Some(raw) => {
            if !is_comment_key_str(raw) {
                return Err(StoreError::invalid_comment(
                    "The comment key must be 32 to 128 letters, numbers, underscores, or hyphens.",
                ));
            }
            Ok(Some(sha256_hex(raw.as_bytes())))
        }
    }
}

/// Compute the deterministic per-project public author ID from a key hash.
/// Never rename the `"kino-comment-author"` domain prefix.
pub fn author_id_for_key_hash(project_id: &str, key_hash: &str) -> String {
    let payload = format!("kino-comment-author\n{project_id}\n{key_hash}");
    sha256_hex(payload.as_bytes())[..32].to_string()
}

/// Constant-time check comparing a stored key hash against a request key hash.
pub fn same_author_key(stored_hash: Option<&str>, key_hash: Option<&str>) -> bool {
    let (Some(left), Some(right)) = (stored_hash, key_hash) else {
        return false;
    };
    if !is_sha256_hex(left) || !is_sha256_hex(right) {
        return false;
    }
    bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

/// Return a public copy of a comment with `author_key_hash` stripped.
pub fn public_comment(comment: &CommentRecord) -> CommentRecord {
    let mut copy = comment.clone();
    copy.author_key_hash = None;
    copy
}

/// Return public copies of all comments with `author_key_hash` stripped.
pub fn public_comments(comments: &[CommentRecord]) -> Vec<CommentRecord> {
    comments.iter().map(public_comment).collect()
}

fn has_text_control_chars(s: &str) -> bool {
    s.chars().any(|c| {
        let code = c as u32;
        matches!(code, 0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0x7F)
    })
}

fn has_name_control_chars(s: &str) -> bool {
    s.chars().any(|c| {
        let code = c as u32;
        code <= 0x1F || code == 0x7F
    })
}

fn validate_text(value: &str) -> StoreResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_COMMENT_TEXT || has_text_control_chars(trimmed) {
        return Err(StoreError::invalid_comment(format!(
            "Comment text must be 1 to {MAX_COMMENT_TEXT} characters."
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_display_name(value: &str, label: &str) -> StoreResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_COMMENT_AUTHOR || has_name_control_chars(trimmed) {
        return Err(StoreError::invalid_comment(format!(
            "{label} must be 1 to {MAX_COMMENT_AUTHOR} characters."
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_author(value: Option<&str>) -> StoreResult<String> {
    match value {
        None => Ok("Guest".to_string()),
        Some(raw) if raw.trim().is_empty() => Ok("Guest".to_string()),
        Some(raw) => validate_display_name(raw, "Comment author"),
    }
}

fn validate_mentions(values: &[String]) -> StoreResult<Vec<String>> {
    if values.len() > MAX_COMMENT_MENTIONS {
        return Err(StoreError::invalid_comment(format!(
            "Mentions must be a list of at most {MAX_COMMENT_MENTIONS} display names."
        )));
    }
    let mut seen = HashSet::new();
    let mut deduped = Vec::with_capacity(values.len());
    for raw in values {
        let clean = validate_display_name(raw, "Each mention")?;
        if seen.insert(clean.clone()) {
            deduped.push(clean);
        }
    }
    Ok(deduped)
}

fn validate_coordinate(value: f64, label: &str) -> StoreResult<f64> {
    if !value.is_finite() || value < 0.0 || value > MAX_COMMENT_COORDINATE {
        return Err(StoreError::invalid_comment(format!(
            "{label} must be a finite number between 0 and {MAX_COMMENT_COORDINATE}."
        )));
    }
    Ok(value)
}

fn validate_time(value: f64) -> StoreResult<f64> {
    if !value.is_finite() || value < 0.0 {
        return Err(StoreError::invalid_comment(
            "Comment time must be a finite number of seconds, 0 or more.",
        ));
    }
    Ok(value)
}

/// Round `time` to the millisecond without exceeding `duration`.
pub fn time_in_scene(time: f64, duration: f64) -> StoreResult<f64> {
    let milliseconds = (time * 1000.0).round();
    if milliseconds / 1000.0 <= duration {
        return Ok(milliseconds / 1000.0);
    }
    if time <= duration {
        return Ok((milliseconds - 1.0) / 1000.0);
    }
    Err(StoreError::invalid_comment(
        "Comment time must be within the scene's duration.",
    ))
}

fn find_scene<'a>(document: &'a Document, scene_id: &str) -> StoreResult<&'a Scene> {
    document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| {
            StoreError::invalid_comment("Comment scene does not exist in this project.")
        })
}

#[derive(Default)]
struct Placement {
    x: Option<f64>,
    y: Option<f64>,
    scene_id: Option<String>,
    time: Option<f64>,
    time_end: Option<f64>,
    layer_id: Option<String>,
}

fn place_in_scene(place: &mut Placement, scene: &Scene, check_fields: &[&str]) -> StoreResult<()> {
    if check_fields.contains(&"x")
        && let Some(x) = place.x
            && scene.width.is_finite() && x > scene.width {
                return Err(StoreError::invalid_comment(
                    "Comment x must be within the selected scene.",
                ));
            }
    if check_fields.contains(&"y")
        && let Some(y) = place.y
            && scene.height.is_finite() && y > scene.height {
                return Err(StoreError::invalid_comment(
                    "Comment y must be within the selected scene.",
                ));
            }
    let duration = if scene.duration.is_finite() {
        scene.duration
    } else {
        MAX_COMMENT_TIME
    };
    if check_fields.contains(&"time")
        && let Some(t) = place.time {
            place.time = Some(time_in_scene(t, duration)?);
        }
    if check_fields.contains(&"timeEnd")
        && let Some(te) = place.time_end {
            place.time_end = Some(time_in_scene(te, duration)?);
        }
    if (check_fields.contains(&"time") || check_fields.contains(&"timeEnd"))
        && let Some(te) = place.time_end {
            let start = place.time.unwrap_or(f64::NAN);
            if te.partial_cmp(&start) != Some(std::cmp::Ordering::Greater) {
                return Err(StoreError::invalid_comment(
                    "Comment timeEnd must be after its time.",
                ));
            }
        }
    if check_fields.contains(&"layerId")
        && let Some(ref lid) = place.layer_id
            && !scene.layers.iter().any(|l| l.id == *lid) {
                return Err(StoreError::invalid_comment(
                    "Comment layer does not exist in its scene.",
                ));
            }
    Ok(())
}

/// Validate and build a new stored `CommentRecord` (still contains `author_key_hash`; pass
/// through [`public_comment`] before returning externally).
pub fn new_comment(
    input: &NewCommentInput,
    project_id: &str,
    document: &Document,
    existing_comments: &[CommentRecord],
    actor: &CommentActor,
) -> StoreResult<CommentRecord> {
    if !can_write_comments(actor.role) {
        return Err(StoreError::comment_forbidden(
            "This link permits viewing. A comment or edit link is needed to post comments.",
        ));
    }
    if existing_comments.len() >= MAX_COMMENTS_PER_PROJECT {
        return Err(StoreError::comment_limit(MAX_COMMENTS_PER_PROJECT));
    }
    if input.author_id.is_some() {
        return Err(StoreError::invalid_comment(
            "Leave out authorId: the server works it out from the comment key (X-Kino-Comment-Key header).",
        ));
    }

    let mut comment = CommentRecord {
        id: Uuid::new_v4().to_string(),
        text: validate_text(&input.text)?,
        author: validate_author(input.author.as_deref())?,
        created_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        resolved: false,
        x: None,
        y: None,
        scene_id: None,
        time: None,
        time_end: None,
        layer_id: None,
        parent_id: None,
        author_id: None,
        author_key_hash: None,
        edited_at: None,
        mentions: None,
        extra: BTreeMap::new(),
    };

    if let Some(ref kh) = actor.key_hash {
        comment.author_id = Some(author_id_for_key_hash(project_id, kh));
        comment.author_key_hash = Some(kh.clone());
    }

    if let Some(ref raw_mentions) = input.mentions {
        let mentions = validate_mentions(raw_mentions)?;
        if !mentions.is_empty() {
            comment.mentions = Some(mentions);
        }
    }

    if let Some(ref raw_parent_id) = input.parent_id {
        if !is_id_str(raw_parent_id) {
            return Err(StoreError::invalid_comment(
                "Reply parent ID must contain 1 to 128 letters, numbers, underscores, or hyphens.",
            ));
        }
        let parent = existing_comments
            .iter()
            .find(|c| c.id == *raw_parent_id)
            .ok_or_else(|| {
                StoreError::comment_not_found("The comment you replied to no longer exists.")
            })?;
        if parent.parent_id.is_some() {
            return Err(StoreError::invalid_comment(
                "Replies cannot have replies. Reply to the thread's first comment.",
            ));
        }
        if input.x.is_some()
            || input.y.is_some()
            || input.scene_id.is_some()
            || input.time.is_some()
            || input.time_end.is_some()
            || input.layer_id.is_some()
        {
            return Err(StoreError::invalid_comment(
                "A reply uses its thread's place on the canvas and timeline; send it without x, y, sceneId, time, timeEnd, or layerId.",
            ));
        }
        comment.parent_id = Some(raw_parent_id.clone());
        return Ok(comment);
    }

    let mut place = Placement::default();
    if let Some(x) = input.x {
        place.x = Some(validate_coordinate(x, "Comment x")?);
    }
    if let Some(y) = input.y {
        place.y = Some(validate_coordinate(y, "Comment y")?);
    }
    if let Some(time) = input.time {
        if input.scene_id.is_none() {
            return Err(StoreError::invalid_comment(
                "A comment time needs the scene it belongs to (sceneId).",
            ));
        }
        place.time = Some(validate_time(time)?);
    }
    if let Some(time_end) = input.time_end {
        if input.time.is_none() {
            return Err(StoreError::invalid_comment(
                "A comment range needs its start (time) as well as timeEnd.",
            ));
        }
        place.time_end = Some(validate_time(time_end)?);
    }
    if let Some(ref lid) = input.layer_id {
        if input.scene_id.is_none() {
            return Err(StoreError::invalid_comment(
                "A comment layer needs the scene it belongs to (sceneId).",
            ));
        }
        if !is_scene_id_str(lid) {
            return Err(StoreError::invalid_comment(
                "Layer ID must contain 1 to 128 letters, numbers, dots, colons, underscores, or hyphens.",
            ));
        }
        place.layer_id = Some(lid.clone());
    }
    if let Some(ref sid) = input.scene_id {
        if !is_scene_id_str(sid) {
            return Err(StoreError::invalid_comment(
                "Scene ID must contain 1 to 128 letters, numbers, dots, colons, underscores, or hyphens.",
            ));
        }
        place.scene_id = Some(sid.clone());
        let scene = find_scene(document, sid)?;
        place_in_scene(
            &mut place,
            scene,
            &["x", "y", "sceneId", "time", "timeEnd", "layerId"],
        )?;
    }

    comment.x = place.x;
    comment.y = place.y;
    comment.scene_id = place.scene_id;
    comment.time = place.time;
    comment.time_end = place.time_end;
    comment.layer_id = place.layer_id;
    Ok(comment)
}

/// Apply `patch` to `comment` in place after checking every field and the actor's permissions.
/// Nothing changes on error.
pub fn change_comment(
    comment: &mut CommentRecord,
    patch: &CommentPatch,
    document: &Document,
    actor: &CommentActor,
) -> StoreResult<()> {
    let any_field = patch.text.is_some()
        || patch.mentions.is_some()
        || patch.resolved.is_some()
        || patch.x.is_some()
        || patch.y.is_some()
        || patch.scene_id.is_some()
        || patch.time.is_some()
        || patch.time_end.is_some()
        || patch.layer_id.is_some();

    if !any_field {
        return Err(StoreError::invalid_comment(
            "Choose something to change on the comment.",
        ));
    }
    if !can_write_comments(actor.role) {
        return Err(StoreError::comment_forbidden(
            "This link permits viewing. A comment or edit link is needed to change comments.",
        ));
    }

    let mut next_text: Option<String> = None;
    let mut next_mentions: Option<Vec<String>> = None;

    if patch.text.is_some() || patch.mentions.is_some() {
        if comment.author_key_hash.is_none() {
            return Err(StoreError::comment_forbidden(
                "This comment was posted without an author key, so its text cannot be edited. The owner can delete it.",
            ));
        }
        if !same_author_key(comment.author_key_hash.as_deref(), actor.key_hash.as_deref()) {
            return Err(StoreError::comment_forbidden(
                "Only the person who wrote this comment can edit it.",
            ));
        }
        if let Some(ref text) = patch.text {
            next_text = Some(validate_text(text)?);
        }
        if let Some(ref mentions) = patch.mentions {
            next_mentions = Some(validate_mentions(mentions)?);
        }
    }

    let mut moving: Vec<&str> = Vec::new();
    if patch.x.is_some() {
        moving.push("x");
    }
    if patch.y.is_some() {
        moving.push("y");
    }
    if patch.scene_id.is_some() {
        moving.push("sceneId");
    }
    if patch.time.is_some() {
        moving.push("time");
    }
    if patch.time_end.is_some() {
        moving.push("timeEnd");
    }
    if patch.layer_id.is_some() {
        moving.push("layerId");
    }

    let mut next_place = Placement {
        x: comment.x,
        y: comment.y,
        scene_id: comment.scene_id.clone(),
        time: comment.time,
        time_end: comment.time_end,
        layer_id: comment.layer_id.clone(),
    };

    if !moving.is_empty() {
        if comment.parent_id.is_some() {
            return Err(StoreError::invalid_comment(
                "A reply moves with its thread. Move the thread's first comment instead.",
            ));
        }

        if matches!(patch.scene_id, Some(None)) {
            let other_non_null = matches!(patch.x, Some(Some(_)))
                || matches!(patch.y, Some(Some(_)))
                || matches!(patch.time, Some(Some(_)))
                || matches!(patch.time_end, Some(Some(_)))
                || matches!(patch.layer_id, Some(Some(_)));
            if other_non_null {
                return Err(StoreError::invalid_comment(
                    "A whole-video comment has no x, y, time, timeEnd, or layerId.",
                ));
            }
            next_place = Placement::default();
            moving.clear();
        } else {
            if let Some(ref vx) = patch.x {
                next_place.x = match vx {
                    Some(v) => Some(validate_coordinate(*v, "Comment x")?),
                    None => {
                        return Err(StoreError::invalid_comment(format!(
                            "Comment x must be a finite number between 0 and {MAX_COMMENT_COORDINATE}."
                        )));
                    }
                };
            }
            if let Some(ref vy) = patch.y {
                next_place.y = match vy {
                    Some(v) => Some(validate_coordinate(*v, "Comment y")?),
                    None => {
                        return Err(StoreError::invalid_comment(format!(
                            "Comment y must be a finite number between 0 and {MAX_COMMENT_COORDINATE}."
                        )));
                    }
                };
            }
            if let Some(ref vt) = patch.time {
                next_place.time = match vt {
                    Some(v) => Some(validate_time(*v)?),
                    None => {
                        return Err(StoreError::invalid_comment(
                            "Comment time must be a finite number of seconds, 0 or more.",
                        ));
                    }
                };
            }
            if let Some(ref vte) = patch.time_end {
                next_place.time_end = match vte {
                    Some(v) => Some(validate_time(*v)?),
                    None => None,
                };
            }
            if let Some(ref vlid) = patch.layer_id {
                next_place.layer_id = match vlid {
                    Some(lid) => {
                        if !is_scene_id_str(lid) {
                            return Err(StoreError::invalid_comment(
                                "Layer ID must contain 1 to 128 letters, numbers, dots, colons, underscores, or hyphens.",
                            ));
                        }
                        Some(lid.clone())
                    }
                    None => None,
                };
            }
            if let Some(Some(ref sid)) = patch.scene_id {
                if !is_scene_id_str(sid) {
                    return Err(StoreError::invalid_comment(
                        "Scene ID must contain 1 to 128 letters, numbers, dots, colons, underscores, or hyphens.",
                    ));
                }
                next_place.scene_id = Some(sid.clone());
            }

            if next_place.time.is_some() && next_place.scene_id.is_none() {
                return Err(StoreError::invalid_comment(
                    "A comment time needs the scene it belongs to (sceneId).",
                ));
            }
            if next_place.layer_id.is_some() && next_place.scene_id.is_none() {
                return Err(StoreError::invalid_comment(
                    "A comment layer needs the scene it belongs to (sceneId).",
                ));
            }
            if next_place.time_end.is_some() && next_place.time.is_none() {
                return Err(StoreError::invalid_comment(
                    "A comment range needs its start (time) as well as timeEnd.",
                ));
            }

            if let Some(ref sid) = next_place.scene_id.clone() {
                let changed_scene = moving.contains(&"sceneId")
                    && next_place.scene_id.as_deref() != comment.scene_id.as_deref();
                let all_fields = ["x", "y", "sceneId", "time", "timeEnd", "layerId"];
                let check = if changed_scene {
                    &all_fields[..]
                } else {
                    &moving[..]
                };
                let scene = find_scene(document, sid)?;
                place_in_scene(&mut next_place, scene, check)?;
            }
        }
    }

    if patch.resolved.is_some() && comment.parent_id.is_some() {
        return Err(StoreError::invalid_comment(
            "Resolve the thread from its first comment.",
        ));
    }

    let text_changed = next_text.as_deref().is_some_and(|t| t != comment.text);
    let mentions_changed = next_mentions
        .as_ref()
        .is_some_and(|m| m.as_slice() != comment.mentions.as_deref().unwrap_or(&[]));

    if let Some(t) = next_text {
        comment.text = t;
    }
    if let Some(m) = next_mentions {
        comment.mentions = if m.is_empty() { None } else { Some(m) };
    }
    if let Some(r) = patch.resolved {
        comment.resolved = r;
    }
    comment.x = next_place.x;
    comment.y = next_place.y;
    comment.scene_id = next_place.scene_id;
    comment.time = next_place.time;
    comment.time_end = next_place.time_end;
    comment.layer_id = next_place.layer_id;

    if text_changed || mentions_changed {
        comment.edited_at = Some(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    Ok(())
}

/// Remove `comment_id` from `comments`. Deleting a root comment removes its replies too.
/// Returns `(remaining, deleted_ids)`.
pub fn remove_comment(
    comments: &[CommentRecord],
    comment_id: &str,
    actor: &CommentActor,
) -> StoreResult<(Vec<CommentRecord>, Vec<String>)> {
    if !can_write_comments(actor.role) {
        return Err(StoreError::comment_forbidden(
            "This link permits viewing. A comment or edit link is needed to change comments.",
        ));
    }
    let comment = comments
        .iter()
        .find(|entry| entry.id == comment_id)
        .ok_or_else(|| StoreError::comment_not_found("This comment no longer exists."))?;
    if actor.role != AccessRole::Owner
        && !same_author_key(comment.author_key_hash.as_deref(), actor.key_hash.as_deref())
    {
        return Err(StoreError::comment_forbidden(
            "Only the person who wrote this comment or the file's owner can delete it.",
        ));
    }

    let mut deleted_set = HashSet::new();
    let mut deleted = Vec::new();
    deleted_set.insert(comment.id.clone());
    deleted.push(comment.id.clone());
    if comment.parent_id.is_none() {
        for entry in comments {
            if entry.parent_id.as_deref() == Some(comment.id.as_str())
                && deleted_set.insert(entry.id.clone())
            {
                deleted.push(entry.id.clone());
            }
        }
    }

    let remaining = comments
        .iter()
        .filter(|entry| !deleted_set.contains(&entry.id))
        .cloned()
        .collect();
    Ok((remaining, deleted))
}

/// Human-readable placement of a root comment ("Intro Logo @0.5-1.25", or "whole video").
pub fn comment_where(root: &CommentRecord, document: &Document) -> String {
    let Some(ref sid) = root.scene_id else {
        return "whole video".to_string();
    };
    let scene = document.scenes.iter().find(|s| s.id == *sid);
    let layer = root
        .layer_id
        .as_ref()
        .and_then(|lid| scene.and_then(|s| s.layers.iter().find(|l| l.id == *lid)));
    let when = match root.time {
        None => String::new(),
        Some(t) => match root.time_end {
            None => format!("@{t}"),
            Some(te) => format!("@{t}-{te}"),
        },
    };
    let mut parts = Vec::new();
    parts.push(scene.map_or(sid.as_str(), |s| s.name.as_str()).to_string());
    if let Some(ref lid) = root.layer_id {
        parts.push(layer.map_or(lid.as_str(), |l| l.name.as_str()).to_string());
    }
    if !when.is_empty() {
        parts.push(when);
    }
    parts.join(" ")
}

fn first_words(text: &str, limit: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > limit {
        let prefix: String = flat.chars().take(limit).collect();
        format!("{}...", prefix.trim_end())
    } else {
        flat
    }
}

/// Short inbox line summarizing a new comment or reply for the agent.
pub fn comment_inbox_line(
    comment: &CommentRecord,
    document: &Document,
    comments: &[CommentRecord],
) -> String {
    let root = comment
        .parent_id
        .as_deref()
        .and_then(|pid| comments.iter().find(|c| c.id == pid))
        .unwrap_or(comment);
    let root_id = comment.parent_id.as_deref().unwrap_or(&comment.id);
    let kind = if comment.parent_id.is_some() {
        "reply"
    } else {
        "comment"
    };
    format!(
        "{kind} from {} on {} \"{}\" (answer: manage comments add {{parentId:\"{root_id}\", text}})",
        comment.author,
        comment_where(root, document),
        first_words(&comment.text, 80)
    )
}

/// Compact multi-line summary of all threads for an agent's comment list.
pub fn comment_list_text(comments: &[CommentRecord], document: &Document) -> String {
    let roots: Vec<&CommentRecord> = comments.iter().filter(|c| c.parent_id.is_none()).collect();
    if roots.is_empty() {
        return "no comments".to_string();
    }
    let open = roots.iter().filter(|c| !c.resolved).count();
    let mut lines = vec![format!("{open} open, {} resolved", roots.len() - open)];
    for root in roots {
        let status = if root.resolved { " resolved" } else { "" };
        lines.push(format!(
            "{}{status} {} on {}: \"{}\"",
            root.id,
            root.author,
            comment_where(root, document),
            first_words(&root.text, 80)
        ));
        for reply in comments
            .iter()
            .filter(|c| c.parent_id.as_deref() == Some(root.id.as_str()))
        {
            lines.push(format!(
                "  {}: \"{}\"",
                reply.author,
                first_words(&reply.text, 80)
            ));
        }
    }
    lines.join("\n")
}
