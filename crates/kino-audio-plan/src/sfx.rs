//! Sound effect feature extraction & classification
//! and sound-on-action planning & placement.

use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;

use kino_anim::{MediaPlaybackRange, media_playback_range, volume_at};
use kino_schema::{
    Animation, AudioFxRack, Cue, CueKind, Document, EqBand, Layer, LayerType, ParametricEq4,
    ReverbFx, Rhythm, SaturationFx, Scene, TransientShaperFx, create_layer,
};
use serde::{Deserialize, Serialize};

use crate::AudioPlanError;
use crate::beats::fft;
use crate::common::{
    anim_duration, anim_touches_volume, make_volume_anim, round_places, round1, round2, round3,
};
use crate::mix::{BedSpec, LoudnessCurve, bed_loudness, heard_loudness};
use crate::music::{SongMoveActionHint, SongMoveOp, SongMoveResult, apply_song_move_operation};

// ---------------------------------------------------------------- SFX features

const FRAME_SECONDS: f64 = 0.023;
const ENVELOPE_SECONDS: f64 = 0.005;
const PEAK_DB: f64 = 12.0;
const NEIGHBORS: usize = 12;
const TONAL_FROM: f64 = 200.0;
const CHOP_SECONDS: f64 = 0.02;
const USE_OCTAVES: f64 = 0.5;

/// Tonality threshold at or above which a sound is considered pitched.
pub const TONAL: f64 = 0.35;
/// Semitone drop within `FALL_SECONDS` that identifies a laser sweep (`LASER_FALL`).
pub const LASER_FALL: i32 = 12;
pub const FALL_SECONDS: f64 = 0.15;

pub const SOUND_FAMILIES: &[&str] = &[
    "whoosh", "impact", "riser", "hit", "glitch", "ui", "foley", "tonal", "game", "sci-fi",
    "cartoon", "voice", "other",
];
pub const THEMED_FAMILIES: &[&str] = &["game", "sci-fi", "cartoon"];
pub const MATCH_BRIGHTNESS: &[&str] = &["whoosh", "whip", "glitch", "text-hit", "click"];

/// Built-in game-UI and sci-fi pack source keys excluded from automatic editorial SFX selection.
pub const GAME_PACK_SOURCES: &[&str] = &["kenney-interface", "kenney-scifi"];

/// Numbered ID prefixes from the bundled Kenney interface sound pack.
const KENNEY_INTERFACE_PREFIXES: &[&str] = &[
    "back",
    "bong",
    "click",
    "close",
    "confirmation",
    "drop",
    "error",
    "glass",
    "glitch",
    "maximize",
    "minimize",
    "open",
    "pluck",
    "question",
    "scratch",
    "scroll",
    "select",
    "switch",
    "tick",
    "toggle",
];

/// Substrings that identify game-UI or sci-fi pack SFX entries (e.g. `sfx:laser-small-1`).
const GAME_SCIFI_ID_TOKENS: &[&str] = &[
    "laser",
    "zap",
    "phaser",
    "blaster",
    "force-field",
    "computer-noise",
    "space-engine",
    "door-close",
    "door-open",
    "explosion-crunch",
    "impact-metal",
    "low-frequency-explosion",
    "8-bit",
    "8bit",
    "arcade",
    "kenney",
];

/// True when `source` belongs to a game-UI or sci-fi pack excluded from default editorial picks.
pub fn is_game_pack_sfx_source(source: &str) -> bool {
    let lower = source.trim().to_ascii_lowercase();
    GAME_PACK_SOURCES.contains(&lower.as_str()) || lower.contains("kenney")
}

/// True when `id` (with or without `sfx:` prefix) identifies a Kenney game-UI or sci-fi SFX entry.
pub fn is_game_pack_sfx_id(id: &str) -> bool {
    let clean = id
        .trim()
        .strip_prefix("sfx:")
        .unwrap_or(id.trim())
        .to_ascii_lowercase();
    if clean.is_empty() {
        return false;
    }
    if GAME_SCIFI_ID_TOKENS.iter().any(|tok| clean.contains(tok)) {
        return true;
    }
    if let Some((prefix, suffix)) = clean.rsplit_once('-')
        && !suffix.is_empty()
        && suffix.chars().all(|c| c.is_ascii_digit())
        && KENNEY_INTERFACE_PREFIXES.contains(&prefix)
    {
        return true;
    }
    false
}

/// True when a sound candidate is allowed for automatic editorial selection.
///
/// Game-UI and sci-fi packs (such as `kenney-interface` and `kenney-scifi`, including
/// `sfx:laser-small-1`) are excluded unless the caller requested that exact ID or explicitly
/// asked for a `game` or `sci-fi` theme tag.
pub fn is_editorial_sfx_allowed(
    id: &str,
    source: Option<&str>,
    family: Option<&str>,
    explicit_id: Option<&str>,
    requested_tags: &[&str],
) -> bool {
    let normalize = |raw: &str| {
        raw.trim()
            .strip_prefix("sfx:")
            .unwrap_or(raw.trim())
            .to_ascii_lowercase()
    };
    if let Some(exact) = explicit_id
        && normalize(exact) == normalize(id)
    {
        return true;
    }
    let joined_tags = requested_tags.join(" ");
    let themes = themes_called_for(&joined_tags, "");
    let game_or_scifi_asked = themes
        .asked
        .iter()
        .any(|t| matches!(t.as_str(), "game" | "sci-fi"));
    if game_or_scifi_asked {
        return true;
    }
    if source.is_some_and(is_game_pack_sfx_source) {
        return false;
    }
    if is_game_pack_sfx_id(id) {
        return false;
    }
    if let Some(fam) = family
        && THEMED_FAMILIES.contains(&fam)
    {
        return false;
    }
    true
}

pub const SOUND_LABELS: &[(&str, &str)] = &[
    ("whoosh", "whoosh"),
    ("swish", "whoosh"),
    ("cinematic impact", "impact"),
    ("boom", "impact"),
    ("explosion", "impact"),
    ("drum hit", "hit"),
    ("punch", "hit"),
    ("snap", "hit"),
    ("riser", "riser"),
    ("reverse swell", "riser"),
    ("glitch noise", "glitch"),
    ("digital stutter", "glitch"),
    ("UI click", "ui"),
    ("notification beep", "ui"),
    ("camera shutter", "foley"),
    ("footsteps", "foley"),
    ("door", "foley"),
    ("cloth rustle", "foley"),
    ("paper rustle", "foley"),
    ("glass clink", "foley"),
    ("keyboard typing", "foley"),
    ("water splash", "foley"),
    ("plucked string", "tonal"),
    ("bell chime", "tonal"),
    ("piano note", "tonal"),
    ("video game coin", "game"),
    ("video game UI beep", "game"),
    ("8-bit power up", "game"),
    ("laser zap", "sci-fi"),
    ("sci-fi computer blip", "sci-fi"),
    ("spaceship", "sci-fi"),
    ("cartoon boing", "cartoon"),
    ("slide whistle", "cartoon"),
    ("cartoon bonk", "cartoon"),
    ("wood knock", "foley"),
    ("metal clang", "foley"),
    ("rain shower", "foley"),
    ("wind gust", "foley"),
    ("ocean wave", "foley"),
    ("thunder rumble", "foley"),
    ("crackling fire", "foley"),
    ("running engine", "foley"),
    ("machine hum", "foley"),
    ("alarm siren", "foley"),
    ("clock tick", "foley"),
    ("heartbeat", "foley"),
    ("creaking door", "foley"),
    ("bird chirp", "foley"),
    ("static hiss", "glitch"),
    ("low drone", "tonal"),
];

pub fn label_prompt(label: &str) -> String {
    format!("the sound of a {label}")
}

/// Effect kinds accepted by each visible action kind in the automatic pass (`EDIT_KINDS`).
pub fn edit_kinds_for(action_kind: &str) -> &'static [&'static str] {
    match action_kind {
        "whip" | "whoosh" => &["whoosh"],
        "glitch" => &["glitch"],
        "flash" => &["impact"],
        "impact" => &["impact", "hit"],
        "text-hit" => &["click", "hit"],
        "click" => &["click"],
        _ => &[],
    }
}

/// Spectral and envelope measurements of one sound effect (`soundFeatures`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundFeatures {
    pub seconds: f64,
    pub attack: f64,
    pub decay: f64,
    pub peak_share: f64,
    pub chop: f64,
    pub centroid: i32,
    pub bandwidth: i32,
    pub tonality: f64,
    pub low: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<i32>,
    pub fall: i32,
    pub peak_db: f64,
}

/// Compact persisted facts stored on a sound's `heard` record (`factsOf`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundFacts {
    pub seconds: f64,
    pub tonality: f64,
    pub centroid: i32,
    #[serde(default)]
    pub fall: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// Pre-computed description record of a library sound (`heard`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeardRecord {
    #[serde(default)]
    pub words: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#use: Option<String>,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub clap: Vec<(String, f64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<SoundFacts>,
}

fn envelope_db(samples: &[f32], sample_rate: f64, seconds: f64) -> (Vec<f64>, usize) {
    let width = ((sample_rate * seconds).round() as usize).max(1);
    let mut out = Vec::with_capacity(samples.len().div_ceil(width));
    let mut start = 0;
    while start < samples.len() {
        let end = samples.len().min(start + width);
        let mut sum = 0.0_f64;
        for &s in &samples[start..end] {
            let sf = s as f64;
            sum += sf * sf;
        }
        let denom = (end - start).max(1) as f64;
        out.push(10.0 * (sum / denom + 1e-12).log10());
        start += width;
    }
    (out, width)
}

fn pitch_fall(track: &[(f64, f64)]) -> i32 {
    if track.len() < 3 {
        return 0;
    }
    let mut fall = 0.0_f64;
    for i in 0..track.len() {
        let (t_i, hz_i) = track[i];
        let mut j = i + 1;
        while j < track.len() && track[j].0 - t_i <= FALL_SECONDS {
            let hz_j = track[j].1;
            if hz_i > 0.0 && hz_j > 0.0 {
                fall = fall.max(12.0 * (hz_i / hz_j).log2());
            }
            j += 1;
        }
    }
    fall.round() as i32
}

/// Measure envelope, spectral, and pitch-sweep features of mono PCM samples (`soundFeatures`).
pub fn sound_features(samples: &[f32], sample_rate: f64) -> Option<SoundFeatures> {
    if samples.is_empty() || sample_rate.is_nan() || sample_rate <= 0.0 {
        return None;
    }
    let (db, width) = envelope_db(samples, sample_rate, ENVELOPE_SECONDS);
    if db.is_empty() {
        return None;
    }
    let mut loudest = 0usize;
    for (idx, &v) in db.iter().enumerate() {
        if v > db[loudest] {
            loudest = idx;
        }
    }
    let top = db[loudest];
    if top.is_nan() || top <= -90.0 {
        return None;
    }
    let win_sec = |idx: usize| (idx * width) as f64 / sample_rate;
    let first = db.iter().position(|&v| v >= top - 40.0)?;
    let last = db.iter().rposition(|&v| v >= top - 40.0)?;
    let mut rise = loudest;
    for (i, &v) in db.iter().enumerate().take(loudest + 1).skip(first) {
        if v >= top - 20.0 {
            rise = i;
            break;
        }
    }
    let mut fall_idx = loudest;
    for i in (loudest..=last).rev() {
        if db[i] >= top - 20.0 {
            fall_idx = i;
            break;
        }
    }

    let (coarse, _) = envelope_db(samples, sample_rate, CHOP_SECONDS);
    let coarse_top = coarse.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut chops = 0usize;
    let mut last_chop: isize = isize::MIN / 2;
    for i in 4..coarse.len() {
        let floor = coarse[i - 1]
            .min(coarse[i - 2])
            .min(coarse[i - 3])
            .min(coarse[i - 4]);
        if coarse[i] - floor >= 9.0
            && coarse[i] >= coarse_top - 25.0
            && (i as isize) - last_chop >= 2
        {
            chops += 1;
            last_chop = i as isize;
        }
    }
    let seconds = win_sec(last - first + 1);
    let mut peak = 0.0_f64;
    for &s in samples {
        peak = peak.max((s as f64).abs());
    }

    let frame_exp = (sample_rate * FRAME_SECONDS).log2().round().max(3.0) as u32;
    let frame_size = 1usize << frame_exp;
    let hop = frame_size / 2;
    let half = frame_size / 2;
    let bin_hz = sample_rate / frame_size as f64;
    let mut hann = vec![0.0_f64; frame_size];
    for (i, h) in hann.iter_mut().enumerate() {
        *h = 0.5 - 0.5 * ((2.0 * PI * i as f64) / (frame_size - 1) as f64).cos();
    }

    let from = (first * width) as isize;
    let to = samples.len().min((last + 1) * width) as isize;
    struct SpecFrame {
        power: Vec<f64>,
        energy: f64,
        at: f64,
    }
    let mut frames: Vec<SpecFrame> = Vec::new();
    let mut start = from - (frame_size / 2) as isize;
    while start < to - (frame_size / 4) as isize || frames.is_empty() {
        let mut re = vec![0.0_f64; frame_size];
        let mut im = vec![0.0_f64; frame_size];
        for i in 0..frame_size {
            let at = start + i as isize;
            if at >= 0 && (at as usize) < samples.len() {
                re[i] = samples[at as usize] as f64 * hann[i];
            }
        }
        fft(&mut re, &mut im);
        let mut power = vec![0.0_f64; half];
        let mut energy = 0.0_f64;
        for k in 1..half {
            let p = re[k] * re[k] + im[k] * im[k];
            power[k] = p;
            energy += p;
        }
        frames.push(SpecFrame {
            power,
            energy,
            at: (start as f64 + frame_size as f64 / 2.0) / sample_rate,
        });
        if start > to {
            break;
        }
        start += hop as isize;
    }

    let loudest_frame = frames.iter().map(|f| f.energy).fold(0.0_f64, f64::max);
    if loudest_frame.is_nan() || loudest_frame <= 0.0 {
        return None;
    }

    let lowest_tonal_bin = ((TONAL_FROM / bin_hz).ceil() as usize).max(1);
    let mut weight = 0.0_f64;
    let mut centroid = 0.0_f64;
    let mut spread = 0.0_f64;
    let mut tonal = 0.0_f64;
    let mut upper = 0.0_f64;
    let mut low = 0.0_f64;
    let mut strongest = vec![0.0_f64; half];
    let mut track: Vec<(f64, f64)> = Vec::new();

    for frame in &frames {
        if frame.energy.is_nan()
            || frame.energy <= 0.0
            || 10.0 * (frame.energy / loudest_frame).log10() < -30.0
        {
            continue;
        }
        if 10.0 * (frame.energy / loudest_frame).log10() >= -20.0 && lowest_tonal_bin < half {
            let mut top_k = lowest_tonal_bin;
            for k in (lowest_tonal_bin + 1)..half {
                if frame.power[k] > frame.power[top_k] {
                    top_k = k;
                }
            }
            let a = top_k.saturating_sub(NEIGHBORS).max(1);
            let b = (top_k + NEIGHBORS).min(half - 1);
            let mut mean_log = 0.0_f64;
            for &power in &frame.power[a..=b] {
                mean_log += (power + 1e-20).log10();
            }
            mean_log /= (b - a + 1) as f64;
            if 10.0 * ((frame.power[top_k] + 1e-20).log10() - mean_log) >= PEAK_DB {
                track.push((frame.at, top_k as f64 * bin_hz));
            }
        }

        let mut sum_f = 0.0_f64;
        for (k, &power) in frame.power.iter().enumerate().take(half).skip(1) {
            sum_f += k as f64 * bin_hz * power;
        }
        let c = sum_f / frame.energy;
        let mut sum_spread = 0.0_f64;
        let mut low_energy = 0.0_f64;
        for (k, &power) in frame.power.iter().enumerate().take(half).skip(1) {
            let hz = k as f64 * bin_hz;
            sum_spread += (hz - c).powi(2) * power;
            if hz < 150.0 {
                low_energy += power;
            }
        }

        let mut logs = vec![0.0_f64; half + 1];
        for k in 1..half {
            logs[k + 1] = logs[k] + (frame.power[k] + 1e-20).log10();
        }
        let mut peak_energy = 0.0_f64;
        let mut upper_energy = 0.0_f64;
        for k in lowest_tonal_bin..half {
            upper_energy += frame.power[k];
            let a = k.saturating_sub(NEIGHBORS).max(1);
            let b = (k + NEIGHBORS).min(half - 1);
            let mean_log = (logs[b + 1] - logs[a]) / (b - a + 1) as f64;
            if 10.0 * ((frame.power[k] + 1e-20).log10() - mean_log) >= PEAK_DB {
                peak_energy += frame.power[k];
                strongest[k] += frame.power[k];
            }
        }
        weight += frame.energy;
        centroid += c * frame.energy;
        spread += (sum_spread / frame.energy).sqrt() * frame.energy;
        tonal += peak_energy;
        upper += upper_energy;
        low += low_energy;
    }

    if weight.is_nan() || weight <= 0.0 {
        return None;
    }
    let tonality = if upper > 0.0 { tonal / upper } else { 0.0 };
    let mut pitch_bin = 1usize;
    for k in 1..half {
        if strongest[k] > strongest[pitch_bin] {
            pitch_bin = k;
        }
    }
    Some(SoundFeatures {
        seconds: round3(seconds),
        attack: round3(win_sec(loudest.saturating_sub(rise))),
        decay: round3(win_sec(fall_idx.saturating_sub(loudest))),
        peak_share: round2((loudest - first) as f64 / (last - first).max(1) as f64),
        chop: round1(chops as f64 / seconds.max(0.05)),
        centroid: (centroid / weight).round() as i32,
        bandwidth: (spread / weight).round() as i32,
        tonality: round2(tonality),
        low: round2(low / weight),
        pitch: if tonality >= TONAL {
            Some((pitch_bin as f64 * bin_hz).round() as i32)
        } else {
            None
        },
        fall: pitch_fall(&track),
        peak_db: round1(20.0 * (peak + 1e-12).log10()),
    })
}

/// True for a tonal sound whose pitch drops at least `LASER_FALL` semitones (`isLaserSweep`).
pub fn is_laser_sweep(tonality: f64, fall: i32) -> bool {
    tonality >= TONAL && fall >= LASER_FALL
}

/// Classify an effect's kind from its measured features (`classifyEffect`).
pub fn classify_effect(features: &SoundFeatures) -> Option<&'static str> {
    if features.seconds < 0.03 {
        return None;
    }
    let SoundFeatures {
        seconds,
        attack,
        decay,
        centroid,
        low,
        tonality,
        peak_share,
        chop,
        ..
    } = *features;
    if low < 0.6 && tonality >= TONAL {
        return Some("tone");
    }
    if attack >= 0.5 && peak_share >= 0.6 {
        return Some("riser");
    }
    if seconds <= 0.5 && attack <= 0.09 && centroid >= 2000 {
        return Some("click");
    }
    if attack <= 0.03 && (low >= 0.3 || (centroid < 1200 && decay >= 0.2)) {
        return Some("impact");
    }
    if low >= 0.8 && attack <= 0.6 && decay >= 1.5 {
        return Some("impact");
    }
    if chop >= 6.0 && (0.3..=2.0).contains(&seconds) {
        return Some("glitch");
    }
    if attack <= 0.03 {
        return Some(if seconds <= 0.4 && centroid >= 1500 {
            "click"
        } else {
            "hit"
        });
    }
    if attack >= 0.04 && (0.15..=5.0).contains(&seconds) {
        return Some("whoosh");
    }
    None
}

/// Distance in octaves between two spectral centroids (`octavesApart`).
pub fn octaves_apart(a: f64, b: f64) -> f64 {
    if a > 0.0 && b > 0.0 {
        (a / b).log2().abs()
    } else {
        0.0
    }
}

/// Spectral centroid track over time (`centroidTrack`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CentroidTrack {
    pub step: f64,
    pub centroid: Vec<i32>,
}

/// Compute spectral centroid every `step` seconds over a `span`-second energy window (`centroidTrack`).
pub fn centroid_track(samples: &[f32], sample_rate: f64, step: f64, span: f64) -> CentroidTrack {
    let size = 1024usize;
    let half = size / 2;
    let bin_hz = sample_rate / size as f64;
    let mut hann = vec![0.0_f64; size];
    for (i, h) in hann.iter_mut().enumerate() {
        *h = 0.5 - 0.5 * ((2.0 * PI * i as f64) / (size - 1) as f64).cos();
    }
    let hop = ((sample_rate * step / 2.0).round() as usize).max(1);
    let mut frames: Vec<(f64, f64, f64)> = Vec::new();
    let mut start = 0usize;
    while start + size <= samples.len() {
        let mut re = vec![0.0_f64; size];
        let mut im = vec![0.0_f64; size];
        for i in 0..size {
            re[i] = samples[start + i] as f64 * hann[i];
        }
        fft(&mut re, &mut im);
        let mut energy = 0.0_f64;
        let mut sum = 0.0_f64;
        for k in 1..half {
            let p = re[k] * re[k] + im[k] * im[k];
            energy += p;
            sum += k as f64 * bin_hz * p;
        }
        frames.push((
            (start as f64 + size as f64 / 2.0) / sample_rate,
            energy,
            sum,
        ));
        start += hop;
    }

    let length = samples.len() as f64 / sample_rate;
    let mut track = Vec::new();
    let mut lo = 0usize;
    let mut hi = 0usize;
    let mut energy = 0.0_f64;
    let mut sum = 0.0_f64;
    let mut n = 0usize;
    while (n as f64) * step <= length + 1e-9 {
        let t = n as f64 * step;
        while hi < frames.len() && frames[hi].0 <= t + span / 2.0 {
            energy += frames[hi].1;
            sum += frames[hi].2;
            hi += 1;
        }
        while lo < hi && frames[lo].0 < t - span / 2.0 {
            energy -= frames[lo].1;
            sum -= frames[lo].2;
            lo += 1;
        }
        track.push(if energy > 1e-9 {
            (sum / energy).round() as i32
        } else {
            0
        });
        n += 1;
    }
    CentroidTrack {
        step,
        centroid: track,
    }
}

/// Look up centroid at `at` seconds (`centroidAt`).
pub fn centroid_at(track: Option<&CentroidTrack>, at: f64) -> i32 {
    let Some(track) = track else {
        return 0;
    };
    let step = if track.step > 0.0 { track.step } else { 0.1 };
    let idx = (at / step).round();
    if idx < 0.0 {
        return 0;
    }
    track.centroid.get(idx as usize).copied().unwrap_or(0)
}

/// Candidate entry for `pick_for_hit`.
#[derive(Debug, Clone, PartialEq)]
pub struct HitCandidate {
    pub id: String,
    pub centroid: Option<f64>,
}

/// Rich candidate entry for editorial SFX selection with source/family metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct EditorialHitCandidate {
    pub id: String,
    pub centroid: Option<f64>,
    pub source: Option<String>,
    pub family: Option<String>,
}

/// Filters `candidates` for automatic editorial selection, excluding Kenney game-UI/sci-fi packs
/// unless explicitly requested by exact ID or game/sci-fi tag.
pub fn filter_editorial_candidates<'a>(
    candidates: &'a [EditorialHitCandidate],
    explicit_id: Option<&str>,
    requested_tags: &[&str],
) -> Vec<&'a EditorialHitCandidate> {
    candidates
        .iter()
        .filter(|c| {
            is_editorial_sfx_allowed(
                &c.id,
                c.source.as_deref(),
                c.family.as_deref(),
                explicit_id,
                requested_tags,
            )
        })
        .collect()
}

/// Picks the best editorial sound candidate for a hit, excluding Kenney game-UI and sci-fi packs
/// by default so `flash` never auto-maps to `sfx:laser-small-1`.
#[allow(clippy::too_many_arguments)]
pub fn pick_for_editorial_hit<'a>(
    candidates: &'a [EditorialHitCandidate],
    _kind: &str,
    near: f64,
    uses: &HashMap<String, usize>,
    previous: Option<&str>,
    repeats: usize,
    explicit_id: Option<&str>,
    requested_tags: &[&str],
) -> Option<&'a EditorialHitCandidate> {
    let allowed = filter_editorial_candidates(candidates, explicit_id, requested_tags);
    let mut best: Option<&'a EditorialHitCandidate> = None;
    let mut best_score = f64::INFINITY;
    for (order, sound) in allowed.into_iter().enumerate() {
        let used = uses.get(&sound.id).copied().unwrap_or(0);
        if previous == Some(sound.id.as_str()) || used >= repeats {
            continue;
        }
        let score = octaves_apart(sound.centroid.unwrap_or(0.0), near)
            + USE_OCTAVES * used as f64
            + order as f64 * 1e-6;
        if score < best_score {
            best = Some(sound);
            best_score = score;
        }
    }
    best
}

/// Pick the sound from `candidates` whose brightness best matches `near` Hz (`pickForHit`).
///
/// Automatically excludes Kenney game-UI and sci-fi SFX IDs (such as `sfx:laser-small-1`) from
/// editorial auto-selection.
pub fn pick_for_hit<'a>(
    candidates: &'a [HitCandidate],
    near: f64,
    uses: &HashMap<String, usize>,
    previous: Option<&str>,
    repeats: usize,
) -> Option<&'a HitCandidate> {
    let mut best: Option<&'a HitCandidate> = None;
    let mut best_score = f64::INFINITY;
    for (order, sound) in candidates.iter().enumerate() {
        if is_game_pack_sfx_id(&sound.id) {
            continue;
        }
        let used = uses.get(&sound.id).copied().unwrap_or(0);
        if previous == Some(sound.id.as_str()) || used >= repeats {
            continue;
        }
        let score = octaves_apart(sound.centroid.unwrap_or(0.0), near)
            + USE_OCTAVES * used as f64
            + order as f64 * 1e-6;
        if score < best_score {
            best = Some(sound);
            best_score = score;
        }
    }
    best
}

fn word_tokens_lower(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-'))
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

fn has_word_prefix(tokens: &[String], prefixes: &[&str]) -> bool {
    tokens
        .iter()
        .any(|t| prefixes.iter().any(|p| t.starts_with(p)))
}

fn has_exact_word(tokens: &[String], words: &[&str]) -> bool {
    tokens.iter().any(|t| words.contains(&t.as_str()))
}

fn matches_voice_text(text: &str) -> bool {
    let tokens = word_tokens_lower(text);
    has_word_prefix(
        &tokens,
        &[
            "laugh", "giggl", "chuckl", "cackl", "speak", "talk", "scream", "shout", "yell",
            "shriek", "sob", "moan", "groan", "grunt", "gasp", "whisper", "chant",
        ],
    ) || has_exact_word(
        &tokens,
        &[
            "speech", "voice", "voices", "vocal", "vocals", "sing", "singing", "singer", "cry",
            "crying", "cries", "choir",
        ],
    )
}

/// True when a `heard` record represents a human voice (`isVoiceHeard`).
pub fn is_voice_heard(heard: &HeardRecord) -> bool {
    heard.family == "voice" || matches_voice_text(&heard.words)
}

/// Search words for a voice sound (`voiceWords`).
pub fn voice_words(heard: &HeardRecord) -> String {
    let named = heard.words.to_lowercase();
    let named = named.trim();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |w: String| {
        if !w.is_empty() && seen.insert(w.clone()) {
            out.push(w);
        }
    };
    push("voice".to_string());
    for part in named.split_whitespace() {
        push(part.to_string());
    }
    if ["laugh", "giggl", "chuckl", "cackl"]
        .iter()
        .any(|k| named.contains(k))
    {
        push("laugh".to_string());
    }
    if ["scream", "shout", "yell", "shriek"]
        .iter()
        .any(|k| named.contains(k))
    {
        push("scream".to_string());
    }
    if ["speech", "speak", "talk", "whisper"]
        .iter()
        .any(|k| named.contains(k))
    {
        push("speech".to_string());
    }
    if ["sing", "choir", "chant", "vocal"]
        .iter()
        .any(|k| named.contains(k))
    {
        push("singing".to_string());
    }
    out.join(" ")
}

fn matches_theme(family: &str, text: &str) -> bool {
    let lower = text.to_lowercase();
    let tokens = word_tokens_lower(&lower);
    match family {
        "game" => has_exact_word(
            &tokens,
            &[
                "game", "games", "gaming", "arcade", "8-bit", "8bit", "retro", "pixel",
            ],
        ),
        "sci-fi" => {
            lower.contains("science fiction")
                || has_exact_word(
                    &tokens,
                    &[
                        "sci-fi", "scifi", "laser", "lasers", "zap", "zaps", "space", "robot",
                        "robots", "alien", "aliens",
                    ],
                )
                || has_word_prefix(&tokens, &["futur", "cyber"])
        }
        "cartoon" => has_exact_word(
            &tokens,
            &[
                "cartoon", "cartoons", "toon", "toons", "silly", "goofy", "comedy", "funny", "meme",
            ],
        ),
        _ => false,
    }
}

fn split_negated_clauses(text: &str) -> (Vec<String>, String) {
    let mut negated = Vec::new();
    let mut positive = String::new();
    for segment in text.split(['.', ';', ',', '\n']) {
        let lower = segment.to_lowercase();
        let neg_words = [
            "don't use",
            "dont use",
            "do not use",
            "don't",
            "dont",
            "do not",
            "without",
            "never",
            "avoid",
            "skip",
            "nor",
            "not",
            "no",
        ];
        let mut cut: Option<usize> = None;
        for kw in neg_words {
            if let Some(pos) = find_word_boundary(&lower, kw) {
                cut = Some(cut.map_or(pos, |c| c.min(pos)));
            }
        }
        if let Some(pos) = cut {
            positive.push_str(&segment[..pos]);
            positive.push(' ');
            negated.push(segment[pos..].to_string());
        } else {
            positive.push_str(segment);
            positive.push(' ');
        }
    }
    (negated, positive)
}

fn find_word_boundary(haystack: &str, needle: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let n_len = needle.len();
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(needle) {
        let start = offset + pos;
        let end = start + n_len;
        let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return Some(start);
        }
        offset = start + 1;
    }
    None
}

/// Output of `themes_called_for`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemesResult {
    pub asked: Vec<String>,
    pub refused: Vec<String>,
}

/// Which themed families (`game`, `sci-fi`, `cartoon`) are asked for or refused (`themesCalledFor`).
pub fn themes_called_for(said: &str, never: &str) -> ThemesResult {
    let (negated, asking) = split_negated_clauses(said);
    let mut refused = Vec::new();
    let mut asked = Vec::new();
    for &family in THEMED_FAMILIES {
        let is_refused = matches_theme(family, never)
            || negated.iter().any(|clause| matches_theme(family, clause));
        if is_refused {
            refused.push(family.to_string());
        } else if matches_theme(family, &asking) {
            asked.push(family.to_string());
        }
    }
    ThemesResult { asked, refused }
}

fn matches_family_words(family: &str, text: &str) -> bool {
    let lower = text.to_lowercase();
    let tokens = word_tokens_lower(&lower);
    match family {
        "voice" => matches_voice_text(&lower),
        "sci-fi" => {
            [
                "laser",
                "blaster",
                "sci-fi",
                "scifi",
                "spaceship",
                "alien",
                "robot",
                "futuristic",
                "phaser",
                "lightsaber",
            ]
            .iter()
            .any(|k| lower.contains(k))
                || has_word_prefix(&tokens, &["zap"])
                || has_exact_word(&tokens, &["pew", "space"])
        }
        "game" => {
            [
                "video game",
                "arcade",
                "8-bit",
                "8bit",
                "power-up",
                "powerup",
                "chiptune",
                "retro game",
            ]
            .iter()
            .any(|k| lower.contains(k))
                || has_exact_word(&tokens, &["coin"])
        }
        "cartoon" => {
            [
                "cartoon",
                "boing",
                "slide whistle",
                "bonk",
                "squeak",
                "comic",
                "honk",
            ]
            .iter()
            .any(|k| lower.contains(k))
                || has_exact_word(&tokens, &["spring", "toy"])
        }
        "whoosh" => {
            ["whoosh", "swoosh", "swish", "swipe", "transition"]
                .iter()
                .any(|k| lower.contains(k))
                || has_exact_word(&tokens, &["air", "wind"])
        }
        "impact" => [
            "impact",
            "boom",
            "explosion",
            "thud",
            "bass drop",
            "crash",
            "slam",
            "thump",
            "rumble",
        ]
        .iter()
        .any(|k| lower.contains(k)),
        "hit" => {
            ["punch", "slap", "snap", "knock", "drum", "kick", "stab"]
                .iter()
                .any(|k| lower.contains(k))
                || has_exact_word(&tokens, &["hit"])
                || has_word_prefix(&tokens, &["clap"])
        }
        "riser" => [
            "riser",
            "rising",
            "build-up",
            "buildup",
            "swell",
            "crescendo",
        ]
        .iter()
        .any(|k| lower.contains(k)),
        "glitch" => ["glitch", "stutter", "static", "distort", "digital noise"]
            .iter()
            .any(|k| lower.contains(k)),
        "ui" => {
            [
                "click",
                "beep",
                "notification",
                "chime",
                "interface",
                "button",
                "bleep",
                "blip",
            ]
            .iter()
            .any(|k| lower.contains(k))
                || has_exact_word(&tokens, &["ui", "tap", "pop", "ping", "ding", "bing"])
        }
        "foley" => {
            [
                "footstep", "door", "cloth", "fabric", "paper", "glass", "water", "splash",
                "keyboard", "typing", "shutter", "camera", "rustle", "crumple", "zipper",
            ]
            .iter()
            .any(|k| lower.contains(k))
                || has_word_prefix(&tokens, &["step"])
        }
        "tonal" => {
            ["piano", "bell", "pluck", "string", "guitar", "harp"]
                .iter()
                .any(|k| lower.contains(k))
                || has_exact_word(&tokens, &["note", "tone"])
        }
        _ => false,
    }
}

const CLAP_POINTS: [f64; 3] = [3.0, 1.5, 0.75];
const CLAP_MIN: f64 = 0.2;

fn kind_family(kind: &str) -> Option<&'static str> {
    match kind {
        "whoosh" => Some("whoosh"),
        "impact" => Some("impact"),
        "hit" => Some("hit"),
        "click" => Some("ui"),
        "glitch" => Some("glitch"),
        "riser" => Some("riser"),
        "tone" => Some("tonal"),
        _ => None,
    }
}

/// Score candidate families from words, CLAP top labels, and measured facts (`soundFamily`).
pub fn sound_family(
    words: &str,
    clap: &[(String, f64)],
    facts: Option<&SoundFacts>,
) -> &'static str {
    let mut points: HashMap<&'static str, f64> = HashMap::new();
    let mut add = |fam: &'static str, amount: f64| {
        *points.entry(fam).or_insert(0.0) += amount;
    };
    for &fam in &[
        "voice", "sci-fi", "game", "cartoon", "whoosh", "impact", "hit", "riser", "glitch", "ui",
        "foley", "tonal",
    ] {
        if matches_family_words(fam, words) {
            add(fam, 2.0);
        }
    }
    for (rank, (label, score)) in clap.iter().take(3).enumerate() {
        if *score >= CLAP_MIN
            && let Some(&(_, fam)) = SOUND_LABELS
                .iter()
                .find(|&&(name, _)| name == label.as_str())
        {
            add(fam, CLAP_POINTS[rank]);
        }
    }
    if let Some(f) = facts {
        if is_laser_sweep(f.tonality, f.fall) {
            add("sci-fi", (f.fall as f64 / 8.0).min(3.0));
        }
        if let Some(kind) = f.kind.as_deref()
            && let Some(fam) = kind_family(kind)
        {
            add(fam, 1.0);
        }
    }
    let mut entries: Vec<(&'static str, f64)> = points.into_iter().collect();
    entries.sort_by(|a, b| {
        b.1.total_cmp(&a.1).then_with(|| {
            let ia = SOUND_FAMILIES.iter().position(|&f| f == a.0).unwrap_or(99);
            let ib = SOUND_FAMILIES.iter().position(|&f| f == b.0).unwrap_or(99);
            ia.cmp(&ib)
        })
    });
    entries.first().map_or("other", |&(fam, _)| fam)
}

/// Resolve a sound's family from its `heard` record or id/words (`familyOfSound`).
pub fn family_of_sound(id: &str, words: &str, heard: Option<&HeardRecord>) -> String {
    if let Some(h) = heard
        && !h.family.is_empty()
    {
        return h.family.clone();
    }
    let combined = format!("{id} {words}");
    for &fam in THEMED_FAMILIES {
        if matches_family_words(fam, &combined) {
            return fam.to_string();
        }
    }
    sound_family(&combined, &[], None).to_string()
}

/// Split a model's one-line answer into `{ words, use }` (`nameAndUse`).
pub fn name_and_use(answer: &str) -> (String, String) {
    let cleaned: String = answer
        .chars()
        .filter(|&c| !matches!(c, '*' | '_' | '`' | '#'))
        .collect();
    let normalized = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let clip = |value: &str, max_chars: usize| -> String {
        let trimmed = value
            .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ';' | ':'));
        trimmed
            .chars()
            .take(max_chars)
            .collect::<String>()
            .trim()
            .to_string()
    };

    // Strip optional leading "Sound:" / "Sound effect:" / "Name:"
    let lower = normalized.to_lowercase();
    let rest = if let Some(idx) = ["sound effect:", "sound:", "name:"]
        .iter()
        .find_map(|p| lower.strip_prefix(p).map(|_| p.len()))
    {
        normalized[idx..].trim_start()
    } else {
        normalized.as_str()
    };

    // Check explicit "Use:" / "Used for:" / "Uses:" marker
    let rest_lower = rest.to_lowercase();
    for marker in ["used for:", "uses:", "use:"] {
        if let Some(pos) = find_word_boundary(&rest_lower, marker) {
            let left = rest[..pos].trim().trim_end_matches('.').trim();
            let left = left.trim_matches(|c| c == '"' || c == '\'');
            let right = rest[pos + marker.len()..].trim();
            return (clip(left, 60), clip(right, 90));
        }
    }

    // Otherwise split at punctuation or "usually / often / used in ..."
    let mut cut: Option<usize> = None;
    for sep in [". ", "; ", ": ", " - "] {
        if let Some(pos) = rest.find(sep) {
            cut = Some(cut.map_or(pos, |c| c.min(pos)));
        }
    }
    for kw in [
        "often",
        "usually",
        "commonly",
        "typically",
        "is used",
        "are used",
        "used in",
        "used for",
        "used as",
        "used to",
    ] {
        if let Some(pos) = find_word_boundary(&rest_lower, kw)
            && pos > 0
        {
            cut = Some(cut.map_or(pos, |c| c.min(pos)));
        }
    }
    match cut {
        None => (clip(rest, 60), String::new()),
        Some(pos) => {
            let left = clip(&rest[..pos], 60);
            let right_raw = rest[pos..].trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, '.' | ';' | ':' | '-')
            });
            (left, clip(right_raw, 90))
        }
    }
}

/// Extract persisted `SoundFacts` from `SoundFeatures` (`factsOf`).
pub fn facts_of(features: &SoundFeatures, kind: Option<&str>) -> SoundFacts {
    SoundFacts {
        seconds: features.seconds,
        tonality: features.tonality,
        centroid: features.centroid,
        fall: features.fall,
        kind: kind.map(String::from),
    }
}

/// Short human-readable summary of a `HeardRecord` (`heardText`).
pub fn heard_text(heard: &HeardRecord) -> Option<String> {
    if heard.family.is_empty() {
        return None;
    }
    let name = heard.words.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut = if name.chars().count() > 60 {
        let prefix: String = name.chars().take(57).collect();
        let trimmed = match prefix.rfind(' ') {
            Some(pos) => &prefix[..pos],
            None => prefix.as_str(),
        };
        format!("{trimmed}...")
    } else {
        name
    };
    let short = if cut.to_lowercase() == heard.family {
        String::new()
    } else {
        cut
    };
    let falls = heard
        .facts
        .as_ref()
        .filter(|f| f.tonality >= TONAL && f.fall >= 3)
        .map(|f| format!("falls {} st", f.fall))
        .unwrap_or_default();
    let mut parts = Vec::new();
    if !short.is_empty() {
        parts.push(short);
    }
    if !falls.is_empty() {
        parts.push(falls);
    }
    if parts.is_empty() {
        Some(heard.family.clone())
    } else {
        Some(format!("{}: {}", heard.family, parts.join(", ")))
    }
}

// ---------------------------------------------------------------- Sound actions

const KIND_ORDER: &[&str] = &[
    "impact", "flash", "glitch", "whip", "whoosh", "text-hit", "click",
];
const MERGE: f64 = 0.15;
const SONG_HIT: f64 = 0.06;
const LIGHT_FRAMES: f64 = 3.0;
const SWELL_SHARE: f64 = 0.75;
const SWELL_BARS: f64 = 2.0;
const PUMP_ATTACK: f64 = 0.02;
const PUMP_RELEASE: f64 = 0.25;
const MIN_VOLUME: f64 = 0.05;
const MAX_VOLUME: f64 = 2.0;
const DUCK_MAX_DB: f64 = 12.0;
const DUCK_FADE: f64 = 0.05;
const DUCK_FADE_UP: f64 = 0.4;
const MAX_LINES: usize = 12;

pub const MAX_ACTIONS: usize = 12;
pub const UNDER_BED: f64 = 3.0;
pub const SYNC_FRAMES: f64 = 3.0;
pub const SWELL_SECONDS: f64 = 0.5;
pub const SWELL_UNDER: f64 = 6.0;
pub const PUMP_DB: f64 = 3.0;
pub const PUMP_DOWN_NAME: &str = "Pump down";
pub const PUMP_UP_NAME: &str = "Pump up";
pub const UNMEASURED_VOLUME: f64 = 0.6;
pub const PEAK_OVER_MOMENTARY: f64 = 12.0;
pub const DUCK_AFTER: f64 = 6.0;
pub const ROOM_DUCK_MOST: f64 = 8.0;

pub const DIP_NAMES: &[&str] = &[
    "Duck down",
    "Duck up",
    PUMP_DOWN_NAME,
    PUMP_UP_NAME,
    "Peak down",
    "Peak hold",
    "Peak up",
];

/// Map a technique tag to its sound action kind (`ACTION_KINDS`).
pub fn action_kind_for_tag(tag: &str) -> Option<&'static str> {
    match tag {
        "whip-pan" | "push-transition" | "swipe-cards" => Some("whip"),
        "zoom-through" | "mask-wipe" | "punch-in" | "screen-zoom" => Some("whoosh"),
        "glitch-hit" | "rgb-split" => Some("glitch"),
        "flash" => Some("flash"),
        "shake" | "accent-hit" => Some("impact"),
        "type-kinetic" | "type-giant" => Some("text-hit"),
        "cursor" => Some("click"),
        _ => None,
    }
}

/// Default library search words for a sound action kind (`KIND_WORDS`).
pub fn kind_words(kind: &str) -> Option<&'static str> {
    match kind {
        "whip" => Some("whoosh swish"),
        "whoosh" => Some("whoosh"),
        "glitch" => Some("glitch"),
        "flash" => Some("impact boom"),
        "impact" => Some("impact boom hit"),
        "text-hit" => Some("hit snap"),
        "click" => Some("click shutter"),
        _ => None,
    }
}

/// Default LU under the bed for an action kind (`underFor`).
pub fn under_for(kind: &str) -> f64 {
    match kind {
        "impact" | "flash" => 0.0,
        "whip" | "whoosh" | "glitch" => 2.0,
        "text-hit" | "click" => 5.0,
        _ => UNDER_BED,
    }
}

/// True when `anim` is a sidechain pump animation (`isPump`).
pub fn is_pump(anim: &Animation) -> bool {
    let name = anim.name();
    name == PUMP_DOWN_NAME || name == PUMP_UP_NAME
}

/// Return a clone of `layer` with all kino dip animations (`DIP_NAMES`) stripped (`undipped`).
pub fn undipped(layer: &Layer) -> Layer {
    if !layer
        .animations
        .iter()
        .any(|a| DIP_NAMES.contains(&a.name()))
    {
        return layer.clone();
    }
    let mut copy = layer.clone();
    copy.animations.retain(|a| !DIP_NAMES.contains(&a.name()));
    copy
}

/// Technique usage entry passed into `visible_actions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TechniqueUse {
    pub at: f64,
    #[serde(default)]
    pub item_id: Option<String>,
}

/// Measured clip event passed into `visible_actions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipActionEvent {
    pub kind: String,
    pub at: f64,
    #[serde(default)]
    pub from: Option<f64>,
    #[serde(default)]
    pub layer: Option<String>,
}

/// One merged visible action (`visibleActions`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibleAction {
    pub id: String,
    pub at: f64,
    pub kind: String,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    #[serde(default)]
    pub song_hit: bool,
}

/// Output of `visible_actions`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibleActionsResult {
    pub actions: Vec<VisibleAction>,
    pub more: usize,
    pub all: Vec<VisibleAction>,
}

/// Find visible on-screen moments that can carry sound effects (`visibleActions`).
pub fn visible_actions(
    found: &HashMap<String, Vec<TechniqueUse>>,
    events: &[ClipActionEvent],
    cues: &[Cue],
    fps: f64,
    max: usize,
) -> VisibleActionsResult {
    struct RawAction {
        at: f64,
        kind: &'static str,
        tag: String,
        layer: Option<String>,
    }
    let mut raw: Vec<RawAction> = Vec::new();
    for (tag, uses) in found {
        let Some(kind) = action_kind_for_tag(tag) else {
            continue;
        };
        for u in uses {
            if u.at.is_finite() {
                raw.push(RawAction {
                    at: u.at,
                    kind,
                    tag: tag.clone(),
                    layer: u.item_id.clone(),
                });
            }
        }
    }
    let fps = if fps > 0.0 { fps } else { 30.0 };
    for event in events {
        if !event.at.is_finite() {
            continue;
        }
        if event.kind == "impact" {
            raw.push(RawAction {
                at: event.at,
                kind: "impact",
                tag: "clip impact".to_string(),
                layer: event.layer.clone(),
            });
        } else if event.kind == "light"
            && let Some(from) = event.from
            && from.is_finite()
            && event.at - from <= LIGHT_FRAMES / fps + 1e-6
        {
            raw.push(RawAction {
                at: event.at,
                kind: "flash",
                tag: "clip light".to_string(),
                layer: event.layer.clone(),
            });
        }
    }

    let kind_rank = |k: &str| KIND_ORDER.iter().position(|&x| x == k).unwrap_or(99);
    raw.sort_by(|a, b| {
        a.at.total_cmp(&b.at)
            .then_with(|| kind_rank(a.kind).cmp(&kind_rank(b.kind)))
    });

    struct Merged {
        at: f64,
        kind: &'static str,
        tags: Vec<String>,
        layer: Option<String>,
    }
    let mut merged: Vec<Merged> = Vec::new();
    for entry in raw {
        if let Some(near) = merged
            .iter_mut()
            .find(|item| (item.at - entry.at).abs() <= MERGE + 1e-9)
        {
            if !near.tags.contains(&entry.tag) {
                near.tags.push(entry.tag);
            }
            if kind_rank(entry.kind) < kind_rank(near.kind) {
                near.kind = entry.kind;
            }
        } else {
            merged.push(Merged {
                at: entry.at,
                kind: entry.kind,
                tags: vec![entry.tag],
                layer: entry.layer,
            });
        }
    }

    let hits: Vec<f64> = cues
        .iter()
        .filter(|c| matches!(c.kind, CueKind::Onset | CueKind::Accent) && c.time.is_finite())
        .map(|c| c.time)
        .collect();

    let all: Vec<VisibleAction> = merged
        .into_iter()
        .enumerate()
        .map(|(idx, a)| VisibleAction {
            id: format!("a{}", idx + 1),
            at: round2(a.at),
            kind: a.kind.to_string(),
            tags: a.tags,
            layer: a.layer,
            song_hit: hits.iter().any(|&t| (t - a.at).abs() <= SONG_HIT + 1e-9),
        })
        .collect();
    let more = all.len().saturating_sub(max);
    let actions = all.iter().take(max).cloned().collect();
    VisibleActionsResult { actions, more, all }
}

/// Planned placement item from `plan_sound_pass`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedSoundHit {
    pub action: VisibleAction,
    pub at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue: Option<Cue>,
    #[serde(default)]
    pub swell: bool,
}

/// Action too far from any song hit in `plan_sound_pass`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OffSongAction {
    pub action: VisibleAction,
    pub nearest: f64,
}

/// Output of `plan_sound_pass`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundPassPlan {
    pub place: Vec<PlannedSoundHit>,
    pub off: Vec<OffSongAction>,
    pub covered: Vec<VisibleAction>,
}

/// Decide which visible actions the automatic sound pass sounds and where (`planSoundPass`).
pub fn plan_sound_pass(
    actions: &[VisibleAction],
    cues: &[Cue],
    fps: f64,
    duration: f64,
    effects: &[f64],
    rhythm: Option<&Rhythm>,
) -> SoundPassPlan {
    let fps = if fps > 0.0 { fps } else { 30.0 };
    let hits: Vec<&Cue> = cues
        .iter()
        .filter(|c| {
            matches!(c.kind, CueKind::Onset | CueKind::Accent)
                && c.time.is_finite()
                && c.time >= 0.0
                && c.time < duration
        })
        .collect();
    let reach = SYNC_FRAMES / fps + 1e-6;
    let mut place: Vec<PlannedSoundHit> = Vec::new();
    let mut off: Vec<OffSongAction> = Vec::new();
    let mut covered: Vec<VisibleAction> = Vec::new();
    let mut landed: Vec<f64> = effects.to_vec();

    for action in actions {
        if landed
            .iter()
            .any(|&t| (t - action.at).abs() <= MERGE + 1e-9)
        {
            covered.push(action.clone());
            continue;
        }
        let mut at = action.at;
        let mut cue: Option<Cue> = None;
        if !hits.is_empty() {
            let nearest = hits
                .iter()
                .copied()
                .min_by(|a, b| {
                    (a.time - action.at)
                        .abs()
                        .total_cmp(&(b.time - action.at).abs())
                })
                .unwrap();
            if (nearest.time - action.at).abs() > reach {
                off.push(OffSongAction {
                    action: action.clone(),
                    nearest: nearest.time,
                });
                continue;
            }
            cue = Some(nearest.clone());
            at = nearest.time;
            if landed.iter().any(|&t| (t - at).abs() <= MERGE + 1e-9) {
                covered.push(action.clone());
                continue;
            }
        }
        landed.push(at);
        place.push(PlannedSoundHit {
            action: action.clone(),
            at,
            cue,
            swell: false,
        });
    }

    let mut weights: Vec<f64> = hits
        .iter()
        .filter_map(|c| c.weight)
        .filter(|w| w.is_finite())
        .collect();
    weights.sort_by(|a, b| a.total_cmp(b));
    let top = if weights.is_empty() {
        f64::INFINITY
    } else {
        weights[(weights.len() as f64 * SWELL_SHARE).floor() as usize]
    };
    let apart = SWELL_BARS
        * match rhythm {
            Some(r) if r.bpm > 0.0 => 240.0 / r.bpm,
            _ => 2.0,
        };

    let mut candidate_indices: Vec<usize> = place
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            matches!(item.action.kind.as_str(), "whoosh" | "whip")
                && item.at >= SWELL_SECONDS
                && item
                    .cue
                    .as_ref()
                    .and_then(|c| c.weight)
                    .is_some_and(|w| w >= top)
        })
        .map(|(i, _)| i)
        .collect();
    candidate_indices.sort_by(|&a, &b| {
        let wa = place[a].cue.as_ref().and_then(|c| c.weight).unwrap_or(0.0);
        let wb = place[b].cue.as_ref().and_then(|c| c.weight).unwrap_or(0.0);
        wb.total_cmp(&wa)
            .then_with(|| place[a].at.total_cmp(&place[b].at))
    });

    let mut chosen: Vec<f64> = Vec::new();
    for idx in candidate_indices {
        let at = place[idx].at;
        if chosen.iter().any(|&t| (t - at).abs() < apart - 1e-6) {
            continue;
        }
        chosen.push(at);
        place[idx].swell = true;
    }

    SoundPassPlan {
        place,
        off,
        covered,
    }
}

/// Waveform peak summary (`.peaks`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaveformPeaks {
    pub peaks: Vec<f64>,
    #[serde(default = "default_seconds_per_peak")]
    pub seconds_per_peak: f64,
}

fn default_seconds_per_peak() -> f64 {
    0.01
}

/// Seconds into a file of its waveform's largest peak (`transientOf`).
pub fn transient_of(peaks: Option<&WaveformPeaks>) -> f64 {
    let Some(p) = peaks else {
        return 0.0;
    };
    if p.peaks.is_empty() {
        return 0.0;
    }
    let each = if p.seconds_per_peak > 0.0 {
        p.seconds_per_peak
    } else {
        0.01
    };
    let mut largest = 0usize;
    for (idx, &v) in p.peaks.iter().enumerate() {
        if v > p.peaks[largest] {
            largest = idx;
        }
    }
    round3(largest as f64 * each)
}

/// Level measurement basis for `sound_placement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlacementLevelKind {
    Measured,
    Peak,
    Unmeasured,
}

/// Result of `sound_placement`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundPlacement {
    pub media_start: f64,
    pub media_offset: f64,
    pub transient: f64,
    pub volume: f64,
    pub level: PlacementLevelKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudest_at: Option<f64>,
}

/// Compute where and how loud one effect plays so its transient lands on `at` (`soundPlacement`).
pub fn sound_placement(
    peaks: Option<&WaveformPeaks>,
    curve: Option<&LoudnessCurve>,
    peak: Option<f64>,
    beds: &[BedSpec<'_>],
    at: f64,
    under: f64,
) -> SoundPlacement {
    let transient = transient_of(peaks);
    let start = at - transient;
    let media_start = if start >= 0.0 { round3(start) } else { 0.0 };
    let media_offset = if start >= 0.0 { 0.0 } else { round3(-start) };

    let step = curve.map_or(0.0, |c| if c.step > 0.0 { c.step } else { 0.0 });
    let mut loudest: Option<(usize, f64)> = None;
    if let Some(c) = curve {
        for (idx, val_opt) in c.momentary.iter().enumerate() {
            if let Some(val) = *val_opt
                && val.is_finite()
                && val > -70.0
                && idx as f64 * step >= media_offset - step / 2.0
                && loudest.is_none_or(|(_, best_v)| val > best_v)
            {
                loudest = Some((idx, val));
            }
        }
    }

    let effect = match loudest {
        Some((_, v)) => Some(v),
        None => peak
            .filter(|p| p.is_finite())
            .map(|p| p - PEAK_OVER_MOMENTARY),
    };
    let middle = match loudest {
        Some((idx, _)) if step > 0.0 => (at - transient + idx as f64 * step).max(0.0),
        _ => at,
    };
    let sample = (middle * 10.0).round() / 10.0;
    let bed = if loudest.is_some() {
        bed_loudness(beds, sample + 0.001, sample + 0.002)
            .or_else(|| bed_loudness(beds, at - 0.2, at + 0.2))
    } else {
        bed_loudness(beds, at - 0.2, at + 0.2)
    };

    let (Some(bed_val), Some(effect_val)) = (bed, effect) else {
        return SoundPlacement {
            media_start,
            media_offset,
            transient,
            volume: UNMEASURED_VOLUME,
            level: PlacementLevelKind::Unmeasured,
            bed,
            effect,
            loudest_at: None,
        };
    };

    let volume = 10f64
        .powf((bed_val - under - effect_val) / 20.0)
        .clamp(MIN_VOLUME, MAX_VOLUME);
    SoundPlacement {
        media_start,
        media_offset,
        transient,
        volume: round3(volume),
        level: if loudest.is_some() {
            PlacementLevelKind::Measured
        } else {
            PlacementLevelKind::Peak
        },
        bed: Some(round1(bed_val)),
        effect: Some(round1(effect_val)),
        loudest_at: Some(round3(middle)),
    }
}

/// Library sound candidate in a `pool` for `louder_sound` / themed fallback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolSound {
    pub id: String,
    #[serde(default)]
    pub level: Option<f64>,
    #[serde(default)]
    pub family: Option<String>,
}

/// Suggested louder sound from `louder_sound`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LouderSuggestion {
    pub id: String,
    pub db: f64,
    pub short: f64,
}

/// Suggest the next louder sound of its kind when hitting `MAX_VOLUME` (`louderSound`).
pub fn louder_sound(
    placement: &SoundPlacement,
    under: f64,
    own: Option<f64>,
    pool: &[PoolSound],
) -> Option<LouderSuggestion> {
    if placement.level == PlacementLevelKind::Unmeasured || placement.volume < MAX_VOLUME {
        return None;
    }
    let bed = placement.bed?;
    let eff = placement.effect?;
    let short = round1(bed - eff - 20.0 * placement.volume.log10() - under);
    let own = own.filter(|v| v.is_finite())?;
    if short.is_nan() || short <= 0.05 {
        return None;
    }
    let mut louder: Vec<(&PoolSound, f64)> = pool
        .iter()
        .filter_map(|s| {
            s.level
                .filter(|l| l.is_finite() && *l > own + 0.05)
                .map(|l| (s, l))
        })
        .collect();
    louder.sort_by(|a, b| a.1.total_cmp(&b.1));
    let pick = louder
        .iter()
        .find(|&&(_, lvl)| lvl - own >= short)
        .or_else(|| louder.last())?;
    Some(LouderSuggestion {
        id: pick.0.id.clone(),
        db: round1(pick.1 - own),
        short,
    })
}

/// How many LU a sound at `MAX_VOLUME` sits short of its aim (`shortOf`).
pub fn short_of(placement: &SoundPlacement, under: f64) -> f64 {
    if placement.level == PlacementLevelKind::Unmeasured || placement.volume < MAX_VOLUME {
        return 0.0;
    }
    let (Some(bed), Some(eff)) = (placement.bed, placement.effect) else {
        return 0.0;
    };
    let short = round1(bed - eff - 20.0 * placement.volume.log10() - under);
    if short > 0.05 { short } else { 0.0 }
}

/// Suggested `duck_audio` offer (`duckOffer`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuckOffer {
    pub db: f64,
    pub to: f64,
    pub call: String,
}

pub fn duck_offer(scene_id: &str, song_id: &str, layer_id: &str, short: f64) -> DuckOffer {
    let db = DUCK_MAX_DB.min(short);
    let to = round2(10f64.powf(-db / 20.0));
    DuckOffer {
        db: round1(db),
        to,
        call: format!(
            "edit {{ops:[{{op:\"duck_audio\", scene:\"{scene_id}\", layer:\"{song_id}\", under:[\"{layer_id}\"], to:{to}, fade:{DUCK_FADE}, fadeUp:{DUCK_FADE_UP}}}]}}"
        ),
    }
}

/// Room adjustment `{ gain, factor }` to keep a newly placed effect under the limiter ceiling (`effectRoom`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EffectRoom {
    pub gain: f64,
    pub factor: f64,
}

pub fn effect_room(mix: f64, rest: f64, own: f64, ceiling: f64) -> Option<EffectRoom> {
    let share = mix - rest;
    if share.is_nan()
        || share <= 0.0
        || rest.partial_cmp(&ceiling) != Some(std::cmp::Ordering::Less)
    {
        return None;
    }
    let floor2 = |v: f64| (100.0 * v).floor() / 100.0;
    let mut factor = if own > ceiling { ceiling / own } else { 1.0 };
    if rest.is_nan() || rest <= 0.0 {
        return Some(EffectRoom {
            gain: 1.0,
            factor: floor2(factor.min(ceiling / share)),
        });
    }
    let most = (100.0 * 10f64.powf(-ROOM_DUCK_MOST / 20.0)).ceil() / 100.0;
    let mut gain = floor2((ceiling - factor * share) / rest);
    if gain < most {
        gain = most;
        factor = factor.min((ceiling - most * rest) / share);
    }
    Some(EffectRoom {
        gain: gain.min(1.0),
        factor: floor2(factor).min(1.0),
    })
}

/// Library catalog level for `louder_sound` (`catalogLevel`).
pub fn catalog_level(lufs: Option<f64>, peak: Option<f64>) -> Option<f64> {
    if let Some(l) = lufs
        && l.is_finite()
        && l > -70.0
    {
        return Some(l);
    }
    peak.filter(|p| p.is_finite())
        .map(|p| p - PEAK_OVER_MOMENTARY)
}

// ---------------------------------------------------------------- apply_place_sounds

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceSoundItem {
    pub at: f64,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub src: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub peaks: Option<WaveformPeaks>,
    #[serde(default)]
    pub curve: Option<LoudnessCurve>,
    #[serde(default)]
    pub peak: Option<f64>,
    #[serde(default)]
    pub level: Option<f64>,
    #[serde(default)]
    pub under: Option<f64>,
    #[serde(default)]
    pub swell: bool,
    #[serde(default)]
    pub pool: Vec<PoolSound>,
    #[serde(default)]
    pub heard: Option<HeardRecord>,
    #[serde(default)]
    pub theme_asked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassOffEntry {
    pub action: String,
    pub at: f64,
    pub nearest: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassCoveredEntry {
    pub action: String,
    pub layer: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassUnsoundedEntry {
    pub action: String,
    pub kind: String,
    #[serde(default)]
    pub none: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundPassMeta {
    #[serde(default)]
    pub synced: usize,
    #[serde(default)]
    pub off: Vec<PassOffEntry>,
    #[serde(default)]
    pub covered: Vec<PassCoveredEntry>,
    #[serde(default)]
    pub unsounded: Vec<PassUnsoundedEntry>,
    #[serde(default)]
    pub retime: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongMovesPassInput {
    #[serde(default)]
    pub actions: Vec<SongMoveActionHint>,
    #[serde(default)]
    pub fps: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceSoundsOp {
    pub scene_id: String,
    #[serde(default)]
    pub sounds: Vec<PlaceSoundItem>,
    #[serde(default)]
    pub beds: Vec<String>,
    #[serde(default)]
    pub levels: HashMap<String, LoudnessCurve>,
    #[serde(default)]
    pub under: Option<f64>,
    #[serde(default)]
    pub pass: Option<SoundPassMeta>,
    #[serde(default)]
    pub pump: bool,
    #[serde(default)]
    pub song: Option<String>,
    #[serde(default)]
    pub song_moves: Option<SongMovesPassInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwellReport {
    pub layer: String,
    pub into: f64,
    pub from: String,
    pub media_offset: f64,
    pub volume: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LouderReport {
    pub layer: String,
    pub sound: String,
    pub db: f64,
    pub call: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceSoundsReceipt {
    pub placed: usize,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub louder: Vec<LouderReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub song_moves: Vec<SongMoveResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off: Vec<PassOffEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pumps: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub swells: Vec<SwellReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retime: Option<String>,
}

fn add_pump(layer: &mut Layer, range: MediaPlaybackRange, at: f64) -> Result<(), String> {
    let from = range.start.max(at - PUMP_ATTACK);
    let until = at + PUMP_RELEASE;
    if at < range.start || until > range.end {
        return Err("it does not play through the pump".to_string());
    }
    if let Some(busy) = layer.animations.iter().find(|a| {
        anim_touches_volume(a)
            && a.start() < until - 1e-6
            && a.start() + anim_duration(a) > from + 1e-6
    }) {
        return Err(format!("it animates volume there ({})", busy.name()));
    }
    let level = round3(volume_at(layer, from));
    if level.is_nan() || level <= 0.0 {
        return Err("it is silent there".to_string());
    }
    let low = round3(level * 10f64.powf(-PUMP_DB / 20.0));
    layer.animations.push(make_volume_anim(
        PUMP_DOWN_NAME,
        from,
        (at - from).max(0.001),
        "linear",
        level,
        low,
    ));
    layer.animations.push(make_volume_anim(
        PUMP_UP_NAME,
        at,
        PUMP_RELEASE,
        "ease-out",
        low,
        level,
    ));
    Ok(())
}

fn build_swell_layer(
    scene: &Scene,
    song: &Layer,
    curve: Option<&LoudnessCurve>,
    at: f64,
    id: String,
) -> Option<Layer> {
    let range = media_playback_range(song, scene.duration)?;
    if range.remapped
        || at - SWELL_SECONDS < range.start - 1e-6
        || at + SWELL_SECONDS > range.end + 1e-6
    {
        return None;
    }
    let before = curve.and_then(|c| heard_loudness(c, song, range, at - SWELL_SECONDS, at, 1.0));
    let after = curve.and_then(|c| heard_loudness(c, song, range, at, at + SWELL_SECONDS, 1.0));
    let shift = match (before, after) {
        (Some(b), Some(a)) if b.is_finite() && a.is_finite() => b - a,
        _ => 0.0,
    };
    let volume = (volume_at(song, at) * 10f64.powf((shift - SWELL_UNDER) / 20.0))
        .clamp(MIN_VOLUME, MAX_VOLUME);
    let mut layer = create_layer(LayerType::Audio);
    layer.id = id.clone();
    layer.name = id;
    layer.src = song.src.clone();
    layer.media_start = round3(at - SWELL_SECONDS);
    layer.media_offset = round3(range.offset + (at - range.start));
    layer.media_duration = SWELL_SECONDS;
    layer.media_reverse = Some(true);
    layer.volume = round3(volume);
    if song.media_source_duration > 0.0 {
        layer.media_source_duration = song.media_source_duration;
    }
    Some(layer)
}

fn listed<T>(items: &[T], fmt: impl Fn(&T) -> String) -> String {
    let shown: Vec<String> = items.iter().take(MAX_LINES).map(fmt).collect();
    if items.len() > MAX_LINES {
        format!("{} and {} more", shown.join(", "), items.len() - MAX_LINES)
    } else {
        shown.join(", ")
    }
}

/// Apply `place_sounds` to `document` in place (`applyPlaceSounds`).
pub fn apply_place_sounds(
    document: &mut Document,
    op: &PlaceSoundsOp,
) -> Result<PlaceSoundsReceipt, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == op.scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {} was not found.", op.scene_id)))?;
    if op.sounds.is_empty() && op.pass.is_none() {
        return Err(AudioPlanError::Plan(
            "place_sounds needs at: action ids from library {topic:\"sounds\", actions:true}, or seconds.".to_string(),
        ));
    }

    let mut used_ids: HashSet<String> = document
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter().map(|l| l.id.clone()))
        .collect();
    let mut next_id = |kind: &str| -> String {
        let mut n = 1usize;
        loop {
            let candidate = format!("sfx-{kind}-{n}");
            if used_ids.insert(candidate.clone()) {
                return candidate;
            }
            n += 1;
        }
    };

    let scene_duration = document.scenes[scene_idx].duration;
    let scene_id = document.scenes[scene_idx].id.clone();

    // Snapshot undipped bed layers for loudness measurement
    let bed_snapshots: Vec<(String, Layer, MediaPlaybackRange)> = {
        let scene = &document.scenes[scene_idx];
        op.beds
            .iter()
            .filter_map(|id| scene.layers.iter().find(|l| l.id == *id))
            .filter_map(|l| {
                let range = media_playback_range(l, scene_duration)?;
                Some((l.id.clone(), undipped(l), range))
            })
            .collect()
    };
    let beds: Vec<BedSpec<'_>> = bed_snapshots
        .iter()
        .filter_map(|(id, layer, range)| {
            op.levels.get(id).map(|curve| BedSpec {
                curve,
                layer,
                range: *range,
            })
        })
        .collect();

    struct PlacedEntry {
        layer: String,
        at: f64,
        kind: String,
        action: Option<String>,
        tags: Vec<String>,
        swell: bool,
        placement: SoundPlacement,
        short: f64,
        duck: Option<DuckOffer>,
        louder: Option<(LouderSuggestion, String)>,
        heard: Option<String>,
        themed: Option<(String, Option<String>)>,
    }

    let mut placed: Vec<PlacedEntry> = Vec::with_capacity(op.sounds.len());
    let mut new_layers: Vec<Layer> = Vec::with_capacity(op.sounds.len());

    for sound in &op.sounds {
        if !sound.at.is_finite() || sound.at < 0.0 || sound.at >= scene_duration {
            return Err(AudioPlanError::Plan(format!(
                "place_sounds at {} is outside the scene (0 to {scene_duration} s).",
                sound.at
            )));
        }
        if sound.src.is_empty() {
            return Err(AudioPlanError::Plan(
                "place_sounds needs a sound file for each time.".to_string(),
            ));
        }
        let kind_raw: String = sound
            .kind
            .as_deref()
            .unwrap_or("hit")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<String>()
            .to_lowercase();
        let kind = if kind_raw.is_empty() {
            "hit".to_string()
        } else {
            kind_raw
        };
        let fallback = under_for(&kind);
        let under = sound
            .under
            .filter(|v| v.is_finite())
            .or_else(|| op.under.filter(|v| v.is_finite()))
            .unwrap_or(fallback);
        let placement = sound_placement(
            sound.peaks.as_ref(),
            sound.curve.as_ref(),
            sound.peak,
            &beds,
            sound.at,
            under,
        );
        let id = next_id(&kind);
        let mut layer = create_layer(LayerType::Audio);
        layer.id = id.clone();
        layer.name = id.clone();
        layer.src = sound.src.clone();
        layer.media_start = placement.media_start;
        layer.media_offset = placement.media_offset;
        layer.volume = placement.volume;
        if let Some(dur) = sound.duration.filter(|d| d.is_finite() && *d > 0.0) {
            layer.media_source_duration = dur;
            let play_len = round3(dur - placement.media_offset);
            if play_len > 0.0 {
                layer.media_duration = play_len.min(round3(scene_duration - placement.media_start));
            }
        }
        new_layers.push(layer);

        let own = sound.level.filter(|v| v.is_finite()).or(placement.effect);
        let louder_sug = louder_sound(&placement, under, own, &sound.pool);
        let short = short_of(&placement, under);
        let duck_layer = op
            .song
            .as_deref()
            .or_else(|| bed_snapshots.first().map(|(id, _, _)| id.as_str()));
        let duck = if short > DUCK_AFTER {
            duck_layer.map(|dl| duck_offer(&scene_id, dl, &id, short))
        } else {
            None
        };
        let at_tok = match &sound.action {
            Some(a) => format!("\"{a}\""),
            None => format!("{}", sound.at),
        };
        let under_tok = if (under - fallback).abs() > 1e-9 {
            format!(", under:{under}")
        } else {
            String::new()
        };
        let louder = louder_sug.map(|l| {
            let call = format!(
                "edit {{ops:[{{op:\"delete_layer\", layer:\"{id}\"}}, {{op:\"place_sounds\", scene:\"{scene_id}\", at:[{{at:{at_tok}, sound:\"sfx:{}\"{under_tok}}}]}}]}}",
                l.id
            );
            (l, call)
        });
        let themed = sound
            .heard
            .as_ref()
            .filter(|h| THEMED_FAMILIES.contains(&h.family.as_str()) && !sound.theme_asked)
            .map(|h| {
                let calmer = sound.pool.iter().find(|other| {
                    other
                        .family
                        .as_deref()
                        .is_none_or(|f| !THEMED_FAMILIES.contains(&f))
                });
                let call = calmer.map(|c| {
                    format!(
                        "edit {{ops:[{{op:\"delete_layer\", layer:\"{id}\"}}, {{op:\"place_sounds\", scene:\"{scene_id}\", at:[{{at:{at_tok}, sound:\"sfx:{}\"{under_tok}}}]}}]}}",
                        c.id
                    )
                });
                (h.family.clone(), call)
            });

        placed.push(PlacedEntry {
            layer: id,
            at: sound.at,
            kind,
            action: sound.action.clone(),
            tags: sound.tags.clone(),
            swell: sound.swell,
            placement,
            short,
            duck,
            louder,
            heard: sound.heard.as_ref().and_then(heard_text),
            themed,
        });
    }

    document.scenes[scene_idx].layers.extend(new_layers);

    // Swells from song into strong hits
    let mut swells: Vec<SwellReport> = Vec::new();
    let mut no_swell: Vec<f64> = Vec::new();
    let song_layer_clone = op.song.as_deref().and_then(|sid| {
        document.scenes[scene_idx]
            .layers
            .iter()
            .find(|l| l.id == sid)
            .cloned()
    });
    for entry in placed.iter().filter(|e| e.swell) {
        let swell_layer = song_layer_clone.as_ref().and_then(|song| {
            build_swell_layer(
                &document.scenes[scene_idx],
                song,
                op.levels.get(&song.id),
                entry.at,
                next_id("swell"),
            )
        });
        match swell_layer {
            Some(layer) => {
                swells.push(SwellReport {
                    layer: layer.id.clone(),
                    into: entry.at,
                    from: song_layer_clone.as_ref().unwrap().id.clone(),
                    media_offset: layer.media_offset,
                    volume: layer.volume,
                });
                document.scenes[scene_idx].layers.push(layer);
            }
            None => no_swell.push(entry.at),
        }
    }

    // Sidechain pumps on beds under impacts and flashes
    let mut pump_made: Vec<(String, f64)> = Vec::new();
    let mut pump_skipped: Vec<(String, f64, String)> = Vec::new();
    if op.pump {
        let scene = &mut document.scenes[scene_idx];
        for entry in placed
            .iter()
            .filter(|e| matches!(e.kind.as_str(), "impact" | "flash"))
        {
            for bed_id in &op.beds {
                if let Some(layer) = scene.layers.iter_mut().find(|l| l.id == *bed_id)
                    && let Some(range) = media_playback_range(layer, scene_duration)
                {
                    match add_pump(layer, range, entry.at) {
                        Ok(()) => pump_made.push((layer.id.clone(), entry.at)),
                        Err(reason) => pump_skipped.push((layer.id.clone(), entry.at, reason)),
                    }
                }
            }
        }
    }

    let effects_count = document.scenes[scene_idx]
        .layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Audio && l.id.starts_with("sfx-"))
        .count();
    let louder_reports: Vec<LouderReport> = placed
        .iter()
        .filter_map(|e| {
            e.louder.as_ref().map(|(l, call)| LouderReport {
                layer: e.layer.clone(),
                sound: format!("sfx:{}", l.id),
                db: l.db,
                call: call.clone(),
            })
        })
        .collect();
    let total_line = format!(
        "{effects_count} {} in {} s",
        if effects_count == 1 {
            "effect"
        } else {
            "effects"
        },
        round2(scene_duration)
    );

    let mut summary_lines: Vec<String> = placed
        .iter()
        .take(MAX_LINES)
        .map(|entry| {
            let p = &entry.placement;
            let level = if p.level == PlacementLevelKind::Unmeasured {
                format!(
                    "volume {} ({})",
                    p.volume,
                    if p.bed.is_none() {
                        "no song measured there"
                    } else {
                        "the sound's loudness was not measured"
                    }
                )
            } else {
                let bed = p.bed.unwrap_or(0.0);
                let eff = p.effect.unwrap_or(0.0);
                let actual_under = round1(bed - eff - 20.0 * p.volume.log10());
                format!(
                    "volume {}, {actual_under} LU under the song ({bed} LUFS){}",
                    p.volume,
                    if p.level == PlacementLevelKind::Peak {
                        ", level from peak"
                    } else {
                        ""
                    }
                )
            };
            let tags_of = match &entry.action {
                Some(action) => {
                    let t = if entry.tags.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", entry.tags.join("+"))
                    };
                    format!(" ({action}{t}, transient at {})", entry.at)
                }
                None => format!(" (transient at {})", entry.at),
            };
            let head_trim = if p.media_offset > 0.0 {
                format!(" (head trimmed {} s)", p.media_offset)
            } else {
                String::new()
            };
            let heard_part = entry
                .heard
                .as_ref()
                .map(|h| format!("; heard {h}"))
                .unwrap_or_default();
            let themed_part = entry
                .themed
                .as_ref()
                .map(|(fam, call)| {
                    format!(
                        "; sound: this is a {fam} sound and the brief and song do not call for one{}",
                        call.as_ref()
                            .map(|c| format!(": a calmer one: {c}"))
                            .unwrap_or_default()
                    )
                })
                .unwrap_or_default();
            let louder_part = if let Some((l, call)) = &entry.louder {
                format!(
                    "; at the volume limit, {} LU short of the aim: sfx:{} measures {} dB louder: {call}",
                    l.short, l.id, l.db
                )
            } else if entry.short > 0.0 {
                format!(
                    "; at the volume limit, {} LU short of the aim, and no louder sound of its kind",
                    entry.short
                )
            } else {
                String::new()
            };
            let duck_part = entry
                .duck
                .as_ref()
                .map(|d| {
                    format!(
                        "{} dip the song {} dB under it: {}",
                        if entry.louder.is_some() {
                            "; or"
                        } else {
                            "; to be heard,"
                        },
                        d.db,
                        d.call
                    )
                })
                .unwrap_or_default();
            format!(
                "{} at {}{head_trim}{tags_of}, {level}{heard_part}{themed_part}{louder_part}{duck_part}",
                entry.layer,
                round3(p.media_start)
            )
        })
        .collect();

    if placed.len() > MAX_LINES {
        let rest_ids: Vec<&str> = placed[MAX_LINES..]
            .iter()
            .map(|e| e.layer.as_str())
            .collect();
        summary_lines.push(format!(
            "{} more placed ({})",
            placed.len() - MAX_LINES,
            rest_ids.join(", ")
        ));
    }

    if let Some(pass) = &op.pass {
        let synced_count = placed.iter().filter(|e| e.action.is_some()).count();
        let total_actions =
            synced_count + pass.off.len() + pass.covered.len() + pass.unsounded.len();
        let on_hit = if pass.synced > 0 {
            format!(", {} on a song hit", pass.synced)
        } else {
            String::new()
        };
        summary_lines.push(format!(
            "sounded {synced_count} of {total_actions} visible actions{on_hit}"
        ));
        if !pass.off.is_empty() {
            let retime = pass
                .retime
                .as_ref()
                .map(|r| format!("; to move their cuts onto the song: {r}"))
                .unwrap_or_default();
            summary_lines.push(format!(
                "off the song: {}{retime}",
                listed(&pass.off, |e| format!(
                    "{} {:.2} s (nearest hit {:.2} s)",
                    e.action, e.at, e.nearest
                ))
            ));
        }
        if !pass.covered.is_empty() {
            summary_lines.push(format!(
                "already sounded: {}",
                listed(&pass.covered, |e| format!("{} ({})", e.action, e.layer))
            ));
        }
        if !pass.unsounded.is_empty() {
            summary_lines.push(format!(
                "no sound left: {}",
                listed(&pass.unsounded, |e| format!(
                    "{} {} ({})",
                    e.action,
                    e.kind,
                    if e.none {
                        "no edit-grade sound of its kind here"
                    } else {
                        "each offered file plays twice or is next door"
                    }
                ))
            ));
        }
        if !pump_made.is_empty() {
            let mut layers_seen = Vec::new();
            for (lid, _) in &pump_made {
                if !layers_seen.contains(lid) {
                    layers_seen.push(lid.clone());
                }
            }
            summary_lines.push(format!(
                "pump: {} dips {PUMP_DB} dB at {} s, back in {PUMP_RELEASE} s",
                layers_seen.join(", "),
                listed(&pump_made, |(_, at)| format!("{}", round3(*at)))
            ));
        }
        if !pump_skipped.is_empty() {
            summary_lines.push(format!(
                "no pump: {}",
                listed(&pump_skipped, |(lid, at, reason)| format!(
                    "{lid} at {} s ({reason})",
                    round3(*at)
                ))
            ));
        }
        if !swells.is_empty() {
            summary_lines.push(format!(
                "swell: {}",
                listed(&swells, |s| format!(
                    "{} into {} s ({} from {} s backwards, volume {}, {SWELL_UNDER} LU under)",
                    s.layer,
                    round3(s.into),
                    s.from,
                    s.media_offset,
                    s.volume
                ))
            ));
        }
        if !no_swell.is_empty() {
            summary_lines.push(format!(
                "no swell at {} s ({})",
                listed(&no_swell, |at| format!("{}", round3(*at))),
                if song_layer_clone.is_some() {
                    "the song does not play forward through it"
                } else {
                    "no song bed"
                }
            ));
        }
    }

    let mut song_move_reports = Vec::new();
    if op.pass.is_some()
        && let Some(sm_input) = &op.song_moves
    {
        let sm_op = SongMoveOp {
            scene_id: scene_id.clone(),
            layer_id: op.song.clone(),
            auto: true,
            moves: Vec::new(),
            actions: sm_input.actions.clone(),
            fps: sm_input.fps,
        };
        if let Ok(res) = apply_song_move_operation(document, &sm_op)
            && !res.moves.is_empty()
        {
            summary_lines.push(res.summary);
            song_move_reports = res.moves;
        }
    }

    summary_lines.push(total_line);
    let _ = round_places(0.0, 2);

    Ok(PlaceSoundsReceipt {
        placed: placed.len(),
        summary: summary_lines.join(" · "),
        louder: louder_reports.into_iter().take(MAX_LINES).collect(),
        song_moves: song_move_reports,
        off: op
            .pass
            .as_ref()
            .map(|p| p.off.iter().take(MAX_LINES).cloned().collect())
            .unwrap_or_default(),
        pumps: op.pass.as_ref().map(|_| pump_made.len()),
        swells: if op.pass.is_some() {
            swells.into_iter().take(MAX_LINES).collect()
        } else {
            Vec::new()
        },
        retime: op.pass.as_ref().and_then(|p| p.retime.clone()),
    })
}

// ---------------------------------------------------------------- Multi-layer SFX Choreography

/// Specification for a multi-layer cinema SFX hit macro:
/// pre-hit riser -> frame-accurate `Align::Land` transient -> sub-bass body -> reverb tail
/// + optional subtle continuous room-tone bed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SfxChoreographySpec {
    /// Base prefix for generated audio layer IDs (e.g. `"sfx-hit-1"`).
    pub id_prefix: String,
    /// Target impact timestamp in scene seconds (snapped to frame grid when `fps > 0`).
    pub land_at: f64,
    /// Scene frame rate for frame-accurate `Align::Land` snapping (default `30.0`).
    #[serde(default = "default_choreography_fps")]
    pub fps: f64,
    /// Primary transient SFX source path.
    pub transient_src: String,
    /// Offset in seconds from the start of `transient_src` to its loudest transient peak.
    #[serde(default)]
    pub transient_peak_offset_s: f64,
    /// Duration of the transient layer in seconds (default `0.45`).
    #[serde(default = "default_transient_duration_s")]
    pub transient_duration_s: f64,
    /// Optional pre-hit riser / breath source path leading directly into `land_at`.
    #[serde(default)]
    pub riser_src: Option<String>,
    /// Riser lead-in duration before `land_at` in seconds (default `0.45`).
    #[serde(default = "default_riser_duration_s")]
    pub riser_duration_s: f64,
    /// Whether to reverse `riser_src` for a reverse-swell riser (default `false`).
    #[serde(default)]
    pub riser_reverse: bool,
    /// Optional sub-bass body source path starting right at `land_at`.
    #[serde(default)]
    pub sub_body_src: Option<String>,
    /// Duration of the sub-bass body in seconds (default `0.65`).
    #[serde(default = "default_sub_duration_s")]
    pub sub_duration_s: f64,
    /// Optional FDN plate/room reverb tail attached to the transient and sub body.
    #[serde(default = "default_choreography_reverb")]
    pub reverb_tail: Option<ReverbFx>,
    /// Optional subtle continuous room-tone / ambience bed source path.
    #[serde(default)]
    pub room_tone_src: Option<String>,
    /// Optional `(start, end)` span for the room-tone bed (defaults to full scene `0..duration`).
    #[serde(default)]
    pub room_tone_span: Option<(f64, f64)>,
    /// Linear volume for the subtle room-tone bed (default `0.08`).
    #[serde(default = "default_room_tone_volume")]
    pub room_tone_volume: f64,
    /// Master linear volume for the transient layer (default `0.85`).
    #[serde(default = "default_choreography_volume")]
    pub base_volume: f64,
}

fn default_choreography_fps() -> f64 {
    30.0
}

fn default_transient_duration_s() -> f64 {
    0.45
}

fn default_riser_duration_s() -> f64 {
    0.45
}

fn default_sub_duration_s() -> f64 {
    0.65
}

fn default_choreography_reverb() -> Option<ReverbFx> {
    Some(ReverbFx {
        mix: 0.32,
        decay_s: 1.35,
        damping: 0.4,
        pre_delay_ms: 14.0,
        room_size: 1.1,
        tail_s: Some(1.5),
    })
}

fn default_room_tone_volume() -> f64 {
    0.08
}

fn default_choreography_volume() -> f64 {
    0.85
}

/// Output of `build_layered_sfx_hit` / `apply_layered_sfx_hit`.
#[derive(Debug, Clone, PartialEq)]
pub struct SfxChoreographyResult {
    /// Ordered layers: optional riser, frame-accurate transient, optional sub-bass body,
    /// and optional room-tone bed.
    pub layers: Vec<Layer>,
    /// Frame-snapped `Align::Land` timestamp in seconds.
    pub land_at: f64,
    /// Human-readable summary of generated layers.
    pub summary: String,
}

/// Snaps `seconds` to the nearest frame boundary at `fps`.
fn snap_to_frame(seconds: f64, fps: f64) -> f64 {
    if !fps.is_finite() || fps <= 0.0 {
        return round3(seconds);
    }
    let frame = (seconds * fps).round();
    round3((frame / fps).max(0.0))
}

/// Builds a synchronized multi-layer cinema SFX hit:
/// 1. Pre-hit riser leading into `land_at` with an equal-power swell.
/// 2. Frame-accurate `Align::Land` transient with punchy transient shaping and FDN reverb tail.
/// 3. Sub-bass body at `land_at` with low-shelf warmth, subtle saturation, and tail fade.
/// 4. Optional subtle room-tone bed with smooth fade-in and fade-out.
pub fn build_layered_sfx_hit(
    spec: &SfxChoreographySpec,
    scene_duration: f64,
) -> Result<SfxChoreographyResult, AudioPlanError> {
    if !spec.land_at.is_finite() || spec.land_at < 0.0 || spec.land_at > scene_duration {
        return Err(AudioPlanError::Plan(format!(
            "layered SFX land_at {} is outside scene 0..{scene_duration} s.",
            spec.land_at
        )));
    }
    if spec.transient_src.trim().is_empty() {
        return Err(AudioPlanError::Plan(
            "layered SFX needs a non-empty transient_src.".to_string(),
        ));
    }

    let land_at = snap_to_frame(spec.land_at, spec.fps).min(scene_duration);
    let base_vol = spec.base_volume.clamp(MIN_VOLUME, MAX_VOLUME);
    let mut layers = Vec::new();
    let mut roles = Vec::new();

    // 1. Pre-hit riser leading right up to land_at.
    if let Some(riser_src) = spec.riser_src.as_deref().filter(|s| !s.trim().is_empty()) {
        let riser_dur = spec.riser_duration_s.max(0.08).min(land_at);
        if riser_dur >= 0.05 {
            let start = round3((land_at - riser_dur).max(0.0));
            let vol = round3((base_vol * 0.65).clamp(MIN_VOLUME, MAX_VOLUME));
            let mut riser = create_layer(LayerType::Audio);
            riser.id = format!("{}-riser", spec.id_prefix);
            riser.name = format!("{} Riser", spec.id_prefix);
            riser.src = riser_src.to_string();
            riser.media_start = start;
            riser.media_duration = round3(riser_dur);
            riser.media_offset = 0.0;
            riser.media_reverse = spec.riser_reverse.then_some(true);
            riser.volume = vol;
            riser.highpass = Some(140.0);
            riser.animations.push(make_volume_anim(
                "Riser swell",
                start,
                round3(riser_dur),
                "ease-in",
                0.0,
                vol,
            ));
            riser.extra.insert(
                "sfxRole".to_string(),
                serde_json::Value::String("riser".to_string()),
            );
            riser.extra.insert(
                "align".to_string(),
                serde_json::Value::String("land".to_string()),
            );
            layers.push(riser);
            roles.push("riser");
        }
    }

    // 2. Frame-accurate Align::Land transient + transient shaper + FDN reverb tail.
    {
        let peak_offset = spec.transient_peak_offset_s.max(0.0);
        let raw_start = land_at - peak_offset;
        let (media_start, media_offset) = if raw_start >= 0.0 {
            (round3(raw_start), 0.0)
        } else {
            (0.0, round3(-raw_start))
        };
        let dur = spec
            .transient_duration_s
            .max(0.05)
            .min((scene_duration - media_start).max(0.05));
        let mut transient = create_layer(LayerType::Audio);
        transient.id = format!("{}-transient", spec.id_prefix);
        transient.name = format!("{} Transient", spec.id_prefix);
        transient.src = spec.transient_src.clone();
        transient.media_start = media_start;
        transient.media_offset = media_offset;
        transient.media_duration = round3(dur);
        transient.volume = round3(base_vol);
        transient.audio_fx = Some(AudioFxRack {
            transient: Some(TransientShaperFx {
                attack: 0.35,
                sustain: -0.1,
            }),
            reverb: spec.reverb_tail,
            stereo_width: Some(1.15),
            ..AudioFxRack::default()
        });
        transient.extra.insert(
            "sfxRole".to_string(),
            serde_json::Value::String("transient".to_string()),
        );
        transient.extra.insert(
            "align".to_string(),
            serde_json::Value::String("land".to_string()),
        );
        transient
            .extra
            .insert("landAt".to_string(), serde_json::Value::from(land_at));
        layers.push(transient);
        roles.push("transient");
    }

    // 3. Sub-bass body aligned at land_at with low-shelf warmth, saturation, and smooth fade-out.
    if let Some(sub_src) = spec
        .sub_body_src
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let dur = spec
            .sub_duration_s
            .max(0.1)
            .min((scene_duration - land_at).max(0.05));
        let vol = round3((base_vol * 0.8).clamp(MIN_VOLUME, MAX_VOLUME));
        let mut sub = create_layer(LayerType::Audio);
        sub.id = format!("{}-sub", spec.id_prefix);
        sub.name = format!("{} Sub Body", spec.id_prefix);
        sub.src = sub_src.to_string();
        sub.media_start = land_at;
        sub.media_offset = 0.0;
        sub.media_duration = round3(dur);
        sub.volume = vol;
        sub.lowpass = Some(220.0);
        let sub_reverb = spec.reverb_tail.map(|mut r| {
            r.mix = (r.mix * 0.45).clamp(0.0, 0.4);
            r.damping = r.damping.max(0.6);
            r
        });
        sub.audio_fx = Some(AudioFxRack {
            eq: Some(ParametricEq4 {
                low_shelf: EqBand {
                    freq_hz: 85.0,
                    gain_db: 3.5,
                    q: std::f64::consts::FRAC_1_SQRT_2,
                },
                ..ParametricEq4::default()
            }),
            saturation: Some(SaturationFx {
                drive: 0.2,
                mix: 0.5,
                tone_hz: Some(600.0),
            }),
            reverb: sub_reverb,
            ..AudioFxRack::default()
        });
        let fade = (dur * 0.35).clamp(0.05, 0.25);
        sub.animations.push(make_volume_anim(
            "Sub tail fade",
            round3((land_at + dur - fade).max(land_at)),
            round3(fade),
            "ease-out",
            vol,
            0.0,
        ));
        sub.extra.insert(
            "sfxRole".to_string(),
            serde_json::Value::String("sub-body".to_string()),
        );
        sub.extra.insert(
            "align".to_string(),
            serde_json::Value::String("land".to_string()),
        );
        layers.push(sub);
        roles.push("sub-body");
    }

    // 4. Optional subtle continuous room-tone bed with smooth fade-in and fade-out.
    if let Some(room_src) = spec
        .room_tone_src
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let (r_start, r_end) = spec.room_tone_span.unwrap_or((0.0, scene_duration));
        let start = round3(r_start.clamp(0.0, scene_duration));
        let end = round3(r_end.clamp(start, scene_duration));
        let dur = round3(end - start);
        if dur >= 0.1 {
            let vol = round3(spec.room_tone_volume.clamp(0.01, 0.35));
            let mut room = create_layer(LayerType::Audio);
            room.id = format!("{}-room", spec.id_prefix);
            room.name = format!("{} Room Tone", spec.id_prefix);
            room.src = room_src.to_string();
            room.media_start = start;
            room.media_offset = 0.0;
            room.media_duration = dur;
            room.volume = vol;
            room.highpass = Some(60.0);
            room.lowpass = Some(9000.0);
            let fade_in = (dur * 0.15).clamp(0.05, 0.25);
            let fade_out = (dur * 0.2).clamp(0.08, 0.35);
            room.animations.push(make_volume_anim(
                "Room tone fade in",
                start,
                round3(fade_in),
                "ease-in",
                0.0,
                vol,
            ));
            room.animations.push(make_volume_anim(
                "Room tone fade out",
                round3((end - fade_out).max(start)),
                round3(fade_out),
                "ease-out",
                vol,
                0.0,
            ));
            room.extra.insert(
                "sfxRole".to_string(),
                serde_json::Value::String("room-tone".to_string()),
            );
            layers.push(room);
            roles.push("room-tone");
        }
    }

    let summary = format!(
        "layered SFX at {} s ({})",
        round3(land_at),
        roles.join(" + ")
    );
    Ok(SfxChoreographyResult {
        layers,
        land_at,
        summary,
    })
}

/// Builds and appends a multi-layer SFX choreography hit onto `scene_id` in `document`.
pub fn apply_layered_sfx_hit(
    document: &mut Document,
    scene_id: &str,
    spec: &SfxChoreographySpec,
) -> Result<SfxChoreographyResult, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {scene_id} was not found.")))?;
    let scene_dur = document.scenes[scene_idx].duration;
    let result = build_layered_sfx_hit(spec, scene_dur)?;
    document.scenes[scene_idx]
        .layers
        .extend(result.layers.clone());
    Ok(result)
}
