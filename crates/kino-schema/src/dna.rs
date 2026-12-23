//! Versioned Directing DNA schema (`RefDna` -> `DirectionDna`) for reference-video learning,
//! aspect-based transfer, and style-space diversity scoring.
//!
//! All persisted structs use `#[serde(default)]` so forward-compatible fields can be added
//! without migrating existing cache or agent-state files.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Current schema version for cached `RefDna` and composed `DirectionDna` records.
pub const REF_DNA_VERSION: u32 = 1;

/// Fixed dimensionality of [`DnaStyleVector::as_array`].
pub const DNA_STYLE_DIM: usize = 24;

/// Structural act role within a video's narrative and pacing arc.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ActRole {
    #[default]
    Intro,
    Build,
    Turn,
    Drop,
    Breath,
    Climax,
    Outro,
}

impl ActRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Intro => "intro",
            Self::Build => "build",
            Self::Turn => "turn",
            Self::Drop => "drop",
            Self::Breath => "breath",
            Self::Climax => "climax",
            Self::Outro => "outro",
        }
    }
}

/// Visual framing / shot-scale classification.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ShotScale {
    Ecu,
    Cu,
    Mcu,
    #[default]
    Ms,
    Ws,
    Ui,
    Graphic,
    TextCard,
}

impl ShotScale {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ecu => "ecu",
            Self::Cu => "cu",
            Self::Mcu => "mcu",
            Self::Ms => "ms",
            Self::Ws => "ws",
            Self::Ui => "ui",
            Self::Graphic => "graphic",
            Self::TextCard => "text-card",
        }
    }
}

/// Dominant camera motion class for a shot.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum CameraMoveKind {
    #[default]
    Static,
    Push,
    Pull,
    Pan,
    Whip,
    Handheld,
    SpeedRamp,
}

impl CameraMoveKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Push => "push",
            Self::Pull => "pull",
            Self::Pan => "pan",
            Self::Whip => "whip",
            Self::Handheld => "handheld",
            Self::SpeedRamp => "speed-ramp",
        }
    }
}

/// Classified cut / transition grammar between shots.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum TransitionKind {
    #[default]
    HardCut,
    CutInMotion,
    DipBlack,
    Flash,
    Dissolve,
    WhipPan,
    ZoomThrough,
    MaskWipe,
    MatchCut,
}

impl TransitionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HardCut => "hard-cut",
            Self::CutInMotion => "cut-in-motion",
            Self::DipBlack => "dip-black",
            Self::Flash => "flash",
            Self::Dissolve => "dissolve",
            Self::WhipPan => "whip-pan",
            Self::ZoomThrough => "zoom-through",
            Self::MaskWipe => "mask-wipe",
            Self::MatchCut => "match-cut",
        }
    }

    pub const fn is_optical(self) -> bool {
        matches!(
            self,
            Self::DipBlack
                | Self::Flash
                | Self::WhipPan
                | Self::ZoomThrough
                | Self::MaskWipe
                | Self::MatchCut
        )
    }
}

/// Overall luminance / chromatic polarity of a color world.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum GradePolarity {
    Dark,
    Light,
    Chromatic,
    #[default]
    Neutral,
}

impl GradePolarity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Chromatic => "chromatic",
            Self::Neutral => "neutral",
        }
    }
}

/// Dominant screen zone where text anchors in a reference.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum TypeAnchorZone {
    Top,
    #[default]
    Center,
    Bottom,
    Left,
    Right,
    Edge,
}

/// Dominant backing treatment behind on-screen typography.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum TypeBackdropStyle {
    #[default]
    None,
    Scrim,
    Cutout,
    Card,
}

/// Dominant text entrance / reveal kinematics.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum TypeRevealKind {
    #[default]
    Whole,
    Words,
    Letters,
    Slides,
    Grows,
    Clip,
}

/// Perceptual Oklab color coordinate for a tonal band (shadows, midtones, or highlights).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OklabBand {
    pub l: f32,
    pub a: f32,
    pub b: f32,
}

impl OklabBand {
    pub const fn new(l: f32, a: f32, b: f32) -> Self {
        Self { l, a, b }
    }
}

/// Per-act tonal shift relative to or characterizing an act's color atmosphere.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GradeActTint {
    pub role: ActRole,
    pub shadows: OklabBand,
    pub midtones: OklabBand,
    pub highlights: OklabBand,
    pub chroma: f32,
    pub contrast_s: f32,
}

/// Normalized act-level pacing, motion, graphic density, and loudness summary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ActDna {
    pub role: ActRole,
    pub start_frac: f32,
    pub end_frac: f32,
    pub cuts_per_10s: f32,
    pub shot_len_p10: f32,
    pub shot_len_p50: f32,
    pub shot_len_p90: f32,
    pub motion_energy: f32,
    pub graphic_ratio: f32,
    pub loudness_lufs: f32,
}

/// Parameterized per-shot camera trajectory extracted from optical flow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CameraCurveDna {
    pub kind: CameraMoveKind,
    pub tx_start: f32,
    pub tx_mid: f32,
    pub tx_end: f32,
    pub ty_start: f32,
    pub ty_mid: f32,
    pub ty_end: f32,
    pub zoom_start: f32,
    pub zoom_mid: f32,
    pub zoom_end: f32,
    pub rot_deg: f32,
    pub easing: String,
}

impl Default for CameraCurveDna {
    fn default() -> Self {
        Self {
            kind: CameraMoveKind::Static,
            tx_start: 0.0,
            tx_mid: 0.0,
            tx_end: 0.0,
            ty_start: 0.0,
            ty_mid: 0.0,
            ty_end: 0.0,
            zoom_start: 1.0,
            zoom_mid: 1.0,
            zoom_end: 1.0,
            rot_deg: 0.0,
            easing: String::new(),
        }
    }
}

/// Per-shot framing, composition, camera trajectory, and local Oklab tonal stats.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ShotDna {
    pub start_s: f32,
    pub dur_s: f32,
    pub scale: ShotScale,
    pub saliency_x: f32,
    pub saliency_y: f32,
    pub subject_cover: f32,
    pub face_cover: f32,
    pub graphic_ratio: f32,
    pub camera: CameraCurveDna,
    pub oklab_l: f32,
    pub oklab_a: f32,
    pub oklab_b: f32,
    pub contrast: f32,
}

/// Classified cut or optical transition at a shot boundary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TransitionDna {
    pub at_s: f32,
    pub kind: TransitionKind,
    pub dur_s: f32,
    pub dir_x: f32,
    pub dir_y: f32,
    pub luma_peak: f32,
    pub continuity_score: f32,
}

/// Global and per-act Oklab color palette and optical atmosphere signature.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GradeDna {
    pub shadows: OklabBand,
    pub midtones: OklabBand,
    pub highlights: OklabBand,
    pub chroma: f32,
    pub black_lift: f32,
    pub white_rolloff: f32,
    pub split_tone_hue_deg: f32,
    pub contrast_s: f32,
    pub softness: f32,
    pub halation: f32,
    pub grain: f32,
    pub polarity: GradePolarity,
    pub per_act: Vec<GradeActTint>,
    /// Nobody asked for this look: footage keeps its own colors under a light touch of it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_colors: bool,
}

/// Ink-geometry typography vector, hierarchy scale, placement, and reveal signature.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TypeDna {
    pub weight: f32,
    pub width: f32,
    pub slant: f32,
    pub corners: f32,
    pub contrast: f32,
    pub rough: f32,
    pub dots: f32,
    pub display_height_frac: f32,
    pub caption_height_frac: f32,
    pub lowercase_share: f32,
    pub anchor_zone: TypeAnchorZone,
    pub backdrop_style: TypeBackdropStyle,
    pub dominant_reveal: TypeRevealKind,
    pub text_share: f32,
    pub hold_median_s: f32,
}

/// Cut-aligned sound accent with optional 512-d CLAP acoustic prototype vector.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AccentDna {
    pub offset_from_cut_s: f32,
    pub dur_s: f32,
    pub rel_db: f32,
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clap_vec: Vec<f32>,
}

/// Rhythmic, loudness, J/L-cut overlap, and SFX accent blueprint extracted from audio.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SoundDna {
    pub bpm: f32,
    pub beat_lock_ratio: f32,
    pub beat_phase_ms: f32,
    pub jl_lead_ms: f32,
    pub jl_trail_ms: f32,
    /// Duration or normalized intensity of pre-drop silence/dropout (0.0 when absent).
    pub dropout_before_drop: f32,
    pub integrated_lufs: f32,
    pub dynamic_range_lu: f32,
    pub accents: Vec<AccentDna>,
}

/// High-salience directing move extracted from a studied reference.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExtractedMove {
    pub act_role: ActRole,
    pub beat_role: String,
    pub shot_scale: ShotScale,
    pub camera_kind: CameraMoveKind,
    pub transition_kind: TransitionKind,
    pub fx_tags: Vec<String>,
    pub type_reveal: TypeRevealKind,
    pub sfx_label: String,
}

/// Compact fixed-size 6-axis style fingerprint for Active Recall repulsion and diversity scoring.
///
/// Axes covered:
/// 1. Pacing and rhythm (`cuts_per_10s`, `shot_len_median_s`, `pacing_variance`, `motion_energy`)
/// 2. Color and optical grade (`grade_l`, `grade_a`, `grade_b`, `chroma`, `contrast_s`, `optics_level`)
/// 3. Typography and graphic density (`type_weight`, `type_width`, `type_contrast`,
///    `display_height_frac`, `text_share`, `graphic_ratio`)
/// 4. Transition grammar (`hard_cut_share`, `optical_transition_share`, `dissolve_share`)
/// 5. Camera language (`static_camera_share`, `dynamic_camera_share`, `handheld_share`)
/// 6. Sound and rhythm lock (`bpm`, `beat_lock_ratio`)
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DnaStyleVector {
    pub cuts_per_10s: f32,
    pub shot_len_median_s: f32,
    pub pacing_variance: f32,
    pub motion_energy: f32,
    pub grade_l: f32,
    pub grade_a: f32,
    pub grade_b: f32,
    pub chroma: f32,
    pub contrast_s: f32,
    pub optics_level: f32,
    pub type_weight: f32,
    pub type_width: f32,
    pub type_contrast: f32,
    pub display_height_frac: f32,
    pub text_share: f32,
    pub graphic_ratio: f32,
    pub hard_cut_share: f32,
    pub optical_transition_share: f32,
    pub dissolve_share: f32,
    pub static_camera_share: f32,
    pub dynamic_camera_share: f32,
    pub handheld_share: f32,
    pub bpm: f32,
    pub beat_lock_ratio: f32,
}

fn sanitize_f32(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn norm_unit(v: f32, scale: f32) -> f32 {
    if scale <= 0.0 {
        return 0.0;
    }
    (sanitize_f32(v) / scale).clamp(-1.5, 1.5)
}

impl DnaStyleVector {
    /// Normalize all 24 style dimensions onto comparable unit scales so no single axis dominates
    /// distance calculations.
    pub fn as_array(&self) -> [f32; DNA_STYLE_DIM] {
        [
            norm_unit(self.cuts_per_10s, 15.0),
            norm_unit(self.shot_len_median_s, 4.0),
            norm_unit(self.pacing_variance, 2.0),
            norm_unit(self.motion_energy, 1.0),
            norm_unit(self.grade_l, 1.0),
            norm_unit(self.grade_a, 0.3),
            norm_unit(self.grade_b, 0.3),
            norm_unit(self.chroma, 0.3),
            norm_unit(self.contrast_s, 1.0),
            norm_unit(self.optics_level, 1.0),
            norm_unit(self.type_weight, 1.0),
            norm_unit(self.type_width, 1.0),
            norm_unit(self.type_contrast, 1.0),
            norm_unit(self.display_height_frac, 0.35),
            norm_unit(self.text_share, 1.0),
            norm_unit(self.graphic_ratio, 1.0),
            norm_unit(self.hard_cut_share, 1.0),
            norm_unit(self.optical_transition_share, 1.0),
            norm_unit(self.dissolve_share, 1.0),
            norm_unit(self.static_camera_share, 1.0),
            norm_unit(self.dynamic_camera_share, 1.0),
            norm_unit(self.handheld_share, 1.0),
            norm_unit(self.bpm, 180.0),
            norm_unit(self.beat_lock_ratio, 1.0),
        ]
    }

    /// Root-mean-square Euclidean distance over the normalized feature array (`0.0` when equal).
    pub fn euclidean_distance(&self, other: &Self) -> f32 {
        let a = self.as_array();
        let b = other.as_array();
        let sum_sq: f32 = a
            .iter()
            .zip(b.iter())
            .map(|(x, y)| {
                let d = x - y;
                d * d
            })
            .sum();
        (sum_sq / DNA_STYLE_DIM as f32).sqrt()
    }

    /// Cosine distance (`1.0 - cos_sim`) in `[0.0, 2.0]`. Returns `0.0` if both vectors are zero
    /// and `1.0` if exactly one vector is zero.
    pub fn cosine_distance(&self, other: &Self) -> f32 {
        let a = self.as_array();
        let b = other.as_array();
        let mut dot = 0.0_f32;
        let mut na = 0.0_f32;
        let mut nb = 0.0_f32;
        for (x, y) in a.iter().zip(b.iter()) {
            dot += x * y;
            na += x * x;
            nb += y * y;
        }
        let eps = 1e-12_f32;
        if na <= eps && nb <= eps {
            return 0.0;
        }
        if na <= eps || nb <= eps {
            return 1.0;
        }
        let cos = (dot / (na.sqrt() * nb.sqrt())).clamp(-1.0, 1.0);
        (1.0 - cos).max(0.0)
    }

    /// Combined style distance blending normalized Euclidean magnitude and cosine direction
    /// (`0.0` for identical vectors; symmetric; finite for all inputs).
    pub fn distance(&self, other: &Self) -> f32 {
        0.6 * self.euclidean_distance(other) + 0.4 * self.cosine_distance(other)
    }

    /// Compute a compact style fingerprint from a full [`RefDna`].
    pub fn from_ref_dna(dna: &RefDna) -> Self {
        let transition_weights = transition_distribution(&dna.transitions);
        let camera_weights = camera_distribution(&dna.shots);
        Self::from_parts(
            &dna.arc,
            &dna.grade,
            &dna.typography,
            &dna.sound,
            &transition_weights,
            &camera_weights,
        )
    }

    /// Compute a compact style fingerprint from a resolved [`DirectionDna`].
    pub fn from_direction_dna(dna: &DirectionDna) -> Self {
        Self::from_parts(
            &dna.arc,
            &dna.grade,
            &dna.typography,
            &dna.sound,
            &dna.transition_weights,
            &dna.camera_weights,
        )
    }

    fn from_parts(
        arc: &[ActDna],
        grade: &GradeDna,
        typography: &TypeDna,
        sound: &SoundDna,
        transition_weights: &BTreeMap<TransitionKind, f32>,
        camera_weights: &BTreeMap<CameraMoveKind, f32>,
    ) -> Self {
        let act_count = arc.len() as f32;
        let (cuts_per_10s, shot_len_median_s, pacing_variance, motion_energy, graphic_ratio) =
            if act_count > 0.0 {
                let avg = |f: fn(&ActDna) -> f32| arc.iter().map(f).sum::<f32>() / act_count;
                let cuts = avg(|a| sanitize_f32(a.cuts_per_10s));
                let p50 = avg(|a| sanitize_f32(a.shot_len_p50));
                let p10 = avg(|a| sanitize_f32(a.shot_len_p10));
                let p90 = avg(|a| sanitize_f32(a.shot_len_p90));
                let var = if p50 > 1e-4 {
                    ((p90 - p10).max(0.0) / p50).clamp(0.0, 3.0)
                } else {
                    0.0
                };
                (
                    cuts,
                    p50,
                    var,
                    avg(|a| sanitize_f32(a.motion_energy)),
                    avg(|a| sanitize_f32(a.graphic_ratio)),
                )
            } else {
                (0.0, 0.0, 0.0, 0.0, 0.0)
            };

        let hard_cut_share = transition_weights
            .get(&TransitionKind::HardCut)
            .copied()
            .unwrap_or(0.0);
        let dissolve_share = transition_weights
            .get(&TransitionKind::Dissolve)
            .copied()
            .unwrap_or(0.0);
        let optical_transition_share: f32 = transition_weights
            .iter()
            .filter(|(k, _)| k.is_optical())
            .map(|(_, v)| sanitize_f32(*v))
            .sum();

        let static_camera_share = camera_weights
            .get(&CameraMoveKind::Static)
            .copied()
            .unwrap_or(0.0);
        let handheld_share = camera_weights
            .get(&CameraMoveKind::Handheld)
            .copied()
            .unwrap_or(0.0);
        let dynamic_camera_share: f32 = camera_weights
            .iter()
            .filter(|(k, _)| !matches!(k, CameraMoveKind::Static | CameraMoveKind::Handheld))
            .map(|(_, v)| sanitize_f32(*v))
            .sum();

        let optics_level = ((sanitize_f32(grade.softness)
            + sanitize_f32(grade.halation)
            + sanitize_f32(grade.grain))
            / 3.0)
            .clamp(0.0, 1.0);

        Self {
            cuts_per_10s,
            shot_len_median_s,
            pacing_variance,
            motion_energy,
            grade_l: sanitize_f32(grade.midtones.l),
            grade_a: sanitize_f32(grade.midtones.a),
            grade_b: sanitize_f32(grade.midtones.b),
            chroma: sanitize_f32(grade.chroma),
            contrast_s: sanitize_f32(grade.contrast_s),
            optics_level,
            type_weight: sanitize_f32(typography.weight),
            type_width: sanitize_f32(typography.width),
            type_contrast: sanitize_f32(typography.contrast),
            display_height_frac: sanitize_f32(typography.display_height_frac),
            text_share: sanitize_f32(typography.text_share),
            graphic_ratio,
            hard_cut_share,
            optical_transition_share,
            dissolve_share,
            static_camera_share,
            dynamic_camera_share,
            handheld_share,
            bpm: sanitize_f32(sound.bpm),
            beat_lock_ratio: sanitize_f32(sound.beat_lock_ratio),
        }
    }
}

/// Complete directing DNA extracted from one studied reference video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RefDna {
    pub version: u32,
    pub ref_id: String,
    pub source_size: u64,
    pub source_mtime: i64,
    pub duration_s: f32,
    pub fps: f32,
    pub arc: Vec<ActDna>,
    pub shots: Vec<ShotDna>,
    pub transitions: Vec<TransitionDna>,
    pub grade: GradeDna,
    pub typography: TypeDna,
    pub sound: SoundDna,
    pub moves: Vec<ExtractedMove>,
    pub style_vec: DnaStyleVector,
    pub richness_score: f32,
}

impl Default for RefDna {
    fn default() -> Self {
        Self {
            version: REF_DNA_VERSION,
            ref_id: String::new(),
            source_size: 0,
            source_mtime: 0,
            duration_s: 0.0,
            fps: 0.0,
            arc: Vec::new(),
            shots: Vec::new(),
            transitions: Vec::new(),
            grade: GradeDna::default(),
            typography: TypeDna::default(),
            sound: SoundDna::default(),
            moves: Vec::new(),
            style_vec: DnaStyleVector::default(),
            richness_score: 0.0,
        }
    }
}

impl RefDna {
    /// Recompute and update `self.style_vec` from the extracted sub-structures.
    pub fn refresh_style_vec(&mut self) {
        self.style_vec = DnaStyleVector::from_ref_dna(self);
    }
}

/// Composable project directing contract combining 1..=3 `RefDna` sources by aspect.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DirectionDna {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pacing_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_ref: Option<String>,
    pub arc: Vec<ActDna>,
    pub grade: GradeDna,
    pub typography: TypeDna,
    pub sound: SoundDna,
    pub transition_weights: BTreeMap<TransitionKind, f32>,
    pub camera_weights: BTreeMap<CameraMoveKind, f32>,
    pub moves: Vec<ExtractedMove>,
    pub style_vec: DnaStyleVector,
    pub narrative_form: String,
    pub world_polarity: GradePolarity,
    pub seed_id: String,
}

impl Default for DirectionDna {
    fn default() -> Self {
        Self {
            version: REF_DNA_VERSION,
            pacing_ref: None,
            grade_ref: None,
            type_ref: None,
            sound_ref: None,
            arc: Vec::new(),
            grade: GradeDna::default(),
            typography: TypeDna::default(),
            sound: SoundDna::default(),
            transition_weights: BTreeMap::new(),
            camera_weights: BTreeMap::new(),
            moves: Vec::new(),
            style_vec: DnaStyleVector::default(),
            narrative_form: String::new(),
            world_polarity: GradePolarity::Neutral,
            seed_id: String::new(),
        }
    }
}

impl DirectionDna {
    /// Compose a project directing contract from up to four aspect-specific reference sources
    /// (typically 1 to 3 distinct `RefDna` records).
    pub fn from_aspects(
        pacing: Option<&RefDna>,
        grade: Option<&RefDna>,
        typography: Option<&RefDna>,
        sound: Option<&RefDna>,
    ) -> Self {
        let mut dir = Self::default();
        if let Some(p) = pacing {
            dir.pacing_ref = Some(p.ref_id.clone());
            dir.arc = p.arc.clone();
            dir.transition_weights = transition_distribution(&p.transitions);
            dir.camera_weights = camera_distribution(&p.shots);
            dir.moves = p.moves.clone();
        }
        if let Some(g) = grade {
            dir.grade_ref = Some(g.ref_id.clone());
            dir.grade = g.grade.clone();
            dir.world_polarity = g.grade.polarity;
        }
        if let Some(t) = typography {
            dir.type_ref = Some(t.ref_id.clone());
            dir.typography = t.typography.clone();
        }
        if let Some(s) = sound {
            dir.sound_ref = Some(s.ref_id.clone());
            dir.sound = s.sound.clone();
        }
        dir.style_vec = DnaStyleVector::from_direction_dna(&dir);
        dir
    }

    /// Return a compact copy with raw 512-d CLAP vectors stripped so agent-state files remain small.
    pub fn compact_for_state(&self) -> Self {
        let mut copy = self.clone();
        for accent in &mut copy.sound.accents {
            accent.clap_vec.clear();
        }
        copy
    }
}

/// Compute normalized transition weights summing to `1.0` from a shot-boundary list.
pub fn transition_distribution(transitions: &[TransitionDna]) -> BTreeMap<TransitionKind, f32> {
    let mut counts: BTreeMap<TransitionKind, u32> = BTreeMap::new();
    for t in transitions {
        *counts.entry(t.kind).or_insert(0) += 1;
    }
    let total = transitions.len() as f32;
    if total <= 0.0 {
        return BTreeMap::new();
    }
    counts
        .into_iter()
        .map(|(k, c)| (k, c as f32 / total))
        .collect()
}

/// Compute normalized camera-motion weights summing to `1.0` from a shot list.
pub fn camera_distribution(shots: &[ShotDna]) -> BTreeMap<CameraMoveKind, f32> {
    let mut counts: BTreeMap<CameraMoveKind, u32> = BTreeMap::new();
    for s in shots {
        *counts.entry(s.camera.kind).or_insert(0) += 1;
    }
    let total = shots.len() as f32;
    if total <= 0.0 {
        return BTreeMap::new();
    }
    counts
        .into_iter()
        .map(|(k, c)| (k, c as f32 / total))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ref_dna(ref_id: &str, dark: bool) -> RefDna {
        let mut dna = RefDna {
            version: REF_DNA_VERSION,
            ref_id: ref_id.to_string(),
            source_size: 12_345_678,
            source_mtime: 1_735_000_000,
            duration_s: 48.5,
            fps: 24.0,
            arc: vec![
                ActDna {
                    role: ActRole::Intro,
                    start_frac: 0.0,
                    end_frac: 0.25,
                    cuts_per_10s: if dark { 4.0 } else { 9.0 },
                    shot_len_p10: 0.8,
                    shot_len_p50: if dark { 2.2 } else { 0.9 },
                    shot_len_p90: 3.4,
                    motion_energy: if dark { 0.25 } else { 0.8 },
                    graphic_ratio: if dark { 0.15 } else { 0.65 },
                    loudness_lufs: -18.0,
                },
                ActDna {
                    role: ActRole::Drop,
                    start_frac: 0.25,
                    end_frac: 0.75,
                    cuts_per_10s: if dark { 8.0 } else { 14.0 },
                    shot_len_p10: 0.35,
                    shot_len_p50: if dark { 1.1 } else { 0.55 },
                    shot_len_p90: 2.0,
                    motion_energy: if dark { 0.55 } else { 0.95 },
                    graphic_ratio: if dark { 0.25 } else { 0.75 },
                    loudness_lufs: -11.5,
                },
            ],
            shots: vec![
                ShotDna {
                    start_s: 0.0,
                    dur_s: 1.8,
                    scale: ShotScale::Ws,
                    saliency_x: 0.5,
                    saliency_y: 0.45,
                    subject_cover: 0.42,
                    face_cover: 0.08,
                    graphic_ratio: 0.15,
                    camera: CameraCurveDna {
                        kind: if dark {
                            CameraMoveKind::Push
                        } else {
                            CameraMoveKind::Whip
                        },
                        tx_start: 0.0,
                        tx_mid: 0.02,
                        tx_end: 0.04,
                        ty_start: 0.0,
                        ty_mid: -0.01,
                        ty_end: -0.02,
                        zoom_start: 1.0,
                        zoom_mid: 1.06,
                        zoom_end: 1.12,
                        rot_deg: 0.5,
                        easing: "ease-out".to_string(),
                    },
                    oklab_l: if dark { 0.22 } else { 0.84 },
                    oklab_a: if dark { -0.02 } else { 0.09 },
                    oklab_b: if dark { -0.05 } else { 0.12 },
                    contrast: 0.68,
                },
                ShotDna {
                    start_s: 1.8,
                    dur_s: 0.7,
                    scale: ShotScale::TextCard,
                    saliency_x: 0.5,
                    saliency_y: 0.5,
                    subject_cover: 0.3,
                    face_cover: 0.0,
                    graphic_ratio: 0.9,
                    camera: CameraCurveDna {
                        kind: CameraMoveKind::SpeedRamp,
                        zoom_start: 1.0,
                        zoom_mid: 1.25,
                        zoom_end: 1.0,
                        easing: "whip".to_string(),
                        ..CameraCurveDna::default()
                    },
                    oklab_l: if dark { 0.18 } else { 0.91 },
                    oklab_a: 0.01,
                    oklab_b: 0.02,
                    contrast: 0.85,
                },
            ],
            transitions: vec![
                TransitionDna {
                    at_s: 1.8,
                    kind: if dark {
                        TransitionKind::DipBlack
                    } else {
                        TransitionKind::WhipPan
                    },
                    dur_s: 0.35,
                    dir_x: 1.0,
                    dir_y: 0.0,
                    luma_peak: 0.1,
                    continuity_score: 0.82,
                },
                TransitionDna {
                    at_s: 2.5,
                    kind: TransitionKind::CutInMotion,
                    dur_s: 0.0,
                    dir_x: 0.0,
                    dir_y: 0.0,
                    luma_peak: 0.5,
                    continuity_score: 0.91,
                },
            ],
            grade: GradeDna {
                shadows: OklabBand::new(if dark { 0.10 } else { 0.45 }, -0.01, -0.03),
                midtones: OklabBand::new(if dark { 0.28 } else { 0.82 }, 0.02, 0.06),
                highlights: OklabBand::new(0.92, 0.01, 0.03),
                chroma: if dark { 0.07 } else { 0.21 },
                black_lift: 0.04,
                white_rolloff: 0.12,
                split_tone_hue_deg: 215.0,
                contrast_s: if dark { 0.72 } else { 0.42 },
                softness: if dark { 0.35 } else { 0.08 },
                halation: if dark { 0.45 } else { 0.05 },
                grain: if dark { 0.38 } else { 0.04 },
                polarity: if dark {
                    GradePolarity::Dark
                } else {
                    GradePolarity::Light
                },
                per_act: vec![GradeActTint {
                    role: ActRole::Drop,
                    shadows: OklabBand::new(0.12, 0.01, -0.02),
                    midtones: OklabBand::new(0.35, 0.03, 0.04),
                    highlights: OklabBand::new(0.95, 0.02, 0.05),
                    chroma: 0.14,
                    contrast_s: 0.8,
                }],
                own_colors: false,
            },
            typography: TypeDna {
                weight: if dark { 0.35 } else { 0.88 },
                width: if dark { 0.72 } else { 0.44 },
                slant: 0.05,
                corners: 0.2,
                contrast: 0.55,
                rough: 0.1,
                dots: 0.0,
                display_height_frac: if dark { 0.11 } else { 0.24 },
                caption_height_frac: 0.045,
                lowercase_share: if dark { 0.75 } else { 0.1 },
                anchor_zone: TypeAnchorZone::Bottom,
                backdrop_style: TypeBackdropStyle::Scrim,
                dominant_reveal: TypeRevealKind::Words,
                text_share: if dark { 0.22 } else { 0.58 },
                hold_median_s: 1.4,
            },
            sound: SoundDna {
                bpm: if dark { 92.0 } else { 138.0 },
                beat_lock_ratio: if dark { 0.45 } else { 0.92 },
                beat_phase_ms: -18.0,
                jl_lead_ms: 320.0,
                jl_trail_ms: 210.0,
                dropout_before_drop: 0.35,
                integrated_lufs: -13.5,
                dynamic_range_lu: 7.4,
                accents: vec![AccentDna {
                    offset_from_cut_s: -0.08,
                    dur_s: 0.42,
                    rel_db: -3.0,
                    label: "air-whoosh".to_string(),
                    clap_vec: vec![0.1, -0.2, 0.3, 0.4],
                }],
            },
            moves: vec![ExtractedMove {
                act_role: ActRole::Drop,
                beat_role: "downbeat".to_string(),
                shot_scale: ShotScale::TextCard,
                camera_kind: CameraMoveKind::Push,
                transition_kind: TransitionKind::WhipPan,
                fx_tags: vec!["halation".to_string(), "grain".to_string()],
                type_reveal: TypeRevealKind::Letters,
                sfx_label: "air-whoosh".to_string(),
            }],
            style_vec: DnaStyleVector::default(),
            richness_score: 0.86,
        };
        dna.refresh_style_vec();
        dna
    }

    #[test]
    fn ref_dna_and_direction_dna_roundtrip_serde() {
        let ref_a = sample_ref_dna("yt:ref-a", true);
        let ref_b = sample_ref_dna("yt:ref-b", false);

        let json_a = serde_json::to_string(&ref_a).expect("serialize RefDna");
        let back_a: RefDna = serde_json::from_str(&json_a).expect("deserialize RefDna");
        assert_eq!(back_a, ref_a);

        // Verify kebab-case enum wire values match the specification.
        assert!(json_a.contains("\"text-card\""));
        assert!(json_a.contains("\"speed-ramp\""));
        assert!(json_a.contains("\"dip-black\""));
        assert!(json_a.contains("\"cut-in-motion\""));
        assert!(json_a.contains("\"whip-pan\""));

        // Verify `#[serde(default)]` handles empty / partial JSON cleanly.
        let empty_ref: RefDna = serde_json::from_str("{}").expect("empty RefDna");
        assert_eq!(empty_ref.version, REF_DNA_VERSION);
        assert_eq!(empty_ref.shots.len(), 0);
        let empty_cam: CameraCurveDna = serde_json::from_str("{}").expect("empty CameraCurveDna");
        assert_eq!(empty_cam.zoom_start, 1.0);
        assert_eq!(empty_cam.zoom_mid, 1.0);
        assert_eq!(empty_cam.zoom_end, 1.0);

        // Compose DirectionDna across multiple references by aspect and roundtrip it.
        let mut dir =
            DirectionDna::from_aspects(Some(&ref_a), Some(&ref_b), Some(&ref_b), Some(&ref_a));
        dir.narrative_form = "problem-proof-payoff".to_string();
        dir.seed_id = "seed-01".to_string();
        assert_eq!(dir.pacing_ref.as_deref(), Some("yt:ref-a"));
        assert_eq!(dir.grade_ref.as_deref(), Some("yt:ref-b"));
        assert_eq!(dir.type_ref.as_deref(), Some("yt:ref-b"));
        assert_eq!(dir.sound_ref.as_deref(), Some("yt:ref-a"));
        assert_eq!(dir.world_polarity, GradePolarity::Light);

        let dir_json = serde_json::to_string(&dir).expect("serialize DirectionDna");
        let dir_back: DirectionDna =
            serde_json::from_str(&dir_json).expect("deserialize DirectionDna");
        assert_eq!(dir_back, dir);

        // Compact copy strips heavy CLAP vectors while keeping labels and timing.
        let compact = dir.compact_for_state();
        assert!(compact.sound.accents[0].clap_vec.is_empty());
        assert_eq!(compact.sound.accents[0].label, "air-whoosh");
        let compact_json = serde_json::to_string(&compact).expect("serialize compact");
        assert!(!compact_json.contains("clapVec"));
    }

    #[test]
    fn style_vector_distance_invariants() {
        let dark = sample_ref_dna("yt:dark", true).style_vec;
        let bright = sample_ref_dna("yt:bright", false).style_vec;
        let zero = DnaStyleVector::default();

        // Identity and symmetry.
        assert_eq!(dark.distance(&dark), 0.0);
        assert_eq!(zero.distance(&zero), 0.0);
        assert!((dark.distance(&bright) - bright.distance(&dark)).abs() < 1e-6);

        // Contrasting styles have a substantial positive distance; zero vs non-zero is finite.
        let contrast_dist = dark.distance(&bright);
        assert!(
            contrast_dist > 0.25,
            "expected contrasting references to diverge in style space, got {contrast_dist}"
        );
        let zero_dist = zero.distance(&dark);
        assert!(zero_dist.is_finite() && zero_dist > 0.0);

        // Small tweak stays closer than a contrasting reference.
        let mut nearby = dark;
        nearby.bpm += 4.0;
        nearby.cuts_per_10s += 0.5;
        let near_dist = dark.distance(&nearby);
        assert!(near_dist > 0.0);
        assert!(
            near_dist < contrast_dist * 0.25,
            "near_dist={near_dist} should be much smaller than contrast_dist={contrast_dist}"
        );
    }
}
