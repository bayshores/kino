//! All 35 animation presets and catalog preset metadata / endpoint generation.
//!
//! Ported 1:1 from `engine/animationPresets.js` and `engine/presetCatalog.js`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use kino_geom::paint::{
    GradientKind as GeomGradKind, GradientPaint as GeomGradPaint, GradientStop as GeomGradStop,
    Paint as GeomPaint, Shadow as GeomShadow, contrasting_paint, shadow_preset_values,
};
use kino_geom::tilt::DEFAULT_PERSPECTIVE;
use kino_schema::{
    Animation, DiscreteSpec, EasingSpec, Layer, LayerType, Paint, PresetMetadata, ResizeAnchor,
    TextUnit, TextUnitOrder, TimedAnimation, VisibilityAnimation,
};
use kino_text::{LETTER_SPACING_LIMIT, line_height_pixels, line_height_preset_to};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AnimError;
use crate::effects::{
    effect_preset_definition, effect_presets, is_effect_preset, normalize_effect_preset_parameters,
};
use crate::evaluate::{effective_box_style, resizable_sides};
use crate::playback::MAX_MEDIA_SPEED;

/// All 35 built-in animation presets `(id, name, kind)` from `engine/animationPresets.js`.
pub const PRESETS: [(&str, &str, &str); 35] = [
    ("fade-in", "Fade In", "in"),
    ("fade-out", "Fade Out", "out"),
    ("slide-up", "Slide Up", "in"),
    ("slide-down", "Slide Down", "in"),
    ("slide-left", "Slide Left", "in"),
    ("slide-right", "Slide Right", "in"),
    ("grow-in", "Grow In", "in"),
    ("shrink-out", "Shrink Out", "out"),
    ("blur-in", "Blur In", "in"),
    ("blur-out", "Blur Out", "out"),
    ("rotate-in", "Rotate In", "in"),
    ("move", "Move", "custom"),
    ("scale", "Scale", "custom"),
    ("resize", "Resize", "custom"),
    ("rotate", "Rotate", "custom"),
    ("tilt", "Tilt", "custom"),
    ("opacity", "Opacity", "custom"),
    ("blur", "Blur", "custom"),
    ("background-blur", "Background Blur", "custom"),
    ("glass", "Glass", "custom"),
    ("shadow", "Shadow", "custom"),
    ("arc", "Arc", "custom"),
    ("corners", "Corners", "custom"),
    ("star-shape", "Star", "custom"),
    ("color", "Color", "custom"),
    ("stroke", "Stroke", "custom"),
    ("trim", "Trim paths", "custom"),
    ("repeat", "Repeater", "custom"),
    ("letter-spacing", "Letter spacing", "custom"),
    ("line-height", "Line height", "custom"),
    ("change-text", "Change text", "custom"),
    ("counter", "Counter", "custom"),
    ("speed", "Speed", "custom"),
    ("hide", "Hide", "hide"),
    ("show", "Show", "show"),
];

pub const PRESET_DIRECTIONS: [&str; 4] = ["up", "down", "left", "right"];
pub const WIPE_PARAMETERS: [&str; 6] = [
    "shape",
    "angle",
    "centerX",
    "centerY",
    "edgeColor",
    "edgeWidth",
];

/// Catalog preset metadata (`engine/presetCatalog.js PRESET_DEFINITIONS`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogPresetDefinition {
    pub id: String,
    pub name: String,
    pub group: String,
    pub parameters: BTreeMap<String, Value>,
}

static CATALOG_PRESETS: OnceLock<Vec<CatalogPresetDefinition>> = OnceLock::new();

/// Returns all catalog preset definitions (including the 7 effect presets).
pub fn preset_definitions() -> &'static [CatalogPresetDefinition] {
    CATALOG_PRESETS.get_or_init(|| {
        let mut list = vec![
            CatalogPresetDefinition {
                id: "appear".into(),
                name: "Appear".into(),
                group: "Basic".into(),
                parameters: BTreeMap::new(),
            },
            CatalogPresetDefinition {
                id: "fade".into(),
                name: "Fade".into(),
                group: "Basic".into(),
                parameters: BTreeMap::new(),
            },
            CatalogPresetDefinition {
                id: "slide".into(),
                name: "Slide".into(),
                group: "Slide".into(),
                parameters: [("direction", json!("up")), ("distance", json!(50.0))]
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            },
            CatalogPresetDefinition {
                id: "mask".into(),
                name: "Mask".into(),
                group: "Mask".into(),
                parameters: [("direction", json!("up"))]
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            },
            CatalogPresetDefinition {
                id: "grow".into(),
                name: "Grow".into(),
                group: "Scale".into(),
                parameters: [("scale", json!(0.0))]
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            },
            CatalogPresetDefinition {
                id: "shrink".into(),
                name: "Shrink".into(),
                group: "Scale".into(),
                parameters: [("scale", json!(200.0))]
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            },
            CatalogPresetDefinition {
                id: "blur".into(),
                name: "Blur".into(),
                group: "Blur".into(),
                parameters: [("blur", json!(20.0))]
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            },
            CatalogPresetDefinition {
                id: "blur-slide".into(),
                name: "Blur & Slide".into(),
                group: "Blur".into(),
                parameters: [
                    ("blur", json!(20.0)),
                    ("direction", json!("up")),
                    ("distance", json!(50.0)),
                ]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            },
            CatalogPresetDefinition {
                id: "whip".into(),
                name: "Whip".into(),
                group: "Blur".into(),
                parameters: [("direction", json!("up")), ("distance", json!(120.0))]
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            },
            CatalogPresetDefinition {
                id: "wipe".into(),
                name: "Wipe".into(),
                group: "Effects".into(),
                parameters: [("direction", json!("right")), ("softness", json!(20.0))]
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            },
            CatalogPresetDefinition {
                id: "blink".into(),
                name: "Blink".into(),
                group: "Effects".into(),
                parameters: [("count", json!(3))]
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            },
        ];
        for ep in effect_presets() {
            list.push(CatalogPresetDefinition {
                id: ep.id.clone(),
                name: ep.name.clone(),
                group: ep.group.clone(),
                parameters: ep.parameters.clone(),
            });
        }
        list.push(CatalogPresetDefinition {
            id: "rotate".into(),
            name: "Rotate".into(),
            group: "Transform".into(),
            parameters: [("angle", json!(-90.0))]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        });
        list.push(CatalogPresetDefinition {
            id: "custom-text".into(),
            name: "Custom text effect".into(),
            group: "Custom".into(),
            parameters: [
                ("moveX", Value::Null),
                ("moveY", json!(100.0)),
                ("angle", Value::Null),
                ("scale", Value::Null),
                ("opacity", Value::Null),
                ("color", Value::Null),
                ("blur", Value::Null),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        });
        list
    })
}

/// Looks up a catalog preset definition by ID.
pub fn preset_definition(id: &str) -> Option<&'static CatalogPresetDefinition> {
    preset_definitions().iter().find(|p| p.id == id)
}

/// Evaluates discrete progress (`instant` or `blink`) matching `engine/presetCatalog.js discreteProgress`.
pub fn discrete_progress(discrete: Option<&DiscreteSpec>, progress: f64) -> f64 {
    let Some(spec) = discrete else {
        return progress;
    };
    match spec {
        DiscreteSpec::Instant => 1.0,
        DiscreteSpec::Blink { count } => {
            if progress >= 1.0 {
                return 1.0;
            }
            let phase = (progress.max(0.0) * (2.0 * (*count as f64) + 1.0) + 1e-12).floor() as i64;
            (phase % 2) as f64
        }
    }
}

/// The opacity a fade shows the layer at (`layer.opacity` if > 0, else `1.0`).
pub fn shown_opacity(layer: &Layer) -> f64 {
    if layer.opacity.is_finite() && layer.opacity > 0.0 {
        layer.opacity
    } else {
        1.0
    }
}

/// Validates and fills defaults for a `PresetMetadata` record (`engine/presetCatalog.js normalizePreset`).
pub fn normalize_preset(preset: &PresetMetadata) -> Result<PresetMetadata, AnimError> {
    let def = preset_definition(&preset.id)
        .ok_or_else(|| AnimError::InvalidParameter(format!("Unknown preset id {}", preset.id)))?;
    let mode = if preset.mode.is_empty() {
        "in".to_string()
    } else {
        preset.mode.clone()
    };
    if mode != "in" && mode != "out" {
        return Err(AnimError::InvalidParameter(
            "Preset mode must be in or out".to_string(),
        ));
    }
    if preset.id == "custom-text" && preset.text != Some(true) {
        return Err(AnimError::InvalidParameter(
            "Custom text effects require text: true".to_string(),
        ));
    }
    if is_effect_preset(&preset.id) {
        let params = normalize_effect_preset_parameters(&preset.id, &preset.parameters)?;
        return Ok(PresetMetadata {
            id: preset.id.clone(),
            mode,
            parameters: params,
            text: preset.text,
            extra: BTreeMap::new(),
        });
    }
    let mut parameters = def.parameters.clone();
    if preset.text == Some(true) && preset.id == "mask" {
        parameters.insert("distance".to_string(), json!(100.0));
    }
    for (k, v) in &preset.parameters {
        parameters.insert(k.clone(), v.clone());
    }
    Ok(PresetMetadata {
        id: preset.id.clone(),
        mode,
        parameters,
        text: preset.text,
        extra: BTreeMap::new(),
    })
}

/// Evaluated endpoint set returned by `preset_values`.
#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedPresetValues {
    pub kind: String,
    pub from: BTreeMap<String, Value>,
    pub to: BTreeMap<String, Value>,
    pub discrete: Option<DiscreteSpec>,
}

/// Computes `from`/`to` endpoints for a catalog preset against `source` layer (`engine/presetCatalog.js`),
/// scaling default `slide`/`blur-slide`/`whip` travel distances by `frame_scale(1920, 1080) = 1.0`.
pub fn preset_values(
    preset: &PresetMetadata,
    source: &Layer,
) -> Result<GeneratedPresetValues, AnimError> {
    preset_values_for_frame(preset, source, 1920.0, 1080.0)
}

/// Computes `from`/`to` endpoints for a catalog preset against `source` layer, scaling default
/// `slide`/`blur-slide`/`whip` travel distances proportionally to `kino_geom::frame_scale(frame_w, frame_h)`.
pub fn preset_values_for_frame(
    preset: &PresetMetadata,
    source: &Layer,
    frame_w: f64,
    frame_h: f64,
) -> Result<GeneratedPresetValues, AnimError> {
    let preset = normalize_preset(preset)?;
    if source.layer_type == LayerType::Audio && preset.id == "fade" {
        let level = BTreeMap::from([("volume".to_string(), json!(source.volume))]);
        let silent = BTreeMap::from([("volume".to_string(), json!(0.0))]);
        let (from, to) = if preset.mode == "in" {
            (silent, level)
        } else {
            (level, silent)
        };
        return Ok(GeneratedPresetValues {
            kind: preset.mode,
            from,
            to,
            discrete: None,
        });
    }
    let layer = effective_box_style(source);
    if layer.layer_type == LayerType::Audio {
        return Err(AnimError::InvalidParameter(
            "Presets need a layer that is drawn; on a sound layer only preset-fade works"
                .to_string(),
        ));
    }
    if preset.text == Some(true) && layer.layer_type != LayerType::Text {
        return Err(AnimError::InvalidParameter(
            "Text presets need a text layer".to_string(),
        ));
    }
    let id = preset.id.as_str();
    let p = &preset.parameters;
    let num_param = |k: &str, fb: f64| p.get(k).and_then(|v| v.as_f64()).unwrap_or(fb);
    let str_param =
        |k: &str, fb: &'static str| -> &str { p.get(k).and_then(|v| v.as_str()).unwrap_or(fb) };
    let line = line_height_pixels(
        Some(layer.line_height),
        if layer.font_size.is_finite() {
            layer.font_size
        } else {
            40.0
        },
    );

    let mut rest = BTreeMap::new();
    let mut effect = BTreeMap::new();
    let mut discrete = None;

    if is_effect_preset(id) {
        rest.insert(
            "effectPreset".to_string(),
            json!({ "id": id, "parameters": p, "progress": 1.0 }),
        );
        effect.insert(
            "effectPreset".to_string(),
            json!({ "id": id, "parameters": p, "progress": 0.0 }),
        );
    } else if id == "custom-text" {
        for (param, prop) in [
            ("moveX", "x"),
            ("moveY", "y"),
            ("angle", "rotation"),
            ("blur", "blur"),
        ] {
            let Some(pv) = p.get(param).and_then(|v| v.as_f64()) else {
                continue;
            };
            let base = match prop {
                "x" => layer.x,
                "y" => layer.y,
                "rotation" => layer.rotation,
                "blur" => layer.blur,
                _ => 0.0,
            };
            let delta = if param == "moveX" || param == "moveY" {
                pv * line / 100.0
            } else {
                pv
            };
            let end_v = if prop == "blur" {
                (base + delta).min(1000.0)
            } else {
                base + delta
            };
            rest.insert(prop.to_string(), json!(base));
            effect.insert(prop.to_string(), json!(end_v));
        }
        if let Some(scale) = p.get("scale").and_then(|v| v.as_f64()) {
            rest.insert("scaleX".to_string(), json!(layer.scale_x));
            rest.insert("scaleY".to_string(), json!(layer.scale_y));
            effect.insert("scaleX".to_string(), json!(layer.scale_x * scale / 100.0));
            effect.insert("scaleY".to_string(), json!(layer.scale_y * scale / 100.0));
        }
        if let Some(op) = p.get("opacity").and_then(|v| v.as_f64()) {
            let shown = shown_opacity(&layer);
            rest.insert("opacity".to_string(), json!(shown));
            effect.insert("opacity".to_string(), json!(shown * op / 100.0));
        }
        if let Some(col) = p.get("color").and_then(|v| v.as_str()) {
            rest.insert(
                "fill".to_string(),
                serde_json::to_value(&layer.fill).unwrap_or_else(|_| json!("#000000")),
            );
            effect.insert("fill".to_string(), Value::String(col.to_string()));
        }
    } else if matches!(id, "appear" | "fade" | "blink") {
        rest.insert("opacity".to_string(), json!(shown_opacity(&layer)));
        effect.insert("opacity".to_string(), json!(0.0));
        if id == "appear" {
            discrete = Some(DiscreteSpec::Instant);
        } else if id == "blink" {
            discrete = Some(DiscreteSpec::Blink {
                count: num_param("count", 3.0).round().max(1.0) as u32,
            });
        }
    } else if matches!(id, "slide" | "blur-slide" | "whip")
        || (id == "mask" && preset.text == Some(true))
    {
        let dir = str_param("direction", "up");
        let vertical = dir == "up" || dir == "down";
        let key = if vertical { "y" } else { "x" };
        let extent = if preset.text == Some(true) {
            line
        } else if vertical {
            layer.height
        } else {
            layer.width
        };
        let canvas_scale = kino_geom::frame_scale(frame_w, frame_h).clamp(0.25, 4.0);
        let def_pct = preset_definition(id)
            .and_then(|d| d.parameters.get("distance"))
            .and_then(Value::as_f64)
            .unwrap_or(100.0);
        let pct = num_param("distance", def_pct);
        let distance = if preset.text == Some(true) {
            line * pct / 100.0
        } else if id != "mask" && (pct - def_pct).abs() <= 1e-6 {
            let base_px = if id == "whip" { 180.0 } else { 84.0 };
            (base_px * canvas_scale).round()
        } else {
            extent * pct / 100.0
        };
        let sign = if dir == "up" || dir == "left" {
            1.0
        } else {
            -1.0
        };
        let base = if vertical { layer.y } else { layer.x };
        rest.insert(key.to_string(), json!(base));
        effect.insert(key.to_string(), json!(base + sign * distance));
        if id == "blur-slide" {
            rest.insert("blur".to_string(), json!(layer.blur));
            effect.insert(
                "blur".to_string(),
                json!((layer.blur + num_param("blur", 20.0)).min(1000.0)),
            );
        }
        if id == "whip" {
            rest.insert("opacity".to_string(), json!(shown_opacity(&layer)));
            effect.insert("opacity".to_string(), json!(0.0));
        }
    } else if id == "grow" || id == "shrink" {
        let scale = num_param("scale", if id == "grow" { 0.0 } else { 200.0 });
        rest.insert("scaleX".to_string(), json!(layer.scale_x));
        rest.insert("scaleY".to_string(), json!(layer.scale_y));
        effect.insert("scaleX".to_string(), json!(layer.scale_x * scale / 100.0));
        effect.insert("scaleY".to_string(), json!(layer.scale_y * scale / 100.0));
    } else if id == "blur" {
        rest.insert("blur".to_string(), json!(layer.blur));
        effect.insert(
            "blur".to_string(),
            json!((layer.blur + num_param("blur", 20.0)).min(1000.0)),
        );
    } else if id == "rotate" {
        rest.insert("rotation".to_string(), json!(layer.rotation));
        effect.insert(
            "rotation".to_string(),
            json!(layer.rotation + num_param("angle", -90.0)),
        );
    } else {
        let mut reveal = serde_json::Map::new();
        reveal.insert(
            "direction".to_string(),
            json!(str_param("direction", "right")),
        );
        reveal.insert(
            "softness".to_string(),
            json!(if id == "wipe" {
                num_param("softness", 20.0)
            } else {
                0.0
            }),
        );
        for key in WIPE_PARAMETERS {
            if let Some(v) = p.get(key) {
                reveal.insert(key.to_string(), v.clone());
            }
        }
        let mut rest_reveal = reveal.clone();
        rest_reveal.insert("progress".to_string(), json!(1.0));
        let mut effect_reveal = reveal;
        effect_reveal.insert("progress".to_string(), json!(0.0));
        rest.insert("reveal".to_string(), Value::Object(rest_reveal));
        effect.insert("reveal".to_string(), Value::Object(effect_reveal));
    }

    let (from, to) = if preset.mode == "in" {
        (effect, rest)
    } else {
        (rest, effect)
    };
    Ok(GeneratedPresetValues {
        kind: preset.mode,
        from,
        to,
        discrete,
    })
}

/// Resolves an alias or `"preset-<id>"` string into a normalized `PresetMetadata`.
pub fn resolve_preset(
    id: &str,
    mode_override: Option<&str>,
    parameters: &BTreeMap<String, Value>,
    text: Option<bool>,
) -> Result<Option<PresetMetadata>, AnimError> {
    type PresetAlias<'a> = (&'a str, &'a str, Option<(&'a str, &'a str)>);
    let alias: Option<PresetAlias<'_>> = match id {
        "fade-in" => Some(("fade", "in", None)),
        "fade-out" => Some(("fade", "out", None)),
        "slide-up" => Some(("slide", "in", Some(("direction", "up")))),
        "slide-down" => Some(("slide", "in", Some(("direction", "down")))),
        "slide-left" => Some(("slide", "in", Some(("direction", "left")))),
        "slide-right" => Some(("slide", "in", Some(("direction", "right")))),
        "grow-in" => Some(("grow", "in", None)),
        "shrink-out" => Some(("grow", "out", None)),
        "blur-in" => Some(("blur", "in", None)),
        "blur-out" => Some(("blur", "out", None)),
        "rotate-in" => Some(("rotate", "in", None)),
        "mask-up" => Some(("mask", "in", Some(("direction", "up")))),
        "mask-down" => Some(("mask", "in", Some(("direction", "down")))),
        "appear" => Some(("appear", "in", None)),
        "wipe" => Some(("wipe", "in", None)),
        "blink" => Some(("blink", "in", None)),
        "blur-slide" => Some(("blur-slide", "in", None)),
        "whip-in" => Some(("whip", "in", None)),
        "whip-out" => Some(("whip", "out", None)),
        _ => None,
    };
    let canonical = id.strip_prefix("preset-");
    if alias.is_none() && canonical.is_none() {
        return Ok(None);
    }
    let resolved_id = alias.map(|a| a.0).or(canonical).unwrap().to_string();
    let resolved_mode = mode_override
        .or_else(|| alias.map(|a| a.1))
        .unwrap_or("in")
        .to_string();
    let mut merged = BTreeMap::new();
    if let Some((_, _, Some((pk, pv)))) = alias {
        merged.insert(pk.to_string(), Value::String(pv.to_string()));
    }
    for (k, v) in parameters {
        merged.insert(k.clone(), v.clone());
    }
    Ok(Some(normalize_preset(&PresetMetadata {
        id: resolved_id,
        mode: resolved_mode,
        parameters: merged,
        text,
        extra: BTreeMap::new(),
    })?))
}

/// Human-readable display name for a preset animation (`"Slide In ↑"`, `"Fade Out"`, etc.).
pub fn preset_animation_name(preset: &PresetMetadata) -> String {
    let def_name = preset_definition(&preset.id)
        .map(|d| d.name.as_str())
        .unwrap_or(preset.id.as_str());
    let mode_label = if preset.mode == "in" { "In" } else { "Out" };
    let given = preset.parameters.get("direction").and_then(|v| v.as_str());
    let way = match (preset.mode.as_str(), given) {
        ("in", d) => d,
        (_, Some("up")) => Some("down"),
        (_, Some("down")) => Some("up"),
        (_, Some("left")) => Some("right"),
        (_, Some("right")) => Some("left"),
        _ => None,
    };
    let arrow = match way {
        Some("up") => " ↑",
        Some("down") => " ↓",
        Some("left") => " ←",
        Some("right") => " →",
        _ => "",
    };
    format!("{def_name} {mode_label}{arrow}")
}

fn preset_default_easing(preset: &PresetMetadata) -> String {
    if let Some(ep) = effect_preset_definition(&preset.id) {
        return ep.easing.clone();
    }
    if matches!(preset.id.as_str(), "appear" | "blink") {
        return "linear".to_string();
    }
    if preset.mode == "out" {
        return "ease-in".to_string();
    }
    match preset.id.as_str() {
        "fade" => "quart-out".to_string(),
        _ => "expo-out".to_string(),
    }
}

fn preset_default_duration(preset: &PresetMetadata, is_text: bool) -> f64 {
    if let Some(ep) = effect_preset_definition(&preset.id) {
        return ep.duration;
    }
    if preset.id == "custom-text" || (is_text && preset.id == "mask") {
        return 0.42;
    }
    match preset.id.as_str() {
        "appear" | "blink" => 0.32,
        "fade" => 0.32,
        "whip" => 0.34,
        "slide" => 0.38,
        "blur-slide" => 0.40,
        "grow" | "shrink" => 0.38,
        "rotate" => 0.42,
        "blur" | "mask" | "wipe" => 0.40,
        _ => 0.38,
    }
}

fn schema_paint_to_geom(paint: &Paint) -> GeomPaint {
    match paint {
        Paint::Solid(s) => GeomPaint::Solid(s.clone()),
        Paint::Gradient(g) => GeomPaint::Gradient(GeomGradPaint {
            kind: match g.kind {
                kino_schema::GradientType::Radial => GeomGradKind::Radial,
                kino_schema::GradientType::Linear | kino_schema::GradientType::Conic => {
                    GeomGradKind::Linear
                }
            },
            angle: g.angle,
            stops: g
                .stops
                .iter()
                .map(|s| GeomGradStop {
                    offset: s.offset,
                    color: s.color.clone(),
                })
                .collect(),
        }),
    }
}

fn geom_paint_to_schema(paint: &GeomPaint) -> Paint {
    match paint {
        GeomPaint::Solid(s) => Paint::Solid(s.clone()),
        GeomPaint::Gradient(g) => Paint::Gradient(kino_schema::Gradient {
            kind: match g.kind {
                GeomGradKind::Linear => kino_schema::GradientType::Linear,
                GeomGradKind::Radial => kino_schema::GradientType::Radial,
            },
            angle: g.angle,
            stops: g
                .stops
                .iter()
                .map(|s| kino_schema::GradientStop {
                    id: None,
                    offset: s.offset,
                    color: s.color.clone(),
                    extra: BTreeMap::new(),
                })
                .collect(),
            extra: BTreeMap::new(),
        }),
    }
}

/// Builds a preset `Animation` for `preset_id` on `layer` at `start` (`engine/animationPresets.js`),
/// using a 1920x1080 reference frame scale.
pub fn preset_animation(
    preset_id: &str,
    layer: &Layer,
    start: f64,
    id: impl Into<String>,
) -> Result<Animation, AnimError> {
    preset_animation_for_frame(preset_id, layer, start, id, 1920.0, 1080.0)
}

/// Builds a preset `Animation` for `preset_id` on `layer` at `start`, scaling default travel
/// distances to `kino_geom::frame_scale(frame_w, frame_h)`.
pub fn preset_animation_for_frame(
    preset_id: &str,
    layer: &Layer,
    start: f64,
    id: impl Into<String>,
    frame_w: f64,
    frame_h: f64,
) -> Result<Animation, AnimError> {
    let layer = effective_box_style(layer);
    if !start.is_finite() || start < 0.0 {
        return Err(AnimError::InvalidParameter(
            "animation start must be a finite nonnegative number".to_string(),
        ));
    }
    let anim_id = id.into();
    let is_text = layer.layer_type == LayerType::Text;
    if let Some(preset) =
        resolve_preset(preset_id, None, &BTreeMap::new(), is_text.then_some(true))?
    {
        let generated = preset_values_for_frame(&preset, &layer, frame_w, frame_h)?;
        let custom_text = preset.id == "custom-text";
        let mask_text = is_text && preset.id == "mask";
        let timed = TimedAnimation {
            id: anim_id,
            name: preset_animation_name(&preset),
            start,
            duration: preset_default_duration(&preset, is_text),
            easing: EasingSpec::Named(preset_default_easing(&preset)),
            intensity: None,
            from: generated.from,
            to: generated.to,
            unit: Some(if custom_text || mask_text {
                TextUnit::Letters
            } else {
                TextUnit::Layer
            }),
            stagger: Some(if custom_text {
                0.13
            } else if mask_text {
                0.15
            } else {
                0.0
            }),
            delays: None,
            order: Some(TextUnitOrder::Forward),
            order_seed: None,
            scatter: None,
            range: None,
            smoothing: mask_text.then(|| EasingSpec::Named("ease-out".to_string())),
            smoothing_intensity: None,
            text_anchor: is_text.then_some(TextUnit::Layer),
            text_clip: mask_text.then_some(true),
            anchor: None,
            motion_path: None,
            enabled: None,
            shadow_channels: None,
            from_current: None,
            preset: Some(preset),
            discrete: generated.discrete,
            keys: None,
            behavior: None,
            fill: None,
            extra: BTreeMap::new(),
        };
        return Ok(if generated.kind == "in" {
            Animation::In(timed)
        } else {
            Animation::Out(timed)
        });
    }

    if preset_id == "hide" {
        return Ok(Animation::Hide(VisibilityAnimation {
            id: anim_id,
            name: "Hide".to_string(),
            start,
            enabled: None,
            extra: BTreeMap::new(),
        }));
    }
    if preset_id == "show" {
        return Ok(Animation::Show(VisibilityAnimation {
            id: anim_id,
            name: "Show".to_string(),
            start,
            enabled: None,
            extra: BTreeMap::new(),
        }));
    }

    let entry = PRESETS
        .iter()
        .find(|&&(pid, _, _)| pid == preset_id)
        .ok_or_else(|| {
            AnimError::InvalidParameter(format!("unknown animation preset \"{preset_id}\""))
        })?;

    let mut from = BTreeMap::new();
    let mut to = BTreeMap::new();
    let mut duration = 0.38;
    let mut easing = "expo-out";
    let mut kind = entry.2;
    let mut anchor = None;

    match preset_id {
        "move" => {
            from.insert("x".into(), json!(layer.x + 100.0));
            from.insert("y".into(), json!(layer.y + 60.0));
            to.insert("x".into(), json!(layer.x));
            to.insert("y".into(), json!(layer.y));
            duration = 1.0;
        }
        "scale" => {
            from.insert("scaleX".into(), json!(0.0));
            from.insert("scaleY".into(), json!(0.0));
            to.insert("scaleX".into(), json!(layer.scale_x));
            to.insert("scaleY".into(), json!(layer.scale_y));
            duration = 0.8;
        }
        "rotate" => {
            from.insert("rotation".into(), json!(layer.rotation - 45.0));
            to.insert("rotation".into(), json!(layer.rotation));
            duration = 1.05;
        }
        "opacity" => {
            from.insert("opacity".into(), json!(0.0));
            to.insert("opacity".into(), json!(shown_opacity(&layer)));
            duration = 0.32;
            easing = "quart-out";
        }
        "blur" => {
            from.insert("blur".into(), json!(layer.blur + 12.0));
            to.insert("blur".into(), json!(layer.blur));
        }
        "color" => {
            let contrast =
                geom_paint_to_schema(&contrasting_paint(&schema_paint_to_geom(&layer.fill)));
            from.insert("fill".into(), serde_json::to_value(&layer.fill)?);
            to.insert("fill".into(), serde_json::to_value(&contrast)?);
        }
        "resize" => {
            let (rw, rh) = resizable_sides(&layer);
            if !rw && !rh {
                return Err(AnimError::InvalidParameter(
                    "layer cannot be resized".to_string(),
                ));
            }
            let grown = |v: f64| {
                let larger = (v * 1.5 * 100.0).round() / 100.0;
                if larger <= 65_536.0 {
                    larger
                } else {
                    (v * 0.5 * 100.0).round() / 100.0
                }
            };
            if rw {
                let w = layer.width.max(0.0);
                from.insert("width".into(), json!(w));
                to.insert("width".into(), json!(grown(w)));
            }
            if rh {
                let h = layer.height.max(0.0);
                from.insert("height".into(), json!(h));
                to.insert("height".into(), json!(grown(h)));
            }
            anchor = Some(ResizeAnchor::Center);
        }
        "shadow" => {
            let cur = layer.shadow.as_ref().map(|s| GeomShadow {
                color: s.color.clone(),
                x: s.x,
                y: s.y,
                blur: s.blur,
            });
            let (s_from, s_to) = shadow_preset_values(cur.as_ref());
            from.insert(
                "shadow".into(),
                match s_from {
                    Some(s) => json!({ "color": s.color, "x": s.x, "y": s.y, "blur": s.blur }),
                    None => Value::Null,
                },
            );
            to.insert(
                "shadow".into(),
                json!({ "color": s_to.color, "x": s_to.x, "y": s_to.y, "blur": s_to.blur }),
            );
        }
        "tilt" => {
            let rx = layer.rotate_x.unwrap_or(0.0);
            let ry = layer.rotate_y.unwrap_or(0.0);
            let persp = layer.perspective.unwrap_or(DEFAULT_PERSPECTIVE);
            let flat = rx == 0.0 && ry == 0.0;
            from.insert("rotateX".into(), json!(rx));
            from.insert("rotateY".into(), json!(ry));
            from.insert("perspective".into(), json!(persp));
            to.insert("rotateX".into(), json!(if flat { 30.0 } else { 0.0 }));
            to.insert("rotateY".into(), json!(if flat { -20.0 } else { 0.0 }));
            to.insert("perspective".into(), json!(persp));
            duration = 1.2;
        }
        "trim" => {
            let s = layer
                .extra
                .get("strokeStart")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let e = layer
                .extra
                .get("strokeEnd")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0);
            from.insert("strokeStart".into(), json!(s));
            from.insert("strokeEnd".into(), json!(s));
            to.insert("strokeStart".into(), json!(s));
            to.insert("strokeEnd".into(), json!(e));
            duration = 0.8;
            kind = "in";
            easing = "expo-out";
        }
        "speed" => {
            let sp = layer.media_speed.unwrap_or(1.0).clamp(0.0, MAX_MEDIA_SPEED);
            from.insert("speed".into(), json!(sp));
            to.insert("speed".into(), json!((sp * 250.0).round() / 1000.0));
        }
        "letter-spacing" => {
            to.insert(
                "letterSpacing".into(),
                json!((layer.letter_spacing + 20.0).min(LETTER_SPACING_LIMIT)),
            );
        }
        "line-height" => {
            to.insert(
                "lineHeight".into(),
                json!(line_height_preset_to(Some(layer.line_height))),
            );
        }
        _ => {
            duration = 0.8;
        }
    }

    let timed = TimedAnimation {
        id: anim_id,
        name: entry.1.to_string(),
        start,
        duration,
        easing: EasingSpec::Named(easing.to_string()),
        intensity: None,
        from,
        to,
        unit: Some(TextUnit::Layer),
        stagger: Some(0.0),
        delays: None,
        order: Some(TextUnitOrder::Forward),
        order_seed: None,
        scatter: None,
        range: None,
        smoothing: None,
        smoothing_intensity: None,
        text_anchor: None,
        text_clip: None,
        anchor,
        motion_path: None,
        enabled: None,
        shadow_channels: None,
        from_current: None,
        preset: None,
        discrete: None,
        keys: None,
        behavior: None,
        fill: None,
        extra: BTreeMap::new(),
    };
    Ok(match kind {
        "in" => Animation::In(timed),
        "out" => Animation::Out(timed),
        _ => Animation::Custom(timed),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::create_layer_with_id;

    #[test]
    fn preset_catalog_counts_and_endpoints() {
        assert_eq!(PRESETS.len(), 35);
        // 13 non-effect catalog presets + 7 effect presets = 20
        assert_eq!(preset_definitions().len(), 20);
        let rect = create_layer_with_id(LayerType::Rectangle, "r1");
        let anim = preset_animation("fade-in", &rect, 0.5, "a1").unwrap();
        assert_eq!(anim.kind_str(), "in");
        assert_eq!(anim.start(), 0.5);
    }

    #[test]
    fn discrete_blink_steps() {
        let blink = DiscreteSpec::Blink { count: 2 };
        assert_eq!(discrete_progress(Some(&blink), 0.0), 0.0);
        assert_eq!(discrete_progress(Some(&blink), 0.25), 1.0);
        assert_eq!(discrete_progress(Some(&blink), 1.0), 1.0);
    }
}
