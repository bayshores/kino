//! Layer types, text style ranges, playback windows, pins, and `create_layer` defaults.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::animation::Animation;
use crate::limits::MAX_TIME;
use crate::paint::{BackgroundBlur, Glass, Paint, Shadow, StackedShadow, StrokeAlign, StrokeSpec};
use crate::recording::LayerRecording;
use crate::validate::{is_valid_color, is_valid_id};

/// All 12 persisted layer types (including 2.5D/3D `camera`).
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
    Camera,
}

impl LayerType {
    pub const ALL: [Self; 12] = [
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
        Self::Camera,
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
            Self::Camera => "camera",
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
            "camera" => Some(Self::Camera),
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
            Self::Camera => "Camera",
        }
    }

    /// Box styles dormant on v3 -> v4 migrated layers.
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

/// Dormant box style flags introduced in schema v4.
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

/// Video/media edge frame freeze behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaFreeze {
    #[default]
    None,
    First,
    Last,
    Both,
}

/// Video frame interpolation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaInterpolation {
    #[default]
    Nearest,
    Blend,
    Flow,
}

/// Audio pitch behavior when speed changes.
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

/// Semantic quality-checker role of a layer.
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
    /// A sound that is the film's music.
    Music,
    /// A sound that is an effect, foley or ambience.
    Sfx,
}

/// Per-range text style overrides.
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

/// How the motion of an expanded layer runs apart from the scene's clock (`Scene::time_bend`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeBend {
    /// `[scene second, second of the motion, seconds of motion a second]`, in order of time.
    pub knots: Vec<[f64; 3]>,
    /// How many of the layer's playback windows lie around it.
    #[serde(default)]
    pub inside: usize,
}

/// Tracked-object pin attached to a layer.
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
    /// The flat surface the layer lies on, one row a sample of `path` (`kino_geom::Surface`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<Vec<[f64; 8]>>,
    /// At a spot of a filmed place: how a step toward the viewer changes what `surface` gives, so
    /// that something with depth can stand there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toward: Option<Vec<[f64; 3]>>,
    /// For a script layer at a spot of a filmed place: the camera, counted from that spot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<Vec<[f64; 12]>>,
    /// The size on the surface that the layer is stretched to fill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<[f64; 2]>,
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

/// Optional fixed per-letter jitter settings.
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

/// Optional per-unit text loop between in and out animations.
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

/// Recipe provenance metadata on a layer.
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

/// Move provenance metadata on a layer.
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

fn check_spec_range(value: f64, min: f64, max: f64, field: &str) -> Result<(), String> {
    if !value.is_finite() || value < min || value > max {
        return Err(format!("{field} must be a number between {min} and {max}"));
    }
    Ok(())
}

fn default_camera_fov_deg() -> f64 {
    50.0
}

fn default_camera_focal_length_mm() -> f64 {
    35.0
}

fn default_camera_aperture_fstop() -> f64 {
    2.8
}

fn default_camera_handheld_freq_hz() -> f64 {
    1.6
}

/// 2.5D/3D scene camera rig settings attached to `LayerType::Camera` layers (`camera`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraSpec {
    #[serde(default = "default_camera_fov_deg")]
    pub fov_deg: f64,
    #[serde(default = "default_camera_focal_length_mm")]
    pub focal_length_mm: f64,
    #[serde(default)]
    pub focus_distance: f64,
    #[serde(default = "default_camera_aperture_fstop")]
    pub aperture_fstop: f64,
    #[serde(default)]
    pub handheld_shake: f64,
    #[serde(default = "default_camera_handheld_freq_hz")]
    pub handheld_freq_hz: f64,
    #[serde(default)]
    pub pan_deg: f64,
    #[serde(default)]
    pub tilt_deg: f64,
    #[serde(default)]
    pub roll_deg: f64,
    #[serde(default)]
    pub dof_strength: f64,
}

impl Default for CameraSpec {
    fn default() -> Self {
        Self {
            fov_deg: default_camera_fov_deg(),
            focal_length_mm: default_camera_focal_length_mm(),
            focus_distance: 0.0,
            aperture_fstop: default_camera_aperture_fstop(),
            handheld_shake: 0.0,
            handheld_freq_hz: default_camera_handheld_freq_hz(),
            pan_deg: 0.0,
            tilt_deg: 0.0,
            roll_deg: 0.0,
            dof_strength: 0.0,
        }
    }
}

impl CameraSpec {
    pub fn validate(&self) -> Result<(), String> {
        check_spec_range(self.fov_deg, 5.0, 150.0, "camera.fovDeg")?;
        check_spec_range(self.focal_length_mm, 8.0, 400.0, "camera.focalLengthMm")?;
        check_spec_range(
            self.focus_distance,
            -100_000.0,
            100_000.0,
            "camera.focusDistance",
        )?;
        check_spec_range(self.aperture_fstop, 0.7, 32.0, "camera.apertureFstop")?;
        check_spec_range(self.handheld_shake, 0.0, 1.0, "camera.handheldShake")?;
        check_spec_range(self.handheld_freq_hz, 0.0, 20.0, "camera.handheldFreqHz")?;
        check_spec_range(self.pan_deg, -360.0, 360.0, "camera.panDeg")?;
        check_spec_range(self.tilt_deg, -180.0, 180.0, "camera.tiltDeg")?;
        check_spec_range(self.roll_deg, -360.0, 360.0, "camera.rollDeg")?;
        check_spec_range(self.dof_strength, 0.0, 1.0, "camera.dofStrength")?;
        Ok(())
    }
}

/// Stylized 3D/surface material kind for typography and graphic layers (`material.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayerMaterialKind {
    #[default]
    Extrude,
    Chrome,
    Glass,
    InkBleed,
}

impl LayerMaterialKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Extrude => "extrude",
            Self::Chrome => "chrome",
            Self::Glass => "glass",
            Self::InkBleed => "ink-bleed",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "extrude" => Some(Self::Extrude),
            "chrome" => Some(Self::Chrome),
            "glass" => Some(Self::Glass),
            "ink-bleed" => Some(Self::InkBleed),
            _ => None,
        }
    }
}

fn default_material_depth_px() -> f64 {
    8.0
}

fn default_material_bevel_px() -> f64 {
    2.0
}

fn default_material_light_angle_deg() -> f64 {
    315.0
}

fn default_material_roughness() -> f64 {
    0.25
}

/// Typed 3D/surface material specification stored backwards-compatibly in `Layer::material`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerMaterialSpec {
    #[serde(default)]
    pub kind: LayerMaterialKind,
    #[serde(default = "default_material_depth_px")]
    pub depth_px: f64,
    #[serde(default = "default_material_bevel_px")]
    pub bevel_px: f64,
    #[serde(default = "default_material_light_angle_deg")]
    pub light_angle_deg: f64,
    #[serde(default = "default_material_roughness")]
    pub roughness: f64,
    #[serde(default)]
    pub metallic: f64,
    #[serde(default)]
    pub refraction: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<String>,
    #[serde(default = "default_unity")]
    pub intensity: f64,
}

impl Default for LayerMaterialSpec {
    fn default() -> Self {
        Self {
            kind: LayerMaterialKind::Extrude,
            depth_px: default_material_depth_px(),
            bevel_px: default_material_bevel_px(),
            light_angle_deg: default_material_light_angle_deg(),
            roughness: default_material_roughness(),
            metallic: 0.0,
            refraction: 0.0,
            tint: None,
            intensity: 1.0,
        }
    }
}

impl LayerMaterialSpec {
    /// Parse a typed material spec from a `Layer::material` JSON value.
    /// Accepts either a full object or a shorthand kind string (`"chrome"`, `"extrude"`, etc.).
    pub fn from_value(value: &Value) -> Result<Self, String> {
        if let Some(kind_str) = value.as_str() {
            let kind = LayerMaterialKind::from_str_name(kind_str).ok_or_else(|| {
                format!(
                    "material kind must be extrude, chrome, glass, or ink-bleed (got \"{kind_str}\")"
                )
            })?;
            return Ok(Self {
                kind,
                ..Self::default()
            });
        }
        let spec: Self =
            serde_json::from_value(value.clone()).map_err(|e| format!("material: {e}"))?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("LayerMaterialSpec serializes")
    }

    pub fn validate(&self) -> Result<(), String> {
        check_spec_range(self.depth_px, 0.0, 200.0, "material.depthPx")?;
        check_spec_range(self.bevel_px, 0.0, 64.0, "material.bevelPx")?;
        check_spec_range(
            self.light_angle_deg,
            -360.0,
            360.0,
            "material.lightAngleDeg",
        )?;
        check_spec_range(self.roughness, 0.0, 1.0, "material.roughness")?;
        check_spec_range(self.metallic, 0.0, 1.0, "material.metallic")?;
        check_spec_range(self.refraction, 0.0, 1.0, "material.refraction")?;
        check_spec_range(self.intensity, 0.0, 2.0, "material.intensity")?;
        if let Some(ref tint) = self.tint
            && !is_valid_color(tint)
        {
            return Err(
                "material.tint must be a hex color such as #336699 or #336699cc".to_string(),
            );
        }
        Ok(())
    }
}

/// Safe sandboxed procedural backdrop presets for GPU shader layers (`procedural.preset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProceduralBackdropPreset {
    #[default]
    LiquidMetal,
    OpticalCaustics,
    KineticHalftone,
    VolumetricHaze,
    ChromaticRibbon,
}

impl ProceduralBackdropPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LiquidMetal => "liquid-metal",
            Self::OpticalCaustics => "optical-caustics",
            Self::KineticHalftone => "kinetic-halftone",
            Self::VolumetricHaze => "volumetric-haze",
            Self::ChromaticRibbon => "chromatic-ribbon",
        }
    }
}

fn default_procedural_detail() -> f64 {
    0.5
}

fn default_procedural_color_a() -> String {
    "#111827".to_string()
}

fn default_procedural_color_b() -> String {
    "#4f46e5".to_string()
}

/// Strictly bounded procedural GPU backdrop uniform settings (`procedural`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProceduralBackdropSpec {
    #[serde(default)]
    pub preset: ProceduralBackdropPreset,
    #[serde(default = "default_unity")]
    pub speed: f64,
    #[serde(default = "default_unity")]
    pub scale: f64,
    #[serde(default = "default_procedural_detail")]
    pub detail: f64,
    #[serde(default = "default_unity")]
    pub contrast: f64,
    #[serde(default)]
    pub seed: u32,
    #[serde(default = "default_procedural_color_a")]
    pub color_a: String,
    #[serde(default = "default_procedural_color_b")]
    pub color_b: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_c: Option<String>,
    #[serde(default = "default_unity")]
    pub intensity: f64,
}

impl Default for ProceduralBackdropSpec {
    fn default() -> Self {
        Self {
            preset: ProceduralBackdropPreset::LiquidMetal,
            speed: 1.0,
            scale: 1.0,
            detail: default_procedural_detail(),
            contrast: 1.0,
            seed: 0,
            color_a: default_procedural_color_a(),
            color_b: default_procedural_color_b(),
            color_c: None,
            intensity: 1.0,
        }
    }
}

impl ProceduralBackdropSpec {
    pub fn validate(&self) -> Result<(), String> {
        check_spec_range(self.speed, 0.0, 10.0, "procedural.speed")?;
        check_spec_range(self.scale, 0.05, 20.0, "procedural.scale")?;
        check_spec_range(self.detail, 0.0, 1.0, "procedural.detail")?;
        check_spec_range(self.contrast, 0.0, 4.0, "procedural.contrast")?;
        check_spec_range(self.intensity, 0.0, 2.0, "procedural.intensity")?;
        if !is_valid_color(&self.color_a) {
            return Err("procedural.colorA must be a hex color such as #111827".to_string());
        }
        if !is_valid_color(&self.color_b) {
            return Err("procedural.colorB must be a hex color such as #4f46e5".to_string());
        }
        if let Some(ref c) = self.color_c
            && !is_valid_color(c)
        {
            return Err("procedural.colorC must be a hex color such as #f97316".to_string());
        }
        Ok(())
    }
}

/// Curve shape for kinetic text-on-path layout (`textPath.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextPathKind {
    #[default]
    Arc,
    Wave,
    Circle,
    Bezier,
}

fn default_text_path_radius() -> f64 {
    240.0
}

fn default_text_path_amplitude() -> f64 {
    32.0
}

/// Maximum number of control points allowed on a bezier `TextPathSpec`.
pub const MAX_TEXT_PATH_POINTS: usize = 64;

/// Text-on-path layout settings attached to `LayerType::Text` layers (`textPath`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextPathSpec {
    #[serde(default)]
    pub kind: TextPathKind,
    #[serde(default = "default_text_path_radius")]
    pub radius: f64,
    #[serde(default = "default_text_path_amplitude")]
    pub amplitude: f64,
    #[serde(default = "default_unity")]
    pub frequency: f64,
    #[serde(default)]
    pub offset: f64,
    #[serde(default = "default_true")]
    pub align_to_tangent: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<[f64; 2]>,
}

impl Default for TextPathSpec {
    fn default() -> Self {
        Self {
            kind: TextPathKind::Arc,
            radius: default_text_path_radius(),
            amplitude: default_text_path_amplitude(),
            frequency: 1.0,
            offset: 0.0,
            align_to_tangent: true,
            points: Vec::new(),
        }
    }
}

impl TextPathSpec {
    pub fn validate(&self) -> Result<(), String> {
        check_spec_range(self.radius, 1.0, 20_000.0, "textPath.radius")?;
        check_spec_range(self.amplitude, -5_000.0, 5_000.0, "textPath.amplitude")?;
        check_spec_range(self.frequency, 0.0, 64.0, "textPath.frequency")?;
        check_spec_range(self.offset, -10.0, 10.0, "textPath.offset")?;
        if self.points.len() > MAX_TEXT_PATH_POINTS {
            return Err(format!(
                "textPath.points cannot contain more than {MAX_TEXT_PATH_POINTS} points"
            ));
        }
        if self.kind == TextPathKind::Bezier && self.points.len() < 2 {
            return Err("textPath.points needs at least 2 points for bezier paths".to_string());
        }
        for (idx, pt) in self.points.iter().enumerate() {
            check_spec_range(
                pt[0],
                -100_000.0,
                100_000.0,
                &format!("textPath.points[{idx}][0]"),
            )?;
            check_spec_range(
                pt[1],
                -100_000.0,
                100_000.0,
                &format!("textPath.points[{idx}][1]"),
            )?;
        }
        Ok(())
    }
}

fn default_depth_cut_threshold() -> f64 {
    0.5
}

fn default_depth_cut_feather() -> f64 {
    0.08
}

/// Monocular depth-map occlusion and depth-driven DOF settings (`depthCut`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DepthCutSpec {
    #[serde(default = "default_depth_cut_threshold")]
    pub z_threshold: f64,
    #[serde(default = "default_depth_cut_feather")]
    pub feather: f64,
    #[serde(default)]
    pub invert: bool,
    #[serde(default)]
    pub dof_from_depth: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_layer_id: Option<String>,
}

impl Default for DepthCutSpec {
    fn default() -> Self {
        Self {
            z_threshold: default_depth_cut_threshold(),
            feather: default_depth_cut_feather(),
            invert: false,
            dof_from_depth: 0.0,
            media_layer_id: None,
        }
    }
}

impl DepthCutSpec {
    pub fn validate(&self) -> Result<(), String> {
        check_spec_range(self.z_threshold, 0.0, 1.0, "depthCut.zThreshold")?;
        check_spec_range(self.feather, 0.0, 1.0, "depthCut.feather")?;
        check_spec_range(self.dof_from_depth, 0.0, 1.0, "depthCut.dofFromDepth")?;
        if let Some(ref mid) = self.media_layer_id
            && !is_valid_id(mid)
        {
            return Err("depthCut.mediaLayerId must be a valid layer ID".to_string());
        }
        Ok(())
    }
}

fn default_stand_shadow() -> f64 {
    0.45
}

fn default_stand_color() -> String {
    "#000000".to_string()
}

fn default_stand_soft() -> f64 {
    0.12
}

fn default_stand_fall_x() -> f64 {
    0.4
}

fn default_stand_fall_y() -> f64 {
    -0.5
}

/// What a layer stands on in a scene with a camera (`stand`): it throws a shadow on that layer and
/// may be mirrored in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StandSpec {
    /// The floor, wall or other layer of the same group it stands on or hangs in front of.
    pub on: String,
    /// How dark the shadow is, 0..1.
    #[serde(default = "default_stand_shadow")]
    pub shadow: f64,
    #[serde(default = "default_stand_color")]
    pub color: String,
    /// How far the shadow's edge spreads for each pixel of height above the ground.
    #[serde(default = "default_stand_soft")]
    pub soft: f64,
    /// Where the light throws it: pixels along the ground's own right and down for each pixel of
    /// height. A floor's down points at the camera, so a negative `fallY` throws it to the back.
    #[serde(default = "default_stand_fall_x")]
    pub fall_x: f64,
    #[serde(default = "default_stand_fall_y")]
    pub fall_y: f64,
    /// How strongly the ground mirrors it, 0..1.
    #[serde(default)]
    pub mirror: f64,
    /// How far the reflection blurs for each pixel of height above the ground.
    #[serde(default)]
    pub mirror_blur: f64,
}

impl StandSpec {
    pub fn new(on: impl Into<String>) -> Self {
        Self {
            on: on.into(),
            shadow: default_stand_shadow(),
            color: default_stand_color(),
            soft: default_stand_soft(),
            fall_x: default_stand_fall_x(),
            fall_y: default_stand_fall_y(),
            mirror: 0.0,
            mirror_blur: 0.0,
        }
    }

    /// The number an animation names with `standShadow`, `standSoft`, `standFallX`, `standFallY`,
    /// `standMirror` or `standMirrorBlur`, and how far it may go.
    pub fn channel(&mut self, name: &str) -> Option<(&mut f64, [f64; 2])> {
        Some(match name {
            "standShadow" => (&mut self.shadow, [0.0, 1.0]),
            "standSoft" => (&mut self.soft, [0.0, 2.0]),
            "standFallX" => (&mut self.fall_x, [-20.0, 20.0]),
            "standFallY" => (&mut self.fall_y, [-20.0, 20.0]),
            "standMirror" => (&mut self.mirror, [0.0, 1.0]),
            "standMirrorBlur" => (&mut self.mirror_blur, [0.0, 2.0]),
            _ => return None,
        })
    }

    pub const CHANNELS: [&'static str; 6] = [
        "standShadow",
        "standSoft",
        "standFallX",
        "standFallY",
        "standMirror",
        "standMirrorBlur",
    ];

    pub fn validate(&self) -> Result<(), String> {
        let mut own = self.clone();
        for name in Self::CHANNELS {
            if let Some((value, [least, most])) = own.channel(name) {
                let mut field = name["stand".len()..].to_string();
                field[..1].make_ascii_lowercase();
                check_spec_range(*value, least, most, &format!("stand.{field}"))?;
            }
        }
        if !is_valid_id(&self.on) {
            return Err("stand.on must name a layer".to_string());
        }
        Ok(())
    }
}

/// Maximum number of drum dropout windows allowed in `StemMixSpec`.
pub const MAX_STEM_DROPOUT_WINDOWS: usize = 256;

/// Stem-aware music mixing and drum dropout settings (`stemMix`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StemMixSpec {
    #[serde(default)]
    pub vocals_db: f64,
    #[serde(default)]
    pub drums_db: f64,
    #[serde(default)]
    pub bass_db: f64,
    #[serde(default)]
    pub other_db: f64,
    #[serde(default)]
    pub duck_vocals_under_voice_db: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drum_dropout_windows: Vec<(f64, f64)>,
}

impl StemMixSpec {
    pub fn validate(&self) -> Result<(), String> {
        check_spec_range(self.vocals_db, -60.0, 12.0, "stemMix.vocalsDb")?;
        check_spec_range(self.drums_db, -60.0, 12.0, "stemMix.drumsDb")?;
        check_spec_range(self.bass_db, -60.0, 12.0, "stemMix.bassDb")?;
        check_spec_range(self.other_db, -60.0, 12.0, "stemMix.otherDb")?;
        check_spec_range(
            self.duck_vocals_under_voice_db,
            -60.0,
            36.0,
            "stemMix.duckVocalsUnderVoiceDb",
        )?;
        if self.drum_dropout_windows.len() > MAX_STEM_DROPOUT_WINDOWS {
            return Err(format!(
                "stemMix.drumDropoutWindows cannot contain more than {MAX_STEM_DROPOUT_WINDOWS} windows"
            ));
        }
        for (idx, &(start, end)) in self.drum_dropout_windows.iter().enumerate() {
            check_spec_range(
                start,
                0.0,
                MAX_TIME,
                &format!("stemMix.drumDropoutWindows[{idx}][0]"),
            )?;
            check_spec_range(
                end,
                0.0,
                MAX_TIME,
                &format!("stemMix.drumDropoutWindows[{idx}][1]"),
            )?;
            if end <= start {
                return Err(format!(
                    "stemMix.drumDropoutWindows[{idx}] end must be greater than start"
                ));
            }
        }
        Ok(())
    }
}

/// Complete persisted layer model.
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
    /// 2.5D/3D depth coordinate in scene space; positive recedes into scene, 0 is focal plane.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub z: f64,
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
    /// 2.5D/3D scene camera rig parameters (only on `LayerType::Camera` layers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<CameraSpec>,
    /// Safe sandboxed procedural GPU backdrop uniform settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub procedural: Option<ProceduralBackdropSpec>,
    /// Text-on-path layout settings (only on `LayerType::Text` layers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_path: Option<TextPathSpec>,
    /// Monocular depth-map occlusion and depth-driven DOF settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth_cut: Option<DepthCutSpec>,
    /// The layer it stands on, for its shadow and reflection there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stand: Option<StandSpec>,
    /// The scene's camera leaves it alone: a title, a caption, a credit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flat: bool,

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
    /// Stem-aware music mixing and drum dropout settings (audio/video layers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stem_mix: Option<StemMixSpec>,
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
    /// The bends of the scenes it was nested in, outer to inner.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_bends: Vec<TimeBend>,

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

impl Layer {
    /// Parse `self.material` into a typed [`LayerMaterialSpec`] when present and valid.
    pub fn material_spec(&self) -> Option<LayerMaterialSpec> {
        self.material
            .as_ref()
            .and_then(|v| LayerMaterialSpec::from_value(v).ok())
    }

    /// Store a typed [`LayerMaterialSpec`] backwards-compatibly in `self.material`.
    pub fn set_material_spec(&mut self, spec: Option<LayerMaterialSpec>) {
        self.material = spec.map(|s| s.to_value());
    }
}

/// Create a new layer with kino's exact default fields for `layer_type`.
pub fn create_layer(layer_type: LayerType) -> Layer {
    create_layer_with_id(layer_type, Uuid::new_v4().to_string())
}

/// Create a new layer with a specific ID and kino's exact default fields for `layer_type`.
pub fn create_layer_with_id(layer_type: LayerType, id: impl Into<String>) -> Layer {
    let is_text = layer_type == LayerType::Text;
    let is_component = layer_type == LayerType::Component;
    let is_script = layer_type == LayerType::Script;
    let is_camera = layer_type == LayerType::Camera;

    Layer {
        id: id.into(),
        name: layer_type.default_name().to_string(),
        layer_type,
        parent_id: None,
        // A camera's place is how far it is from looking straight at the middle.
        x: if is_camera { 0.0 } else { 100.0 },
        y: if is_camera { 0.0 } else { 100.0 },
        z: 0.0,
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
        fill_enabled: !matches!(layer_type, LayerType::Group | LayerType::Camera),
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
        camera: is_camera.then(CameraSpec::default),
        procedural: None,
        text_path: None,
        depth_cut: None,
        stand: None,
        flat: false,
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
        stem_mix: None,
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
        time_bends: Vec::new(),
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
