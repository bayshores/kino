//! Paint, gradient, shadow, stacked stroke, and backdrop style types.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Gradient kind (`linear`, `radial`, or `conic`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GradientType {
    Linear,
    Radial,
    Conic,
}

/// One color stop inside a gradient (`offset` in `0.0..=1.0`, hex `color`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradientStop {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub offset: f64,
    pub color: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A linear, radial, or conic gradient paint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gradient {
    #[serde(rename = "type")]
    pub kind: GradientType,
    #[serde(default)]
    pub angle: f64,
    pub stops: Vec<GradientStop>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Either a solid hex color string or a gradient definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Paint {
    Solid(String),
    Gradient(Gradient),
}

impl Paint {
    pub fn solid(hex: impl Into<String>) -> Self {
        Self::Solid(hex.into())
    }
}

impl Default for Paint {
    fn default() -> Self {
        Self::Solid("#ffffff".to_string())
    }
}

/// Single animated drop shadow (`layer.shadow` and `shadow` animation endpoints).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shadow {
    pub color: String,
    pub x: f64,
    pub y: f64,
    pub blur: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for Shadow {
    fn default() -> Self {
        Self {
            color: "#000000".to_string(),
            x: 0.0,
            y: 4.0,
            blur: 12.0,
            extra: BTreeMap::new(),
        }
    }
}

/// Static stacked shadow entry (`layer.shadows`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackedShadow {
    pub color: String,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default)]
    pub blur: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Stroke alignment relative to the shape outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrokeAlign {
    #[default]
    Center,
    Inside,
    Outside,
}

/// Stroke corner join style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrokeJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// Stroke end-cap style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrokeCap {
    #[default]
    Butt,
    Round,
    Square,
}

/// Stacked stroke visual style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrokeStyle {
    #[default]
    Plain,
    Neon,
}

/// Stroke taper shares at start and end (`0.0..=1.0`). Accepts a single number or `{start, end}`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StrokeTaper {
    pub start: f64,
    pub end: f64,
}

impl<'de> Deserialize<'de> for StrokeTaper {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawTaper {
            Uniform(f64),
            Ends {
                #[serde(default)]
                start: f64,
                #[serde(default)]
                end: f64,
            },
        }
        match RawTaper::deserialize(deserializer)? {
            RawTaper::Uniform(v) => Ok(Self { start: v, end: v }),
            RawTaper::Ends { start, end } => Ok(Self { start, end }),
        }
    }
}

/// Static stacked stroke entry (`layer.strokes` in `engine/stackedStrokes.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrokeSpec {
    pub color: String,
    pub width: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<StrokeAlign>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<StrokeJoin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<StrokeCap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taper: Option<StrokeTaper>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<StrokeStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glow: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Optional backdrop blur style (`engine/backdropStyles.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundBlur {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_bg_blur_radius")]
    pub radius: f64,
    #[serde(default = "default_bg_blur_blend")]
    pub blend: f64,
}

fn default_bg_blur_radius() -> f64 {
    4.0
}

fn default_bg_blur_blend() -> f64 {
    20.0
}

impl Default for BackgroundBlur {
    fn default() -> Self {
        Self {
            enabled: false,
            radius: 4.0,
            blend: 20.0,
        }
    }
}

/// Optional refractive glass backdrop style (`engine/backdropStyles.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Glass {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_fifty")]
    pub refraction: f64,
    #[serde(default = "default_fifty")]
    pub depth: f64,
    #[serde(default = "default_fifty")]
    pub dispersion: f64,
    #[serde(default)]
    pub frost: f64,
    #[serde(default = "default_hundred")]
    pub light_intensity: f64,
    #[serde(default)]
    pub light_angle: f64,
    #[serde(default)]
    pub blend: f64,
}

fn default_fifty() -> f64 {
    50.0
}

fn default_hundred() -> f64 {
    100.0
}

impl Default for Glass {
    fn default() -> Self {
        Self {
            enabled: false,
            refraction: 50.0,
            depth: 50.0,
            dispersion: 50.0,
            frost: 0.0,
            light_intensity: 100.0,
            light_angle: 0.0,
            blend: 0.0,
        }
    }
}
