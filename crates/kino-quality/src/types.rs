//! Core types, context structures, findings, fixes, and reports for `kino-quality`.

use std::collections::{BTreeMap, HashMap};

use crate::{ClipFlicker, Unread};
use kino_audio_plan::speech::Transcript;
use kino_schema::{
    BoardShot, CheckWaiver, ClipLink, Cue, Layer, LayerRole, Paint, Rhythm, Scene, SourceEntry,
    VideoType,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Errors returned by `kino-quality`.
#[derive(Debug, Error)]
pub enum QualityError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("animation error: {0}")]
    Anim(#[from] kino_anim::AnimError),

    #[error("text error: {0}")]
    Text(#[from] kino_text::TextError),

    #[error("scene not found: {0}")]
    SceneNotFound(String),

    #[error("frame render error: {0}")]
    Render(String),

    /// A GPU program (`effect`, an animation id) on `layer` did not run.
    #[error("the program on layer {layer} did not run: {message}")]
    Program {
        layer: String,
        effect: String,
        message: String,
    },

    #[error("quality check error: {0}")]
    Check(String),
}

/// Severity level of a rule or finding (`error`, `warn`, `info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warn,
    Info,
}

impl Severity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
        }
    }
}

/// Axis-aligned 2D rectangle in scene or frame pixels (`{x0, y0, x1, y1}`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    pub const ZERO: Self = Self {
        x0: 0.0,
        y0: 0.0,
        x1: 0.0,
        y1: 0.0,
    };

    #[inline]
    pub const fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self { x0, y0, x1, y1 }
    }

    #[inline]
    pub fn width(self) -> f64 {
        (self.x1 - self.x0).max(0.0)
    }

    #[inline]
    pub fn height(self) -> f64 {
        (self.y1 - self.y0).max(0.0)
    }

    #[inline]
    pub fn area(self) -> f64 {
        self.width() * self.height()
    }

    #[inline]
    pub fn center(self) -> (f64, f64) {
        ((self.x0 + self.x1) * 0.5, (self.y0 + self.y1) * 0.5)
    }

    #[inline]
    pub fn round_box(self) -> [i32; 4] {
        [
            self.x0.round() as i32,
            self.y0.round() as i32,
            (self.x1 - self.x0).round() as i32,
            (self.y1 - self.y0).round() as i32,
        ]
    }
}

/// A contiguous run of sample indices `[from..=to]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleRun {
    pub from: usize,
    pub to: usize,
    pub length: usize,
}

/// Source identity of an expanded view item, mapping back to the editable document layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemSource {
    pub layer_id: String,
    pub scene_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_path: Option<String>,
    #[serde(default)]
    pub scene_background: bool,
    #[serde(default)]
    pub component_background: bool,
}

/// Font resolution facts for a text item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontFacts {
    pub family: String,
    pub weight: f64,
    pub style: String,
    pub drawn_family: String,
    pub drawn_weight: f64,
    pub drawn_style: String,
    pub same_family: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_axes: Vec<String>,
}

/// One wrapped line of text in a `lineSets` entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextLineInfo {
    pub text: String,
    pub width: f64,
    pub soft: bool,
}

/// Candidate box widths that remove unwanted text wraps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WrapWidths {
    pub one_line: f64,
    pub balanced: f64,
    pub lines: usize,
}

/// Hand-drawn stroke / boil properties on a shape or path item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DrawnInfo {
    pub pen_size: f64,
    pub pen_boil: f64,
    pub roughen_size: f64,
    pub roughen_boil: f64,
    pub line_art: bool,
}

/// Doodle provenance (`layer.doodleFrom`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DoodleFrom {
    pub layer: String,
    pub box_rect: [f64; 4],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pad: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
}

/// Simplified shadow metrics on a view item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemShadow {
    pub blur: f64,
    pub x: f64,
    pub y: f64,
    pub color: Option<String>,
}

/// Simplified stroke metrics on a view item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemStroke {
    pub paint: Option<Paint>,
    pub width: f64,
}

/// Per-sample dense arrays for one view item.
#[derive(Debug, Clone, Default)]
pub struct ItemSamples {
    pub x0: Vec<f32>,
    pub y0: Vec<f32>,
    pub x1: Vec<f32>,
    pub y1: Vec<f32>,
    pub opacity: Vec<f32>,
    pub scale: Vec<f32>,
    pub blur: Vec<f32>,
    pub turn: Vec<f32>,
    pub luma: Vec<f32>,
    pub colors: Option<Vec<Vec<String>>>,
    pub text_index: Option<Vec<i16>>,
    pub line_set: Option<Vec<i16>>,
    pub moving: Option<Vec<u8>>,
    pub flicker_hz: Option<Vec<f32>>,
    pub flicker: Option<Vec<f32>>,
    pub subject: Option<SubjectSamples>,
}

/// Subject box samples for a cut-out layer.
#[derive(Debug, Clone, Default)]
pub struct SubjectSamples {
    pub x0: Vec<f32>,
    pub y0: Vec<f32>,
    pub x1: Vec<f32>,
    pub y1: Vec<f32>,
}

/// Source identity of an animation tween.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TweenSource {
    pub animation_id: Option<String>,
    pub layer_id: String,
    pub scene_id: String,
}

/// Normalized animation tween extracted for quality rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewTween {
    pub id: String,
    pub item_id: String,
    pub name: String,
    pub keys: Vec<String>,
    pub from_keys: Vec<String>,
    pub to_keys: Vec<String>,
    pub start: f64,
    pub end: f64,
    pub duration: f64,
    pub kind: String,
    pub easing: String,
    pub intensity: u32,
    pub overshoots: bool,
    pub linear: bool,
    pub wobbles: bool,
    pub unit: String,
    pub spread: f64,
    pub stagger: f64,
    pub text_clip: bool,
    pub preset: Option<String>,
    pub delays: Option<Vec<f64>>,
    pub discrete: Option<String>,
    pub counter: bool,
    pub move_id: Option<String>,
    pub handoff: bool,
    pub source: TweenSource,
}

/// Effect span recorded on the CheckView.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewEffect {
    pub item_id: String,
    pub animation_id: Option<String>,
    pub name: Option<String>,
    pub effect: String,
    pub start: f64,
    pub end: f64,
    pub hold_before: bool,
    pub hold_after: bool,
    pub from: BTreeMap<String, Value>,
    pub to: BTreeMap<String, Value>,
    /// Whether its code has a loop that could run out of turns.
    pub loops: bool,
    /// Whether it is a program that shows what lies under its layer.
    pub see_through: bool,
    /// Whether it is a program that draws a whole place with depth.
    pub place: bool,
}

/// Wiggle or oscillate behavior span recorded on the CheckView.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewBehavior {
    pub item_id: String,
    pub animation_id: Option<String>,
    pub kind: String,
    pub start: f64,
    pub end: f64,
    pub amount: f64,
    pub rate: f64,
    pub decay: f64,
}

/// Speed retime span recorded on the CheckView.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewRetime {
    pub item_id: String,
    pub start: f64,
    pub end: f64,
    pub from: Option<f64>,
    pub to: f64,
}

/// Scene move summary on the CheckView.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewMove {
    pub id: String,
    pub name: String,
    pub tags: Vec<String>,
    pub settings: BTreeMap<String, Value>,
    pub start: f64,
    pub end: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Value>,
}

/// Neutral quality fix specification produced by rules and translated by `auto_fix`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FixSpec {
    Hint {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call: Option<Value>,
    },
    Move {
        item_id: String,
        dx: f64,
        dy: f64,
        #[serde(default)]
        auto: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Transform {
        item_id: String,
        scale: f64,
        dx: f64,
        dy: f64,
        #[serde(default)]
        auto: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Item {
        item_id: String,
        properties: BTreeMap<String, Value>,
        #[serde(default)]
        auto: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Layer {
        layer_id: String,
        properties: BTreeMap<String, Value>,
        #[serde(default)]
        auto: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Scene {
        properties: BTreeMap<String, Value>,
        #[serde(default)]
        auto: bool,
    },
    Tween {
        tween_id: String,
        item_id: String,
        properties: BTreeMap<String, Value>,
        #[serde(default)]
        auto: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Tweens {
        changes: Vec<TweenChange>,
        #[serde(default)]
        auto: bool,
    },
    Animation {
        animation_id: String,
        item_id: String,
        properties: BTreeMap<String, Value>,
        #[serde(default)]
        auto: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Fades {
        changes: Vec<FadeChange>,
        #[serde(default)]
        auto: bool,
    },
    Font {
        item_ids: Vec<String>,
        family: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weight: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<String>,
        #[serde(default)]
        nearest: bool,
        #[serde(default)]
        auto: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Reorder {
        item_id: String,
        above_id: String,
        #[serde(default)]
        auto: bool,
    },
    DeleteItem {
        item_id: String,
        #[serde(default)]
        auto: bool,
    },
    Plate {
        item_id: String,
        box_rect: Rect,
        fill: String,
        opacity: f64,
        radius: f64,
        #[serde(default)]
        auto: bool,
    },
    Motion {
        technique: String,
        item_id: String,
        start: f64,
        duration: f64,
        easing: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dx: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dy: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spacing: Option<f64>,
        #[serde(default)]
        card: bool,
        #[serde(default)]
        auto: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Smear {
        item_id: String,
        animations: Vec<Value>,
        #[serde(default)]
        auto: bool,
    },
    Retime {
        item_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end: Option<f64>,
        #[serde(default)]
        auto: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    FrameShot {
        item_id: String,
        text: String,
        #[serde(default)]
        auto: bool,
    },
    MatchReferences {
        #[serde(default)]
        lower: bool,
        text: String,
        #[serde(default)]
        auto: bool,
    },
    Group {
        changes: Vec<FixSpec>,
        #[serde(default)]
        auto: bool,
        #[serde(default)]
        push: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
}

impl FixSpec {
    pub fn is_auto(&self) -> bool {
        match self {
            Self::Hint { .. } => false,
            Self::Move { auto, .. }
            | Self::Transform { auto, .. }
            | Self::Item { auto, .. }
            | Self::Layer { auto, .. }
            | Self::Scene { auto, .. }
            | Self::Tween { auto, .. }
            | Self::Tweens { auto, .. }
            | Self::Animation { auto, .. }
            | Self::Fades { auto, .. }
            | Self::Font { auto, .. }
            | Self::Reorder { auto, .. }
            | Self::DeleteItem { auto, .. }
            | Self::Plate { auto, .. }
            | Self::Motion { auto, .. }
            | Self::Smear { auto, .. }
            | Self::Retime { auto, .. }
            | Self::FrameShot { auto, .. }
            | Self::MatchReferences { auto, .. }
            | Self::Group { auto, .. } => *auto,
        }
    }

    pub fn set_auto(&mut self, value: bool) {
        match self {
            Self::Hint { .. } => {}
            Self::Move { auto, .. }
            | Self::Transform { auto, .. }
            | Self::Item { auto, .. }
            | Self::Layer { auto, .. }
            | Self::Scene { auto, .. }
            | Self::Tween { auto, .. }
            | Self::Tweens { auto, .. }
            | Self::Animation { auto, .. }
            | Self::Fades { auto, .. }
            | Self::Font { auto, .. }
            | Self::Reorder { auto, .. }
            | Self::DeleteItem { auto, .. }
            | Self::Plate { auto, .. }
            | Self::Motion { auto, .. }
            | Self::Smear { auto, .. }
            | Self::Retime { auto, .. }
            | Self::FrameShot { auto, .. }
            | Self::MatchReferences { auto, .. }
            | Self::Group { auto, .. } => *auto = value,
        }
    }

    pub fn hint(text: impl Into<String>) -> Self {
        Self::Hint {
            text: text.into(),
            call: None,
        }
    }
}

/// One animation timing update inside `FixSpec::Tweens`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TweenChange {
    pub tween_id: String,
    pub item_id: String,
    pub properties: BTreeMap<String, Value>,
}

/// One fade operation inside `FixSpec::Fades`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FadeChange {
    pub item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tween_id: Option<String>,
    pub mode: String,
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub unblur: bool,
}

/// Concrete translated operation suggestion emitted by `auto_fix`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoFixSuggestion {
    pub rule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    pub auto: bool,
    pub ops: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// One finding produced by a quality rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub rule: String,
    pub severity: Severity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub item_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tween_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[i32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<FixSpec>,
    #[serde(default)]
    pub waived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiver_reason: Option<String>,
    #[serde(default)]
    pub final_gate: bool,
    #[serde(default)]
    pub native: bool,
    #[serde(default)]
    pub internal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// deck_unused: the deck's cards the scene leaves unused, named in check's advice line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unused: Vec<String>,
    /// unchosen_font: the kinds of face the brief's words point to, best first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<String>,
    /// unchosen_font: one named face per kind, as (family, kind).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offers: Vec<(String, String)>,
}

impl Finding {
    pub fn new(rule: impl Into<String>, severity: Severity, message: impl Into<String>) -> Self {
        Self {
            rule: rule.into(),
            severity,
            item_id: None,
            item_ids: Vec::new(),
            other_id: None,
            layer_id: None,
            tween_id: None,
            at: None,
            until: None,
            bbox: None,
            measured: None,
            required: None,
            message: message.into(),
            fix: None,
            waived: false,
            waiver_reason: None,
            final_gate: false,
            native: false,
            internal: false,
            part: None,
            unused: Vec::new(),
            kinds: Vec::new(),
            offers: Vec::new(),
        }
    }

    pub fn with_item(mut self, item_id: impl Into<String>) -> Self {
        self.item_id = Some(item_id.into());
        self
    }

    pub fn with_items(mut self, item_ids: Vec<String>) -> Self {
        self.item_ids = item_ids;
        self
    }

    pub fn with_other(mut self, other_id: impl Into<String>) -> Self {
        self.other_id = Some(other_id.into());
        self
    }

    pub fn with_layer(mut self, layer_id: impl Into<String>) -> Self {
        self.layer_id = Some(layer_id.into());
        self
    }

    pub fn with_tween(mut self, tween_id: impl Into<String>) -> Self {
        self.tween_id = Some(tween_id.into());
        self
    }

    pub fn with_time(mut self, at: f64) -> Self {
        self.at = Some(at);
        self
    }

    pub fn with_span(mut self, at: f64, until: f64) -> Self {
        self.at = Some(at);
        self.until = Some(until);
        self
    }

    pub fn with_bbox(mut self, bbox: [i32; 4]) -> Self {
        self.bbox = Some(bbox);
        self
    }

    pub fn with_measured(
        mut self,
        measured: impl Into<String>,
        required: impl Into<String>,
    ) -> Self {
        self.measured = Some(measured.into());
        self.required = Some(required.into());
        self
    }

    pub fn with_fix(mut self, fix: FixSpec) -> Self {
        self.fix = Some(fix);
        self
    }
}

/// Counts of findings by severity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeverityCounts {
    pub error: usize,
    pub warn: usize,
    pub info: usize,
    pub waived: usize,
}

/// Structured quality check report returned by `check_scene` / `run_quality`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckReport {
    pub scene_id: String,
    pub scene_name: String,
    pub findings: Vec<Finding>,
    pub top_findings: Vec<Finding>,
    pub waived: Vec<Finding>,
    pub counts: SeverityCounts,
    pub auto_fixes: Vec<AutoFixSuggestion>,
    pub notes: Vec<String>,
    pub taste_notes: String,
    pub final_render_blocked: bool,
    pub stale_waivers: Vec<CheckWaiver>,
    /// Each technique tag the scene uses with its count, most used first (`techniqueCounts`).
    #[serde(default)]
    pub techniques: Vec<(String, usize)>,
    pub ms: u64,
    /// How much of the scene kino made (made_share.rs), measured when the context asks for it
    /// (`measure_made`): check prints it as its made line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made: Option<crate::made_share::MadeShare>,
}

// ---------------------------------------------------------------- Context & external facts

/// Style spec spine beat (`style.spine`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StyleSpineBeat {
    pub role: String,
    pub from: f64,
    pub to: f64,
    #[serde(default)]
    pub uses: Vec<String>,
    #[serde(default)]
    pub purpose: Option<String>,
}

/// Style spec signature entry (`style.signatures`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StyleSignatureSpec {
    #[serde(default)]
    pub beat: Option<usize>,
    #[serde(default)]
    pub what: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub why: Option<String>,
    #[serde(default)]
    pub at: Option<[f64; 2]>,
}

/// Style spec moment (`style.moments`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StyleMoment {
    pub tag: String,
    #[serde(default)]
    pub beat: Option<usize>,
    #[serde(default)]
    pub what: Option<String>,
}

/// Style spec reference line (`style.lines`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StyleLine {
    pub text: String,
    #[serde(default)]
    pub r#ref: Option<String>,
    #[serde(default)]
    pub at: Option<f64>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Signature time range derived from `style.spine` and `style.signatures`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignatureRange {
    pub from: f64,
    pub to: f64,
    #[serde(default)]
    pub signature: Option<StyleSignatureSpec>,
}

/// Style accent budget (`style.accent`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StyleAccentSpec {
    pub color: String,
    #[serde(default = "default_accent_share")]
    pub share: f64,
}

fn default_accent_share() -> f64 {
    0.15
}

/// Style logo spec (`style.logo`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StyleLogoSpec {
    #[serde(default)]
    pub asset: Option<String>,
    #[serde(default)]
    pub max: Option<usize>,
}

/// Normalized style context.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StyleContext {
    #[serde(default)]
    pub wants: Vec<String>,
    #[serde(default)]
    pub backed: Vec<String>,
    #[serde(default)]
    pub guessed: Vec<String>,
    #[serde(default)]
    pub avoids: Vec<String>,
    #[serde(default)]
    pub avoids_by_you: bool,
    #[serde(default)]
    pub avoids_quote: Option<String>,
    #[serde(default)]
    pub moves: Vec<String>,
    #[serde(default)]
    pub fonts: BTreeMap<String, Value>,
    #[serde(default)]
    pub fonts_backed: bool,
    #[serde(default)]
    pub reference_lines: Vec<StyleLine>,
    #[serde(default)]
    pub r#type: Option<String>,
    #[serde(default)]
    pub quote: Option<String>,
    #[serde(default)]
    pub idea: Option<String>,
    #[serde(default)]
    pub spine: Vec<StyleSpineBeat>,
    #[serde(default)]
    pub signatures: Vec<StyleSignatureSpec>,
    #[serde(default)]
    pub signature_ranges: Vec<SignatureRange>,
    #[serde(default)]
    pub moments: Vec<StyleMoment>,
    #[serde(default)]
    pub rejected: Vec<String>,
    #[serde(default)]
    pub accent: Option<StyleAccentSpec>,
    #[serde(default)]
    pub logo: Option<StyleLogoSpec>,
}

/// Project brief ask item (`ctx.asks`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AskItem {
    #[serde(default)]
    pub field: String,
    pub text: String,
    #[serde(default)]
    pub by: Option<String>,
}

/// Brief length promise (`ctx.length`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LengthSpec {
    pub seconds: f64,
    pub tolerance: f64,
    pub video: f64,
}

/// Deck card summary (`ctx.deck`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeckCard {
    pub tag: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub swapped: bool,
    /// The card's group: transition, camera, type, texture, or made.
    #[serde(default)]
    pub group: Option<String>,
    /// Why it was dealt: deal, spec, signature, seen, fact, swap.
    #[serde(default)]
    pub why: Option<String>,
    /// A made card's line (what it is), filled by the caller: deck_unused's fix names it.
    #[serde(default)]
    pub line: Option<String>,
}

/// The deck's set piece: a move or technique by name, with the tags that show it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeckSetPiece {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Project creative deck (`ctx.deck`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckSpec {
    #[serde(default)]
    pub seed: Option<Value>,
    #[serde(default)]
    pub cards: Vec<DeckCard>,
    #[serde(default)]
    pub set_piece: Option<DeckSetPiece>,
    /// The made cards and moves the scene holds, filled per scene.
    #[serde(default)]
    pub moves_used: Vec<String>,
}

/// Natural pixel dimensions of an imported media file.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MediaSize {
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub is_screenshot: bool,
}

/// Hold pattern metadata for drawn footage (`ctx.mediaHolds`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MediaHolds {
    pub frames: u32,
    pub fps: f64,
    pub repeated: f64,
}

/// Loudness peak curve for audio checks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioLoudnessData {
    pub duration: f64,
    pub step: f64,
    /// Peak levels in dBFS per step.
    pub db: Vec<f64>,
    #[serde(default)]
    pub available: bool,
}

/// LUFS loudness curve per step for mix rules.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioLevelsData {
    pub duration: f64,
    pub step: f64,
    pub lufs: Vec<f64>,
    #[serde(default)]
    pub integrated: Option<f64>,
}

/// The song's loudest change as the scene plays it (`entry.change`):
/// the scene second and the section's kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SongChange {
    pub time: f64,
    #[serde(default)]
    pub kind: String,
}

/// Speech/audio analysis entry for one audio or video layer (`ctx.speech`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeechEntry {
    pub layer_id: String,
    #[serde(default)]
    pub src: String,
    #[serde(default)]
    pub music: bool,
    #[serde(default)]
    pub transcript: Option<Transcript>,
    #[serde(default)]
    pub missing: Option<String>,
    #[serde(default)]
    pub loudness: Option<AudioLoudnessData>,
    #[serde(default)]
    pub levels: Option<AudioLevelsData>,
    #[serde(default)]
    pub change: Option<SongChange>,
}

/// One detected subject/face/person sample in a clip (`ctx.people`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PeopleSample {
    pub t: f64,
    /// Face boxes `[x, y, w, h]` as 0..1 fractions.
    #[serde(default)]
    pub faces: Vec<[f64; 4]>,
    /// Saliency boxes `[x, y, w, h]` as 0..1 fractions.
    #[serde(default)]
    pub saliency: Vec<[f64; 4]>,
    /// Person body boxes `[x, y, w, h]` as 0..1 fractions.
    #[serde(default)]
    pub bodies: Vec<[f64; 4]>,
    /// Whether head/eyes are cut off at top edge.
    #[serde(default)]
    pub head_cut: bool,
}

/// Detected people/subjects for a media file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PeopleData {
    #[serde(default)]
    pub samples: Vec<PeopleSample>,
}

/// What a file's import found wrong with its picture (`ctx.mediaDamage`):
/// decoder errors with the file seconds around them, and where the picture stops when that is
/// before the length the file states.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipDamage {
    pub errors: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<String>,
    #[serde(default)]
    pub spans: Vec<DamageSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stated: Option<f64>,
}

/// File seconds around a run of decoder errors.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DamageSpan {
    pub start: f64,
    pub end: f64,
}

impl ClipDamage {
    /// The file seconds whose picture is not to be trusted, in order.
    pub fn damaged_spans(&self) -> Vec<(f64, f64)> {
        let mut spans: Vec<(f64, f64)> = self.spans.iter().map(|s| (s.start, s.end)).collect();
        if let Some(ends_at) = self.ends_at {
            spans.push((ends_at, f64::INFINITY));
        }
        spans
    }

    /// What is wrong, in one sentence part.
    pub fn text(&self) -> String {
        let seconds = |value: f64| ((value * 100.0).round() / 100.0).to_string();
        let places = self
            .spans
            .iter()
            .take(4)
            .map(|s| format!("{}-{} s", seconds(s.start), seconds(s.end)))
            .collect::<Vec<_>>()
            .join(", ");
        let mut text = format!(
            "{} decode error{}",
            self.errors,
            if self.errors == 1 { "" } else { "s" }
        );
        if !places.is_empty() {
            text.push_str(&format!(" around {places} of the file"));
        }
        if let Some(first) = self.first.as_deref().filter(|first| !first.is_empty()) {
            text.push_str(&format!(" (first: {first})"));
        }
        if let Some(ends_at) = self.ends_at {
            text.push_str(&format!(
                "; the picture stops at {} s of the {} s the file states",
                seconds(ends_at),
                seconds(self.stated.unwrap_or(0.0))
            ));
        }
        text
    }
}

/// Shot span detected in a raw footage file (`ctx.sourceShots`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SourceShotSpan {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub edge_flash: bool,
}

/// One readable line read on a clip frame.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BurnedWordLine {
    pub across: f64,
    pub down: f64,
    pub tall: f64,
    pub words: usize,
    #[serde(default)]
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick: Option<String>,
}

/// One sampled frame of burned-in text lines (`burnedText.words[i]`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BurnedWordFrame {
    pub t: f64,
    #[serde(default)]
    pub lines: Vec<BurnedWordLine>,
}

/// Burned-in mark or subtitle span on a raw footage file (`ctx.burnedMarks` / `ctx.burnedText`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BurnedTextData {
    #[serde(default)]
    pub marks: Vec<[f64; 4]>,
    #[serde(default)]
    pub subtitle_ranges: Vec<[f64; 2]>,
    #[serde(default)]
    pub word_counts: Vec<(f64, usize)>,
    /// Read step in file seconds (default 0.25, `burnedText.step`).
    #[serde(default)]
    pub step: f64,
    /// Structured per-frame burned lines (`burnedText.words`, already filtered for `shaped || screen`).
    #[serde(default)]
    pub word_frames: Vec<BurnedWordFrame>,
}

/// Seen reference moment (`ctx.seenRefs`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SeenRefMoment {
    pub at: f64,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// The words the agent saved with the moment (`seen.words`, library inspire seen).
    #[serde(default)]
    pub words: Option<String>,
}

/// Saved reference metadata (`ctx.seenRefs`, `ctx.rangeRefs`, `ctx.references`, `ctx.closeRefs`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceSpec {
    pub id: String,
    #[serde(default)]
    pub seen: Vec<SeenRefMoment>,
    #[serde(default)]
    pub fingerprint: Option<ReferenceFingerprint>,
    /// What the reference's sound measure heard (`heard`, inspire measure): reference_range's voice row.
    #[serde(default)]
    pub heard: Option<ReferenceHeard>,
    /// The reference's voice is still being measured in the background (`heardPending`).
    #[serde(default)]
    pub heard_pending: bool,
}

/// A saved reference's heard sound (`heard`): the voice spans `[from, to]` in its own seconds and
/// the loudest change of its music.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReferenceHeard {
    #[serde(default)]
    pub voice: Option<Vec<Vec<f64>>>,
    #[serde(default)]
    pub change: Option<HeardChange>,
}

/// The loudest change of a reference's music (`heard.change`), seconds into the reference.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HeardChange {
    #[serde(default)]
    pub at: Option<f64>,
}

/// One line a clip of the scene says (`ctx.clipLines`, the agent's `sceneLines`): the layer's
/// name, the words, the scene seconds and whether the layer plays slowed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClipLineSpec {
    pub layer: String,
    pub text: String,
    pub from: f64,
    pub to: f64,
    #[serde(default)]
    pub slowed: bool,
}

/// One saved spoken line a clip of the scene plays (`ctx.savedLines`, `speech_unplayed`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLineSpec {
    pub layer_id: String,
    #[serde(default)]
    pub layer: String,
    pub text: String,
    pub from: f64,
    pub to: f64,
    #[serde(default)]
    pub slowed: bool,
    #[serde(default)]
    pub partial: bool,
}

/// Measured fingerprint of a saved reference.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceFingerprint {
    #[serde(default)]
    pub brightness: Option<f64>,
    #[serde(default)]
    pub dark_share: Option<f64>,
    #[serde(default)]
    pub contrast: Option<f64>,
    #[serde(default)]
    pub text_entrances_per_10s: Option<f64>,
    #[serde(default)]
    pub text_on_plain: Option<f64>,
    #[serde(default)]
    pub text_share: Option<f64>,
    /// The share of samples with big type (`text.bigShare`: a line at least 3.5% of the height).
    #[serde(default)]
    pub big_share: Option<f64>,
    /// Its text entrances (`text.counts`): how many in all and how many came in word by word.
    #[serde(default)]
    pub entrances: Option<TextEntrances>,
    /// The share of samples with text alone on a plain frame (`text.onlyShare`).
    #[serde(default)]
    pub only_share: Option<f64>,
    /// The share of frame pairs that are still (`motion.stillShare`, optical flow).
    #[serde(default)]
    pub still_share: Option<f64>,
    /// The longest still stretch, seconds (`motion.longestStill.seconds`).
    #[serde(default)]
    pub longest_still: Option<f64>,
    /// The share of frame pairs with the camera moving (`camera.moving`).
    #[serde(default)]
    pub camera_moving: Option<f64>,
    /// The share of cuts that land in motion, with 3 or more cuts (`handoff`).
    #[serde(default)]
    pub cuts_in_motion: Option<f64>,
    #[serde(default)]
    pub shot_lengths: Vec<f64>,
    #[serde(default)]
    pub cuts_per_sec: Option<f64>,
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default)]
    pub persistent_texts: Vec<PersistentRefText>,
}

/// Text entrances counted by how they appear (`text.counts`): all of them, and
/// the ones that came in a word (or a few words) at a time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextEntrances {
    pub total: usize,
    pub words: usize,
}

/// Persistent text box recorded in a reference fingerprint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistentRefText {
    pub text: String,
    pub box_rect: [f64; 4],
}

/// How a program of this video repeats one of a recent video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeenProgramHow {
    /// The same code; comments and spacing aside.
    SameCode,
    /// The same code with other numbers in it.
    OtherNumbers,
    /// Other code that does nearly the same to kino's test card.
    LooksClose,
}

impl SeenProgramHow {
    pub fn words(self) -> &'static str {
        match self {
            Self::SameCode => "the same code as",
            Self::OtherNumbers => "the same code with other numbers as",
            Self::LooksClose => "looks close to",
        }
    }
}

/// A GPU program of this video that a recent video used (`ctx.seen_programs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenProgram {
    pub scene_id: String,
    pub layer_id: String,
    pub name: String,
    pub how: SeenProgramHow,
    pub past_name: String,
    pub project: String,
}

/// House memory entry from another rendered project (`ctx.house`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HouseMemoryEntry {
    pub project_id: String,
    pub name: String,
    #[serde(default)]
    pub rev: u32,
    #[serde(default)]
    pub saved_at: Option<String>,
    #[serde(default)]
    pub sig_version: u32,
    #[serde(default)]
    pub struct_version: u32,
    #[serde(default)]
    pub type_version: u32,
    #[serde(default)]
    pub moments: Vec<HouseMoment>,
    #[serde(default)]
    pub structure: Option<crate::signatures::StructureSignature>,
    #[serde(default)]
    pub r#type: Option<crate::signatures::TypeSignature>,
}

/// One layout moment stored in house memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HouseMoment {
    pub t: f64,
    #[serde(default)]
    pub scene: Option<String>,
    pub sig: crate::signatures::LayoutSignature,
}

/// Script layer issue reported by a renderer on a frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptIssue {
    pub layer_id: String,
    /// `"error"` or `"empty"`.
    pub kind: String,
    #[serde(default)]
    pub message: String,
}

/// Song frequency band hits for `music_follow` (`.bands` sidecar).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongBandHits {
    /// Legacy hit timestamps in scene seconds (used when per-band curves are empty).
    #[serde(default)]
    pub hits: Vec<f64>,
    /// Sample rate (frames per second) of `low`, `mid`, `high` onset curves (typically 30).
    #[serde(default)]
    pub rate: f64,
    /// Low-band (< 150 Hz) onset strengths `0.0..=1.0` at `rate` frames/s in file time.
    #[serde(default)]
    pub low: Vec<f64>,
    /// Mid-band (150..2500 Hz) onset strengths `0.0..=1.0` at `rate` frames/s in file time.
    #[serde(default)]
    pub mid: Vec<f64>,
    /// High-band (>= 2500 Hz) onset strengths `0.0..=1.0` at `rate` frames/s in file time.
    #[serde(default)]
    pub high: Vec<f64>,
}

/// Where a sound file came from.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SoundFile {
    /// Its record names a source or a credit.
    pub credited: bool,
    /// The path it was imported from; empty when not kept.
    pub path: String,
}

/// Optional rich context passed to quality checks.
#[derive(Default)]
pub struct CheckContext<'a> {
    pub output_fps: f64,
    pub real_edit: bool,
    pub video_scene: Option<bool>,
    /// Measure how much of the scene kino made (the report's `made`): the video scene, or the one
    /// scene check was asked about.
    pub measure_made: bool,
    pub brand_fonts: Vec<String>,
    pub style: Option<StyleContext>,
    pub asks: Vec<AskItem>,
    pub length: Option<LengthSpec>,
    pub deck: Option<DeckSpec>,
    pub board: Vec<BoardShot>,
    pub media_sizes: HashMap<String, MediaSize>,
    /// The files kino cut out of another file: each one's `src` and the `src` of that file.
    pub cutouts: HashMap<String, String>,
    pub media_names: HashMap<String, String>,
    pub media_holds: HashMap<String, MediaHolds>,
    /// Where each clip flashes by itself, by its `src`.
    pub clip_flicker: HashMap<String, ClipFlicker>,
    /// Why nobody knows that of a clip, by its `src`.
    pub unread_clips: HashMap<String, Unread>,
    pub speech: Vec<SpeechEntry>,
    /// The lines the scene's clips say (reference_range's voice row names them in its fix).
    pub clip_lines: Vec<ClipLineSpec>,
    /// Saved spoken lines of every enabled clip in the scene, heard or muted (`speech_unplayed`).
    pub saved_lines: Vec<SavedLineSpec>,
    pub people: HashMap<String, PeopleData>,
    pub source_shots: HashMap<String, Vec<SourceShotSpan>>,
    pub media_damage: HashMap<String, ClipDamage>,
    pub burned_text: HashMap<String, BurnedTextData>,
    pub source_looks: HashMap<String, Vec<f64>>,
    pub song_bands: HashMap<String, SongBandHits>,
    /// The measured songs, by `src` (`song_join_defect`, `mid_vocal_chop`).
    pub music_maps: HashMap<String, kino_audio_plan::MusicMap>,
    /// The sound files with a media record, by `src` (`uncredited_synth_sfx`).
    pub sound_files: HashMap<String, SoundFile>,
    pub house: Vec<HouseMemoryEntry>,
    /// The GPU programs of the checked scene that recent videos used.
    pub seen_programs: Vec<SeenProgram>,
    pub reference_signatures: Vec<crate::signatures::LayoutSignature>,
    pub references: Vec<ReferenceSpec>,
    pub range_refs: Vec<ReferenceSpec>,
    pub seen_refs: Vec<ReferenceSpec>,
    pub close_refs: Vec<ReferenceSpec>,
    pub saved_ref_ids: Vec<String>,
    pub saved_ref_count: usize,
    pub sound_search: bool,
    pub origin_subject: Option<String>,
    pub plays_on_by_you: bool,
    pub notes_text: Vec<String>,
    pub waivers: Vec<CheckWaiver>,
    pub frame_provider: Option<&'a dyn crate::pixels::FrameProvider>,
    /// Keeps what a scene's programs were measured to do, so an unchanged scene is not drawn again.
    pub program_store: Option<&'a crate::programs::ProbeStore>,
    /// Where the pictures drawn of programs stay for the next check.
    pub picture_shelf: Option<&'a dyn crate::PictureShelf>,
    pub fonts: Option<&'a kino_text::FontRegistry>,
    /// Draws script layers where nothing else moves, so `held_static` sees their pictures change
    /// (`script_motion.rs`). Without it a script layer counts as still.
    pub script_pictures: Option<&'a dyn crate::script_motion::ScriptPictures>,
    /// Reads optical flow between rendered frames for reference_drift's motion rows (the
    /// measure helper). Given only when a saved reference has motion measures.
    pub flow_reader: Option<&'a dyn crate::flow::FlowReader>,
}

impl<'a> CheckContext<'a> {
    pub fn new() -> Self {
        Self {
            output_fps: 30.0,
            real_edit: true,
            ..Self::default()
        }
    }

    pub fn with_frame_provider(mut self, provider: &'a dyn crate::pixels::FrameProvider) -> Self {
        self.frame_provider = Some(provider);
        self
    }

    pub fn with_fonts(mut self, fonts: &'a kino_text::FontRegistry) -> Self {
        self.fonts = Some(fonts);
        self
    }

    pub fn format_item_name(&self, name: Option<&str>) -> String {
        match name {
            Some(n) if !n.is_empty() => format!("\"{n}\""),
            _ => "a layer".to_string(),
        }
    }
}

/// Options controlling which rules run during a check.
#[derive(Debug, Clone, Default)]
pub struct CheckOptions {
    /// If `Some`, run only these rule codes (also enables `ask_only` rules named here).
    pub codes: Option<Vec<String>>,
    /// Whether to run pixel-based rules (requires `ctx.frame_provider` to be `Some`).
    pub pixels: bool,
    /// Optional explicit sample rate for `CheckView` (defaults to 30 fps, auto-dropping to 15).
    pub sample_fps: Option<f64>,
    /// Whether to enable `stillKey` sample reuse (default `true`).
    pub reuse_still: bool,
}

impl CheckOptions {
    pub fn data_only() -> Self {
        Self {
            codes: None,
            pixels: false,
            sample_fps: None,
            reuse_still: true,
        }
    }

    pub fn full() -> Self {
        Self {
            codes: None,
            pixels: true,
            sample_fps: None,
            reuse_still: true,
        }
    }
}

/// Helper to quote and truncate text to 40 chars.
pub fn quote_text(text: &str) -> String {
    let clean: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() > 40 {
        let mut s: String = clean.chars().take(39).collect();
        s.push('…');
        s
    } else {
        clean
    }
}

/// Helper to extract raw scene info retained on CheckView.
#[derive(Debug, Clone)]
pub struct SceneMeta {
    pub scene: Scene,
    pub cues: Vec<Cue>,
    pub clip_links: Vec<ClipLink>,
    pub sources: Option<Vec<SourceEntry>>,
    pub audio_layers: Vec<Layer>,
    pub video_type: Option<VideoType>,
    pub rhythm: Option<Rhythm>,
    pub background: Option<Paint>,
    pub has_audio: bool,
}

/// Helper to convert `LayerRole` to its canonical lowercase wire string.
pub fn role_str(role: Option<LayerRole>) -> Option<&'static str> {
    role.map(|r| match r {
        LayerRole::Headline => "headline",
        LayerRole::Subhead => "subhead",
        LayerRole::Body => "body",
        LayerRole::Caption => "caption",
        LayerRole::Cta => "cta",
        LayerRole::Label => "label",
        LayerRole::Logo => "logo",
        LayerRole::Hero => "hero",
        LayerRole::Decor => "decor",
        LayerRole::Background => "background",
        LayerRole::Ui => "ui",
        LayerRole::Music => "music",
        LayerRole::Sfx => "sfx",
    })
}

/// One OCR text box measured on a rendered frame (`[x, y, w, h]` top-left normalized 0..1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrBox {
    pub text: String,
    pub bx: [f64; 4],
    #[serde(default)]
    pub confidence: f64,
}

/// A visible text layer expected on a rendered keyframe checkpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectedTextLayer {
    pub layer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub text: String,
    pub bx: [f64; 4],
}

/// A visible non-background overlay layer (text, shape, UI, logo) checked for focal occlusion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectedOverlayLayer {
    pub layer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub bx: [f64; 4],
}

/// Measured local perception facts for one rendered keyframe checkpoint.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FramePerception {
    pub time: f64,
    pub width: u32,
    pub height: u32,
    pub luma_mean: f64,
    pub luma_spread: f64,
    pub blank_or_flat: bool,
    pub corrupt: bool,
    pub expected_content: bool,
    pub ocr_boxes: Vec<OcrBox>,
    pub saliency_boxes: Vec<[f64; 4]>,
    pub face_boxes: Vec<[f64; 4]>,
    pub expected_text: Vec<ExpectedTextLayer>,
    pub expected_overlays: Vec<ExpectedOverlayLayer>,
    pub siglip_embedding_ok: bool,
}

/// Aggregated Tier-3 local perception facts for a scene revision, passed from Layer 4 into Layer 1.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PerceptionFacts {
    pub frames: Vec<FramePerception>,
    pub vision_ran: bool,
    pub siglip_ran: bool,
    pub mean_vector_present: bool,
}
