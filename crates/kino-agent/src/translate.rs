//! Agent-friendly operation translation and common-mistakes auto-repair.
//!
//! Converts ergonomic agent JSON (`op`, short codes `s1`/`L1`/`A1`, `add_text`, `color:"white"`,
//! `"48px"`, `"2s"`, opacity `50`, `easeOutBack`, inline `animations` on `add_layer`) into
//! canonical `kino_ops` or `blocks_bridge` operations with plain-English error messages and
//! `fix:` hints.

use std::collections::BTreeMap;

use kino_anim::effects::{effect_definition, effects};
use kino_anim::{PRESETS, PROGRAM_EFFECT, preset_definitions};
use kino_blocks::scene::moves::sheet_named;
use kino_ops::ENGINE_OPERATION_TYPES;
use kino_schema::{Document, EasingSpec, LayerType};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::blocks_bridge::{BLOCK_OP_TYPES, is_block_op};
use crate::doc_ops::DOC_OP_TYPES;
use crate::layer_span;
use crate::op_fields::{
    LAYER_PROPERTY_NAMES, expand_outline_glow, layer_property_problem, op_field_problem,
    unknown_layer_properties, unknown_op_fields,
};
use crate::refs::{RefKind, RefResolver, WorksOn, closest, looks_like};
use crate::scene_ops::{self, SCENE_OP_TYPES, is_scene_op};

/// A refusal for layer properties kino has no field for.
fn unknown_properties_error(
    index: usize,
    op_type: &str,
    message: String,
    suggestions: Vec<String>,
    suggested_fix: Option<Value>,
) -> TranslationError {
    TranslationError {
        index,
        op_type: Some(op_type.to_string()),
        // A refusal that says where the field goes needs no list of names.
        fix_hint: (!message.contains("in camera:{}")).then(|| {
            "Use a name from `library {topic:\"op\", name:\"add_layer\"}`. Nothing was saved."
                .to_string()
        }),
        message,
        suggestions,
        example: None,
        suggested_fix,
    }
}

/// Check whether a JSON value type is compatible with a known layer property so rename patches
/// never suggest e.g. assigning a boolean into a string enum (`role`) or numeric field.
fn value_compatible_with_property(prop: &str, value: &Value) -> bool {
    const BOOL_PROPS: &[&str] = &[
        "visible",
        "locked",
        "lockAspect",
        "fillEnabled",
        "clipContent",
        "aboveLetterbox",
        "isMask",
        "isMaskGroup",
        "maskInvert",
        "kerning",
        "ligatures",
        "tabularNumbers",
        "perpetual",
        "allowOverlap",
        "mediaReverse",
        "mediaMotionBlur",
        "componentBackgroundEnabled",
        "voiceCleanup",
        "bold",
        "italic",
    ];
    const NUM_PROPS: &[&str] = &[
        "x",
        "y",
        "width",
        "height",
        "rotation",
        "scaleX",
        "scaleY",
        "skewX",
        "skewY",
        "rotateX",
        "rotateY",
        "perspective",
        "opacity",
        "strokeWidth",
        "radius",
        "donut",
        "sweep",
        "startAngle",
        "spikes",
        "starThickness",
        "blur",
        "backgroundBlur",
        "fontSize",
        "fontWeight",
        "lineHeight",
        "letterSpacing",
        "mediaStart",
        "mediaDuration",
        "mediaOffset",
        "mediaSourceDuration",
        "mediaSpeed",
        "volume",
    ];
    const STR_PROPS: &[&str] = &[
        "id",
        "name",
        "type",
        "parentId",
        "text",
        "fontFamily",
        "fontSource",
        "fontStyle",
        "textAlign",
        "verticalAlign",
        "textResize",
        "textCase",
        "blendMode",
        "strokeAlign",
        "maskMode",
        "fillRule",
        "src",
        "path",
        "role",
        "fill",
        "stroke",
    ];
    match value {
        Value::Bool(_) => BOOL_PROPS.contains(&prop),
        Value::Number(_) => !BOOL_PROPS.contains(&prop) && !STR_PROPS.contains(&prop),
        Value::String(_) => !BOOL_PROPS.contains(&prop) && !NUM_PROPS.contains(&prop),
        _ => true,
    }
}

/// Reject non-boolean `bold`/`italic` aliases cleanly instead of leaving dead keys or broken renames.
fn non_bool_text_alias_error(
    raw_idx: usize,
    op_type: &str,
    props: &Map<String, Value>,
) -> Option<TranslationError> {
    for (alias, target, example) in [
        ("bold", "fontWeight", "700"),
        ("italic", "fontStyle", "\"italic\""),
    ] {
        if props.contains_key(alias) {
            return Some(unknown_properties_error(
                raw_idx,
                op_type,
                format!("{alias} must be true or false (or set {target} to {example})."),
                Vec::new(),
                None,
            ));
        }
    }
    None
}

/// Words that say when: never a slip for a field that says anything else.
pub(crate) const WHEN_WORDS: &[&str] = &[
    "start",
    "startTime",
    "end",
    "endTime",
    "duration",
    "dur",
    "delay",
    "at",
    "until",
    "appear",
    "disappear",
    "showAt",
    "hideAt",
    "show",
    "hide",
];

/// What `camera:{}` of a camera layer holds, and the short words written for it.
const CAMERA_FIELDS: &[(&str, &[&str])] = &[
    ("panDeg", &["pan", "yaw"]),
    ("tiltDeg", &["tilt", "pitch"]),
    ("rollDeg", &["roll"]),
    ("fovDeg", &["fov"]),
    ("focalLengthMm", &["focalLength"]),
    ("focusDistance", &[]),
    ("apertureFstop", &["aperture", "fstop"]),
    ("dofStrength", &["dof"]),
    ("handheldShake", &["handheld"]),
    ("handheldFreqHz", &[]),
];

fn names_camera_field(map: &Map<String, Value>) -> bool {
    CAMERA_FIELDS
        .iter()
        .any(|(field, _)| map.contains_key(*field))
}

/// Puts a camera layer's angles and lens into its `camera:{}`, wherever the op gave them. `other` is
/// what the layer is when it is not a camera: it has no such fields.
fn camera_fields(
    obj: &mut Map<String, Value>,
    props: &mut Map<String, Value>,
    other: Option<LayerType>,
    fixes: &mut Vec<String>,
) -> Result<(), String> {
    if let Some(kind) = other {
        let stray: Vec<&str> = CAMERA_FIELDS
            .iter()
            .map(|(field, _)| *field)
            .filter(|field| obj.contains_key(*field) || props.contains_key(*field))
            .collect();
        if stray.is_empty() {
            return Ok(());
        }
        return Err(format!(
            "{} belong{} in camera:{{}} of a camera layer ({{layerType:\"camera\", camera:{{{}:...}}}}), and this layer is {} {}. To turn the layer itself: rotateX, rotateY, rotation.",
            stray.join(", "),
            if stray.len() == 1 { "s" } else { "" },
            stray[0],
            if kind.as_str().starts_with(['a', 'e', 'i']) {
                "an"
            } else {
                "a"
            },
            kind.as_str(),
        ));
    }
    let mut camera = match obj.remove("camera").or_else(|| props.remove("camera")) {
        Some(Value::Object(camera)) => camera,
        Some(value) => {
            props.insert("camera".into(), value);
            return Ok(());
        }
        None => Map::new(),
    };
    for (field, short) in CAMERA_FIELDS {
        for word in std::iter::once(field).chain(*short) {
            for map in [&mut *obj, &mut *props] {
                if let Some(value) = map.remove(*word) {
                    camera.entry(field.to_string()).or_insert(value);
                    fixes.push(format!("{word} -> camera.{field}"));
                }
            }
            if word != field
                && let Some(value) = camera.remove(*word)
            {
                camera.entry(field.to_string()).or_insert(value);
                fixes.push(format!("camera.{word} -> camera.{field}"));
            }
        }
    }
    if !camera.is_empty() {
        props.insert("camera".into(), Value::Object(camera));
    }
    Ok(())
}

/// The layer or scene a refused op would have made, declared all the same: the ops after it that
/// name it are then judged on their own.
fn declare_refused(
    op: &str,
    id: Option<String>,
    name: Option<String>,
    resolver: &mut RefResolver,
    default_scene_id: &str,
) {
    let kind = match op {
        "add_scene" => RefKind::Scene,
        _ if op.starts_with("update_") || op.starts_with("delete_") => return,
        _ => RefKind::Layer,
    };
    let scene = (resolver.looked_in().unwrap_or(default_scene_id)).to_string();
    let Some(id) = id.or_else(|| name.as_ref().map(|_| Uuid::new_v4().to_string())) else {
        return;
    };
    if resolver.exists(kind, &id) {
        return;
    }
    let name = name.unwrap_or_default();
    if kind == RefKind::Scene {
        resolver.declare_scene(id, name);
    } else {
        resolver.declare_layer_prefix(format!("{id}-"), scene.clone());
        resolver.declare_layer(id, scene, name);
    }
}

/// The patch `{ bad: null, good: value }`, when `bad` is surely `good` misspelled and the value
/// is one `good` can hold.
fn rename_patch(bad: String, good: &str, value: Value) -> Option<Map<String, Value>> {
    let fits = good != "animations"
        && !WHEN_WORDS.contains(&bad.as_str())
        && looks_like(&bad, good)
        && value_compatible_with_property(good, &value);
    fits.then(|| {
        let mut patch = Map::new();
        patch.insert(bad, Value::Null);
        patch.insert(good.to_string(), value);
        patch
    })
}

/// Build a `properties` rename patch `{ properties: { bad: null, good: val } }` when both the
/// unknown property name and a closest real property name are known.
fn property_rename_fix(props: &Map<String, Value>, suggestions: &[String]) -> Option<Value> {
    let good = suggestions.first()?;
    let bad = unknown_layer_properties(props).into_iter().next()?;
    let value = props.get(&bad)?.clone();
    rename_patch(bad, good, value).map(|patch| json!({ "properties": patch }))
}

/// Build an op-field rename patch `{ bad: null, good: val }` when both are known.
fn op_field_rename_fix(
    op_type: &str,
    op: &Map<String, Value>,
    suggestions: &[String],
) -> Option<Value> {
    let good = suggestions.first()?;
    let bad = unknown_op_fields(op_type, op).into_iter().next()?;
    let value = op.get(&bad)?.clone();
    rename_patch(bad, good, value).map(Value::Object)
}

/// Error returned when an operation cannot be auto-repaired.
#[derive(Debug, Clone)]
pub struct TranslationError {
    pub index: usize,
    pub op_type: Option<String>,
    pub message: String,
    pub fix_hint: Option<String>,
    pub suggestions: Vec<String>,
    pub example: Option<Value>,
    /// Pre-filled JSON patch for `edit {"retry":"E1","fix":{"<index>": <suggested_fix>}}`.
    pub suggested_fix: Option<Value>,
}

impl std::fmt::Display for TranslationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Counted from 0, the number a `fix` key uses.
        write!(f, "Operation {}: {}", self.index, self.message)?;
        if let Some(hint) = &self.fix_hint {
            write!(f, " fix: {hint}")?;
        }
        Ok(())
    }
}

/// Output of translating a batch of raw agent operations.
#[derive(Debug, Clone)]
pub struct TranslationResult {
    pub operations: Vec<Value>,
    pub fixes: Vec<String>,
    pub notes: Vec<String>,
    /// For each operation in `operations`, the number (from 0) of the op the agent sent that it
    /// came from, so a failure can name the op a `fix` key refers to.
    pub sources: Vec<usize>,
    pub reserved_codes: BTreeMap<String, String>,
}

const NO_SCENE_OPS: &[&str] = &[
    "rename_project",
    "update_project",
    "waive_check",
    "unwaive_check",
    "add_scene",
    "set_cues",
    "set_data",
    "set_code",
    "add_sequence",
    "deal_deck",
];

const ONE_LAYER_OPS: &[&str] = &[
    "delete_layer",
    "add_animation",
    "convert_to_shape",
    "outline_text",
    "ungroup_layer",
    "remove_mask",
    "detach_component",
];

const LIST_LAYER_OPS: &[&str] = &[
    "place",
    "align",
    "snap",
    "distribute",
    "stack",
    "fit",
    "align_layers",
    "group_layers",
    "create_mask",
    "move_layers",
    "duplicate_layers",
    "update_layers",
    "set_layer_flags",
];

/// Every op `edit` takes, in order of name.
pub(crate) fn all_known_ops() -> Vec<String> {
    let mut ops: Vec<String> = ENGINE_OPERATION_TYPES
        .iter()
        .chain(BLOCK_OP_TYPES.iter())
        .chain(DOC_OP_TYPES.iter())
        .chain(SCENE_OP_TYPES.iter())
        .chain(crate::reach_ops::REACH_OP_TYPES.iter())
        .chain(crate::kit_ops::KIT_OP_TYPES.iter())
        .chain(crate::track_op::FOOTAGE_OP_TYPES.iter())
        .chain(crate::stage_op::STAGE_OP_TYPES.iter())
        .map(|s| (*s).to_string())
        .collect();
    ops.sort();
    ops.dedup();
    ops
}

/// The op a word names: an op's own name in any spelling, or another word for it.
pub(crate) fn known_op(word: &str) -> Option<String> {
    let snake = to_snake_case(word);
    all_known_ops()
        .into_iter()
        .find(|op| *op == snake)
        .or_else(|| op_alias(&snake).map(|(op, _)| op.to_string()))
}

fn to_snake_case(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    let mut prev_lower_or_digit = false;
    for ch in raw.trim().chars() {
        if ch == '-' || ch == ' ' {
            if !out.ends_with('_') {
                out.push('_');
            }
            prev_lower_or_digit = false;
        } else if ch.is_ascii_uppercase() {
            if prev_lower_or_digit && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = false;
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
    }
    out
}

fn op_alias(snake: &str) -> Option<(&'static str, Option<&'static str>)> {
    match snake {
        "add_text" | "add_title" | "add_label" => Some(("add_layer", Some("text"))),
        "add_rectangle" | "add_rect" | "add_box" | "add_shape" | "add_square" => {
            Some(("add_layer", Some("rectangle")))
        }
        "add_ellipse" | "add_circle" | "add_oval" => Some(("add_layer", Some("ellipse"))),
        "add_star" => Some(("add_layer", Some("star"))),
        "add_path" | "add_line" => Some(("add_layer", Some("path"))),
        "add_image" | "add_picture" | "add_photo" | "add_logo" => {
            Some(("add_layer", Some("image")))
        }
        "add_video" => Some(("add_layer", Some("video"))),
        "add_audio" | "add_music" | "add_sound" => Some(("add_layer", Some("audio"))),
        "add_group" => Some(("add_layer", Some("group"))),
        "create_layer" | "new_layer" => Some(("add_layer", None)),
        "animate" | "add_anim" | "create_animation" => Some(("add_animation", None)),
        "edit_layer" | "modify_layer" | "change_layer" | "set_layer" | "set_text"
        | "update_text" | "edit_text" => Some(("update_layer", None)),
        "remove_layer" | "delete_layers" | "remove_layers" => Some(("delete_layer", None)),
        "edit_animation" | "modify_animation" => Some(("update_animation", None)),
        "remove_animation" => Some(("delete_animation", None)),
        "create_scene" | "new_scene" => Some(("add_scene", None)),
        "remove_scene" => Some(("delete_scene", None)),
        "edit_scene" | "set_scene" => Some(("update_scene", None)),
        "generate_captions" | "auto_captions" | "add_subtitles" => Some(("add_captions", None)),
        "duplicate_layer" | "duplicate" | "copy_layer" => Some(("duplicate_layers", None)),
        "group" => Some(("group_layers", None)),
        "ungroup" => Some(("ungroup_layer", None)),
        _ => None,
    }
}

/// Map friendly layer-type synonyms (`"circle"`, `"box"`, `"photo"`) to canonical `LayerType` strings.
pub fn layer_type_from_word(word: &str) -> Option<&'static str> {
    match word.trim().to_ascii_lowercase().as_str() {
        "rectangle" | "rect" | "box" | "square" | "shape" | "card" | "panel" | "block" | "bar"
        | "button" | "background" | "bg" => Some("rectangle"),
        "ellipse" | "circle" | "oval" | "dot" | "ring" | "disc" | "disk" => Some("ellipse"),
        "text" | "txt" | "textbox" | "label" | "title" | "heading" | "caption" | "paragraph"
        | "string" => Some("text"),
        "image" | "img" | "picture" | "photo" | "logo" | "icon" | "bitmap" | "png" | "jpg"
        | "jpeg" | "gif" => Some("image"),
        "video" | "movie" | "clip" | "mp4" | "film" => Some("video"),
        "audio" | "sound" | "music" | "voice" | "mp3" | "wav" | "song" | "track" => Some("audio"),
        "group" | "frame" | "container" | "folder" => Some("group"),
        "path" | "line" | "vector" | "curve" | "bezier" | "polyline" => Some("path"),
        "star" | "polygon" => Some("star"),
        "component" => Some("component"),
        "script" => Some("script"),
        "camera" | "cam" => Some("camera"),
        _ => None,
    }
}

fn layer_type_from_src(src: &str) -> Option<&'static str> {
    let ext = src
        .split(['?', '#'])
        .next()?
        .rsplit('.')
        .next()?
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "avif" | "heic" => Some("image"),
        "mp4" | "mov" | "webm" | "m4v" | "mkv" => Some("video"),
        "mp3" | "wav" | "m4a" | "aac" | "ogg" | "flac" | "opus" => Some("audio"),
        _ => None,
    }
}

/// Parse time strings (`"2s"`, `"500ms"`, `"1.5sec"`) into seconds.
pub fn time_from_text(val: &Value) -> Option<f64> {
    if let Some(n) = val.as_f64() {
        return Some(n);
    }
    let s = val.as_str()?.trim().to_ascii_lowercase();
    if let Some(ms) = s.strip_suffix("ms") {
        return ms.trim().parse::<f64>().ok().map(|v| v / 1000.0);
    }
    let stripped = s
        .trim_end_matches("seconds")
        .trim_end_matches("second")
        .trim_end_matches("secs")
        .trim_end_matches("sec")
        .trim_end_matches('s')
        .trim();
    stripped.parse::<f64>().ok()
}

/// Parse pixel strings (`"48px"`, `"120"`) into numeric pixels.
fn number_from_unit(val: &Value) -> Option<f64> {
    if let Some(n) = val.as_f64() {
        return Some(n);
    }
    let s = val.as_str()?.trim().to_ascii_lowercase();
    let stripped = s
        .trim_end_matches("px")
        .trim_end_matches("pt")
        .trim_end_matches("deg")
        .trim();
    stripped.parse::<f64>().ok()
}

/// Normalize CSS named colors (`"white"`, `"black"`, `"transparent"`) and `rgb(...)`/`rgba(...)`.
pub fn normalize_color_value(raw: &Value, fixes: &mut Vec<String>) -> Value {
    let Some(s) = raw.as_str() else {
        return raw.clone();
    };
    let trimmed = s.trim();
    let lower = trimmed.to_ascii_lowercase();
    let named = match lower.as_str() {
        "white" => Some("#ffffff"),
        "black" => Some("#000000"),
        "red" => Some("#ff3b30"),
        "green" => Some("#34c759"),
        "blue" => Some("#007aff"),
        "yellow" => Some("#f7d417"),
        "orange" => Some("#ff9500"),
        "cyan" => Some("#32ade6"),
        "gray" | "grey" => Some("#8e8e93"),
        "transparent" | "none" => Some("#00000000"),
        _ => None,
    };
    if let Some(hex) = named {
        fixes.push(format!("color \"{trimmed}\" -> {hex}"));
        return Value::String(hex.to_string());
    }
    if (lower.starts_with("rgb(") || lower.starts_with("rgba(")) && lower.ends_with(')') {
        let inner = &lower[lower.find('(').unwrap() + 1..lower.len() - 1];
        let parts: Vec<f64> = inner
            .split([',', '/'])
            .filter_map(|p| p.trim().parse::<f64>().ok())
            .collect();
        if parts.len() >= 3 {
            let r = parts[0].clamp(0.0, 255.0).round() as u8;
            let g = parts[1].clamp(0.0, 255.0).round() as u8;
            let b = parts[2].clamp(0.0, 255.0).round() as u8;
            let hex = if parts.len() >= 4 {
                let a = if parts[3] <= 1.0 {
                    (parts[3].clamp(0.0, 1.0) * 255.0).round() as u8
                } else {
                    parts[3].clamp(0.0, 255.0).round() as u8
                };
                format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
            } else {
                format!("#{r:02x}{g:02x}{b:02x}")
            };
            fixes.push(format!("color \"{trimmed}\" -> {hex}"));
            return Value::String(hex);
        }
    }
    raw.clone()
}

fn font_weight_from_word(val: &Value) -> Option<f64> {
    if let Some(n) = val.as_f64() {
        return Some(n);
    }
    let s = val.as_str()?.trim().to_ascii_lowercase();
    match s.as_str() {
        "thin" => Some(100.0),
        "extralight" | "extra-light" | "ultralight" => Some(200.0),
        "light" => Some(300.0),
        "regular" | "normal" => Some(400.0),
        "medium" => Some(500.0),
        "semibold" | "semi-bold" | "demibold" => Some(600.0),
        "bold" => Some(700.0),
        "extrabold" | "extra-bold" | "ultrabold" => Some(800.0),
        "black" | "heavy" => Some(900.0),
        other => other.parse::<f64>().ok(),
    }
}

fn is_known_layer_prop(key: &str) -> bool {
    matches!(
        key,
        "id" | "name"
            | "parentId"
            | "x"
            | "y"
            | "z"
            | "width"
            | "height"
            | "rotation"
            | "scaleX"
            | "scaleY"
            | "skewX"
            | "skewY"
            | "anchor"
            | "rotateX"
            | "rotateY"
            | "perspective"
            | "opacity"
            | "fill"
            | "fillEnabled"
            | "stroke"
            | "strokeWidth"
            | "strokeAlign"
            | "radius"
            | "cornerRadii"
            | "donut"
            | "sweep"
            | "startAngle"
            | "spikes"
            | "starThickness"
            | "visible"
            | "locked"
            | "lockAspect"
            | "blur"
            | "backgroundBlur"
            | "glass"
            | "blendMode"
            | "isMask"
            | "isMaskGroup"
            | "maskInvert"
            | "maskMode"
            | "clipContent"
            | "aboveLetterbox"
            | "shadow"
            | "shadows"
            | "strokes"
            | "text"
            | "textStyleRanges"
            | "fontFamily"
            | "fontSource"
            | "fontSize"
            | "fontWeight"
            | "fontStyle"
            | "bold"
            | "italic"
            | "lineHeight"
            | "letterSpacing"
            | "textAlign"
            | "verticalAlign"
            | "textResize"
            | "textCase"
            | "kerning"
            | "ligatures"
            | "tabularNumbers"
            | "jitter"
            | "textLoop"
            | "axes"
            | "material"
            | "camera"
            | "procedural"
            | "textPath"
            | "depthCut"
            | "stand"
            | "flat"
            | "stemMix"
            | "audioLead"
            | "audioTrail"
            | "audioFx"
            | "mediaInterpolation"
            | "mediaPitch"
            | "mediaMotionBlur"
            | "path"
            | "fillRule"
            | "pathBounds"
            | "src"
            | "mediaStart"
            | "mediaDuration"
            | "mediaOffset"
            | "mediaFreeze"
            | "mediaSourceDuration"
            | "volume"
            | "mediaSpeed"
            | "mediaReverse"
            | "role"
            | "script"
            | "inputs"
            | "values"
    )
}

fn layer_prop_alias(key: &str) -> Option<&'static str> {
    match key {
        "color" | "colour" | "bg" | "background" | "backgroundColor" => Some("fill"),
        "font" | "family" => Some("fontFamily"),
        "size" => Some("fontSize"),
        "weight" => Some("fontWeight"),
        "align" => Some("textAlign"),
        "w" => Some("width"),
        "h" => Some("height"),
        "r" | "borderRadius" | "cornerRadius" => Some("radius"),
        "rot" | "angle" => Some("rotation"),
        "alpha" => Some("opacity"),
        "content" | "label" | "value" => Some("text"),
        "source" | "file" | "url" => Some("src"),
        "borderColor" | "strokeColor" => Some("stroke"),
        "borderWidth" => Some("strokeWidth"),
        _ => None,
    }
}

/// `scale: 1.2` (or `[x, y]`, or `{x, y}`) as the two fields a layer has: scaleX and scaleY.
fn spell_scale(values: &mut Map<String, Value>, fixes: &mut Vec<String>) {
    let Some(scale) = values.get("scale").cloned() else {
        return;
    };
    let (x, y) = match &scale {
        Value::Number(_) => (scale.clone(), scale.clone()),
        Value::Array(both) if both.len() == 2 => (both[0].clone(), both[1].clone()),
        Value::Object(both) if both.contains_key("x") && both.contains_key("y") => {
            (both["x"].clone(), both["y"].clone())
        }
        _ => return,
    };
    values.remove("scale");
    values.entry("scaleX").or_insert(x);
    values.entry("scaleY").or_insert(y);
    fixes.push("scale -> scaleX, scaleY".to_string());
}

/// The everyday names of what an animation moves, in its `from`, `to` and `keys`, as the names
/// the layer has. A name no layer has would be saved and never move anything.
fn spell_animated_values(anim: &mut Map<String, Value>, fixes: &mut Vec<String>) {
    let mut spell = |values: &mut Map<String, Value>| {
        spell_scale(values, fixes);
        for (word, name) in [
            ("rotate", "rotation"),
            ("rot", "rotation"),
            ("angle", "rotation"),
            ("alpha", "opacity"),
            ("left", "x"),
            ("top", "y"),
        ] {
            if !values.contains_key(name)
                && let Some(value) = values.remove(word)
            {
                values.insert(name.to_string(), value);
                fixes.push(format!("{word} -> {name}"));
            }
        }
    };
    for side in ["from", "to"] {
        if let Some(Value::Object(values)) = anim.get_mut(side) {
            spell(values);
        }
    }
    for key in anim
        .get_mut("keys")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(Value::Object(values)) = key.get_mut("value") {
            spell(values);
        }
    }
}

/// The fields of an `update_animation` or `update_animations`, given on the op itself, inside
/// `animation: {id, ...}` or in `properties`, all gathered in `properties`.
fn gather_animation_changes(obj: &mut Map<String, Value>, fixes: &mut Vec<String>) {
    const OF_THE_OP: &[&str] = &[
        "type",
        "sceneId",
        "layerId",
        "layerIds",
        "animationId",
        "animationIds",
        "animation",
        "properties",
        "patch",
    ];
    if let Some(Value::Object(nested)) = obj.get("animation").cloned() {
        obj.remove("animation");
        for (key, value) in nested {
            let key = if key == "id" {
                "animationId".into()
            } else {
                key
            };
            obj.entry(key).or_insert(value);
        }
    }
    let given: Vec<String> = obj
        .keys()
        .filter(|key| !OF_THE_OP.contains(&key.as_str()))
        .cloned()
        .collect();
    let place = if obj.contains_key("patch") {
        "patch"
    } else {
        "properties"
    };
    let mut props = match obj.remove(place) {
        Some(Value::Object(props)) => props,
        None => Map::new(),
        // Not an object: left for the engine to refuse.
        Some(other) => {
            obj.insert(place.to_string(), other);
            return;
        }
    };
    for key in &given {
        if let Some(value) = obj.remove(key) {
            props.entry(key.clone()).or_insert(value);
        }
    }
    if !given.is_empty() {
        fixes.push(format!("{} -> properties", given.join(", ")));
    }
    if let Some(at) = props.remove("at") {
        props.entry("start").or_insert(at);
    }
    for field in ["start", "duration"] {
        if let Some(text) = props.get(field).filter(|v| v.is_string())
            && let Some(seconds) = time_from_text(text)
        {
            props.insert(field.to_string(), json!(seconds));
        }
    }
    obj.insert(place.to_string(), Value::Object(props));
}

/// The changed values under the names the animation has: a move's are the layer's fields, an
/// effect's or a program's are its own settings, where `scale` and `angle` stay as they are.
fn name_changed_values(obj: &mut Map<String, Value>, of_effect: bool, fixes: &mut Vec<String>) {
    for place in ["properties", "patch"] {
        let Some(Value::Object(props)) = obj.get_mut(place) else {
            continue;
        };
        if !of_effect {
            spell_animated_values(props, fixes);
        } else if props.get("to").is_some_and(Value::is_object)
            && let Some(Value::Object(to)) = props.remove("to")
        {
            // As add_animation reads it: the settings not named keep their values.
            if let Value::Object(settings) = props.entry("parameters").or_insert_with(|| json!({}))
            {
                for (name, value) in to {
                    settings.entry(name).or_insert(value);
                }
            }
        }
    }
}

/// Repair common mistakes inside a layer's `properties` object.
pub fn fix_layer_properties(props: &mut Map<String, Value>, fixes: &mut Vec<String>) {
    spell_scale(props, fixes);
    // Expand `pos` / `position: [x, y]` or `{x, y}`.
    for pos_key in ["pos", "position"] {
        if let Some(pos) = props.remove(pos_key) {
            if let Some(arr) = pos.as_array()
                && arr.len() >= 2
            {
                props
                    .entry("x".to_string())
                    .or_insert_with(|| arr[0].clone());
                props
                    .entry("y".to_string())
                    .or_insert_with(|| arr[1].clone());
                fixes.push(format!("{pos_key} -> x, y"));
            } else if let Some(obj) = pos.as_object() {
                if let Some(x) = obj.get("x") {
                    props.entry("x".to_string()).or_insert_with(|| x.clone());
                }
                if let Some(y) = obj.get("y") {
                    props.entry("y".to_string()).or_insert_with(|| y.clone());
                }
                fixes.push(format!("{pos_key} -> x, y"));
            }
        }
    }

    // CSS and snake_case spellings: font-size, font_size -> fontSize; left, top -> x, y.
    let spelled: Vec<String> = props
        .keys()
        .filter(|k| k.contains('-') || k.contains('_'))
        .cloned()
        .collect();
    for key in spelled {
        let mut camel = String::with_capacity(key.len());
        let mut upper = false;
        for ch in key.chars() {
            if ch == '-' || ch == '_' {
                upper = !camel.is_empty();
            } else if upper {
                camel.extend(ch.to_uppercase());
                upper = false;
            } else {
                camel.push(ch);
            }
        }
        if camel != key
            && (LAYER_PROPERTY_NAMES.contains(&camel.as_str())
                || layer_prop_alias(&camel).is_some())
            && !props.contains_key(&camel)
            && let Some(val) = props.remove(&key)
        {
            props.insert(camel.clone(), val);
            fixes.push(format!("{key} -> {camel}"));
        }
    }
    for (word, field) in [("left", "x"), ("top", "y")] {
        if !props.contains_key(field)
            && let Some(val) = props.remove(word)
        {
            props.insert(field.to_string(), val);
            fixes.push(format!("{word} -> {field}"));
        }
    }

    // A clip speed written "0.5x" or "2x".
    if let Some(Value::String(text)) = props.get("mediaSpeed")
        && let Some(n) = text
            .trim()
            .trim_end_matches(['x', 'X', '\u{d7}'])
            .parse::<f64>()
            .ok()
            .filter(|n| *n > 0.0)
    {
        let raw = text.clone();
        props.insert("mediaSpeed".to_string(), json!(n));
        fixes.push(format!("mediaSpeed \"{raw}\" -> {n}"));
    }

    // CSS-style corner radii: one number is `radius`, four are `cornerRadii`.
    for css in ["cornerRadius", "borderRadius", "radius"] {
        if props.get(css).is_some_and(Value::is_array)
            && !props.contains_key("cornerRadii")
            && let Some(list) = props.remove(css)
        {
            props.insert("cornerRadii".to_string(), list);
            fixes.push(format!("{css} list -> cornerRadii"));
        }
    }

    // Rename known property aliases.
    let keys: Vec<String> = props.keys().cloned().collect();
    for key in keys {
        if let Some(canonical) = layer_prop_alias(&key)
            && !props.contains_key(canonical)
            && let Some(val) = props.remove(&key)
        {
            props.insert(canonical.to_string(), val);
            fixes.push(format!("{key} -> {canonical}"));
        }
    }

    // Normalize numeric unit strings ("48px" -> 48.0).
    for num_key in [
        "x",
        "y",
        "width",
        "height",
        "rotation",
        "fontSize",
        "radius",
        "strokeWidth",
        "blur",
        "letterSpacing",
        "lineHeight",
    ] {
        if let Some(val) = props.get(num_key)
            && val.is_string()
            && let Some(n) = number_from_unit(val)
        {
            let raw = val.as_str().unwrap_or("");
            fixes.push(format!("{num_key} \"{raw}\" -> {n}"));
            props.insert(num_key.to_string(), json!(n));
        }
    }

    // Normalize opacity percentage (50 -> 0.5).
    if let Some(val) = props.get("opacity").and_then(Value::as_f64)
        && val > 1.0
        && val <= 100.0
    {
        let normalized = (val / 100.0 * 1000.0).round() / 1000.0;
        fixes.push(format!("opacity {val} -> {normalized}"));
        props.insert("opacity".to_string(), json!(normalized));
    }

    // Auto-translate boolean text aliases ("bold": true/false, "italic": true/false).
    if let Some(is_bold) = props.get("bold").and_then(Value::as_bool) {
        props.remove("bold");
        if !props.contains_key("fontWeight") {
            let w = if is_bold { 700 } else { 400 };
            props.insert("fontWeight".to_string(), json!(w));
            fixes.push(format!("bold {is_bold} -> fontWeight {w}"));
        } else {
            fixes.push(format!("dropped bold {is_bold} (fontWeight already set)"));
        }
    }
    if let Some(is_italic) = props.get("italic").and_then(Value::as_bool) {
        props.remove("italic");
        if !props.contains_key("fontStyle") {
            let style = if is_italic { "italic" } else { "normal" };
            props.insert("fontStyle".to_string(), json!(style));
            fixes.push(format!("italic {is_italic} -> fontStyle \"{style}\""));
        } else {
            fixes.push(format!(
                "dropped italic {is_italic} (fontStyle already set)"
            ));
        }
    }

    // Normalize fontWeight words ("bold" -> 700).
    if let Some(val) = props.get("fontWeight")
        && val.is_string()
        && let Some(w) = font_weight_from_word(val)
    {
        let raw = val.as_str().unwrap_or("");
        fixes.push(format!("fontWeight \"{raw}\" -> {w}"));
        props.insert("fontWeight".to_string(), json!(w));
    }

    // Normalize color names and rgb()/rgba() strings.
    for color_key in ["fill", "stroke"] {
        if let Some(val) = props.get(color_key).cloned() {
            let fixed = normalize_color_value(&val, fixes);
            if fixed != val {
                props.insert(color_key.to_string(), fixed);
            }
        }
    }

    // Normalize time strings on media properties.
    for t_key in ["mediaStart", "mediaDuration", "mediaOffset"] {
        if let Some(val) = props.get(t_key)
            && val.is_string()
            && let Some(sec) = time_from_text(val)
        {
            fixes.push(format!("{t_key} -> {sec}"));
            props.insert(t_key.to_string(), json!(sec));
        }
    }
}

/// Normalize an animation payload (`kind`, `start`, `duration`, `easing`, `preset`, `from`, `to`).
fn fix_animation_object(anim: &mut Map<String, Value>, fixes: &mut Vec<String>) {
    if !anim.contains_key("effect") {
        spell_animated_values(anim, fixes);
    }
    if !anim.contains_key("id") {
        anim.insert("id".to_string(), Value::String(new_animation_id()));
    }

    let raw_preset = anim
        .get("preset")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());

    if !anim.contains_key("kind") {
        let inferred = if anim.contains_key("effect") {
            "effect"
        } else if let Some(preset) = raw_preset.as_deref() {
            if preset == "show" {
                "show"
            } else if preset == "hide" {
                "hide"
            } else if preset.ends_with("-out") || preset.contains("exit") {
                "out"
            } else {
                "in"
            }
        } else if anim.contains_key("from") || anim.contains_key("to") || anim.contains_key("keys")
        {
            "custom"
        } else {
            "in"
        };
        anim.insert("kind".to_string(), Value::String(inferred.to_string()));
        fixes.push(format!("animation kind -> \"{inferred}\""));
    }

    if let Some(start_val) = anim.get("start").cloned()
        && start_val.is_string()
        && let Some(s) = time_from_text(&start_val)
    {
        anim.insert("start".to_string(), json!(s));
        fixes.push(format!("animation start -> {s}"));
    }
    if !anim.contains_key("start") {
        anim.insert("start".to_string(), json!(0.0));
    }

    if let Some(dur_val) = anim.get("duration").cloned()
        && dur_val.is_string()
        && let Some(d) = time_from_text(&dur_val)
    {
        anim.insert("duration".to_string(), json!(d));
        fixes.push(format!("animation duration -> {d}"));
    }
    if let Some(ease_val) = anim.get("easing").cloned()
        && let Ok(norm) = EasingSpec::from_value(&ease_val)
    {
        let next = norm.to_value();
        if next != ease_val {
            fixes.push(format!("easing -> {next}"));
            anim.insert("easing".to_string(), next);
        }
    }

    let kind = anim
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("in")
        .to_string();

    if !anim.contains_key("name") {
        let name = raw_preset
            .clone()
            .or_else(|| anim.get("effect").and_then(Value::as_str).map(String::from))
            .unwrap_or_else(|| kind.clone());
        anim.insert("name".to_string(), Value::String(name));
    }

    // Expand ergonomic string preset names (e.g. `preset: "fade"`) into canonical PresetMetadata
    // and default `from` / `to` values for `TimedAnimation` (`in` | `out` | `custom`).
    if matches!(kind.as_str(), "in" | "out" | "custom") {
        if !anim.contains_key("duration") {
            anim.insert("duration".to_string(), json!(0.45));
        }
        if !anim.contains_key("easing") {
            anim.insert("easing".to_string(), json!("smooth"));
        }

        if let Some(preset_str) = raw_preset {
            let base_id = preset_str
                .strip_suffix("-in")
                .or_else(|| preset_str.strip_suffix("-out"))
                .unwrap_or(&preset_str)
                .to_string();
            let mode = if kind == "out" { "out" } else { "in" };
            anim.insert(
                "preset".to_string(),
                json!({
                    "id": base_id,
                    "mode": mode,
                    "parameters": {},
                }),
            );
            fixes.push(format!("preset \"{preset_str}\" -> PresetMetadata"));

            if !anim.contains_key("from") && !anim.contains_key("to") {
                let (default_from, default_to) = match (base_id.as_str(), mode) {
                    ("scale" | "pop" | "zoom", "out") => (
                        json!({ "opacity": 1.0, "scaleX": 1.0, "scaleY": 1.0 }),
                        json!({ "opacity": 0.0, "scaleX": 0.85, "scaleY": 0.85 }),
                    ),
                    ("scale" | "pop" | "zoom", _) => (
                        json!({ "opacity": 0.0, "scaleX": 0.85, "scaleY": 0.85 }),
                        json!({ "opacity": 1.0, "scaleX": 1.0, "scaleY": 1.0 }),
                    ),
                    (_, "out") => (json!({ "opacity": 1.0 }), json!({ "opacity": 0.0 })),
                    _ => (json!({ "opacity": 0.0 }), json!({ "opacity": 1.0 })),
                };
                anim.insert("from".to_string(), default_from);
                anim.insert("to".to_string(), default_to);
            }
        }

        anim.entry("from".to_string()).or_insert_with(|| json!({}));
        anim.entry("to".to_string()).or_insert_with(|| json!({}));
    } else if kind == "counter" {
        for (key, value) in [
            ("from", json!(0)),
            ("duration", json!(1)),
            ("easing", json!("smooth")),
        ] {
            anim.entry(key.to_string()).or_insert(value);
        }
    } else if matches!(kind.as_str(), "show" | "hide") {
        anim.remove("preset");
        anim.remove("duration");
        anim.remove("easing");
    }
}

/// The preset id and mode that an everyday name stands for: `"pop"` is `preset-grow`,
/// `"slide-out"` is `preset-slide` with mode `out`. `None` when no preset has that name.
fn preset_from_word(word: &str) -> Option<(String, Option<&'static str>)> {
    let kebab = to_snake_case(word.trim())
        .replace(['_', ' '], "-")
        .trim_matches('-')
        .to_string();
    let in_catalog = |id: &str| preset_definitions().iter().any(|d| d.id == id);
    if PRESETS.iter().any(|(id, _, _)| *id == kebab)
        || kebab.strip_prefix("preset-").is_some_and(in_catalog)
    {
        return Some((kebab, None));
    }
    if in_catalog(&kebab) {
        return Some((format!("preset-{kebab}"), None));
    }
    let known = match kebab.as_str() {
        "fade-up" | "fade-in-up" => Some(("slide-up", None)),
        "fade-down" | "fade-in-down" => Some(("slide-down", None)),
        "zoom" | "zoom-in" | "pop" | "pop-in" | "scale-in" | "scale-up" => {
            Some(("preset-grow", None))
        }
        "zoom-out" | "scale-out" | "pop-out" => Some(("shrink-out", None)),
        "reveal" | "mask-in" => Some(("preset-mask", None)),
        "type-on" | "typewriter" => Some(("preset-custom-text", None)),
        "spin" => Some(("rotate", None)),
        "spin-in" => Some(("rotate-in", None)),
        "trim-path" | "trim-paths" | "draw-on" | "line-draw" | "stroke-draw" | "write-on" => {
            Some(("trim", None))
        }
        "repeater" | "repeat-copies" | "burst" => Some(("repeat", None)),
        _ => None,
    };
    if let Some((id, mode)) = known {
        return Some((id.to_string(), mode));
    }
    for (ending, mode) in [("-in", "in"), ("-out", "out")] {
        if let Some(base) = kebab.strip_suffix(ending)
            && in_catalog(base)
        {
            return Some((format!("preset-{base}"), Some(mode)));
        }
    }
    None
}

/// The kind of animation that `preset` makes with this `mode`.
fn preset_kind(preset: &str, mode: Option<&str>) -> &'static str {
    PRESETS
        .iter()
        .find(|(id, _, _)| *id == preset)
        .map(|(_, _, kind)| *kind)
        .unwrap_or(if mode == Some("out") { "out" } else { "in" })
}

/// The kinds of animation that are often given as an effect, each with the form it takes.
const KINDS: [(&str, &str); 7] = [
    (
        "custom",
        "animation:{kind:\"custom\", from:{x:0}, to:{x:300}, start:0, duration:1}",
    ),
    (
        "in",
        "animation:{kind:\"in\", from:{opacity:0}, to:{opacity:1}, start:0, duration:0.5}",
    ),
    (
        "out",
        "animation:{kind:\"out\", from:{opacity:1}, to:{opacity:0}, start:4, duration:0.5}",
    ),
    (
        "counter",
        "animation:{kind:\"counter\", from:0, to:100, start:0, duration:1}",
    ),
    (
        "change-text",
        "animation:{kind:\"change-text\", text:\"<new words>\", start:1}",
    ),
    ("show", "animation:{kind:\"show\", start:1}"),
    ("hide", "animation:{kind:\"hide\", start:1}"),
];

/// The kind of animation that `effect` names, and whether `obj` has the values it needs.
fn kind_as_effect(effect: &str, obj: &Map<String, Value>) -> Option<(&'static str, bool)> {
    let word = effect.trim().to_ascii_lowercase().replace(['_', ' '], "-");
    let word = match word.as_str() {
        "count" | "count-up" | "count-down" | "countdown" | "number" => "counter",
        word => word,
    };
    let (kind, _) = KINDS.iter().find(|(kind, _)| *kind == word)?;
    let has = |key: &str| obj.get(key).is_some_and(|v| !v.is_null());
    let whole = match *kind {
        "show" | "hide" => true,
        "change-text" => has("text"),
        "counter" => has("to"),
        _ => has("from") || has("to") || has("keys"),
    };
    Some((kind, whole))
}

/// Shape the fields of one `add_animation` (or one entry of `add_layer {animations:[...]}`).
///
/// A named preset or effect stays as named, so the engine builds it with its own movement,
/// length and easing. Values given by hand (`from`, `to`, `keys`, or an `animation` object)
/// become an `animation` object. Returns the kind the operation will make.
fn shape_animation_fields(
    obj: &mut Map<String, Value>,
    fixes: &mut Vec<String>,
) -> Result<String, (String, Vec<String>)> {
    if let Some(Value::Object(mut anim)) = obj.remove("animation") {
        fix_animation_object(&mut anim, fixes);
        let kind = anim.get("kind").and_then(Value::as_str).unwrap_or("in");
        let kind = kind.to_string();
        obj.insert("animation".to_string(), Value::Object(anim));
        return Ok(kind);
    }

    if let Some(at) = obj.remove("at")
        && !obj.contains_key("start")
    {
        obj.insert("start".to_string(), at);
    }
    if let Some(key) = obj
        .get("preset")
        .and_then(Value::as_str)
        .and_then(|p| p.strip_prefix("effect:"))
        .map(String::from)
    {
        obj.remove("preset");
        obj.insert("effect".to_string(), Value::String(key));
    }

    let by_hand = ["from", "to", "keys"].iter().any(|k| obj.contains_key(*k));
    let effect = obj.get("effect").and_then(Value::as_str).map(String::from);
    let preset = obj.get("preset").and_then(Value::as_str).map(String::from);

    let named_preset = preset
        .as_deref()
        .filter(|p| effect.is_none() && preset_from_word(p).is_none());
    let meant = effect
        .as_deref()
        .or(named_preset)
        .and_then(|e| kind_as_effect(e, obj));
    let kind = if let Some((kind, whole)) = meant {
        if !whole {
            return Err((
                format!(
                    "\"{kind}\" is a kind of animation, not {}: write {}.",
                    if effect.is_some() {
                        "an effect"
                    } else {
                        "a preset"
                    },
                    KINDS
                        .iter()
                        .find(|(k, _)| *k == kind)
                        .map_or("", |(_, form)| form)
                ),
                Vec::new(),
            ));
        }
        let field = if effect.is_some() { "effect" } else { "preset" };
        let word = obj.remove(field).unwrap_or_default();
        obj.insert("kind".to_string(), json!(kind));
        fixes.push(format!("{field} {word} -> animation:{{kind:\"{kind}\"}}"));
        return shape_by_hand(obj, fixes);
    } else if let Some(effect) = effect {
        if effect != PROGRAM_EFFECT && effect_definition(&effect).is_err() {
            let keys: Vec<String> = effects().iter().map(|d| d.key.clone()).collect();
            let near = closest(&effect, &keys, 3);
            return Err((
                format!(
                    "Unknown effect \"{effect}\". Did you mean {}? For a look no effect has, write it: effect:\"program\" with code (library {{topic:\"effects\", name:\"program\"}}).",
                    near.join(", ")
                ),
                near,
            ));
        }
        obj.remove("kind");
        // `to` is what an effect calls its settings.
        if let Some(to) = obj.remove("to")
            && !obj.contains_key("parameters")
        {
            obj.insert("parameters".to_string(), to);
        }
        "effect"
    } else if let Some(given) = preset {
        let Some((id, word_mode)) = preset_from_word(&given) else {
            let names: Vec<String> = PRESETS
                .iter()
                .map(|(id, _, _)| id.to_string())
                .chain(preset_definitions().iter().map(|d| d.id.clone()))
                .collect();
            let near = closest(&given, &names, 3);
            return Err((
                format!(
                    "Unknown animation preset \"{given}\". Did you mean {}?",
                    near.join(", ")
                ),
                near,
            ));
        };
        let kind_mode = obj
            .remove("kind")
            .and_then(|k| k.as_str().map(String::from))
            .filter(|k| k == "in" || k == "out");
        let mode = obj
            .get("mode")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| word_mode.map(String::from))
            .or(kind_mode);
        let kind = preset_kind(&id, mode.as_deref());
        if by_hand {
            // The values are the animation; the preset only said which property they belong to.
            obj.remove("preset");
            obj.remove("mode");
            obj.insert("kind".to_string(), Value::String(kind.to_string()));
            if !obj.contains_key("name") {
                obj.insert("name".to_string(), Value::String(given));
            }
            return shape_by_hand(obj, fixes);
        }
        if id != given {
            fixes.push(format!("preset \"{given}\" -> \"{id}\""));
            obj.insert("preset".to_string(), Value::String(id.clone()));
        }
        // Only a catalog preset has a mode; a property preset (move, scale) always has one kind.
        if id.starts_with("preset-")
            && let Some(mode) = mode
        {
            obj.insert("mode".to_string(), Value::String(mode));
        }
        kind
    } else if by_hand || obj.contains_key("kind") || obj.contains_key("preset") {
        return shape_by_hand(obj, fixes);
    } else {
        "in"
    };

    for field in ["start", "duration"] {
        if let Some(text) = obj.get(field).filter(|v| v.is_string())
            && let Some(seconds) = time_from_text(text)
        {
            fixes.push(format!("animation {field} -> {seconds}"));
            obj.insert(field.to_string(), json!(seconds));
        }
    }
    if let Some(given) = obj.get("easing").cloned()
        && let Ok(easing) = EasingSpec::from_value(&given)
    {
        let next = easing.to_value();
        if next != given {
            fixes.push(format!("easing -> {next}"));
            obj.insert("easing".to_string(), next);
        }
    }
    if !obj.contains_key("id") {
        obj.insert("id".to_string(), Value::String(new_animation_id()));
    }
    Ok(kind.to_string())
}

/// Move the fields of an animation written by hand into its `animation` object.
fn shape_by_hand(
    obj: &mut Map<String, Value>,
    fixes: &mut Vec<String>,
) -> Result<String, (String, Vec<String>)> {
    let mut anim = Map::new();
    for key in [
        "id", "name", "kind", "preset", "start", "duration", "easing", "from", "to", "keys",
        "text", "enabled", "spring", "behavior", "unit", "stagger", "anchor", "step", "overlap",
    ] {
        if let Some(value) = obj.remove(key) {
            anim.insert(key.to_string(), value);
        }
    }
    obj.insert("animation".to_string(), Value::Object(anim));
    shape_animation_fields(obj, fixes)
}

/// The id, name and effect an `add_animation` op declares, for later references to it.
fn declared_animation(obj: &Map<String, Value>) -> (String, String, Option<String>) {
    let field = |key: &str| {
        obj.get("animation")
            .and_then(|a| a.get(key))
            .or_else(|| obj.get(key))
            .and_then(Value::as_str)
            .map(String::from)
    };
    (
        field("id").unwrap_or_default(),
        field("name").unwrap_or_default(),
        field("effect"),
    )
}

/// A GPU program added without a name is called after its layer, "<first word> program", so
/// that twelve programs are not all called "Program".
fn name_program(
    obj: &mut Map<String, Value>,
    resolver: &RefResolver,
    scene_id: &str,
    layer_id: Option<&str>,
) {
    let (_, name, effect) = declared_animation(obj);
    if !name.is_empty() || effect.as_deref() != Some(PROGRAM_EFFECT) {
        return;
    }
    let Some(word) = layer_id
        .and_then(|id| resolver.layer_name(id))
        .and_then(|layer| layer.split_whitespace().next())
    else {
        return;
    };
    let base = format!("{word} program");
    let mut name = base.clone();
    let mut next = 2;
    while resolver.animation_name_taken(scene_id, &name) {
        name = format!("{base} {next}");
        next += 1;
    }
    match obj.get_mut("animation").and_then(Value::as_object_mut) {
        Some(animation) => animation.insert("name".into(), Value::String(name)),
        None => obj.insert("name".into(), Value::String(name)),
    };
}

/// The layers a program's `inputs` name, on the op itself or in its nested `animation`, as ids.
fn resolve_inputs(
    obj: &mut Map<String, Value>,
    resolver: &RefResolver,
) -> Result<(), (String, Vec<String>)> {
    if let Some(Value::Object(animation)) = obj.get_mut("animation") {
        resolve_inputs(animation, resolver)?;
    }
    let Some(Value::Object(inputs)) = obj.get_mut("inputs") else {
        return Ok(());
    };
    for (name, layer) in inputs {
        let Some(raw) = layer.as_str().map(String::from) else {
            continue;
        };
        let id = resolver
            .resolve(&raw, RefKind::Layer)
            .map_err(|e| (format!("inputs.{name}: {}", e.message), e.suggestions))?;
        *layer = Value::String(id);
    }
    Ok(())
}

fn inputs_error(
    index: usize,
    op_type: &str,
    message: String,
    suggestions: Vec<String>,
) -> TranslationError {
    TranslationError {
        index,
        op_type: Some(op_type.to_string()),
        message,
        fix_hint: None,
        suggestions,
        example: None,
        suggested_fix: None,
    }
}

/// The id of the layer or scene a field names, when there is one.
fn resolve_known(field: Option<&mut Value>, kind: RefKind, resolver: &RefResolver) {
    if let Some(field) = field
        && let Some(id) = field
            .as_str()
            .and_then(|raw| resolver.resolve(raw, kind).ok())
    {
        *field = Value::String(id);
    }
}

/// Gives what a group, mask, component or sequence op makes its id now, and declares it, so later
/// operations of the same edit can name it the way they name an added layer.
fn declare_made(
    op_type: &str,
    obj: &mut Map<String, Value>,
    resolver: &mut RefResolver,
    default_scene_id: &str,
) {
    let chosen = |map: &mut Map<String, Value>, key: &str| {
        map.entry(key.to_string())
            .or_insert_with(|| Value::String(Uuid::new_v4().to_string()))
            .as_str()
            .map(String::from)
    };
    let text = |map: &Map<String, Value>, key: &str| {
        map.get(key).and_then(Value::as_str).map(String::from)
    };
    let scene = text(obj, "sceneId").unwrap_or_else(|| default_scene_id.to_string());
    if op_type == "insert_component" || op_type == "add_sequence" {
        let source = text(obj, "componentSceneId")
            .and_then(|id| Some(resolver.scenes().iter().find(|s| s.0 == id)?.1.to_string()));
        let Some(props) = obj
            .entry("properties".to_string())
            .or_insert_with(|| json!({}))
            .as_object_mut()
        else {
            return;
        };
        let name = text(props, "name");
        let Some(id) = chosen(props, "id") else {
            return;
        };
        if op_type == "add_sequence" {
            resolver.declare_scene(id, name.unwrap_or_else(|| "Sequence".to_string()));
        } else {
            resolver.declare_layer(id, scene, name.or(source).unwrap_or_default());
        }
        return;
    }
    let name = text(obj, "name");
    if op_type == "create_component_from_layers" {
        let name = name.unwrap_or_else(|| "Component".to_string());
        if let Some(id) = chosen(obj, "componentSceneId") {
            resolver.declare_scene(id, name.clone());
        }
        if let Some(id) = chosen(obj, "instanceId") {
            resolver.declare_layer(id, scene, name);
        }
    } else if let Some(id) = chosen(obj, "groupId") {
        for layer in obj
            .get("layerIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(layer) = layer.as_str() {
                resolver.put_in_group(layer, Some(&id));
            }
        }
        resolver.declare_layer(id, scene, name.unwrap_or_else(|| "Group".to_string()));
    }
}

fn new_animation_id() -> String {
    format!("anim-{}", &Uuid::new_v4().to_string()[..8])
}

/// `add_layer {layerType:"group", children:[...]}` is `group_layers`, then what else it sets.
/// The group's place and size come from its layers.
fn group_of_children(obj: &Map<String, Value>, fixes: &mut Vec<String>) -> Option<Vec<Value>> {
    let mut rest = obj.clone();
    let mut props = match rest.remove("properties") {
        Some(Value::Object(props)) => props,
        _ => Map::new(),
    };
    let mut take = |key: &str| rest.remove(key).or(props.remove(key));
    let children = ["children", "layers", "layerIds"]
        .iter()
        .filter_map(|key| take(key))
        .find(|list| list.as_array().is_some_and(|l| !l.is_empty()))?;
    let name = take("name");
    let id = (take("groupId").or(take("id")))
        .filter(Value::is_string)
        .unwrap_or_else(|| json!(Uuid::new_v4().to_string()));
    let animations = take("animations");
    let place = ["x", "y", "width", "height"].map(&mut take);
    for key in ["type", "layerType", "sceneId", "scene"] {
        rest.remove(key);
    }
    let scene = obj.get("sceneId").or(obj.get("scene"));
    let op = |kind: &str, mut fields: Map<String, Value>| {
        fields.insert("type".into(), json!(kind));
        if let Some(scene) = scene {
            fields.insert("sceneId".into(), scene.clone());
        }
        Value::Object(fields)
    };
    let mut group = Map::from_iter([
        ("layerIds".to_string(), children),
        ("groupId".to_string(), id.clone()),
    ]);
    group.extend(name.map(|name| ("name".to_string(), name)));
    let mut ops = vec![op("group_layers", group)];
    props.extend(rest);
    if !props.is_empty() {
        props.insert("layerId".into(), id.clone());
        ops.push(op("update_layer", props));
    }
    for animation in animations.iter().filter_map(Value::as_array).flatten() {
        let mut fields = animation.as_object().cloned().unwrap_or_default();
        fields.insert("layerId".into(), id.clone());
        ops.push(op("add_animation", fields));
    }
    fixes.push(format!(
        "add_layer group with children -> group_layers{}",
        if place.iter().any(Option::is_some) {
            " (its place and size come from its layers)"
        } else {
            ""
        }
    ));
    Some(ops)
}

/// Reshape one raw agent op (aliases, nested `layer:{...}`, fanout over `layers:[...]`).
fn reshape_raw(raw: &Value, fixes: &mut Vec<String>, known: &[String]) -> Vec<Value> {
    let Some(orig) = raw.as_object() else {
        return vec![raw.clone()];
    };
    let mut obj = orig.clone();

    // `compose {type}` is the kind of video; the op's own name takes `type`.
    if obj.get("op").and_then(Value::as_str) == Some("compose")
        && let Some(kind) = obj.remove("type")
    {
        obj.entry("videoType").or_insert(kind);
    }

    // `add_layer {type:"text"}` names the layer's type.
    if obj.get("op").and_then(Value::as_str) == Some("add_layer")
        && obj.get("type").and_then(Value::as_str) != Some("add_layer")
        && let Some(kind) = obj.remove("type")
    {
        obj.entry("layerType").or_insert(kind);
    }

    // Normalize `op` -> `type`.
    if let Some(op_val) = obj.remove("op")
        && let Some(other) = obj.insert("type".to_string(), op_val.clone())
        && other != op_val
    {
        fixes.push(format!("type {other} left out: op says {op_val}"));
    }

    if let Some(name) = obj.get("type").and_then(Value::as_str).map(String::from)
        && !known.iter().any(|k| k == &name)
    {
        let snake = to_snake_case(&name);
        if let Some((canonical, layer_type)) = op_alias(&snake) {
            obj.insert("type".to_string(), Value::String(canonical.to_string()));
            if let Some(lt) = layer_type
                && !obj.contains_key("layerType")
            {
                obj.insert("layerType".to_string(), Value::String(lt.to_string()));
            }
            fixes.push(format!(
                "op {name} -> {canonical}{}",
                layer_type
                    .map(|lt| format!(" (layerType {lt})"))
                    .unwrap_or_default()
            ));
        } else if snake != name && known.iter().any(|k| k == &snake) {
            obj.insert("type".to_string(), Value::String(snake.clone()));
            fixes.push(format!("op {name} -> {snake}"));
        } else if snake == "move_layer"
            && (obj.contains_key("x") || obj.contains_key("y") || obj.contains_key("properties"))
        {
            obj.insert(
                "type".to_string(),
                Value::String("update_layer".to_string()),
            );
            fixes.push("op move_layer -> update_layer".to_string());
        } else if let Some(sheet) = sheet_named(&snake.replace('_', "-")) {
            obj.insert("type".to_string(), json!("move"));
            obj.insert("name".to_string(), json!(sheet.name));
            fixes.push(format!("op {name} -> move {{name:\"{}\"}}", sheet.name));
        }
    }

    // `align {layers, align}` is the older spelling of align_layers (to the selection's box);
    // `align {layers, to, within?}` is the layout op.
    if obj.get("type").and_then(Value::as_str) == Some("align")
        && obj.contains_key("align")
        && !obj.contains_key("to")
    {
        obj.insert("type".to_string(), json!("align_layers"));
        fixes.push("op align {align} -> align_layers".to_string());
    }

    let op_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    // Flatten `add_layer { layer: { type, name, ... } }`.
    if op_type == "add_layer" {
        if let Some(Value::Object(nested)) = obj.get("layer").cloned() {
            obj.remove("layer");
            for (k, v) in nested {
                if k == "type" && !obj.contains_key("layerType") {
                    obj.insert("layerType".to_string(), v);
                } else {
                    obj.entry(k).or_insert(v);
                }
            }
            fixes.push("layer:{...} -> add_layer fields".to_string());
        } else if let Some(Value::String(name)) = obj.get("layer").cloned()
            && !obj.contains_key("name")
        {
            obj.remove("layer");
            obj.insert("name".to_string(), Value::String(name));
        }

        // Map friendly layerType word or infer from text/src.
        if let Some(lt) = obj
            .get("layerType")
            .and_then(Value::as_str)
            .map(String::from)
        {
            if let Some(canon) = layer_type_from_word(&lt)
                && canon != lt
            {
                obj.insert("layerType".to_string(), Value::String(canon.to_string()));
                fixes.push(format!("layerType \"{lt}\" -> \"{canon}\""));
            }
        } else {
            let inferred = obj
                .get("src")
                .or_else(|| obj.get("properties").and_then(|p| p.get("src")))
                .and_then(Value::as_str)
                .and_then(layer_type_from_src)
                .or_else(|| {
                    if obj.contains_key("text")
                        || obj.get("properties").and_then(|p| p.get("text")).is_some()
                    {
                        Some("text")
                    } else if obj.contains_key("camera")
                        || obj
                            .get("properties")
                            .and_then(|p| p.get("camera"))
                            .is_some()
                        || names_camera_field(&obj)
                        || (obj.get("properties").and_then(Value::as_object))
                            .is_some_and(names_camera_field)
                    {
                        Some("camera")
                    } else if obj.contains_key("path")
                        || obj.get("properties").and_then(|p| p.get("path")).is_some()
                    {
                        Some("path")
                    } else {
                        None
                    }
                });
            if let Some(lt) = inferred {
                obj.insert("layerType".to_string(), Value::String(lt.to_string()));
                fixes.push(format!("inferred layerType \"{lt}\""));
            }
        }
    }

    if op_type == "add_layer"
        && obj.get("layerType").and_then(Value::as_str) == Some("group")
        && let Some(ops) = group_of_children(&obj, fixes)
    {
        return ops;
    }

    // `reorder_layer {layer | layers, above | below: <layer>}` is move_layers next to a layer.
    if op_type == "reorder_layer" {
        place_by_layer(&mut obj);
    }

    // `update_layer` given `layers: [...]` -> `update_layers`.
    if op_type == "update_layer"
        && (obj.get("layers").is_some_and(Value::is_array)
            || obj.get("layerIds").is_some_and(Value::is_array))
        && !obj.contains_key("layer")
        && !obj.contains_key("layerId")
    {
        obj.insert(
            "type".to_string(),
            Value::String("update_layers".to_string()),
        );
        fixes.push("update_layer with layers -> update_layers".to_string());
    }

    let op_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    // List ops given a single `layer` string -> `layers: [layer]`.
    if LIST_LAYER_OPS.contains(&op_type.as_str())
        && let Some(Value::String(single)) = obj.get("layer").cloned()
        && !obj.contains_key("layers")
        && !obj.contains_key("layerIds")
    {
        obj.remove("layer");
        obj.insert("layers".to_string(), json!([single]));
        fixes.push("layer -> layers:[...]".to_string());
    }

    // Single-layer ops given `layers: [...]` -> fan out into N ops.
    if ONE_LAYER_OPS.contains(&op_type.as_str())
        && !obj.contains_key("layer")
        && !obj.contains_key("layerId")
        && let Some(list) = obj
            .get("layers")
            .or_else(|| obj.get("layerIds"))
            .and_then(Value::as_array)
            .cloned()
        && !list.is_empty()
    {
        obj.remove("layers");
        obj.remove("layerIds");
        fixes.push(format!(
            "{op_type} layers:[{}] -> {} ops",
            list.len(),
            list.len()
        ));
        return list
            .into_iter()
            .map(|layer_ref| {
                let mut copy = obj.clone();
                copy.insert("layerId".to_string(), layer_ref);
                Value::Object(copy)
            })
            .collect();
    }

    vec![Value::Object(obj)]
}

/// `reorder_layer` told which layer to go above or below becomes the `move_layers` that does it.
fn place_by_layer(obj: &mut Map<String, Value>) {
    let layers = ["layers", "layerIds"]
        .iter()
        .find_map(|key| obj.get(*key).filter(|v| v.is_array()).cloned());
    let next_to = ["above", "below"]
        .iter()
        .find_map(|side| Some((*side, obj.get(*side)?.clone())));
    let Some((position, reference)) = next_to else {
        return;
    };
    let single = obj.remove("layer").or_else(|| obj.remove("layerId"));
    let Some(layers) = layers.or(single.map(|layer| json!([layer]))) else {
        return;
    };
    for key in ["layers", "layerIds", "above", "below", "to"] {
        obj.remove(key);
    }
    obj.insert("type".into(), json!("move_layers"));
    obj.insert("layerIds".into(), layers);
    obj.insert("position".into(), json!(position));
    obj.insert("referenceId".into(), reference);
}

/// A saved layer by name, code or id.
fn layer_named<'a>(
    doc: &'a Document,
    resolver: &RefResolver,
    name: &str,
) -> Option<&'a kino_schema::Layer> {
    let id = resolver
        .resolve(name, RefKind::Layer)
        .unwrap_or_else(|_| name.to_string());
    doc.scenes
        .iter()
        .flat_map(|scene| scene.layers.iter())
        .find(|layer| layer.id == id || layer.name == name)
}

/// The font size of a named text layer, for shorthands that scale with it.
fn layer_font_size(doc: &Document, resolver: &RefResolver, name: &str) -> Option<f64> {
    layer_named(doc, resolver, name).map(|layer| layer.font_size)
}

/// `splatter` (and its other spelling `generate:"splatter"`) draws a paint splat as the path of a
/// path layer (`kino_blocks::splatter`). On add_layer the layer becomes a path; on update_layer
/// the splat fills the path layer's own box.
fn splatter_shorthand(
    doc: &Document,
    resolver: &RefResolver,
    op_type: &str,
    obj: &mut Map<String, Value>,
    props: &mut Map<String, Value>,
    fixes: &mut Vec<String>,
) -> Result<(), String> {
    if let Some(generate) = props.remove("generate") {
        if generate != json!("splatter") {
            return Err("generate makes \"splatter\" only; for other shapes use layerType rectangle, ellipse, star or path.".into());
        }
        props.entry("splatter").or_insert(Value::Bool(true));
    }
    if matches!(
        props.get("splatter"),
        None | Some(Value::Null) | Some(Value::Bool(false))
    ) {
        props.remove("splatter");
        return Ok(());
    }
    if op_type == "add_layer" {
        let kind = obj
            .get("layerType")
            .and_then(Value::as_str)
            .unwrap_or("rectangle")
            .to_string();
        if kind != "path" {
            fixes.push(format!("layerType {kind} -> path (splatter)"));
            obj.insert("layerType".into(), json!("path"));
        }
        return kino_blocks::splatter::with_splatter(props, None, true);
    }
    let name = ["layerId", "layer"]
        .iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .unwrap_or_default();
    let layer = layer_named(doc, resolver, name);
    if let Some(layer) = layer
        && layer.layer_type.as_str() != "path"
    {
        return Err(format!(
            "splatter draws a path layer; {name} is a {}. Add one: add_layer {{layerType:\"path\", properties:{{splatter:true}}}}.",
            layer.layer_type.as_str()
        ));
    }
    kino_blocks::splatter::with_splatter(props, layer.map(|l| (l.width, l.height)), false)
}

/// The size an outlineGlow on an update_layer scales for: the layer's own, else 100.
fn outline_glow_size(doc: &Document, resolver: &RefResolver, obj: &Map<String, Value>) -> f64 {
    ["layerId", "layer"]
        .iter()
        .filter_map(|key| obj.get(*key).and_then(Value::as_str))
        .find_map(|name| layer_font_size(doc, resolver, name))
        .unwrap_or(100.0)
}

/// The layer names an update_layers names.
fn obj_layer_names(obj: &Map<String, Value>) -> Vec<String> {
    ["layerIds", "layers"]
        .iter()
        .filter_map(|key| obj.get(*key).and_then(Value::as_array))
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}

/// What the layer an op names is, when that is known.
fn layer_kind(obj: &Map<String, Value>, resolver: &RefResolver) -> Option<Option<LayerType>> {
    let name = obj.get("layerId").and_then(Value::as_str)?;
    let id = resolver.resolve(name, RefKind::Layer).ok()?;
    Some(resolver.kind_of(&id))
}

/// The speech ops' short fields: place_broll {clips:{layer: words}}
/// becomes layerIds and about; add_captions and place_broll {speech} and add_captions {song}
/// become speechId; keep_line {duck} becomes duckId ("none" or false: duckNone); sync_clips {to}
/// becomes toId (duck_audio's `to` is a volume).
fn speech_aliases(op_type: &str, obj: &mut Map<String, Value>) {
    if op_type == "place_broll"
        && !obj.contains_key("layerIds")
        && let Some(Value::Object(clips)) = obj.get("clips").cloned()
    {
        obj.remove("clips");
        obj.insert(
            "layerIds".into(),
            Value::Array(clips.keys().cloned().map(Value::String).collect()),
        );
        obj.insert(
            "about".into(),
            Value::Array(clips.values().cloned().collect()),
        );
    }
    let mut rename = |short: &str, full: &str| {
        if !obj.contains_key(full)
            && let Some(value) = obj.remove(short)
        {
            obj.insert(full.into(), value);
        }
    };
    if matches!(op_type, "add_captions" | "place_broll") {
        rename("speech", "speechId");
    }
    if op_type == "add_captions" {
        rename("song", "speechId");
    }
    if op_type == "sync_clips" {
        rename("to", "toId");
    }
    if op_type == "keep_line"
        && !obj.contains_key("duckId")
        && let Some(duck) = obj.remove("duck")
    {
        if duck == Value::Bool(false) || duck.as_str() == Some("none") {
            obj.insert("duckNone".into(), Value::Bool(true));
        } else {
            obj.insert("duckId".into(), duck);
        }
    }
}

/// Translate a list of ergonomic agent operations, returning the first error if any fail.
#[allow(clippy::result_large_err)]
pub fn translate_operations(
    doc: &Document,
    resolver: &mut RefResolver,
    default_scene_id: &str,
    raw_ops: &[Value],
) -> Result<TranslationResult, TranslationError> {
    translate_operations_all(doc, resolver, default_scene_id, raw_ops)
        .map_err(|mut errors| errors.remove(0))
}

/// Each line once, in the order first said, with how often it was said.
fn said_once(lines: Vec<String>) -> Vec<String> {
    let mut said: Vec<(String, usize)> = Vec::new();
    for line in lines {
        match said.iter_mut().find(|(other, _)| *other == line) {
            Some((_, times)) => *times += 1,
            None => said.push((line, 1)),
        }
    }
    said.into_iter()
        .map(|(line, times)| match times {
            1 => line,
            _ => format!("{line} ({times} times)"),
        })
        .collect()
}

/// `add_layer {place: {below: "title", gap: 24}}`: the op without it, and what it says.
fn split_place(mut op: Value, kind: &str) -> (Value, Option<Value>) {
    if kind != "add_layer" {
        return (op, None);
    }
    let own = op.as_object_mut().and_then(|o| o.remove("place"));
    let inner = (op.get_mut("properties").and_then(Value::as_object_mut))
        .and_then(|properties| properties.remove("place"));
    (op, own.or(inner))
}

/// The `place` op for the layer `made`.
fn place_op(place: Value, made: Option<Value>) -> Result<Value, String> {
    let Value::Object(mut place) = place else {
        return Err("it is an object.".to_string());
    };
    place.insert("type".to_string(), json!("place"));
    place.insert("layers".to_string(), json!([made.unwrap_or_default()]));
    Ok(Value::Object(place))
}

/// Translate a list of ergonomic agent operations and collect ALL validation errors across the
/// batch instead of failing fast on the first invalid op.
pub fn translate_operations_all(
    doc: &Document,
    resolver: &mut RefResolver,
    default_scene_id: &str,
    raw_ops: &[Value],
) -> Result<TranslationResult, Vec<TranslationError>> {
    let known = all_known_ops();
    let mut out_ops = Vec::new();
    let mut fixes = Vec::new();
    let notes = Vec::new();
    let mut sources: Vec<usize> = Vec::new();
    let mut errors: Vec<TranslationError> = Vec::new();
    // The cut_outs of this edit so far, so a move reuses one instead of cutting the same clip twice.
    let mut cutouts = crate::move_cutout::EditCutouts::default();
    let edit_scene = resolver.looked_in().map(String::from);

    for (raw_idx, raw_op) in raw_ops.iter().enumerate() {
        // An op that names its scene has its other names looked up there first.
        let own_scene = (raw_op.get("scene").or_else(|| raw_op.get("sceneId")))
            .and_then(Value::as_str)
            .and_then(|raw| resolver.resolve(raw, RefKind::Scene).ok());
        resolver.look_in(own_scene.or_else(|| edit_scene.clone()));
        let made = crate::stage_op::with_its_layer(raw_op, resolver);
        let raw_list = made
            .as_ref()
            .map_or(std::slice::from_ref(raw_op), |m| &m[..]);
        let shaped_list: Vec<Value> = raw_list
            .iter()
            .flat_map(|raw_op| reshape_raw(raw_op, &mut fixes, &known))
            .collect();
        for shaped in shaped_list {
            let word = |key: &str| {
                let own = shaped
                    .get(key)
                    .or_else(|| shaped.get("properties")?.get(key));
                own.and_then(Value::as_str).map(str::to_string)
            };
            let op = word("type").or_else(|| word("op")).unwrap_or_default();
            let (id, name) = (word("id"), word("name"));
            let (shaped, beside) = split_place(shaped, &op);
            resolver.works_on(WorksOn::of(&op));
            match translate_one_op(
                doc,
                resolver,
                default_scene_id,
                &known,
                &mut cutouts,
                &mut fixes,
                raw_idx,
                shaped,
            ) {
                Ok(mut emitted) => {
                    if let Some(place) = beside {
                        let made = emitted[0].pointer("/properties/id").cloned();
                        match place_op(place, made).and_then(|place| {
                            translate_one_op(
                                doc,
                                resolver,
                                default_scene_id,
                                &known,
                                &mut cutouts,
                                &mut fixes,
                                raw_idx,
                                place,
                            )
                            .map_err(|err| err.message)
                        }) {
                            Ok(placed) => emitted.extend(placed),
                            Err(message) => errors.push(TranslationError {
                                index: raw_idx,
                                op_type: Some(op.clone()),
                                message: format!("place: {message}"),
                                fix_hint: Some(
                                    "place: {below: \"title\", gap: 24}, or {slot: \"top-right\"}."
                                        .to_string(),
                                ),
                                suggestions: Vec::new(),
                                example: None,
                                suggested_fix: None,
                            }),
                        }
                    }
                    let count = emitted.len();
                    out_ops.extend(emitted);
                    sources.resize(sources.len() + count, raw_idx);
                }
                Err(err) => {
                    errors.push(err);
                    declare_refused(&op, id, name, resolver, default_scene_id);
                }
            }
        }
    }

    resolver.works_on(WorksOn::Any);
    resolver.look_in(edit_scene);
    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(TranslationResult {
        operations: out_ops,
        fixes: said_once(fixes),
        notes,
        sources,
        reserved_codes: resolver.reserved_codes().clone(),
    })
}

#[allow(clippy::too_many_arguments, clippy::result_large_err)]
fn translate_one_op(
    doc: &Document,
    resolver: &mut RefResolver,
    default_scene_id: &str,
    known: &[String],
    cutouts: &mut crate::move_cutout::EditCutouts,
    fixes: &mut Vec<String>,
    raw_idx: usize,
    shaped: Value,
) -> Result<Vec<Value>, TranslationError> {
    let mut out_ops = Vec::new();
    let mut obj = match shaped {
        Value::Object(m) => m,
        _ => {
            let ex = json!({
                "op": "add_layer",
                "layerType": "text",
                "text": "Hello"
            });
            return Err(TranslationError {
                index: raw_idx,
                op_type: None,
                message: "Operation must be a JSON object with \"op\" or \"type\".".to_string(),
                fix_hint: Some(
                    "Pass {\"op\":\"add_layer\",\"layerType\":\"text\",\"text\":\"Hello\"}"
                        .to_string(),
                ),
                suggestions: Vec::new(),
                example: Some(ex),
                suggested_fix: None,
            });
        }
    };

    let op_type = match obj.get("type").and_then(Value::as_str) {
        Some(t) if !t.trim().is_empty() => t.to_string(),
        _ => {
            let ex = json!({
                "op": "update_layer",
                "layer": "L1",
                "properties": { "opacity": 0.8 }
            });
            return Err(TranslationError {
                index: raw_idx,
                op_type: None,
                message: "Operation is missing \"op\" (or \"type\").".to_string(),
                fix_hint: Some("Add \"op\": \"add_layer\" (or another valid op).".to_string()),
                suggestions: Vec::new(),
                example: Some(ex),
                suggested_fix: None,
            });
        }
    };

    if !known.iter().any(|k| k == &op_type) {
        let setters = crate::library::ops_with_field(&op_type);
        let near = if setters.is_empty() {
            closest(&op_type, known, 3)
        } else {
            setters.iter().map(|op| op.to_string()).collect()
        };
        let fix = if !setters.is_empty() {
            let field = op_type.strip_prefix("set_").unwrap_or(&op_type);
            Some(format!(
                "{field} is a field of {}: library {{topic:\"op\", name:\"{field}\"}} shows the calls.{}",
                setters.join(" and "),
                crate::library::ops_named_like(field)
            ))
        } else if near.is_empty() {
            Some("Check `library {\"topic\":\"op\"}` for valid operation names.".to_string())
        } else {
            Some(format!("Did you mean {}?", near.join(", ")))
        };
        // Another op's name alone would keep the fields written for the unknown one.
        let suggested_fix = (near
            .first()
            .filter(|s| setters.is_empty() && looks_like(&op_type, s)))
        .map(|s| json!({ "op": s }));
        return Err(TranslationError {
            index: raw_idx,
            op_type: Some(op_type.clone()),
            message: format!("Unknown operation \"{op_type}\"."),
            fix_hint: fix,
            suggestions: near,
            example: None,
            suggested_fix,
        });
    }

    // Apply standard short field aliases (`scene` -> `sceneId`, `layer` -> `layerId`, etc.).
    for (short, full) in [
        ("scene", "sceneId"),
        ("layer", "layerId"),
        ("layers", "layerIds"),
        ("parent", "parentId"),
        ("component", "componentSceneId"),
    ] {
        if obj.contains_key(short)
            && !obj.contains_key(full)
            && let Some(val) = obj.remove(short)
        {
            obj.insert(full.to_string(), val);
        }
    }
    speech_aliases(&op_type, &mut obj);
    if op_type != "add_animation"
        && obj.get("animation").is_some_and(Value::is_string)
        && !obj.contains_key("animationId")
        && let Some(val) = obj.remove("animation")
    {
        obj.insert("animationId".to_string(), val);
    }
    if op_type == "update_animation" || op_type == "update_animations" {
        gather_animation_changes(&mut obj, fixes);
        let empty = ["properties", "patch"]
            .iter()
            .filter_map(|place| obj.get(*place)?.as_object())
            .any(Map::is_empty);
        if empty {
            let mut example = obj.clone();
            example.remove("type");
            example.insert("op".into(), json!(op_type));
            example.insert("properties".into(), json!({ "start": 1, "duration": 0.6 }));
            return Err(TranslationError {
                index: raw_idx,
                message: format!(
                    "{op_type} says no field to change. Give them on the op or in properties: {}",
                    Value::Object(example.clone())
                ),
                op_type: Some(op_type),
                fix_hint: None,
                suggestions: Vec::new(),
                example: Some(Value::Object(example)),
                suggested_fix: None,
            });
        }
    }

    if crate::reach_ops::is_reach_op(&op_type) {
        crate::reach_ops::prepare(&mut obj, resolver, default_scene_id).map_err(|message| {
            TranslationError {
                index: raw_idx,
                op_type: Some(op_type.clone()),
                message,
                fix_hint: Some(
                    "Run `status` or `inspect` to see layer and animation codes.".to_string(),
                ),
                suggestions: Vec::new(),
                example: None,
                suggested_fix: None,
            }
        })?;
        if op_type == "cut_out" {
            cutouts.cut(&obj);
        }
        out_ops.push(Value::Object(obj));
        return Ok(out_ops);
    }

    if is_scene_op(&op_type) {
        let refused = |(message, suggestions): (String, Vec<String>)| TranslationError {
            index: raw_idx,
            op_type: Some(op_type.clone()),
            message,
            fix_hint: None,
            suggestions,
            example: None,
            suggested_fix: None,
        };
        scene_ops::prepare(&mut obj, doc, resolver, default_scene_id).map_err(refused)?;
        // A move that needs a subject cut-out gets it made (or reused) right before it.
        if op_type == "move" {
            let cuts = crate::move_cutout::move_cutouts(
                &mut obj,
                doc,
                resolver,
                default_scene_id,
                cutouts,
            )
            .map_err(|message| refused((message, Vec::new())))?;
            out_ops.extend(cuts.into_iter().map(Value::Object));
        }
        out_ops.push(Value::Object(obj));
        return Ok(out_ops);
    }

    if op_type == "waive_check" || op_type == "unwaive_check" {
        // "remove" on the op that adds one reads as the op that takes it back.
        let remove = obj.remove("remove") == Some(json!(true));
        let op_type = if remove {
            obj.insert("type".to_string(), json!("unwaive_check"));
            "unwaive_check".to_string()
        } else {
            op_type
        };
        let before = crate::waiver_ops::name_targets(doc, resolver, &op_type, &mut obj).map_err(
            |(message, suggestions)| TranslationError {
                index: raw_idx,
                op_type: Some(op_type.clone()),
                suggested_fix: suggestions.first().map(|near| json!({ "target": near })),
                message,
                fix_hint: Some(
                    "target is what check printed after the rule: a layer's name or code, a scene, or \"*\"."
                        .to_string(),
                ),
                suggestions,
                example: None,
            },
        )?;
        out_ops.extend(before);
        out_ops.push(Value::Object(obj));
        return Ok(out_ops);
    }

    // Lift top-level scene properties on `add_scene` / `update_scene`.
    if op_type == "add_scene" || op_type == "update_scene" {
        let mut props = obj
            .remove("properties")
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        for k in [
            "id",
            "name",
            "width",
            "height",
            "duration",
            "background",
            "backgroundEnabled",
            "letterbox",
        ] {
            if let Some(v) = obj.remove(k) {
                if k == "background" {
                    let fixed = normalize_color_value(&v, fixes);
                    props.entry(k.to_string()).or_insert(fixed);
                } else if k == "duration" && v.is_string() {
                    if let Some(s) = time_from_text(&v) {
                        props.entry(k.to_string()).or_insert_with(|| json!(s));
                    } else {
                        props.entry(k.to_string()).or_insert(v);
                    }
                } else {
                    props.entry(k.to_string()).or_insert(v);
                }
            }
        }
        if !props.is_empty() {
            obj.insert("properties".to_string(), Value::Object(props));
        }
    }

    // Lift top-level layer fields into `properties` on `add_layer` / `update_layer`.
    let mut trailing_animations: Vec<Value> = Vec::new();
    if op_type == "add_layer" || op_type == "update_layer" {
        let mut props = obj
            .remove("properties")
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let keep_top: &[&str] = if op_type == "add_layer" {
            &["type", "sceneId", "layerId", "layerType", "animations"]
        } else {
            &["type", "sceneId", "layerId", "layerType", "onScreen"]
        };
        if op_type == "add_layer" {
            trailing_animations = layer_span::take(&mut obj, &mut props, fixes);
        } else {
            layer_span::take_later(&mut obj, &mut props);
        }
        let of_kind = if op_type == "add_layer" {
            let kind = obj.get("layerType").and_then(Value::as_str);
            Some(kind.map_or(Some(LayerType::Rectangle), LayerType::from_str_name))
        } else {
            layer_kind(&obj, resolver)
        };
        let of_kind = of_kind.flatten();
        // Not known what it is: its own words say it is a camera.
        if of_kind.is_some() || names_camera_field(&obj) || names_camera_field(&props) {
            let other = of_kind.filter(|kind| *kind != LayerType::Camera);
            camera_fields(&mut obj, &mut props, other, fixes).map_err(|message| {
                unknown_properties_error(raw_idx, &op_type, message, Vec::new(), None)
            })?;
        }
        let extra_keys: Vec<String> = obj
            .keys()
            .filter(|k| !keep_top.contains(&k.as_str()))
            .cloned()
            .collect();

        for k in extra_keys {
            if is_known_layer_prop(&k)
                || layer_prop_alias(&k).is_some()
                || k == "pos"
                || k == "position"
                || k == "scale"
            {
                if let Some(v) = obj.remove(&k) {
                    props.entry(k.clone()).or_insert(v);
                    // A layer's name reads the same in both places: nothing to learn from it.
                    if k != "name" {
                        fixes.push(format!("{k} -> properties.{k}"));
                    }
                }
            } else if op_type == "update_layer" && k == "animations" {
                let layer_ref = obj.get("layerId").and_then(Value::as_str).unwrap_or("L1");
                let ex = json!({
                    "op": "add_animation",
                    "layer": layer_ref,
                    "animation": { "kind": "in", "preset": "fade", "start": 0, "duration": 0.4 }
                });
                return Err(TranslationError {
                    index: raw_idx,
                    op_type: Some(op_type),
                    message: "update_layer does not take animations directly.".to_string(),
                    fix_hint: Some(
                        "Remove \"animations\" from update_layer and send a separate add_animation op instead."
                            .to_string(),
                    ),
                    suggestions: vec!["add_animation".to_string()],
                    example: Some(ex),
                    suggested_fix: None,
                });
            } else {
                let names: Vec<String> = LAYER_PROPERTY_NAMES
                    .iter()
                    .filter(|n| **n != "id")
                    .map(|n| (*n).to_string())
                    .collect();
                let near = closest(&k, &names, 3);
                let did_you_mean = if near.is_empty() {
                    String::new()
                } else {
                    format!(" Did you mean {}?", near.join(", "))
                };
                // Without a name that was surely meant, the ready-made retry leaves the field out.
                let suggested_fix = obj.get(&k).cloned().map(|value| {
                    let renamed = near.first().and_then(|g| rename_patch(k.clone(), g, value));
                    Value::Object(renamed.unwrap_or_else(|| {
                        let mut dropped = Map::new();
                        dropped.insert(k.clone(), Value::Null);
                        dropped
                    }))
                });
                return Err(TranslationError {
                    index: raw_idx,
                    op_type: Some(op_type.clone()),
                    message: format!("\"{k}\" is not a valid field of {op_type}.{did_you_mean}"),
                    fix_hint: Some(
                        "Move layer properties into \"properties\" or remove unknown keys."
                            .to_string(),
                    ),
                    suggestions: near,
                    example: None,
                    suggested_fix,
                });
            }
        }

        let glow_size = if op_type == "add_layer" {
            48.0
        } else {
            outline_glow_size(doc, resolver, &obj)
        };
        if let Err(message) = expand_outline_glow(&mut props, glow_size)
            .and_then(|()| splatter_shorthand(doc, resolver, &op_type, &mut obj, &mut props, fixes))
        {
            return Err(unknown_properties_error(
                raw_idx,
                &op_type,
                message,
                Vec::new(),
                None,
            ));
        }
        fix_layer_properties(&mut props, fixes);
        if let Some(err) = non_bool_text_alias_error(raw_idx, &op_type, &props) {
            return Err(err);
        }
        if let Some((message, suggestions)) = layer_property_problem(&props) {
            let suggested_fix = property_rename_fix(&props, &suggestions);
            return Err(unknown_properties_error(
                raw_idx,
                &op_type,
                message,
                suggestions,
                suggested_fix,
            ));
        }

        if op_type == "add_layer" {
            if let Some(Value::Array(anims)) = obj.remove("animations") {
                trailing_animations.extend(anims);
            }
            if !obj.contains_key("layerType") {
                obj.insert(
                    "layerType".to_string(),
                    Value::String("rectangle".to_string()),
                );
                fixes.push("defaulted missing layerType -> \"rectangle\"".to_string());
            }
            if !props.contains_key("id") {
                props.insert(
                    "id".to_string(),
                    Value::String(format!("layer-{}", &Uuid::new_v4().to_string()[..8])),
                );
            }
        }
        obj.insert("properties".to_string(), Value::Object(props));
    }

    // `update_layers` carries the same layer properties as `update_layer`.
    let update_names = obj_layer_names(&obj);
    if op_type == "update_layers"
        && let Some(Value::Object(props)) = obj.get_mut("properties")
    {
        if props.contains_key("outlineGlow") {
            let size = update_names
                .iter()
                .find_map(|name| layer_font_size(doc, resolver, name))
                .unwrap_or(100.0);
            if let Err(message) = expand_outline_glow(props, size) {
                return Err(unknown_properties_error(
                    raw_idx,
                    &op_type,
                    message,
                    Vec::new(),
                    None,
                ));
            }
        }
        let kinds: Vec<Option<LayerType>> = update_names
            .iter()
            .map(|name| resolver.resolve(name, RefKind::Layer).ok())
            .map(|id| id.and_then(|id| resolver.kind_of(&id)))
            .collect();
        let other = kinds.iter().flatten().find(|k| **k != LayerType::Camera);
        if !kinds.is_empty() && kinds.iter().all(Option::is_some) {
            camera_fields(&mut Map::new(), props, other.copied(), fixes).map_err(|message| {
                unknown_properties_error(raw_idx, &op_type, message, Vec::new(), None)
            })?;
        }
        fix_layer_properties(props, fixes);
        if let Some(err) = non_bool_text_alias_error(raw_idx, &op_type, props) {
            return Err(err);
        }
        if let Some((message, suggestions)) = layer_property_problem(props) {
            let suggested_fix = property_rename_fix(props, &suggestions);
            return Err(unknown_properties_error(
                raw_idx,
                &op_type,
                message,
                suggestions,
                suggested_fix,
            ));
        }
    }

    // Fields the op does not have would be dropped without a word: refuse them by name.
    if let Some((message, suggestions)) = op_field_problem(&op_type, &obj) {
        let suggested_fix = op_field_rename_fix(&op_type, &obj, &suggestions);
        return Err(TranslationError {
            index: raw_idx,
            op_type: Some(op_type.clone()),
            message,
            fix_hint: Some("Nothing was saved. Remove or rename the field.".to_string()),
            suggestions,
            example: None,
            suggested_fix,
        });
    }

    // Resolve layer references first (so we can infer `sceneId` from the layer when omitted).
    let mut inferred_scene: Option<String> = None;
    let lists: &[&str] = match op_type.as_str() {
        "duck_audio" => &["under"],
        "bend_time" => &["only", "keep"],
        _ => &[],
    };
    for list in lists {
        let given = match obj.get(*list) {
            Some(one) if one.is_string() => vec![one.clone()],
            Some(Value::Array(many)) => many.clone(),
            _ => continue,
        };
        let mut ids = Vec::with_capacity(given.len());
        for entry in given {
            let Some(raw) = entry.as_str() else {
                ids.push(entry);
                continue;
            };
            let id = resolver
                .resolve(raw, RefKind::Layer)
                .map_err(|e| TranslationError {
                    index: raw_idx,
                    op_type: Some(op_type.clone()),
                    message: e.message,
                    fix_hint: Some(
                        "Run `inspect` or `status` to see layer short codes (L1, L2).".to_string(),
                    ),
                    suggestions: e.suggestions,
                    example: None,
                    suggested_fix: None,
                })?;
            ids.push(Value::String(id));
        }
        obj.insert((*list).into(), Value::Array(ids));
    }
    for field in [
        "layerId",
        "referenceId",
        "parentId",
        "maskLayerId",
        "speechId",
        "toId",
        "duckId",
    ] {
        if let Some(raw_ref) = obj.get(field).and_then(Value::as_str).map(String::from) {
            let resolved = resolver.resolve(&raw_ref, RefKind::Layer).map_err(|e| {
                let suggested_fix = if field == "layerId" {
                    e.meant().map(|s| json!({ "layer": s }))
                } else {
                    e.meant().map(|s| json!({ field: s }))
                };
                TranslationError {
                    index: raw_idx,
                    op_type: Some(op_type.clone()),
                    message: e.message,
                    fix_hint: if e.suggestions.is_empty() {
                        Some(
                            "Run `inspect` or `status` to see layer short codes (L1, L2)."
                                .to_string(),
                        )
                    } else {
                        Some(format!("Use one of: {}", e.suggestions.join(", ")))
                    },
                    suggestions: e.suggestions,
                    example: None,
                    suggested_fix,
                }
            })?;
            if inferred_scene.is_none() {
                inferred_scene = resolver.scene_of_layer(&resolved).map(String::from);
            }
            obj.insert(field.to_string(), Value::String(resolved));
        }
    }

    // Resolve the layers a program reads: `inputs` on the op, or inside `properties`.
    if op_type.ends_with("_animation") {
        resolve_inputs(&mut obj, resolver)
            .and_then(|()| match obj.get_mut("properties") {
                Some(Value::Object(props)) => resolve_inputs(props, resolver),
                _ => Ok(()),
            })
            .map_err(|(message, suggestions)| {
                inputs_error(raw_idx, &op_type, message, suggestions)
            })?;
    }

    // A parent, a component's scene and a sequence's scenes may be given by name too. One that
    // is not there is left as written: the engine says what it needs.
    if let Some(Value::Object(props)) = obj.get_mut("properties") {
        resolve_known(props.get_mut("parentId"), RefKind::Layer, resolver);
    }
    if op_type != "create_component_from_layers" {
        resolve_known(obj.get_mut("componentSceneId"), RefKind::Scene, resolver);
    }
    if op_type == "add_sequence"
        && let Some(Value::Array(scenes)) = obj.get_mut("scenes")
    {
        for scene in scenes {
            resolve_known(Some(scene), RefKind::Scene, resolver);
        }
    }

    // Resolve `layerIds` arrays.
    if let Some(arr) = obj.get("layerIds").and_then(Value::as_array).cloned() {
        let mut resolved_ids = Vec::with_capacity(arr.len());
        for item in arr {
            let raw_ref = item.as_str().ok_or_else(|| TranslationError {
                index: raw_idx,
                op_type: Some(op_type.clone()),
                message: "layerIds entries must be layer IDs, names, or short codes.".to_string(),
                fix_hint: Some("Pass strings such as [\"L1\", \"L2\"].".to_string()),
                suggestions: Vec::new(),
                example: None,
                suggested_fix: None,
            })?;
            let resolved =
                resolver
                    .resolve(raw_ref, RefKind::Layer)
                    .map_err(|e| TranslationError {
                        index: raw_idx,
                        op_type: Some(op_type.clone()),
                        message: e.message,
                        fix_hint: Some("Check layer IDs with `status` or `inspect`.".to_string()),
                        suggestions: e.suggestions,
                        example: None,
                        suggested_fix: None,
                    })?;
            if inferred_scene.is_none() {
                inferred_scene = resolver.scene_of_layer(&resolved).map(String::from);
            }
            resolved_ids.push(Value::String(resolved));
        }
        obj.insert("layerIds".to_string(), Value::Array(resolved_ids));
    }

    // Resolve `animationId` references and infer owner scene/layer if omitted.
    if let Some(raw_ref) = obj
        .get("animationId")
        .and_then(Value::as_str)
        .map(String::from)
    {
        let resolved = resolver
            .resolve_animation(&raw_ref, obj.get("layerId").and_then(Value::as_str))
            .map_err(|e| {
                let suggested_fix = e.meant().map(|s| json!({ "animation": s }));
                TranslationError {
                    index: raw_idx,
                    op_type: Some(op_type.clone()),
                    message: e.message,
                    fix_hint: Some(
                        "Use short code A1 or layer.kind like \"title.in\".".to_string(),
                    ),
                    suggestions: e.suggestions,
                    example: None,
                    suggested_fix,
                }
            })?;
        if let Some((sid, lid)) = resolver.owner_of_animation(&resolved) {
            if inferred_scene.is_none() {
                inferred_scene = Some(sid.to_string());
            }
            if !obj.contains_key("layerId")
                && let Some(layer_id) = lid
            {
                obj.insert("layerId".to_string(), Value::String(layer_id.to_string()));
            }
        }
        obj.insert("animationId".to_string(), Value::String(resolved));
    }

    if op_type == "update_animation" || op_type == "update_animations" {
        let changed = obj.get("animationId").into_iter().chain(
            obj.get("animationIds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        );
        let of_effect = changed
            .map(|id| id.as_str().or_else(|| id["animationId"].as_str()))
            .all(|id| id.is_some_and(|id| resolver.is_effect(id)));
        name_changed_values(&mut obj, of_effect, fixes);
    }

    // Resolve `sceneId` (or fill default scene for scene-scoped ops).
    if let Some(raw_scene) = obj.get("sceneId").and_then(Value::as_str).map(String::from) {
        let resolved = resolver.resolve(&raw_scene, RefKind::Scene).map_err(|e| {
            let suggested_fix = e.meant().map(|s| json!({ "scene": s }));
            TranslationError {
                index: raw_idx,
                op_type: Some(op_type.clone()),
                message: e.message,
                fix_hint: Some("Pass scene short code like \"s1\".".to_string()),
                suggestions: e.suggestions,
                example: None,
                suggested_fix,
            }
        })?;
        obj.insert("sceneId".to_string(), Value::String(resolved));
    } else if !NO_SCENE_OPS.contains(&op_type.as_str()) {
        let fallback = inferred_scene
            .or_else(|| {
                if !default_scene_id.is_empty() {
                    Some(default_scene_id.to_string())
                } else {
                    crate::scene_ops::default_scene(doc).map(|s| s.id.clone())
                }
            })
            .ok_or_else(|| TranslationError {
                index: raw_idx,
                op_type: Some(op_type.clone()),
                message: "No scene available for this operation.".to_string(),
                fix_hint: Some("Create a scene first with add_scene.".to_string()),
                suggestions: Vec::new(),
                example: None,
                suggested_fix: None,
            })?;
        obj.insert("sceneId".to_string(), Value::String(fallback));
    }

    // place, align, snap, distribute, stack and fit: their fields, and within/into as a slot or a layer.
    if crate::layout_ops::is_layout_op(&op_type) {
        crate::layout_ops::prepare(&mut obj, resolver).map_err(|message| TranslationError {
            index: raw_idx,
            op_type: Some(op_type.clone()),
            message,
            fix_hint: Some(format!(
                "library {{\"topic\":\"op\",\"name\":\"{op_type}\"}} gives its fields."
            )),
            suggestions: Vec::new(),
            example: None,
            suggested_fix: None,
        })?;
    }

    // Fix animation payload on `add_animation` / `update_animation`.
    if op_type == "add_animation" {
        let akind = shape_animation_fields(&mut obj, fixes).map_err(|(message, suggestions)| {
            let suggested_fix = if obj.contains_key("preset") {
                suggestions.first().map(|s| json!({ "preset": s }))
            } else if obj.contains_key("effect") {
                suggestions.first().map(|s| json!({ "effect": s }))
            } else {
                None
            };
            TranslationError {
                index: raw_idx,
                op_type: Some(op_type.clone()),
                message,
                fix_hint: None,
                suggestions,
                example: None,
                suggested_fix,
            }
        })?;
        let sid = obj
            .get("sceneId")
            .and_then(Value::as_str)
            .unwrap_or(default_scene_id)
            .to_string();
        let lid = obj.get("layerId").and_then(Value::as_str).map(String::from);
        name_program(&mut obj, resolver, &sid, lid.as_deref());
        let (aid, aname, aeffect) = declared_animation(&obj);
        if !aid.is_empty() {
            resolver.declare_animation(aid, sid, lid, akind, aname, aeffect);
        }
    }

    // Track batch creations, renames, and removals inside `resolver`.
    match op_type.as_str() {
        "add_scene" => {
            let props = obj
                .entry("properties".to_string())
                .or_insert_with(|| json!({}));
            if let Some(p) = props.as_object_mut() {
                let id = p
                    .entry("id".to_string())
                    .or_insert_with(|| {
                        Value::String(format!("scene-{}", &Uuid::new_v4().to_string()[..8]))
                    })
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                let name = p
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Scene")
                    .to_string();
                resolver.declare_scene(id, name);
            }
        }
        "add_layer" => {
            let sid = obj
                .get("sceneId")
                .and_then(Value::as_str)
                .unwrap_or(default_scene_id)
                .to_string();
            let (lid, lname) = obj
                .get("properties")
                .and_then(Value::as_object)
                .map(|p| {
                    (
                        p.get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        p.get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("Layer")
                            .to_string(),
                    )
                })
                .unwrap_or_default();
            if !lid.is_empty() {
                resolver.declare_layer(lid.clone(), sid.clone(), lname);
                let group = obj.get("properties").and_then(|p| p["parentId"].as_str());
                resolver.put_in_group(&lid, group);
            }
            if let Some(kind) = obj.get("layerType").and_then(Value::as_str) {
                cutouts.added(&lid, kind);
                if let Some(kind) = LayerType::from_str_name(kind) {
                    resolver.set_kind(&lid, kind);
                }
            }
            out_ops.push(Value::Object(obj));
            // Emit any inline `animations: [...]` as follow-up `add_animation` ops.
            for raw_anim in trailing_animations {
                if let Value::Object(mut anim_map) = raw_anim {
                    resolve_inputs(&mut anim_map, resolver).map_err(|(message, suggestions)| {
                        inputs_error(raw_idx, &op_type, message, suggestions)
                    })?;
                    let akind = shape_animation_fields(&mut anim_map, fixes).map_err(
                        |(message, suggestions)| TranslationError {
                            index: raw_idx,
                            op_type: Some(op_type.clone()),
                            message,
                            fix_hint: None,
                            suggestions,
                            example: None,
                            suggested_fix: None,
                        },
                    )?;
                    name_program(&mut anim_map, resolver, &sid, Some(&lid));
                    let (aid, aname, aeffect) = declared_animation(&anim_map);
                    if !aid.is_empty() {
                        resolver.declare_animation(
                            aid,
                            sid.clone(),
                            Some(lid.clone()),
                            akind,
                            aname,
                            aeffect,
                        );
                    }
                    anim_map.insert("type".to_string(), json!("add_animation"));
                    anim_map.insert("sceneId".to_string(), json!(sid));
                    anim_map.insert("layerId".to_string(), json!(lid));
                    out_ops.push(Value::Object(anim_map));
                }
            }
            return Ok(out_ops);
        }
        "group_layers"
        | "create_mask"
        | "insert_component"
        | "create_component_from_layers"
        | "add_sequence" => declare_made(&op_type, &mut obj, resolver, default_scene_id),
        "update_layer" => {
            if let (Some(lid), Some(new_name)) = (
                obj.get("layerId").and_then(Value::as_str),
                obj.get("properties")
                    .and_then(|p| p.get("name"))
                    .and_then(Value::as_str),
            ) {
                resolver.rename(RefKind::Layer, lid, new_name);
            }
            if let (Some(lid), Some(group)) = (
                obj.get("layerId").and_then(Value::as_str),
                obj.get("properties").and_then(|p| p.get("parentId")),
            ) {
                resolver.put_in_group(lid, group.as_str());
            }
        }
        "update_scene" => {
            if let (Some(sid), Some(new_name)) = (
                obj.get("sceneId").and_then(Value::as_str),
                obj.get("properties")
                    .and_then(|p| p.get("name"))
                    .and_then(Value::as_str),
            ) {
                resolver.rename(RefKind::Scene, sid, new_name);
            }
        }
        "delete_layer" => {
            if let Some(lid) = obj.get("layerId").and_then(Value::as_str) {
                resolver.mark_removed(RefKind::Layer, lid);
            }
        }
        "delete_scene" => {
            if let Some(sid) = obj.get("sceneId").and_then(Value::as_str) {
                resolver.mark_removed(RefKind::Scene, sid);
            }
        }
        "delete_animation" => {
            if let Some(aid) = obj.get("animationId").and_then(Value::as_str) {
                resolver.mark_removed(RefKind::Animation, aid);
            }
        }
        _ => {
            let _ = is_block_op(&op_type);
        }
    }

    out_ops.push(Value::Object(obj));
    Ok(out_ops)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Shaped = (Map<String, Value>, Result<String, (String, Vec<String>)>);

    fn shaped(fields: Value) -> Shaped {
        let mut obj = fields.as_object().cloned().expect("an object");
        let kind = shape_animation_fields(&mut obj, &mut Vec::new());
        (obj, kind)
    }

    #[test]
    fn named_presets_and_effects_are_left_for_the_engine_to_build() {
        let (op, kind) = shaped(json!({ "preset": "slide-out", "start": "0.5s" }));
        assert_eq!(kind.as_deref(), Ok("out"));
        assert_eq!(op["preset"], "preset-slide");
        assert_eq!(op["mode"], "out");
        assert_eq!(op["start"], 0.5);
        assert!(!op.contains_key("animation"));

        let (op, kind) = shaped(json!({ "effect": "glow", "to": { "intensity": 2 } }));
        assert_eq!(kind.as_deref(), Ok("effect"));
        assert_eq!(op["parameters"]["intensity"], 2);
        assert!(!op.contains_key("duration"), "the engine picks the length");

        let (op, kind) = shaped(json!({ "preset": "move", "to": { "x": 10 } }));
        assert_eq!(kind.as_deref(), Ok("custom"));
        assert_eq!(op["animation"]["to"]["x"], 10);

        // A kind of animation given as an effect is that animation, when its values are there.
        let (op, kind) = shaped(json!({ "effect": "custom", "to": { "x": 10 }, "start": 1 }));
        assert_eq!(kind.as_deref(), Ok("custom"));
        assert_eq!(op["animation"]["to"]["x"], 10);
        assert!(!op.contains_key("effect"));
        let (op, kind) = shaped(json!({ "effect": "change_text", "text": "Two", "start": 1 }));
        assert_eq!(kind.as_deref(), Ok("change-text"));
        assert_eq!(op["animation"]["text"], "Two");
        let (op, fixes) = shaped(json!({ "preset": "count-up", "to": 50 }));
        assert_eq!(op["animation"]["kind"], json!("counter"), "{fixes:?}");
        let (op, _) = shaped(json!({ "effect": "counter", "to": 50 }));
        let made = serde_json::from_value::<kino_schema::Animation>(op["animation"].clone());
        assert!(matches!(made, Ok(kino_schema::Animation::Counter(c)) if c.duration == 1.0));
        let (said, near) = shaped(json!({ "effect": "custom" })).1.unwrap_err();
        assert!(said.contains("animation:{kind:\"custom\""), "{said}");
        assert!(near.is_empty());

        let (_, refused) = shaped(json!({ "preset": "slidee-up" }));
        assert!(refused.unwrap_err().1.contains(&"slide-up".to_string()));
    }

    #[test]
    fn everyday_names_reach_the_fields_that_move_a_layer() {
        // `scale` was saved in from and to and never moved anything.
        let (op, _) = shaped(json!({
            "kind": "custom", "from": { "scale": 1, "rotate": 0 }, "to": { "scale": 0.07, "rotate": 90 }
        }));
        assert_eq!(
            op["animation"]["to"],
            json!({ "scaleX": 0.07, "scaleY": 0.07, "rotation": 90 })
        );
        assert_eq!(op["animation"]["from"]["scaleX"], 1);
        let (op, _) = shaped(json!({ "keys": [
            { "t": 0, "value": { "scale": 1 } }, { "t": 0.5, "value": { "scale": [2, 1] } },
            { "t": 1, "value": { "scale": 1 } },
        ] }));
        assert_eq!(
            op["animation"]["keys"][1]["value"],
            json!({ "scaleX": 2, "scaleY": 1 })
        );
        let mut props = json!({ "scale": 1.5 })
            .as_object()
            .cloned()
            .expect("fields");
        fix_layer_properties(&mut props, &mut Vec::new());
        assert_eq!(
            Value::Object(props),
            json!({ "scaleX": 1.5, "scaleY": 1.5 })
        );

        // update_animation takes the fields on the op itself, or in animation {id, ...}.
        for op in [
            json!({ "type": "update_animation", "layerId": "l", "animationId": "a", "at": "1.5s", "to": { "scale": 2 } }),
            json!({ "type": "update_animation", "layerId": "l", "animation": { "id": "a", "start": 1.5, "to": { "scale": 2 } } }),
        ] {
            let mut op = op.as_object().cloned().expect("an op");
            gather_animation_changes(&mut op, &mut Vec::new());
            let mut program = op.clone();
            name_changed_values(&mut op, false, &mut Vec::new());
            assert_eq!(op["animationId"], "a");
            assert_eq!(
                op["properties"],
                json!({ "start": 1.5, "to": { "scaleX": 2, "scaleY": 2 } })
            );
            // A program's own setting named `scale` keeps its name.
            name_changed_values(&mut program, true, &mut Vec::new());
            assert_eq!(
                program["properties"],
                json!({ "start": 1.5, "parameters": { "scale": 2 } })
            );
        }
    }

    #[test]
    fn reorder_layer_places_layers_above_or_below_a_named_one() {
        let placed = |op: Value| {
            let mut op = op.as_object().cloned().expect("an op");
            place_by_layer(&mut op);
            Value::Object(op)
        };
        assert_eq!(
            placed(json!({ "type": "reorder_layer", "layer": "card", "above": "photo" })),
            json!({ "type": "move_layers", "layerIds": ["card"], "position": "above", "referenceId": "photo" })
        );
        assert_eq!(
            placed(json!({ "type": "reorder_layer", "layers": ["a", "b"], "below": "photo" })),
            json!({ "type": "move_layers", "layerIds": ["a", "b"], "position": "below", "referenceId": "photo" })
        );
        let front = json!({ "type": "reorder_layer", "layers": ["a", "b"], "to": "front" });
        assert_eq!(placed(front.clone()), front);
    }

    #[test]
    fn translate_operations_all_collects_batch_errors_and_suggested_fixes() {
        let mut doc = kino_schema::create_document();
        let mut scene = kino_schema::create_scene_with_id("s1");
        let mut title = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "l1");
        title.name = "Title".to_string();
        scene.layers.push(title);
        doc.scenes.push(scene);

        let codes = crate::refs::assign_codes(&Default::default(), &doc, &Default::default());
        let mut resolver = RefResolver::new(&doc, &codes);
        let raw_ops = vec![
            json!({ "op": "update_layer", "layer": "L1", "properties": { "fontSise": 48 } }),
            json!({ "op": "update_layer", "layer": "L1", "properties": { "opacity": 0.8 } }),
            json!({ "op": "add_layerr", "layerType": "text", "text": "Hi" }),
        ];

        let errs = translate_operations_all(&doc, &mut resolver, "s1", &raw_ops)
            .expect_err("should collect both errors");
        assert_eq!(errs.len(), 2, "{errs:?}");
        assert_eq!(errs[0].index, 0);
        assert_eq!(
            errs[0].suggested_fix,
            Some(json!({ "properties": { "fontSise": null, "fontSize": 48 } }))
        );
        assert_eq!(errs[1].index, 2);
        assert_eq!(errs[1].suggested_fix, Some(json!({ "op": "add_layer" })));

        // Round-trip the actual suggested_fix patches returned by translate_operations_all.
        let mut fixed_ops = raw_ops.clone();
        for err in &errs {
            let patch = err
                .suggested_fix
                .as_ref()
                .and_then(Value::as_object)
                .expect("expected object suggested_fix");
            let op_obj = fixed_ops[err.index].as_object_mut().expect("op object");
            for (k, v) in patch {
                if k == "properties"
                    && let Some(pp) = v.as_object()
                    && let Some(ep) = op_obj.get_mut("properties").and_then(Value::as_object_mut)
                {
                    for (pk, pv) in pp {
                        if pv.is_null() {
                            ep.remove(pk);
                        } else {
                            ep.insert(pk.clone(), pv.clone());
                        }
                    }
                } else {
                    op_obj.insert(k.clone(), v.clone());
                }
            }
        }
        let mut rt_resolver = RefResolver::new(&doc, &codes);
        assert!(translate_operations_all(&doc, &mut rt_resolver, "s1", &fixed_ops).is_ok());

        // Empty ops returns Ok(empty).
        let mut empty_resolver = RefResolver::new(&doc, &codes);
        let empty = translate_operations_all(&doc, &mut empty_resolver, "s1", &[])
            .expect("empty ops should succeed");
        assert!(empty.operations.is_empty());

        // Non-object op, missing op and update_layer+animations must NOT emit destructive or dummy
        // suggested_fix patches.
        let bad_ops = vec![
            json!("not an object"),
            json!({ "layerType": "text", "text": "NoOp" }),
            json!({ "op": "update_layer", "layer": "L1", "properties": { "opacity": 0.5 }, "animations": [] }),
        ];
        let mut bad_resolver = RefResolver::new(&doc, &codes);
        let bad_errs = translate_operations_all(&doc, &mut bad_resolver, "s1", &bad_ops)
            .expect_err("all three ops should be refused");
        assert_eq!(bad_errs.len(), 3, "{bad_errs:?}");
        for err in &bad_errs {
            assert_eq!(err.suggested_fix, None, "unexpected suggested_fix: {err:?}");
        }
        // Cascading batch check: referencing a layer created by an earlier valid op in the same
        // batch must succeed without emitting a bogus error.
        let cascade_ops = vec![
            json!({ "op": "add_layer", "id": "new_card", "layerType": "rectangle" }),
            json!({ "op": "update_layer", "type": "custom", "layer": "new_card", "properties": { "opacity": 0.5 } }),
        ];
        let mut cas_resolver = RefResolver::new(&doc, &codes);
        assert!(
            translate_operations_all(&doc, &mut cas_resolver, "s1", &cascade_ops).is_ok(),
            "later op referencing layer created earlier in batch must succeed"
        );

        // A camera's angles go into its camera:{} wherever they are written, and a layer an earlier
        // op failed to make is not answered with the name of another one.
        let mut song = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "l2");
        song.name = "Song".to_string();
        let mut with_song = doc.clone();
        with_song.scenes[0].layers.insert(0, song);
        let codes = crate::refs::assign_codes(&Default::default(), &with_song, &Default::default());
        let run = |ops: Vec<Value>| {
            let mut resolver = RefResolver::new(&with_song, &codes);
            translate_operations_all(&with_song, &mut resolver, "s1", &ops)
        };
        let cameras = run(vec![
            json!({ "op": "add_layer", "layerType": "camera", "name": "Cam", "panDeg": 20, "camera": { "fovDeg": 50 } }),
            json!({ "op": "add_layer", "id": "low", "properties": { "tiltDeg": -8 } }),
            json!({ "op": "update_layer", "layer": "Cam", "tilt": 5 }),
            json!({ "op": "update_layers", "layers": ["Cam", "low"], "properties": { "rollDeg": 2 } }),
        ])
        .expect("a camera's own fields");
        let lens = |i: usize| &cameras.operations[i]["properties"]["camera"];
        assert_eq!(lens(0), &json!({ "panDeg": 20, "fovDeg": 50 }));
        assert_eq!(lens(1), &json!({ "tiltDeg": -8 }));
        assert_eq!(lens(2), &json!({ "tiltDeg": 5 }));
        assert_eq!(lens(3), &json!({ "rollDeg": 2 }));
        assert_eq!(cameras.operations[1]["layerType"], json!("camera"));

        let wrong = run(vec![
            json!({ "op": "add_layer", "layerType": "image", "name": "globe", "src": "a.png", "panDeg": 20 }),
            json!({ "op": "add_animation", "layer": "globe", "animation": { "kind": "in", "preset": "fade" } }),
            json!({ "op": "update_layer", "layer": "Titel", "opacity": 0.5 }),
            json!({ "op": "fly_to", "layer": "moon", "duration": 1 }),
        ])
        .expect_err("three of them are wrong");
        let said: Vec<_> = wrong
            .iter()
            .map(|e| (e.index, e.message.as_str()))
            .collect();
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(
            said[0].1.contains("panDeg belongs in camera:{}"),
            "{said:?}"
        );
        assert_eq!(wrong[0].suggested_fix, None);
        assert_eq!(wrong[1].suggested_fix, Some(json!({ "layer": "Title" })));
        // Nothing is like it: what is there and has a picture, never the song as a guess.
        assert!(said[2].1.contains("Title (L"), "{said:?}");
        assert!(
            !said[2].1.contains("Did you mean") && !said[2].1.contains("Song"),
            "{said:?}"
        );

        // Timing fields must never auto-rewrite to `animations` or `id`.
        let mut timing_props = Map::new();
        timing_props.insert("start".into(), json!(0));
        assert_eq!(
            property_rename_fix(&timing_props, &["animations".to_string()]),
            None
        );
        assert_eq!(
            property_rename_fix(&timing_props, &["scale".to_string()]),
            None
        );
        let mut other_props = Map::new();
        other_props.insert("opac".into(), json!(0.5));
        assert_eq!(
            property_rename_fix(&other_props, &["animations".to_string()]),
            None
        );

        // A move's own name is the move op.
        let ramp = json!({ "op": "velocity", "layer": "L1", "at": 0, "speeds": [3, 0.3], "times": [0, 1] });
        let mut move_resolver = RefResolver::new(&doc, &codes);
        let ramp = translate_operations_all(&doc, &mut move_resolver, "s1", &[ramp]);
        let ramp = &ramp.expect("a move").operations[0];
        assert_eq!(
            (&ramp["type"], &ramp["name"]),
            (&json!("move"), &json!("velocity"))
        );

        // A field is renamed only to one that means the same: never a duration to a rotation.
        let ratio = json!({ "op": "add_layer", "layerType": "text", "text": "Hi", "ratio": 4.4 });
        let mut far_resolver = RefResolver::new(&doc, &codes);
        let far = translate_operations_all(&doc, &mut far_resolver, "s1", &[ratio])
            .expect_err("not a field");
        assert_eq!(far[0].suggested_fix, Some(json!({ "ratio": null })));
        assert!(rename_patch("duration".into(), "rotation", json!(4.4)).is_none());
        assert!(!looks_like("durations", "rotation"));

        // A layer that is there takes the same words, kept for when the layer is at hand.
        let mut late_resolver = RefResolver::new(&doc, &codes);
        let late = json!({ "op": "update_layer", "layer": "L1", "start": 6.4, "duration": 4.4 });
        let late = translate_operations_all(&doc, &mut late_resolver, "s1", &[late])
            .expect("times on a layer that is there");
        assert_eq!(
            late.operations[0]["onScreen"],
            json!({ "start": 6.4, "duration": 4.4 })
        );
        assert_eq!(late.operations[0]["properties"], json!({}));

        // A new layer's time on screen becomes a show and a hide step.
        let mut at_resolver = RefResolver::new(&doc, &codes);
        let timed = translate_operations_all(
            &doc,
            &mut at_resolver,
            "s1",
            &[json!({ "op": "add_layer", "layerType": "text", "text": "Hi", "at": 1, "end": "3s" })],
        )
        .expect("a layer with its times");
        let kinds: Vec<&str> = timed.operations[1..]
            .iter()
            .filter_map(|op| op["animation"]["kind"].as_str())
            .collect();
        assert_eq!(kinds, ["show", "hide"], "{:?}", timed.operations);

        // The same fix on many layers is one line with its count.
        let mut clip_resolver = RefResolver::new(&doc, &codes);
        let clip = json!({ "op": "add_layer", "layerType": "video", "src": "/api/media/a.mp4",
            "start": 1, "duration": 2 });
        let clips = [clip.clone(), clip.clone(), clip];
        let many = translate_operations_all(&doc, &mut clip_resolver, "s1", &clips)
            .expect("clips with their times");
        assert_eq!(
            many.fixes,
            [
                "start, duration -> mediaStart, mediaDuration (3 times)",
                "src -> properties.src (3 times)"
            ]
        );
    }

    #[test]
    fn bold_italic_aliases_translate_and_property_rename_checks_type() {
        let doc = kino_schema::create_document();
        let codes = kino_store::AgentCodes::default();
        let mut resolver = RefResolver::new(&doc, &codes);
        let res = translate_operations_all(
            &doc,
            &mut resolver,
            "s1",
            &[json!({
                "op": "add_layer",
                "layerType": "text",
                "text": "Hi",
                "bold": true,
                "italic": true
            })],
        )
        .expect("bold and italic aliases should translate");
        let props = res.operations[0]["properties"].as_object().expect("props");
        assert_eq!(props.get("fontWeight"), Some(&json!(700)));
        assert_eq!(props.get("fontStyle"), Some(&json!("italic")));
        assert!(!props.contains_key("bold"));
        assert!(!props.contains_key("italic"));

        let mut false_resolver = RefResolver::new(&doc, &codes);
        let false_res = translate_operations_all(
            &doc,
            &mut false_resolver,
            "s1",
            &[json!({
                "op": "add_layer",
                "layerType": "text",
                "text": "Regular",
                "bold": false,
                "italic": false
            })],
        )
        .expect("bold:false and italic:false should translate");
        let fprops = false_res.operations[0]["properties"]
            .as_object()
            .expect("props");
        assert_eq!(fprops.get("fontWeight"), Some(&json!(400)));
        assert_eq!(fprops.get("fontStyle"), Some(&json!("normal")));

        // An unknown boolean property must never suggest a rename patch into string/enum `role`.
        let mut bool_props = Map::new();
        bool_props.insert("bol".into(), json!(true));
        assert_eq!(
            property_rename_fix(&bool_props, &["role".to_string()]),
            None
        );
        // Nor into a real boolean whose name is nothing like the word that was sent.
        let visible = ["visible".to_string()];
        assert_eq!(property_rename_fix(&bool_props, &visible), None);
        let mut near_props = Map::new();
        near_props.insert("visble".into(), json!(true));
        assert_eq!(
            property_rename_fix(&near_props, &visible),
            Some(json!({ "properties": { "visble": null, "visible": true } }))
        );

        // Non-boolean bold/italic must be refused cleanly, never left dead or suggested as rename target.
        let mut non_bool_resolver = RefResolver::new(&doc, &codes);
        let nb_err = translate_operations_all(
            &doc,
            &mut non_bool_resolver,
            "s1",
            &[json!({
                "op": "add_layer",
                "layerType": "text",
                "text": "Hi",
                "bold": "true"
            })],
        )
        .expect_err("non-boolean bold must be rejected");
        assert!(
            nb_err[0].message.contains("bold must be true or false"),
            "{}",
            nb_err[0].message
        );
        assert_eq!(nb_err[0].suggested_fix, None);

        let mut str_props = Map::new();
        str_props.insert("blod".into(), json!("hi"));
        assert_eq!(property_rename_fix(&str_props, &["bold".to_string()]), None);
        assert_eq!(
            property_rename_fix(&str_props, &["italic".to_string()]),
            None
        );
    }
}
