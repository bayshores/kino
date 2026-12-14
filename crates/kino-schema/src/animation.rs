//! Animation, easing, behavior, motion path, text effect, and composed group types,
//! ported 1:1 from `engine/schema.js`, `engine/easing.js`, `engine/behavior.js`, and `engine/modelAnimations.js`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Named easing or four-number cubic bezier `[x1, y1, x2, y2]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EasingSpec {
    Named(String),
    CubicBezier([f64; 4]),
}

impl Default for EasingSpec {
    fn default() -> Self {
        Self::Named("smooth".to_string())
    }
}

impl EasingSpec {
    /// Canonicalize an easing name or cubic bezier curve, matching `engine/easing.js`.
    pub fn normalize(&self) -> Result<Self, String> {
        match self {
            Self::CubicBezier(curve) => {
                for (index, &val) in curve.iter().enumerate() {
                    if !val.is_finite() {
                        return Err(format!(
                            "easing control point {} must be a finite number",
                            index + 1
                        ));
                    }
                }
                if curve[0] < 0.0
                    || curve[0] > 1.0
                    || curve[2] < 0.0
                    || curve[2] > 1.0
                    || curve[1] < -10.0
                    || curve[1] > 10.0
                    || curve[3] < -10.0
                    || curve[3] > 10.0
                {
                    return Err(
                        "custom easing control points are outside the supported range".to_string(),
                    );
                }
                Ok(Self::CubicBezier(*curve))
            }
            Self::Named(raw) => {
                let token: String = raw
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                let canonical = match token.as_str() {
                    "none" | "linear" => "linear",
                    "custom" => return Ok(Self::CubicBezier([0.5, 0.0, 0.5, 1.0])),
                    "smooth" => "smooth",
                    "natural" => "natural",
                    "expoout" | "snap" | "easeoutexpo" | "outexpo" => "expo-out",
                    "quartout" | "easeoutquart" | "outquart" => "quart-out",
                    "inout" | "easeinout" | "easeinoutcubic" => "in-out",
                    "easeout" | "slowdown" => "ease-out",
                    "easein" | "accelerate" => "ease-in",
                    "elastic" => "elastic",
                    "bounce" => "bounce",
                    "overshoot" => "overshoot",
                    "impulse" => "impulse",
                    "swing" => "swing",
                    "spring" => "spring",
                    "steps" | "stepped" => "steps",
                    "backout" | "easeoutback" | "outback" => "back-out",
                    _ => return Err(format!("unsupported easing \"{raw}\"")),
                };
                Ok(Self::Named(canonical.to_string()))
            }
        }
    }

    /// Parse and normalize an easing from a `serde_json::Value`.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        if let Some(s) = value.as_str() {
            return Self::Named(s.to_string()).normalize();
        }
        if let Some(arr) = value.as_array() {
            if arr.len() != 4 {
                return Err(
                    "custom easing must have four control points in the supported range"
                        .to_string(),
                );
            }
            let mut curve = [0.0; 4];
            for (i, item) in arr.iter().enumerate() {
                curve[i] = item.as_f64().ok_or_else(|| {
                    format!("easing control point {} must be a finite number", i + 1)
                })?;
            }
            return Self::CubicBezier(curve).normalize();
        }
        Err("easing must be a name or four-number cubic bezier".to_string())
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Named(name) => Value::String(name.clone()),
            Self::CubicBezier(curve) => serde_json::json!(curve),
        }
    }
}

/// Map of animated property names to their JSON values (`Values` in `engine/schema.js`).
pub type AnimatedValues = BTreeMap<String, Value>;

/// One keyframe in a custom animation's `keys` array (`3..=64` entries).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationKey {
    pub t: f64,
    pub value: AnimatedValues,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<EasingSpec>,
}

/// 2D handle offset used in motion paths.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Handle2D {
    pub x: f64,
    pub y: f64,
}

/// Control point in a custom Move animation's `motionPath`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionPathPoint {
    pub x: f64,
    pub y: f64,
    #[serde(rename = "in")]
    pub in_handle: Handle2D,
    #[serde(rename = "out")]
    pub out_handle: Handle2D,
}

/// Motion path specification on a custom Move animation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionPath {
    pub points: Vec<MotionPathPoint>,
    pub bezier_controls: bool,
    pub align_to_path: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alignment_offset: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Anchor point for a Resize animation (`engine/resizeAnchor.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResizeAnchor {
    Center,
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

/// Text unit granularity for stagger and text anchors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextUnit {
    #[default]
    Layer,
    Letters,
    Words,
    Lines,
}

/// Ordering of per-unit staggered text animations (`engine/textTiming.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextUnitOrder {
    #[default]
    Forward,
    Reverse,
    CenterOut,
    EdgesIn,
    Random,
}

/// Seeded per-unit scatter offsets on a text animation.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScatterSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<f64>,
}

/// Shadow channel selector (`engine/shadowChannels.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShadowChannel {
    Color,
    Opacity,
    X,
    Y,
    Blur,
}

/// Animation fill mode (`both` or `forwards`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnimationFillMode {
    Both,
    Forwards,
}

/// Discrete opacity transition (`instant` or `blink`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum DiscreteSpec {
    Instant,
    Blink { count: u32 },
}

/// Preset metadata recorded on an animation generated from the preset catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetMetadata {
    pub id: String,
    pub mode: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Scalar or per-property amount used by declarative behaviors (`engine/behavior.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AmountSpec {
    Scalar(f64),
    PerKey(BTreeMap<String, f64>),
}

/// Wiggle behavior specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WiggleBehavior {
    pub amount: AmountSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decay: Option<f64>,
}

/// Oscillate wave shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WaveShape {
    #[default]
    Sine,
    Triangle,
    Square,
    Saw,
}

/// Oscillate behavior specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OscillateBehavior {
    pub amount: AmountSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave: Option<WaveShape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decay: Option<f64>,
}

/// Ramp behavior specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RampBehavior {
    pub to: AmountSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<AmountSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<EasingSpec>,
}

/// Randomize transition mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RandomizeMode {
    #[default]
    Smooth,
    Stepped,
}

/// Randomize behavior specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RandomizeBehavior {
    pub amount: AmountSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RandomizeMode>,
}

/// Follow behavior specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowBehavior {
    pub layer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lag: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<AmountSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<Value>,
}

/// Audio-driven behavior frequency band.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioBand {
    #[default]
    All,
    Low,
    Mid,
    High,
}

/// Audio-driven behavior specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioBehavior {
    pub layer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<AudioBand>,
    pub amount: AmountSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hits: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shake: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub levels: Option<Value>,
}

/// Post-end overshoot spring behavior.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OvershootBehavior {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounce: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle: Option<f64>,
}

/// Loop mode for repeating animations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoopMode {
    Cycle,
    Pingpong,
}

/// Loop behavior specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopBehavior {
    pub mode: LoopMode,
}

/// Declarative motion behavior attached to a timed or effect animation (`engine/behavior.js`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BehaviorSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wiggle: Option<WiggleBehavior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oscillate: Option<OscillateBehavior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ramp: Option<RampBehavior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub randomize: Option<RandomizeBehavior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<FollowBehavior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioBehavior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overshoot: Option<OvershootBehavior>,
    #[serde(rename = "loop", default, skip_serializing_if = "Option::is_none")]
    pub loop_mode: Option<LoopBehavior>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Out or In text effect used by `change-text` and `counter` operations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextEffect {
    pub preset: String,
    pub duration: f64,
    pub easing: EasingSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intensity: Option<u32>,
    #[serde(default)]
    pub unit: TextUnit,
    #[serde(default)]
    pub stagger: f64,
    #[serde(default)]
    pub order: TextUnitOrder,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_seed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing: Option<EasingSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing_intensity: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Timed animation body shared by `in`, `out`, and `custom` operations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimedAnimation {
    pub id: String,
    pub name: String,
    pub start: f64,
    pub duration: f64,
    pub easing: EasingSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intensity: Option<u32>,
    pub from: AnimatedValues,
    pub to: AnimatedValues,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<TextUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stagger: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delays: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<TextUnitOrder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_seed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scatter: Option<ScatterSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing: Option<EasingSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing_intensity: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_anchor: Option<TextUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_clip: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<ResizeAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_path: Option<MotionPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_channels: Option<Vec<ShadowChannel>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_current: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<PresetMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discrete: Option<DiscreteSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<Vec<AnimationKey>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behavior: Option<BehaviorSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<AnimationFillMode>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Instant visibility toggle (`hide` or `show`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibilityAnimation {
    pub id: String,
    pub name: String,
    pub start: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Text content swap (`change-text`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextChangeAnimation {
    pub id: String,
    pub name: String,
    pub start: f64,
    pub text: String,
    #[serde(default)]
    pub overlap: bool,
    #[serde(default)]
    pub out: Option<TextEffect>,
    #[serde(rename = "in", default)]
    pub in_effect: Option<TextEffect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Animated numeric counter on a text layer (`counter`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CounterAnimation {
    pub id: String,
    pub name: String,
    pub start: f64,
    pub duration: f64,
    pub easing: EasingSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intensity: Option<u32>,
    pub from: f64,
    pub to: f64,
    #[serde(default = "default_counter_step")]
    pub step: f64,
    #[serde(default)]
    pub out: Option<TextEffect>,
    #[serde(rename = "in", default)]
    pub in_effect: Option<TextEffect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn default_counter_step() -> f64 {
    1.0
}

/// Composed group of relative-timed animations (up to 8 levels deep, added in schema v5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposedAnimation {
    pub id: String,
    pub name: String,
    pub start: f64,
    pub animations: Vec<Animation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Ranged effect hold mode (`engine/schema.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeepStill {
    Off,
    Start,
    End,
    Both,
}

/// Catalog-defined effect operation (added in schema v6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectAnimation {
    pub id: String,
    pub name: String,
    pub effect: String,
    pub start: f64,
    pub duration: f64,
    pub easing: EasingSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intensity: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub to: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_still: Option<KeepStill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behavior: Option<BehaviorSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak: Option<f64>,
    #[serde(rename = "return", default, skip_serializing_if = "Option::is_none")]
    pub return_duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Discriminated union of all kino animation operations (`kind` tag).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Animation {
    #[serde(rename = "in")]
    In(TimedAnimation),
    #[serde(rename = "out")]
    Out(TimedAnimation),
    #[serde(rename = "custom")]
    Custom(TimedAnimation),
    #[serde(rename = "hide")]
    Hide(VisibilityAnimation),
    #[serde(rename = "show")]
    Show(VisibilityAnimation),
    #[serde(rename = "change-text")]
    ChangeText(TextChangeAnimation),
    #[serde(rename = "counter")]
    Counter(CounterAnimation),
    #[serde(rename = "composed")]
    Composed(ComposedAnimation),
    #[serde(rename = "effect")]
    Effect(EffectAnimation),
}

impl Animation {
    pub fn id(&self) -> &str {
        match self {
            Self::In(a) | Self::Out(a) | Self::Custom(a) => &a.id,
            Self::Hide(a) | Self::Show(a) => &a.id,
            Self::ChangeText(a) => &a.id,
            Self::Counter(a) => &a.id,
            Self::Composed(a) => &a.id,
            Self::Effect(a) => &a.id,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::In(a) | Self::Out(a) | Self::Custom(a) => &a.name,
            Self::Hide(a) | Self::Show(a) => &a.name,
            Self::ChangeText(a) => &a.name,
            Self::Counter(a) => &a.name,
            Self::Composed(a) => &a.name,
            Self::Effect(a) => &a.name,
        }
    }

    pub fn start(&self) -> f64 {
        match self {
            Self::In(a) | Self::Out(a) | Self::Custom(a) => a.start,
            Self::Hide(a) | Self::Show(a) => a.start,
            Self::ChangeText(a) => a.start,
            Self::Counter(a) => a.start,
            Self::Composed(a) => a.start,
            Self::Effect(a) => a.start,
        }
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::In(_) => "in",
            Self::Out(_) => "out",
            Self::Custom(_) => "custom",
            Self::Hide(_) => "hide",
            Self::Show(_) => "show",
            Self::ChangeText(_) => "change-text",
            Self::Counter(_) => "counter",
            Self::Composed(_) => "composed",
            Self::Effect(_) => "effect",
        }
    }

    pub fn is_enabled(&self) -> bool {
        let flag = match self {
            Self::In(a) | Self::Out(a) | Self::Custom(a) => a.enabled,
            Self::Hide(a) | Self::Show(a) => a.enabled,
            Self::ChangeText(a) => a.enabled,
            Self::Counter(a) => a.enabled,
            Self::Composed(a) => a.enabled,
            Self::Effect(a) => a.enabled,
        };
        flag != Some(false)
    }
}
