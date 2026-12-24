//! Stem-free spectral-flux onset, tempo, beat, and bar-grid detection, plus `detect_beats`
//! cue generation and retime cue tracking.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;

use kino_anim::{
    MediaPlaybackRange, animates_speed, animation_tree_entries, constant_speed, is_remapped,
    media_playback_range, media_scene_time, media_sound_time,
};
use kino_schema::{Cue, CueBand, CueKind, Document, Layer, LayerType, MAX_CUES, Rhythm, Scene};
use serde::{Deserialize, Serialize};

use crate::AudioPlanError;
use crate::bar_start::bar_votes;
use crate::common::{
    MUSIC_CUE_KINDS, RemoveCuesFilter, layer_enabled, make_cue, median_f64, round2, round3, round4,
    with_cues,
};
use crate::stems::SongPart;

// ---------------------------------------------------------------- Beat detection constants

pub const BEAT_ANALYSIS_VERSION: u32 = 10;
pub const MIN_BPM: f64 = 60.0;
pub const MAX_BPM: f64 = 200.0;
pub const CONFIDENT: f64 = 0.5;
pub const MAX_ONSET_CUES: usize = 1000;

const FRAME: usize = 1024;
const HOP: usize = 256;
const MATCH_SECONDS: f64 = 0.035;
const NEARBY_SECONDS: f64 = 4.0;
const FIT_SPAN: f64 = 60.0;
const LATE_SECONDS: f64 = 0.04;
const FASTER: f64 = 0.85;
const THREE_TWO_RAW: f64 = 0.8;
const THREE_TWO_SUPPORT: f64 = 0.75;
const THREE_TWO_PULSE: f64 = 1.01;
const HALVE: f64 = 0.7;
const DOUBLE: f64 = 0.15;
/// The hits between the beats count as beats of a tempo twice as fast when they have this share of
/// the beats' power (-10 dB); quieter ones are hats and ghost notes.
const BETWEEN_POWER: f64 = 0.1;

// Song bar constants
pub(crate) const BEATS_PER_BAR: usize = 4;
pub(crate) const ONSET_REACH: f64 = 0.035;
const ONSET_SHARE: f64 = 0.5;

// Beat cue constants
const ACCENT_FLOOR: f64 = 0.3;
const PHRASE_BARS: usize = 8;
const BARS_PER_ACCENT: f64 = 4.0;
const EARLY_BAR: f64 = 0.035;
const SAME_TIME: f64 = 0.002;
const MAX_MOVED_REPORTED: usize = 20;

// ---------------------------------------------------------------- Data structures

/// Spectral flux onset curves produced by `onset_strength`.
#[derive(Debug, Clone)]
pub struct OnsetStrength {
    pub flux: Vec<f64>,
    pub low: Vec<f64>,
    pub bands: [Vec<f64>; 3],
    pub gain: [Vec<f64>; 3],
    pub times: Vec<f64>,
    pub hop_seconds: f64,
}

/// One detected onset in source file seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Onset {
    pub time: f64,
    pub strength: f64,
    #[serde(default)]
    pub low: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<CueBand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
}

/// Tempo estimation output (`period` and optional octave `alt`, both in seconds).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TempoEstimate {
    pub period: Option<f64>,
    pub alt: Option<f64>,
}

/// Full output of `analyze_beats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeatAnalysis {
    pub version: u32,
    pub duration: f64,
    pub bpm: Option<f64>,
    pub alt: Option<f64>,
    pub period: Option<f64>,
    pub beats: Vec<f64>,
    pub onsets: Vec<Onset>,
    pub confidence: f64,
    /// How strongly each of the four places in the bar looks like its first beat (`bar_votes`),
    /// the first beat in `beats` first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar_votes: Option<[f64; BEATS_PER_BAR]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Song section marker (from song shape analysis) used for downbeat voting and music fitting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongSection {
    pub kind: String,
    pub at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar: Option<usize>,
}

/// Measured bar lines of a song.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BarLinesResult {
    pub lines: Vec<f64>,
    pub bar: f64,
    pub beat: f64,
    pub downbeat: f64,
}

/// Constant bar grid for `plan_fit_music`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BarGrid {
    pub bar: f64,
    pub beat: f64,
    pub downbeat: f64,
}

/// Placed beat on the scene timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedBeat {
    pub time: f64,
    pub downbeat: bool,
}

/// Placed onset/accent on the scene timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedOnset {
    pub time: f64,
    pub strength: f64,
    pub weight: Option<f64>,
    pub band: Option<CueBand>,
    pub rank: Option<u32>,
}

/// Parameters for `detect_beats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectBeatsOp {
    pub scene_id: String,
    pub layer_id: String,
    pub analysis: BeatAnalysis,
    /// Take the hits from this part of the song. The beats stay the whole song's: it has one
    /// tempo, and a voice alone does not keep it.
    #[serde(default)]
    pub part: Option<SongPart>,
    /// The hits of `part` by itself, measured by kino.
    #[serde(default)]
    pub part_onsets: Vec<Onset>,
    #[serde(default)]
    pub onsets: Option<bool>,
    #[serde(default)]
    pub rhythm: Option<bool>,
}

/// Info about an animation whose starting cue moved during `detect_beats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MovedCueInfo {
    pub animation: String,
    pub cue: String,
    pub at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gone: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now: Option<String>,
}

/// Receipt returned by `apply_detect_beats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectBeatsReceipt {
    pub layer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<SongPart>,
    pub bpm: Option<f64>,
    pub confidence: f64,
    pub beats: usize,
    pub onsets: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accents: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_beat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_beat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rhythm: Option<Rhythm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cues_moved: Option<Vec<MovedCueInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cues_moved_more: Option<usize>,
}

// ---------------------------------------------------------------- Radix-2 FFT & DSP

/// Radix-2 Cooley-Tukey FFT in place on real and imaginary parts (length a power of two).
pub fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    debug_assert_eq!(n, im.len());
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut size = 2usize;
    while size <= n {
        let step = (-2.0 * PI) / size as f64;
        let half = size >> 1;
        let mut start = 0usize;
        while start < n {
            for k in 0..half {
                let angle = step * k as f64;
                let (sin, cos) = angle.sin_cos();
                let a = start + k;
                let b = a + half;
                let tr = re[b] * cos - im[b] * sin;
                let ti = re[b] * sin + im[b] * cos;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
            start += size;
        }
        size <<= 1;
    }
}

/// Centered moving average with half-width `radius` (`movingAverage`).
pub fn moving_average(values: &[f64], radius: usize) -> Vec<f64> {
    let n = values.len();
    let mut out = vec![0.0; n];
    if n == 0 {
        return out;
    }
    let mut sum = 0.0;
    let mut from = 0usize;
    let mut to: isize = -1;
    for (i, slot) in out.iter_mut().enumerate() {
        let target_to = (n - 1).min(i + radius) as isize;
        while to < target_to {
            to += 1;
            sum += values[to as usize];
        }
        let target_from = i.saturating_sub(radius);
        while from < target_from {
            sum -= values[from];
            from += 1;
        }
        *slot = sum / ((to as usize) - from + 1) as f64;
    }
    out
}

fn moving_max(values: &[f64], radius: usize) -> Vec<f64> {
    let n = values.len();
    let mut out = vec![0.0; n];
    if n == 0 {
        return out;
    }
    let mut queue: Vec<usize> = Vec::new();
    let mut head = 0usize;
    let mut to = 0usize;
    for (i, slot) in out.iter_mut().enumerate() {
        let limit = n.min(i + radius + 1);
        while to < limit {
            while queue.len() > head && values[*queue.last().unwrap()] <= values[to] {
                queue.pop();
            }
            queue.push(to);
            to += 1;
        }
        let min_idx = i.saturating_sub(radius);
        while queue[head] < min_idx {
            head += 1;
        }
        *slot = values[queue[head]];
    }
    out
}

/// Step 1: log spectral flux onset strength per hop (`onsetStrength`).
pub fn onset_strength(samples: &[f32], sample_rate: f64) -> OnsetStrength {
    let count = if samples.len() >= FRAME {
        (samples.len() - FRAME) / HOP + 1
    } else {
        0
    };
    let mut window = vec![0.0; FRAME];
    for (i, w) in window.iter_mut().enumerate() {
        *w = 0.5 - 0.5 * ((2.0 * PI * i as f64) / FRAME as f64).cos();
    }
    let bins = FRAME / 2;
    let mut re = vec![0.0; FRAME];
    let mut im = vec![0.0; FRAME];
    let mut previous = vec![0.0; bins];
    let mut current = vec![0.0; bins];
    let mut previous_linear = vec![0.0; bins];
    let mut current_linear = vec![0.0; bins];
    let mut flux = vec![0.0; count];
    let mut low = vec![0.0; count];
    let low_bins = ((200.0 * FRAME as f64) / sample_rate).ceil().max(2.0) as usize;
    let mut bands = [vec![0.0; count], vec![0.0; count], vec![0.0; count]];
    let edge0 = ((150.0 * FRAME as f64) / sample_rate).round().max(2.0) as usize;
    let edge1 = ((2500.0 * FRAME as f64) / sample_rate).round() as usize;
    let mut gain = [vec![0.0; count], vec![0.0; count], vec![0.0; count]];

    for frame in 0..count {
        let offset = frame * HOP;
        for i in 0..FRAME {
            re[i] = samples[offset + i] as f64 * window[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        let mut sum = 0.0;
        let mut low_sum = 0.0;
        for bin in 1..bins {
            let lin = re[bin].hypot(im[bin]);
            current_linear[bin] = lin;
            current[bin] = (100.0 * lin).ln_1p();
            if frame == 0 {
                continue;
            }
            let rise = (current[bin] - previous[bin]).max(0.0);
            sum += rise;
            if bin < low_bins {
                low_sum += rise;
            }
            let band = if bin < edge0 {
                0
            } else if bin < edge1 {
                1
            } else {
                2
            };
            bands[band][frame] += rise;
            let lin_rise = (current_linear[bin] - previous_linear[bin]).max(0.0);
            gain[band][frame] += lin_rise * lin_rise;
        }
        flux[frame] = sum;
        low[frame] = low_sum;
        std::mem::swap(&mut previous, &mut current);
        std::mem::swap(&mut previous_linear, &mut current_linear);
    }

    let times: Vec<f64> = (0..count)
        .map(|f| (f * HOP + FRAME / 2) as f64 / sample_rate)
        .collect();
    OnsetStrength {
        flux,
        low,
        bands,
        gain,
        times,
        hop_seconds: HOP as f64 / sample_rate,
    }
}

fn refine_onset(samples: &[f32], sample_rate: f64, guess: f64) -> f64 {
    let bin = (sample_rate / 1000.0).round().max(1.0) as usize;
    let from = ((guess - 0.04) * sample_rate).round().max(1.0) as usize;
    let to = (((guess + 0.06) * sample_rate).round().max(0.0) as usize).min(samples.len());
    if from >= to {
        return guess;
    }
    let mut energies = Vec::new();
    let mut start = from;
    while start < to {
        let mut energy = 0.0;
        let end = to.min(start + bin);
        for i in start..end {
            let change = samples[i] as f64 - samples[i - 1] as f64;
            energy += change * change;
        }
        energies.push(energy);
        start += bin;
    }
    if energies.is_empty() {
        return guess;
    }
    let mut peak_index = 0usize;
    let mut strongest = 0.0_f64;
    for (idx, &e) in energies.iter().enumerate() {
        if e > strongest {
            strongest = e;
            peak_index = idx;
        }
    }
    if strongest.is_nan() || strongest <= 0.0 {
        return guess;
    }
    let mut index = peak_index;
    while index > 0 && energies[index - 1] >= strongest * 0.5 {
        index -= 1;
    }
    let s = from + index * bin;
    let mut biggest = 0.0_f64;
    for i in s..to.min(s + bin) {
        biggest = biggest.max((samples[i] as f64 - samples[i - 1] as f64).abs());
    }
    for i in from.max(s.saturating_sub(bin))..to.min(s + bin) {
        if (samples[i] as f64 - samples[i - 1] as f64).abs() >= biggest * 0.25 {
            return i as f64 / sample_rate;
        }
    }
    s as f64 / sample_rate
}

fn gain_band(gain: &[Vec<f64>; 3], i: usize) -> CueBand {
    let totals = [0usize, 1, 2].map(|b| {
        let end = (gain[b].len().saturating_sub(1)).min(i + 2);
        (i..=end).map(|j| gain[b][j]).sum::<f64>()
    });
    let mut best = 0;
    for b in 1..3 {
        if totals[b] > totals[best] {
            best = b;
        }
    }
    match best {
        0 => CueBand::Low,
        1 => CueBand::Mid,
        _ => CueBand::High,
    }
}

/// Step 2d: assign each onset a 0..=1 weight against the song's 95th-percentile punch (`weighOnsets`).
pub fn weigh_onsets(samples: &[f32], sample_rate: f64, onsets: &[Onset]) -> Vec<Onset> {
    let span = (0.05 * sample_rate).round() as isize;
    let gap = (0.02 * sample_rate).round() as isize;
    let step = (0.005 * sample_rate).round().max(1.0) as isize;
    let late = (LATE_SECONDS * sample_rate).round() as isize;

    let mut squares = vec![0.0_f64; samples.len() + 1];
    for (i, &s) in samples.iter().enumerate() {
        let v = s as f64;
        squares[i + 1] = squares[i] + v * v;
    }
    let len = samples.len() as isize;
    let power = |start: isize, end: isize| -> f64 {
        let from = start.max(0) as usize;
        let to = end.min(len).max(0) as usize;
        if to > from {
            (squares[to] - squares[from]) / (to - from) as f64
        } else {
            0.0
        }
    };

    let punches: Vec<f64> = onsets
        .iter()
        .map(|onset| {
            let at = (onset.time * sample_rate).round() as isize;
            let min_hit = (at - late).max(0);
            let mut best = 0.0_f64;
            let mut hit = at;
            while hit >= min_hit {
                let diff = power(hit, hit + span) - power(hit - gap - span, hit - gap);
                best = best.max(diff);
                hit -= step;
            }
            best.sqrt()
        })
        .collect();

    let mut sorted = punches.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let reference = if sorted.is_empty() {
        0.0
    } else {
        let idx = (0.95 * (sorted.len() - 1) as f64).floor() as usize;
        sorted[idx]
    };

    onsets
        .iter()
        .enumerate()
        .map(|(idx, onset)| {
            let mut out = onset.clone();
            out.weight = Some(if reference > 0.0 {
                round2((punches[idx] / reference).min(1.0))
            } else {
                0.0
            });
            out
        })
        .collect()
}

/// Step 2: peak-pick and sample-refine onsets (`findOnsets`).
pub fn find_onsets(samples: &[f32], sample_rate: f64, strength: &OnsetStrength) -> Vec<Onset> {
    if !strength.flux.iter().any(|&v| v > 0.0) {
        return Vec::new();
    }
    let nearby = (NEARBY_SECONDS / strength.hop_seconds).round() as usize;
    let largest = moving_max(&strength.flux, nearby);
    let largest_low = moving_max(&strength.low, nearby);
    let local = moving_average(
        &strength.flux,
        (0.1 / strength.hop_seconds).round() as usize,
    );
    let spacing = (0.03 / strength.hop_seconds).round().max(1.0) as usize;
    let n = strength.flux.len();
    let mut onsets: Vec<Onset> = Vec::new();

    for i in 1..n.saturating_sub(1) {
        let value = strength.flux[i];
        if value < local[i] * 1.5 || value < largest[i] * 0.08 {
            continue;
        }
        let mut is_peak = true;
        let lo = i.saturating_sub(spacing);
        let hi = (n - 1).min(i + spacing);
        for (j, &flux_j) in strength.flux.iter().enumerate().take(hi + 1).skip(lo) {
            if flux_j > value || (flux_j == value && j < i) {
                is_peak = false;
                break;
            }
        }
        if !is_peak {
            continue;
        }
        let mut low_peak = 0.0_f64;
        for &low_j in &strength.low[i.saturating_sub(1)..=(n - 1).min(i + 2)] {
            low_peak = low_peak.max(low_j);
        }
        let low_denom = if largest_low[i] != 0.0 {
            largest_low[i]
        } else {
            1.0
        };
        let refined = refine_onset(samples, sample_rate, strength.times[i]);
        if onsets
            .last()
            .is_some_and(|prev| refined - prev.time <= 0.02)
        {
            continue;
        }
        onsets.push(Onset {
            time: refined,
            strength: value / largest[i],
            low: low_peak / low_denom,
            band: Some(gain_band(&strength.gain, i)),
            weight: None,
        });
    }
    onsets
}

fn tempo_curves(strength: &OnsetStrength) -> [Vec<f64>; 3] {
    let radius = (0.3 / strength.hop_seconds).round() as usize;
    [0, 1, 2].map(|idx| {
        let band = &strength.bands[idx];
        let trend = moving_average(band, radius);
        let mut rise: Vec<f64> = band
            .iter()
            .zip(trend.iter())
            .map(|(&v, &t)| (v - t).max(0.0))
            .collect();
        let squares: f64 = rise.iter().map(|&v| v * v).sum();
        let rms = (squares / rise.len().max(1) as f64).sqrt();
        let norm = if rms > 0.0 { rms } else { 1.0 };
        for v in &mut rise {
            *v /= norm;
        }
        rise
    })
}

fn autocorrelation(curve: &[f64], max_lag: usize) -> Vec<f64> {
    let n = curve.len();
    let mean = curve.iter().sum::<f64>() / n.max(1) as f64;
    let centered: Vec<f64> = curve.iter().map(|&v| v - mean).collect();
    let mut out = vec![0.0; max_lag + 2];
    for lag in 0..out.len() {
        if lag >= n {
            break;
        }
        let mut sum = 0.0;
        for i in lag..n {
            sum += centered[i] * centered[i - lag];
        }
        out[lag] = sum / (n - lag) as f64;
    }
    let zero = if out[0] != 0.0 { out[0] } else { 1.0 };
    for v in &mut out {
        *v /= zero;
    }
    out
}

fn lerp_at(values: &[f64], lag: f64) -> f64 {
    if lag < 0.0 {
        return 0.0;
    }
    let below = lag.floor() as usize;
    if below + 1 >= values.len() {
        return 0.0;
    }
    values[below] + (lag - below as f64) * (values[below + 1] - values[below])
}

fn tempo_bell(bpm: f64) -> f64 {
    let x = (bpm / 120.0).log2();
    (-0.5 * x * x).exp()
}

fn pulse(curve: &[f64], lag: f64, span: usize) -> (f64, f64, usize) {
    let places = lag.round().max(1.0) as usize;
    let near = |x: f64| {
        lerp_at(curve, x - 1.0)
            .max(lerp_at(curve, x))
            .max(lerp_at(curve, x + 1.0))
    };
    let mut on = 0.0;
    let mut between = 0.0;
    let mut ticks = 0usize;
    let mut from = 0usize;
    while from + span <= curve.len() {
        let mut best_on = -1.0_f64;
        let mut best_between = 0.0_f64;
        let mut best_ticks = 0usize;
        for phase in 0..places {
            let mut on_sum = 0.0;
            let mut between_sum = 0.0;
            let mut count = 0usize;
            let mut t = (from + phase) as f64;
            let end = (from + span) as f64;
            while t + lag / 2.0 + 1.0 < end {
                on_sum += near(t);
                between_sum += near(t + lag / 2.0);
                count += 1;
                t += lag;
            }
            if on_sum > best_on {
                best_on = on_sum;
                best_between = between_sum;
                best_ticks = count;
            }
        }
        on += best_on;
        between += best_between;
        ticks += best_ticks;
        from += span;
    }
    (on, between, ticks)
}

/// Step 3: 3-band tempo and octave estimation (`estimateTempo`).
pub fn estimate_tempo(strength: &OnsetStrength, min_bpm: f64, max_bpm: f64) -> TempoEstimate {
    let hop = strength.hop_seconds;
    let curves = tempo_curves(strength);
    let n = curves[0].len();
    let all: Vec<f64> = (0..n)
        .map(|i| curves[0][i] + curves[1][i] + curves[2][i])
        .collect();
    let drums: Vec<f64> = (0..n).map(|i| curves[0][i] + curves[1][i]).collect();
    let longest = (60.0 / min_bpm) / hop;
    if (all.len() as f64) < longest * 2.0 {
        return TempoEstimate {
            period: None,
            alt: None,
        };
    }
    let ac = autocorrelation(&all, (longest * 4.0).ceil() as usize + 2);
    let raw_score = |lag: f64| -> f64 {
        (lerp_at(&ac, lag) + 0.5 * lerp_at(&ac, 2.0 * lag) + 0.5 * lerp_at(&ac, 4.0 * lag)).max(0.0)
    };
    let score = |bpm: f64| -> f64 {
        let lag = (60.0 / bpm) / hop;
        raw_score(lag) * tempo_bell(bpm)
    };
    let mut bpm = 0.0;
    let mut best = -1.0;
    let mut candidate = min_bpm;
    while candidate <= max_bpm + 1e-9 {
        let v = score(candidate);
        if v > best {
            best = v;
            bpm = candidate;
        }
        candidate += 0.25;
    }
    if best.is_nan() || best <= 0.0 {
        return TempoEstimate {
            period: None,
            alt: None,
        };
    }

    let exact = |lag: f64| -> f64 {
        let mut peak = lag.round().max(1.0) as usize;
        for near in [peak.saturating_sub(1), peak + 1] {
            if near > 0 && near < ac.len() && ac[near] > ac[peak] {
                peak = near;
            }
        }
        if peak == 0 || peak + 1 >= ac.len() {
            return peak as f64;
        }
        let (a, b, c) = (ac[peak - 1], ac[peak], ac[peak + 1]);
        let denom = a - 2.0 * b + c;
        let shift = if denom == 0.0 {
            0.0
        } else {
            (0.5 * (a - c) / denom).clamp(-0.5, 0.5)
        };
        peak as f64 + shift
    };

    let span = ((8.0 / hop).round() as usize).min(drums.len());
    // The flux above is a logarithm, so a soft hat between the beats rises about as much as the
    // kick on them. Their power tells them apart.
    let power: Vec<f64> = (0..n)
        .map(|i| strength.gain[0][i] + strength.gain[1][i])
        .collect();
    let beats_between = |lag: f64| -> bool {
        let (on, between, _) = pulse(&power, lag, span);
        between >= on * BETWEEN_POWER
    };
    if bpm * 2.0 <= max_bpm + 0.5
        && score(bpm * 2.0) >= best * FASTER
        && beats_between((60.0 / bpm) / hop)
    {
        bpm *= 2.0;
    }
    let mut lag = exact((60.0 / bpm) / hop);

    // Guard against 3:2 dotted-quarter sub-harmonic lock (for example, 170 BPM DnB scored
    // at 113.33 BPM because tempo_bell peaks at 120 BPM). Promote to the 1.5x tempo only when
    // un-belled autocorrelation and per-beat drum-band alignment both favor the faster grid.
    if 60.0 / ((lag * 2.0 / 3.0) * hop) <= max_bpm + 0.5 {
        let lag_fast = exact(lag * 2.0 / 3.0);
        if 60.0 / (lag_fast * hop) <= max_bpm + 0.5 {
            let ac_fast = lerp_at(&ac, lag_fast);
            let raw_slow = raw_score(lag);
            let raw_fast = raw_score(lag_fast);
            let support_slow = lerp_at(&ac, lag) + 0.5 * lerp_at(&ac, 2.0 * lag);
            let support_fast = ac_fast + 0.5 * lerp_at(&ac, 2.0 * lag_fast);
            if ac_fast > 0.0
                && raw_slow > 0.0
                && raw_fast >= raw_slow * THREE_TWO_RAW
                && support_fast >= support_slow * THREE_TWO_SUPPORT
            {
                let (on_slow, _, ticks_slow) = pulse(&drums, lag, span);
                let (on_fast, _, ticks_fast) = pulse(&drums, lag_fast, span);
                let mean_slow = on_slow / ticks_slow.max(1) as f64;
                let mean_fast = on_fast / ticks_fast.max(1) as f64;
                if mean_slow > 0.0 && mean_fast >= mean_slow * THREE_TWO_PULSE {
                    lag = lag_fast;
                }
            }
        }
    }

    for _ in 0..2 {
        if 60.0 / ((lag / 2.0) * hop) > max_bpm + 0.5 {
            break;
        }
        let (on, between, _) = pulse(&drums, lag, span);
        if on > 0.0 && between >= on * HALVE && beats_between(lag) {
            lag /= 2.0;
        } else {
            break;
        }
    }
    for _ in 0..2 {
        if 60.0 / ((lag * 2.0) * hop) < min_bpm - 0.5 {
            break;
        }
        let (on, between, _) = pulse(&drums, lag * 2.0, span);
        if on > 0.0 && between < on * DOUBLE {
            lag *= 2.0;
        } else {
            break;
        }
    }

    bpm = 60.0 / (lag * hop);
    let base_score = score(bpm);
    let alt_bpm = [bpm * 2.0, bpm / 2.0]
        .into_iter()
        .filter(|&v| v >= min_bpm - 0.5 && v <= max_bpm + 0.5)
        .find(|&v| score(v) >= base_score * 0.7);
    TempoEstimate {
        period: Some(lag * hop),
        alt: alt_bpm.map(|v| 60.0 / v),
    }
}

#[derive(Debug, Clone)]
struct MatchedOnset {
    index: i64,
    time: f64,
    weight: f64,
}

struct FittedGrid {
    period: f64,
    phase: f64,
    matched: Vec<MatchedOnset>,
}

fn fit_line(matched: &[MatchedOnset]) -> Option<(f64, f64)> {
    let (mut sw, mut sx, mut sy, mut sxx, mut sxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for m in matched {
        let x = m.index as f64;
        sw += m.weight;
        sx += m.weight * x;
        sy += m.weight * m.time;
        sxx += m.weight * x * x;
        sxy += m.weight * x * m.time;
    }
    let denom = sw * sxx - sx * sx;
    if denom.abs() < 1e-12 {
        return None;
    }
    let slope = (sw * sxy - sx * sy) / denom;
    if slope > 0.0 {
        Some((slope, (sy - slope * sx) / sw))
    } else {
        None
    }
}

fn best_phase(onsets: &[Onset], period: f64) -> (f64, f64) {
    let mut phase = 0.0;
    let mut score = -1.0;
    let mut candidate = 0.0;
    while candidate < period {
        let mut total = 0.0;
        for onset in onsets {
            let pos = (onset.time - candidate) / period;
            let distance = ((pos - pos.round()) * period).abs();
            if distance < MATCH_SECONDS {
                total += onset.strength * (1.0 - distance / MATCH_SECONDS);
            }
        }
        if total > score {
            score = total;
            phase = candidate;
        }
        candidate += 0.001;
    }
    (phase, score)
}

fn fit_stretch(onsets: &[Onset], mut period: f64, mut phase: f64) -> FittedGrid {
    let mut matched = Vec::new();
    for window in [0.15 * period, 0.08 * period, MATCH_SECONDS] {
        matched.clear();
        for onset in onsets {
            let index = ((onset.time - phase) / period).round() as i64;
            if (onset.time - (phase + index as f64 * period)).abs() <= window {
                matched.push(MatchedOnset {
                    index,
                    time: onset.time,
                    weight: onset.strength,
                });
            }
        }
        if matched.len() < 2 {
            break;
        }
        let Some((p, ph)) = fit_line(&matched) else {
            break;
        };
        period = p;
        phase = ph;
    }
    FittedGrid {
        period,
        phase,
        matched,
    }
}

fn fit_grid(onsets: &[Onset], period: f64) -> FittedGrid {
    let strong: Vec<Onset> = onsets
        .iter()
        .filter(|o| o.strength >= 0.2)
        .cloned()
        .collect();
    let used: &[Onset] = if strong.len() >= 4 { &strong } else { onsets };
    let start = used[0].time;
    let end = used.last().unwrap().time;
    if end - start <= FIT_SPAN {
        let (phase, _) = best_phase(used, period);
        return fit_stretch(used, period, phase);
    }
    let mut anchor: Option<(f64, f64, f64)> = None;
    let mut from = start;
    while from < end {
        let part: Vec<Onset> = used
            .iter()
            .filter(|o| o.time >= from && o.time < from + FIT_SPAN)
            .cloned()
            .collect();
        if part.len() >= 2 {
            let (phase, score) = best_phase(&part, period);
            if anchor.is_none_or(|a| score > a.2) {
                anchor = Some((from + FIT_SPAN / 2.0, phase, score));
            }
        }
        from += FIT_SPAN / 2.0;
    }
    let (centre, init_phase, _) = anchor.unwrap_or(((start + end) / 2.0, 0.0, 0.0));
    let mut grid = FittedGrid {
        period,
        phase: init_phase,
        matched: Vec::new(),
    };
    let mut span = FIT_SPAN;
    loop {
        let part: Vec<Onset> = used
            .iter()
            .filter(|o| (o.time - centre).abs() <= span / 2.0)
            .cloned()
            .collect();
        grid = fit_stretch(&part, grid.period, grid.phase);
        if span / 2.0 >= (centre - start).max(end - centre) {
            return grid;
        }
        span *= 2.0;
    }
}

fn nearby_beat(grid: &FittedGrid, index: i64) -> f64 {
    let time = grid.phase + index as f64 * grid.period;
    let near: Vec<MatchedOnset> = grid
        .matched
        .iter()
        .filter(|e| (e.time - time).abs() <= NEARBY_SECONDS)
        .cloned()
        .collect();
    if near.len() >= 4 {
        let min_i = near.iter().map(|e| e.index).min().unwrap();
        let max_i = near.iter().map(|e| e.index).max().unwrap();
        if max_i - min_i >= 4
            && let Some((period, phase)) = fit_line(&near)
        {
            return phase + index as f64 * period;
        }
    }
    let mut weight = 0.0;
    let mut shift = 0.0;
    for entry in &near {
        weight += entry.weight;
        shift += entry.weight * (entry.time - (grid.phase + entry.index as f64 * grid.period));
    }
    if weight > 0.0 {
        time + shift / weight
    } else {
        time
    }
}

fn low_on_grid(onsets: &[Onset], period: f64, phase: f64) -> f64 {
    let mut total = 0.0;
    for onset in onsets {
        let pos = (onset.time - phase) / period;
        if ((pos - pos.round()) * period).abs() <= MATCH_SECONDS {
            total += onset.low;
        }
    }
    total
}

fn cap_start(values: &mut [f64]) {
    let start = FRAME / HOP + 1;
    let mut largest = 0.0_f64;
    for &v in values.iter().skip(start) {
        largest = largest.max(v);
    }
    if largest.is_nan() || largest <= 0.0 {
        return;
    }
    let count = start.min(values.len());
    for v in values.iter_mut().take(count) {
        *v = v.min(largest);
    }
}

fn rms_loudness(samples: &[f32], start: usize, to: usize) -> f64 {
    let end = to.min(samples.len());
    if end <= start {
        return 0.0;
    }
    let sum: f64 = samples[start..end]
        .iter()
        .map(|&s| {
            let v = s as f64;
            v * v
        })
        .sum();
    (sum / (end - start) as f64).sqrt()
}

fn quietest_loudness(samples: &[f32], sample_rate: f64) -> f64 {
    let slice = (0.02 * sample_rate).round().max(1.0) as usize;
    let mut quietest = rms_loudness(samples, 0, slice);
    let mut from = slice;
    while from + slice <= samples.len() {
        quietest = quietest.min(rms_loudness(samples, from, from + slice));
        from += slice;
    }
    quietest
}

fn starts_with_hit(samples: &[f32], sample_rate: f64) -> bool {
    let slice = (0.02 * sample_rate).round().max(1.0) as usize;
    let quietest = quietest_loudness(samples, sample_rate);
    let step = (sample_rate / 1000.0).round().max(1.0) as usize;
    let mut from = 0usize;
    while from < FRAME / 2 {
        let head = rms_loudness(samples, from, from + slice);
        if head > 4.0 * quietest
            && head > 1.2 * rms_loudness(samples, from + slice, from + 3 * slice)
        {
            return true;
        }
        from += step;
    }
    false
}

/// Analyze mono PCM samples at `sample_rate` for onsets, tempo, and beat grid (`analyzeBeats`).
pub fn analyze_beats(samples: &[f32], sample_rate: f64) -> BeatAnalysis {
    analyze_beats_with_range(samples, sample_rate, MIN_BPM, MAX_BPM)
}

/// Analyze mono PCM samples with explicit BPM search bounds.
pub fn analyze_beats_with_range(
    samples: &[f32],
    sample_rate: f64,
    min_bpm: f64,
    max_bpm: f64,
) -> BeatAnalysis {
    let duration = if sample_rate > 0.0 {
        samples.len() as f64 / sample_rate
    } else {
        0.0
    };
    let pad = if starts_with_hit(samples, sample_rate) {
        FRAME
    } else {
        0
    };
    let padded_buf;
    let padded: &[f32] = if pad > 0 {
        let mut v = vec![0.0_f32; samples.len() + pad];
        v[pad..].copy_from_slice(samples);
        padded_buf = v;
        &padded_buf
    } else {
        samples
    };

    let mut strength = onset_strength(padded, sample_rate);
    if pad > 0 {
        cap_start(&mut strength.flux);
        cap_start(&mut strength.low);
        for band in &mut strength.bands {
            cap_start(band);
        }
    }
    let raw_onsets: Vec<Onset> = find_onsets(padded, sample_rate, &strength)
        .into_iter()
        .map(|mut o| {
            o.time = (o.time - pad as f64 / sample_rate).max(0.0);
            o
        })
        .collect();
    let onsets = weigh_onsets(samples, sample_rate, &raw_onsets);

    let mut result = BeatAnalysis {
        version: BEAT_ANALYSIS_VERSION,
        duration,
        bpm: None,
        alt: None,
        period: None,
        beats: Vec::new(),
        onsets,
        confidence: 0.0,
        bar_votes: None,
        note: None,
    };

    if result.onsets.len() < 4 {
        result.note = Some(
            if result.onsets.is_empty() {
                "No onsets: the sound is silent or steady."
            } else {
                "Too few onsets to find a beat."
            }
            .to_string(),
        );
        return result;
    }

    let tempo = estimate_tempo(&strength, min_bpm, max_bpm);
    let Some(tempo_period) = tempo.period else {
        result.note =
            Some("Too short to find a beat (it needs two beats at 60 a minute).".to_string());
        return result;
    };

    let mut grid = fit_grid(&result.onsets, tempo_period);
    let shifted = grid.phase + grid.period / 2.0;
    if low_on_grid(&result.onsets, grid.period, shifted)
        > 1.5 * low_on_grid(&result.onsets, grid.period, grid.phase) + 1e-9
    {
        let low_weighted: Vec<Onset> = result
            .onsets
            .iter()
            .map(|o| {
                let mut copy = o.clone();
                copy.strength = o.low.max(0.01);
                copy
            })
            .collect();
        let moved = fit_grid(&low_weighted, grid.period);
        if !moved.matched.is_empty() {
            grid = moved;
        }
    }
    let period = grid.period;
    if grid.matched.is_empty() {
        result.note = Some("No steady beat found.".to_string());
        return result;
    }
    let first = grid.matched.iter().map(|m| m.index).min().unwrap();
    let last = grid.matched.iter().map(|m| m.index).max().unwrap();
    let mut beats = Vec::new();
    for index in first..=last {
        let time = nearby_beat(&grid, index);
        if time >= 0.0 && time <= duration {
            beats.push(round4(time));
        }
    }

    let mut landed = 0usize;
    let mut cursor = 0usize;
    for &beat in &beats {
        while cursor < result.onsets.len() && result.onsets[cursor].time < beat - MATCH_SECONDS {
            cursor += 1;
        }
        if cursor < result.onsets.len()
            && (result.onsets[cursor].time - beat).abs() <= MATCH_SECONDS
        {
            landed += 1;
        }
    }
    let confidence = if beats.is_empty() {
        0.0
    } else {
        round2(landed as f64 / beats.len() as f64)
    };
    result.bpm = Some(round2(60.0 / period));
    result.alt = tempo
        .alt
        .map(|alt| round2(60.0 / (alt * period / tempo_period)));
    result.period = Some(period);
    result.bar_votes = bar_votes(samples, sample_rate, &beats, &result.onsets);
    result.beats = beats;
    result.confidence = confidence;
    if confidence < CONFIDENT {
        result.note = Some("Beat grid uncertain: check it by ear before timing to it.".to_string());
    }
    result
}

// ---------------------------------------------------------------- Song bars & bar grid

fn nearest_index(times: &[f64], time: f64) -> usize {
    let mut best = 0usize;
    for i in 1..times.len() {
        if (times[i] - time).abs() < (times[best] - time).abs() {
            best = i;
        }
    }
    best
}

/// Vote which beat modulo 4 starts the bar (0..4): the song's own votes and its drops. A song too
/// short for votes goes by its drops and its kicks.
pub fn downbeat_phase(analysis: &BeatAnalysis, sections: &[SongSection]) -> usize {
    let beats = &analysis.beats;
    if beats.len() < BEATS_PER_BAR {
        return 0;
    }
    let mut drops = [0.0_f64; BEATS_PER_BAR];
    for part in sections {
        if part.kind != "drop" || !part.at.is_finite() {
            continue;
        }
        let w = part
            .weight
            .filter(|v| v.is_finite())
            .unwrap_or(0.5)
            .max(0.1);
        drops[nearest_index(beats, part.at) % BEATS_PER_BAR] += w;
    }
    let weighted_onsets: Vec<&Onset> = analysis
        .onsets
        .iter()
        .filter(|o| o.weight.is_some())
        .collect();
    if let Some(votes) = analysis.bar_votes {
        let all = drops.iter().sum::<f64>().max(1e-9);
        let score = |phase: usize| votes[phase] + drops[phase] / all;
        let better = |best, phase| {
            if score(phase) > score(best) {
                phase
            } else {
                best
            }
        };
        return (1..BEATS_PER_BAR).fold(0, better);
    }
    let mut kicks = [0.0_f64; BEATS_PER_BAR];
    let mut cursor = 0usize;
    for (index, &time) in beats.iter().enumerate() {
        while cursor < weighted_onsets.len() && weighted_onsets[cursor].time < time - ONSET_REACH {
            cursor += 1;
        }
        let mut at = cursor;
        while at < weighted_onsets.len() && weighted_onsets[at].time <= time + ONSET_REACH {
            kicks[index % BEATS_PER_BAR] +=
                weighted_onsets[at].weight.unwrap_or(0.0) * weighted_onsets[at].low;
            at += 1;
        }
    }
    let share = |list: [f64; BEATS_PER_BAR]| -> [f64; BEATS_PER_BAR] {
        let total: f64 = list.iter().sum();
        if total > 0.0 {
            list.map(|v| v / total)
        } else {
            [0.0; BEATS_PER_BAR]
        }
    };
    let drop_share = share(drops);
    let kick_share = share(kicks);
    let mut best_phase = 0usize;
    let mut best_score = 0.0_f64;
    for phase in 0..BEATS_PER_BAR {
        let s = drop_share[phase] + ONSET_SHARE * kick_share[phase];
        if s > best_score {
            best_score = s;
            best_phase = phase;
        }
    }
    best_phase
}

/// Measured bar lines from a beat analysis.
pub fn bar_lines(analysis: &BeatAnalysis, sections: &[SongSection]) -> Option<BarLinesResult> {
    let beats: Vec<f64> = analysis
        .beats
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    if beats.len() < BEATS_PER_BAR {
        return None;
    }
    let phase = downbeat_phase(analysis, sections);
    let measured: Vec<f64> = beats
        .iter()
        .enumerate()
        .filter(|&(i, _)| i % BEATS_PER_BAR == phase)
        .map(|(_, &t)| t)
        .collect();
    let beat_gaps: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    let beat = median_f64(&beat_gaps);
    if beat.is_nan() || beat <= 0.0 || measured.is_empty() {
        return None;
    }
    let bar_length = |list: &[f64]| -> f64 {
        let g: Vec<f64> = list.windows(2).map(|w| w[1] - w[0]).collect();
        let m = median_f64(&g);
        if m > 0.0 {
            m
        } else {
            beat * BEATS_PER_BAR as f64
        }
    };
    let mut lines = measured.clone();
    let before = bar_length(&measured[..measured.len().min(8)]);
    while lines[0] > beat / 2.0 {
        lines.insert(0, lines[0] - before);
    }
    let tail_start = measured.len().saturating_sub(8);
    let after = bar_length(&measured[tail_start..]);
    let duration = if analysis.duration.is_finite() && analysis.duration > 0.0 {
        analysis.duration
    } else {
        *beats.last().unwrap()
    };
    while *lines.last().unwrap() + after < duration {
        lines.push(*lines.last().unwrap() + after);
    }
    let line_gaps: Vec<f64> = lines.windows(2).map(|w| w[1] - w[0]).collect();
    Some(BarLinesResult {
        lines: lines.into_iter().map(round3).collect(),
        bar: round4(median_f64(&line_gaps)),
        beat: round4(beat),
        downbeat: round3(measured[0]),
    })
}

/// Index of the bar line nearest `time`.
pub fn bar_index_at(lines: &[f64], time: f64) -> usize {
    if lines.is_empty() {
        return 0;
    }
    let mut best = 0usize;
    for i in 1..lines.len() {
        if (lines[i] - time).abs() < (lines[best] - time).abs() {
            best = i;
        } else if lines[i] > time {
            break;
        }
    }
    best
}

/// Index of the bar containing `time`: last line at or before `time`.
pub fn bar_of(lines: &[f64], time: f64) -> usize {
    let mut index = 0usize;
    for (i, &line) in lines.iter().enumerate().skip(1) {
        if line <= time {
            index = i;
        } else {
            break;
        }
    }
    index
}

/// Constant bar grid for `plan_fit_music`.
pub fn bar_grid(analysis: &BeatAnalysis, sections: &[SongSection]) -> Option<BarGrid> {
    let beat = analysis
        .period
        .filter(|&p| p > 0.0)
        .or_else(|| analysis.bpm.filter(|&b| b > 0.0).map(|b| 60.0 / b))?;
    if analysis.beats.len() < 4 {
        return None;
    }
    let phase = downbeat_phase(analysis, sections);
    let on_phase: Vec<f64> = analysis
        .beats
        .iter()
        .enumerate()
        .filter(|&(i, _)| i % 4 == phase)
        .map(|(_, &t)| t)
        .collect();
    if on_phase.is_empty() {
        return None;
    }
    let drop = sections.iter().find(|p| p.kind == "drop");
    let downbeat = match drop {
        Some(d) => *on_phase
            .iter()
            .min_by(|a, b| (**a - d.at).abs().total_cmp(&(**b - d.at).abs()))
            .unwrap(),
        None => on_phase[0],
    };
    Some(BarGrid {
        bar: beat * 4.0,
        beat,
        downbeat,
    })
}

// ---------------------------------------------------------------- Beat cues

fn is_sound_type(lt: LayerType) -> bool {
    matches!(lt, LayerType::Audio | LayerType::Video)
}

fn is_beat_cue(cue: &Cue) -> bool {
    MUSIC_CUE_KINDS.contains(&cue.kind)
}

/// Map source file times onto the scene clock for `layer`.
pub fn scene_times(layer: &Layer, scene_duration: f64, times: &[f64]) -> Vec<f64> {
    let Some(range) = media_playback_range(layer, scene_duration) else {
        return Vec::new();
    };
    let mut out: Vec<f64> = times
        .iter()
        .filter_map(|&t| {
            let scene_t = if range.remapped {
                media_scene_time(layer, t)?
            } else {
                range.start + (t - range.offset)
            };
            (scene_t >= range.start - 1e-6 && scene_t <= range.end + 1e-6)
                .then(|| round3(scene_t.clamp(0.0, scene_duration)))
        })
        .collect();
    out.sort_by(|a, b| a.total_cmp(b));
    out
}

fn piece_layers<'a>(scene: &'a Scene, layer: &'a Layer) -> Vec<&'a Layer> {
    let is_aux = |id: &str| {
        id.starts_with("sfx-")
            || id.starts_with("song-stutter-")
            || id.starts_with("song-reverse-")
            || id.starts_with("song-tapestop-")
            || id.starts_with("song-echo-")
    };
    let mut out = vec![layer];
    for other in &scene.layers {
        if other.id != layer.id
            && is_sound_type(other.layer_type)
            && other.src == layer.src
            && layer_enabled(other)
            && !is_aux(&other.id)
        {
            out.push(other);
        }
    }
    out
}

fn file_span(layer: &Layer, range: MediaPlaybackRange) -> (f64, f64) {
    if !range.remapped {
        (range.offset, range.offset + range.duration)
    } else {
        let first = media_sound_time(layer, range.start);
        let last = media_sound_time(layer, range.end);
        (first.min(last), first.max(last))
    }
}

/// Pick section-top accent onsets.
pub fn pick_accents(
    onsets: &[PlacedOnset],
    beats: &[PlacedBeat],
    cues: &[Cue],
) -> Vec<PlacedOnset> {
    if beats.len() < 2 || onsets.is_empty() {
        return Vec::new();
    }
    let mut heads: Vec<f64> = beats
        .iter()
        .filter(|b| b.downbeat)
        .map(|b| b.time)
        .collect();
    if heads.is_empty() {
        heads = beats
            .iter()
            .enumerate()
            .filter(|&(i, _)| i % 4 == 0)
            .map(|(_, b)| b.time)
            .collect();
    }
    let mut song_marks: Vec<f64> = cues
        .iter()
        .filter(|c| c.kind == CueKind::Marker && c.name.starts_with("song-"))
        .map(|c| c.time)
        .collect();
    song_marks.sort_by(|a, b| a.total_cmp(b));

    let edges: Vec<f64> = if !song_marks.is_empty() {
        song_marks
    } else {
        heads
            .iter()
            .enumerate()
            .filter(|&(i, _)| i % PHRASE_BARS == 0)
            .map(|(_, &t)| t)
            .skip(1)
            .collect()
    };

    let count_up_to =
        |list: &[f64], time: f64| list.iter().filter(|&&v| v <= time + EARLY_BAR).count();
    let mut sections: BTreeMap<usize, BTreeMap<usize, PlacedOnset>> = BTreeMap::new();
    for onset in onsets {
        let section = count_up_to(&edges, onset.time);
        let bar = count_up_to(&heads, onset.time);
        let bars = sections.entry(section).or_default();
        let w = onset.weight.unwrap_or(0.0);
        let replace = match bars.get(&bar) {
            None => true,
            Some(best) => {
                let bw = best.weight.unwrap_or(0.0);
                w > bw || ((w - bw).abs() < 1e-12 && onset.time < best.time)
            }
        };
        if replace {
            bars.insert(bar, onset.clone());
        }
    }

    let mut picked: Vec<PlacedOnset> = Vec::new();
    for (section, bars) in sections {
        let from = if section == 0 {
            f64::NEG_INFINITY
        } else {
            edges[section - 1]
        };
        let to = if section < edges.len() {
            edges[section]
        } else {
            f64::INFINITY
        };
        let bar_count = heads
            .iter()
            .filter(|&&t| t + EARLY_BAR >= from && t + EARLY_BAR < to)
            .count()
            .max(1);
        let keep = bars
            .len()
            .min((bar_count as f64 / BARS_PER_ACCENT).ceil() as usize);
        let mut ranked: Vec<PlacedOnset> = bars
            .into_values()
            .filter(|o| o.weight.unwrap_or(0.0) >= ACCENT_FLOOR)
            .collect();
        ranked.sort_by(|a, b| {
            b.weight
                .unwrap_or(0.0)
                .total_cmp(&a.weight.unwrap_or(0.0))
                .then_with(|| a.time.total_cmp(&b.time))
        });
        ranked.truncate(keep);
        for (idx, mut onset) in ranked.into_iter().enumerate() {
            onset.rank = Some((idx + 1) as u32);
            picked.push(onset);
        }
    }
    picked.sort_by(|a, b| a.time.total_cmp(&b.time));
    picked
}

fn animations_on_moved_cues(document: &Document, before: &[Cue]) -> Vec<MovedCueInfo> {
    let after: Vec<&Cue> = document
        .cues
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|c| is_beat_cue(c))
        .collect();
    let time_now: HashMap<&str, f64> = after.iter().map(|c| (c.name.as_str(), c.time)).collect();
    let kept = |cue: &Cue| {
        time_now
            .get(cue.name.as_str())
            .is_some_and(|&t| (t - cue.time).abs() <= SAME_TIME)
    };
    fn at_time<'a>(cues: &[&'a Cue], start: f64) -> Option<&'a Cue> {
        let here: Vec<&'a Cue> = cues
            .iter()
            .copied()
            .filter(|c| (c.time - start).abs() <= SAME_TIME)
            .collect();
        here.iter()
            .copied()
            .find(|c| c.kind == CueKind::Beat)
            .or_else(|| here.first().copied())
    }
    let before_refs: Vec<&Cue> = before.iter().collect();

    let mut found = Vec::new();
    let mut listed: HashSet<String> = HashSet::new();
    for scene in &document.scenes {
        let mut lists: Vec<&[kino_schema::Animation]> = vec![&scene.background_animations];
        for layer in &scene.layers {
            lists.push(&layer.animations);
        }
        for anims in lists {
            for entry in animation_tree_entries(anims, true, true).unwrap_or_default() {
                let id = entry.animation.id();
                if id.is_empty() || entry.parents.iter().any(|p| listed.contains(p)) {
                    continue;
                }
                let start = entry.animation.start();
                let Some(cue) = at_time(&before_refs, start) else {
                    continue;
                };
                if kept(cue) {
                    continue;
                }
                let now = at_time(&after, start).map(|c| c.name.clone());
                let (moved, gone) = match time_now.get(cue.name.as_str()) {
                    Some(&t) => (Some(round3(t - cue.time)), None),
                    None => (None, Some(true)),
                };
                found.push(MovedCueInfo {
                    animation: id.to_string(),
                    cue: cue.name.clone(),
                    at: round3(start),
                    moved,
                    gone,
                    now,
                });
                listed.insert(id.to_string());
            }
        }
    }
    found
}

/// Apply `detect_beats` to `document` in place.
pub fn apply_detect_beats(
    document: &mut Document,
    op: &DetectBeatsOp,
) -> Result<DetectBeatsReceipt, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == op.scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {} was not found.", op.scene_id)))?;
    let scene = &document.scenes[scene_idx];
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == op.layer_id)
        .ok_or_else(|| {
            AudioPlanError::Plan(format!(
                "detect_beats: layer {} was not found.",
                op.layer_id
            ))
        })?
        .clone();
    if !is_sound_type(layer.layer_type) || layer.src.is_empty() {
        return Err(AudioPlanError::Plan(format!(
            "detect_beats: \"{}\" is a {} layer; give an audio or video layer with sound.",
            layer.name,
            layer.layer_type.as_str()
        )));
    }

    let analysis = &op.analysis;
    let hits = match op.part {
        None => &analysis.onsets,
        Some(part) if op.part_onsets.is_empty() => {
            return Err(AudioPlanError::Plan(format!(
                "detect_beats: \"{}\" has no {} to hear; leave part out for the whole song's hits.",
                layer.name,
                match part {
                    SongPart::Other => "other instruments",
                    part => part.name(),
                }
            )));
        }
        Some(_) => &op.part_onsets,
    };
    let weighted = hits.iter().any(|o| o.weight.is_some());
    let grid = if weighted {
        bar_grid(analysis, &[])
    } else {
        None
    };
    let head_index = grid.and_then(|g| {
        analysis
            .beats
            .iter()
            .position(|&b| (b - g.downbeat).abs() < 1e-9)
    });

    let pieces = piece_layers(scene, &layer);
    let through = |time: f64| -> Vec<f64> {
        pieces
            .iter()
            .flat_map(|piece| scene_times(piece, scene.duration, &[time]))
            .collect()
    };

    let mut beats: Vec<PlacedBeat> = analysis
        .beats
        .iter()
        .enumerate()
        .flat_map(|(idx, &t)| {
            let is_down =
                head_index.is_some_and(|h| (idx as isize - h as isize).rem_euclid(4) == 0);
            through(t).into_iter().map(move |placed| PlacedBeat {
                time: placed,
                downbeat: is_down,
            })
        })
        .collect();
    beats.sort_by(|a, b| a.time.total_cmp(&b.time));

    let existing_cues = document.cues.as_deref().unwrap_or(&[]);
    let others = existing_cues.iter().filter(|c| !is_beat_cue(c)).count();
    let mut onsets: Vec<PlacedOnset> = Vec::new();
    let mut accents: Vec<PlacedOnset> = Vec::new();

    if op.onsets != Some(false) {
        let mut placed: Vec<PlacedOnset> = hits
            .iter()
            .flat_map(|onset| {
                through(onset.time)
                    .into_iter()
                    .map(move |time| PlacedOnset {
                        time,
                        strength: onset.strength,
                        weight: if weighted {
                            Some(onset.weight.unwrap_or(0.0))
                        } else {
                            None
                        },
                        band: if weighted {
                            Some(onset.band.unwrap_or(CueBand::Mid))
                        } else {
                            None
                        },
                        rank: None,
                    })
            })
            .collect();
        if weighted {
            let max_accents = MAX_CUES.saturating_sub(others + beats.len());
            accents = pick_accents(&placed, &beats, existing_cues);
            accents.truncate(max_accents);
        }
        let room =
            MAX_ONSET_CUES.min(MAX_CUES.saturating_sub(others + beats.len() + accents.len()));
        placed.sort_by(|a, b| b.strength.total_cmp(&a.strength));
        placed.truncate(room);
        placed.sort_by(|a, b| a.time.total_cmp(&b.time));
        onsets = placed;
    }

    if others + beats.len() > MAX_CUES {
        return Err(AudioPlanError::Plan(format!(
            "detect_beats: the document can hold {MAX_CUES} cues and already has {others}."
        )));
    }

    let mut new_cues: Vec<Cue> = Vec::with_capacity(beats.len() + onsets.len() + accents.len());
    for (i, beat) in beats.iter().enumerate() {
        let mut c = make_cue(format!("beat-{}", i + 1), beat.time, CueKind::Beat);
        if beat.downbeat {
            c.downbeat = Some(true);
        }
        new_cues.push(c);
    }
    for (i, onset) in onsets.iter().enumerate() {
        let mut c = make_cue(format!("onset-{}", i + 1), onset.time, CueKind::Onset);
        if weighted {
            c.weight = onset.weight;
            c.band = onset.band;
        }
        new_cues.push(c);
    }
    for (i, accent) in accents.iter().enumerate() {
        let mut c = make_cue(format!("accent-{}", i + 1), accent.time, CueKind::Accent);
        c.weight = accent.weight;
        c.band = accent.band;
        c.rank = accent.rank;
        new_cues.push(c);
    }

    let before: Vec<Cue> = existing_cues
        .iter()
        .filter(|c| is_beat_cue(c))
        .cloned()
        .collect();
    let updated = with_cues(
        document.cues.as_deref(),
        new_cues,
        &RemoveCuesFilter {
            kinds: MUSIC_CUE_KINDS.to_vec(),
            prefix: None,
            names: Vec::new(),
        },
    );
    document.cues = if updated.is_empty() {
        None
    } else {
        Some(updated)
    };
    let cues_moved = animations_on_moved_cues(document, &before);

    let ramps_tempo = animates_speed(&layer);
    let speed = constant_speed(&layer);
    let bpm = analysis.bpm.map(|b| {
        if (speed - 1.0).abs() < 1e-12 {
            b
        } else {
            round3(b * speed)
        }
    });
    let steady = !ramps_tempo
        && bpm.is_some_and(|b| (30.0..=300.0).contains(&b))
        && analysis.confidence >= CONFIDENT
        && beats.len() >= 2;
    let set_rhythm = op.rhythm != Some(false) && steady;
    if set_rhythm {
        document.rhythm = Some(Rhythm {
            bpm: bpm.unwrap(),
            offset: beats[0].time,
        });
    }

    let mut notes = Vec::new();
    if let Some(n) = &analysis.note {
        notes.push(n.clone());
    }
    if ramps_tempo && op.rhythm != Some(false) {
        notes.push(format!(
            "\"{}\" has a Speed animation, so its tempo changes and no rhythm was set",
            layer.name
        ));
    }

    Ok(DetectBeatsReceipt {
        layer: layer.name,
        part: op.part,
        bpm: if ramps_tempo { analysis.bpm } else { bpm },
        confidence: analysis.confidence,
        beats: beats.len(),
        onsets: onsets.len(),
        accents: (weighted && op.onsets != Some(false))
            .then(|| format!("{} (top per section)", accents.len())),
        first_beat: beats.first().map(|b| b.time),
        last_beat: beats.last().map(|b| b.time),
        rhythm: if set_rhythm {
            document.rhythm.clone()
        } else {
            None
        },
        note: (!notes.is_empty()).then(|| notes.join("; ")),
        cues_moved: (!cues_moved.is_empty()).then(|| {
            cues_moved
                .iter()
                .take(MAX_MOVED_REPORTED)
                .cloned()
                .collect()
        }),
        cues_moved_more: cues_moved
            .len()
            .checked_sub(MAX_MOVED_REPORTED)
            .filter(|&n| n > 0),
    })
}

/// Shift beat/onset/accent cues and `document.rhythm` after a scene retime.
pub fn move_beat_cues(
    document: &mut Document,
    scene_id: &str,
    starts_before: &HashMap<String, f64>,
    length_before: f64,
    animations_before: Option<&HashMap<String, Vec<kino_schema::Animation>>>,
) -> Option<String> {
    let found: Vec<Cue> = document
        .cues
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|c| is_beat_cue(c))
        .cloned()
        .collect();
    if found.is_empty() {
        return None;
    }
    let scene_idx = document.scenes.iter().position(|s| s.id == scene_id)?;
    let within = |time: f64, range: Option<MediaPlaybackRange>| {
        range.is_some_and(|r| time >= r.start - SAME_TIME && time <= r.end + SAME_TIME)
    };
    let layer_before = |layer: &Layer| -> Layer {
        let mut copy = layer.clone();
        if let Some(&s) = starts_before.get(&layer.id) {
            copy.media_start = s;
        }
        if let Some(anims) = animations_before.and_then(|m| m.get(&layer.id)) {
            copy.animations = anims.clone();
        }
        copy
    };

    let scene = &document.scenes[scene_idx];
    let changed_ids: HashSet<String> = scene
        .layers
        .iter()
        .filter(|layer| {
            if !is_sound_type(layer.layer_type)
                || layer.src.is_empty()
                || !starts_before.contains_key(&layer.id)
            {
                return false;
            }
            let lb = layer_before(layer);
            let before = media_playback_range(&lb, length_before);
            let after = media_playback_range(layer, scene.duration);
            (layer.media_start - starts_before[&layer.id]).abs() > 1e-12
                || before.map(|r| r.start) != after.map(|r| r.start)
                || before.map(|r| r.end) != after.map(|r| r.end)
                || (animations_before.is_some_and(|m| m.contains_key(&layer.id))
                    && (is_remapped(layer) || is_remapped(&lb)))
        })
        .map(|l| l.id.clone())
        .collect();
    if changed_ids.is_empty() {
        return None;
    }

    let mut sources: Vec<(usize, Layer)> = Vec::new();
    for (s_idx, s) in document.scenes.iter().enumerate() {
        for layer in &s.layers {
            if !is_sound_type(layer.layer_type) || layer.src.is_empty() {
                continue;
            }
            let range = if s_idx == scene_idx {
                media_playback_range(&layer_before(layer), length_before)
            } else {
                media_playback_range(layer, s.duration)
            };
            if found.iter().all(|c| within(c.time, range)) {
                sources.push((s_idx, layer.clone()));
            }
        }
    }
    let sound = sources
        .iter()
        .find(|(s_idx, l)| *s_idx == scene_idx && changed_ids.contains(&l.id))
        .map(|(_, l)| l.clone())?;

    let shift = round3(sound.media_start - starts_before.get(&sound.id).copied().unwrap_or(0.0));
    let moved = format!(
        "\"{}\" moved {}{} s",
        sound.name,
        if shift > 0.0 { "+" } else { "" },
        shift
    );
    if sources.len() > 1 {
        if shift == 0.0 {
            return None;
        }
        let names: Vec<String> = sources
            .iter()
            .map(|(_, l)| format!("\"{}\"", l.name))
            .collect();
        return Some(format!(
            "retime: {moved}, but the beat and onset cues could be from any of {}, so they stayed: run detect_beats again on the sound they are from",
            names.join(", ")
        ));
    }

    let scene_dur = document.scenes[scene_idx].duration;
    let sound_before = layer_before(&sound);
    let range = media_playback_range(&sound, scene_dur);
    let before_range = media_playback_range(&sound_before, length_before);
    let remapped = is_remapped(&sound) || is_remapped(&sound_before);
    let move_time = |time: f64| -> f64 {
        if remapped {
            media_scene_time(&sound, media_sound_time(&sound_before, time)).unwrap_or(f64::NAN)
        } else {
            time + shift
        }
    };
    let rhythm_moves = document.rhythm.as_ref().is_some_and(|r| {
        found
            .iter()
            .any(|c| c.kind == CueKind::Beat && (c.time - r.offset).abs() <= 0.002)
    });

    let mut left = 0usize;
    let mut cues = Vec::new();
    for cue in document.cues.take().unwrap_or_default() {
        if is_beat_cue(&cue) {
            let t = round3(move_time(cue.time));
            if t.is_finite() && within(t, range) {
                let mut next = cue;
                next.time = t;
                cues.push(next);
            } else {
                left += 1;
            }
        } else {
            cues.push(cue);
        }
    }
    cues.sort_by(|a, b| a.time.total_cmp(&b.time));
    document.cues = if cues.is_empty() { None } else { Some(cues) };

    if rhythm_moves && let Some(rhythm) = &mut document.rhythm {
        let at = round3(move_time(rhythm.offset));
        if at.is_finite() {
            rhythm.offset = at.max(0.0);
        }
    }

    let plays_now = range.map(|r| file_span(&sound, r));
    let played_before = before_range.map(|r| file_span(&sound_before, r));
    let plays_more = match (plays_now, played_before) {
        (Some((nf, nt)), None) => nt > nf,
        (Some((nf, nt)), Some((bf, bt))) => nf < bf - 0.002 || nt > bt + 0.002,
        _ => false,
    };

    let mut parts = Vec::new();
    if remapped {
        parts.push(format!(
            "\"{}\" plays at a speed (mediaSpeed or a Speed animation), so its beat and onset cues{} moved to where the same moments of its file play now",
            sound.name,
            if rhythm_moves { " and the rhythm" } else { "" }
        ));
    } else if shift != 0.0 {
        parts.push(format!(
            "{moved}, and its beat and onset cues{} with it",
            if rhythm_moves { " and the rhythm" } else { "" }
        ));
    }
    if left > 0 {
        parts.push(format!(
            "removed {left} beat/onset {} that \"{}\" no longer plays",
            if left == 1 { "cue" } else { "cues" },
            sound.name
        ));
    }
    if plays_more {
        parts.push(format!(
            "\"{}\" now plays more of its file: run detect_beats again for the beats there",
            sound.name
        ));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("retime: {}", parts.join("; ")))
    }
}
