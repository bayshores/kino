//! The fields an edit may carry, so one kino does not know is refused by name instead of being
//! dropped without a word (`properties:{startTime:3}` once did nothing and said nothing).

use kino_schema::{Document, LayerType};
use serde_json::{Map, Value, json};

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
    "z",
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
    "camera",
    "procedural",
    "textPath",
    "depthCut",
    "stand",
    "flat",
    "stemMix",
    "audioLead",
    "audioTrail",
    "audioFx",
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
    "zigzagPoints",
    "offsetJoin",
    "roughenStyle",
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

/// Reserved shorthands that produce an explicit unsupported-shorthand refusal if passed.
const NOT_HERE_YET: &[(&str, &str)] = &[
    ("penSize", NO_PEN),
    ("penThinning", NO_PEN),
    ("penTaperStart", NO_PEN),
    ("penTaperEnd", NO_PEN),
    ("penJitter", NO_PEN),
    ("penBoil", NO_PEN),
    ("penSeed", NO_PEN),
    ("penOrder", NO_PEN),
    ("fillStyle", NO_HATCH),
    ("hatchGap", NO_HATCH),
    ("hatchAngle", NO_HATCH),
    ("hatchSize", NO_HATCH),
];

const NO_PEN: &str = "kino does not draw a layer's line with a pen, so the pen fields would show \
nothing. For an even line set stroke and strokeWidth; for a tapered ink stroke use the pen op: \
{op:\"pen\", points:[[x, y], ...], size, color}.";

const NO_HATCH: &str = "kino does not draw a layer's fill as hatching, so this field would show \
nothing. For pen lines in a box use the hatch op: {op:\"hatch\", x, y, width, height, angle, \
spacing, cross, color}.";

/// Expands the `outlineGlow` text shorthand: hollow letters with a lit outline and a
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
        message.push_str(" When a layer is on screen: {op:\"update_layer\", layer, start:3, duration:2} (seconds; add_layer takes the same). An entrance: {op:\"add_animation\", layer, preset:\"preset-fade\", start:3, duration:0.4}.");
    }
    Some((message, suggestions))
}

/// Properties only one layer type draws. Any other plain layer keeps them and shows nothing.
const TYPE_ONLY: &[(LayerType, &[&str])] = &[
    (
        LayerType::Text,
        &[
            "text",
            "textStyleRanges",
            "fontFamily",
            "fontSize",
            "fontWeight",
            "fontStyle",
            "lineHeight",
            "letterSpacing",
            "textAlign",
            "verticalAlign",
            "textResize",
            "textCase",
            "textPath",
        ],
    ),
    (LayerType::Ellipse, &["donut", "sweep", "startAngle"]),
    (LayerType::Star, &["spikes", "starThickness"]),
];

/// The `letterSpacing` above which the receipt says what it comes to.
const WIDE_LETTERS: f64 = 30.0;

/// Receipt lines for properties these ops set that change nothing in the finished `doc`, or not
/// what they seem to, each with what does the job. Groups, components and scripts pass properties on: never named here.
pub(crate) fn ignored_properties(doc: &Document, ops: &[Value]) -> Vec<String> {
    let scenes = &doc.scenes;
    let camera = scenes
        .iter()
        .any(|s| s.layers.iter().any(|l| l.layer_type == LayerType::Camera));
    let mut lines: Vec<String> = Vec::new();
    for op in ops {
        if !matches!(
            op["type"].as_str(),
            Some("add_layer" | "update_layer" | "update_layers")
        ) {
            continue;
        }
        let Some(props) = op["properties"].as_object() else {
            continue;
        };
        let ids = [
            &op["layerId"],
            &props.get("id").cloned().unwrap_or_default(),
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .chain(
            op["layerIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        )
        .map(String::from)
        .collect::<Vec<_>>();
        for layer in scenes
            .iter()
            .flat_map(|s| &s.layers)
            .filter(|l| ids.contains(&l.id))
        {
            let name = json!(layer.name);
            if op["type"] == "update_layer" && (props.contains_key("x") || props.contains_key("y"))
            {
                lines.extend(place_in_frame(doc, layer));
            }
            lines.extend(wide_letters(layer, props));
            if !camera && props.get("z").and_then(Value::as_f64).unwrap_or(0.0) != 0.0 {
                lines.push(format!(
                    "ignored z on {name}: it is depth for a camera layer, and there is none. Drawing order: {{op:\"reorder_layer\", layer:{name}, to:\"back\"}}"
                ));
            }
            if matches!(
                layer.layer_type,
                LayerType::Group | LayerType::Component | LayerType::Script
            ) {
                continue;
            }
            for (only, fields) in TYPE_ONLY {
                let set: Vec<&str> = fields
                    .iter()
                    .filter(|f| props.get(**f).is_some_and(|v| !v.is_null()))
                    .copied()
                    .collect();
                if layer.layer_type != *only && !set.is_empty() {
                    lines.push(format!(
                        "ignored {} on {name}: only {} layers use it",
                        set.join(", "),
                        only.as_str()
                    ));
                }
            }
        }
    }
    lines.dedup();
    lines
}

/// What a very wide `letterSpacing` comes to in pixels: a number that large was usually meant as
/// pixels already.
fn wide_letters(layer: &kino_schema::Layer, props: &Map<String, Value>) -> Option<String> {
    let given = props.get("letterSpacing").and_then(Value::as_f64)?;
    if layer.layer_type != LayerType::Text || given.abs() <= WIDE_LETTERS {
        return None;
    }
    let percent = kino_text::letter_spacing_percent(given, layer.font_size);
    Some(format!(
        "letterSpacing {given} on {} is a percentage of the font size: {} px after every letter. For {given} px write {}",
        json!(layer.name),
        kino_text::letter_spacing_pixels(given, layer.font_size).round(),
        (percent * 10.0).round() / 10.0
    ))
}

/// Where a layer inside a group sits in the frame, when that is not its own x and y.
fn place_in_frame(doc: &Document, layer: &kino_schema::Layer) -> Option<String> {
    let scene = (doc.scenes.iter()).find(|s| s.layers.iter().any(|l| l.id == layer.id))?;
    let group = (scene.layers.iter()).find(|l| Some(&l.id) == layer.parent_id.as_ref())?;
    let at = kino_ops::layer_world_box(layer, &scene.layers, &doc.scenes, None);
    let moved = (at.left - layer.x).abs() > 0.5 || (at.top - layer.y).abs() > 0.5;
    moved.then(|| {
        format!(
            "{} is inside the group {}, so its x and y count from the group's corner: in the frame it is at {}, {}",
            layer.name,
            group.name,
            at.left.round(),
            at.top.round()
        )
    })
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
        // around to follow are named so that place itself says they are not built.
        "place" => &[
            "below", "above", "left_of", "right_of", "gap", "align", "offset", "slot", "in",
            "valign", "around", "side", "on", "of", "at", "follow",
        ],
        "align" => &["to", "within"],
        "snap" => &["to", "reach"],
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

/// The names in `op` that `op_type` does not accept (or empty if `op_type` is not checked here).
pub fn unknown_op_fields(op_type: &str, op: &Map<String, Value>) -> Vec<String> {
    let Some(own) = op_own_fields(op_type) else {
        return Vec::new();
    };
    op.keys()
        .filter(|key| !own.contains(&key.as_str()) && !ALWAYS.contains(&key.as_str()))
        .cloned()
        .collect()
}

/// The refusal for fields `op_type` does not have, or `None`: the message and the closest names.
pub fn op_field_problem(op_type: &str, op: &Map<String, Value>) -> Option<(String, Vec<String>)> {
    let own = op_own_fields(op_type)?;
    let unknown = unknown_op_fields(op_type, op);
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
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().expect("an object")
    }

    #[test]
    fn properties_that_change_nothing_are_named_with_what_does_the_job() {
        let mut doc = kino_schema::create_document();
        let mut card = kino_schema::create_layer_with_id(LayerType::Rectangle, "card-1");
        card.name = "card".into();
        doc.scenes[0].layers.push(card);
        let ops = [json!({ "type": "update_layer", "layerId": "card-1",
            "properties": { "z": -1, "fontSize": 40, "x": 5 } })];
        assert_eq!(
            ignored_properties(&doc, &ops),
            [
                "ignored z on \"card\": it is depth for a camera layer, and there is none. Drawing order: {op:\"reorder_layer\", layer:\"card\", to:\"back\"}",
                "ignored fontSize on \"card\": only text layers use it",
            ]
        );
        // With a camera, z is real depth.
        doc.scenes[0]
            .layers
            .push(kino_schema::create_layer_with_id(LayerType::Camera, "cam"));
        assert_eq!(ignored_properties(&doc, &ops).len(), 1);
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
        for (field, says) in [("penSize", "the pen op"), ("fillStyle", "the hatch op")] {
            let (message, _) = layer_property_problem(&object(json!({ (field): 4 }))).unwrap();
            assert!(message.contains(says), "{message}");
        }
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
        assert!(
            timed.contains("update_layer\", layer, start:3, duration:2"),
            "{timed}"
        );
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
