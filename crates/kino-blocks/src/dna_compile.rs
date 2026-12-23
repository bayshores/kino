//! Pure Layer-1 Directing Blueprint Compiler (`DirectionDna` -> `Vec<Operation>`).
//!
//! Compiles a project [`DirectionDna`] along with user clip metadata, music sections/beat grid,
//! resolved open-foundry typography, and CLAP-matched SFX targets into deterministic engine
//! operations (`add_scene`/`update_scene`, `add_layer`, `add_animation`, `set_cues`) ready for
//! `kino_ops::apply_operations`.
//!
//! Strictly pure Layer-1: zero ML, zero store/filesystem I/O. All ML/media/font/SFX lookups are
//! resolved in `kino-agent` before calling [`compile_direction_dna`].

use std::collections::{BTreeMap, HashSet};

use kino_audio_plan::sfx::{SfxChoreographySpec, build_layered_sfx_hit};
use kino_geom::paint::contrast_ratio;
use kino_schema::{
    ActDna, ActRole, CameraMoveKind, DirectionDna, GradeActTint, GradeDna, GradePolarity,
    OklabBand, ShotScale, SoundDna, TransitionKind, TypeAnchorZone, TypeBackdropStyle, TypeDna,
    TypeRevealKind,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::BlocksError;
use crate::formats::safe_zone_for;
use crate::scene::moves::kit::assert_effect_has;

/// Engine operation value consumed directly by `kino_ops::apply_operations`.
pub type Operation = Value;

const OPT_ACCEL: [f64; 4] = [0.55, 0.0, 0.9, 0.2];
const OPT_INERTIA: [f64; 4] = [0.12, 0.86, 0.22, 1.0];
const OPT_SMOOTH: [f64; 4] = [0.4, 0.0, 0.2, 1.0];
const OPT_EASE_OUT: [f64; 4] = [0.22, 1.0, 0.36, 1.0];

const MIN_SHOT_SECONDS: f64 = 0.38;
const ANTI_METRONOME_MIN_CV: f64 = 0.45;
const ANTI_COPY_MIN_DELTA_S: f64 = 0.085;

/// Analyzed metadata for one user clip available for shot casting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DnaClipMeta {
    pub id: String,
    pub src: String,
    pub name: String,
    pub dur_s: f64,
    pub width: f64,
    pub height: f64,
    pub scale: ShotScale,
    pub motion: f32,
    /// Normalized subject/face boxes `[x, y, w, h]` in `0.0..=1.0`.
    pub faces: Vec<[f64; 4]>,
    pub luma: f32,
    /// Speech spans `(start_s, end_s)` inside the source file.
    pub speech_spans: Vec<(f64, f64)>,
    pub has_audio: bool,
    pub in_s: Option<f64>,
    pub out_s: Option<f64>,
}

impl Default for DnaClipMeta {
    fn default() -> Self {
        Self {
            id: String::new(),
            src: String::new(),
            name: String::new(),
            dur_s: 6.0,
            width: 1920.0,
            height: 1080.0,
            scale: ShotScale::Ms,
            motion: 0.35,
            faces: Vec::new(),
            luma: 0.45,
            speech_spans: Vec::new(),
            has_audio: false,
            in_s: None,
            out_s: None,
        }
    }
}

/// One analyzed music section for act-to-music projection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MusicSection {
    pub start_s: f64,
    pub end_s: f64,
    pub role: ActRole,
    pub energy: f32,
}

impl Default for MusicSection {
    fn default() -> Self {
        Self {
            start_s: 0.0,
            end_s: 12.0,
            role: ActRole::Build,
            energy: 0.5,
        }
    }
}

/// Music bed and beat/section grid supplied to the compiler.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MusicPlan {
    pub src: Option<String>,
    pub name: Option<String>,
    pub duration_s: f64,
    pub bpm: f32,
    pub beats: Vec<f64>,
    pub downbeats: Vec<f64>,
    pub sections: Vec<MusicSection>,
    pub dropouts: Vec<(f64, f64)>,
}

/// Resolved non-Inter open-foundry typography target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ResolvedTypeTarget {
    pub display_family: String,
    pub display_weight: f64,
    pub body_family: String,
    pub body_weight: f64,
    pub title_text: Option<String>,
    pub end_text: Option<String>,
    pub beat_headlines: Vec<String>,
}

impl Default for ResolvedTypeTarget {
    fn default() -> Self {
        Self {
            display_family: "Apfel Grotezk".to_string(),
            display_weight: 700.0,
            body_family: "Absans".to_string(),
            body_weight: 400.0,
            title_text: None,
            end_text: None,
            beat_headlines: Vec::new(),
        }
    }
}

/// Resolved editorial SFX target matched from `SoundDna.accents`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ResolvedSfxTarget {
    pub label: String,
    pub src: String,
    pub name: String,
    pub duration_s: f64,
    pub peak_offset_s: f64,
    pub offset_from_cut_s: f32,
    pub rel_db: f32,
    pub riser_src: Option<String>,
    pub sub_src: Option<String>,
}

/// Complete input to [`compile_direction_dna`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DnaCompileInput {
    pub scene_id: String,
    pub scene_name: String,
    pub create_scene: bool,
    pub width: f64,
    pub height: f64,
    pub fps: f64,
    pub duration_s: f64,
    pub seed: u64,
    pub dna: DirectionDna,
    /// Optional cut timestamps from the reference video so anti-copy jitter avoids verbatim clones.
    pub reference_cuts_s: Vec<f64>,
    pub clips: Vec<DnaClipMeta>,
    pub music: MusicPlan,
    pub typography: ResolvedTypeTarget,
    pub sfx: Vec<ResolvedSfxTarget>,
    pub optics: bool,
}

impl Default for DnaCompileInput {
    fn default() -> Self {
        Self {
            scene_id: "dna-edit".to_string(),
            scene_name: "DNA Edit".to_string(),
            create_scene: false,
            width: 1920.0,
            height: 1080.0,
            fps: 30.0,
            duration_s: 16.0,
            seed: 42,
            dna: DirectionDna::default(),
            reference_cuts_s: Vec::new(),
            clips: Vec::new(),
            music: MusicPlan::default(),
            typography: ResolvedTypeTarget::default(),
            sfx: Vec::new(),
            optics: true,
        }
    }
}

/// One compiled shot slot on the timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledShotSlot {
    pub index: usize,
    pub layer_id: String,
    pub start_s: f64,
    pub end_s: f64,
    pub dur_s: f64,
    pub act_role: ActRole,
    pub target_scale: ShotScale,
    pub clip_id: String,
    pub clip_src: String,
    pub media_offset_s: f64,
    pub camera_kind: CameraMoveKind,
    pub transition_in: TransitionKind,
    pub optical_transition: Option<String>,
    pub audio_lead_s: f64,
    pub audio_trail_s: f64,
}

/// Output of [`compile_direction_dna`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnaCompiledPlan {
    pub operations: Vec<Operation>,
    pub slots: Vec<CompiledShotSlot>,
    pub pacing_cv: f64,
    pub cues: Vec<Value>,
    pub summary: Vec<String>,
    pub world_bg: String,
    pub text_color: String,
}

/// Deterministic xorshift64* PRNG for pure Layer-1 jitter and tie-breaking.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

fn round3(v: f64) -> f64 {
    let r = (v * 1000.0).round() / 1000.0;
    if r == 0.0 { 0.0 } else { r }
}

fn round2(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

fn quantize_frame(t: f64, fps: f64) -> f64 {
    let fps = fps.max(1.0);
    round3((t * fps).round() / fps)
}

/// Coefficient of variation (`std_dev / mean`) of shot durations.
pub fn shot_duration_cv(durations: &[f64]) -> f64 {
    if durations.len() < 2 {
        return 0.0;
    }
    let n = durations.len() as f64;
    let mean = durations.iter().sum::<f64>() / n;
    if mean <= 1e-6 {
        return 0.0;
    }
    let var = durations.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / n;
    var.sqrt() / mean
}

/// Compute normalized pacing density curve over `bins` equal slices of `[0, total_s]`, returning
/// local instantaneous cut rate (`1.0 / active_shot_duration`) per bin.
pub fn pacing_curve_from_slots(slots: &[CompiledShotSlot], total_s: f64, bins: usize) -> Vec<f64> {
    let bins = bins.max(4);
    let total = total_s.max(1.0);
    (0..bins)
        .map(|i| {
            let t = ((i as f64) + 0.5) * total / (bins as f64);
            let dur = slots
                .iter()
                .find(|s| t >= s.start_s && t < s.end_s)
                .or_else(|| slots.last())
                .map(|s| s.dur_s.max(0.2))
                .unwrap_or(2.0);
            1.0 / dur
        })
        .collect()
}

/// Pearson correlation coefficient between two equal-length curves (`-1.0..=1.0`).
pub fn pearson_correlation(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().min(b.len());
    if n < 2 {
        return 0.0;
    }
    let nf = n as f64;
    let ma = a[..n].iter().sum::<f64>() / nf;
    let mb = b[..n].iter().sum::<f64>() / nf;
    let mut num = 0.0;
    let mut da = 0.0;
    let mut db = 0.0;
    for i in 0..n {
        let xa = a[i] - ma;
        let xb = b[i] - mb;
        num += xa * xb;
        da += xa * xa;
        db += xb * xb;
    }
    let denom = (da * db).sqrt();
    if denom <= 1e-9 {
        0.0
    } else {
        (num / denom).clamp(-1.0, 1.0)
    }
}

/// Convert Oklab `(L, a, b)` to clamped sRGB `[0..=1]` channels.
pub fn oklab_to_srgb(band: OklabBand) -> [f64; 3] {
    let l = f64::from(band.l).clamp(0.0, 1.0);
    let a = f64::from(band.a).clamp(-0.4, 0.4);
    let b = f64::from(band.b).clamp(-0.4, 0.4);

    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;

    let lc = l_ * l_ * l_;
    let mc = m_ * m_ * m_;
    let sc = s_ * s_ * s_;

    let lin_r = 4.076_741_662_1 * lc - 3.307_711_591_3 * mc + 0.230_969_929_2 * sc;
    let lin_g = -1.268_438_004_6 * lc + 2.609_757_401_1 * mc - 0.341_319_396_5 * sc;
    let lin_b = -0.004_196_086_3 * lc - 0.703_418_614_7 * mc + 1.707_614_701_0 * sc;

    let encode = |c: f64| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    [encode(lin_r), encode(lin_g), encode(lin_b)]
}

fn rgb_to_hex([r, g, b]: [f64; 3]) -> String {
    let ch = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02X}{:02X}{:02X}", ch(r), ch(g), ch(b))
}

/// Derive high-contrast world background, scrim/plate, and ink colors from [`GradeDna`].
pub fn world_palette_from_grade(grade: &GradeDna) -> (String, String, String, String) {
    match grade.polarity {
        GradePolarity::Light => {
            let base = oklab_to_srgb(OklabBand::new(
                grade.highlights.l.clamp(0.90, 0.97),
                grade.midtones.a.clamp(-0.02, 0.03),
                grade.midtones.b.clamp(-0.02, 0.05),
            ));
            let bg = rgb_to_hex(base);
            let plate = format!("{bg}EB");
            let text = "#121318".to_string();
            let accent = rgb_to_hex(oklab_to_srgb(OklabBand::new(
                0.42,
                grade.midtones.a.clamp(-0.12, 0.14),
                grade.midtones.b.clamp(-0.12, 0.14),
            )));
            (bg, plate, text, accent)
        }
        GradePolarity::Chromatic => {
            let bg_rgb = oklab_to_srgb(OklabBand::new(
                grade.shadows.l.clamp(0.24, 0.40),
                grade.midtones.a.clamp(-0.15, 0.15),
                grade.midtones.b.clamp(-0.15, 0.15),
            ));
            let bg = rgb_to_hex(bg_rgb);
            let plate = format!("{bg}DF");
            let text = if contrast_ratio("#F7F8FA", &bg) >= contrast_ratio("#111318", &bg) {
                "#F7F8FA".to_string()
            } else {
                "#111318".to_string()
            };
            let accent = rgb_to_hex(oklab_to_srgb(OklabBand::new(
                0.76,
                grade.highlights.a.clamp(-0.16, 0.16),
                grade.highlights.b.clamp(-0.16, 0.16),
            )));
            (bg, plate, text, accent)
        }
        GradePolarity::Dark | GradePolarity::Neutral => {
            let bg_rgb = oklab_to_srgb(OklabBand::new(
                grade.shadows.l.clamp(0.08, 0.16),
                grade.shadows.a.clamp(-0.05, 0.05),
                grade.shadows.b.clamp(-0.06, 0.05),
            ));
            let bg = rgb_to_hex(bg_rgb);
            let plate = "#0B0E16D9".to_string();
            let text = "#F5F7FA".to_string();
            let accent = rgb_to_hex(oklab_to_srgb(OklabBand::new(
                0.74,
                grade.highlights.a.clamp(-0.14, 0.14),
                grade.highlights.b.clamp(-0.14, 0.14),
            )));
            (bg, plate, text, accent)
        }
    }
}

/// Convert [`GradeDna`] (plus optional per-act tint) into deterministic `color-wheels` and
/// `hue-saturation` effect parameters.
pub fn grade_dna_wheel_params(
    grade: &GradeDna,
    act_tint: Option<&GradeActTint>,
) -> (BTreeMap<String, Value>, f64, f64) {
    let shadows = act_tint.map(|t| t.shadows).unwrap_or(grade.shadows);
    let midtones = act_tint.map(|t| t.midtones).unwrap_or(grade.midtones);
    let highlights = act_tint.map(|t| t.highlights).unwrap_or(grade.highlights);
    let chroma = act_tint.map(|t| t.chroma).unwrap_or(grade.chroma);
    let contrast_s = act_tint.map(|t| t.contrast_s).unwrap_or(grade.contrast_s);

    // Map Oklab tonal targets relative to neutral anchor bands into bounded lift/gamma/gain deltas.
    let band_delta = |band: OklabBand, neutral_l: f64, scale_l: f64, scale_ab: f64| -> [f64; 3] {
        let dl = (f64::from(band.l) - neutral_l) * scale_l;
        let a = f64::from(band.a) * scale_ab;
        let b = f64::from(band.b) * scale_ab;
        [
            (dl + a * 0.85 + b * 0.55).clamp(-0.35, 0.35),
            (dl - a * 0.45 + b * 0.25).clamp(-0.35, 0.35),
            (dl - a * 0.25 - b * 0.95).clamp(-0.35, 0.35),
        ]
    };

    let (lift_scale_l, gamma_scale_l, gain_scale_l) = match grade.polarity {
        GradePolarity::Dark => (0.58, 0.68, 0.48),
        GradePolarity::Light => (0.42, 0.48, 0.40),
        _ => (0.38, 0.42, 0.36),
    };
    let lift_base = f64::from(grade.black_lift).clamp(0.0, 0.25) * 0.45;
    let lift = band_delta(shadows, 0.22, lift_scale_l, 1.35);
    let gamma = band_delta(midtones, 0.50, gamma_scale_l, 1.45);
    let gain = band_delta(highlights, 0.82, gain_scale_l, 1.35);

    let mut wheels = BTreeMap::new();
    wheels.insert("lift".to_string(), json!(round3(lift_base)));
    wheels.insert("liftRed".to_string(), json!(round3(lift[0])));
    wheels.insert("liftGreen".to_string(), json!(round3(lift[1])));
    wheels.insert("liftBlue".to_string(), json!(round3(lift[2])));
    wheels.insert("gammaRed".to_string(), json!(round3(gamma[0])));
    wheels.insert("gammaGreen".to_string(), json!(round3(gamma[1])));
    wheels.insert("gammaBlue".to_string(), json!(round3(gamma[2])));
    wheels.insert("gainRed".to_string(), json!(round3(gain[0])));
    wheels.insert("gainGreen".to_string(), json!(round3(gain[1])));
    wheels.insert("gainBlue".to_string(), json!(round3(gain[2])));

    let saturation = round3((0.72 + f64::from(chroma).clamp(0.0, 0.35) * 2.4).clamp(0.55, 1.45));
    let contrast = round3((0.88 + f64::from(contrast_s).clamp(0.0, 1.0) * 0.36).clamp(0.85, 1.28));
    (wheels, saturation, contrast)
}

/// Map a [`TransitionKind`] to a Phase 2 optical transition name when optical.
pub fn optical_transition_name(kind: TransitionKind) -> Option<&'static str> {
    match kind {
        TransitionKind::WhipPan => Some("whip-pan"),
        TransitionKind::ZoomThrough => Some("whip-zoom"),
        TransitionKind::Flash => Some("film-burn"),
        TransitionKind::MaskWipe => Some("subject-matte-wipe"),
        TransitionKind::MatchCut | TransitionKind::CutInMotion => Some("match-motion"),
        _ => None,
    }
}

fn default_acts() -> Vec<ActDna> {
    vec![
        ActDna {
            role: ActRole::Intro,
            start_frac: 0.0,
            end_frac: 0.32,
            cuts_per_10s: 3.5,
            shot_len_p10: 1.8,
            shot_len_p50: 2.8,
            shot_len_p90: 3.8,
            motion_energy: 0.25,
            graphic_ratio: 0.15,
            loudness_lufs: -16.0,
        },
        ActDna {
            role: ActRole::Build,
            start_frac: 0.32,
            end_frac: 0.66,
            cuts_per_10s: 6.5,
            shot_len_p10: 0.8,
            shot_len_p50: 1.4,
            shot_len_p90: 2.2,
            motion_energy: 0.55,
            graphic_ratio: 0.25,
            loudness_lufs: -13.0,
        },
        ActDna {
            role: ActRole::Drop,
            start_frac: 0.66,
            end_frac: 1.0,
            cuts_per_10s: 11.0,
            shot_len_p10: 0.45,
            shot_len_p50: 0.85,
            shot_len_p90: 1.5,
            motion_energy: 0.85,
            graphic_ratio: 0.3,
            loudness_lufs: -10.5,
        },
    ]
}

fn build_beat_grid(music: &MusicPlan, sound: &SoundDna, duration_s: f64) -> (Vec<f64>, Vec<f64>) {
    if !music.beats.is_empty() {
        let beats: Vec<f64> = music
            .beats
            .iter()
            .copied()
            .filter(|t| t.is_finite() && *t >= 0.0 && *t <= duration_s + 0.05)
            .collect();
        let downbeats = if !music.downbeats.is_empty() {
            music
                .downbeats
                .iter()
                .copied()
                .filter(|t| t.is_finite() && *t >= 0.0 && *t <= duration_s + 0.05)
                .collect()
        } else {
            beats.iter().step_by(4).copied().collect()
        };
        return (beats, downbeats);
    }
    let bpm = if music.bpm.is_finite() && music.bpm > 40.0 {
        f64::from(music.bpm)
    } else if sound.bpm.is_finite() && sound.bpm > 40.0 {
        f64::from(sound.bpm)
    } else {
        118.0
    };
    let step = (60.0 / bpm).clamp(0.25, 1.2);
    let mut beats = Vec::new();
    let mut downbeats = Vec::new();
    let mut t = 0.0;
    let mut idx = 0usize;
    while t <= duration_s + 1e-6 {
        beats.push(round3(t));
        if idx.is_multiple_of(4) {
            downbeats.push(round3(t));
        }
        t += step;
        idx += 1;
    }
    (beats, downbeats)
}

#[derive(Debug, Clone)]
struct ProjectedAct {
    role: ActRole,
    start_s: f64,
    end_s: f64,
    p10: f64,
    p50: f64,
    p90: f64,
    motion_energy: f32,
}

fn project_acts_to_music(arc: &[ActDna], music: &MusicPlan, duration_s: f64) -> Vec<ProjectedAct> {
    let source = if arc.is_empty() {
        default_acts()
    } else {
        arc.to_vec()
    };
    let n = source.len();
    let mut acts = Vec::with_capacity(n);
    let mut cursor: f64 = 0.0;
    for (idx, act) in source.iter().enumerate() {
        let raw_start = if idx == 0 {
            0.0
        } else {
            cursor.max((f64::from(act.start_frac).clamp(0.0, 0.95)) * duration_s)
        };
        let mut raw_end = if idx + 1 == n {
            duration_s
        } else {
            let f_end = f64::from(act.end_frac);
            if f_end > f64::from(act.start_frac) + 0.04 {
                (f_end.clamp(0.05, 1.0)) * duration_s
            } else {
                duration_s * ((idx + 1) as f64 / n as f64)
            }
        };
        // Align internal act boundary with matching or nearby music section start/end when close.
        if idx + 1 < n && !music.sections.is_empty() {
            let next_role = source[idx + 1].role;
            if let Some(sec) = music
                .sections
                .iter()
                .find(|s| s.role == next_role && (s.start_s - raw_end).abs() <= duration_s * 0.22)
            {
                raw_end = sec.start_s.clamp(raw_start + 1.0, duration_s - 0.8);
            } else if let Some(nearest) = music
                .sections
                .iter()
                .map(|s| s.end_s)
                .filter(|&t| t > raw_start + 1.0 && t < duration_s - 0.8)
                .min_by(|a, b| (a - raw_end).abs().total_cmp(&(b - raw_end).abs()))
                && (nearest - raw_end).abs() <= duration_s * 0.14
            {
                raw_end = nearest;
            }
        }
        raw_end = raw_end.max(raw_start + 0.8).min(duration_s);
        let p50 = if act.shot_len_p50 > 0.2 {
            f64::from(act.shot_len_p50)
        } else if act.cuts_per_10s > 0.5 {
            10.0 / f64::from(act.cuts_per_10s)
        } else {
            1.6
        }
        .clamp(MIN_SHOT_SECONDS, 6.0);
        let p10 = if act.shot_len_p10 > 0.2 {
            f64::from(act.shot_len_p10).min(p50)
        } else {
            (p50 * 0.48).max(MIN_SHOT_SECONDS)
        }
        .clamp(MIN_SHOT_SECONDS, p50);
        let p90 = if f64::from(act.shot_len_p90) > p50 {
            f64::from(act.shot_len_p90)
        } else {
            (p50 * 1.75).min(6.5)
        }
        .clamp(p50, 6.5);
        acts.push(ProjectedAct {
            role: act.role,
            start_s: round3(raw_start),
            end_s: round3(raw_end),
            p10,
            p50,
            p90,
            motion_energy: act.motion_energy.clamp(0.0, 1.0),
        });
        cursor = raw_end;
    }
    if let Some(last) = acts.last_mut() {
        last.end_s = round3(duration_s);
    }
    acts
}

#[derive(Debug, Clone)]
struct RawSlot {
    start_s: f64,
    end_s: f64,
    act_role: ActRole,
    motion_energy: f32,
}

fn nearest_beat(target: f64, beats: &[f64], max_pull: f64) -> Option<f64> {
    beats
        .iter()
        .copied()
        .min_by(|a, b| (a - target).abs().total_cmp(&(b - target).abs()))
        .filter(|b| (b - target).abs() <= max_pull)
}

/// Project act distributions onto the beat grid, then enforce:
/// 1) anti-metronome phrase contrast (`CV >= 0.45`), and
/// 2) anti-copy jitter so no cut timestamp clones `reference_cuts_s` within `ANTI_COPY_MIN_DELTA_S`.
fn build_pacing_slots(
    acts: &[ProjectedAct],
    beats: &[f64],
    sound: &SoundDna,
    reference_cuts_s: &[f64],
    duration_s: f64,
    fps: f64,
    rng: &mut Rng,
) -> Vec<RawSlot> {
    let lock = f64::from(sound.beat_lock_ratio).clamp(0.0, 1.0);
    let phase_s = (f64::from(sound.beat_phase_ms) / 1000.0).clamp(-0.08, 0.08);
    let mut slots: Vec<RawSlot> = Vec::new();

    for act in acts {
        let mut cursor = act.start_s;
        let act_dur = (act.end_s - act.start_s).max(MIN_SHOT_SECONDS);
        // Phrase contour pattern inside each act so shots breathe and punctuate instead of marching.
        let pattern: &[f64] = match act.role {
            ActRole::Intro | ActRole::Breath | ActRole::Outro => &[1.0, 0.55, 0.85, 0.25],
            ActRole::Build | ActRole::Turn => &[0.85, 0.5, 0.3, 0.12, 0.7],
            ActRole::Drop | ActRole::Climax => &[0.15, 0.05, 0.45, 0.08, 0.05, 0.75],
        };
        let mut step_idx = 0usize;
        while cursor + MIN_SHOT_SECONDS < act.end_s - 0.05 {
            let remaining = act.end_s - cursor;
            if remaining <= act.p90 * 1.15 && remaining <= (act_dur * 0.65).max(1.4) {
                slots.push(RawSlot {
                    start_s: cursor,
                    end_s: act.end_s,
                    act_role: act.role,
                    motion_energy: act.motion_energy,
                });
                cursor = act.end_s;
                break;
            }
            let w = pattern[step_idx % pattern.len()];
            let raw_len = if w >= 0.5 {
                let t = (w - 0.5) * 2.0;
                act.p50 + (act.p90 - act.p50) * t
            } else {
                let t = w * 2.0;
                act.p10 + (act.p50 - act.p10) * t
            };
            let jitter = 0.92 + rng.next_f64() * 0.16;
            let mut next_cut = (cursor + (raw_len * jitter).max(MIN_SHOT_SECONDS)).min(act.end_s);
            if act.end_s - next_cut < MIN_SHOT_SECONDS {
                next_cut = act.end_s;
            } else if lock > 0.15 {
                let max_pull = 0.12 + 0.24 * lock;
                if let Some(beat) = nearest_beat(next_cut, beats, max_pull) {
                    let snapped = (beat + phase_s)
                        .clamp(cursor + MIN_SHOT_SECONDS, act.end_s - MIN_SHOT_SECONDS);
                    next_cut = next_cut + (snapped - next_cut) * lock;
                }
            }
            slots.push(RawSlot {
                start_s: cursor,
                end_s: next_cut,
                act_role: act.role,
                motion_energy: act.motion_energy,
            });
            cursor = next_cut;
            step_idx += 1;
            if slots.len() >= 28 {
                if let Some(last) = slots.last_mut() {
                    last.end_s = duration_s;
                }
                break;
            }
        }
        if cursor < act.end_s - 0.05 && slots.len() < 28 {
            slots.push(RawSlot {
                start_s: cursor,
                end_s: act.end_s,
                act_role: act.role,
                motion_energy: act.motion_energy,
            });
        }
    }

    if slots.is_empty() {
        slots.push(RawSlot {
            start_s: 0.0,
            end_s: duration_s,
            act_role: ActRole::Intro,
            motion_energy: 0.4,
        });
    }

    // Enforce anti-metronome rhythm contrast (CV >= 0.45) while preserving total duration and act contour.
    let mut durs: Vec<f64> = slots.iter().map(|s| s.end_s - s.start_s).collect();
    if durs.len() >= 3 && shot_duration_cv(&durs) < ANTI_METRONOME_MIN_CV {
        for _ in 0..8 {
            if shot_duration_cv(&durs) >= ANTI_METRONOME_MIN_CV + 0.03 {
                break;
            }
            // Identify longest/establishing candidates vs shortest/burst candidates.
            let mut order: Vec<usize> = (0..durs.len()).collect();
            order.sort_by(|&a, &b| {
                let role_bias = |r: ActRole| match r {
                    ActRole::Intro | ActRole::Breath | ActRole::Outro => 0.35,
                    ActRole::Build | ActRole::Turn => 0.0,
                    ActRole::Drop | ActRole::Climax => -0.35,
                };
                let sa = durs[a] + role_bias(slots[a].act_role);
                let sb = durs[b] + role_bias(slots[b].act_role);
                sb.total_cmp(&sa)
            });
            let half = (durs.len() / 2).max(1);
            let mut budget = 0.0;
            for &idx in &order[half..] {
                let shrink = (durs[idx] - MIN_SHOT_SECONDS).max(0.0) * 0.36;
                durs[idx] -= shrink;
                budget += shrink;
            }
            let expand_count = half.clamp(1, 2);
            let per_long = budget / expand_count as f64;
            for &idx in &order[..expand_count] {
                durs[idx] += per_long;
            }
        }
        // Re-accumulate boundaries.
        let mut t = 0.0;
        for (slot, dur) in slots.iter_mut().zip(durs.iter()) {
            slot.start_s = t;
            t += *dur;
            slot.end_s = t;
        }
        if let Some(last) = slots.last_mut() {
            last.end_s = duration_s;
        }
    }

    // Enforce anti-copy jitter so exact reference cut timestamps are never cloned verbatim.
    if !reference_cuts_s.is_empty() && slots.len() >= 2 {
        for i in 0..slots.len() - 1 {
            let cut = slots[i].end_s;
            let too_close = reference_cuts_s
                .iter()
                .any(|&rc| (cut - rc).abs() < ANTI_COPY_MIN_DELTA_S);
            if too_close {
                let min_cut = slots[i].start_s + MIN_SHOT_SECONDS;
                let max_cut = slots[i + 1].end_s - MIN_SHOT_SECONDS;
                if max_cut > min_cut + 0.05 {
                    let sign = if rng.next_u64().is_multiple_of(2) {
                        1.0
                    } else {
                        -1.0
                    };
                    let shift = sign * (0.14 + rng.next_f64() * 0.14);
                    let mut candidate = (cut + shift).clamp(min_cut, max_cut);
                    if reference_cuts_s
                        .iter()
                        .any(|&rc| (candidate - rc).abs() < ANTI_COPY_MIN_DELTA_S)
                    {
                        candidate = (cut - shift).clamp(min_cut, max_cut);
                    }
                    slots[i].end_s = candidate;
                    slots[i + 1].start_s = candidate;
                }
            }
        }
    }

    // Quantize boundaries cleanly to scene frames.
    for i in 0..slots.len() {
        slots[i].start_s = if i == 0 {
            0.0
        } else {
            quantize_frame(slots[i].start_s, fps)
        };
        slots[i].end_s = if i + 1 == slots.len() {
            round3(duration_s)
        } else {
            quantize_frame(slots[i].end_s, fps)
        };
        if i + 1 < slots.len() {
            slots[i + 1].start_s = slots[i].end_s;
        }
    }
    slots
}

fn pick_weighted<T: Copy + Ord>(weights: &BTreeMap<T, f32>, fallback: T, roll: f64) -> T {
    let total: f64 = weights
        .values()
        .copied()
        .filter(|w| w.is_finite() && *w > 0.0)
        .map(f64::from)
        .sum();
    if total <= 1e-6 {
        return fallback;
    }
    let mut target = (roll.clamp(0.0, 0.9999)) * total;
    for (&k, &w) in weights {
        if !w.is_finite() || w <= 0.0 {
            continue;
        }
        target -= f64::from(w);
        if target <= 0.0 {
            return k;
        }
    }
    weights.keys().next().copied().unwrap_or(fallback)
}

fn target_scale_for_slot(act_role: ActRole, idx: usize, dna: &DirectionDna) -> ShotScale {
    if let Some(mv) = dna.moves.iter().find(|m| m.act_role == act_role) {
        return mv.shot_scale;
    }
    match (act_role, idx % 3) {
        (ActRole::Intro | ActRole::Outro, 0) => ShotScale::Ws,
        (ActRole::Intro | ActRole::Breath, _) => ShotScale::Ms,
        (ActRole::Drop | ActRole::Climax, 0) => ShotScale::Cu,
        (ActRole::Drop | ActRole::Climax, 1) => ShotScale::Ecu,
        (ActRole::Turn, _) => ShotScale::Ui,
        _ => ShotScale::Mcu,
    }
}

fn scale_affinity(wanted: ShotScale, have: ShotScale, has_face: bool) -> f64 {
    if wanted == have {
        return 1.0;
    }
    let rank = |s: ShotScale| match s {
        ShotScale::Ecu => 0i32,
        ShotScale::Cu => 1,
        ShotScale::Mcu => 2,
        ShotScale::Ms => 3,
        ShotScale::Ws => 4,
        ShotScale::Ui => 5,
        ShotScale::Graphic => 6,
        ShotScale::TextCard => 7,
    };
    let diff = (rank(wanted) - rank(have)).abs();
    let base: f64 = match diff {
        0 => 1.0,
        1 => 0.72,
        2 => 0.45,
        _ => 0.22,
    };
    let face_bonus: f64 =
        if matches!(wanted, ShotScale::Cu | ShotScale::Mcu | ShotScale::Ecu) && has_face {
            0.18
        } else if matches!(wanted, ShotScale::Ui | ShotScale::Graphic) && !has_face {
            0.15
        } else {
            0.0
        };
    (base + face_bonus).min(1.0)
}

/// Track consumed intervals per clip so no clip span is ever reused or overlapped.
struct ClipSpanAllocator {
    used: Vec<Vec<(f64, f64)>>,
    clip_use_count: Vec<usize>,
}

impl ClipSpanAllocator {
    fn new(clip_count: usize) -> Self {
        Self {
            used: vec![Vec::new(); clip_count],
            clip_use_count: vec![0; clip_count],
        }
    }

    /// Find an unused non-overlapping span `[start, start + need]` inside `clip` avoiding mid-speech cuts.
    fn find_free_span(&self, clip_idx: usize, clip: &DnaClipMeta, need: f64) -> Option<f64> {
        let clip_in = clip.in_s.unwrap_or(0.0).max(0.0);
        let clip_out = clip.out_s.unwrap_or(clip.dur_s).min(clip.dur_s);
        let usable = clip_out - clip_in;
        if usable + 1e-4 < need {
            return None;
        }
        let mut occupied = self.used[clip_idx].clone();
        occupied.sort_by(|a, b| a.0.total_cmp(&b.0));

        // Enumerate free gaps between occupied spans.
        let mut gaps = Vec::new();
        let mut cur = clip_in;
        for (u0, u1) in occupied {
            if u0 - cur >= need {
                gaps.push((cur, u0));
            }
            cur = cur.max(u1);
        }
        if clip_out - cur >= need {
            gaps.push((cur, clip_out));
        }

        // Pick the gap start that avoids cutting mid-speech (prefers clean onset or outside speech).
        for (g0, g1) in gaps {
            let mut candidate = g0;
            for &(s0, s1) in &clip.speech_spans {
                if candidate > s0 + 0.05 && candidate < s1 - 0.05 && s1 + need <= g1 {
                    candidate = s1;
                }
            }
            if candidate + need <= g1 + 1e-4 {
                return Some(round3(candidate));
            }
        }
        None
    }

    fn reserve(&mut self, clip_idx: usize, start: f64, dur: f64) {
        self.used[clip_idx].push((start, start + dur));
        self.clip_use_count[clip_idx] += 1;
    }
}

fn cast_clip_for_slot(
    clips: &[DnaClipMeta],
    allocator: &mut ClipSpanAllocator,
    target_scale: ShotScale,
    target_motion: f32,
    target_luma: f32,
    need_dur: f64,
    last_clip_idx: Option<usize>,
) -> Option<(usize, f64)> {
    let mut best: Option<(usize, f64, f64)> = None;
    for (idx, clip) in clips.iter().enumerate() {
        let Some(offset) = allocator.find_free_span(idx, clip, need_dur) else {
            continue;
        };
        let scale_s = scale_affinity(target_scale, clip.scale, !clip.faces.is_empty());
        let motion_s = 1.0 - f64::from((clip.motion - target_motion).abs()).clamp(0.0, 1.0);
        let luma_s = 1.0 - f64::from((clip.luma - target_luma).abs()).clamp(0.0, 1.0);
        // Strong preference for completely unused clips first, and avoid back-to-back same clip.
        let unused_bonus = if allocator.clip_use_count[idx] == 0 {
            1.2
        } else {
            0.0
        };
        let back_to_back_penalty = if last_clip_idx == Some(idx) {
            0.45
        } else {
            0.0
        };
        let score =
            0.45 * scale_s + 0.30 * motion_s + 0.25 * luma_s + unused_bonus - back_to_back_penalty;
        if best.is_none_or(|(_, _, bs)| score > bs) {
            best = Some((idx, offset, score));
        }
    }
    if let Some((idx, offset, _)) = best {
        allocator.reserve(idx, offset, need_dur);
        return Some((idx, offset));
    }
    None
}

/// Full-frame edge-to-edge 16:9 bleed geometry covering `(0, 0)..=(scene_w, scene_h)`
/// completely, with optional subtle overscan for camera moves and macro shots.
fn cover_geometry(
    scene_w: f64,
    scene_h: f64,
    clip_w: f64,
    clip_h: f64,
    overscan: f64,
) -> (f64, f64, f64, f64) {
    let cw = clip_w.max(1.0);
    let ch = clip_h.max(1.0);
    let scale = (scene_w / cw).max(scene_h / ch) * overscan.max(1.0);
    let w = (cw * scale).round().max(scene_w);
    let h = (ch * scale).round().max(scene_h);
    let x = ((scene_w - w) * 0.5).round();
    let y = ((scene_h - h) * 0.5).round();
    (x, y, w, h)
}

fn rect_overlap_ratio(a: [f64; 4], b: [f64; 4]) -> f64 {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    let inter = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
    let area_b = (b[2] * b[3]).max(1e-6);
    inter / area_b
}

/// Place a text box strictly inside EBU R95 safe margins (`x` in `[0.07w, 0.93w - bw]`, `y` in
/// `[0.08h, 0.92h - bh]`) while avoiding any underlying face/subject box. Returns `(x, y, align)`.
fn place_text_box_safe(
    scene_w: f64,
    scene_h: f64,
    box_w: f64,
    box_h: f64,
    anchor: TypeAnchorZone,
    faces: &[[f64; 4]],
) -> (f64, f64, &'static str) {
    let sz = safe_zone_for(scene_w, scene_h);
    let left = ((scene_w * sz.left).ceil() + 16.0).max((scene_w * 0.07).ceil());
    let right = ((scene_w * (1.0 - sz.right)).floor() - 16.0).min((scene_w * 0.93).floor());
    let top = ((scene_h * sz.top).ceil() + 16.0).max((scene_h * 0.08).ceil());
    let bottom = ((scene_h * (1.0 - sz.bottom)).floor() - 16.0).min((scene_h * 0.92).floor());
    let bw = box_w.min((right - left).max(120.0));
    let bh = box_h.min((bottom - top).max(60.0));
    let cx = (left + (right - left - bw) * 0.5)
        .clamp(left, (right - bw).max(left))
        .round();
    let cy = (top + (bottom - top - bh) * 0.5)
        .clamp(top, (bottom - bh).max(top))
        .round();
    let tx = left.round();
    let rx = (right - bw).max(left).round();
    let ty = top.round();
    let by = (bottom - bh).max(top).round();

    let preferred = match anchor {
        TypeAnchorZone::Top => (cx, ty, "center"),
        TypeAnchorZone::Bottom => (cx, by, "center"),
        TypeAnchorZone::Left => (tx, cy, "left"),
        TypeAnchorZone::Right => (rx, cy, "right"),
        TypeAnchorZone::Edge => (tx, by, "left"),
        TypeAnchorZone::Center => (cx, cy, "center"),
    };
    let candidates = [
        preferred,
        (cx, by, "center"),
        (cx, ty, "center"),
        (tx, by, "left"),
        (rx, by, "right"),
        (tx, ty, "left"),
        (rx, ty, "right"),
        (cx, cy, "center"),
    ];
    let chosen = if faces.is_empty() {
        preferred
    } else {
        let norm_box = |(px, py, _): (f64, f64, &str)| {
            [px / scene_w, py / scene_h, bw / scene_w, bh / scene_h]
        };
        candidates
            .into_iter()
            .min_by(|a, b| {
                let oa = faces
                    .iter()
                    .map(|f| rect_overlap_ratio(norm_box(*a), *f))
                    .fold(0.0_f64, f64::max);
                let ob = faces
                    .iter()
                    .map(|f| rect_overlap_ratio(norm_box(*b), *f))
                    .fold(0.0_f64, f64::max);
                oa.total_cmp(&ob)
            })
            .unwrap_or(preferred)
    };
    let clamped_x = chosen.0.clamp(left, (right - bw).max(left)).round();
    let clamped_y = chosen.1.clamp(top, (bottom - bh).max(top)).round();
    (clamped_x, clamped_y, chosen.2)
}

#[allow(clippy::too_many_arguments)]
fn push_effect_anim(
    anims: &mut Vec<Value>,
    id: &str,
    name: &str,
    effect: &str,
    start: f64,
    duration: f64,
    easing: [f64; 4],
    from: Value,
    to: Value,
    keep_still_off: bool,
) {
    assert_effect_has(effect, [&from, &to]);
    let mut obj = Map::new();
    obj.insert("id".into(), json!(id));
    obj.insert("name".into(), json!(name));
    obj.insert("kind".into(), json!("effect"));
    obj.insert("effect".into(), json!(effect));
    obj.insert("start".into(), json!(round3(start.max(0.0))));
    obj.insert("duration".into(), json!(round3(duration.max(0.02))));
    obj.insert("easing".into(), json!(easing));
    if !from.is_null() {
        obj.insert("from".into(), from);
    }
    obj.insert("to".into(), to);
    let is_value_effect = matches!(effect, "directional-blur" | "zoom-blur");
    if keep_still_off && !is_value_effect {
        obj.insert("keepStill".into(), json!("off"));
    }
    anims.push(Value::Object(obj));
}

#[allow(clippy::too_many_arguments)]
fn push_tween_anim(
    anims: &mut Vec<Value>,
    id: &str,
    name: &str,
    kind: &str,
    start: f64,
    duration: f64,
    easing: [f64; 4],
    from: Value,
    to: Value,
) {
    anims.push(json!({
        "id": id,
        "name": name,
        "kind": kind,
        "start": round3(start.max(0.0)),
        "duration": round3(duration.max(0.02)),
        "easing": easing,
        "from": from,
        "to": to,
    }));
}

/// Studio shot-motion grammar applied to one compiled shot slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShotMotionStyle {
    /// Clean static beat hold (zero camera drift).
    StaticHold,
    /// Subtle full-duration push zoom (strictly non-consecutive across slots).
    SlowPush,
    /// Subtle full-duration pull zoom (strictly non-consecutive across slots).
    SlowPull,
    /// Subtle full-duration speed-ramp zoom (strictly non-consecutive across slots).
    SlowSpeedRamp,
    /// Crisp 0.15s beat-locked snap punch-in (`1.0 -> 1.10`) followed by a clean hold.
    SnapPunch { speed_ramp: bool },
    /// 2.5D perspective hero tilt settle (`rotateY`, `rotateX`, `perspective: 1100.0`).
    HeroTilt { dir: i8 },
    /// Lateral pan (no scale).
    Pan,
    /// Optical whip-settle (`0.14..0.28s` `OPT_INERTIA`).
    WhipSettle,
    /// Gentle handheld drift (no scale).
    Handheld,
}

fn is_slow_scale_drift(style: ShotMotionStyle) -> bool {
    matches!(
        style,
        ShotMotionStyle::SlowPush | ShotMotionStyle::SlowPull | ShotMotionStyle::SlowSpeedRamp
    )
}

fn style_camera_kind(style: ShotMotionStyle) -> CameraMoveKind {
    match style {
        ShotMotionStyle::StaticHold | ShotMotionStyle::HeroTilt { .. } => CameraMoveKind::Static,
        ShotMotionStyle::SlowPush | ShotMotionStyle::SnapPunch { speed_ramp: false } => {
            CameraMoveKind::Push
        }
        ShotMotionStyle::SlowPull => CameraMoveKind::Pull,
        ShotMotionStyle::SlowSpeedRamp | ShotMotionStyle::SnapPunch { speed_ramp: true } => {
            CameraMoveKind::SpeedRamp
        }
        ShotMotionStyle::Pan => CameraMoveKind::Pan,
        ShotMotionStyle::WhipSettle => CameraMoveKind::Whip,
        ShotMotionStyle::Handheld => CameraMoveKind::Handheld,
    }
}

fn style_bucket(style: ShotMotionStyle) -> u8 {
    match style {
        ShotMotionStyle::StaticHold => 0,
        ShotMotionStyle::SlowPush => 1,
        ShotMotionStyle::SlowPull => 2,
        ShotMotionStyle::SlowSpeedRamp => 3,
        ShotMotionStyle::SnapPunch { .. } => 4,
        ShotMotionStyle::HeroTilt { .. } => 5,
        ShotMotionStyle::Pan => 6,
        ShotMotionStyle::WhipSettle => 7,
        ShotMotionStyle::Handheld => 8,
    }
}

#[allow(clippy::too_many_arguments)]
fn choose_shot_motion_style(
    raw_kind: CameraMoveKind,
    act_role: ActRole,
    motion_energy: f32,
    target_scale: ShotScale,
    is_macro_ui: bool,
    idx: usize,
    consecutive_scale_drifts: usize,
    last_style: Option<ShotMotionStyle>,
    second_last_style: Option<ShotMotionStyle>,
    last_camera_kind: Option<CameraMoveKind>,
    second_last_camera_kind: Option<CameraMoveKind>,
    tilt_dir: &mut i8,
) -> ShotMotionStyle {
    let is_ui_or_macro = target_scale == ShotScale::Ui || is_macro_ui;
    let is_high_energy =
        matches!(act_role, ActRole::Drop | ActRole::Climax) || motion_energy >= 0.70;

    let mut style =
        if is_ui_or_macro && !matches!(last_style, Some(ShotMotionStyle::HeroTilt { .. })) {
            let dir = *tilt_dir;
            *tilt_dir = -*tilt_dir;
            ShotMotionStyle::HeroTilt { dir }
        } else if matches!(act_role, ActRole::Drop | ActRole::Climax)
            && matches!(raw_kind, CameraMoveKind::Push | CameraMoveKind::SpeedRamp)
        {
            ShotMotionStyle::SnapPunch {
                speed_ramp: raw_kind == CameraMoveKind::SpeedRamp,
            }
        } else if matches!(
            raw_kind,
            CameraMoveKind::Push | CameraMoveKind::Pull | CameraMoveKind::SpeedRamp
        ) {
            if consecutive_scale_drifts >= 1 {
                if is_high_energy {
                    ShotMotionStyle::SnapPunch {
                        speed_ramp: raw_kind == CameraMoveKind::SpeedRamp,
                    }
                } else if last_camera_kind == Some(CameraMoveKind::Static) {
                    ShotMotionStyle::Pan
                } else {
                    ShotMotionStyle::StaticHold
                }
            } else if idx % 2 == 1 && raw_kind != CameraMoveKind::Pull {
                ShotMotionStyle::SnapPunch {
                    speed_ramp: raw_kind == CameraMoveKind::SpeedRamp,
                }
            } else {
                match raw_kind {
                    CameraMoveKind::Push => ShotMotionStyle::SlowPush,
                    CameraMoveKind::Pull => ShotMotionStyle::SlowPull,
                    CameraMoveKind::SpeedRamp => ShotMotionStyle::SlowSpeedRamp,
                    _ => ShotMotionStyle::StaticHold,
                }
            }
        } else {
            match raw_kind {
                CameraMoveKind::Static => ShotMotionStyle::StaticHold,
                CameraMoveKind::Pan => ShotMotionStyle::Pan,
                CameraMoveKind::Whip => ShotMotionStyle::WhipSettle,
                CameraMoveKind::Handheld => ShotMotionStyle::Handheld,
                _ => ShotMotionStyle::StaticHold,
            }
        };

    let repeats_style_three = matches!(
        (last_style, second_last_style),
        (Some(a), Some(b))
            if style_bucket(a) == style_bucket(style) && style_bucket(b) == style_bucket(style)
    );
    let cand_kind = style_camera_kind(style);
    let repeats_kind_three = matches!(
        (last_camera_kind, second_last_camera_kind),
        (Some(a), Some(b)) if a == cand_kind && b == cand_kind
    );

    if (consecutive_scale_drifts >= 1 && is_slow_scale_drift(style))
        || repeats_style_three
        || repeats_kind_three
    {
        let dir = *tilt_dir;
        let fallbacks = [
            ShotMotionStyle::SnapPunch { speed_ramp: false },
            ShotMotionStyle::HeroTilt { dir },
            ShotMotionStyle::WhipSettle,
            ShotMotionStyle::StaticHold,
            ShotMotionStyle::Pan,
        ];
        let picked = fallbacks
            .into_iter()
            .find(|&cand| {
                let b = style_bucket(cand);
                let k = style_camera_kind(cand);
                let same_style = last_style.is_some_and(|p| style_bucket(p) == b);
                let same_kind = last_camera_kind == Some(k);
                !(consecutive_scale_drifts >= 1 && is_slow_scale_drift(cand))
                    && !same_style
                    && !same_kind
            })
            .or_else(|| {
                fallbacks
                    .into_iter()
                    .find(|&cand| last_style.is_none_or(|p| style_bucket(p) != style_bucket(cand)))
            });
        if let Some(alt) = picked {
            if matches!(alt, ShotMotionStyle::HeroTilt { .. }) {
                *tilt_dir = -*tilt_dir;
            }
            style = alt;
        }
    }

    style
}

/// Screen pixels for each pixel of the clip at the closest point of a shot. `soft_upscale` is an
/// error over 2.
const MOST_UPSCALE: f64 = 1.95;

/// The largest scale `build_shot_motion_anims` gives a shot of this style.
fn motion_peak(style: ShotMotionStyle) -> f64 {
    match style {
        ShotMotionStyle::SnapPunch { .. } => 1.10,
        ShotMotionStyle::WhipSettle => 1.07,
        ShotMotionStyle::SlowPush | ShotMotionStyle::SlowPull => 1.06,
        ShotMotionStyle::SlowSpeedRamp => 1.05,
        ShotMotionStyle::HeroTilt { .. } => 1.04,
        ShotMotionStyle::Pan | ShotMotionStyle::Handheld | ShotMotionStyle::StaticHold => 1.0,
    }
}

fn build_shot_motion_anims(
    layer_id: &str,
    style: ShotMotionStyle,
    start_s: f64,
    dur_s: f64,
    base_x: f64,
    base_y: f64,
    scene_w: f64,
) -> (Vec<Value>, Option<f64>) {
    let mut anims = Vec::new();
    let move_dur = dur_s.max(0.25);
    match style {
        ShotMotionStyle::StaticHold => (anims, None),
        ShotMotionStyle::SlowPush => {
            push_tween_anim(
                &mut anims,
                &format!("{layer_id}.cam-push"),
                "DNA camera push",
                "custom",
                start_s,
                move_dur,
                OPT_SMOOTH,
                json!({ "scaleX": 1.0, "scaleY": 1.0 }),
                json!({ "scaleX": 1.06, "scaleY": 1.06 }),
            );
            (anims, None)
        }
        ShotMotionStyle::SlowPull => {
            push_tween_anim(
                &mut anims,
                &format!("{layer_id}.cam-pull"),
                "DNA camera pull",
                "custom",
                start_s,
                move_dur,
                OPT_SMOOTH,
                json!({ "scaleX": 1.06, "scaleY": 1.06 }),
                json!({ "scaleX": 1.0, "scaleY": 1.0 }),
            );
            (anims, None)
        }
        ShotMotionStyle::SnapPunch { speed_ramp } => {
            push_tween_anim(
                &mut anims,
                &format!("{layer_id}.cam-snap-punch"),
                "DNA beat-locked snap punch",
                "custom",
                start_s,
                0.15,
                OPT_EASE_OUT,
                json!({ "scaleX": 1.0, "scaleY": 1.0 }),
                json!({ "scaleX": 1.10, "scaleY": 1.10 }),
            );
            (anims, speed_ramp.then_some(1.15))
        }
        ShotMotionStyle::HeroTilt { dir } => {
            let ry = 7.0 * f64::from(dir);
            let tilt_dur = (move_dur * 0.55).clamp(0.45, 1.25);
            push_tween_anim(
                &mut anims,
                &format!("{layer_id}.cam-hero-tilt"),
                "DNA 3D hero tilt",
                "custom",
                start_s,
                tilt_dur,
                OPT_INERTIA,
                json!({
                    "rotateY": ry,
                    "rotateX": 2.5,
                    "scaleX": 1.04,
                    "scaleY": 1.04,
                    "perspective": 1100.0,
                }),
                json!({
                    "rotateY": 0.0,
                    "rotateX": 0.0,
                    "scaleX": 1.0,
                    "scaleY": 1.0,
                    "perspective": 1100.0,
                }),
            );
            (anims, None)
        }
        ShotMotionStyle::Pan => {
            let drift = (scene_w * 0.022).round().min(36.0);
            push_tween_anim(
                &mut anims,
                &format!("{layer_id}.cam-pan"),
                "DNA camera pan",
                "custom",
                start_s,
                move_dur,
                OPT_SMOOTH,
                json!({ "x": round2(base_x - drift * 0.5) }),
                json!({ "x": round2(base_x + drift * 0.5) }),
            );
            (anims, None)
        }
        ShotMotionStyle::WhipSettle => {
            let settle_dur = (move_dur * 0.45).clamp(0.14, 0.28);
            push_tween_anim(
                &mut anims,
                &format!("{layer_id}.cam-whip"),
                "DNA whip settle",
                "custom",
                start_s,
                settle_dur,
                OPT_INERTIA,
                json!({ "scaleX": 1.07, "scaleY": 1.07 }),
                json!({ "scaleX": 1.0, "scaleY": 1.0 }),
            );
            (anims, None)
        }
        ShotMotionStyle::Handheld => {
            let half = (move_dur * 0.5).max(0.15);
            push_tween_anim(
                &mut anims,
                &format!("{layer_id}.cam-hh-a"),
                "DNA handheld drift in",
                "custom",
                start_s,
                half,
                OPT_SMOOTH,
                json!({ "x": round2(base_x), "y": round2(base_y) }),
                json!({ "x": round2(base_x + 8.0), "y": round2(base_y - 5.0) }),
            );
            push_tween_anim(
                &mut anims,
                &format!("{layer_id}.cam-hh-b"),
                "DNA handheld drift out",
                "custom",
                start_s + half,
                (move_dur - half).max(0.12),
                OPT_SMOOTH,
                json!({ "x": round2(base_x + 8.0), "y": round2(base_y - 5.0) }),
                json!({ "x": round2(base_x - 6.0), "y": round2(base_y + 4.0) }),
            );
            (anims, None)
        }
        ShotMotionStyle::SlowSpeedRamp => {
            push_tween_anim(
                &mut anims,
                &format!("{layer_id}.cam-ramp"),
                "DNA speed ramp punch",
                "custom",
                start_s,
                move_dur,
                OPT_EASE_OUT,
                json!({ "scaleX": 1.0, "scaleY": 1.0 }),
                json!({ "scaleX": 1.05, "scaleY": 1.05 }),
            );
            (anims, Some(1.15))
        }
    }
}

/// Apply Phase 2 optical transition animations directly to the incoming/outgoing shot animation lists.
#[allow(clippy::too_many_arguments)]
fn apply_optical_transition(
    kind: TransitionKind,
    at_s: f64,
    scene_w: f64,
    accent: &str,
    out_id: &str,
    out_anims: &mut Vec<Value>,
    in_id: &str,
    in_anims: &mut Vec<Value>,
    in_base_x: f64,
    out_base_x: f64,
) {
    let overlap: f64 = match kind {
        TransitionKind::WhipPan | TransitionKind::ZoomThrough => 0.10,
        TransitionKind::Flash | TransitionKind::MaskWipe => 0.14,
        TransitionKind::Dissolve => 0.18,
        TransitionKind::DipBlack => 0.16,
        _ => 0.0,
    };
    let lead = (overlap + 0.10_f64).min(0.24);
    let settle = (overlap + 0.14_f64).min(0.28);

    match kind {
        TransitionKind::WhipPan => {
            let travel = (scene_w * 0.18).round().min(280.0);
            let out_start = (at_s - lead).max(0.0);
            let out_dur = (at_s + overlap - out_start).max(0.10);
            push_effect_anim(
                out_anims,
                &format!("{out_id}.whip-edge"),
                "Whip edge mirror",
                "edge-fill",
                out_start,
                out_dur,
                OPT_SMOOTH,
                json!({ "mode": "mirror", "extend": 0.4 }),
                json!({ "mode": "mirror", "extend": 0.4 }),
                true,
            );
            push_effect_anim(
                out_anims,
                &format!("{out_id}.whip-blur-out"),
                "Whip directional blur out",
                "directional-blur",
                out_start,
                out_dur,
                OPT_ACCEL,
                json!({ "length": 0.0, "angle": 0.0 }),
                json!({ "length": 96.0, "angle": 0.0 }),
                true,
            );
            push_effect_anim(
                out_anims,
                &format!("{out_id}.whip-rgb-out"),
                "Whip chromatic fringe out",
                "rgb-shift",
                out_start,
                out_dur,
                OPT_ACCEL,
                json!({ "amount": 0.0, "direction": 0.0 }),
                json!({ "amount": 0.16, "direction": 0.0 }),
                true,
            );
            push_tween_anim(
                out_anims,
                &format!("{out_id}.whip-x-out"),
                "Whip pan out",
                "out",
                out_start,
                out_dur,
                OPT_ACCEL,
                json!({ "x": round2(out_base_x), "opacity": 1.0 }),
                json!({ "x": round2(out_base_x - travel), "opacity": 0.0 }),
            );

            let in_start = (at_s - overlap).max(0.0);
            let in_dur = (at_s + settle - in_start).max(0.14);
            push_effect_anim(
                in_anims,
                &format!("{in_id}.whip-edge-in"),
                "Whip edge mirror in",
                "edge-fill",
                in_start,
                in_dur,
                OPT_SMOOTH,
                json!({ "mode": "mirror", "extend": 0.4 }),
                json!({ "mode": "mirror", "extend": 0.4 }),
                true,
            );
            push_effect_anim(
                in_anims,
                &format!("{in_id}.whip-blur-in"),
                "Whip directional blur in",
                "directional-blur",
                in_start,
                in_dur,
                OPT_INERTIA,
                json!({ "length": 96.0, "angle": 0.0 }),
                json!({ "length": 0.0, "angle": 0.0 }),
                true,
            );
            push_tween_anim(
                in_anims,
                &format!("{in_id}.whip-x-in"),
                "Whip pan settle",
                "in",
                in_start,
                in_dur,
                OPT_INERTIA,
                json!({ "x": round2(in_base_x + travel), "opacity": 0.0 }),
                json!({ "x": round2(in_base_x), "opacity": 1.0 }),
            );
        }
        TransitionKind::ZoomThrough => {
            let out_start = (at_s - lead).max(0.0);
            let out_dur = (at_s + overlap - out_start).max(0.10);
            push_effect_anim(
                out_anims,
                &format!("{out_id}.zoom-blur-out"),
                "Whip zoom blur out",
                "zoom-blur",
                out_start,
                out_dur,
                OPT_ACCEL,
                json!({ "amount": 0.0, "centerX": 0.5, "centerY": 0.5 }),
                json!({ "amount": 0.28, "centerX": 0.5, "centerY": 0.5 }),
                true,
            );
            push_tween_anim(
                out_anims,
                &format!("{out_id}.zoom-out"),
                "Whip zoom out",
                "out",
                out_start,
                out_dur,
                OPT_ACCEL,
                json!({ "scaleX": 1.0, "scaleY": 1.0, "opacity": 1.0 }),
                json!({ "scaleX": 1.14, "scaleY": 1.14, "opacity": 0.0 }),
            );
            let in_start = (at_s - overlap).max(0.0);
            let in_dur = (at_s + settle - in_start).max(0.14);
            push_effect_anim(
                in_anims,
                &format!("{in_id}.zoom-blur-in"),
                "Whip zoom blur in",
                "zoom-blur",
                in_start,
                in_dur,
                OPT_INERTIA,
                json!({ "amount": 0.26, "centerX": 0.5, "centerY": 0.5 }),
                json!({ "amount": 0.0, "centerX": 0.5, "centerY": 0.5 }),
                true,
            );
            push_tween_anim(
                in_anims,
                &format!("{in_id}.zoom-in"),
                "Whip zoom settle",
                "in",
                in_start,
                in_dur,
                OPT_INERTIA,
                json!({ "scaleX": 0.94, "scaleY": 0.94, "opacity": 0.0 }),
                json!({ "scaleX": 1.0, "scaleY": 1.0, "opacity": 1.0 }),
            );
        }
        TransitionKind::Flash => {
            let out_start = (at_s - lead).max(0.0);
            let out_dur = (at_s + overlap - out_start).max(0.14);
            push_effect_anim(
                out_anims,
                &format!("{out_id}.film-burn-out"),
                "Film burn bloom out",
                "film-burn",
                out_start,
                out_dur,
                OPT_ACCEL,
                json!({ "amount": 0.0, "reach": 0.25 }),
                json!({ "amount": 0.72, "reach": 0.6 }),
                true,
            );
            push_effect_anim(
                out_anims,
                &format!("{out_id}.burn-glow-out"),
                "Film burn halation out",
                "glow",
                out_start,
                out_dur,
                OPT_ACCEL,
                json!({ "strength": 0.0, "radius": 24.0 }),
                json!({ "strength": 0.65, "radius": 32.0 }),
                true,
            );
            let in_start = (at_s - overlap).max(0.0);
            let in_dur = (at_s + settle - in_start).max(0.14);
            push_effect_anim(
                in_anims,
                &format!("{in_id}.film-burn-in"),
                "Film burn bloom in",
                "film-burn",
                in_start,
                in_dur,
                OPT_INERTIA,
                json!({ "amount": 0.68, "reach": 0.55 }),
                json!({ "amount": 0.0, "reach": 0.2 }),
                true,
            );
            push_tween_anim(
                in_anims,
                &format!("{in_id}.burn-fade-in"),
                "Film burn crossfade",
                "in",
                in_start,
                in_dur,
                OPT_SMOOTH,
                json!({ "opacity": 0.0 }),
                json!({ "opacity": 1.0 }),
            );
        }
        TransitionKind::MaskWipe => {
            let in_start = (at_s - overlap).max(0.0);
            let wipe_dur = 0.28;
            let reveal_state = |progress: f64| {
                json!({
                    "reveal": {
                        "shape": "iris",
                        "direction": "right",
                        "progress": progress,
                        "softness": 16.0,
                        "centerX": 0.5,
                        "centerY": 0.5,
                        "edgeColor": accent,
                        "edgeWidth": 12.0,
                    }
                })
            };
            push_tween_anim(
                in_anims,
                &format!("{in_id}.subject-matte-wipe"),
                "Subject matte wipe",
                "in",
                in_start,
                wipe_dur,
                OPT_INERTIA,
                reveal_state(0.0),
                reveal_state(1.0),
            );
        }
        TransitionKind::MatchCut | TransitionKind::CutInMotion => {
            push_tween_anim(
                out_anims,
                &format!("{out_id}.match-motion-out"),
                "Match motion carry out",
                "custom",
                (at_s - 0.16).max(0.0),
                0.16,
                OPT_ACCEL,
                json!({ "scaleX": 1.0, "scaleY": 1.0 }),
                json!({ "scaleX": 1.04, "scaleY": 1.04 }),
            );
            push_tween_anim(
                in_anims,
                &format!("{in_id}.match-motion-in"),
                "Match motion carry in",
                "custom",
                at_s,
                0.22,
                OPT_INERTIA,
                json!({ "scaleX": 1.04, "scaleY": 1.04 }),
                json!({ "scaleX": 1.0, "scaleY": 1.0 }),
            );
        }
        TransitionKind::Dissolve => {
            let out_start = (at_s - overlap).max(0.0);
            push_tween_anim(
                out_anims,
                &format!("{out_id}.dissolve-out"),
                "Dissolve out",
                "out",
                out_start,
                overlap * 2.0,
                OPT_SMOOTH,
                json!({ "opacity": 1.0 }),
                json!({ "opacity": 0.0 }),
            );
            push_tween_anim(
                in_anims,
                &format!("{in_id}.dissolve-in"),
                "Dissolve in",
                "in",
                out_start,
                overlap * 2.0,
                OPT_SMOOTH,
                json!({ "opacity": 0.0 }),
                json!({ "opacity": 1.0 }),
            );
        }
        TransitionKind::DipBlack => {
            let dip_start = (at_s - overlap).max(0.0);
            push_tween_anim(
                out_anims,
                &format!("{out_id}.dip-out"),
                "Dip to black out",
                "out",
                dip_start,
                overlap,
                OPT_SMOOTH,
                json!({ "opacity": 1.0 }),
                json!({ "opacity": 0.0 }),
            );
            push_tween_anim(
                in_anims,
                &format!("{in_id}.dip-in"),
                "Dip from black in",
                "in",
                at_s,
                overlap,
                OPT_SMOOTH,
                json!({ "opacity": 0.0 }),
                json!({ "opacity": 1.0 }),
            );
        }
        TransitionKind::HardCut => {}
    }
}

/// Cinema typography backdrop treatment: never small rectangular badges or pills pasted behind text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TitleTreatment {
    /// Full-canvas (`scene_w x scene_h`) architectural typographic frame cut cleanly between footage.
    FullBleedCard { accent_bar: bool },
    /// Asymmetric full-height 38/62 editorial paper/chromatic column beside full-height bleed footage.
    EditorialSplit { left_side: bool },
    /// Full-width soft feathered linear gradient scrim over full-bleed footage fading to 0% transparent.
    FeatheredEdgeScrim,
    /// Direct high-contrast kinetic typography with directional cinema drop shadow and ultra-soft edge fade.
    DirectKinetic,
}

fn hex_rgb_prefix(hex: &str) -> String {
    let trimmed = hex.trim();
    if trimmed.starts_with('#') && trimmed.len() >= 7 {
        trimmed[..7].to_string()
    } else {
        "#0B0E16".to_string()
    }
}

/// Select a genuinely distinct cinema title composition per grammar, polarity, and opening/closing slot.
fn choose_title_treatment(
    dna: &DirectionDna,
    is_opening: bool,
    text_char_len: usize,
) -> TitleTreatment {
    let seed = dna.seed_id.as_str();
    let form = dna.narrative_form.as_str();
    let split_fits = text_char_len <= 9;

    if seed == "swiss-kinetic-print" || form == "swiss-poster-grid" {
        return TitleTreatment::FullBleedCard { accent_bar: true };
    }
    if seed == "tactile-cutout" || form == "tactile-collage" {
        return if is_opening {
            TitleTreatment::FullBleedCard { accent_bar: true }
        } else if split_fits {
            TitleTreatment::EditorialSplit { left_side: false }
        } else {
            TitleTreatment::FullBleedCard { accent_bar: false }
        };
    }
    if seed == "daylight-editorial" || form == "editorial-essay" {
        return if is_opening && split_fits {
            TitleTreatment::EditorialSplit { left_side: true }
        } else {
            TitleTreatment::FullBleedCard { accent_bar: false }
        };
    }
    if seed == "sound-led-montage" || form == "beat-accelerated-montage" {
        return if is_opening {
            TitleTreatment::DirectKinetic
        } else {
            TitleTreatment::FullBleedCard { accent_bar: false }
        };
    }
    if seed == "contrast-cut-teaser" || form == "contrast-act-teaser" {
        return if is_opening {
            TitleTreatment::FeatheredEdgeScrim
        } else {
            TitleTreatment::FullBleedCard { accent_bar: false }
        };
    }
    if seed == "ui-as-cinema" || form == "macro-ui-cinema" {
        return TitleTreatment::FeatheredEdgeScrim;
    }
    if seed == "nocturnal-architecture" || form == "architectural-reveal" {
        return if is_opening {
            TitleTreatment::DirectKinetic
        } else {
            TitleTreatment::FeatheredEdgeScrim
        };
    }
    if seed == "cold-open-doc" || form == "observational-doc" {
        return TitleTreatment::FeatheredEdgeScrim;
    }

    // Reference-derived DNAs (no preset grammar): use feathered edge scrims over full-bleed footage
    // for light/dark/chromatic references, or direct kinetic when backdrop is Cutout/None.
    match dna.typography.backdrop_style {
        TypeBackdropStyle::Cutout | TypeBackdropStyle::None => TitleTreatment::DirectKinetic,
        TypeBackdropStyle::Card | TypeBackdropStyle::Scrim => TitleTreatment::FeatheredEdgeScrim,
    }
}

/// Build a First-Try Right cinema typography beat (full-bleed title frame, asymmetric editorial
/// split, full-width feathered gradient scrim, or direct kinetic text; never a small badge pill).
#[allow(clippy::too_many_arguments)]
fn build_kinetic_text_ops(
    scene_id: &str,
    id_prefix: &str,
    text: &str,
    role: &str,
    start_s: f64,
    end_s: f64,
    hold_to_scene_end: bool,
    scene_w: f64,
    scene_h: f64,
    scale_mult: f64,
    treatment: TitleTreatment,
    polarity: GradePolarity,
    type_dna: &TypeDna,
    type_target: &ResolvedTypeTarget,
    world_bg: &str,
    text_color: &str,
    accent_color: &str,
    faces: &[[f64; 4]],
) -> Vec<Operation> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let display_text = if type_dna.lowercase_share >= 0.65 {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    };
    let shorter = scene_w.min(scene_h);
    let is_headline = role == "headline";
    let mut font_size = if is_headline {
        let target = shorter
            * f64::from(type_dna.display_height_frac).clamp(0.062, 0.155)
            * scale_mult.clamp(0.65, 1.15);
        target
            .clamp(
                (shorter * 0.056).ceil(),
                (shorter * 0.155).round().min(168.0),
            )
            .round()
    } else {
        let target = shorter * f64::from(type_dna.caption_height_frac).clamp(0.036, 0.075);
        target.clamp((shorter * 0.036).ceil(), 72.0).round()
    };
    let family = if is_headline {
        &type_target.display_family
    } else {
        &type_target.body_family
    };
    let weight = if is_headline {
        type_target.display_weight
    } else {
        type_target.body_weight
    };

    let char_count = display_text.chars().count().max(3) as f64;
    let word_count = display_text.split_whitespace().count().max(1);

    // Constrain horizontal box width cleanly to either the full safe zone or the editorial split panel.
    let split_panel_w = (scene_w * 0.42).round();
    let max_box_w = match treatment {
        TitleTreatment::EditorialSplit { .. } => {
            let safe_margin = (scene_w * 0.07).ceil();
            (split_panel_w - safe_margin - 40.0).max(360.0)
        }
        _ => (scene_w * 0.84).floor(),
    };

    // Scale font_size gracefully if a wide open-foundry display face would otherwise wrap a 1-3
    // word title or overflow horizontal safe margins, while staying strictly above the 4% type_min
    // headline floor (`shorter * 0.044`).
    let headline_floor = if is_headline {
        (shorter * 0.044).ceil().max(46.0)
    } else {
        (shorter * 0.032).ceil().max(32.0)
    };
    let width_pad = match treatment {
        TitleTreatment::EditorialSplit { .. } => 64.0,
        _ => 112.0,
    };
    let needed_one_line_w = char_count * font_size * 0.96 + width_pad;
    if word_count <= 3 && needed_one_line_w > max_box_w {
        let max_size = ((max_box_w - width_pad) / (char_count * 0.96))
            .floor()
            .max(headline_floor);
        font_size = font_size.min(max_size);
    }

    let min_box_w = 380.0_f64.min(max_box_w);
    let est_w = (char_count * font_size * 0.96 + width_pad).clamp(min_box_w, max_box_w);
    let est_lines = ((char_count * font_size * 0.96 + 40.0) / (est_w - 28.0).max(140.0))
        .ceil()
        .clamp(1.0, 3.0);
    let est_h = (font_size * 1.28 * est_lines + 32.0).clamp(76.0, scene_h * 0.34);

    let (x, y, text_align) = match treatment {
        TitleTreatment::EditorialSplit { left_side } => {
            let safe_left = (scene_w * 0.07).ceil();
            let safe_right = (scene_w * 0.93).floor();
            let top_safe = (scene_h * 0.08).ceil();
            let bottom_safe = (scene_h * 0.92).floor();
            let py = ((scene_h - est_h) * 0.48)
                .clamp(top_safe, (bottom_safe - est_h).max(top_safe))
                .round();
            if left_side {
                (safe_left.round(), py, "left")
            } else {
                let px = (safe_right - est_w)
                    .max(scene_w - split_panel_w + 36.0)
                    .round();
                (px, py, "right")
            }
        }
        TitleTreatment::FullBleedCard { .. } => {
            // Full-bleed title cards have no underlying footage subject to dodge.
            place_text_box_safe(scene_w, scene_h, est_w, est_h, type_dna.anchor_zone, &[])
        }
        TitleTreatment::FeatheredEdgeScrim | TitleTreatment::DirectKinetic => {
            place_text_box_safe(scene_w, scene_h, est_w, est_h, type_dna.anchor_zone, faces)
        }
    };

    let span = (end_s - start_s).max(1.2);
    let in_dur = (0.32_f64).min(span * 0.25).max(0.18);
    let out_dur = (0.24_f64).min(span * 0.20).max(0.14);
    let out_start = (end_s - out_dur).max(start_s + in_dur + 0.5);

    let mut ops = Vec::new();
    let world_rgb = hex_rgb_prefix(world_bg);
    let accent_rgb = hex_rgb_prefix(accent_color);

    match treatment {
        TitleTreatment::FullBleedCard { accent_bar } => {
            let card_id = format!("{id_prefix}-card");
            let mut card_anims = vec![json!({
                "id": format!("{card_id}.show"),
                "name": "Show",
                "kind": "show",
                "start": round3(start_s),
            })];
            if !hold_to_scene_end {
                card_anims.push(json!({
                    "id": format!("{card_id}.hide"),
                    "name": "Hide",
                    "kind": "hide",
                    "start": round3(end_s),
                }));
            }
            ops.push(json!({
                "type": "add_layer",
                "sceneId": scene_id,
                "layerType": "rectangle",
                "properties": {
                    "id": card_id,
                    "name": format!("{id_prefix} title frame"),
                    "x": 0.0,
                    "y": 0.0,
                    "width": round2(scene_w),
                    "height": round2(scene_h),
                    "fill": world_rgb,
                    "radius": 0.0,
                    "role": "decor",
                    "animations": card_anims,
                }
            }));
            if accent_bar {
                let bar_h = (scene_h * 0.024).round().clamp(16.0, 28.0);
                let bar_y = if y < scene_h * 0.45 {
                    scene_h - bar_h
                } else {
                    0.0
                };
                let bar_id = format!("{id_prefix}-edge-bar");
                let mut bar_anims = vec![json!({
                    "id": format!("{bar_id}.show"),
                    "name": "Show",
                    "kind": "show",
                    "start": round3(start_s),
                })];
                if !hold_to_scene_end {
                    bar_anims.push(json!({
                        "id": format!("{bar_id}.hide"),
                        "name": "Hide",
                        "kind": "hide",
                        "start": round3(end_s),
                    }));
                }
                ops.push(json!({
                    "type": "add_layer",
                    "sceneId": scene_id,
                    "layerType": "rectangle",
                    "properties": {
                        "id": bar_id,
                        "name": format!("{id_prefix} poster bar"),
                        "x": 0.0,
                        "y": round2(bar_y),
                        "width": round2(scene_w),
                        "height": round2(bar_h),
                        "fill": accent_rgb,
                        "radius": 0.0,
                        "role": "decor",
                        "animations": bar_anims,
                    }
                }));
            }
        }
        TitleTreatment::EditorialSplit { left_side } => {
            let panel_x = if left_side {
                0.0
            } else {
                scene_w - split_panel_w
            };
            let panel_id = format!("{id_prefix}-split");
            let mut panel_anims = vec![json!({
                "id": format!("{panel_id}.show"),
                "name": "Show",
                "kind": "show",
                "start": round3(start_s),
            })];
            if !hold_to_scene_end {
                panel_anims.push(json!({
                    "id": format!("{panel_id}.hide"),
                    "name": "Hide",
                    "kind": "hide",
                    "start": round3(end_s),
                }));
            }
            ops.push(json!({
                "type": "add_layer",
                "sceneId": scene_id,
                "layerType": "rectangle",
                "properties": {
                    "id": panel_id,
                    "name": format!("{id_prefix} editorial split"),
                    "x": round2(panel_x),
                    "y": 0.0,
                    "width": round2(split_panel_w),
                    "height": round2(scene_h),
                    "fill": world_rgb,
                    "radius": 0.0,
                    "role": "decor",
                    "animations": panel_anims,
                }
            }));
        }
        TitleTreatment::FeatheredEdgeScrim | TitleTreatment::DirectKinetic => {
            // Soft full-width feathered gradient scrim fading smoothly to 0% transparent.
            // Layer opacity stays <= 0.68 so overlay_covers_subject never fires even on marked faces.
            let scrim_rgb = match polarity {
                GradePolarity::Light => world_rgb.clone(),
                GradePolarity::Chromatic => world_rgb.clone(),
                GradePolarity::Dark | GradePolarity::Neutral => "#07090F".to_string(),
            };
            let peak_opacity = if matches!(treatment, TitleTreatment::DirectKinetic) {
                0.60
            } else {
                0.68
            };
            let text_cy = y + est_h * 0.5;
            let (sx, sy, sw, sh, grad_fill) = if text_cy >= scene_h * 0.62 {
                let h = (scene_h * 0.44).round();
                (
                    0.0,
                    scene_h - h,
                    scene_w,
                    h,
                    json!({
                        "type": "linear",
                        "angle": 90.0,
                        "stops": [
                            { "offset": 0.0, "color": format!("{scrim_rgb}00") },
                            { "offset": 0.42, "color": format!("{scrim_rgb}9E") },
                            { "offset": 1.0, "color": format!("{scrim_rgb}F2") }
                        ]
                    }),
                )
            } else if text_cy <= scene_h * 0.38 {
                let h = (scene_h * 0.44).round();
                (
                    0.0,
                    0.0,
                    scene_w,
                    h,
                    json!({
                        "type": "linear",
                        "angle": 270.0,
                        "stops": [
                            { "offset": 0.0, "color": format!("{scrim_rgb}00") },
                            { "offset": 0.42, "color": format!("{scrim_rgb}9E") },
                            { "offset": 1.0, "color": format!("{scrim_rgb}F2") }
                        ]
                    }),
                )
            } else if text_align == "left" {
                let w = (scene_w * 0.56).round();
                (
                    0.0,
                    0.0,
                    w,
                    scene_h,
                    json!({
                        "type": "linear",
                        "angle": 180.0,
                        "stops": [
                            { "offset": 0.0, "color": format!("{scrim_rgb}00") },
                            { "offset": 0.45, "color": format!("{scrim_rgb}99") },
                            { "offset": 1.0, "color": format!("{scrim_rgb}EE") }
                        ]
                    }),
                )
            } else if text_align == "right" {
                let w = (scene_w * 0.56).round();
                (
                    scene_w - w,
                    0.0,
                    w,
                    scene_h,
                    json!({
                        "type": "linear",
                        "angle": 0.0,
                        "stops": [
                            { "offset": 0.0, "color": format!("{scrim_rgb}00") },
                            { "offset": 0.45, "color": format!("{scrim_rgb}99") },
                            { "offset": 1.0, "color": format!("{scrim_rgb}EE") }
                        ]
                    }),
                )
            } else {
                // Full-width center cinematic gradient band softly feathered top and bottom.
                (
                    0.0,
                    0.0,
                    scene_w,
                    scene_h,
                    json!({
                        "type": "linear",
                        "angle": 90.0,
                        "stops": [
                            { "offset": 0.0, "color": format!("{scrim_rgb}00") },
                            { "offset": 0.50, "color": format!("{scrim_rgb}CC") },
                            { "offset": 1.0, "color": format!("{scrim_rgb}00") }
                        ]
                    }),
                )
            };

            let scrim_id = format!("{id_prefix}-scrim");
            let mut scrim_anims = vec![
                json!({
                    "id": format!("{scrim_id}.show"),
                    "name": "Show",
                    "kind": "show",
                    "start": round3(start_s),
                }),
                json!({
                    "id": format!("{scrim_id}.in"),
                    "name": "Scrim fade in",
                    "kind": "in",
                    "start": round3(start_s),
                    "duration": round3(in_dur),
                    "easing": OPT_SMOOTH,
                    "from": { "opacity": 0.0 },
                    "to": { "opacity": peak_opacity },
                }),
            ];
            if !hold_to_scene_end {
                scrim_anims.push(json!({
                    "id": format!("{scrim_id}.out"),
                    "name": "Scrim fade out",
                    "kind": "out",
                    "start": round3(out_start),
                    "duration": round3(out_dur),
                    "easing": OPT_SMOOTH,
                    "from": { "opacity": peak_opacity },
                    "to": { "opacity": 0.0 },
                }));
                scrim_anims.push(json!({
                    "id": format!("{scrim_id}.hide"),
                    "name": "Hide",
                    "kind": "hide",
                    "start": round3(end_s),
                }));
            }
            ops.push(json!({
                "type": "add_layer",
                "sceneId": scene_id,
                "layerType": "rectangle",
                "properties": {
                    "id": scrim_id,
                    "name": format!("{id_prefix} feathered scrim"),
                    "x": round2(sx),
                    "y": round2(sy),
                    "width": round2(sw),
                    "height": round2(sh),
                    "opacity": peak_opacity,
                    "fill": grad_fill,
                    "radius": 0.0,
                    "role": "decor",
                    "animations": scrim_anims,
                }
            }));
        }
    }

    let text_start = if matches!(
        treatment,
        TitleTreatment::FullBleedCard { .. } | TitleTreatment::EditorialSplit { .. }
    ) && start_s == 0.0
    {
        0.10
    } else {
        start_s
    };

    let text_id = format!("{id_prefix}-text");
    let mut text_anims = vec![json!({
        "id": format!("{text_id}.show"),
        "name": "Show",
        "kind": "show",
        "start": round3(text_start),
    })];

    match type_dna.dominant_reveal {
        TypeRevealKind::Letters => {
            // Cap total stagger spread to ~0.18s so even 20-char headlines settle crisply.
            let letter_stagger = round3((0.18 / char_count).clamp(0.008, 0.022));
            text_anims.push(json!({
                "id": format!("{text_id}.in"),
                "name": "Letter reveal",
                "kind": "in",
                "start": round3(text_start),
                "duration": round3(in_dur),
                "easing": OPT_EASE_OUT,
                "unit": "letters",
                "stagger": letter_stagger,
                "from": { "opacity": 0.0, "y": round2(y + 18.0) },
                "to": { "opacity": 1.0, "y": round2(y) },
            }));
        }
        TypeRevealKind::Words => {
            text_anims.push(json!({
                "id": format!("{text_id}.in"),
                "name": "Word reveal",
                "kind": "in",
                "start": round3(text_start),
                "duration": round3(in_dur),
                "easing": OPT_EASE_OUT,
                "unit": "words",
                "stagger": 0.055,
                "from": { "opacity": 0.0, "y": round2(y + 22.0) },
                "to": { "opacity": 1.0, "y": round2(y) },
            }));
        }
        TypeRevealKind::Clip => {
            text_anims.push(json!({
                "id": format!("{text_id}.in"),
                "name": "Clip reveal",
                "kind": "in",
                "start": round3(text_start),
                "duration": round3(in_dur),
                "easing": OPT_EASE_OUT,
                "from": {
                    "reveal": {
                        "shape": "linear",
                        "direction": "right",
                        "progress": 0.0,
                        "softness": 4.0,
                    }
                },
                "to": {
                    "reveal": {
                        "shape": "linear",
                        "direction": "right",
                        "progress": 1.0,
                        "softness": 4.0,
                    }
                },
            }));
        }
        TypeRevealKind::Slides => {
            text_anims.push(json!({
                "id": format!("{text_id}.in"),
                "name": "Slide reveal",
                "kind": "in",
                "start": round3(text_start),
                "duration": round3(in_dur),
                "easing": OPT_EASE_OUT,
                "from": { "opacity": 0.0, "y": round2(y + 28.0) },
                "to": { "opacity": 1.0, "y": round2(y) },
            }));
        }
        TypeRevealKind::Grows => {
            text_anims.push(json!({
                "id": format!("{text_id}.in"),
                "name": "Grow reveal",
                "kind": "in",
                "start": round3(text_start),
                "duration": round3(in_dur),
                "easing": OPT_EASE_OUT,
                "from": { "opacity": 0.0, "scaleX": 0.92, "scaleY": 0.92 },
                "to": { "opacity": 1.0, "scaleX": 1.0, "scaleY": 1.0 },
            }));
        }
        TypeRevealKind::Whole => {
            text_anims.push(json!({
                "id": format!("{text_id}.in"),
                "name": "Fade reveal",
                "kind": "in",
                "start": round3(text_start),
                "duration": round3(in_dur),
                "easing": OPT_SMOOTH,
                "from": { "opacity": 0.0 },
                "to": { "opacity": 1.0 },
            }));
        }
    }

    if !hold_to_scene_end {
        text_anims.push(json!({
            "id": format!("{text_id}.out"),
            "name": "Fade out",
            "kind": "out",
            "start": round3(out_start),
            "duration": round3(out_dur),
            "easing": OPT_SMOOTH,
            "from": { "opacity": 1.0 },
            "to": { "opacity": 0.0 },
        }));
        text_anims.push(json!({
            "id": format!("{text_id}.hide"),
            "name": "Hide",
            "kind": "hide",
            "start": round3(end_s),
        }));
    }

    let mut text_props = Map::new();
    text_props.insert("id".into(), json!(text_id));
    text_props.insert("name".into(), json!(format!("{id_prefix} title")));
    text_props.insert("text".into(), json!(display_text));
    text_props.insert("fontFamily".into(), json!(family));
    text_props.insert("fontWeight".into(), json!(weight));
    text_props.insert("fontSize".into(), json!(font_size));
    text_props.insert("fill".into(), json!(text_color));
    text_props.insert("x".into(), json!(round2(x)));
    text_props.insert("y".into(), json!(round2(y)));
    text_props.insert("width".into(), json!(round2(est_w)));
    text_props.insert("height".into(), json!(round2(est_h)));
    text_props.insert("lineHeight".into(), json!(1.15));
    text_props.insert("textAlign".into(), json!(text_align));
    text_props.insert("verticalAlign".into(), json!("middle"));
    text_props.insert("role".into(), json!(role));
    text_props.insert("animations".into(), Value::Array(text_anims));

    // Add a clean directional cinema drop shadow over footage for non-light worlds (y >= 5*s so
    // it reads as crisp optical separation, never a text_glow halo).
    if matches!(
        treatment,
        TitleTreatment::FeatheredEdgeScrim | TitleTreatment::DirectKinetic
    ) && !matches!(polarity, GradePolarity::Light)
    {
        let res_scale = (scene_h / 1080.0).max(0.5);
        text_props.insert(
            "shadow".into(),
            json!({
                "color": "#05070CA8",
                "x": 0.0,
                "y": round2((5.0 * res_scale).max(4.0)),
                "blur": round2((14.0 * res_scale).max(10.0)),
            }),
        );
    }

    ops.push(json!({
        "type": "add_layer",
        "sceneId": scene_id,
        "layerType": "text",
        "properties": Value::Object(text_props),
    }));

    ops
}

/// Compile a [`DirectionDna`] + user clips + music grid + typography/SFX targets into a complete,
/// First-Try Right list of engine [`Operation`]s.
pub fn compile_direction_dna(input: &DnaCompileInput) -> Result<DnaCompiledPlan, BlocksError> {
    if input.clips.is_empty() {
        return Err(BlocksError::InvalidInput(
            "DNA compile requires at least one user clip.".to_string(),
        ));
    }
    if input.duration_s < 2.0 || !input.duration_s.is_finite() {
        return Err(BlocksError::InvalidInput(
            "DNA compile requires a finite duration >= 2.0 s.".to_string(),
        ));
    }

    let scene_w = input.width.max(320.0);
    let scene_h = input.height.max(240.0);
    let fps = if input.fps.is_finite() && input.fps >= 12.0 {
        input.fps
    } else {
        30.0
    };
    let duration_s = round3(input.duration_s);
    let mut rng = Rng::new(input.seed);

    let (beats, _downbeats) = build_beat_grid(&input.music, &input.dna.sound, duration_s);
    let acts = project_acts_to_music(&input.dna.arc, &input.music, duration_s);
    let raw_slots = build_pacing_slots(
        &acts,
        &beats,
        &input.dna.sound,
        &input.reference_cuts_s,
        duration_s,
        fps,
        &mut rng,
    );

    let (world_bg, _plate_color, text_color, accent_color) =
        world_palette_from_grade(&input.dna.grade);
    let target_luma = input.dna.grade.midtones.l.clamp(0.15, 0.85);

    let mut allocator = ClipSpanAllocator::new(input.clips.len());
    let mut last_clip_idx: Option<usize> = None;
    let mut compiled_slots: Vec<CompiledShotSlot> = Vec::with_capacity(raw_slots.len());
    let mut shot_anim_lists: Vec<Vec<Value>> = Vec::with_capacity(raw_slots.len());
    let mut shot_props: Vec<Map<String, Value>> = Vec::with_capacity(raw_slots.len());
    let mut recent_flash_times: Vec<f64> = Vec::new();
    let mut used_clip_ids: HashSet<String> = HashSet::new();
    let mut consecutive_scale_drifts: usize = 0;
    let mut last_camera_kind: Option<CameraMoveKind> = None;
    let mut second_last_camera_kind: Option<CameraMoveKind> = None;
    let mut last_motion_style: Option<ShotMotionStyle> = None;
    let mut second_last_motion_style: Option<ShotMotionStyle> = None;
    let mut tilt_dir: i8 = 1;
    let is_macro_ui =
        input.dna.seed_id == "ui-as-cinema" || input.dna.narrative_form == "macro-ui-cinema";

    for (idx, raw) in raw_slots.iter().enumerate() {
        let dur_s = (raw.end_s - raw.start_s).max(MIN_SHOT_SECONDS);
        let target_scale = target_scale_for_slot(raw.act_role, idx, &input.dna);
        let Some((clip_idx, media_offset_s)) = cast_clip_for_slot(
            &input.clips,
            &mut allocator,
            target_scale,
            raw.motion_energy,
            target_luma,
            dur_s,
            last_clip_idx,
        ) else {
            // Stop adding more slots if all non-overlapping spans are consumed; extend previous slot.
            if let Some(prev) = compiled_slots.last_mut() {
                prev.end_s = duration_s;
                prev.dur_s = round3(prev.end_s - prev.start_s);
            }
            break;
        };
        last_clip_idx = Some(clip_idx);
        let clip = &input.clips[clip_idx];
        used_clip_ids.insert(clip.id.clone());

        let layer_id = format!("dna-shot-{}", idx + 1);
        let raw_camera_kind = pick_weighted(
            &input.dna.camera_weights,
            match raw.act_role {
                ActRole::Drop | ActRole::Climax => CameraMoveKind::Push,
                ActRole::Intro | ActRole::Outro => CameraMoveKind::Static,
                _ => CameraMoveKind::Pan,
            },
            rng.next_f64(),
        );
        let motion_style = choose_shot_motion_style(
            raw_camera_kind,
            raw.act_role,
            raw.motion_energy,
            target_scale,
            is_macro_ui,
            idx,
            consecutive_scale_drifts,
            last_motion_style,
            second_last_motion_style,
            last_camera_kind,
            second_last_camera_kind,
            &mut tilt_dir,
        );
        let camera_kind = style_camera_kind(motion_style);
        if is_slow_scale_drift(motion_style) {
            consecutive_scale_drifts += 1;
        } else {
            consecutive_scale_drifts = 0;
        }
        second_last_camera_kind = last_camera_kind;
        last_camera_kind = Some(camera_kind);
        second_last_motion_style = last_motion_style;
        last_motion_style = Some(motion_style);

        let mut transition_in = if idx == 0 {
            TransitionKind::HardCut
        } else {
            pick_weighted(
                &input.dna.transition_weights,
                TransitionKind::HardCut,
                rng.next_f64(),
            )
        };
        // Enforce WCAG 2.3.1 flashing limit: at most 2 flash/burn transitions within any 1.0s window.
        if transition_in == TransitionKind::Flash {
            recent_flash_times.retain(|&t| raw.start_s - t <= 1.0);
            if recent_flash_times.len() >= 2 {
                transition_in = TransitionKind::WhipPan;
            } else {
                recent_flash_times.push(raw.start_s);
            }
        }

        // J/L-cut audio overlap from SoundDna, bounded strictly by available clip media handles.
        let prev_dur = compiled_slots.last().map(|s| s.dur_s).unwrap_or(0.0);
        let next_dur = raw_slots
            .get(idx + 1)
            .map(|s| s.end_s - s.start_s)
            .unwrap_or(0.0);
        let raw_lead = (f64::from(input.dna.sound.jl_lead_ms) / 1000.0).clamp(0.0, 0.6);
        let raw_trail = (f64::from(input.dna.sound.jl_trail_ms) / 1000.0).clamp(0.0, 0.8);
        let audio_lead_s = if idx > 0 && raw_lead > 0.005 {
            round3(raw_lead.min(prev_dur * 0.45).min(media_offset_s))
        } else {
            0.0
        };
        let remaining_after = (clip.dur_s - (media_offset_s + dur_s)).max(0.0);
        let audio_trail_s = if idx + 1 < raw_slots.len() && raw_trail > 0.005 {
            round3(raw_trail.min(next_dur * 0.45).min(remaining_after))
        } else {
            0.0
        };

        // Full-frame 16:9 edge-to-edge bleed with purposeful overscan for camera moves and macro shots.
        let overscan: f64 = if is_macro_ui && matches!(target_scale, ShotScale::Ui | ShotScale::Ecu)
        {
            1.22
        } else if matches!(target_scale, ShotScale::Ecu) {
            1.16
        } else {
            match motion_style {
                ShotMotionStyle::HeroTilt { .. } => 1.10,
                ShotMotionStyle::Pan | ShotMotionStyle::Handheld | ShotMotionStyle::WhipSettle => {
                    1.08
                }
                ShotMotionStyle::SlowPush
                | ShotMotionStyle::SlowPull
                | ShotMotionStyle::SlowSpeedRamp
                | ShotMotionStyle::SnapPunch { .. } => 1.04,
                ShotMotionStyle::StaticHold => 1.0,
            }
        };
        // A small clip gets less overscan, so its camera move ends inside the soft_upscale gate.
        let cover = (scene_w / clip.width.max(1.0)).max(scene_h / clip.height.max(1.0));
        let room = MOST_UPSCALE / (cover * motion_peak(motion_style));
        let overscan = overscan.min(room.max(1.0));
        let (x, y, w, h) = cover_geometry(scene_w, scene_h, clip.width, clip.height, overscan);

        let mut anims = Vec::new();
        let show_at = if idx == 0 {
            0.0
        } else {
            let overlap = match transition_in {
                TransitionKind::WhipPan | TransitionKind::ZoomThrough => 0.10,
                TransitionKind::Flash | TransitionKind::MaskWipe => 0.14,
                TransitionKind::Dissolve => 0.18,
                _ => 0.0,
            };
            (raw.start_s - overlap).max(0.0)
        };
        anims.push(json!({
            "id": format!("{layer_id}.show"),
            "name": "Show",
            "kind": "show",
            "start": round3(show_at),
        }));

        // Per-shot Oklab grade + act modulation.
        let act_tint = input
            .dna
            .grade
            .per_act
            .iter()
            .find(|t| t.role == raw.act_role);
        let (wheels, saturation, contrast) = grade_dna_wheel_params(&input.dna.grade, act_tint);
        push_effect_anim(
            &mut anims,
            &format!("{layer_id}.grade-wheels"),
            "DNA Oklab grade",
            "color-wheels",
            show_at,
            (raw.end_s - show_at + 0.16).max(0.2),
            OPT_SMOOTH,
            Value::Null,
            Value::Object(wheels.into_iter().collect()),
            false,
        );
        if (saturation - 1.0).abs() >= 0.015 {
            push_effect_anim(
                &mut anims,
                &format!("{layer_id}.grade-sat"),
                "DNA saturation",
                "hue-saturation",
                show_at,
                (raw.end_s - show_at + 0.16).max(0.2),
                OPT_SMOOTH,
                Value::Null,
                json!({ "saturation": saturation }),
                false,
            );
        }
        if (contrast - 1.0).abs() >= 0.015 {
            push_effect_anim(
                &mut anims,
                &format!("{layer_id}.grade-contrast"),
                "DNA contrast",
                "color-grade",
                show_at,
                (raw.end_s - show_at + 0.16).max(0.2),
                OPT_SMOOTH,
                Value::Null,
                json!({ "contrast": contrast }),
                false,
            );
        }

        let (cam_anims, maybe_speed) =
            build_shot_motion_anims(&layer_id, motion_style, raw.start_s, dur_s, x, y, scene_w);
        anims.extend(cam_anims);

        let effective_speed = maybe_speed.filter(|&spd| media_offset_s + dur_s * spd <= clip.dur_s);
        let mut props = Map::new();
        props.insert("id".into(), json!(layer_id));
        props.insert("name".into(), json!(format!("Shot {}", idx + 1)));
        props.insert("src".into(), json!(clip.src));
        props.insert("x".into(), json!(x));
        props.insert("y".into(), json!(y));
        props.insert("width".into(), json!(w));
        props.insert("height".into(), json!(h));
        props.insert("objectFit".into(), json!("cover"));
        props.insert("mediaStart".into(), json!(round3(show_at)));
        let max_play = (clip.dur_s - media_offset_s).max(MIN_SHOT_SECONDS);
        let play_dur = (raw.end_s - show_at + 0.18).min(max_play);
        props.insert("mediaDuration".into(), json!(round3(play_dur)));
        props.insert("mediaOffset".into(), json!(round3(media_offset_s)));
        props.insert("mediaSourceDuration".into(), json!(round3(clip.dur_s)));
        props.insert(
            "volume".into(),
            json!(if clip.has_audio { 0.85 } else { 0.0 }),
        );
        if audio_lead_s > 0.0 {
            props.insert("audioLead".into(), json!(audio_lead_s));
        }
        if audio_trail_s > 0.0 {
            props.insert("audioTrail".into(), json!(audio_trail_s));
        }
        if let Some(spd) = effective_speed {
            props.insert("mediaSpeed".into(), json!(spd));
        }

        shot_anim_lists.push(anims);
        shot_props.push(props);
        compiled_slots.push(CompiledShotSlot {
            index: idx,
            layer_id,
            start_s: round3(raw.start_s),
            end_s: round3(raw.end_s),
            dur_s: round3(dur_s),
            act_role: raw.act_role,
            target_scale,
            clip_id: clip.id.clone(),
            clip_src: clip.src.clone(),
            media_offset_s,
            camera_kind,
            transition_in,
            optical_transition: optical_transition_name(transition_in).map(str::to_string),
            audio_lead_s,
            audio_trail_s,
        });
    }

    // Wire transitions + hides across adjacent compiled shot slots.
    let slot_count = compiled_slots.len();
    for idx in 0..slot_count {
        if idx + 1 < slot_count {
            let next_transition = compiled_slots[idx + 1].transition_in;
            let cut_at = compiled_slots[idx + 1].start_s;
            let out_id = compiled_slots[idx].layer_id.clone();
            let in_id = compiled_slots[idx + 1].layer_id.clone();
            let out_base_x = shot_props[idx]["x"].as_f64().unwrap_or(0.0);
            let in_base_x = shot_props[idx + 1]["x"].as_f64().unwrap_or(0.0);
            let (left, right) = shot_anim_lists.split_at_mut(idx + 1);
            let out_anims = &mut left[idx];
            let in_anims = &mut right[0];
            apply_optical_transition(
                next_transition,
                cut_at,
                scene_w,
                &accent_color,
                &out_id,
                out_anims,
                &in_id,
                in_anims,
                in_base_x,
                out_base_x,
            );
            let hide_at = match next_transition {
                TransitionKind::WhipPan | TransitionKind::ZoomThrough => cut_at + 0.12,
                TransitionKind::Flash | TransitionKind::MaskWipe => cut_at + 0.16,
                TransitionKind::Dissolve => cut_at + 0.20,
                _ => cut_at,
            }
            .min(duration_s);
            out_anims.push(json!({
                "id": format!("{out_id}.hide"),
                "name": "Hide",
                "kind": "hide",
                "start": round3(hide_at),
            }));
        }
    }

    let mut operations: Vec<Operation> = Vec::new();

    // 1. Scene creation / setup with linear-hdr + optical finish from GradeDna.
    let mut scene_props = Map::new();
    scene_props.insert("name".into(), json!(input.scene_name));
    scene_props.insert("width".into(), json!(scene_w));
    scene_props.insert("height".into(), json!(scene_h));
    scene_props.insert("duration".into(), json!(duration_s));
    scene_props.insert("background".into(), json!(world_bg));
    scene_props.insert("colorSpace".into(), json!("linear-hdr"));
    if input.optics {
        let mut finish = Map::new();
        let grain = f64::from(input.dna.grade.grain).clamp(0.0, 0.55);
        let halation = f64::from(input.dna.grade.halation).clamp(0.0, 0.75);
        let black_lift = f64::from(input.dna.grade.black_lift).clamp(0.0, 0.22);
        let soften = f64::from(input.dna.grade.softness).clamp(0.0, 0.45);
        if grain > 0.005 {
            finish.insert("grain".into(), json!(round3(grain)));
        }
        if halation > 0.005 {
            finish.insert("halation".into(), json!(round3(halation)));
        }
        if black_lift > 0.005 {
            finish.insert("blackLift".into(), json!(round3(black_lift)));
        }
        if soften > 0.005 {
            finish.insert("soften".into(), json!(round3(soften)));
        }
        if !finish.is_empty() {
            scene_props.insert("finish".into(), Value::Object(finish));
        }
    }
    if input.create_scene {
        let mut add_props = scene_props.clone();
        add_props.insert("id".into(), json!(input.scene_id));
        operations.push(json!({
            "type": "add_scene",
            "properties": Value::Object(add_props),
        }));
    }
    operations.push(json!({
        "type": "update_scene",
        "sceneId": input.scene_id,
        "properties": Value::Object(scene_props),
    }));

    // 2. Shot video layers.
    for (mut props, anims) in shot_props.into_iter().zip(shot_anim_lists) {
        props.insert("animations".into(), Value::Array(anims));
        operations.push(json!({
            "type": "add_layer",
            "sceneId": input.scene_id,
            "layerType": "video",
            "properties": Value::Object(props),
        }));
    }

    // 3. First-Try Right cinema typography (non-overlapping windows, varied per-grammar treatments).
    let mut next_free_text_t = 0.20_f64;
    if let Some(title) = input
        .typography
        .title_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let treatment = choose_title_treatment(&input.dna, true, title.chars().count());
        let min_hold = ((title.chars().count() as f64) / 20.0)
            .max(20.0 / fps)
            .max(f64::from(input.dna.typography.hold_median_s).clamp(1.2, 2.4));
        let is_frame_cut = matches!(
            treatment,
            TitleTreatment::FullBleedCard { .. } | TitleTreatment::EditorialSplit { .. }
        );
        let start = if is_frame_cut { 0.0 } else { next_free_text_t };
        let raw_end = (start + min_hold + 0.55)
            .min(duration_s * 0.36)
            .max(start + min_hold + 0.30);
        // Snap full-bleed / split opening title cuts to a real shot boundary when within [1.35, 2.4]
        // so editorial title frames cut cleanly against footage (and stay strictly < 3.0s).
        let end = if is_frame_cut {
            compiled_slots
                .iter()
                .map(|s| s.end_s)
                .find(|&t| (1.35..=2.45).contains(&t))
                .unwrap_or_else(|| raw_end.min(2.25))
        } else {
            raw_end
        };
        if end + 0.4 < duration_s {
            let faces = compiled_slots
                .first()
                .and_then(|s| input.clips.iter().find(|c| c.id == s.clip_id))
                .map(|c| c.faces.as_slice())
                .unwrap_or(&[]);
            operations.extend(build_kinetic_text_ops(
                &input.scene_id,
                "dna-title",
                title,
                "headline",
                start,
                end,
                false,
                scene_w,
                scene_h,
                1.0,
                treatment,
                input.dna.grade.polarity,
                &input.dna.typography,
                &input.typography,
                &world_bg,
                &text_color,
                &accent_color,
                faces,
            ));
            next_free_text_t = end + 0.45;
        }
    }

    let closing_spec = input
        .typography
        .end_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|end_text| {
            let treatment = choose_title_treatment(&input.dna, false, end_text.chars().count());
            let is_frame_cut = matches!(
                treatment,
                TitleTreatment::FullBleedCard { .. } | TitleTreatment::EditorialSplit { .. }
            );
            let min_hold = ((end_text.chars().count() as f64) / 20.0)
                .max(20.0 / fps)
                .max(1.3);
            let span = min_hold + 0.65;
            let end = if is_frame_cut {
                duration_s
            } else {
                (duration_s - 0.15).max(next_free_text_t + span)
            };
            let raw_start = (end - span).max(next_free_text_t);
            let start = if is_frame_cut {
                compiled_slots
                    .iter()
                    .rev()
                    .map(|s| s.start_s)
                    .find(|&t| {
                        t >= next_free_text_t && (duration_s - t >= 1.5) && (duration_s - t <= 2.8)
                    })
                    .unwrap_or(raw_start)
            } else {
                raw_start
            };
            let closing_scale = match input.dna.seed_id.as_str() {
                "daylight-editorial" | "cold-open-doc" | "tactile-cutout" => 0.78,
                "ui-as-cinema" => 0.85,
                _ => 0.96,
            };
            (
                end_text,
                treatment,
                is_frame_cut,
                min_hold,
                start,
                end,
                closing_scale,
            )
        });

    let end_start = closing_spec
        .as_ref()
        .map(|(_, _, _, _, start, _, _)| *start)
        .unwrap_or(duration_s);

    // Chapter beat headlines spread across the middle acts on real shot cut boundaries.
    let beat_titles: Vec<&str> = input
        .typography
        .beat_headlines
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .take(6)
        .collect();
    let beat_window_end = end_start - 0.5;
    if !beat_titles.is_empty() && beat_window_end > next_free_text_t + 1.35 {
        let cut_starts: Vec<f64> = compiled_slots
            .iter()
            .map(|s| s.start_s)
            .filter(|&t| t >= next_free_text_t && t <= beat_window_end - 1.35)
            .collect();
        let cut_ends: Vec<f64> = compiled_slots.iter().map(|s| s.end_s).collect();
        let count = beat_titles.len();
        let slot_span = (beat_window_end - next_free_text_t) / (count as f64);
        let mut cursor = next_free_text_t;
        for (i, beat_text) in beat_titles.iter().enumerate() {
            if cursor + 1.35 > beat_window_end {
                break;
            }
            let desired_start = (next_free_text_t + slot_span * (i as f64)).max(cursor);
            let max_start = beat_window_end - 1.35;
            let start = cut_starts
                .iter()
                .copied()
                .filter(|&t| {
                    t >= cursor
                        && t <= max_start
                        && (t - desired_start).abs() <= (slot_span * 0.65).max(1.2)
                })
                .min_by(|a, b| {
                    (a - desired_start)
                        .abs()
                        .total_cmp(&(b - desired_start).abs())
                })
                .unwrap_or_else(|| desired_start.clamp(cursor, max_start));
            let remaining = (count - i) as f64;
            let budget = ((beat_window_end - start) / remaining).max(1.35);
            let max_end = (start + budget - if i + 1 < count { 0.25 } else { 0.0 })
                .clamp(start + 1.35, beat_window_end)
                .min(start + 2.25);
            let ideal_hold = ((beat_text.chars().count() as f64) / 18.0)
                .max(1.45)
                .clamp(1.35, 2.25);
            let end = cut_ends
                .iter()
                .copied()
                .find(|&t| t >= start + 1.35 && t <= max_end)
                .unwrap_or_else(|| (start + ideal_hold).clamp(start + 1.35, max_end));
            if end - start < 1.34 {
                continue;
            }
            let treatment = match i % 4 {
                0 => TitleTreatment::FullBleedCard { accent_bar: true },
                1 => TitleTreatment::EditorialSplit { left_side: true },
                2 => TitleTreatment::FullBleedCard { accent_bar: false },
                _ => TitleTreatment::EditorialSplit { left_side: false },
            };
            let mut beat_type_dna = input.dna.typography.clone();
            beat_type_dna.anchor_zone = match i % 4 {
                0 => TypeAnchorZone::Center,
                2 => TypeAnchorZone::Top,
                _ => input.dna.typography.anchor_zone,
            };
            operations.extend(build_kinetic_text_ops(
                &input.scene_id,
                &format!("dna-beat-{}", i + 1),
                beat_text,
                "headline",
                start,
                end,
                false,
                scene_w,
                scene_h,
                0.88,
                treatment,
                input.dna.grade.polarity,
                &beat_type_dna,
                &input.typography,
                &world_bg,
                &text_color,
                &accent_color,
                &[],
            ));
            cursor = end + 0.30;
        }
    }

    if let Some((end_text, treatment, is_frame_cut, min_hold, start, end, closing_scale)) =
        closing_spec
        && end <= duration_s + 0.01
        && end - start >= min_hold + 0.2
    {
        let faces = compiled_slots
            .last()
            .and_then(|s| input.clips.iter().find(|c| c.id == s.clip_id))
            .map(|c| c.faces.as_slice())
            .unwrap_or(&[]);
        operations.extend(build_kinetic_text_ops(
            &input.scene_id,
            "dna-end",
            end_text,
            "headline",
            start,
            end,
            is_frame_cut,
            scene_w,
            scene_h,
            closing_scale,
            treatment,
            input.dna.grade.polarity,
            &input.dna.typography,
            &input.typography,
            &world_bg,
            &text_color,
            &accent_color,
            faces,
        ));
    }

    // 4. Music bed with learned pre-drop dropout/swell + automatic smooth tail fade-out.
    if let Some(music_src) = input.music.src.as_deref().filter(|s| !s.trim().is_empty()) {
        let music_dur = if input.music.duration_s > 0.5 {
            input.music.duration_s.min(duration_s)
        } else {
            duration_s
        };
        let mut music_anims: Vec<Value> = Vec::new();
        let base_vol = 0.78;
        if input.dna.sound.dropout_before_drop > 0.05
            && let Some(drop_act) = acts
                .iter()
                .find(|a| matches!(a.role, ActRole::Drop | ActRole::Climax) && a.start_s > 1.2)
        {
            let dip_len = f64::from(input.dna.sound.dropout_before_drop).clamp(0.2, 0.75);
            let dip_start = (drop_act.start_s - dip_len).max(0.2);
            push_tween_anim(
                &mut music_anims,
                "dna-music.dropout",
                "DNA pre-drop dropout",
                "custom",
                dip_start,
                dip_len * 0.65,
                OPT_SMOOTH,
                json!({ "volume": base_vol }),
                json!({ "volume": 0.14 }),
            );
            push_tween_anim(
                &mut music_anims,
                "dna-music.swell",
                "DNA drop swell",
                "custom",
                dip_start + dip_len * 0.65,
                dip_len * 0.35 + 0.12,
                OPT_EASE_OUT,
                json!({ "volume": 0.14 }),
                json!({ "volume": 0.88 }),
            );
        }
        // Automatic music tail fade-out over the final 1.2s (or 15% of duration).
        let fade_len = (duration_s * 0.15).clamp(0.5, 1.35);
        let fade_start = (duration_s - fade_len).max(0.0);
        push_tween_anim(
            &mut music_anims,
            "dna-music.tail-fade",
            "Music tail fade",
            "out",
            fade_start,
            fade_len,
            OPT_SMOOTH,
            json!({ "volume": base_vol }),
            json!({ "volume": 0.0 }),
        );
        operations.push(json!({
            "type": "add_layer",
            "sceneId": input.scene_id,
            "layerType": "audio",
            "properties": {
                "id": "dna-music",
                "name": input.music.name.clone().unwrap_or_else(|| "Music".to_string()),
                "src": music_src,
                "mediaStart": 0.0,
                "mediaDuration": round3(music_dur),
                "mediaOffset": 0.0,
                "mediaSourceDuration": round3(input.music.duration_s.max(music_dur)),
                "volume": base_vol,
                "animations": music_anims,
            }
        }));
    }

    // 5. Multi-layer Align::Land SFX hits at cut/transition boundaries from resolved SoundDna targets.
    if !input.sfx.is_empty() && compiled_slots.len() >= 2 {
        for (sfx_idx, slot) in compiled_slots.iter().skip(1).enumerate() {
            let target = &input.sfx[sfx_idx % input.sfx.len()];
            let land_at =
                (slot.start_s + f64::from(target.offset_from_cut_s)).clamp(0.05, duration_s - 0.15);
            let base_vol = (0.85 * 10_f64.powf(f64::from(target.rel_db.clamp(-18.0, 3.0)) / 20.0))
                .clamp(0.18, 0.95);
            let spec = SfxChoreographySpec {
                id_prefix: format!("sfx-dna-{}", slot.index),
                land_at,
                fps,
                transient_src: target.src.clone(),
                transient_peak_offset_s: target.peak_offset_s,
                transient_duration_s: target.duration_s.clamp(0.18, 1.6),
                riser_src: target.riser_src.clone(),
                riser_duration_s: 0.42,
                riser_reverse: false,
                sub_body_src: target.sub_src.clone(),
                sub_duration_s: 0.60,
                reverb_tail: None,
                room_tone_src: None,
                room_tone_span: None,
                room_tone_volume: 0.08,
                base_volume: round3(base_vol),
            };
            if let Ok(built) = build_layered_sfx_hit(&spec, duration_s) {
                for layer in built.layers {
                    if let Ok(mut layer_val) = serde_json::to_value(&layer)
                        && let Some(obj) = layer_val.as_object_mut()
                    {
                        obj.remove("type");
                        operations.push(json!({
                            "type": "add_layer",
                            "sceneId": input.scene_id,
                            "layerType": "audio",
                            "properties": Value::Object(obj.clone()),
                        }));
                    }
                }
            }
        }
    }

    // 6. Cues for acts + cuts.
    let mut cues: Vec<Value> = Vec::new();
    for (idx, act) in acts.iter().enumerate() {
        cues.push(json!({
            "name": format!("dna-{}-{}", act.role.as_str(), idx + 1),
            "time": round3(act.start_s),
            "kind": "marker",
            "fitted": true,
        }));
    }

    let durs: Vec<f64> = compiled_slots.iter().map(|s| s.dur_s).collect();
    let pacing_cv = round3(shot_duration_cv(&durs));

    let summary = vec![
        format!(
            "DNA compiled {} shots across {} unique clip(s) (CV {}, colorSpace linear-hdr, polarity {})",
            compiled_slots.len(),
            used_clip_ids.len(),
            pacing_cv,
            input.dna.grade.polarity.as_str(),
        ),
        format!(
            "type {} {}, transitions {}, J/L {}ms/{}ms, {} SFX hit(s)",
            input.typography.display_family,
            input.typography.display_weight as i64,
            compiled_slots
                .iter()
                .filter(|s| s.optical_transition.is_some())
                .count(),
            input.dna.sound.jl_lead_ms.round() as i64,
            input.dna.sound.jl_trail_ms.round() as i64,
            if input.sfx.is_empty() {
                0
            } else {
                compiled_slots.len().saturating_sub(1)
            },
        ),
    ];

    Ok(DnaCompiledPlan {
        operations,
        slots: compiled_slots,
        pacing_cv,
        cues,
        summary,
        world_bg,
        text_color,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_ops::{OperationContext, apply_operations};
    use kino_schema::{ColorSpace, create_document};

    fn saas_broll_clips() -> Vec<DnaClipMeta> {
        vec![
            DnaClipMeta {
                id: "clip-workspace".into(),
                src: "/api/media/clip-workspace".into(),
                name: "Workspace Wide".into(),
                dur_s: 12.0,
                width: 1920.0,
                height: 1080.0,
                scale: ShotScale::Ws,
                motion: 0.20,
                faces: vec![[0.36, 0.22, 0.26, 0.34]],
                luma: 0.68,
                speech_spans: vec![],
                has_audio: true,
                in_s: None,
                out_s: None,
            },
            DnaClipMeta {
                id: "clip-dashboard".into(),
                src: "/api/media/clip-dashboard".into(),
                name: "Dashboard UI".into(),
                dur_s: 12.0,
                width: 1920.0,
                height: 1080.0,
                scale: ShotScale::Ui,
                motion: 0.45,
                faces: vec![],
                luma: 0.52,
                speech_spans: vec![],
                has_audio: true,
                in_s: None,
                out_s: None,
            },
            DnaClipMeta {
                id: "clip-founder".into(),
                src: "/api/media/clip-founder".into(),
                name: "Founder Close".into(),
                dur_s: 12.0,
                width: 1920.0,
                height: 1080.0,
                scale: ShotScale::Cu,
                motion: 0.72,
                faces: vec![[0.38, 0.18, 0.24, 0.36]],
                luma: 0.38,
                speech_spans: vec![(1.0, 3.0)],
                has_audio: true,
                in_s: None,
                out_s: None,
            },
            DnaClipMeta {
                id: "clip-detail".into(),
                src: "/api/media/clip-detail".into(),
                name: "Macro Detail".into(),
                dur_s: 12.0,
                width: 1920.0,
                height: 1080.0,
                scale: ShotScale::Ecu,
                motion: 0.88,
                faces: vec![],
                luma: 0.26,
                speech_spans: vec![],
                has_audio: true,
                in_s: None,
                out_s: None,
            },
        ]
    }

    fn dna_swiss_editorial() -> DirectionDna {
        let mut transitions = BTreeMap::new();
        transitions.insert(TransitionKind::HardCut, 0.65);
        transitions.insert(TransitionKind::Dissolve, 0.25);
        transitions.insert(TransitionKind::MaskWipe, 0.10);
        let mut cameras = BTreeMap::new();
        cameras.insert(CameraMoveKind::Static, 0.65);
        cameras.insert(CameraMoveKind::Pan, 0.35);
        DirectionDna {
            pacing_ref: Some("yt:swiss-print".into()),
            grade_ref: Some("yt:swiss-print".into()),
            type_ref: Some("yt:swiss-print".into()),
            sound_ref: Some("yt:swiss-print".into()),
            arc: vec![
                ActDna {
                    role: ActRole::Intro,
                    start_frac: 0.0,
                    end_frac: 0.55,
                    cuts_per_10s: 2.8,
                    shot_len_p10: 2.2,
                    shot_len_p50: 3.4,
                    shot_len_p90: 4.5,
                    motion_energy: 0.18,
                    graphic_ratio: 0.2,
                    loudness_lufs: -17.0,
                },
                ActDna {
                    role: ActRole::Drop,
                    start_frac: 0.55,
                    end_frac: 0.82,
                    cuts_per_10s: 11.0,
                    shot_len_p10: 0.45,
                    shot_len_p50: 0.75,
                    shot_len_p90: 1.2,
                    motion_energy: 0.72,
                    graphic_ratio: 0.3,
                    loudness_lufs: -12.0,
                },
                ActDna {
                    role: ActRole::Outro,
                    start_frac: 0.82,
                    end_frac: 1.0,
                    cuts_per_10s: 3.0,
                    shot_len_p10: 1.8,
                    shot_len_p50: 2.8,
                    shot_len_p90: 3.6,
                    motion_energy: 0.22,
                    graphic_ratio: 0.2,
                    loudness_lufs: -16.0,
                },
            ],
            grade: GradeDna {
                shadows: OklabBand::new(0.32, 0.01, 0.03),
                midtones: OklabBand::new(0.68, 0.015, 0.045),
                highlights: OklabBand::new(0.94, 0.01, 0.03),
                chroma: 0.09,
                black_lift: 0.08,
                white_rolloff: 0.35,
                split_tone_hue_deg: 42.0,
                contrast_s: 0.42,
                softness: 0.12,
                halation: 0.08,
                grain: 0.12,
                polarity: GradePolarity::Light,
                per_act: vec![],
            },
            typography: TypeDna {
                weight: 0.11,
                width: 0.72,
                slant: 0.0,
                corners: 0.32,
                contrast: 0.74,
                rough: 0.04,
                dots: 0.01,
                display_height_frac: 0.08,
                caption_height_frac: 0.04,
                lowercase_share: 0.1,
                anchor_zone: TypeAnchorZone::Bottom,
                backdrop_style: TypeBackdropStyle::Card,
                dominant_reveal: TypeRevealKind::Words,
                text_share: 0.25,
                hold_median_s: 1.8,
            },
            sound: SoundDna {
                bpm: 96.0,
                beat_lock_ratio: 0.45,
                beat_phase_ms: 0.0,
                jl_lead_ms: 0.0,
                jl_trail_ms: 340.0,
                dropout_before_drop: 0.0,
                integrated_lufs: -16.0,
                dynamic_range_lu: 9.0,
                accents: vec![],
            },
            transition_weights: transitions,
            camera_weights: cameras,
            world_polarity: GradePolarity::Light,
            ..DirectionDna::default()
        }
    }

    fn dna_nocturnal_kinetic() -> DirectionDna {
        let mut transitions = BTreeMap::new();
        transitions.insert(TransitionKind::WhipPan, 0.55);
        transitions.insert(TransitionKind::Flash, 0.30);
        transitions.insert(TransitionKind::ZoomThrough, 0.15);
        let mut cameras = BTreeMap::new();
        cameras.insert(CameraMoveKind::Whip, 0.45);
        cameras.insert(CameraMoveKind::SpeedRamp, 0.35);
        cameras.insert(CameraMoveKind::Push, 0.20);
        DirectionDna {
            pacing_ref: Some("yt:nocturnal-kinetic".into()),
            grade_ref: Some("yt:nocturnal-kinetic".into()),
            type_ref: Some("yt:nocturnal-kinetic".into()),
            sound_ref: Some("yt:nocturnal-kinetic".into()),
            arc: vec![
                ActDna {
                    role: ActRole::Drop,
                    start_frac: 0.0,
                    end_frac: 0.48,
                    cuts_per_10s: 13.5,
                    shot_len_p10: 0.42,
                    shot_len_p50: 0.72,
                    shot_len_p90: 1.1,
                    motion_energy: 0.92,
                    graphic_ratio: 0.35,
                    loudness_lufs: -9.5,
                },
                ActDna {
                    role: ActRole::Breath,
                    start_frac: 0.48,
                    end_frac: 0.72,
                    cuts_per_10s: 3.5,
                    shot_len_p10: 1.6,
                    shot_len_p50: 2.5,
                    shot_len_p90: 3.2,
                    motion_energy: 0.30,
                    graphic_ratio: 0.15,
                    loudness_lufs: -14.5,
                },
                ActDna {
                    role: ActRole::Climax,
                    start_frac: 0.72,
                    end_frac: 1.0,
                    cuts_per_10s: 14.0,
                    shot_len_p10: 0.40,
                    shot_len_p50: 0.68,
                    shot_len_p90: 1.0,
                    motion_energy: 0.95,
                    graphic_ratio: 0.40,
                    loudness_lufs: -8.8,
                },
            ],
            grade: GradeDna {
                shadows: OklabBand::new(0.11, -0.02, -0.055),
                midtones: OklabBand::new(0.36, -0.015, -0.04),
                highlights: OklabBand::new(0.84, 0.04, 0.05),
                chroma: 0.16,
                black_lift: 0.02,
                white_rolloff: 0.62,
                split_tone_hue_deg: 215.0,
                contrast_s: 0.82,
                softness: 0.08,
                halation: 0.48,
                grain: 0.34,
                polarity: GradePolarity::Dark,
                per_act: vec![],
            },
            typography: TypeDna {
                weight: 0.22,
                width: 0.46,
                slant: 0.0,
                corners: 0.82,
                contrast: 0.12,
                rough: 0.05,
                dots: 0.01,
                display_height_frac: 0.10,
                caption_height_frac: 0.045,
                lowercase_share: 0.0,
                anchor_zone: TypeAnchorZone::Center,
                backdrop_style: TypeBackdropStyle::Scrim,
                dominant_reveal: TypeRevealKind::Letters,
                text_share: 0.35,
                hold_median_s: 1.4,
            },
            sound: SoundDna {
                bpm: 138.0,
                beat_lock_ratio: 0.92,
                beat_phase_ms: -15.0,
                jl_lead_ms: 260.0,
                jl_trail_ms: 0.0,
                dropout_before_drop: 0.45,
                integrated_lufs: -9.5,
                dynamic_range_lu: 5.0,
                accents: vec![],
            },
            transition_weights: transitions,
            camera_weights: cameras,
            world_polarity: GradePolarity::Dark,
            ..DirectionDna::default()
        }
    }

    #[test]
    fn hypothesis_b_contrasting_dna_profiles_diverge_on_identical_clips() {
        let clips = saas_broll_clips();
        let ref_cuts = vec![3.2, 6.4, 9.6, 12.8];

        let plan_a = compile_direction_dna(&DnaCompileInput {
            scene_id: "scene-1".into(),
            scene_name: "Swiss Editorial".into(),
            duration_s: 16.0,
            seed: 101,
            dna: dna_swiss_editorial(),
            reference_cuts_s: ref_cuts.clone(),
            clips: clips.clone(),
            music: MusicPlan {
                src: Some("/api/media/music-bed".into()),
                name: Some("Bed".into()),
                duration_s: 30.0,
                bpm: 96.0,
                ..MusicPlan::default()
            },
            typography: ResolvedTypeTarget {
                display_family: "Mazius Display".into(),
                display_weight: 400.0,
                body_family: "Absans".into(),
                body_weight: 400.0,
                title_text: Some("Built for clarity".into()),
                end_text: Some("Start shipping".into()),
                beat_headlines: vec![],
            },
            sfx: vec![ResolvedSfxTarget {
                label: "paper foley click".into(),
                src: "/api/media/sfx-foley".into(),
                name: "Foley Click".into(),
                duration_s: 0.35,
                peak_offset_s: 0.04,
                offset_from_cut_s: 0.0,
                rel_db: -6.0,
                riser_src: None,
                sub_src: None,
            }],
            ..DnaCompileInput::default()
        })
        .expect("compile plan A");

        let plan_b = compile_direction_dna(&DnaCompileInput {
            scene_id: "scene-1".into(),
            scene_name: "Nocturnal Kinetic".into(),
            duration_s: 16.0,
            seed: 202,
            dna: dna_nocturnal_kinetic(),
            reference_cuts_s: ref_cuts.clone(),
            clips,
            music: MusicPlan {
                src: Some("/api/media/music-bed".into()),
                name: Some("Bed".into()),
                duration_s: 30.0,
                bpm: 138.0,
                ..MusicPlan::default()
            },
            typography: ResolvedTypeTarget {
                display_family: "Commune Nuit Debout".into(),
                display_weight: 400.0,
                body_family: "Commit Mono".into(),
                body_weight: 400.0,
                title_text: Some("Built for clarity".into()),
                end_text: Some("Start shipping".into()),
                beat_headlines: vec![],
            },
            sfx: vec![ResolvedSfxTarget {
                label: "deep sub impact".into(),
                src: "/api/media/sfx-impact".into(),
                name: "Sub Impact".into(),
                duration_s: 0.65,
                peak_offset_s: 0.03,
                offset_from_cut_s: -0.02,
                rel_db: -2.0,
                riser_src: Some("/api/media/sfx-riser".into()),
                sub_src: Some("/api/media/sfx-sub".into()),
            }],
            ..DnaCompileInput::default()
        })
        .expect("compile plan B");

        // Anti-metronome contrast (CV >= 0.45) on both timelines.
        assert!(
            plan_a.pacing_cv >= ANTI_METRONOME_MIN_CV,
            "plan A CV {} < 0.45",
            plan_a.pacing_cv
        );
        assert!(
            plan_b.pacing_cv >= ANTI_METRONOME_MIN_CV,
            "plan B CV {} < 0.45",
            plan_b.pacing_cv
        );

        // Anti-copy jitter: no internal cut timestamp clones reference_cuts_s verbatim.
        for plan in [&plan_a, &plan_b] {
            for slot in plan.slots.iter().skip(1) {
                for &rc in &ref_cuts {
                    assert!(
                        (slot.start_s - rc).abs() >= 0.05,
                        "cut {} too close to ref cut {}",
                        slot.start_s,
                        rc
                    );
                }
            }
        }

        // Pairwise pacing curve correlation < 0.50.
        let curve_a = pacing_curve_from_slots(&plan_a.slots, 16.0, 32);
        let curve_b = pacing_curve_from_slots(&plan_b.slots, 16.0, 32);
        let corr = pearson_correlation(&curve_a, &curve_b);
        assert!(
            corr < 0.50,
            "expected pacing correlation < 0.50, got {corr}"
        );

        // Distinct world polarity palettes & linear-hdr applied cleanly through kino_ops.
        assert_ne!(plan_a.world_bg, plan_b.world_bg);
        assert_ne!(plan_a.text_color, plan_b.text_color);

        // Zero overlapping spans on any clip in either plan.
        for plan in [&plan_a, &plan_b] {
            let mut by_clip: BTreeMap<&str, Vec<(f64, f64)>> = BTreeMap::new();
            for s in &plan.slots {
                by_clip
                    .entry(&s.clip_id)
                    .or_default()
                    .push((s.media_offset_s, s.media_offset_s + s.dur_s));
            }
            for (clip_id, mut spans) in by_clip {
                spans.sort_by(|a, b| a.0.total_cmp(&b.0));
                for pair in spans.windows(2) {
                    assert!(
                        pair[0].1 <= pair[1].0 + 1e-3,
                        "overlapping spans on {clip_id}: {:?}",
                        spans
                    );
                }
            }
        }

        // Distinct J/L-cut offsets (A uses L-cut audioTrail; B uses J-cut audioLead).
        assert!(plan_a.slots.iter().any(|s| s.audio_trail_s > 0.05));
        assert!(plan_b.slots.iter().any(|s| s.audio_lead_s > 0.05));

        // Distinct optical transitions (B uses whip-pan/film-burn/whip-zoom).
        let opt_a = plan_a
            .slots
            .iter()
            .filter(|s| {
                matches!(
                    s.optical_transition.as_deref(),
                    Some("whip-pan" | "whip-zoom" | "film-burn")
                )
            })
            .count();
        let opt_b = plan_b
            .slots
            .iter()
            .filter(|s| {
                matches!(
                    s.optical_transition.as_deref(),
                    Some("whip-pan" | "whip-zoom" | "film-burn")
                )
            })
            .count();
        assert!(
            opt_b > opt_a,
            "expected kinetic plan B to use more whip/burn transitions (A={opt_a}, B={opt_b})"
        );

        // Apply both compiled operation lists to real kino Documents via kino_ops.
        for plan in [&plan_a, &plan_b] {
            let mut doc = create_document();
            doc.scenes[0].id = "scene-1".to_string();
            let applied = apply_operations(&doc, &plan.operations, &OperationContext::default())
                .expect("compiled ops apply cleanly");
            let scene = &applied.document.scenes[0];
            assert_eq!(scene.color_space, ColorSpace::LinearHdr);
            assert!(scene.finish.is_some());
            assert!(scene.layers.iter().any(|l| l.id == "dna-music"));
        }
    }

    #[test]
    fn a_720p_clip_is_never_drawn_past_twice_its_pixels() {
        let mut clips = saas_broll_clips();
        for c in &mut clips {
            (c.width, c.height) = (1280.0, 720.0);
        }
        let mut dna = dna_nocturnal_kinetic();
        dna.seed_id = "ui-as-cinema".to_string();
        for seed in 0..24 {
            let plan = compile_direction_dna(&DnaCompileInput {
                scene_id: "scene-1".into(),
                width: 1920.0,
                height: 1080.0,
                duration_s: 16.0,
                seed,
                dna: dna.clone(),
                clips: clips.clone(),
                ..DnaCompileInput::default()
            })
            .expect("a plan");
            for op in &plan.operations {
                if op["layerType"] != "video" {
                    continue;
                }
                let props = &op["properties"];
                let moves = props["animations"].as_array().into_iter().flatten();
                let camera =
                    moves.filter(|a| a["id"].as_str().is_some_and(|id| id.contains(".cam-")));
                let peak = camera
                    .flat_map(|a| [&a["from"]["scaleX"], &a["to"]["scaleX"]])
                    .filter_map(Value::as_f64)
                    .fold(1.0, f64::max);
                let drawn = props["width"].as_f64().expect("a width") * peak / 1280.0;
                assert!(
                    drawn <= 2.0,
                    "seed {seed}: {} is drawn {drawn:.2}x",
                    props["name"]
                );
            }
        }
    }

    #[test]
    fn full_frame_bleed_wide_font_safe_zone_and_no_pill_badges() {
        let mut clips = saas_broll_clips();
        for c in &mut clips {
            c.width = 1280.0;
            c.height = 720.0;
        }
        let mut dna = dna_nocturnal_kinetic();
        dna.seed_id = "sound-led-montage".to_string();
        dna.typography.display_height_frac = 0.135;
        let plan = compile_direction_dna(&DnaCompileInput {
            scene_id: "scene-1".into(),
            scene_name: "Visual Craft".into(),
            width: 1920.0,
            height: 1080.0,
            duration_s: 16.0,
            seed: 77,
            dna,
            clips,
            typography: ResolvedTypeTarget {
                display_family: "Mattone".into(),
                display_weight: 700.0,
                body_family: "Departure Mono".into(),
                body_weight: 400.0,
                title_text: Some("Looma".into()),
                end_text: Some("Go live".into()),
                beat_headlines: vec![],
            },
            ..DnaCompileInput::default()
        })
        .expect("compile full-frame bleed plan");

        let mut video_count = 0usize;
        for op in &plan.operations {
            if op["type"] != "add_layer" {
                continue;
            }
            let props = &op["properties"];
            match op["layerType"].as_str() {
                Some("video") => {
                    video_count += 1;
                    let x = props["x"].as_f64().unwrap();
                    let y = props["y"].as_f64().unwrap();
                    let w = props["width"].as_f64().unwrap();
                    let h = props["height"].as_f64().unwrap();
                    assert!(
                        x <= 0.0 && y <= 0.0 && x + w >= 1920.0 && y + h >= 1080.0,
                        "video layer must full-bleed 1920x1080, got ({x},{y},{w},{h})"
                    );
                    assert_eq!(props["objectFit"].as_str(), Some("cover"));
                }
                Some("rectangle") => {
                    // Never emit rounded pill/badge rectangles behind text.
                    assert_eq!(props["radius"].as_f64().unwrap_or(0.0), 0.0);
                    let w = props["width"].as_f64().unwrap_or(0.0);
                    let h = props["height"].as_f64().unwrap_or(0.0);
                    assert!(
                        w >= 1920.0 || h >= 1080.0,
                        "decor rectangle must be full-bleed/full-width/full-height, not a small badge ({w}x{h})"
                    );
                }
                Some("text") => {
                    let y = props["y"].as_f64().unwrap();
                    let w = props["width"].as_f64().unwrap();
                    let h = props["height"].as_f64().unwrap();
                    let fs = props["fontSize"].as_f64().unwrap();
                    assert!(
                        y >= 1080.0 * 0.08 - 1.0 && y + h <= 1080.0 * 0.92 + 1.0,
                        "text y={y}, h={h} must stay inside EBU R95 safe zone"
                    );
                    assert!(
                        fs >= 46.0,
                        "headline fontSize {fs} must stay above 4% type_min floor"
                    );
                    assert!(
                        (380.0..=1920.0 * 0.84 + 1.0).contains(&w),
                        "wide-font text box width {w} out of safe range"
                    );
                }
                _ => {}
            }
        }
        assert!(video_count >= 3, "expected compiled video shots");
    }

    #[test]
    fn studio_camera_grammar_avoids_slow_zoom_streaks_and_adds_snap_and_hero_tilt() {
        let clips = saas_broll_clips();
        let mut dna = dna_nocturnal_kinetic();
        dna.camera_weights.clear();
        dna.camera_weights.insert(CameraMoveKind::Push, 0.55);
        dna.camera_weights.insert(CameraMoveKind::SpeedRamp, 0.45);
        dna.seed_id = "ui-as-cinema".to_string();

        let plan = compile_direction_dna(&DnaCompileInput {
            scene_id: "scene-1".into(),
            scene_name: "Studio Grammar".into(),
            duration_s: 16.0,
            seed: 42,
            dna,
            clips,
            typography: ResolvedTypeTarget {
                display_family: "Mattone".into(),
                display_weight: 700.0,
                body_family: "Departure Mono".into(),
                body_weight: 400.0,
                title_text: Some("Studio".into()),
                end_text: Some("Ship it".into()),
                beat_headlines: vec![],
            },
            ..DnaCompileInput::default()
        })
        .expect("compile studio grammar");

        let mut slow_zoom_streak = 0usize;
        let mut max_slow_zoom_streak = 0usize;
        let mut saw_snap_punch = false;
        let mut saw_hero_tilt = false;
        let mut saw_clean_hold = false;

        for op in &plan.operations {
            if op["type"] != "add_layer" || op["layerType"] != "video" {
                continue;
            }
            let anims = op["properties"]["animations"].as_array().unwrap();
            let mut is_slow_zoom = false;
            for anim in anims {
                let id = anim["id"].as_str().unwrap_or("");
                let from = anim.get("from").and_then(Value::as_object);
                let to = anim.get("to").and_then(Value::as_object);
                let has_scale = from
                    .is_some_and(|m| m.contains_key("scaleX") || m.contains_key("scaleY"))
                    || to.is_some_and(|m| m.contains_key("scaleX") || m.contains_key("scaleY"));
                let has_xy = from.is_some_and(|m| m.contains_key("x") || m.contains_key("y"))
                    || to.is_some_and(|m| m.contains_key("x") || m.contains_key("y"));
                if id.contains(".cam-") && has_scale {
                    assert!(
                        !has_xy,
                        "camera zoom anim {id} must never animate x/y alongside scale"
                    );
                }
                if id.ends_with(".cam-snap-punch") {
                    saw_snap_punch = true;
                    let dur = anim["duration"].as_f64().unwrap();
                    assert!(dur <= 0.16, "snap punch must be crisp 0.15s, got {dur}");
                    assert_eq!(anim["to"]["scaleX"].as_f64(), Some(1.1));
                    assert_eq!(anim["to"]["scaleY"].as_f64(), Some(1.1));
                }
                if id.ends_with(".cam-hero-tilt") {
                    saw_hero_tilt = true;
                    assert_eq!(anim["from"]["perspective"].as_f64(), Some(1100.0));
                    assert_eq!(anim["to"]["perspective"].as_f64(), Some(1100.0));
                    assert!(anim["from"]["rotateY"].as_f64().unwrap().abs() >= 6.9);
                    assert_eq!(anim["to"]["rotateY"].as_f64(), Some(0.0));
                }
                if id.ends_with(".cam-push")
                    || id.ends_with(".cam-pull")
                    || id.ends_with(".cam-ramp")
                {
                    is_slow_zoom = true;
                }
            }
            if !anims
                .iter()
                .any(|a| a["id"].as_str().unwrap_or("").contains(".cam-"))
            {
                saw_clean_hold = true;
            }
            if is_slow_zoom {
                slow_zoom_streak += 1;
                max_slow_zoom_streak = max_slow_zoom_streak.max(slow_zoom_streak);
            } else {
                slow_zoom_streak = 0;
            }
        }

        assert!(
            max_slow_zoom_streak <= 1,
            "never allow >1 consecutive slow Ken-Burns zoom drift, got streak {max_slow_zoom_streak}"
        );
        assert!(
            saw_snap_punch,
            "expected at least one beat-locked snap punch-in"
        );
        assert!(
            saw_hero_tilt,
            "expected at least one 3D perspective hero tilt"
        );
        assert!(
            saw_clean_hold || plan.slots.len() >= 4,
            "expected varied shot motion including holds or multi-slot alternation"
        );
    }

    #[test]
    fn beat_headlines_emit_alternating_non_overlapping_chapter_titles() {
        let clips = saas_broll_clips();
        let plan = compile_direction_dna(&DnaCompileInput {
            scene_id: "scene-1".into(),
            scene_name: "Chapters".into(),
            duration_s: 18.0,
            seed: 9,
            dna: dna_swiss_editorial(),
            clips,
            typography: ResolvedTypeTarget {
                display_family: "Mattone".into(),
                display_weight: 700.0,
                body_family: "Departure Mono".into(),
                body_weight: 400.0,
                title_text: Some("Open Hook".into()),
                end_text: Some("Start Now".into()),
                beat_headlines: vec![
                    "Capture".into(),
                    "Arrange".into(),
                    "Polish".into(),
                    "Export".into(),
                ],
            },
            ..DnaCompileInput::default()
        })
        .expect("compile beat headlines");

        let mut beat_texts: Vec<(String, f64, f64, f64, f64)> = Vec::new();
        let mut has_full_bleed = 0usize;
        let mut has_split = 0usize;
        for op in &plan.operations {
            if op["type"] != "add_layer" {
                continue;
            }
            let id = op["properties"]["id"].as_str().unwrap_or("");
            if !id.starts_with("dna-beat-") {
                continue;
            }
            if id.ends_with("-card") {
                has_full_bleed += 1;
            } else if id.ends_with("-split") {
                has_split += 1;
            } else if id.ends_with("-text") {
                let anims = op["properties"]["animations"].as_array().unwrap();
                let show_t = anims
                    .iter()
                    .find(|a| a["kind"] == "show")
                    .and_then(|a| a["start"].as_f64())
                    .unwrap();
                let hide_t = anims
                    .iter()
                    .find(|a| a["kind"] == "hide")
                    .and_then(|a| a["start"].as_f64())
                    .unwrap();
                let x = op["properties"]["x"].as_f64().unwrap();
                let y = op["properties"]["y"].as_f64().unwrap();
                beat_texts.push((id.to_string(), show_t, hide_t, x, y));
            }
        }

        assert!(
            beat_texts.len() >= 3,
            "expected chapter beats, got {}",
            beat_texts.len()
        );
        assert!(
            has_full_bleed >= 1 && has_split >= 1,
            "expected alternating card/split treatments"
        );
        for pair in beat_texts.windows(2) {
            assert!(
                pair[0].2 <= pair[1].1 + 1e-3,
                "beat headlines must not overlap: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
            assert!(
                (pair[0].3 - pair[1].3).abs() > 1.0 || (pair[0].4 - pair[1].4).abs() > 1.0,
                "consecutive beat headlines must not share identical (x, y): {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }
        // Apply through kino_ops to guarantee valid schema/animations.
        let mut doc = create_document();
        doc.scenes[0].id = "scene-1".to_string();
        apply_operations(&doc, &plan.operations, &OperationContext::default())
            .expect("beat headline ops apply cleanly");
    }
}
