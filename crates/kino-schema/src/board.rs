//! Storyboard data model and validation.

use std::collections::{BTreeMap, HashSet};

use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::limits::{
    BOARD_MAX_ALTS, BOARD_MAX_BOXES, BOARD_MAX_CALL, BOARD_MAX_CALLS, BOARD_MAX_FAMILY,
    BOARD_MAX_ITEM, BOARD_MAX_MORE, BOARD_MAX_OPEN, BOARD_MAX_OWN, BOARD_MAX_SHOTS, BOARD_MAX_TEXT,
    BOARD_MAX_WHAT, BOARD_MAX_WHY, MAX_MEDIA_SECONDS, MAX_TIME,
};

pub const BOARD_NONE: &str = "none";
pub const BOARD_WHOLE: &str = "whole";
pub const BOARD_KEEP_ALL: &str = "all";
pub const BOARD_ONE_FRAME: f64 = 1.0 / 30.0;

/// Pacing style for a storyboard shot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardPacing {
    BeatCut,
    PhraseFlow,
    Free,
}

/// Camera follow mode for a storyboard shot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardFollow {
    None,
    Steady,
    Track,
    Sweep,
}

/// File in-point of a shot: `"none"` or seconds into the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BoardInPoint {
    Seconds(f64),
    None(String),
}

/// Shot crop: `"none"`, `"whole"`, or `[x, y, w, h]` in percent of the source frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BoardCrop {
    Box([f64; 4]),
    Keyword(String),
}

/// Subject box detail for a shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardSubjectDetail {
    pub what: String,
    pub boxes: Vec<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eyes: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Subject specification: `"none"` or structured subject detail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BoardSubject {
    None(String),
    Detail(BoardSubjectDetail),
}

/// Text hold target: a shot ID or a timestamp in seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HoldUntil {
    Seconds(f64),
    ShotId(String),
}

/// Secondary text line inside `shot.text.more`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardTextLine {
    pub text: String,
    pub family: String,
    pub weight: u32,
    pub size: f64,
    pub y: f64,
    pub fill: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Primary text specification for a shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardTextSpec {
    pub text: String,
    pub family: String,
    pub weight: u32,
    pub size: f64,
    pub y: f64,
    pub fill: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<HoldUntil>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<Vec<BoardTextLine>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Shot text: `"none"` or structured text spec.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BoardText {
    None(String),
    Spec(BoardTextSpec),
}

/// Kept clip audio span: `"all"`, `[from, to]` in file seconds, or a named sound cue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BoardSoundKeep {
    Range([f64; 2]),
    Label(String),
}

/// Structured sound specification for a shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardSoundSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<BoardSoundKeep>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Shot sound: `"none"` or structured sound spec.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BoardSound {
    None(String),
    Spec(BoardSoundSpec),
}

/// Designed move category on a storyboard shot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardMoveKind {
    Type,
    Transition,
    Camera,
    Ui,
    /// An event drawn by a program: only a move of its own (`own`) can be one.
    Drawn,
}

/// Designed move or explicit plain-cut reason (`{none: "<reason>"}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BoardMove {
    Plain {
        none: String,
    },
    Designed {
        kind: BoardMoveKind,
        name: String,
        #[serde(rename = "ref")]
        reference: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        planned: Option<bool>,
    },
    /// A move nobody has made before: what happens, in words. It is built as a GPU program.
    Own {
        kind: BoardMoveKind,
        own: String,
    },
}

/// Dark-footage lift setting: `true` (auto) or target mean luma (`1..=255`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BoardLift {
    Auto(bool),
    Luma(u8),
}

/// Alternative footage candidate attached to a shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardAlt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
    #[serde(rename = "in", default, skip_serializing_if = "Option::is_none")]
    pub in_point: Option<BoardInPoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<BoardCrop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<BoardSubject>,
    pub why: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One planned shot in `document.board.shots`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardShot {
    pub id: String,
    pub cue: f64,
    pub dur: f64,
    pub pacing: BoardPacing,
    pub media: String,
    #[serde(rename = "in")]
    pub in_point: BoardInPoint,
    pub crop: BoardCrop,
    pub subject: BoardSubject,
    pub follow: BoardFollow,
    pub text: BoardText,
    pub sound: BoardSound,
    #[serde(rename = "move", default, skip_serializing_if = "Option::is_none")]
    pub move_spec: Option<BoardMove>,
    pub why: String,
    #[serde(default)]
    pub alts: Vec<BoardAlt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lift: Option<BoardLift>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Persisted storyboard (`document.board`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Board {
    pub rev: u64,
    pub music: String,
    #[serde(default)]
    pub calls: Vec<String>,
    #[serde(default)]
    pub open: Vec<String>,
    pub shots: Vec<BoardShot>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn round_places(value: f64, places: i32) -> f64 {
    let factor = 10_f64.powi(places);
    (value * factor).round() / factor
}

fn require_trimmed_text(value: Option<&Value>, path: &str, limit: usize) -> Result<String, String> {
    let s = value
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{path} must be text of 1 to {limit} characters."))?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(format!("{path} must be text of 1 to {limit} characters."));
    }
    let length = trimmed.chars().count();
    if length > limit {
        return Err(format!("{path} is {length} characters, limit {limit}."));
    }
    Ok(trimmed.to_string())
}

fn parse_subject_box(value: &Value) -> Option<[f64; 4]> {
    let arr = value.as_array()?;
    if arr.len() != 4 {
        return None;
    }
    let mut box_arr = [0.0; 4];
    for (i, v) in arr.iter().enumerate() {
        let n = v.as_f64()?;
        if !n.is_finite() {
            return None;
        }
        box_arr[i] = round_places(n, 1);
    }
    if box_arr[0] < 0.0
        || box_arr[1] < 0.0
        || box_arr[2] <= 0.0
        || box_arr[3] <= 0.0
        || box_arr[0] + box_arr[2] > 100.5
        || box_arr[1] + box_arr[3] > 100.5
    {
        return None;
    }
    Some(box_arr)
}

fn normalize_board_subject(value: &Value, path: &str) -> Result<Value, String> {
    if value.as_str() == Some(BOARD_NONE) {
        return Ok(Value::String(BOARD_NONE.to_string()));
    }
    let obj = value
        .as_object()
        .ok_or_else(|| format!("{path} must be \"none\" or {{what, boxes, eyes?}}."))?;
    let what = require_trimmed_text(obj.get("what"), &format!("{path}.what"), BOARD_MAX_WHAT)?;
    let raw_boxes = obj
        .get("boxes")
        .and_then(Value::as_array)
        .filter(|b| !b.is_empty() && b.len() <= BOARD_MAX_BOXES)
        .ok_or_else(|| format!("{path}.boxes must be a list of 1 to {BOARD_MAX_BOXES} boxes."))?;
    let mut boxes = Vec::with_capacity(raw_boxes.len());
    for (i, b) in raw_boxes.iter().enumerate() {
        let parsed = parse_subject_box(b).ok_or_else(|| {
            format!("{path}.boxes[{i}] must be [x, y, w, h] in % of the source frame.")
        })?;
        boxes.push(serde_json::json!(parsed));
    }
    let mut out = Map::new();
    out.insert("what".to_string(), Value::String(what));
    out.insert("boxes".to_string(), Value::Array(boxes));
    if let Some(eyes) = obj.get("eyes") {
        let e = eyes
            .as_f64()
            .filter(|&n| n.is_finite() && (0.0..=100.0).contains(&n))
            .ok_or_else(|| {
                format!("{path}.eyes must be the eye line's y in % of the source frame (0 to 100).")
            })?;
        out.insert("eyes".to_string(), serde_json::json!(round_places(e, 1)));
    }
    Ok(Value::Object(out))
}

fn normalize_board_line(
    obj: &Map<String, Value>,
    path: &str,
    hex_re: &Regex,
) -> Result<Map<String, Value>, String> {
    let text = require_trimmed_text(obj.get("text"), &format!("{path}.text"), BOARD_MAX_TEXT)?;
    let family = require_trimmed_text(
        obj.get("family"),
        &format!("{path}.family"),
        BOARD_MAX_FAMILY,
    )?;
    let weight = obj
        .get("weight")
        .and_then(Value::as_u64)
        .filter(|&w| (100..=900).contains(&w))
        .ok_or_else(|| format!("{path}.weight must be a whole number from 100 to 900."))?;
    let size = obj
        .get("size")
        .and_then(Value::as_f64)
        .filter(|&n| n.is_finite() && n > 0.0 && n <= 2000.0)
        .ok_or_else(|| format!("{path}.size must be pixels above 0."))?;
    let y = obj
        .get("y")
        .and_then(Value::as_f64)
        .filter(|&n| n.is_finite() && (0.0..=100.0).contains(&n))
        .ok_or_else(|| {
            format!("{path}.y must be the text's center in % from the top (0 to 100).")
        })?;
    let fill = obj
        .get("fill")
        .and_then(Value::as_str)
        .filter(|s| hex_re.is_match(s))
        .ok_or_else(|| format!("{path}.fill must be a hex color."))?;
    let mut out = Map::new();
    out.insert("text".to_string(), Value::String(text));
    out.insert("family".to_string(), Value::String(family));
    out.insert("weight".to_string(), serde_json::json!(weight));
    out.insert("size".to_string(), serde_json::json!(round_places(size, 1)));
    out.insert("y".to_string(), serde_json::json!(round_places(y, 1)));
    out.insert("fill".to_string(), Value::String(fill.to_string()));
    Ok(out)
}

fn normalize_board_text(
    value: &Value,
    path: &str,
    id_re: &Regex,
    hex_re: &Regex,
) -> Result<Value, String> {
    if value.as_str() == Some(BOARD_NONE) {
        return Ok(Value::String(BOARD_NONE.to_string()));
    }
    let obj = value.as_object().ok_or_else(|| {
        format!(
            "{path} must be \"none\" or {{text, family, weight, size, y, fill, until?, more?}}."
        )
    })?;
    let allowed = [
        "text", "family", "weight", "size", "y", "fill", "until", "more",
    ];
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(format!(
            "{path} must be \"none\" or {{text, family, weight, size, y, fill, until?, more?}}."
        ));
    }
    let mut out = normalize_board_line(obj, path, hex_re)?;
    if let Some(until) = obj.get("until") {
        if let Some(s) = until.as_str().filter(|s| id_re.is_match(s)) {
            out.insert("until".to_string(), Value::String(s.to_string()));
        } else if let Some(n) = until
            .as_f64()
            .filter(|&n| n.is_finite() && n > 0.0 && n <= MAX_TIME)
        {
            out.insert("until".to_string(), serde_json::json!(round_places(n, 3)));
        } else {
            return Err(format!(
                "{path}.until must be the id of the shot the words stay until, or the second of the video they stay until."
            ));
        }
    }
    if let Some(more_val) = obj.get("more") {
        let more_arr = more_val
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= BOARD_MAX_MORE)
            .ok_or_else(|| format!("{path}.more must be a list of 1 to {BOARD_MAX_MORE} texts."))?;
        let more_keys = ["text", "family", "weight", "size", "y", "fill"];
        let mut normalized_more = Vec::with_capacity(more_arr.len());
        for (i, item) in more_arr.iter().enumerate() {
            let line = item
                .as_object()
                .filter(|m| m.keys().all(|k| more_keys.contains(&k.as_str())))
                .ok_or_else(|| {
                    format!("{path}.more[{i}] must be {{text, family, weight, size, y, fill}}.")
                })?;
            normalized_more.push(Value::Object(normalize_board_line(
                line,
                &format!("{path}.more[{i}]"),
                hex_re,
            )?));
        }
        out.insert("more".to_string(), Value::Array(normalized_more));
    }
    Ok(Value::Object(out))
}

fn normalize_board_sound(value: &Value, path: &str) -> Result<Value, String> {
    if value.as_str() == Some(BOARD_NONE) {
        return Ok(Value::String(BOARD_NONE.to_string()));
    }
    let obj = value
        .as_object()
        .filter(|m| {
            m.keys()
                .all(|k| matches!(k.as_str(), "media" | "what" | "keep"))
        })
        .ok_or_else(|| format!("{path} must be \"none\", {{media, what}} or {{keep}}."))?;
    let mut out = Map::new();
    let has_keep = obj.contains_key("keep");
    if let Some(keep) = obj.get("keep") {
        if keep.as_str() == Some(BOARD_KEEP_ALL) {
            out.insert(
                "keep".to_string(),
                Value::String(BOARD_KEEP_ALL.to_string()),
            );
        } else if let Some(s) = keep
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 60)
        {
            out.insert("keep".to_string(), Value::String(s.trim().to_string()));
        } else if let Some(arr) = keep.as_array().filter(|a| a.len() == 2) {
            let a = arr[0].as_f64().filter(|&n| n.is_finite() && n >= 0.0);
            let b = arr[1].as_f64().filter(|&n| n.is_finite());
            if let (Some(from), Some(to)) = (a, b) {
                if to > from {
                    out.insert(
                        "keep".to_string(),
                        serde_json::json!([round_places(from, 3), round_places(to, 3)]),
                    );
                } else {
                    return Err(format!(
                        "{path}.keep must be \"all\", [from, to] in file seconds, or a sound the clip readout lists (\"laughter\")."
                    ));
                }
            } else {
                return Err(format!(
                    "{path}.keep must be \"all\", [from, to] in file seconds, or a sound the clip readout lists (\"laughter\")."
                ));
            }
        } else {
            return Err(format!(
                "{path}.keep must be \"all\", [from, to] in file seconds, or a sound the clip readout lists (\"laughter\")."
            ));
        }
    }
    if !has_keep || obj.contains_key("media") || obj.contains_key("what") {
        let media = require_trimmed_text(obj.get("media"), &format!("{path}.media"), 2048)?;
        let what = require_trimmed_text(obj.get("what"), &format!("{path}.what"), BOARD_MAX_WHAT)?;
        out.insert("media".to_string(), Value::String(media));
        out.insert("what".to_string(), Value::String(what));
    }
    Ok(Value::Object(out))
}

fn normalize_board_move(value: &Value, path: &str, move_ref_re: &Regex) -> Result<Value, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| format!("{path} is {{kind, name, ref}} or {{none:\"<reason>\"}}."))?;
    if let Some(none_val) = obj.get("none") {
        if obj.len() > 1 {
            return Err(format!("{path} has extra fields on move {{none}}."));
        }
        let reason = require_trimmed_text(Some(none_val), &format!("{path}.none"), BOARD_MAX_WHY)?;
        return Ok(serde_json::json!({ "none": reason }));
    }
    let own = obj.contains_key("own");
    let fields: &[&str] = if own {
        &["kind", "own"]
    } else {
        &["kind", "name", "ref", "planned"]
    };
    if let Some(key) = obj.keys().find(|key| !fields.contains(&key.as_str())) {
        return Err(format!(
            "{path}.{key} is not a field of a move ({}).",
            fields.join(", ")
        ));
    }
    let kind = match obj.get("kind").map(|kind| kind.as_str().unwrap_or("")) {
        None if own => "drawn",
        Some("drawn") if own => "drawn",
        Some(kind @ ("type" | "transition" | "camera" | "ui")) => kind,
        _ if own => {
            return Err(format!(
                "{path}.kind is drawn, type, transition, camera or ui."
            ));
        }
        _ => return Err(format!("{path}.kind is type, transition, camera or ui.")),
    };
    if own {
        let words = require_trimmed_text(obj.get("own"), &format!("{path}.own"), BOARD_MAX_OWN)?;
        return Ok(serde_json::json!({ "kind": kind, "own": words }));
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{path}.name is a kino move or preset."))?;
    let reference = obj
        .get("ref")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| move_ref_re.is_match(s))
        .ok_or_else(|| format!("{path}.ref is \"<reference key>@<seconds>\"."))?;
    let mut out = Map::new();
    out.insert("kind".to_string(), Value::String(kind.to_string()));
    out.insert("name".to_string(), Value::String(name.to_string()));
    out.insert("ref".to_string(), Value::String(reference.to_string()));
    if let Some(planned) = obj.get("planned") {
        if planned.as_bool() != Some(true) {
            return Err(format!("{path}.planned is true or left out."));
        }
        out.insert("planned".to_string(), Value::Bool(true));
    }
    Ok(Value::Object(out))
}

fn normalize_media_fields(
    src: &Map<String, Value>,
    path: &str,
    dst: &mut Map<String, Value>,
) -> Result<(), String> {
    if let Some(media) = src.get("media") {
        let val = if media.as_str() == Some(BOARD_NONE) {
            BOARD_NONE.to_string()
        } else {
            require_trimmed_text(Some(media), &format!("{path}.media"), 2048)?
        };
        dst.insert("media".to_string(), Value::String(val));
    }
    if let Some(in_val) = src.get("in") {
        if in_val.as_str() == Some(BOARD_NONE) {
            dst.insert("in".to_string(), Value::String(BOARD_NONE.to_string()));
        } else {
            let secs = in_val
                .as_f64()
                .filter(|&n| n.is_finite() && (0.0..=MAX_MEDIA_SECONDS).contains(&n))
                .ok_or_else(|| format!("{path}.in must be \"none\" or file seconds, 0 or more."))?;
            dst.insert("in".to_string(), serde_json::json!(round_places(secs, 3)));
        }
    }
    if let Some(crop) = src.get("crop") {
        if crop.as_str() == Some(BOARD_NONE) || crop.as_str() == Some(BOARD_WHOLE) {
            dst.insert("crop".to_string(), crop.clone());
        } else {
            let parsed = parse_subject_box(crop).ok_or_else(|| {
                format!("{path}.crop must be \"none\", \"whole\" or [x, y, w, h] in % of the source frame.")
            })?;
            dst.insert("crop".to_string(), serde_json::json!(parsed));
        }
    }
    if let Some(subject) = src.get("subject") {
        dst.insert(
            "subject".to_string(),
            normalize_board_subject(subject, &format!("{path}.subject"))?,
        );
    }
    Ok(())
}

/// Normalize and validate `document.board` in place.
pub fn normalize_board_value(doc: &mut Map<String, Value>) -> Result<(), String> {
    match doc.get("board") {
        None | Some(Value::Null) => {
            doc.remove("board");
            return Ok(());
        }
        _ => {}
    }

    let id_re = Regex::new(r"^[A-Za-z0-9_-]{1,24}$").expect("valid regex");
    let hex_re = Regex::new(r"^#(?:[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$").expect("valid regex");
    let move_ref_re =
        Regex::new(r"(?i)^(?:yt:)?([a-z0-9][a-z0-9_-]{0,47})@(\d{1,4}(?:\.\d{1,2})?)$")
            .expect("valid regex");

    let board = doc
        .get("board")
        .and_then(Value::as_object)
        .ok_or_else(|| "document.board must be {rev, music, calls, open, shots}.".to_string())?;

    let rev = board
        .get("rev")
        .and_then(Value::as_u64)
        .filter(|&r| r >= 1)
        .ok_or_else(|| "document.board.rev must be a whole number from 1.".to_string())?;

    let music = if board.get("music").and_then(Value::as_str) == Some(BOARD_NONE) {
        BOARD_NONE.to_string()
    } else {
        require_trimmed_text(board.get("music"), "document.board.music", 256)?
    };

    let raw_shots = board
        .get("shots")
        .and_then(Value::as_array)
        .filter(|s| !s.is_empty() && s.len() <= BOARD_MAX_SHOTS)
        .ok_or_else(|| {
            format!("document.board.shots must be a list of 1 to {BOARD_MAX_SHOTS} shots.")
        })?;

    let shot_keys = [
        "id", "cue", "dur", "pacing", "media", "in", "crop", "subject", "follow", "text", "sound",
        "move", "why", "alts", "speed", "lift", "drop",
    ];
    let required_layers = ["media", "in", "crop", "subject", "follow", "text", "sound"];
    let alt_keys = ["media", "in", "crop", "subject", "why"];

    let mut seen_ids = HashSet::new();
    let mut normalized_shots = Vec::with_capacity(raw_shots.len());

    for (index, raw_shot) in raw_shots.iter().enumerate() {
        let path = format!("document.board.shots[{index}]");
        let shot = raw_shot
            .as_object()
            .ok_or_else(|| format!("{path} must be a shot object."))?;
        if let Some(extra) = shot.keys().find(|k| !shot_keys.contains(&k.as_str())) {
            return Err(format!("{path}.{extra} is not a field of a shot."));
        }
        let id = shot
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| id_re.is_match(s))
            .ok_or_else(|| {
                format!("{path}.id must be 1 to 24 letters, digits, dashes or underscores.")
            })?;
        if !seen_ids.insert(id.to_string()) {
            return Err(format!("{path}.id must be unique."));
        }
        let cue = shot
            .get("cue")
            .and_then(Value::as_f64)
            .filter(|&n| n.is_finite() && (0.0..=MAX_TIME).contains(&n))
            .ok_or_else(|| format!("{path}.cue must be seconds from 0."))?;
        let dur = shot
            .get("dur")
            .and_then(Value::as_f64)
            .filter(|&n| n.is_finite() && n > 0.0 && n <= MAX_TIME)
            .ok_or_else(|| format!("{path}.dur must be seconds above 0."))?;
        let pacing = shot
            .get("pacing")
            .and_then(Value::as_str)
            .filter(|p| matches!(*p, "beat_cut" | "phrase_flow" | "free"))
            .ok_or_else(|| format!("{path}.pacing must be beat_cut, phrase_flow, free."))?;
        for req in required_layers {
            if !shot.contains_key(req) {
                return Err(format!("{path}.{req} must be given (\"none\" when empty)."));
            }
        }
        let mut result = Map::new();
        result.insert("id".to_string(), Value::String(id.to_string()));
        result.insert("cue".to_string(), serde_json::json!(round_places(cue, 3)));
        result.insert("dur".to_string(), serde_json::json!(round_places(dur, 3)));
        result.insert("pacing".to_string(), Value::String(pacing.to_string()));
        normalize_media_fields(shot, &path, &mut result)?;

        if let Some(speed_val) = shot.get("speed") {
            let speed = speed_val
                .as_f64()
                .filter(|&n| n.is_finite() && (0.05..=16.0).contains(&n))
                .ok_or_else(|| {
                    format!("{path}.speed must be the clip's playback speed, 0.05 to 16.")
                })?;
            if (speed - 1.0).abs() > f64::EPSILON {
                result.insert(
                    "speed".to_string(),
                    serde_json::json!(round_places(speed, 3)),
                );
            }
        }
        if let Some(lift_val) = shot.get("lift") {
            if lift_val.as_bool() == Some(true) {
                result.insert("lift".to_string(), Value::Bool(true));
            } else if lift_val.as_bool() == Some(false) {
                // false is stripped
            } else if let Some(n) = lift_val
                .as_f64()
                .filter(|&n| n.is_finite() && n > 0.0 && n <= 255.0)
            {
                result.insert("lift".to_string(), serde_json::json!(n.round() as u64));
            } else {
                return Err(format!("{path}.lift must be true or a mean luma 1 to 255."));
            }
        }
        if let Some(drop_val) = shot.get("drop") {
            if drop_val.as_bool() == Some(true) {
                result.insert("drop".to_string(), Value::Bool(true));
            } else if drop_val.as_bool() != Some(false) {
                return Err(format!("{path}.drop must be true or left out."));
            }
        }
        let follow = shot
            .get("follow")
            .and_then(Value::as_str)
            .filter(|f| matches!(*f, "none" | "steady" | "track" | "sweep"))
            .ok_or_else(|| format!("{path}.follow must be steady, track, sweep or \"none\"."))?;
        result.insert("follow".to_string(), Value::String(follow.to_string()));
        result.insert(
            "text".to_string(),
            normalize_board_text(
                shot.get("text").unwrap(),
                &format!("{path}.text"),
                &id_re,
                &hex_re,
            )?,
        );
        result.insert(
            "sound".to_string(),
            normalize_board_sound(shot.get("sound").unwrap(), &format!("{path}.sound"))?,
        );
        if let Some(mv) = shot.get("move") {
            result.insert(
                "move".to_string(),
                normalize_board_move(mv, &format!("{path}.move"), &move_ref_re)?,
            );
        }
        result.insert(
            "why".to_string(),
            Value::String(require_trimmed_text(
                shot.get("why"),
                &format!("{path}.why"),
                BOARD_MAX_WHY,
            )?),
        );
        let mut normalized_alts = Vec::new();
        if let Some(alts_val) = shot.get("alts") {
            let alts = alts_val
                .as_array()
                .filter(|a| a.len() <= BOARD_MAX_ALTS)
                .ok_or_else(|| {
                    format!("{path}.alts must be a list of at most {BOARD_MAX_ALTS} options.")
                })?;
            for (alt_idx, alt_val) in alts.iter().enumerate() {
                let where_path = format!("{path}.alts[{alt_idx}]");
                let alt_obj = alt_val
                    .as_object()
                    .filter(|m| m.keys().all(|k| alt_keys.contains(&k.as_str())))
                    .ok_or_else(|| {
                        format!("{where_path} must be {{media?, in?, crop?, subject?, why}}.")
                    })?;
                let mut option = Map::new();
                normalize_media_fields(alt_obj, &where_path, &mut option)?;
                option.insert(
                    "why".to_string(),
                    Value::String(require_trimmed_text(
                        alt_obj.get("why"),
                        &format!("{where_path}.why"),
                        BOARD_MAX_WHY,
                    )?),
                );
                normalized_alts.push(Value::Object(option));
            }
        }
        result.insert("alts".to_string(), Value::Array(normalized_alts));
        normalized_shots.push(Value::Object(result));
    }

    let normalize_list = |key: &str,
                          max_count: usize,
                          max_len: usize|
     -> Result<Vec<Value>, String> {
        let Some(val) = board.get(key) else {
            return Ok(Vec::new());
        };
        let arr = val
            .as_array()
            .filter(|a| a.len() <= max_count)
            .ok_or_else(|| {
                format!("document.board.{key} must be a list of at most {max_count}.")
            })?;
        let mut out = Vec::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            let t =
                require_trimmed_text(Some(item), &format!("document.board.{key}[{i}]"), max_len)?;
            out.push(Value::String(t));
        }
        Ok(out)
    };

    let calls = normalize_list("calls", BOARD_MAX_CALLS, BOARD_MAX_CALL)?;
    let open = normalize_list("open", BOARD_MAX_OPEN, BOARD_MAX_ITEM)?;

    let mut out = Map::new();
    // Preserve any unknown extension keys on board.
    for (k, v) in board {
        if !matches!(k.as_str(), "rev" | "music" | "calls" | "open" | "shots") {
            out.insert(k.clone(), v.clone());
        }
    }
    out.insert("rev".to_string(), serde_json::json!(rev));
    out.insert("music".to_string(), Value::String(music));
    out.insert("calls".to_string(), Value::Array(calls));
    out.insert("open".to_string(), Value::Array(open));
    out.insert("shots".to_string(), Value::Array(normalized_shots));
    doc.insert("board".to_string(), Value::Object(out));
    Ok(())
}
