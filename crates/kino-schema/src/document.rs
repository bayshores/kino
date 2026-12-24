//! Document, Scene, SceneTrack, SceneFinish, Rhythm, Cue, ClipLink, Brand, and SourceEntry models,
//! plus `create_scene` and `create_document` defaults.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::animation::Animation;
use crate::board::Board;
use crate::fps::FrameRate;
use crate::layer::Layer;
use crate::limits::DOCUMENT_VERSION;
use crate::paint::Paint;

/// Video category for quality-checker pacing and duration rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoType {
    Promo,
    Ad,
    Clip,
    Explainer,
    Sting,
    Other,
}

/// Music beat grid (`document.rhythm`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rhythm {
    pub bpm: f64,
    #[serde(default)]
    pub offset: f64,
}

/// Quality check waiver (`document.checkWaivers`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckWaiver {
    pub code: String,
    pub target: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Cue kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CueKind {
    #[default]
    Marker,
    Beat,
    Onset,
    Accent,
    Word,
    Line,
}

/// Frequency band of an onset/accent cue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CueBand {
    Low,
    Mid,
    High,
}

/// Named timeline cue (`document.cues`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cue {
    pub name: String,
    pub time: f64,
    #[serde(default)]
    pub kind: CueKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<CueBand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downbeat: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fitted: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Synchronized media clip link (`document.clipLinks`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipLink {
    pub a: String,
    pub b: String,
    pub lag: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Brand kit color palette roles.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrandColors {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent2: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Brand font entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrandFont {
    pub family: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<u32>,
}

/// Brand logo entry (`media`, `src`, or `text`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrandLogo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Brand motion feel (`snappy`, `smooth`, `calm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MotionFeel {
    Snappy,
    Smooth,
    Calm,
}

/// Persisted brand kit (`document.brands`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Brand {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<BrandColors>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fonts: Option<Vec<BrandFont>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logos: Option<Vec<BrandLogo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<MotionFeel>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Source text entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceEntry {
    pub name: String,
    pub text: String,
}

/// Object tracking record stored on `scene.tracks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneTrack {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Samples `[t, cx, cy, w, h, confidence]`.
    pub samples: Vec<[f64; 6]>,
    /// For a followed surface: where it shows, one row a sample (`kino_geom::Surface`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<Vec<[f64; 8]>>,
    /// The surface's own width and height, when its four corners were given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<[f64; 2]>,
    /// For the camera of a clip: how it saw the filmed place, one row a sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<CameraRoom>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Takes a place of a filmed world to scene pixels: three rows of four numbers, the last row gives
/// how far away it is.
pub type CameraRow = [f64; 12];

/// A filmed place, as `track {camera:true}` found it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraRoom {
    pub rows: Vec<CameraRow>,
    /// The way up in that world.
    pub up: [f64; 3],
    /// Places of things that were followed.
    pub points: Vec<[f64; 3]>,
}

/// Frame finish overlay settings on a scene.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneFinish {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grain: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub black_lift: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub halation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vignette: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soften: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub haze: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl SceneFinish {
    /// Default finish values expanded from `finish: true` (`FINISH_START`).
    pub fn start_preset() -> Self {
        Self {
            grain: Some(0.15),
            black_lift: Some(0.04),
            halation: Some(0.2),
            vignette: Some(0.3),
            soften: Some(0.5),
            haze: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Component playback clock mode (`content` or `scene`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComponentPlayback {
    #[default]
    Content,
    Scene,
}

/// Bulk variant metadata on a scene.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkVariant {
    pub base_scene_id: String,
    pub key: String,
    pub instance_id: String,
}

/// Scene-level quality assertion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneAssertion {
    #[serde(rename = "type")]
    pub assertion_type: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Planned still interval in a scene (`scene.rests`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneRest {
    pub at: f64,
    pub until: f64,
}

/// Template field mapping inside `scene.template.fields`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateField {
    pub name: String,
    pub layer: String,
    pub property: String,
}

/// Protected intro/outro template metadata on a scene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneTemplate {
    pub length: f64,
    pub intro: f64,
    pub outro: f64,
    #[serde(default)]
    pub fields: Vec<TemplateField>,
}

/// Applied move record inside `scene.moves`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneMove {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub settings: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cues: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Bent time in a scene (`bend_time`). Cameras and sounds always keep the scene's own clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneBend {
    /// `[scene second, second of the motion, seconds of motion a second]`, in order of time.
    pub knots: Vec<[f64; 3]>,
    /// Bends these layers (and what is inside them), not the whole scene.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<Vec<String>>,
    /// These layers go on as written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
}

/// Variant metadata on a scene (`scene.variant`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneVariant {
    pub of: String,
    pub set: String,
    pub label: String,
    pub vary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Scene rendering color space (`scene.colorSpace`).
/// `Srgb` preserves legacy 8-bit sRGB compositing and frozen golden parity fixtures.
/// `LinearHdr` runs intermediate GPU targets in 16-bit linear light (`Rgba16Float`)
/// with pyramidal HDR bloom/halation and AgX filmic tone-mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorSpace {
    #[default]
    Srgb,
    LinearHdr,
}

impl ColorSpace {
    pub fn is_default(&self) -> bool {
        *self == Self::Srgb
    }
}

/// One scene (artboard or main component) inside a kino document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scene {
    pub id: String,
    pub name: String,
    pub width: f64,
    pub height: f64,
    pub duration: f64,
    pub background: Paint,
    pub background_enabled: bool,
    #[serde(default)]
    pub background_animations: Vec<Animation>,
    pub is_component: bool,
    #[serde(default)]
    pub aspect_locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_y: Option<f64>,
    #[serde(default)]
    pub layers: Vec<Layer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_playback: Option<ComponentPlayback>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bulk_variant: Option<BulkVariant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutter_angle: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<SceneFinish>,
    #[serde(default, skip_serializing_if = "ColorSpace::is_default")]
    pub color_space: ColorSpace,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letterbox: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracks: Option<Vec<SceneTrack>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assertions: Option<Vec<SceneAssertion>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rests: Option<Vec<SceneRest>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moves: Option<Vec<SceneMove>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footage: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<SceneVariant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<SceneTemplate>,
    /// Bent time: the motion freezes, slows, runs back or jumps while cameras and sound go on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_bend: Option<SceneBend>,
    /// Preserves any unknown or future scene fields across round-trips.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Top-level persisted kino motion document (`version: 6`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub version: u32,
    pub id: String,
    pub name: String,
    pub scenes: Vec<Scene>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<FrameRate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutter_angle: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_type: Option<VideoType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rhythm: Option<Rhythm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_waivers: Option<Vec<CheckWaiver>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cues: Option<Vec<Cue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_links: Option<Vec<ClipLink>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brands: Option<Vec<Brand>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<Board>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<SourceEntry>>,
    /// Named lists of numbers that programs and sounds read (`set_data`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_lists: Option<BTreeMap<String, Vec<Vec<f64>>>>,
    /// Named pieces of code that programs share (`set_code`, `//! use ink`). Every program carries
    /// the text of those it uses, so it draws without looking here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_pieces: Option<BTreeMap<String, String>>,
    /// Preserves any unknown or future document fields across Node <-> Rust round-trips.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Create a new default scene.
pub fn create_scene() -> Scene {
    create_scene_with_id(Uuid::new_v4().to_string())
}

/// Create a new default scene with a specific ID.
pub fn create_scene_with_id(id: impl Into<String>) -> Scene {
    Scene {
        id: id.into(),
        name: "Scene 1".to_string(),
        width: 640.0,
        height: 360.0,
        duration: 4.0,
        background: Paint::Solid("#ffffff".to_string()),
        background_enabled: true,
        background_animations: Vec::new(),
        is_component: false,
        aspect_locked: false,
        canvas_x: None,
        canvas_y: None,
        layers: Vec::new(),
        component_playback: None,
        bulk_variant: None,
        shutter_angle: None,
        drift: None,
        finish: None,
        color_space: ColorSpace::Srgb,
        letterbox: None,
        tracks: None,
        assertions: None,
        rests: None,
        moves: None,
        composition: None,
        footage: None,
        variant: None,
        template: None,
        time_bend: None,
        extra: BTreeMap::new(),
    }
}

/// Create a new default version-6 document with one default scene.
pub fn create_document() -> Document {
    Document {
        version: DOCUMENT_VERSION,
        id: Uuid::new_v4().to_string(),
        name: "New file".to_string(),
        scenes: vec![create_scene()],
        fps: None,
        shutter_angle: None,
        video_type: None,
        rhythm: None,
        check_waivers: None,
        cues: None,
        clip_links: None,
        brands: None,
        board: None,
        sources: None,
        data_lists: None,
        code_pieces: None,
        extra: BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_space_defaults_to_srgb_and_roundtrips_linear_hdr() {
        assert_eq!(ColorSpace::default(), ColorSpace::Srgb);
        let scene = create_scene_with_id("s1");
        assert_eq!(scene.color_space, ColorSpace::Srgb);
        let json = serde_json::to_value(&scene).expect("serialize default scene");
        assert!(
            json.get("colorSpace").is_none(),
            "default srgb colorSpace should omit key for legacy JSON parity"
        );
        let parsed: Scene = serde_json::from_value(json).expect("deserialize legacy scene");
        assert_eq!(parsed.color_space, ColorSpace::Srgb);

        let mut hdr_scene = create_scene_with_id("s2");
        hdr_scene.color_space = ColorSpace::LinearHdr;
        let hdr_json = serde_json::to_value(&hdr_scene).expect("serialize hdr scene");
        assert_eq!(hdr_json["colorSpace"], "linear-hdr");
        let parsed_hdr: Scene = serde_json::from_value(hdr_json).expect("deserialize hdr scene");
        assert_eq!(parsed_hdr.color_space, ColorSpace::LinearHdr);
    }
}
