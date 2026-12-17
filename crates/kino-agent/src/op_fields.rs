//! The fields an edit may carry, so one kino does not know is refused by name instead of being
//! dropped without a word (`properties:{startTime:3}` once did nothing and said nothing).
//! Port of `LAYER_PROPERTY_NAMES` in `backend/agent/translate-checks.mjs` and of the op field
//! sheets behind `backend/agent/unknown-fields.mjs`.

use serde_json::{Map, Value};

use crate::refs::closest;

/// Every field a layer has (`kino_schema::Layer`, camelCase), plus the stroke trim, repeater and
/// shape modifier fields a layer keeps beside them, and the `doodle` and `poses` shorthands.
pub const LAYER_PROPERTY_NAMES: &[&str] = &[
    "id",
    "name",
    "type",
    "parentId",
    "x",
    "y",
    "width",
    "height",
    "rotation",
    "scaleX",
    "scaleY",
    "skewX",
    "skewY",
    "anchor",
    "rotateX",
    "rotateY",
    "perspective",
    "opacity",
    "fill",
    "fillEnabled",
    "stroke",
    "strokeWidth",
    "strokeAlign",
    "radius",
    "cornerRadii",
    "inactiveBoxStyles",
    "donut",
    "sweep",
    "startAngle",
    "spikes",
    "starThickness",
    "visible",
    "locked",
    "lockAspect",
    "blur",
    "backgroundBlur",
    "glass",
    "blendMode",
    "isMask",
    "isMaskGroup",
    "maskInvert",
    "maskMode",
    "clipContent",
    "aboveLetterbox",
    "shadow",
    "shadows",
    "strokes",
    "text",
    "textStyleRanges",
    "fontFamily",
    "fontSource",
    "fontSize",
    "fontWeight",
    "fontStyle",
    "lineHeight",
    "letterSpacing",
    "textAlign",
    "verticalAlign",
    "textResize",
    "textCase",
    "kerning",
    "ligatures",
    "tabularNumbers",
    "jitter",
    "textLoop",
    "axes",
    "material",
    "path",
    "fillRule",
    "convertedFrom",
    "pathBounds",
    "src",
    "mediaStart",
    "mediaDuration",
    "mediaOffset",
    "mediaFreeze",
    "mediaSourceDuration",
    "volume",
    "voiceCleanup",
    "voiceLevel",
    "voiceLift",
    "voiceShift",
    "lowpass",
    "highpass",
    "morphIn",
    "mediaSpeed",
    "mediaReverse",
    "mediaFrameRate",
    "frameRate",
    "mediaInterpolation",
    "mediaPitch",
    "mediaMotionBlur",
    "log",
    "uiZoom",
    "playbackWindows",
    "animations",
    "componentSceneId",
    "componentStart",
    "componentVisibility",
    "componentBackgroundEnabled",
    "componentOverrides",
    "script",
    "inputs",
    "values",
    "pin",
    "recording",
    "role",
    "perpetual",
    "allowOverlap",
    "recipe",
    "move",
    // Stroke trim and dash.
    "strokeStart",
    "strokeEnd",
    "strokeOffset",
    "dash",
    "dashOffset",
    // Repeater.
    "repeatCopies",
    "repeatX",
    "repeatY",
    "repeatRotation",
    "repeatScale",
    "repeatAnchorX",
    "repeatAnchorY",
    "repeatStartOpacity",
    "repeatEndOpacity",
    // Shape modifiers.
    "roundCorners",
    "bloatAmount",
    "twistAngle",
    "twistX",
    "twistY",
    "zigzagSize",
    "zigzagCount",
    "offsetAmount",
    "roughenSize",
    "roughenDetail",
    "roughenSeed",
    "roughenBoil",
    "roughenAngle",
    "penSize",
    "penThinning",
    "penTaperStart",
    "penTaperEnd",
    "penJitter",
    "penBoil",
    "penSeed",
    "hatchGap",
    "hatchAngle",
    "hatchSize",
    "zigzagPoints",
    "offsetJoin",
    "roughenStyle",
    "penOrder",
    "fillStyle",
    // Shorthands the engine draws when the edit applies.
    "doodle",
    "poses",
    "reveal",
    "effectPreset",
];

/// Words for showing and hiding a layer that are not its field (that is `visible`).
const HIDING_WORDS: &[&str] = &[
    "hidden",
    "hide",
    "show",
    "shown",
    "enabled",
    "enable",
    "disabled",
    "disable",
    "display",
    "isvisible",
    "ishidden",
    "active",
    "on",
    "off",
];

/// Words for when a layer starts or ends, which is not a field either.
const TIMING_WORDS: &[&str] = &[
    "start",
    "starttime",
    "end",
    "endtime",
    "in",
    "out",
    "duration",
];

/// Shorthands the JavaScript engine drew that this app does not: named, so the refusal says so.
const NOT_HERE_YET: &[(&str, &str)] = &[
    (
        "splatter",
        "splatter is not a layer property in this app yet: use the splatter op ({op:\"splatter\", ...}).",
    ),
    (
        "generate",
        "generate is not in this app yet: use the splatter op, or layerType rectangle, ellipse, star or path.",
    ),
];

/// Ops that need analysis or a model the native app does not have. They are refused in plain
/// words instead of being called unknown (or, worse, faked).
const NOT_IN_APP: &[(&str, &str)] = &[
    ("isolate_voice", "separating a voice from music and noise"),
    (
        "match_color",
        "reading the colors of a reference to grade footage",
    ),
    ("cut_out", "finding and cutting out a subject from footage"),
    ("stabilize", "steadying shaky footage"),
    ("track", "following a point through footage"),
    ("pin", "pinning a layer to a tracked point"),
];

/// The plain refusal for an op this app cannot do yet, or `None` when it is not one of them.
pub fn not_in_app_message(op_type: &str) -> Option<String> {
    let (_, what) = NOT_IN_APP.iter().find(|(name, _)| *name == op_type)?;
    Some(format!(
        "{op_type} is not in this app yet: it needs {what}, which the native app cannot do. Nothing was changed and nothing was made up in its place."
    ))
}

/// The outline-glow text look (`engine/outlineGlow.js`): hollow letters with a lit outline and a
/// glow that spreads from it. `{outlineGlow: true | {stroke?, fill?, glow?, width?}}` becomes plain
/// fill, strokes and shadows, scaled for `font_size` (the props' own fontSize wins); fields given
/// beside it win. Defaults are the reference study's measured colors at a 175 px font.
pub fn expand_outline_glow(props: &mut Map<String, Value>, font_size: f64) -> Result<(), String> {
    const KEYS: [&str; 4] = ["stroke", "fill", "glow", "width"];
    let Some(look) = props.remove("outlineGlow") else {
        return Ok(());
    };
    let given = match look {
        Value::Null | Value::Bool(false) => return Ok(()),
        Value::Bool(true) => Map::new(),
        Value::Object(map) => map,
        _ => {
            return Err(
                "outlineGlow is true or {stroke?, fill?, glow?, width?}: colors are hex, width is pixels."
                    .into(),
            );
        }
    };
    let extra: Vec<&str> = given
        .keys()
        .map(String::as_str)
        .filter(|k| !KEYS.contains(k))
        .collect();
    if !extra.is_empty() {
        return Err(format!(
            "outlineGlow has no {}; it takes {}.",
            extra.join(", "),
            KEYS.join(", ")
        ));
    }
    let color = |key: &str, default: &str| -> Result<String, String> {
        match given.get(key) {
            None => Ok(default.to_string()),
            Some(Value::String(hex)) => Ok(hex.clone()),
            Some(_) => Err(format!(
                "outlineGlow {key} is a hex color such as \"#1F7A29\"."
            )),
        }
    };
    let size = props
        .get("fontSize")
        .and_then(Value::as_f64)
        .unwrap_or(font_size);
    let width = match given.get("width") {
        None => ((50.0 * size / 175.0).round() / 10.0).max(1.0),
        Some(w) => match w.as_f64() {
            Some(w) if w > 0.0 && w <= 200.0 => w,
            _ => return Err("outlineGlow width is pixels, above 0 and up to 200.".into()),
        },
    };
    let glow = color("glow", "#2BD43A")?;
    let look = [
        ("fill", Value::String(color("fill", "#0A1F0C")?)),
        (
            "strokes",
            serde_json::json!([{ "color": color("stroke", "#1F7A29")?, "width": width, "join": "round" }]),
        ),
        (
            "shadows",
            Value::Array(
                [(0.05, 0.5), (0.12, 0.2)]
                    .iter()
                    .map(|(blur, opacity)| {
                        serde_json::json!({ "color": glow, "x": 0, "y": 0, "blur": (size * blur).round().max(1.0), "opacity": opacity })
                    })
                    .collect(),
            ),
        ),
    ];
    for (key, value) in look {
        props.entry(key.to_string()).or_insert(value);
    }
    Ok(())
}

/// The names in `props` that are not layer fields.
pub fn unknown_layer_properties(props: &Map<String, Value>) -> Vec<String> {
    props
        .keys()
        .filter(|key| !LAYER_PROPERTY_NAMES.contains(&key.as_str()))
        .cloned()
        .collect()
}

/// The refusal for layer properties kino has no field for: the message and the closest real names.
pub fn layer_property_problem(props: &Map<String, Value>) -> Option<(String, Vec<String>)> {
    let unknown = unknown_layer_properties(props);
    let first = unknown.first()?;
    if let Some((_, words)) = NOT_HERE_YET.iter().find(|(name, _)| name == first) {
        return Some(((*words).to_string(), Vec::new()));
    }
    let names: Vec<String> = LAYER_PROPERTY_NAMES.iter().map(|n| n.to_string()).collect();
    let hiding = unknown
        .iter()
        .any(|key| HIDING_WORDS.contains(&key.to_ascii_lowercase().as_str()));
    let timing = TIMING_WORDS.contains(&first.to_ascii_lowercase().as_str());
    let suggestions = if hiding {
        vec!["visible".to_string()]
    } else if timing {
        vec!["animations".to_string()]
    } else {
        closest(first, &names, 3)
    };
    let quoted: Vec<String> = unknown.iter().map(|k| format!("\"{k}\"")).collect();
    let mut message = format!(
        "{} {} not {}",
        quoted.join(", "),
        if unknown.len() == 1 { "is" } else { "are" },
        if unknown.len() == 1 {
            "a layer property"
        } else {
            "layer properties"
        },
    );
    if suggestions.is_empty() {
        message.push('.');
    } else {
        message.push_str(&format!(". Did you mean {}?", suggestions.join(", ")));
    }
    if hiding {
        message.push_str(" To hide a layer (its animations cannot show it): {\"visible\":false}; true shows it again.");
    }
    if timing {
        message.push_str(" A layer has no start or end of its own: an entrance animation hides it until then, such as {op:\"add_animation\", layer, preset:\"preset-fade\", start:3, duration:0.4}, and an exit animation ends it.");
    }
    Some((message, suggestions))
}

/// Fields every op may carry, in the short and the long spelling.
const ALWAYS: &[&str] = &[
    "op",
    "type",
    "layer",
    "layerId",
    "layers",
    "layerIds",
    "scene",
    "sceneId",
    "parent",
    "parentId",
    "component",
    "componentSceneId",
    "animation",
    "animationId",
];

/// The fields of the ops whose field list was read from the engine (`kino_ops::apply`). An op
/// that is not listed is not checked here.
fn op_own_fields(op_type: &str) -> Option<&'static [&'static str]> {
    Some(match op_type {
        "rename_project" => &["name"],
        "update_project" => &["properties"],
        "delete_scene" | "delete_layer" | "remove_mask" | "ungroup_layer" => &[],
        "delete_animation" => &["pair"],
        "align_layers" => &["align"],
        "align" => &["to", "within"],
        "distribute" => &["axis", "within"],
        "stack" => &["direction", "gap", "slot", "align"],
        "fit" => &["into"],
        "group_layers" => &["name", "groupId"],
        "create_mask" => &["maskLayerId", "name", "groupId", "maskInvert", "maskMode"],
        "reorder_layer" => &["to"],
        "set_layer_flags" => &["visible", "locked"],
        "move_layers" => &["mask", "position", "referenceId"],
        "update_layers" => &["properties"],
        _ => return None,
    })
}

/// The refusal for fields `op_type` does not have, or `None`: the message and the closest names.
pub fn op_field_problem(op_type: &str, op: &Map<String, Value>) -> Option<(String, Vec<String>)> {
    let own = op_own_fields(op_type)?;
    let unknown: Vec<&String> = op
        .keys()
        .filter(|key| !own.contains(&key.as_str()) && !ALWAYS.contains(&key.as_str()))
        .collect();
    let first = unknown.first()?;
    let names: Vec<String> = own.iter().map(|n| n.to_string()).collect();
    let suggestions = closest(first, &names, 2);
    let quoted: Vec<String> = unknown.iter().map(|k| format!("\"{k}\"")).collect();
    let mut message = format!(
        "{op_type} has no field {}, so {} would do nothing.",
        quoted.join(", "),
        if unknown.len() == 1 { "it" } else { "they" },
    );
    if !suggestions.is_empty() {
        message.push_str(&format!(" Did you mean {}?", suggestions.join(", ")));
    }
    if !own.is_empty() {
        message.push_str(&format!(" Its own fields: {}.", own.join(", ")));
    }
    Some((message, suggestions))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().expect("an object")
    }

    #[test]
    fn unknown_layer_property_names_the_field_and_the_closest_real_one() {
        let (message, near) =
            layer_property_problem(&object(json!({ "fontSise": 40 }))).expect("refused");
        assert!(message.contains("\"fontSise\""), "{message}");
        assert_eq!(near.first().map(String::as_str), Some("fontSize"));
        assert!(layer_property_problem(&object(json!({ "fontSize": 40, "x": 1 }))).is_none());
        // outlineGlow becomes fill, a round stroke and two glow shadows scaled for the font.
        let mut glow = object(json!({ "outlineGlow": { "glow": "#00FF00" }, "fill": "#000000" }));
        expand_outline_glow(&mut glow, 350.0).expect("expands");
        assert_eq!(glow["fill"], json!("#000000"));
        assert_eq!(glow["strokes"][0]["width"], json!(10.0));
        assert_eq!(
            glow["shadows"][1],
            json!({ "color": "#00FF00", "x": 0, "y": 0, "blur": 42.0, "opacity": 0.2 })
        );
        assert!(layer_property_problem(&glow).is_none());
        let mut bad = object(json!({ "outlineGlow": { "size": 3 } }));
        assert!(
            expand_outline_glow(&mut bad, 48.0)
                .unwrap_err()
                .contains("no size")
        );
        let (hidden, near) =
            layer_property_problem(&object(json!({ "hidden": true }))).expect("refused");
        assert_eq!(near, vec!["visible".to_string()]);
        assert!(hidden.contains("visible"));
        let (timed, _) =
            layer_property_problem(&object(json!({ "startTime": 3 }))).expect("refused");
        assert!(timed.contains("entrance animation"), "{timed}");
    }

    #[test]
    fn op_field_problem_checks_only_the_ops_it_knows() {
        let flags = object(json!({ "type": "set_layer_flags", "layerIds": ["a"], "hiden": true }));
        let (message, _) = op_field_problem("set_layer_flags", &flags).expect("refused");
        assert!(message.contains("\"hiden\""), "{message}");
        let fine = object(json!({ "type": "set_layer_flags", "layerIds": ["a"], "visible": true }));
        assert!(op_field_problem("set_layer_flags", &fine).is_none());
        assert!(op_field_problem("add_scene", &flags).is_none());
    }
}
