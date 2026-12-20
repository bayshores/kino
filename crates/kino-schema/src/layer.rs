//! Layer types, text style ranges, playback windows, pins, and `create_layer` defaults,
//! ported 1:1 from `engine/schema.js`, `engine/modelLayers.js`, `engine/pin.js`, and `engine/textStyleRanges.js`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::animation::Animation;
use crate::paint::{BackgroundBlur, Glass, Paint, Shadow, StackedShadow, StrokeAlign, StrokeSpec};
use crate::recording::LayerRecording;

/// All 11 persisted layer types (`engine/modelLayers.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerType {
    Rectangle,
    Ellipse,
    Star,
    Text,
    Image,
    Video,
    Path,
    Group,
    Audio,
    Component,
    Script,
}

impl LayerType {
    pub const ALL: [Self; 11] = [
        Self::Rectangle,
        Self::Ellipse,
        Self::Star,
        Self::Text,
        Self::Image,
        Self::Video,
        Self::Path,
        Self::Group,
        Self::Audio,
        Self::Component,
        Self::Script,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rectangle => "rectangle",
            Self::Ellipse => "ellipse",
            Self::Star => "star",
            Self::Text => "text",
            Self::Image => "image",
            Self::Video => "video",
            Self::Path => "path",
            Self::Group => "group",
            Self::Audio => "audio",
            Self::Component => "component",
            Self::Script => "script",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "rectangle" => Some(Self::Rectangle),
            "ellipse" => Some(Self::Ellipse),
            "star" => Some(Self::Star),
            "text" => Some(Self::Text),
            "image" => Some(Self::Image),
            "video" => Some(Self::Video),
            "path" => Some(Self::Path),
            "group" => Some(Self::Group),
            "audio" => Some(Self::Audio),
            "component" => Some(Self::Component),
            "script" => Some(Self::Script),
            _ => None,
        }
    }

    pub fn default_name(self) -> &'static str {
        match self {
            Self::Rectangle => "Rectangle",
            Self::Ellipse => "Ellipse",
            Self::Star => "Star",
            Self::Text => "Text",
            Self::Image => "Image",
            Self::Video => "Video",
            Self::Path => "Path",
            Self::Group => "Group",
            Self::Audio => "Audio",
            Self::Component => "Component",
            Self::Script => "Script",
        }
    }

    /// Box styles dormant on v3 -> v4 migrated layers (`engine/boxStyles.js`).
    pub fn legacy_box_styles(self) -> &'static [BoxStyleKind] {
        match self {
            Self::Group => &[
                BoxStyleKind::Fill,
                BoxStyleKind::Stroke,
                BoxStyleKind::Corners,
            ],
            Self::Image | Self::Video => &[BoxStyleKind::Stroke, BoxStyleKind::Corners],
            _ => &[],
        }
    }
}

/// Dormant box style flags introduced in schema v4 (`engine/boxStyles.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoxStyleKind {
    Fill,
    Stroke,
    Corners,
}

/// Mask evaluation mode (`luminance` or `alpha`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MaskMode {
    #[default]
    Luminance,
    Alpha,
}

/// SVG fill rule for path layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FillRule {
    #[default]
    Nonzero,
    Evenodd,
}

/// Font style (`normal` or `italic`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
}

/// Horizontal text alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Vertical text box alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VerticalAlign {
    #[default]
    Top,
    Middle,
    Bottom,
}

/// Text box auto-sizing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextResize {
    #[default]
    Fixed,
    Height,
    WidthHeight,
}

/// Text case transformation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextCase {
    #[default]
    Normal,
    Upper,
    Lower,
}

/// Video/media edge frame freeze behavior (`engine/modelLayers.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaFreeze {
    #[default]
    None,
    First,
    Last,
    Both,
}

/// Video frame interpolation mode (`engine/mediaTime.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaInterpolation {
    #[default]
    Nearest,
    Blend,
    Flow,
}

/// Audio pitch behavior when speed changes (`engine/mediaTime.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaPitch {
    #[default]
    Keep,
    Follow,
}

/// Visibility rule for component instances and playback windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComponentVisibility {
    During,
    Before,
    After,
    #[default]
    Both,
}

/// Semantic quality-checker role of a layer (`engine/qualityFields.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerRole {
    Headline,
    Subhead,
    Body,
    Caption,
    Cta,
    Label,
    Logo,
    Hero,
    Decor,
    Background,
    Ui,
}

/// Per-range text style overrides (`engine/textStyleRanges.js`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextRangeStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_style: Option<FontStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Paint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_shift: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale_y: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Styled range inside a text layer using UTF-16 code unit offsets on grapheme boundaries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextStyleRange {
    pub start: usize,
    pub end: usize,
    pub style: TextRangeStyle,
}

/// Playback window for component/media visibility scheduling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackWindow {
    pub start: f64,
    pub end: f64,
    pub visibility: ComponentVisibility,
    pub hold: bool,
}

/// Tracked-object pin attached to a layer (`engine/pin.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerPin {
    pub track: String,
    #[serde(default)]
    pub offset: [f64; 2],
    #[serde(default)]
    pub scale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<[f64; 2]>,
    /// Samples `[t, cx, cy, w, h, confidence]`.
    pub path: Vec<[f64; 6]>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Optional bounding box metadata stored on path layers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathBounds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    pub width: f64,
    pub height: f64,
}

/// Optional fixed per-letter jitter settings (`engine/letterJitter.js`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LetterJitter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Optional per-unit text loop between in and out animations (`engine/textLoop.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextLoop {
    pub style: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stagger: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ramp: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Recipe provenance metadata on a layer (`engine/blockFields.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerRecipe {
    pub name: String,
    pub instance: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<BTreeMap<String, Value>>,
}

/// Move provenance metadata on a layer (`engine/blockFields.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerMove {
    pub name: String,
    pub instance: String,
    pub part: String,
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

fn default_eq_freq_hz() -> f64 {
    1000.0
}

fn default_eq_q() -> f64 {
    1.0
}

fn default_eq_low_shelf() -> EqBand {
    EqBand {
        freq_hz: 100.0,
        gain_db: 0.0,
        q: std::f64::consts::FRAC_1_SQRT_2,
    }
}

fn default_eq_low_mid() -> EqBand {
    EqBand {
        freq_hz: 400.0,
        gain_db: 0.0,
        q: 1.0,
    }
}

fn default_eq_high_mid() -> EqBand {
    EqBand {
        freq_hz: 2500.0,
        gain_db: 0.0,
        q: 1.0,
    }
}

fn default_eq_high_shelf() -> EqBand {
    EqBand {
        freq_hz: 8000.0,
        gain_db: 0.0,
        q: std::f64::consts::FRAC_1_SQRT_2,
    }
}

/// Single band in a 4-band parametric EQ (`AudioFxRack::eq`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EqBand {
    #[serde(default = "default_eq_freq_hz")]
    pub freq_hz: f64,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default = "default_eq_q")]
    pub q: f64,
}

impl Default for EqBand {
    fn default() -> Self {
        Self {
            freq_hz: default_eq_freq_hz(),
            gain_db: 0.0,
            q: default_eq_q(),
        }
    }
}

/// 4-band parametric EQ: low shelf, two peaking bells, and high shelf.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParametricEq4 {
    #[serde(default = "default_eq_low_shelf")]
    pub low_shelf: EqBand,
    #[serde(default = "default_eq_low_mid")]
    pub low_mid: EqBand,
    #[serde(default = "default_eq_high_mid")]
    pub high_mid: EqBand,
    #[serde(default = "default_eq_high_shelf")]
    pub high_shelf: EqBand,
}

impl Default for ParametricEq4 {
    fn default() -> Self {
        Self {
            low_shelf: default_eq_low_shelf(),
            low_mid: default_eq_low_mid(),
            high_mid: default_eq_high_mid(),
            high_shelf: default_eq_high_shelf(),
        }
    }
}

fn default_reverb_mix() -> f64 {
    0.25
}

fn default_reverb_decay_s() -> f64 {
    1.2
}

fn default_reverb_damping() -> f64 {
    0.35
}

fn default_reverb_pre_delay_ms() -> f64 {
    12.0
}

fn default_reverb_room_size() -> f64 {
    1.0
}

/// Algorithmic FDN plate/room reverb settings with automatic tail ring-out extension.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReverbFx {
    #[serde(default = "default_reverb_mix")]
    pub mix: f64,
    #[serde(default = "default_reverb_decay_s")]
    pub decay_s: f64,
    #[serde(default = "default_reverb_damping")]
    pub damping: f64,
    #[serde(default = "default_reverb_pre_delay_ms")]
    pub pre_delay_ms: f64,
    #[serde(default = "default_reverb_room_size")]
    pub room_size: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail_s: Option<f64>,
}

impl Default for ReverbFx {
    fn default() -> Self {
        Self {
            mix: default_reverb_mix(),
            decay_s: default_reverb_decay_s(),
            damping: default_reverb_damping(),
            pre_delay_ms: default_reverb_pre_delay_ms(),
            room_size: default_reverb_room_size(),
            tail_s: None,
        }
    }
}

fn default_delay_mix() -> f64 {
    0.25
}

fn default_delay_feedback() -> f64 {
    0.45
}

/// Tempo-synced stereo or ping-pong feedback delay settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelayFx {
    #[serde(default = "default_delay_mix")]
    pub mix: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beats: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f64>,
    #[serde(default = "default_delay_feedback")]
    pub feedback: f64,
    #[serde(default)]
    pub ping_pong: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_hz: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail_s: Option<f64>,
}

impl Default for DelayFx {
    fn default() -> Self {
        Self {
            mix: default_delay_mix(),
            time_ms: Some(250.0),
            beats: None,
            bpm: None,
            feedback: default_delay_feedback(),
            ping_pong: false,
            tone_hz: Some(3800.0),
            tail_s: None,
        }
    }
}

fn default_saturation_drive() -> f64 {
    0.25
}

fn default_unity() -> f64 {
    1.0
}

/// Tape/tube soft-clipping warmth processor settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaturationFx {
    #[serde(default = "default_saturation_drive")]
    pub drive: f64,
    #[serde(default = "default_unity")]
    pub mix: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_hz: Option<f64>,
}

impl Default for SaturationFx {
    fn default() -> Self {
        Self {
            drive: default_saturation_drive(),
            mix: 1.0,
            tone_hz: None,
        }
    }
}

/// Dual-envelope transient shaper settings (`attack` and `sustain` in `-1.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransientShaperFx {
    #[serde(default)]
    pub attack: f64,
    #[serde(default)]
    pub sustain: f64,
}

fn default_sidechain_threshold_db() -> f64 {
    -24.0
}

fn default_sidechain_ratio() -> f64 {
    4.0
}

fn default_sidechain_attack_ms() -> f64 {
    8.0
}

fn default_sidechain_release_ms() -> f64 {
    140.0
}

fn default_sidechain_max_reduction_db() -> f64 {
    9.0
}

fn default_true() -> bool {
    true
}

fn default_mid_low_hz() -> f64 {
    1000.0
}

fn default_mid_high_hz() -> f64 {
    4000.0
}

/// Dynamic sidechain compressor and 1-4 kHz midrange spectral ducking settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidechainDuckFx {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_layer_id: Option<String>,
    #[serde(default = "default_sidechain_threshold_db")]
    pub threshold_db: f64,
    #[serde(default = "default_sidechain_ratio")]
    pub ratio: f64,
    #[serde(default = "default_sidechain_attack_ms")]
    pub attack_ms: f64,
    #[serde(default = "default_sidechain_release_ms")]
    pub release_ms: f64,
    #[serde(default = "default_sidechain_max_reduction_db")]
    pub max_reduction_db: f64,
    #[serde(default = "default_true")]
    pub midrange_only: bool,
    #[serde(default = "default_mid_low_hz")]
    pub mid_low_hz: f64,
    #[serde(default = "default_mid_high_hz")]
    pub mid_high_hz: f64,
    #[serde(default)]
    pub fullband_mix: f64,
}

impl Default for SidechainDuckFx {
    fn default() -> Self {
        Self {
            source_layer_id: None,
            threshold_db: default_sidechain_threshold_db(),
            ratio: default_sidechain_ratio(),
            attack_ms: default_sidechain_attack_ms(),
            release_ms: default_sidechain_release_ms(),
            max_reduction_db: default_sidechain_max_reduction_db(),
            midrange_only: true,
            mid_low_hz: default_mid_low_hz(),
            mid_high_hz: default_mid_high_hz(),
            fullband_mix: 0.0,
        }
    }
}

/// Per-track or bus cinema audio DSP rack attached to a layer (`audioFx`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFxRack {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq: Option<ParametricEq4>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb: Option<ReverbFx>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<DelayFx>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saturation: Option<SaturationFx>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transient: Option<TransientShaperFx>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stereo_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidechain: Option<SidechainDuckFx>,
}

/// Complete persisted layer model matching `engine/schema.js` and `engine/modelLayers.js`.
/// Unknown fields are preserved losslessly in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub layer_type: LayerType,
    pub parent_id: Option<String>,

    // Geometry & transform
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub skew_x: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skew_y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate_y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perspective: Option<f64>,
    pub opacity: f64,

    // Paint, stroke, corners, shape geometry
    pub fill: Paint,
    pub fill_enabled: bool,
    pub stroke: Paint,
    pub stroke_width: f64,
    pub stroke_align: StrokeAlign,
    pub radius: f64,
    pub corner_radii: Option<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inactive_box_styles: Option<Vec<BoxStyleKind>>,
    pub donut: f64,
    pub sweep: f64,
    pub start_angle: f64,
    pub spikes: f64,
    pub star_thickness: f64,

    // Visibility, locks, filters, compositing, masks
    pub visible: bool,
    pub locked: bool,
    pub lock_aspect: bool,
    pub blur: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_blur: Option<BackgroundBlur>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glass: Option<Glass>,
    pub blend_mode: String,
    pub is_mask: bool,
    pub is_mask_group: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_invert: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_mode: Option<MaskMode>,
    pub clip_content: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub above_letterbox: Option<bool>,

    // Shadows & stacked strokes
    pub shadow: Option<Shadow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadows: Option<Vec<StackedShadow>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strokes: Option<Vec<StrokeSpec>>,

    // Typography
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_style_ranges: Option<Vec<TextStyleRange>>,
    pub font_family: String,
    pub font_source: String,
    pub font_size: f64,
    pub font_weight: f64,
    pub font_style: FontStyle,
    pub line_height: f64,
    pub letter_spacing: f64,
    pub text_align: TextAlign,
    pub vertical_align: VerticalAlign,
    pub text_resize: TextResize,
    pub text_case: TextCase,
    pub kerning: bool,
    pub ligatures: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tabular_numbers: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter: Option<LetterJitter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_loop: Option<TextLoop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axes: Option<BTreeMap<String, f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<Value>,

    // Vector path
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill_rule: Option<FillRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_bounds: Option<PathBounds>,

    // Media, sound, timing
    pub src: String,
    pub media_start: f64,
    pub media_duration: f64,
    pub media_offset: f64,
    pub media_freeze: MediaFreeze,
    pub media_source_duration: f64,
    pub volume: f64,
    /// J-cut lead in seconds: clip audio enters before the video cut boundary.
    #[serde(rename = "audioLead", default, skip_serializing_if = "is_zero_f64")]
    pub audio_lead_s: f64,
    /// L-cut trail in seconds: clip audio trails past the video cut boundary.
    #[serde(rename = "audioTrail", default, skip_serializing_if = "is_zero_f64")]
    pub audio_trail_s: f64,
    /// Per-track cinema DSP FX rack (4-band EQ, FDN reverb, tempo delay, saturation, transient,
    /// stereo width, and dynamic sidechain/midrange ducking).
    #[serde(rename = "audioFx", default, skip_serializing_if = "Option::is_none")]
    pub audio_fx: Option<AudioFxRack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_cleanup: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_level: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_lift: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_shift: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lowpass: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highpass: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub morph_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_reverse: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_frame_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_interpolation: Option<MediaInterpolation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_pitch: Option<MediaPitch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_motion_blur: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_zoom: Option<f64>,
    #[serde(default)]
    pub playback_windows: Vec<PlaybackWindow>,

    // Animations
    #[serde(default)]
    pub animations: Vec<Animation>,

    // Component instance fields
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_scene_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_start: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_visibility: Option<ComponentVisibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_background_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_overrides: Option<BTreeMap<String, BTreeMap<String, Value>>>,

    // Script layer fields
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<BTreeMap<String, Value>>,

    // Tracking, screen recording, quality, and block metadata
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<LayerPin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<LayerRecording>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<LayerRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perpetual: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_overlap: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<LayerRecipe>,
    #[serde(rename = "move", default, skip_serializing_if = "Option::is_none")]
    pub move_ref: Option<LayerMove>,

    /// Preserves all unknown/future/extension fields (trim paths, repeaters, shape modifiers, etc.).
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Create a new layer with kino's exact default fields for `layer_type` (`modelLayers.js layerDefaults`).
pub fn create_layer(layer_type: LayerType) -> Layer {
    create_layer_with_id(layer_type, Uuid::new_v4().to_string())
}

/// Create a new layer with a specific ID and kino's exact default fields for `layer_type`.
pub fn create_layer_with_id(layer_type: LayerType, id: impl Into<String>) -> Layer {
    let is_text = layer_type == LayerType::Text;
    let is_component = layer_type == LayerType::Component;
    let is_script = layer_type == LayerType::Script;

    Layer {
        id: id.into(),
        name: layer_type.default_name().to_string(),
        layer_type,
        parent_id: None,
        x: 100.0,
        y: 100.0,
        width: 320.0,
        height: 180.0,
        rotation: 0.0,
        scale_x: 1.0,
        scale_y: 1.0,
        skew_x: 0.0,
        skew_y: None,
        anchor: None,
        rotate_x: None,
        rotate_y: None,
        perspective: None,
        opacity: 1.0,
        fill: Paint::Solid(if is_text { "#171717" } else { "#6c7cff" }.to_string()),
        fill_enabled: layer_type != LayerType::Group,
        stroke: Paint::Solid("#000000".to_string()),
        stroke_width: 0.0,
        stroke_align: StrokeAlign::Center,
        radius: 0.0,
        corner_radii: None,
        inactive_box_styles: None,
        donut: 0.0,
        sweep: 1.0,
        start_angle: 0.0,
        spikes: 5.0,
        star_thickness: 0.382,
        visible: true,
        locked: false,
        lock_aspect: false,
        blur: 0.0,
        background_blur: None,
        glass: None,
        blend_mode: "normal".to_string(),
        is_mask: false,
        is_mask_group: false,
        mask_invert: None,
        mask_mode: None,
        clip_content: is_component,
        above_letterbox: None,
        shadow: None,
        shadows: None,
        strokes: None,
        text: if is_text {
            "Text".to_string()
        } else {
            String::new()
        },
        text_style_ranges: None,
        font_family: "Inter".to_string(),
        font_source: String::new(),
        font_size: 48.0,
        font_weight: 400.0,
        font_style: FontStyle::Normal,
        line_height: 1.2,
        letter_spacing: 0.0,
        text_align: TextAlign::Left,
        vertical_align: VerticalAlign::Top,
        text_resize: TextResize::Fixed,
        text_case: TextCase::Normal,
        kerning: true,
        ligatures: true,
        tabular_numbers: None,
        jitter: None,
        text_loop: None,
        axes: None,
        material: None,
        path: String::new(),
        fill_rule: (layer_type == LayerType::Path).then_some(FillRule::Nonzero),
        converted_from: None,
        path_bounds: None,
        src: String::new(),
        media_start: 0.0,
        media_duration: 0.0,
        media_offset: 0.0,
        media_freeze: MediaFreeze::None,
        media_source_duration: 0.0,
        volume: 1.0,
        audio_lead_s: 0.0,
        audio_trail_s: 0.0,
        audio_fx: None,
        voice_cleanup: None,
        voice_level: None,
        voice_lift: None,
        voice_shift: None,
        lowpass: None,
        highpass: None,
        morph_in: None,
        media_speed: None,
        media_reverse: None,
        media_frame_rate: None,
        frame_rate: None,
        media_interpolation: None,
        media_pitch: None,
        media_motion_blur: None,
        log: None,
        ui_zoom: None,
        playback_windows: Vec::new(),
        animations: Vec::new(),
        component_scene_id: is_component.then(String::new),
        component_start: is_component.then_some(0.0),
        component_visibility: is_component.then_some(ComponentVisibility::Both),
        component_background_enabled: is_component.then_some(true),
        component_overrides: None,
        script: is_script.then(String::new),
        inputs: is_script.then(Vec::new),
        values: is_script.then(BTreeMap::new),
        pin: None,
        recording: None,
        role: None,
        perpetual: None,
        allow_overlap: None,
        recipe: None,
        move_ref: None,
        extra: BTreeMap::new(),
    }
}
