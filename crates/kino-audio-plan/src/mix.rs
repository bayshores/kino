//! Voice and music LUFS leveling, mix readouts, and audio ducking envelopes.
//!
//! Audio ducking activity envelopes are ported from ArtCraft FilmCraft
//! (`filmcraft/crates/audio-dsp/src/ducking.rs`: `activity`), <https://github.com/storytold>,
//! MIT OR Apache-2.0, Copyright (c) the ArtCraft authors (`assets/licenses/artcraft-LICENSE-MIT.txt`).

use std::collections::{HashMap, HashSet};

use kino_anim::{
    MediaPlaybackRange, animates_volume, effective_media_duration, media_playback_range, volume_at,
};
use kino_schema::{Animation, Cue, Document, Layer, LayerType, Scene};
use serde::{Deserialize, Serialize};

use crate::AudioPlanError;
use crate::common::{
    anim_from_volume, anim_to_volume, audible_ranges, churn_run, db_from_volume, fit_music_head,
    layer_enabled, make_volume_anim, median_f64, power_sum, round1, round2, round3, signed_str,
    volume_from_db,
};
use crate::speech::{TimeSpan, Transcript, is_sound_tag, plain_word, speech_words};

// ---------------------------------------------------------------- mixLevels.js constants

pub const VOICE_TARGET_LUFS: f64 = -16.0;
pub const MAX_LEVEL_DB: f64 = 12.0;
pub const BED_VOLUME: f64 = 0.5;
pub const VOICE_OVER_MUSIC: f64 = 9.0;
pub const VOICE_OVER_BED: f64 = 6.0;
const SILENCE_LUFS: f64 = -70.0;
pub const GAIN_STAGE_MAX_DB: f64 = 36.0;
pub const LINE_OVER_BED: f64 = VOICE_OVER_BED;
const LINE_DIP_FLOOR_DB: f64 = -20.0;
pub const MIX_HOLD_LU: f64 = 1.5;
const WAY_DIP_FLOOR_DB: f64 = -20.0;
pub const LIFT_CEILING: f64 = -10.0;
pub const LINE_EVEN_LU: f64 = 3.0;
pub const EVEN_RAMP: f64 = 0.04;
const MAX_EVEN_DB: f64 = 9.0;
pub const LINE_SPREAD_DB: f64 = 6.0;
const BED_STEP: f64 = 0.1;
pub const LINE_PAUSE: f64 = 0.6;

// ---------------------------------------------------------------- mixReadout.js constants

pub const CUE_SIDE: f64 = 1.0;
pub const MOMENTARY_WINDOW: f64 = 0.4;
pub const LINE_REACH: f64 = 2.0;
pub const HARD_STOP: f64 = 0.1;
pub const QUIET_SHARE: f64 = 0.4;
pub const CUES_READ: usize = 4;
const HEARD_DBFS: f64 = -60.0;
const MIX_WINDOW_STEP: f64 = 0.1;
const MIX_SILENT: f64 = 0.02;
const MIX_STEP: f64 = 0.01;
const MIX_FINE: f64 = 0.001;

// ---------------------------------------------------------------- audioDucking.js constants

pub const DUCK_NAME_DOWN: &str = "Duck down";
pub const DUCK_NAME_UP: &str = "Duck up";
pub const FIT_NAME_IN: &str = "Fit in";
pub const FIT_NAME_OUT: &str = "Fit out";
const MAX_FADE_SECONDS: f64 = 10.0;
pub const JOIN_MAX_GAP: f64 = 3.0;
pub const LONG_DIP: f64 = 2.0;
pub const LONG_DIP_DB: f64 = -8.0;
pub const DIP_FLOOR: f64 = 0.1;
pub const SPEECH_GAP: f64 = 1.2;
pub const RAMP_MIN: f64 = 0.3;
const RISE_WINDOW: f64 = 0.4;
pub const MIN_UP: f64 = RAMP_MIN;
pub const DUCK_FADE_DOWN: f64 = 0.15;
pub const DUCK_FADE_UP: f64 = 0.8;
const SHORTEST_ANIM: f64 = 0.001;
const MAX_REPORTED_DIPS: usize = 20;
const SUMMARY_DIPS: usize = 4;
const SUMMARY_NAMES: usize = 3;
pub const LOUD_LUFS: f64 = -44.0;
const LOUD_GAP: f64 = 0.25;
const LOUD_SHORTEST: f64 = 0.1;
const LOUD_WINDOW_HALF: f64 = 0.2;

// ---------------------------------------------------------------- Data structures

/// Momentary loudness curve (`<file>.lufs`: 400 ms ebur128 window sampled every `step` seconds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoudnessCurve {
    pub step: f64,
    pub momentary: Vec<Option<f64>>,
}

/// Measured levels (LUFS as heard) for `line_over_music` and `line_ways`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineOverMusicInput {
    pub line: f64,
    pub around: Option<f64>,
    pub under: f64,
    #[serde(default)]
    pub ceiling: Option<f64>,
}

/// Result of `line_over_music`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineOverMusicResult {
    pub target: f64,
    pub gain: f64,
    pub heard: f64,
    pub dip_db: f64,
    pub total: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_db: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineWayLift {
    pub reach: f64,
    pub db: f64,
    pub over: f64,
    pub headroom: Option<f64>,
    pub factor: f64,
    pub short: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineWayDip {
    pub reach: f64,
    pub db: f64,
    pub over: f64,
    pub headroom: Option<f64>,
    pub dip_db: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineWayGain {
    pub reach: f64,
    pub db: f64,
    pub over: f64,
    pub headroom: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineWayOut {
    pub reach: f64,
}

/// Result of `line_ways`: lift, dip, gain stage, and music-out options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineWaysResult {
    pub lift: LineWayLift,
    pub dip: Option<LineWayDip>,
    pub gain: Option<LineWayGain>,
    pub out: LineWayOut,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineEveningPlace {
    pub start: f64,
    pub end: f64,
    pub lufs: f64,
    pub db: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineEveningResult {
    pub median: f64,
    pub spread: f64,
    pub places: Vec<LineEveningPlace>,
    pub shift: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceLevelingSegment {
    pub from: f64,
    pub to: f64,
    pub gain: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceLevelingResult {
    pub gain: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<VoiceLevelingSegment>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeardWord {
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub lufs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceLine {
    pub words: Vec<(String, f64, f64)>,
    pub start: f64,
    pub end: f64,
    pub lufs: f64,
    pub heard: Vec<HeardWord>,
}

/// Bed layer descriptor for `bed_loudness`.
pub struct BedSpec<'a> {
    pub curve: &'a LoudnessCurve,
    pub layer: &'a Layer,
    pub range: MediaPlaybackRange,
}

/// One 0.1 s mix loudness/peak window (`mixReadout.js`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MixWindow {
    pub t: f64,
    #[serde(default)]
    pub m: Option<f64>,
    #[serde(default = "neg_inf")]
    pub peak: f64,
}

fn neg_inf() -> f64 {
    f64::NEG_INFINITY
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedLineSpan {
    pub name: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CueRiseLine {
    pub name: String,
    pub start: f64,
    pub end: f64,
    pub lufs: f64,
    pub over: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CueRisePeak {
    pub end: f64,
    pub lufs: f64,
    pub over: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongDipInfo {
    pub from: f64,
    pub to: f64,
    pub low: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<NamedLineSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub song: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CueRiseResult {
    pub at: f64,
    pub kind: String,
    pub before: Option<f64>,
    pub after: Option<f64>,
    pub rise: Option<f64>,
    pub line: Option<CueRiseLine>,
    pub peak: Option<CueRisePeak>,
    pub dips: Vec<SongDipInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VolumeFall {
    pub from: f64,
    pub to: f64,
    pub top: f64,
    pub bottom: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BarLineMark {
    pub at: f64,
    pub kind: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongEndingGrid {
    #[serde(default)]
    pub onsets: Vec<f64>,
    #[serde(default)]
    pub beats: Vec<f64>,
    #[serde(default)]
    pub bars: Vec<BarLineMark>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongEndingReadout {
    pub kind: String,
    pub at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onset: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nearest: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crosses: Option<Vec<BarLineMark>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bars_from: Option<String>,
    pub sound_end: Option<f64>,
    pub after: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietShareResult {
    pub heard: f64,
    pub quiet: f64,
    pub share: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongPresenceResult {
    pub runtime: f64,
    pub out: f64,
    pub quiet: f64,
    pub out_share: f64,
    pub quiet_share: f64,
    pub others: Vec<String>,
}

/// Ramps stored on an earlier dip.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DipRamps {
    pub fade: f64,
    pub fade_up: f64,
}

/// Existing dip read back from a layer's `Duck down` / `Duck up` animations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlierDip {
    pub start: f64,
    pub end: f64,
    pub earlier: f64,
    pub ramps: DipRamps,
}

/// Input span for `duck_stretches`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuckSpanInput {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub voice: Option<f64>,
    #[serde(default)]
    pub unlined: Option<f64>,
    #[serde(default)]
    pub earlier: Option<f64>,
    #[serde(default)]
    pub ramps: Option<DipRamps>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Merged/broken ducking stretch returned by `duck_stretches`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuckStretch {
    pub start: f64,
    pub end: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlined: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ramps: Option<DipRamps>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_by: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down_from: Option<f64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub chained: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<f64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub only_earlier: bool,
}

/// Operation parameters for `duck_audio` (`engine/audioDucking.js applyDuckAudio`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuckAudioOp {
    pub scene_id: String,
    pub layer_id: String,
    pub under: Vec<String>,
    #[serde(default)]
    pub to: Option<f64>,
    #[serde(default)]
    pub fade: Option<f64>,
    #[serde(default)]
    pub fade_up: Option<f64>,
    #[serde(default)]
    pub replace: bool,
    #[serde(default)]
    pub own_line: bool,
    #[serde(default)]
    pub payoff_stop: bool,
    #[serde(default)]
    pub join: Option<f64>,
    #[serde(default)]
    pub speech: HashMap<String, Transcript>,
    #[serde(default)]
    pub levels: HashMap<String, LoudnessCurve>,
}

/// Receipt returned by `apply_duck_audio`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuckAudioReceipt {
    pub layer: String,
    pub to: f64,
    pub dips: usize,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pieces: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub times: Option<Vec<[f64; 2]>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loud: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deeper: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payoff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_lines: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ways: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined: Option<String>,
}

// ---------------------------------------------------------------- mixLevels.js functions

/// Whether the export levels `layer`'s spoken words (`leveledVoice`).
pub fn leveled_voice(layer: &Layer) -> bool {
    layer.volume >= BED_VOLUME
        || (layer.voice_level.is_some_and(f64::is_finite)
            && layer
                .animations
                .iter()
                .any(|a| a.name() == "Line up" || a.name() == "Line down"))
}

/// Energy mean in LUFS of readings above silence (-70 LUFS), or `None` (`energyMean`).
pub fn energy_mean(values: &[f64]) -> Option<f64> {
    let mut sum = 0.0;
    let mut count = 0usize;
    for &v in values {
        if v.is_finite() && v > SILENCE_LUFS {
            sum += 10f64.powf(v / 10.0);
            count += 1;
        }
    }
    if count == 0 {
        None
    } else {
        Some(10.0 * (sum / count as f64).log10())
    }
}

/// Extract momentary curve values falling in `spans` (file seconds) (`curveValues`).
pub fn curve_values(curve: &LoudnessCurve, spans: &[TimeSpan]) -> Vec<f64> {
    if curve.step.is_nan() || curve.step <= 0.0 || curve.momentary.is_empty() {
        return Vec::new();
    }
    let len = curve.momentary.len();
    let mut values = Vec::new();
    for span in spans {
        let first = (span.start / curve.step).floor().max(0.0) as usize;
        let last_f = (span.end / curve.step).ceil() - 1.0;
        if last_f < 0.0 || first >= len {
            continue;
        }
        let last = (last_f as usize).min(len - 1);
        for v in curve.momentary[first..=last].iter().flatten() {
            values.push(*v);
        }
    }
    values
}

/// Energy-mean loudness (LUFS) of a file over `spans` (file seconds), or `None`.
pub fn loudness_over(curve: &LoudnessCurve, spans: &[TimeSpan]) -> Option<f64> {
    energy_mean(&curve_values(curve, spans))
}

/// Gain (dB) bringing `lufs` to `target`, clamped to `[-max_db, max_db]` (`levelGain`).
pub fn level_gain(lufs: f64, target: f64, max_db: f64) -> Option<f64> {
    if !lufs.is_finite() {
        return None;
    }
    Some(round1((target - lufs).clamp(-max_db, max_db)))
}

/// Maximum export lift (dB) for `layer`: `MAX_LEVEL_DB` or `layer.voice_lift` (`liftCap`).
pub fn lift_cap(layer: &Layer) -> f64 {
    MAX_LEVEL_DB.max(layer.voice_lift.filter(|v| v.is_finite()).unwrap_or(0.0))
}

/// Energy mean of the quietest tenth of curve readings over `spans` (`noiseUnder`).
pub fn noise_under(curve: &LoudnessCurve, spans: &[TimeSpan]) -> Option<f64> {
    let mut heard: Vec<f64> = curve_values(curve, spans)
        .into_iter()
        .filter(|&v| v.is_finite() && v > SILENCE_LUFS)
        .collect();
    if heard.is_empty() {
        return None;
    }
    heard.sort_by(|a, b| a.total_cmp(b));
    let take = (heard.len() / 10).max(1);
    energy_mean(&heard[..take]).map(round1)
}

/// Compute target level, gain, dip, and resulting mix total for a kept line over music (`lineOverMusic`).
pub fn line_over_music(
    input: LineOverMusicInput,
    drop_db: Option<f64>,
    dropout: bool,
) -> Option<LineOverMusicResult> {
    let around = input.around?;
    if !input.line.is_finite() || !around.is_finite() || !input.under.is_finite() {
        return None;
    }
    let target = VOICE_TARGET_LUFS.max(if dropout {
        around
    } else {
        around - 10.0 * (1.0 + 10f64.powf(-LINE_OVER_BED / 10.0)).log10()
    });
    let gain = round1((target - input.line).clamp(-MAX_LEVEL_DB, MAX_LEVEL_DB));
    let heard = input.line + gain;
    let dip_db = if dropout {
        f64::NEG_INFINITY
    } else if let Some(d) = drop_db.filter(|v| v.is_finite()) {
        d.min(0.0)
    } else {
        (heard - LINE_OVER_BED - input.under).clamp(LINE_DIP_FLOOR_DB, 0.0)
    };
    let total = power_sum(&[heard, input.under + dip_db]);
    let short_val = if target > VOICE_TARGET_LUFS {
        round1(target - heard)
    } else {
        0.0
    };
    let (short, hold_db) = if short_val > 0.05 {
        let room = 10f64.powf((around - MIX_HOLD_LU) / 10.0) - 10f64.powf(heard / 10.0);
        let hold = if !dropout && room > 0.0 {
            Some(round1((10.0 * room.log10() - input.under).min(0.0)))
        } else {
            None
        };
        (Some(short_val), hold)
    } else {
        (None, None)
    };

    Some(LineOverMusicResult {
        target: round1(target),
        gain,
        heard: round1(heard),
        dip_db: if dip_db.is_finite() {
            round1(dip_db)
        } else {
            dip_db
        },
        total: round1(total),
        short,
        hold_db,
    })
}

/// Evaluate all four ways a line can be heard over a song: lift, dip, gain stage, music-out (`lineWays`).
pub fn line_ways(input: LineOverMusicInput) -> Option<LineWaysResult> {
    if !input.line.is_finite() || !input.under.is_finite() {
        return None;
    }
    let ceiling = input
        .ceiling
        .filter(|v| v.is_finite())
        .map(|v| v.max(LIFT_CEILING));
    let roof = |bed: f64| -> f64 {
        match ceiling {
            Some(c) => {
                if c > bed + 0.01 {
                    10.0 * (10f64.powf(c / 10.0) - 10f64.powf(bed / 10.0)).log10()
                } else {
                    f64::NEG_INFINITY
                }
            }
            None => f64::INFINITY,
        }
    };
    let eval_at = |dip_db: f64| -> (f64, f64, f64, Option<f64>) {
        let bed = input.under + dip_db;
        let want = VOICE_TARGET_LUFS.max(bed + VOICE_OVER_BED);
        let reach = want
            .min(input.line + MAX_LEVEL_DB)
            .min(roof(bed).max(input.line.min(want)));
        let total = 10.0 * (10f64.powf(reach / 10.0) + 10f64.powf(bed / 10.0)).log10();
        let headroom = ceiling.map(|c| round1(c - total));
        (
            round1(reach),
            round1(reach - input.line),
            round1(reach - bed),
            headroom,
        )
    };

    let (l_reach, l_db, l_over, l_headroom) = eval_at(0.0);
    let short = round1((VOICE_OVER_BED - l_over).max(0.0));
    let mut dip = None;
    if short > 0.05 {
        let mut dip_db = -0.5;
        while dip_db >= WAY_DIP_FLOOR_DB - 1e-9 {
            let (r, db, over, hr) = eval_at(dip_db);
            if over >= VOICE_OVER_BED - 0.05 {
                dip = Some(LineWayDip {
                    reach: r,
                    db,
                    over,
                    headroom: hr,
                    dip_db: round1(dip_db),
                });
                break;
            }
            dip_db -= 0.5;
        }
    }

    let alone = input
        .around
        .filter(|v| v.is_finite())
        .map(|a| VOICE_TARGET_LUFS.max(a))
        .unwrap_or_else(|| VOICE_TARGET_LUFS.max(input.under));

    let gain = if short > 0.05 {
        let reach = VOICE_TARGET_LUFS
            .max(input.under + VOICE_OVER_BED)
            .min(input.line + GAIN_STAGE_MAX_DB);
        let total = 10.0 * (10f64.powf(reach / 10.0) + 10f64.powf(input.under / 10.0)).log10();
        Some(LineWayGain {
            reach: round1(reach),
            db: round1(reach - input.line),
            over: round1(reach - input.under),
            headroom: ceiling.map(|c| round1(c - total)),
        })
    } else {
        None
    };

    Some(LineWaysResult {
        lift: LineWayLift {
            reach: l_reach,
            db: l_db,
            over: l_over,
            headroom: l_headroom,
            factor: round2(volume_from_db(l_db)),
            short,
        },
        dip,
        gain,
        out: LineWayOut {
            reach: round1(alone.min(input.line + MAX_LEVEL_DB)),
        },
    })
}

/// Even out loud and quiet words inside one kept line toward its median word (`lineEvening`).
pub fn line_evening(
    curve: &LoudnessCurve,
    words: &[TimeSpan],
    band: f64,
) -> Option<LineEveningResult> {
    if curve.step.is_nan() || curve.step <= 0.0 {
        return None;
    }
    let word_lufs = |word: TimeSpan| -> Option<f64> {
        let inner = TimeSpan {
            start: word.start + 0.2,
            end: word.end - 0.2,
        };
        if inner.end - inner.start >= curve.step {
            return loudness_over(curve, &[inner]);
        }
        let idx = ((word.start + word.end) / 2.0 / curve.step).round();
        if idx >= 0.0
            && let Some(Some(val)) = curve.momentary.get(idx as usize)
            && val.is_finite()
            && *val > SILENCE_LUFS
        {
            return Some(*val);
        }
        loudness_over(curve, &[word])
    };

    let measured: Vec<(TimeSpan, f64)> = words
        .iter()
        .filter_map(|&w| word_lufs(w).map(|l| (w, l)))
        .collect();
    if measured.len() < 3 {
        return None;
    }
    let lufs_list: Vec<f64> = measured.iter().map(|&(_, l)| l).collect();
    let median = median_f64(&lufs_list);
    let gain_for = |lufs: f64| -> f64 {
        let off = lufs - median;
        if off.abs() <= band {
            0.0
        } else {
            let sign = if off > 0.0 { 1.0 } else { -1.0 };
            round1((sign * band - off).clamp(-MAX_EVEN_DB, MAX_EVEN_DB))
        }
    };

    let mut places: Vec<LineEveningPlace> = Vec::new();
    for &(word, lufs) in &measured {
        let db = gain_for(lufs);
        if db == 0.0 {
            continue;
        }
        if let Some(last) = places.last_mut()
            && last.db.signum() == db.signum()
            && word.start - last.end < 2.0 * EVEN_RAMP
        {
            last.end = word.end;
            if let Some(new_lufs) = word_lufs(TimeSpan {
                start: last.start,
                end: last.end,
            }) {
                last.lufs = new_lufs;
                let next_db = gain_for(new_lufs);
                if next_db != 0.0 {
                    last.db = next_db;
                }
            }
            continue;
        }
        places.push(LineEveningPlace {
            start: word.start,
            end: word.end,
            lufs,
            db,
        });
    }
    for p in &mut places {
        p.lufs = round1(p.lufs);
    }

    let place_of = |w: TimeSpan| -> f64 {
        places
            .iter()
            .find(|p| w.start >= p.start - 1e-6 && w.end <= p.end + 1e-6)
            .map(|p| p.db)
            .unwrap_or(0.0)
    };
    let energy_after: f64 = measured
        .iter()
        .map(|&(w, l)| (w.end - w.start) * 10f64.powf((l + place_of(w)) / 10.0))
        .sum();
    let energy_before: f64 = measured
        .iter()
        .map(|&(w, l)| (w.end - w.start) * 10f64.powf(l / 10.0))
        .sum();
    let min_l = lufs_list.iter().copied().fold(f64::INFINITY, f64::min);
    let max_l = lufs_list.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let shift = if energy_before > 0.0 && energy_after > 0.0 {
        round1(10.0 * (energy_after / energy_before).log10())
    } else {
        0.0
    };

    Some(LineEveningResult {
        median: round1(median),
        spread: round1(max_l - min_l),
        places,
        shift,
    })
}

/// Format `line_ways` into the concise receipt string (`waysText`).
pub fn ways_text(ways: &LineWaysResult, level: f64) -> String {
    let room = |headroom: Option<f64>| -> String {
        match headroom {
            None => String::new(),
            Some(h) if h >= 0.0 => format!(", {h} dB under the song's loudest moment"),
            Some(h) => format!(", {} dB over the song's loudest moment", -h),
        }
    };
    let factor =
        |db: f64| -> String { format!("x{} ({} dB)", round2(volume_from_db(db)), signed_str(db)) };
    let part1 = format!(
        "song untouched, line {}: {} LU over it{}{}",
        factor(ways.lift.db),
        signed_str(ways.lift.over),
        if ways.lift.short > 0.0 {
            format!(" ({} LU short of +{VOICE_OVER_BED})", ways.lift.short)
        } else {
            String::new()
        },
        room(ways.lift.headroom)
    );
    let part2 = match &ways.dip {
        Some(dip) => format!(
            "dip {} ({} dB), line {}: {} LU{}",
            round3(level * volume_from_db(dip.dip_db)),
            dip.dip_db,
            factor(dip.db),
            signed_str(dip.over),
            room(dip.headroom)
        ),
        None => {
            if ways.lift.short > 0.0 {
                format!("no dip down to {WAY_DIP_FLOOR_DB} dB reaches +{VOICE_OVER_BED} LU")
            } else {
                "no dip needed".to_string()
            }
        }
    };
    let part3 = format!("music out: the line alone at {} LUFS", ways.out.reach);
    format!("{part1} · {part2} · {part3}")
}

/// Loudest momentary LUFS heard from `layer` over `range` (`loudestHeard`).
pub fn loudest_heard(
    curve: &LoudnessCurve,
    layer: &Layer,
    range: MediaPlaybackRange,
) -> Option<f64> {
    if curve.step.is_nan() || curve.step <= 0.0 || curve.momentary.is_empty() {
        return None;
    }
    let mut loudest: Option<f64> = None;
    let mut time = range.start;
    while time < range.end {
        let idx = ((range.offset + (time - range.start)) / curve.step).floor();
        if idx >= 0.0
            && let Some(Some(val)) = curve.momentary.get(idx as usize)
            && val.is_finite()
            && *val > SILENCE_LUFS
        {
            let heard = *val + db_from_volume(volume_at(layer, time + curve.step / 2.0));
            if loudest.is_none_or(|cur| heard > cur) {
                loudest = Some(heard);
            }
        }
        time += curve.step;
    }
    loudest.map(round1)
}

/// Compute single-gain or per-line voice leveling plan (`voiceLeveling`).
pub fn voice_leveling(
    curve: &LoudnessCurve,
    spans: &[TimeSpan],
    target: f64,
    max_db: f64,
) -> Option<VoiceLevelingResult> {
    let gain = loudness_over(curve, spans).and_then(|l| level_gain(l, target, max_db))?;
    let mut sorted = spans.to_vec();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut groups: Vec<Vec<TimeSpan>> = Vec::new();
    for span in sorted {
        if let Some(group) = groups.last_mut()
            && span.start - group.last().unwrap().end <= LINE_PAUSE
        {
            group.push(span);
            continue;
        }
        groups.push(vec![span]);
    }
    let lines: Vec<(f64, f64, f64)> = groups
        .iter()
        .map(|g| {
            let g_gain = loudness_over(curve, g)
                .and_then(|l| level_gain(l, target, max_db))
                .unwrap_or(gain);
            (g[0].start, g.last().unwrap().end, g_gain)
        })
        .collect();
    if lines.len() < 2 {
        return Some(VoiceLevelingResult { gain, lines: None });
    }
    let min_g = lines.iter().map(|l| l.2).fold(f64::INFINITY, f64::min);
    let max_g = lines.iter().map(|l| l.2).fold(f64::NEG_INFINITY, f64::max);
    if max_g - min_g <= LINE_SPREAD_DB {
        return Some(VoiceLevelingResult { gain, lines: None });
    }
    let middle = |idx: usize| round3((lines[idx].1 + lines[idx + 1].0) / 2.0);
    let segs = lines
        .iter()
        .enumerate()
        .map(|(idx, &(_, _, g))| VoiceLevelingSegment {
            from: if idx > 0 {
                middle(idx - 1)
            } else {
                f64::NEG_INFINITY
            },
            to: if idx + 1 < lines.len() {
                middle(idx)
            } else {
                f64::INFINITY
            },
            gain: g,
        })
        .collect();
    Some(VoiceLevelingResult {
        gain,
        lines: Some(segs),
    })
}

/// Leveling gain (dB) at file second `time` (`levelAt`).
pub fn level_at(leveling: Option<&VoiceLevelingResult>, time: f64) -> f64 {
    let Some(lev) = leveling else {
        return 0.0;
    };
    if let Some(lines) = &lev.lines
        && let Some(seg) = lines.iter().find(|l| time >= l.from && time < l.to)
    {
        return seg.gain;
    }
    lev.gain
}

/// Render loudness (LUFS) of a leveled voice at volume 1 (`leveledLoudness`).
pub fn leveled_loudness(curve: &LoudnessCurve, spans: &[TimeSpan]) -> Option<f64> {
    let leveling = voice_leveling(curve, spans, VOICE_TARGET_LUFS, MAX_LEVEL_DB)?;
    let vals: Vec<f64> = spans
        .iter()
        .flat_map(|&span| {
            let g = level_at(Some(&leveling), span.start);
            curve_values(curve, &[span]).into_iter().map(move |v| v + g)
        })
        .collect();
    energy_mean(&vals)
}

/// Override `own` stretches (kept non-speech sounds) to 0 dB in a leveling plan (`withOwnLevel`).
pub fn with_own_level(leveling: &VoiceLevelingResult, own: &[TimeSpan]) -> VoiceLevelingResult {
    if own.is_empty() {
        return leveling.clone();
    }
    let mut cuts: Vec<f64> = Vec::new();
    if let Some(lines) = &leveling.lines {
        for l in lines {
            if l.from.is_finite() {
                cuts.push(l.from);
            }
            if l.to.is_finite() {
                cuts.push(l.to);
            }
        }
    }
    for s in own {
        if s.start.is_finite() {
            cuts.push(s.start);
        }
        if s.end.is_finite() {
            cuts.push(s.end);
        }
    }
    cuts.sort_by(|a, b| a.total_cmp(b));
    cuts.dedup();
    let mut edges = Vec::with_capacity(cuts.len() + 2);
    edges.push(f64::NEG_INFINITY);
    edges.extend(cuts);
    edges.push(f64::INFINITY);

    let mut lines: Vec<VoiceLevelingSegment> = Vec::new();
    for pair in edges.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let probe = if from.is_finite() {
            if to.is_finite() {
                (from + to) / 2.0
            } else {
                from
            }
        } else {
            to - 1.0
        };
        let gain = if own.iter().any(|s| probe >= s.start && probe < s.end) {
            0.0
        } else {
            level_at(Some(leveling), probe)
        };
        if let Some(last) = lines.last_mut()
            && (last.gain - gain).abs() < 1e-12
        {
            last.to = to;
            continue;
        }
        lines.push(VoiceLevelingSegment { from, to, gain });
    }
    VoiceLevelingResult {
        gain: leveling.gain,
        lines: Some(lines),
    }
}

/// Music dip volume putting music `VOICE_OVER_MUSIC` LU under voice (`duckDepth`).
pub fn duck_depth(voice: f64, music: f64, current: f64) -> Option<f64> {
    if !voice.is_finite() || !music.is_finite() {
        return None;
    }
    let volume = volume_from_db(voice - VOICE_OVER_MUSIC - music);
    Some(round3(volume.clamp(0.02, current.max(0.02))))
}

/// Heard loudness (LUFS) of `layer` from `from` to `to` scene seconds (`heardLoudness`).
pub fn heard_loudness(
    curve: &LoudnessCurve,
    layer: &Layer,
    range: MediaPlaybackRange,
    from: f64,
    to: f64,
    gain: f64,
) -> Option<f64> {
    if curve.step.is_nan() || curve.step <= 0.0 || curve.momentary.is_empty() {
        return None;
    }
    let mut values = Vec::new();
    let step = curve.step;
    let mut time = from.max(range.start);
    let end = to.min(range.end);
    while time < end {
        let idx = ((range.offset + (time - range.start)) / step).floor();
        if idx >= 0.0
            && let Some(Some(val)) = curve.momentary.get(idx as usize)
            && val.is_finite()
            && *val > SILENCE_LUFS
        {
            values.push(*val + gain + db_from_volume(volume_at(layer, time + step / 2.0)));
        }
        time += step;
    }
    energy_mean(&values)
}

/// Combined loudness (LUFS) of multiple beds heard together (`bedLoudness`).
pub fn bed_loudness(beds: &[BedSpec<'_>], from: f64, to: f64) -> Option<f64> {
    let mut totals = Vec::new();
    let mut time = from;
    while time < to - 1e-9 {
        let mut energy = 0.0;
        for bed in beds {
            if bed.curve.step.is_nan()
                || bed.curve.step <= 0.0
                || time < bed.range.start
                || time >= bed.range.end
            {
                continue;
            }
            let idx = ((bed.range.offset + (time - bed.range.start)) / bed.curve.step).floor();
            if idx >= 0.0
                && let Some(Some(val)) = bed.curve.momentary.get(idx as usize)
                && val.is_finite()
                && *val > SILENCE_LUFS
            {
                let heard = *val + db_from_volume(volume_at(bed.layer, time + BED_STEP / 2.0));
                energy += 10f64.powf(heard / 10.0);
            }
        }
        if energy > 0.0 {
            totals.push(10.0 * energy.log10());
        }
        time += BED_STEP;
    }
    energy_mean(&totals)
}

/// Group file-time words into heard spoken lines (`voiceLines`).
pub fn voice_lines(
    curve: &LoudnessCurve,
    layer: &Layer,
    range: MediaPlaybackRange,
    words: &[(String, f64, f64)],
) -> Vec<VoiceLine> {
    voice_lines_split(curve, layer, range, words, &|_| false)
}

/// [`voice_lines`] that also ends a line after word `index` where `breaks(index)` says
/// (`voiceLines`' `breaks(word, next)`, asked of each word with a next one).
pub fn voice_lines_split(
    curve: &LoudnessCurve,
    layer: &Layer,
    range: MediaPlaybackRange,
    words: &[(String, f64, f64)],
    breaks: &dyn Fn(usize) -> bool,
) -> Vec<VoiceLine> {
    let spans: Vec<TimeSpan> = words
        .iter()
        .map(|&(_, s, e)| TimeSpan { start: s, end: e })
        .collect();
    let target = layer.voice_level.unwrap_or(VOICE_TARGET_LUFS);
    let leveling = voice_leveling(curve, &spans, target, lift_cap(layer));
    let at = |time: f64| range.start + (time - range.offset);
    let mut lines = Vec::new();
    let mut run: Vec<(String, f64, f64)> = Vec::new();

    let close = |run: &mut Vec<(String, f64, f64)>, lines: &mut Vec<VoiceLine>| {
        if run.is_empty() {
            return;
        }
        let words_taken = std::mem::take(run);
        let start = at(words_taken[0].1);
        let end = at(words_taken.last().unwrap().2);
        let heard: Vec<HeardWord> = words_taken
            .iter()
            .map(|(text, ws, we)| HeardWord {
                text: text.clone(),
                start: at(*ws),
                end: at(*we),
                lufs: heard_loudness(
                    curve,
                    layer,
                    range,
                    at(*ws),
                    at(*we),
                    level_at(leveling.as_ref(), *ws),
                ),
            })
            .collect();
        let lufs_vals: Vec<f64> = heard.iter().filter_map(|w| w.lufs).collect();
        if let Some(lufs) = energy_mean(&lufs_vals)
            && end - start >= 0.4
        {
            lines.push(VoiceLine {
                words: words_taken,
                start,
                end,
                lufs,
                heard,
            });
        }
    };

    for (index, word) in words.iter().enumerate() {
        if let Some(last) = run.last()
            && (word.1 - last.2 > LINE_PAUSE || breaks(index - 1))
        {
            close(&mut run, &mut lines);
        }
        run.push(word.clone());
    }
    close(&mut run, &mut lines);
    lines
}

/// Loudest volume a song may have over `[from, to]` so `voice` stays `VOICE_OVER_BED` LU over it (`clearVolume`).
pub fn clear_volume(
    curve: &LoudnessCurve,
    pieces: &[(&Layer, MediaPlaybackRange)],
    voice: f64,
    from: f64,
    to: f64,
) -> Option<f64> {
    let mut heard = Vec::new();
    for &(layer, range) in pieces {
        let mut flat = layer.clone();
        flat.volume = 1.0;
        flat.animations.clear();
        if let Some(v) = heard_loudness(curve, &flat, range, from, to, 0.0) {
            heard.push(v);
        }
    }
    let music = energy_mean(&heard)?;
    let vol = volume_from_db(voice - VOICE_OVER_BED - music);
    Some((vol * 1000.0).floor() / 1000.0)
}

/// True when `name` matches a song section cue (`intro`, `verse`, `pre-chorus`, `chorus`, `build`, `drop`, `break`, `bridge`, `outro`).
pub fn is_section_cue_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("section-")
        .or_else(|| lower.strip_prefix("song-"))
        .unwrap_or(&lower);
    const PREFIXES: &[&str] = &[
        "intro",
        "verse",
        "pre-chorus",
        "prechorus",
        "chorus",
        "build",
        "drop",
        "break",
        "bridge",
        "outro",
    ];
    PREFIXES.iter().any(|&p| {
        stripped == p
            || stripped
                .strip_prefix(p)
                .is_some_and(|rest| rest.starts_with(|c: char| !c.is_ascii_alphanumeric()))
    })
}

pub fn is_drop_cue_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("section-")
        .or_else(|| lower.strip_prefix("song-"))
        .unwrap_or(&lower);
    stripped == "drop"
        || stripped
            .strip_prefix("drop")
            .is_some_and(|rest| rest.starts_with(|c: char| !c.is_ascii_alphanumeric()))
}

/// Filter cues down to song section cues (`sectionCues`).
pub fn section_cues(cues: &[Cue]) -> Vec<&Cue> {
    cues.iter()
        .filter(|c| c.time.is_finite() && is_section_cue_name(&c.name))
        .collect()
}

// ---------------------------------------------------------------- mixReadout.js functions

/// Energy mean (LUFS) of momentary readings whose 0.4 s window sits inside `[from, to]` (`momentaryOver`).
pub fn momentary_over(windows: &[MixWindow], from: f64, to: f64) -> Option<f64> {
    let mut vals: Vec<f64> = windows
        .iter()
        .filter_map(|w| {
            let m = w.m?;
            let end = w.t + MIX_WINDOW_STEP;
            (m.is_finite() && end - MOMENTARY_WINDOW >= from - 1e-6 && end <= to + 1e-6)
                .then_some(m)
        })
        .collect();
    if vals.is_empty() {
        vals = windows
            .iter()
            .filter_map(|w| {
                let m = w.m?;
                let end = w.t + MIX_WINDOW_STEP;
                (m.is_finite() && end > from + 1e-6 && end <= to + MIX_WINDOW_STEP + 1e-6)
                    .then_some(m)
            })
            .collect();
    }
    energy_mean(&vals).map(round1)
}

/// A layer's name as the readout lines name it: its name (else its id), at most 24 characters.
pub fn short_name(layer: &Layer) -> String {
    let name = if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    };
    name.chars().take(24).collect()
}

/// The first item with the most `by` (the original's `reduce` with `>`, or a stable sort).
fn first_most<T>(items: impl Iterator<Item = T>, by: impl Fn(&T) -> f64) -> Option<T> {
    let mut best: Option<(T, f64)> = None;
    for item in items {
        let value = by(&item);
        if best.as_ref().is_none_or(|(_, most)| value > *most) {
            best = Some((item, value));
        }
    }
    best.map(|(item, _)| item)
}

/// Dips of `layer` reaching into `[at - 1, at]` (`songDips`).
pub fn song_dips(layer: &Layer, at: f64, lines: &[NamedLineSpan]) -> Vec<SongDipInfo> {
    let mut level = 0.0_f64;
    let mut t = at;
    while t < at + CUE_SIDE - 1e-9 {
        level = level.max(volume_at(layer, t));
        t += MIX_STEP;
    }
    if level.is_nan() || level <= MIX_SILENT {
        return Vec::new();
    }
    let is_low = |time: f64| volume_at(layer, time) < level / 2.0;
    let mut dips: Vec<SongDipInfo> = Vec::new();
    let mut time = at - CUE_SIDE;
    while time < at - 1e-9 {
        if !is_low(time) || dips.iter().any(|d| time <= d.to + 1e-9) {
            time += MIX_STEP;
            continue;
        }
        let mut from = time;
        let mut to = time;
        while from - MIX_STEP > (at - 10.0).max(0.0) && is_low(from - MIX_STEP) {
            from -= MIX_STEP;
        }
        while to + MIX_STEP < at + 10.0 && is_low(to + MIX_STEP) {
            to += MIX_STEP;
        }
        to += MIX_STEP;
        let mut least = f64::INFINITY;
        let mut each = from;
        while each < to - 1e-9 {
            least = least.min(volume_at(layer, each));
            each += MIX_STEP;
        }
        let overlap =
            |l: &NamedLineSpan| l.end.min(to).min(at) - l.start.max(from).max(at - CUE_SIDE);
        // The first of equal overlaps (the original's stable sort).
        let under =
            first_most(lines.iter().filter(|l| overlap(l) > 0.0), |l| overlap(l)).map(|l| {
                NamedLineSpan {
                    name: l.name.clone(),
                    start: round2(l.start),
                    end: round2(l.end),
                }
            });
        dips.push(SongDipInfo {
            from: round2(from),
            to: round2(to),
            low: round2(least / level),
            line: under,
            song: None,
        });
        time += MIX_STEP;
    }
    dips
}

/// Measure how the mix meets a cue at `at` (`cueRise`).
pub fn cue_rise(
    windows: &[MixWindow],
    at: f64,
    kind: &str,
    lines: &[NamedLineSpan],
    song: Option<&Layer>,
) -> CueRiseResult {
    let before = momentary_over(windows, at - CUE_SIDE, at);
    let after = momentary_over(windows, at, at + CUE_SIDE);
    let rise = match (before, after) {
        (Some(b), Some(a)) => Some(round1(a - b)),
        _ => None,
    };

    // The loudest line and reading: the first of equals, as the original's reduce.
    let line = first_most(
        lines
            .iter()
            .filter(|l| l.start < at && l.end > at - LINE_REACH)
            .filter_map(|l| {
                let lufs = momentary_over(windows, l.start.max(at - LINE_REACH), l.end.min(at))?;
                Some(CueRiseLine {
                    name: l.name.clone(),
                    start: l.start,
                    end: l.end.min(at),
                    lufs,
                    over: after.map(|a| round1(a - lufs)),
                })
            }),
        |line| line.lufs,
    );

    let peak = first_most(
        windows.iter().filter_map(|w| {
            let m = w.m?;
            let end = w.t + MIX_WINDOW_STEP;
            (m.is_finite()
                && m > SILENCE_LUFS
                && end - MOMENTARY_WINDOW >= at - CUE_SIDE - 1e-6
                && end <= at + 1e-6)
                .then_some((end, m))
        }),
        |reading| reading.1,
    )
    .map(|(end, m)| CueRisePeak {
        end: round2(end),
        lufs: round1(m),
        over: after.map(|a| round1(a - m)),
    });

    let dips = song
        .map(|s| {
            let sname = short_name(s);
            song_dips(s, at, lines)
                .into_iter()
                .map(|mut d| {
                    d.song = Some(sname.clone());
                    d
                })
                .collect()
        })
        .unwrap_or_default();

    CueRiseResult {
        at,
        kind: kind.to_string(),
        before,
        after,
        rise,
        line,
        peak,
        dips,
    }
}

/// Lines kept by `keep_line` in `scene` (`keptLinesOf`).
pub fn kept_lines_of(scene: &Scene, use_id: bool) -> Vec<NamedLineSpan> {
    let mut out = Vec::new();
    for layer in &scene.layers {
        if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
            || layer.src.is_empty()
            || !layer_enabled(layer)
        {
            continue;
        }
        let Some(range) = media_playback_range(layer, scene.duration) else {
            continue;
        };
        let label = if use_id {
            layer.id.clone()
        } else {
            layer.name.clone()
        };
        for stretch in keep_line_stretches(layer) {
            let start = range.start.max(stretch.start);
            let end = range.end.min(stretch.end);
            if end > start {
                out.push(NamedLineSpan {
                    name: label.clone(),
                    start,
                    end,
                });
            }
        }
    }
    out
}

/// Last fall of `layer`'s volume before `end` (`volumeFall`).
pub fn volume_fall(layer: &Layer, end: f64, start: f64) -> Option<VolumeFall> {
    let mut top = 0.0_f64;
    let mut t = start.max(end - 3.0);
    while t <= end - MIX_STEP {
        top = top.max(volume_at(layer, t));
        t += MIX_STEP;
    }
    let last = volume_at(layer, end - 0.001);
    if top.is_nan() || top <= MIX_SILENT || last > top * 0.3 {
        return None;
    }
    let walk = |mut time: f64, keep: &dyn Fn(f64, f64) -> bool| -> f64 {
        for step in [MIX_STEP, MIX_FINE] {
            while time - step > start && keep(time - step, time) {
                time -= step;
            }
        }
        time
    };
    let to = walk(end - 0.001, &|earlier, _| {
        volume_at(layer, earlier) <= last + 1e-4
    });
    let from = walk(to, &|earlier, time| {
        volume_at(layer, earlier) > volume_at(layer, time) + 1e-6
    });
    Some(VolumeFall {
        from: round2(from),
        to: round2(to),
        top: volume_at(layer, from),
        bottom: last,
    })
}

/// Measure how a song layer ends (`mixReadout.js songEnding`).
pub fn song_ending_readout(
    layer: &Layer,
    duration: f64,
    windows: &[MixWindow],
    grid: Option<&SongEndingGrid>,
    file_seconds: Option<f64>,
) -> Option<SongEndingReadout> {
    let range = media_playback_range(layer, duration)?;
    if range.remapped {
        return None;
    }
    let sound_end = windows
        .iter()
        .rfind(|w| w.peak > HEARD_DBFS)
        .map(|w| round2((w.t + MIX_WINDOW_STEP).min(duration)));
    let after = sound_end.map(|s| round2((duration - s).max(0.0)));
    let onsets: &[f64] = grid.map(|g| g.onsets.as_slice()).unwrap_or(&[]);

    let onset_facts = |at: f64| -> (Option<f64>, Option<f64>) {
        if let Some(&onset) = onsets
            .iter()
            .rfind(|&&t| t <= at + 1e-6 && at - t <= HARD_STOP + 1e-6)
        {
            return (Some(round2(onset)), None);
        }
        let nearest = onsets.iter().rfind(|&&t| t <= at + 1e-6).copied();
        (None, nearest.map(round2))
    };

    let file_end = range.offset + range.duration;
    let up = volume_at(layer, range.end - 0.001) > MIX_SILENT;
    if up && file_seconds.is_some_and(|fs| fs.is_finite() && fs - file_end <= 0.05) {
        return Some(SongEndingReadout {
            kind: "tail".to_string(),
            at: round2(range.end),
            to: None,
            length: None,
            onset: None,
            nearest: None,
            crosses: None,
            bars_from: None,
            sound_end,
            after,
        });
    }
    if up && range.end < duration - 0.05 {
        let (onset, nearest) = onset_facts(range.end);
        return Some(SongEndingReadout {
            kind: "stop".to_string(),
            at: round2(range.end),
            to: None,
            length: Some(0.0),
            onset,
            nearest,
            crosses: None,
            bars_from: None,
            sound_end,
            after,
        });
    }
    let Some(fall) = volume_fall(layer, range.end, range.start) else {
        return Some(SongEndingReadout {
            kind: "up".to_string(),
            at: round2(range.end),
            to: None,
            length: None,
            onset: None,
            nearest: None,
            crosses: None,
            bars_from: None,
            sound_end,
            after,
        });
    };
    let length = round2(fall.to - fall.from);
    if length <= HARD_STOP + 1e-6 {
        let (onset, nearest) = onset_facts(fall.from);
        return Some(SongEndingReadout {
            kind: "stop".to_string(),
            at: fall.from,
            to: None,
            length: Some(length),
            onset,
            nearest,
            crosses: None,
            bars_from: None,
            sound_end,
            after,
        });
    }
    let inside = |t: f64| t > fall.from + 1e-6 && t < fall.to - 1e-6;
    if let Some(g) = grid {
        if !g.bars.is_empty() {
            let crosses = g
                .bars
                .iter()
                .filter(|b| inside(b.at))
                .map(|b| BarLineMark {
                    at: round2(b.at),
                    kind: b.kind.clone(),
                })
                .collect();
            return Some(SongEndingReadout {
                kind: "fade".to_string(),
                at: fall.from,
                to: Some(fall.to),
                length: Some(length),
                onset: None,
                nearest: None,
                crosses: Some(crosses),
                bars_from: Some("measured".to_string()),
                sound_end,
                after,
            });
        }
        if !g.beats.is_empty() {
            let crosses = g
                .beats
                .iter()
                .enumerate()
                .filter(|&(i, &t)| i % 4 == 0 && inside(t))
                .map(|(i, &t)| BarLineMark {
                    at: round2(t),
                    kind: if i % 16 == 0 { "phrase" } else { "bar" }.to_string(),
                })
                .collect();
            return Some(SongEndingReadout {
                kind: "fade".to_string(),
                at: fall.from,
                to: Some(fall.to),
                length: Some(length),
                onset: None,
                nearest: None,
                crosses: Some(crosses),
                bars_from: Some("beats".to_string()),
                sound_end,
                after,
            });
        }
    }
    Some(SongEndingReadout {
        kind: "fade".to_string(),
        at: fall.from,
        to: Some(fall.to),
        length: Some(length),
        onset: None,
        nearest: None,
        crosses: None,
        bars_from: None,
        sound_end,
        after,
    })
}

/// Share of `layer`'s heard time spent under half its own volume (`quietShare`).
pub fn quiet_share(layer: &Layer, duration: f64) -> Option<QuietShareResult> {
    let range = media_playback_range(layer, duration)?;
    let half = layer.volume / 2.0;
    let count = ((range.end - range.start) / MIX_STEP).round() as usize;
    let mut heard = 0usize;
    let mut quiet = 0usize;
    for i in 0..count {
        let vol = volume_at(layer, range.start + i as f64 * MIX_STEP);
        if vol <= MIX_SILENT {
            continue;
        }
        heard += 1;
        if vol < half {
            quiet += 1;
        }
    }
    if heard > 0 {
        Some(QuietShareResult {
            heard: round1(heard as f64 * MIX_STEP),
            quiet: round1(quiet as f64 * MIX_STEP),
            share: quiet as f64 / heard as f64,
        })
    } else {
        None
    }
}

/// Song presence across the scene runtime (`songPresence`).
pub fn song_presence(layer: &Layer, scene: &Scene) -> SongPresenceResult {
    let duration = scene.duration;
    let range = media_playback_range(layer, duration);
    let half = layer.volume / 2.0;
    let sounds: Vec<(&Layer, MediaPlaybackRange)> = scene
        .layers
        .iter()
        .filter(|entry| {
            entry.id != layer.id
                && matches!(entry.layer_type, LayerType::Audio | LayerType::Video)
                && !entry.src.is_empty()
                && layer_enabled(entry)
        })
        .filter_map(|entry| media_playback_range(entry, duration).map(|r| (entry, r)))
        .collect();
    // Each name with its time, in the order first heard (the original's Map).
    let mut times: Vec<(String, usize)> = Vec::new();
    let mut out = 0usize;
    let mut quiet = 0usize;
    let count = (duration / MIX_STEP).round() as usize;
    for i in 0..count {
        let at = i as f64 * MIX_STEP;
        let vol = match range {
            Some(r) if at >= r.start && at < r.end => volume_at(layer, at),
            _ => 0.0,
        };
        let is_out = vol <= MIX_SILENT;
        if !is_out && vol.partial_cmp(&half) != Some(std::cmp::Ordering::Less) {
            continue;
        }
        if is_out {
            out += 1;
        } else {
            quiet += 1;
        }
        for &(entry, plays) in &sounds {
            if at < plays.start
                || at >= plays.end
                || volume_at(entry, at).partial_cmp(&MIX_SILENT)
                    != Some(std::cmp::Ordering::Greater)
            {
                continue;
            }
            let name = short_name(entry);
            match times.iter_mut().find(|(n, _)| *n == name) {
                Some((_, count)) => *count += 1,
                None => times.push((name, 1)),
            }
        }
    }
    let mut entries = times;
    entries.sort_by_key(|a| std::cmp::Reverse(a.1));
    SongPresenceResult {
        runtime: round1(duration),
        out: round1(out as f64 * MIX_STEP),
        quiet: round1(quiet as f64 * MIX_STEP),
        out_share: if count > 0 {
            out as f64 / count as f64
        } else {
            0.0
        },
        quiet_share: if count > 0 {
            quiet as f64 / count as f64
        } else {
            0.0
        },
        others: entries.into_iter().map(|(n, _)| n).collect(),
    }
}

pub fn presence_text(name: &str, presence: &SongPresenceResult) -> String {
    let pct = |s: f64| format!("{}%", (s * 100.0).round() as i64);
    let others = if presence.others.is_empty() {
        String::new()
    } else {
        let shown: Vec<&str> = presence.others.iter().take(6).map(String::as_str).collect();
        let more = if presence.others.len() > 6 {
            format!(" +{}", presence.others.len() - 6)
        } else {
            String::new()
        };
        format!("; own sound then: {}{more}", shown.join(", "))
    };
    format!(
        "{name}: out {} s ({}), heard under half its own volume {} s ({}) of the {} s runtime{others}",
        presence.out,
        pct(presence.out_share),
        presence.quiet,
        pct(presence.quiet_share),
        presence.runtime
    )
}

pub fn cue_rise_text(rise: &CueRiseResult) -> String {
    let level = |v: Option<f64>| match v {
        None => "silent".to_string(),
        Some(x) => format!("{x} LUFS"),
    };
    let line_part = match &rise.line {
        Some(l) => format!(
            "; loudest kept line in the 2 s before: {} {}-{} s at {} LUFS, the 1 s after sits {} over it",
            l.name,
            round2(l.start),
            round2(l.end),
            l.lufs,
            match l.over {
                None => "silent".to_string(),
                Some(o) => format!("{} LU", signed_str(o)),
            }
        ),
        None => String::new(),
    };
    let peak_part = match &rise.peak {
        Some(p) if p.over.is_some() && rise.before.is_none_or(|b| p.lufs - b > 1.0) => {
            format!(
                "; its loudest 0.4 s reading in the 1 s before: {} LUFS ending {} s, the 1 s after sits {} LU over it",
                p.lufs,
                p.end,
                signed_str(p.over.unwrap())
            )
        }
        _ => String::new(),
    };
    let dips_str: Vec<String> = rise
        .dips
        .iter()
        .map(|d| {
            let line_desc = d
                .line
                .as_ref()
                .map(|l| format!(", under {} {}-{} s", l.name, l.start, l.end))
                .unwrap_or_default();
            format!(
                "{}'s dip {}-{} s (x{} of its level after{line_desc})",
                d.song.as_deref().unwrap_or("the song"),
                d.from,
                d.to,
                d.low
            )
        })
        .collect();
    let holds = if dips_str.is_empty() {
        String::new()
    } else {
        format!("; the 1 s before holds {}", dips_str.join(" and "))
    };
    let rise_part = rise
        .rise
        .map(|r| format!(" ({} LU)", signed_str(r)))
        .unwrap_or_default();
    format!(
        "{} at {} s: the mix {} in the 1 s before, {} in the 1 s after{rise_part}{line_part}{peak_part}{holds}",
        rise.kind,
        round2(rise.at),
        level(rise.before),
        level(rise.after)
    )
}

pub fn ending_text(name: &str, ending: &SongEndingReadout) -> String {
    let picture = match (ending.sound_end, ending.after) {
        (Some(se), Some(af)) => {
            format!("; the mix's sound ends at {se} s, the picture runs {af} s past it")
        }
        _ => String::new(),
    };
    match ending.kind.as_str() {
        "tail" => format!(
            "ending: {name} plays to its file's own end at {} s (a tail){picture}",
            ending.at
        ),
        "up" => format!(
            "ending: {name} is still up when the picture ends at {} s{picture}",
            ending.at
        ),
        "stop" => {
            let onset_str = if let Some(o) = ending.onset {
                format!(", {} s after its onset at {o} s", round2(ending.at - o))
            } else {
                let near = ending
                    .nearest
                    .map(|n| format!(" (the last before it at {n} s)"))
                    .unwrap_or_default();
                format!(", not on an onset{near}")
            };
            format!(
                "ending: {name} stops hard at {} s ({} s){onset_str}{picture}",
                ending.at,
                ending.length.unwrap_or(0.0)
            )
        }
        _ => {
            let source = match ending.bars_from.as_deref() {
                Some("measured") => " (the song's measured bar lines)",
                Some("beats") => {
                    " (a guess: every 4 beats from the first tracked beat; the song has no measured bars)"
                }
                _ => "",
            };
            let lines_part = match &ending.crosses {
                None => " (no beat grid saved)".to_string(),
                Some(crosses) if crosses.is_empty() => format!(", inside one bar{source}"),
                Some(crosses) => {
                    let listed: Vec<String> = crosses
                        .iter()
                        .map(|c| format!("{} line at {} s", c.kind, c.at))
                        .collect();
                    format!(", crossing the {}{source}", listed.join(", "))
                }
            };
            format!(
                "ending: {name} fades {} s from {} to {} s{lines_part}{picture}",
                ending.length.unwrap_or(0.0),
                ending.at,
                ending.to.unwrap_or(ending.at)
            )
        }
    }
}

pub fn quiet_text(name: &str, quiet: Option<&QuietShareResult>, call: Option<&str>) -> String {
    let Some(q) = quiet else {
        return String::new();
    };
    if q.share.is_nan() || q.share <= QUIET_SHARE {
        return String::new();
    }
    let suffix = call
        .map(|c| format!("; {c} prints the ways to keep it up under a line"))
        .unwrap_or_default();
    format!(
        "{name} plays under half its own volume for {} of its {} s heard ({}%){suffix}",
        q.quiet,
        q.heard,
        (q.share * 100.0).round() as i64
    )
}

// ---------------------------------------------------------------- audioDucking.js functions

pub fn is_duck_anim(anim: &Animation) -> bool {
    anim.name() == DUCK_NAME_DOWN || anim.name() == DUCK_NAME_UP
}

pub fn is_fit_fade_anim(anim: &Animation) -> bool {
    anim.name() == FIT_NAME_IN || anim.name() == FIT_NAME_OUT
}

/// Copy of `layer` with `Duck down`/`Duck up` removed and `Fit in`/`Fit out` restored (`withoutDips`).
pub fn without_dips(layer: &Layer) -> Layer {
    let kept: Vec<Animation> = layer
        .animations
        .iter()
        .filter(|a| !is_duck_anim(a))
        .cloned()
        .collect();
    let mut bare = layer.clone();
    bare.animations = kept
        .iter()
        .filter(|a| !is_fit_fade_anim(a))
        .cloned()
        .collect();
    let rebuilt: Vec<Animation> = kept
        .into_iter()
        .map(|mut anim| {
            if anim.name() == FIT_NAME_IN {
                if let Animation::Custom(ref mut t) = anim {
                    let target = round3(volume_at(&bare, t.start + t.duration));
                    t.to.insert("volume".to_string(), serde_json::json!(target));
                }
            } else if anim.name() == FIT_NAME_OUT
                && let Animation::Custom(ref mut t) = anim
            {
                let target = round3(volume_at(&bare, t.start));
                t.from
                    .insert("volume".to_string(), serde_json::json!(target));
            }
            anim
        })
        .collect();
    let mut out = layer.clone();
    out.animations = rebuilt;
    out
}

/// Stretches kept by `keep_line` read from `Line up`/`Sound up` and `Line down`/`Sound down` (`keepLineStretches`).
pub fn keep_line_stretches(layer: &Layer) -> Vec<TimeSpan> {
    let mut marks: Vec<&Animation> = layer
        .animations
        .iter()
        .filter(|a| {
            matches!(
                a.name(),
                "Line up" | "Line down" | "Sound up" | "Sound down"
            )
        })
        .collect();
    marks.sort_by(|a, b| a.start().total_cmp(&b.start()));
    let mut stretches = Vec::new();
    let mut open: Option<f64> = None;
    for mark in marks {
        if mark.name().ends_with(" up") {
            let dur = match mark {
                Animation::Custom(t) | Animation::In(t) | Animation::Out(t) => t.duration,
                _ => 0.0,
            };
            open = Some(mark.start() + dur);
        } else {
            let start = open.unwrap_or(0.0);
            let end = mark.start();
            if end > start {
                stretches.push(TimeSpan { start, end });
            }
            open = None;
        }
    }
    if let Some(start) = open {
        stretches.push(TimeSpan {
            start,
            end: f64::INFINITY,
        });
    }
    stretches
}

/// Stretches of `spans` where `layer` is louder than `LOUD_LUFS` (`loudSpans`).
pub fn loud_spans(
    curve: &LoudnessCurve,
    layer: &Layer,
    range: MediaPlaybackRange,
    spans: &[TimeSpan],
) -> Option<Vec<TimeSpan>> {
    if curve.step.is_nan() || curve.step <= 0.0 || curve.momentary.is_empty() {
        return None;
    }
    let gain = db_from_volume(layer.volume);
    let mut runs: Vec<TimeSpan> = Vec::new();
    let mut time = range.start;
    while time < range.end {
        let idx = ((range.offset + (time - range.start)) / curve.step).floor();
        if idx >= 0.0
            && let Some(Some(val)) = curve.momentary.get(idx as usize)
            && val.is_finite()
            && *val + gain > LOUD_LUFS
        {
            let end = (time + curve.step).min(range.end);
            if let Some(last) = runs.last_mut()
                && time - last.end < LOUD_GAP
            {
                last.end = end;
                time += curve.step;
                continue;
            }
            runs.push(TimeSpan { start: time, end });
        }
        time += curve.step;
    }
    let loud: Vec<TimeSpan> = runs
        .into_iter()
        .filter(|r| r.end - r.start >= LOUD_SHORTEST)
        .map(|r| TimeSpan {
            start: if r.start - range.start <= 2.0 * LOUD_WINDOW_HALF {
                range.start
            } else {
                r.start - LOUD_WINDOW_HALF
            },
            end: if range.end - r.end <= 2.0 * LOUD_WINDOW_HALF {
                range.end
            } else {
                r.end + LOUD_WINDOW_HALF
            },
        })
        .collect();
    let mut out = Vec::new();
    for run in loud {
        for span in spans {
            let s = span.start.max(run.start);
            let e = span.end.min(run.end);
            if e > s {
                out.push(TimeSpan { start: s, end: e });
            }
        }
    }
    Some(out)
}

/// Merge/chain/split spans into duck stretches, honoring section cue `breaks` (`duckStretches`).
pub fn duck_stretches(
    spans: &[DuckSpanInput],
    fade: f64,
    scene_duration: f64,
    fade_up: f64,
    breaks: &[f64],
    join: f64,
    chain: Option<f64>,
) -> Vec<DuckStretch> {
    let mut sorted: Vec<DuckSpanInput> = spans
        .iter()
        .map(|s| {
            let mut copy = s.clone();
            copy.start = copy.start.max(0.0);
            copy.end = copy.end.min(scene_duration);
            copy
        })
        .filter(|s| s.end > s.start)
        .collect();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));

    let mut joined: Vec<DuckStretch> = Vec::new();
    let mut fresh_flags: Vec<bool> = Vec::new();

    for span in sorted {
        let cue = joined.last().and_then(|last| {
            breaks
                .iter()
                .copied()
                .find(|&t| t >= last.end && t <= span.start)
        });
        let up = joined
            .last()
            .and_then(|l| l.ramps.map(|r| r.fade_up))
            .unwrap_or(fade_up);
        let down = span.ramps.map(|r| r.fade).unwrap_or(fade);
        let level = span.earlier.or(chain);

        let should_chain = joined.last().is_some_and(|last| {
            cue.is_none()
                && span.start - down < last.end + up.max(join) + MIN_UP
                && level.is_some()
                && last.level.is_some()
                && (level.unwrap() - last.level.unwrap()).abs() > 0.001
        });
        let should_merge = joined.last().is_some_and(|last| {
            cue.is_none() && span.start - down < last.end + up.max(join) + MIN_UP
        });

        let target_idx: usize = if should_chain {
            if let Some(last) = joined.last_mut()
                && span.start < last.end
            {
                last.end = span.start;
            }
            joined.push(DuckStretch {
                start: span.start,
                end: span.end,
                names: Vec::new(),
                voice: None,
                unlined: None,
                earlier: None,
                ramps: span.ramps,
                up_by: None,
                down_from: None,
                chained: true,
                level: None,
                only_earlier: false,
            });
            fresh_flags.push(false);
            joined.len() - 1
        } else if should_merge {
            let last = joined.last_mut().unwrap();
            last.end = last.end.max(span.end);
            if span.earlier.is_none() || last.ramps != span.ramps {
                last.ramps = None;
            }
            joined.len() - 1
        } else {
            let mut down_from = None;
            if let Some(c) = cue
                && let Some(last) = joined.last_mut()
                && span.start - down <= last.end + up
            {
                last.up_by = Some(c);
                down_from = Some(c);
            }
            joined.push(DuckStretch {
                start: span.start,
                end: span.end,
                names: Vec::new(),
                voice: None,
                unlined: None,
                earlier: None,
                ramps: span.ramps,
                up_by: None,
                down_from,
                chained: false,
                level: None,
                only_earlier: false,
            });
            fresh_flags.push(false);
            joined.len() - 1
        };

        let last = &mut joined[target_idx];
        if let Some(lv) = level {
            last.level = Some(last.level.map_or(lv, |cur| cur.min(lv)));
        }
        if let Some(name) = span.name
            && !last.names.contains(&name)
        {
            last.names.push(name);
        }
        if let Some(v) = span.voice.filter(|v| v.is_finite()) {
            last.voice = Some(last.voice.map_or(v, |cur| cur.min(v)));
        }
        if let Some(u) = span.unlined.filter(|v| v.is_finite()) {
            last.unlined = Some(last.unlined.map_or(u, |cur| cur.min(u)));
        }
        if let Some(e) = span.earlier {
            last.earlier = Some(last.earlier.map_or(e, |cur| cur.min(e)));
        } else {
            fresh_flags[target_idx] = true;
        }
    }

    for (idx, stretch) in joined.iter_mut().enumerate() {
        if stretch.earlier.is_some() && !fresh_flags[idx] {
            stretch.only_earlier = true;
        } else {
            stretch.ramps = None;
        }
    }
    joined
}

/// Read existing `Duck down` / `Duck up` animations back into `EarlierDip`s (`earlierDips`).
pub fn earlier_dips(layer: &Layer, scene_duration: f64) -> Vec<EarlierDip> {
    let mut marks: Vec<&Animation> = layer
        .animations
        .iter()
        .filter(|a| is_duck_anim(a))
        .collect();
    marks.sort_by(|a, b| a.start().total_cmp(&b.start()));
    let mut dips = Vec::new();
    let mut open: Option<(f64, f64, f64)> = None; // (start, earlier, fade)

    for mark in marks {
        let dur = match mark {
            Animation::Custom(t) | Animation::In(t) | Animation::Out(t) => t.duration,
            _ => 0.0,
        };
        if mark.name() == DUCK_NAME_DOWN {
            if let Some((start, earlier, fade)) = open {
                dips.push(EarlierDip {
                    start,
                    end: mark.start(),
                    earlier,
                    ramps: DipRamps { fade, fade_up: 0.0 },
                });
            }
            let vol = anim_to_volume(mark).unwrap_or(1.0);
            open = Some((mark.start() + dur, vol, dur));
        } else {
            let (start, earlier, fade) =
                open.unwrap_or((0.0, anim_from_volume(mark).unwrap_or(1.0), 0.0));
            dips.push(EarlierDip {
                start,
                end: mark.start(),
                earlier,
                ramps: DipRamps { fade, fade_up: dur },
            });
            open = None;
        }
    }
    if let Some((start, earlier, fade)) = open {
        dips.push(EarlierDip {
            start,
            end: scene_duration,
            earlier,
            ramps: DipRamps { fade, fade_up: 0.0 },
        });
    }
    dips.into_iter()
        .filter(|d| d.end > d.start)
        .map(|mut d| {
            d.earlier = round3(d.earlier);
            d
        })
        .collect()
}

fn fit_piece_ids(scene: &Scene, layer: &Layer) -> Vec<String> {
    let head = fit_music_head(layer).or_else(|| {
        scene
            .layers
            .iter()
            .any(|item| fit_music_head(item) == Some(layer.id.as_str()))
            .then_some(layer.id.as_str())
    });
    match head {
        Some(head_id) => scene
            .layers
            .iter()
            .filter(|item| item.id == head_id || fit_music_head(item) == Some(head_id))
            .map(|item| item.id.clone())
            .collect(),
        None => vec![layer.id.clone()],
    }
}

fn sound_spans_for(layers: &[Layer], layer: &Layer, scene_duration: f64) -> Vec<TimeSpan> {
    if layer.layer_type == LayerType::Video {
        audible_ranges(layers, layer, scene_duration)
            .into_iter()
            .map(|r| TimeSpan {
                start: r.start,
                end: r.end,
            })
            .collect()
    } else {
        media_playback_range(layer, scene_duration)
            .map(|r| {
                vec![TimeSpan {
                    start: r.start,
                    end: r.end,
                }]
            })
            .unwrap_or_default()
    }
}

fn outside_spans(dip: &EarlierDip, spans: &[TimeSpan]) -> Vec<TimeSpan> {
    let mut sorted = spans.to_vec();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut parts = Vec::new();
    let mut from = dip.start;
    for span in sorted {
        if span.start > from {
            parts.push(TimeSpan {
                start: from,
                end: span.start.min(dip.end),
            });
        }
        from = from.max(span.end);
    }
    if dip.end > from {
        parts.push(TimeSpan {
            start: from,
            end: dip.end,
        });
    }
    parts
        .into_iter()
        .filter(|p| p.end - p.start > SHORTEST_ANIM)
        .collect()
}

fn heard_elsewhere(scene: &Scene, skip_ids: &HashSet<String>, part: TimeSpan) -> bool {
    scene.layers.iter().any(|other| {
        matches!(other.layer_type, LayerType::Audio | LayerType::Video)
            && !skip_ids.contains(&other.id)
            && sound_spans_for(&scene.layers, other, scene.duration)
                .iter()
                .any(|span| {
                    let mut heard = 0.0;
                    let mut t = span.start.max(part.start);
                    let end = span.end.min(part.end);
                    while t < end {
                        if volume_at(other, t) > 0.01 {
                            heard += 0.05;
                        }
                        t += 0.05;
                    }
                    heard >= RAMP_MIN - 1e-6
                })
    })
}

fn duck_summary(name: &str, mut to: f64, dips: &[(f64, f64, Vec<String>, f64)]) -> String {
    if dips.is_empty() {
        return format!("{name} is not ducked: none of the under layers is heard in the scene");
    }
    if dips.iter().all(|d| (d.3 - dips[0].3).abs() < 1e-12) {
        to = dips[0].3;
    }
    let parts: Vec<String> = dips
        .iter()
        .take(SUMMARY_DIPS)
        .map(|(start, end, names, level)| {
            let covers = if names.len() > SUMMARY_NAMES {
                format!(
                    "{} +{}",
                    names[..SUMMARY_NAMES].join(", "),
                    names.len() - SUMMARY_NAMES
                )
            } else {
                names.join(", ")
            };
            let held = if (*level - to).abs() > 1e-12 {
                format!("to {level}")
            } else {
                String::new()
            };
            let inside: Vec<&str> = [covers.as_str(), held.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            let inside_str = if inside.is_empty() {
                String::new()
            } else {
                format!(" ({})", inside.join("; "))
            };
            format!("{}-{} s{inside_str}", round3(*start), round3(*end))
        })
        .collect();
    let more = dips.len().saturating_sub(SUMMARY_DIPS);
    let tail = if more > 0 {
        format!("{}, and {more} more", parts.join(", "))
    } else if parts.len() < 2 {
        parts.join("")
    } else {
        format!(
            "{} and {}",
            parts[..parts.len() - 1].join(", "),
            parts.last().unwrap()
        )
    };
    format!("{name} ducked to {to} at {tail}")
}

/// Apply `duck_audio` to `document` in place, avoiding `volume_churn` on default dips (`applyDuckAudio`).
pub fn apply_duck_audio(
    document: &mut Document,
    op: &DuckAudioOp,
) -> Result<DuckAudioReceipt, AudioPlanError> {
    if op.to.is_some() || op.fade_up.is_some() || op.own_line {
        return duck_once(document, op);
    }
    let Some(scene_idx) = document.scenes.iter().position(|s| s.id == op.scene_id) else {
        return duck_once(document, op);
    };
    let Some(layer) = document.scenes[scene_idx]
        .layers
        .iter()
        .find(|l| l.id == op.layer_id)
        .cloned()
    else {
        return duck_once(document, op);
    };
    if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video) {
        return duck_once(document, op);
    }
    let piece_ids = fit_piece_ids(&document.scenes[scene_idx], &layer);
    let saved: Vec<(String, Vec<Animation>)> = piece_ids
        .iter()
        .filter_map(|pid| {
            document.scenes[scene_idx]
                .layers
                .iter()
                .find(|l| &l.id == pid)
                .map(|l| (pid.clone(), l.animations.clone()))
        })
        .collect();
    let before = churn_run(&layer, &document.scenes[scene_idx]);
    let report = duck_once(document, op)?;
    let layer_after = document.scenes[scene_idx]
        .layers
        .iter()
        .find(|l| l.id == op.layer_id)
        .unwrap();
    let churn = if before.is_some() {
        None
    } else {
        churn_run(layer_after, &document.scenes[scene_idx])
    };
    let Some(churn_turns) = churn else {
        return Ok(report);
    };
    let Some(times) = &report.times else {
        return Ok(report);
    };
    if times.len() <= 1 {
        return Ok(report);
    }
    let gap = times
        .windows(2)
        .map(|w| w[1][0] - w[0][1])
        .fold(f64::NEG_INFINITY, f64::max);
    if gap > JOIN_MAX_GAP {
        return Ok(report);
    }
    let made: Vec<(String, Vec<Animation>)> = piece_ids
        .iter()
        .filter_map(|pid| {
            document.scenes[scene_idx]
                .layers
                .iter()
                .find(|l| &l.id == pid)
                .map(|l| (pid.clone(), l.animations.clone()))
        })
        .collect();
    for (pid, anims) in &saved {
        if let Some(l) = document.scenes[scene_idx]
            .layers
            .iter_mut()
            .find(|l| &l.id == pid)
        {
            l.animations = anims.clone();
        }
    }
    let fade_up = op.fade.unwrap_or(DUCK_FADE_UP);
    let mut joined_op = op.clone();
    joined_op.join = Some(round3(fade_up + gap + 0.05));
    let mut one = duck_once(document, &joined_op)?;
    let layer_one = document.scenes[scene_idx]
        .layers
        .iter()
        .find(|l| l.id == op.layer_id)
        .unwrap();
    if churn_run(layer_one, &document.scenes[scene_idx]).is_some() || one.dips >= report.dips {
        for (pid, anims) in made {
            if let Some(l) = document.scenes[scene_idx]
                .layers
                .iter_mut()
                .find(|l| l.id == pid)
            {
                l.animations = anims;
            }
        }
        return Ok(report);
    }
    let spread = round1(churn_turns.last().unwrap().time - churn_turns[0].time);
    one.joined = Some(format!(
        "a dip per line would turn {}'s level {} times in {spread} s (volume_churn), so the lines share {} {} instead of {} (a given to or fadeUp keeps a dip per line)",
        layer.name,
        churn_turns.len(),
        one.dips,
        if one.dips == 1 { "dip" } else { "dips" },
        report.dips
    ));
    Ok(one)
}

fn duck_fail(msg: impl AsRef<str>) -> AudioPlanError {
    AudioPlanError::Plan(format!("duck_audio: {}", msg.as_ref()))
}

struct AudibleSpan {
    start: f64,
    end: f64,
    layer_id: String,
    layer_name: String,
    layer_volume: f64,
    line_level: Option<f64>,
    voice: Option<f64>,
    unlined: Option<f64>,
    last_word: Option<(String, f64, f64)>,
}

fn duck_once(
    document: &mut Document,
    op: &DuckAudioOp,
) -> Result<DuckAudioReceipt, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == op.scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {} was not found.", op.scene_id)))?;
    let scene = document.scenes[scene_idx].clone();
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == op.layer_id)
        .ok_or_else(|| duck_fail(format!("layer {} was not found.", op.layer_id)))?
        .clone();
    if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video) {
        return Err(duck_fail(format!(
            "\"{}\" is a {} layer and has no sound; duck an audio or video layer.",
            layer.name,
            layer.layer_type.as_str()
        )));
    }
    let fade = op.fade.unwrap_or(DUCK_FADE_DOWN);
    let fade_up = op.fade_up.or(op.fade).unwrap_or(DUCK_FADE_UP);
    if let Some(to) = op.to
        && !(to.is_finite() && (0.0..=1.0).contains(&to))
    {
        return Err(duck_fail(
            "to is the volume during a dip, a number from 0 to 1.",
        ));
    }
    for (label, val) in [("fade", fade), ("fadeUp", fade_up)] {
        if !(val.is_finite() && (0.0..=MAX_FADE_SECONDS).contains(&val)) {
            return Err(duck_fail(format!(
                "{label} is the seconds {} takes, a number from 0 to {MAX_FADE_SECONDS}.",
                if label == "fade" {
                    "each fade down"
                } else {
                    "each fade back up"
                }
            )));
        }
    }
    if op.under.is_empty() {
        return Err(duck_fail(
            "under lists the layers that play over this one, such as a voice-over: under:[\"voice\"].",
        ));
    }

    let piece_ids = fit_piece_ids(&scene, &layer);
    let piece_id_set: HashSet<String> = piece_ids.iter().cloned().collect();
    let mut spans: Vec<AudibleSpan> = Vec::new();
    let mut lines: Vec<(String, String, VoiceLine)> = Vec::new();
    let mut unlined_count = 0usize;
    let mut unmeasured = 0usize;
    let mut untimed: Vec<String> = Vec::new();
    let mut by_words: Vec<String> = Vec::new();
    let mut by_loudness: Vec<String> = Vec::new();
    let mut kept_lines: Vec<(TimeSpan, Layer)> = Vec::new();

    let mut seen_under: HashSet<&str> = HashSet::new();
    for id in &op.under {
        if !seen_under.insert(id.as_str()) {
            continue;
        }
        let other = scene.layers.iter().find(|l| &l.id == id).ok_or_else(|| {
            duck_fail(format!(
                "under: layer {id} was not found in scene {}.",
                scene.id
            ))
        })?;
        if other.id == layer.id || piece_id_set.contains(&other.id) {
            return Err(duck_fail(
                "under: a layer cannot duck under itself (or another piece of its song).",
            ));
        }
        if !matches!(other.layer_type, LayerType::Audio | LayerType::Video) {
            return Err(duck_fail(format!(
                "under: \"{}\" is a {} layer and has no sound.",
                other.name,
                other.layer_type.as_str()
            )));
        }
        if other.volume == 0.0 && !animates_volume(other) {
            continue;
        }
        let kept_here = if op.own_line || op.replace {
            Vec::new()
        } else {
            keep_line_stretches(other)
        };
        if !kept_here.is_empty() {
            for stretch in kept_here {
                kept_lines.push((stretch, other.clone()));
            }
            continue;
        }
        let heard = sound_spans_for(&scene.layers, other, scene.duration);
        let transcript = op.speech.get(&other.id);
        type SpokenSpan = (TimeSpan, Option<(String, f64, f64)>);
        let spoken: Option<Vec<SpokenSpan>> = transcript.and_then(|tr| {
            if tr.words.is_empty() {
                return None;
            }
            let sw = speech_words(&scene, &[other], tr);
            let said: Vec<_> = sw
                .into_iter()
                .filter(|w| {
                    !w.unclear
                        && !plain_word(&w.text).is_empty()
                        && !is_sound_tag(&w.text)
                        && w.end > w.start
                })
                .collect();
            let mut runs: Vec<(f64, f64, (String, f64, f64))> = Vec::new();
            for w in said {
                if let Some(last) = runs.last_mut()
                    && w.start - last.1 < SPEECH_GAP
                {
                    last.1 = last.1.max(w.end);
                    last.2 = (w.text.trim().to_string(), w.start, w.end);
                    continue;
                }
                runs.push((w.start, w.end, (w.text.trim().to_string(), w.start, w.end)));
            }
            let mut out = Vec::new();
            for (rs, re, lw) in runs {
                for sp in &heard {
                    let s = sp.start.max(rs);
                    let e = sp.end.min(re);
                    if e > s {
                        out.push((
                            TimeSpan { start: s, end: e },
                            if re <= sp.end { Some(lw.clone()) } else { None },
                        ));
                    }
                }
            }
            Some(out)
        });
        if spoken.is_some() {
            by_words.push(other.name.clone());
        }
        let range = media_playback_range(other, scene.duration);
        let curve = op.levels.get(&other.id);
        let loud = if spoken.is_some() {
            None
        } else {
            curve
                .zip(range)
                .and_then(|(c, r)| loud_spans(c, other, r, &heard))
        };
        let total_len = |list: &[TimeSpan]| list.iter().map(|s| s.end - s.start).sum::<f64>();
        if let Some(ref l) = loud
            && total_len(l) < total_len(&heard) - 0.05
        {
            by_loudness.push(other.name.clone());
        }
        let mine: Vec<SpokenSpan> = if let Some(sp) = spoken.clone() {
            sp
        } else if let Some(ld) = loud {
            ld.into_iter().map(|s| (s, None)).collect()
        } else {
            heard.iter().copied().map(|s| (s, None)).collect()
        };

        let file_words_in_range: Vec<(String, f64, f64)> = match (&spoken, curve, range) {
            (Some(_), Some(_), Some(r)) if leveled_voice(other) => transcript
                .map(|tr| {
                    tr.words
                        .iter()
                        .filter(|w| {
                            !w.unclear
                                && !is_sound_tag(&w.text)
                                && w.end > r.offset
                                && w.start < r.offset + r.duration
                        })
                        .map(|w| (w.text.clone(), w.start, w.end))
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let measured = if spoken.is_some() && leveled_voice(other) {
            curve
                .and_then(|c| {
                    let ws: Vec<TimeSpan> = file_words_in_range
                        .iter()
                        .map(|&(_, s, e)| TimeSpan { start: s, end: e })
                        .collect();
                    leveled_loudness(c, &ws)
                })
                .or(Some(VOICE_TARGET_LUFS))
        } else {
            curve.zip(range).and_then(|(c, r)| {
                loudness_over(
                    c,
                    &[TimeSpan {
                        start: r.offset,
                        end: r.offset + r.duration,
                    }],
                )
            })
        };
        let gain = db_from_volume(other.volume);
        let heard_at = measured.map(|m| m + gain);

        let said = if file_words_in_range.len() >= 2 {
            match (curve, range) {
                (Some(c), Some(r)) => voice_lines(c, other, r, &file_words_in_range),
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        for vl in &said {
            let txt: String = vl
                .words
                .iter()
                .map(|w| w.0.trim())
                .collect::<Vec<_>>()
                .join(" ");
            lines.push((other.name.clone(), txt, vl.clone()));
        }
        if said.is_empty() {
            if heard_at.is_some() {
                unlined_count += 1;
            } else if !heard.is_empty() {
                unmeasured += 1;
            }
        }
        let line_level = other.voice_level.map(|vl| vl + gain).or(heard_at);
        for (sp, lw) in mine {
            spans.push(AudibleSpan {
                start: sp.start,
                end: sp.end,
                layer_id: other.id.clone(),
                layer_name: other.name.clone(),
                layer_volume: other.volume,
                line_level,
                voice: heard_at,
                unlined: if said.is_empty() { heard_at } else { None },
                last_word: lw,
            });
        }
        if spoken.is_none() && !effective_media_duration(other).is_finite() {
            untimed.push(other.name.clone());
        }
    }

    let doc_cues = document.cues.as_deref().unwrap_or(&[]);
    let sections: Vec<Cue> = section_cues(doc_cues).into_iter().cloned().collect();
    let stop = op.to.is_none() || op.payoff_stop;
    let drops: Vec<f64> = if stop {
        sections
            .iter()
            .filter(|c| is_drop_cue_name(&c.name))
            .map(|c| c.time)
            .collect()
    } else {
        Vec::new()
    };

    let mut first = layer.clone();
    first
        .animations
        .retain(|a| !is_duck_anim(a) && !is_fit_fade_anim(a));
    let own = media_playback_range(&layer, scene.duration);
    let song_curve = op.levels.get(&layer.id);
    let ceiling = song_curve
        .zip(own)
        .and_then(|(c, r)| loudest_heard(c, &first, r));

    let mut clear: Vec<(AudibleSpan, f64)> = Vec::new();
    let mut audible: Vec<AudibleSpan> = Vec::new();
    for span in spans {
        if op.to.is_none()
            && !op.own_line
            && let (Some(c), Some(r), Some(ll)) = (song_curve, own, span.line_level)
            && let Some(under) = heard_loudness(c, &first, r, span.start, span.end, 0.0)
            && let Some(way) = line_ways(LineOverMusicInput {
                line: ll,
                around: None,
                under,
                ceiling,
            })
            && way.lift.short == 0.0
            && way.lift.db <= 0.0
        {
            clear.push((span, round1(ll - under)));
            continue;
        }
        audible.push(span);
    }

    let mut crossed: Vec<(AudibleSpan, f64)> = Vec::new();
    let mut ducked: Vec<AudibleSpan> = Vec::new();
    let mut held_past: Vec<(AudibleSpan, f64)> = Vec::new();
    for span in audible {
        if let Some(&cue) = drops.iter().find(|&&t| t > span.start && t < span.end) {
            if let Some(ref lw) = span.last_word
                && lw.1 < cue
                && lw.2 > cue
                && (lw.2 - span.end).abs() < 1e-6
            {
                held_past.push((
                    AudibleSpan {
                        start: span.start,
                        end: span.end,
                        layer_id: span.layer_id.clone(),
                        layer_name: span.layer_name.clone(),
                        layer_volume: span.layer_volume,
                        line_level: span.line_level,
                        voice: span.voice,
                        unlined: span.unlined,
                        last_word: span.last_word.clone(),
                    },
                    cue,
                ));
                ducked.push(span);
                continue;
            }
            if cue - span.start >= RAMP_MIN + 0.1 {
                ducked.push(AudibleSpan {
                    start: span.start,
                    end: cue,
                    layer_id: span.layer_id.clone(),
                    layer_name: span.layer_name.clone(),
                    layer_volume: span.layer_volume,
                    line_level: span.line_level,
                    voice: span.voice,
                    unlined: span.unlined,
                    last_word: None,
                });
            }
            crossed.push((span, cue));
        } else {
            ducked.push(span);
        }
    }

    let first_piece = scene
        .layers
        .iter()
        .find(|l| l.id == piece_ids[0])
        .unwrap_or(&layer);
    let earlier = if op.replace {
        Vec::new()
    } else {
        earlier_dips(first_piece, scene.duration)
    };
    let inside = |dip: &EarlierDip| -> Vec<TimeSpan> {
        ducked
            .iter()
            .filter(|s| s.start < dip.end && s.end > dip.start)
            .map(|s| TimeSpan {
                start: s.start,
                end: s.end,
            })
            .collect()
    };

    let mut span_inputs: Vec<DuckSpanInput> = ducked
        .iter()
        .map(|s| DuckSpanInput {
            start: s.start,
            end: s.end,
            name: Some(s.layer_name.clone()),
            voice: s.voice,
            unlined: s.unlined,
            earlier: None,
            ramps: None,
        })
        .collect();

    if op.own_line {
        let mut skip = piece_id_set.clone();
        skip.insert(layer.id.clone());
        for dip in &earlier {
            let ins = inside(dip);
            if ins.is_empty() {
                continue;
            }
            for part in outside_spans(dip, &ins) {
                if heard_elsewhere(&scene, &skip, part) {
                    span_inputs.push(DuckSpanInput {
                        start: part.start,
                        end: part.end,
                        name: None,
                        voice: None,
                        unlined: None,
                        earlier: Some(dip.earlier),
                        ramps: Some(dip.ramps),
                    });
                }
            }
        }
    }
    for dip in &earlier {
        if inside(dip).is_empty() {
            span_inputs.push(DuckSpanInput {
                start: dip.start,
                end: dip.end,
                name: None,
                voice: None,
                unlined: None,
                earlier: Some(dip.earlier),
                ramps: Some(dip.ramps),
            });
        }
    }

    let chain = if op.own_line && op.join.is_none() {
        op.to
    } else {
        None
    };
    let section_times: Vec<f64> = sections.iter().map(|c| c.time).collect();
    let mut stretches = duck_stretches(
        &span_inputs,
        fade,
        scene.duration,
        fade_up,
        &section_times,
        op.join.unwrap_or(0.0),
        chain,
    );

    for stretch in &mut stretches {
        if !stretch.only_earlier {
            if let Some(&cue) = drops
                .iter()
                .find(|&&t| t >= stretch.end - 1e-6 && t < stretch.end + fade_up)
            {
                stretch.up_by = Some(stretch.up_by.map_or(cue, |cur| cur.min(cue)));
            }
            if held_past
                .iter()
                .any(|(s, _)| (s.end - stretch.end).abs() < 1e-6)
            {
                let limit = stretch.end + RAMP_MIN;
                stretch.up_by = Some(stretch.up_by.map_or(limit, |cur| cur.min(limit)));
            }
        }
    }

    let music_under = |stretch: &DuckStretch| -> Option<f64> {
        if op.to.is_some() {
            return None;
        }
        let (c, r) = (song_curve?, own?);
        loudness_over(
            c,
            &[TimeSpan {
                start: r.offset + (stretch.start - r.start),
                end: r.offset + (stretch.end - r.start),
            }],
        )
    };

    let depths: Vec<Option<f64>> = stretches
        .iter()
        .map(|s| {
            if s.only_earlier {
                return None;
            }
            let voice = s.voice?;
            let music = music_under(s)?;
            duck_depth(voice, music, volume_at(&first, s.start).max(0.02))
        })
        .collect();
    let measured_depth = depths.iter().flatten().copied().reduce(f64::min);
    let default_to = op.to.or(measured_depth).unwrap_or(0.25);

    let song_pieces_owned: Vec<(Layer, MediaPlaybackRange)> = piece_ids
        .iter()
        .filter_map(|pid| {
            let l = scene.layers.iter().find(|item| &item.id == pid)?;
            let r = media_playback_range(l, scene.duration)?;
            Some((l.clone(), r))
        })
        .collect();
    let song_pieces_refs: Vec<(&Layer, MediaPlaybackRange)> =
        song_pieces_owned.iter().map(|(l, r)| (l, *r)).collect();

    let clears: Vec<(f64, Vec<(usize, f64)>)> = stretches
        .iter()
        .enumerate()
        .map(|(idx, stretch)| {
            if op.to.is_some() || stretch.only_earlier {
                return (f64::INFINITY, Vec::new());
            }
            let mut clear_vol = match (depths[idx], stretch.unlined, music_under(stretch)) {
                (Some(_), Some(u), Some(m)) => round3(volume_from_db(u - VOICE_OVER_BED - m)),
                _ => f64::INFINITY,
            };
            let mut needs = Vec::new();
            if let Some(sc) = song_curve {
                for (li, (_, _, line)) in lines.iter().enumerate() {
                    if line.end <= stretch.start || line.start >= stretch.end {
                        continue;
                    }
                    if let Some(vol) =
                        clear_volume(sc, &song_pieces_refs, line.lufs, line.start, line.end)
                    {
                        clear_vol = clear_vol.min(vol);
                        needs.push((li, vol));
                    }
                }
            }
            (clear_vol, needs)
        })
        .collect();

    let long_dip_ratio = volume_from_db(LONG_DIP_DB);
    struct RecordedDip {
        start: f64,
        end: f64,
        hold: f64,
        names: Vec<String>,
        level: f64,
        earlier: bool,
        held: bool,
        deeper: bool,
    }
    let mut dips: Vec<RecordedDip> = Vec::new();
    let mut buried_indices: Vec<usize> = Vec::new();
    let mut floored = false;

    for (p_idx, pid) in piece_ids.iter().enumerate() {
        let Some(piece_mut) = document.scenes[scene_idx]
            .layers
            .iter_mut()
            .find(|l| &l.id == pid)
        else {
            continue;
        };
        let kept_anims: Vec<Animation> = piece_mut
            .animations
            .iter()
            .filter(|a| !is_duck_anim(a))
            .cloned()
            .collect();
        let mut base = piece_mut.clone();
        base.animations = kept_anims
            .iter()
            .filter(|a| !is_fit_fade_anim(a))
            .cloned()
            .collect();
        let mut added: Vec<Animation> = Vec::new();
        let mut before_vol: Option<f64> = None;

        for (number, stretch) in stretches.iter().enumerate() {
            let ramps = if stretch.only_earlier {
                stretch.ramps.unwrap_or(DipRamps { fade, fade_up })
            } else {
                DipRamps { fade, fade_up }
            };
            let prev = if stretch.chained && number > 0 {
                Some(&stretches[number - 1])
            } else {
                None
            };
            let chained_out = stretches.get(number + 1).is_some_and(|next| next.chained);
            let mut down_start = round3(
                (stretch.start - ramps.fade)
                    .max(stretch.down_from.unwrap_or(0.0))
                    .max(0.0),
            );
            let left = volume_at(&base, down_start);
            let target = if stretch.only_earlier {
                stretch.earlier.unwrap_or(default_to)
            } else {
                op.to.or(depths[number]).or(measured_depth).unwrap_or(0.25)
            };
            let chosen = op.to.is_some() || stretch.only_earlier;
            let long = !chosen && stretch.end - stretch.start > LONG_DIP;
            let gentle = if long {
                target.max(left.min(round3(left * long_dip_ratio)))
            } else {
                target
            };
            let floor = if chosen {
                0.0
            } else {
                round3(left * DIP_FLOOR)
            };
            let clear_cap = clears[number].0;
            let made = if chosen {
                gentle.min(clear_cap).max(floor)
            } else {
                round3(left).min(gentle.min(clear_cap).max(floor))
            };
            let level = match stretch.earlier {
                Some(e) => made.min(e),
                None => made,
            };
            let under_lines: Vec<usize> = clears[number]
                .1
                .iter()
                .filter(|&&(_, v)| v < level)
                .map(|&(li, _)| li)
                .collect();

            let mut down_end = stretch.start;
            if let (Some(pr), Some(bv)) = (prev, before_vol) {
                if level < bv {
                    down_start = round3(pr.start.max(pr.end.min(stretch.start - RAMP_MIN)));
                    down_end = stretch.start;
                } else {
                    down_start = round3(pr.end);
                    down_end = stretch.end.min(stretch.start.max(pr.end + RAMP_MIN));
                }
            }
            let from_vol = match (prev, before_vol) {
                (Some(_), Some(bv)) => bv,
                _ => round3(left),
            };
            added.push(make_volume_anim(
                DUCK_NAME_DOWN,
                down_start,
                (down_end - down_start).max(SHORTEST_ANIM),
                "smooth",
                from_vol,
                level,
            ));
            before_vol = Some(level);

            let mut end = stretch.end;
            if !chained_out && stretch.end < scene.duration - SHORTEST_ANIM {
                let by = stretch.up_by.unwrap_or(f64::INFINITY);
                let up_start = if by.is_finite() {
                    stretch.start.max(stretch.end.min(by - RAMP_MIN))
                } else {
                    stretch.end
                };
                end = round3(scene.duration.min(stretch.end + ramps.fade_up).min(by));
                let to_vol = round3(volume_at(&base, end));
                added.push(make_volume_anim(
                    DUCK_NAME_UP,
                    up_start,
                    (end - up_start).max(SHORTEST_ANIM),
                    "smooth",
                    level,
                    to_vol,
                ));
            }
            if p_idx == 0 {
                let names = if !stretch.names.is_empty() {
                    stretch.names.clone()
                } else if stretch.only_earlier {
                    vec!["earlier".to_string()]
                } else {
                    Vec::new()
                };
                dips.push(RecordedDip {
                    start: down_start,
                    end: round3(end),
                    hold: stretch.end,
                    names,
                    level,
                    earlier: stretch.only_earlier,
                    held: !stretch.only_earlier && level > target,
                    deeper: !stretch.only_earlier && level < gentle && under_lines.is_empty(),
                });
                for li in under_lines {
                    if !buried_indices.contains(&li) {
                        buried_indices.push(li);
                    }
                }
                if clear_cap < level {
                    floored = true;
                }
            }
        }

        let mut level_layer = base.clone();
        level_layer.animations.extend(added.clone());
        let mut final_anims: Vec<Animation> = kept_anims
            .into_iter()
            .map(|mut anim| {
                if anim.name() == FIT_NAME_IN {
                    if let Animation::Custom(ref mut t) = anim {
                        let target = round3(volume_at(&level_layer, t.start + t.duration));
                        t.to.insert("volume".to_string(), serde_json::json!(target));
                    }
                } else if anim.name() == FIT_NAME_OUT
                    && let Animation::Custom(ref mut t) = anim
                {
                    let target = round3(volume_at(&level_layer, t.start));
                    t.from
                        .insert("volume".to_string(), serde_json::json!(target));
                }
                anim
            })
            .collect();
        final_anims.extend(added);
        piece_mut.animations = final_anims;
    }

    let covered: Vec<&Cue> = sections
        .iter()
        .filter(|cue| {
            !held_past.iter().any(|(_, t)| (*t - cue.time).abs() < 1e-9)
                && dips
                    .iter()
                    .any(|dip| dip.start <= cue.time + 1e-6 && cue.time < dip.hold)
        })
        .collect();
    let apart: Vec<&Cue> = sections
        .iter()
        .filter(|cue| {
            !covered.iter().any(|c| c.name == cue.name)
                && stretches
                    .iter()
                    .any(|s| s.up_by.is_some_and(|u| (u - cue.time).abs() < 1e-9))
        })
        .collect();

    let mut payoff_notes: Vec<String> = Vec::new();
    for (span, cue) in &crossed {
        let song_at = song_curve.and_then(|sc| {
            let vals: Vec<f64> = song_pieces_refs
                .iter()
                .filter_map(|&(p, r)| heard_loudness(sc, p, r, *cue, span.end, 0.0))
                .collect();
            energy_mean(&vals)
        });
        let over = match (span.line_level, song_at) {
            (Some(ll), Some(sa)) => Some(round1(ll - sa)),
            _ => None,
        };
        let factor = over
            .filter(|&o| o < VOICE_OVER_BED)
            .map(|o| volume_from_db(VOICE_OVER_BED - o));
        let mut text = format!(
            "the dip under {} ends by the song's drop at {} s, so the drop plays at full",
            span.layer_name,
            round3(*cue)
        );
        if let Some(o) = over {
            text.push_str(&format!(
                "; {} is {} LU over the song there (measured)",
                span.layer_name,
                signed_str(o)
            ));
        }
        if let Some(f) = factor {
            text.push_str(&format!(
                ": volume {} on {} (x{}) lifts it {VOICE_OVER_BED} LU over",
                round2(span.layer_volume * f),
                span.layer_name,
                round2(f)
            ));
        }
        if !payoff_notes.contains(&text) {
            payoff_notes.push(text);
        }
    }

    let updated_layer = document.scenes[scene_idx]
        .layers
        .iter()
        .find(|l| l.id == op.layer_id)
        .unwrap();
    for (span, cue) in &held_past {
        let before_lufs = song_curve.zip(own).and_then(|(sc, r)| {
            heard_loudness(sc, updated_layer, r, span.end - RISE_WINDOW, span.end, 0.0)
        });
        let after_lufs = song_curve.zip(own).and_then(|(sc, r)| {
            heard_loudness(
                sc,
                updated_layer,
                r,
                span.end + RAMP_MIN,
                span.end + RAMP_MIN + RISE_WINDOW,
                0.0,
            )
        });
        let rise_part = match (before_lufs, after_lufs) {
            (Some(b), Some(a)) => format!(
                ": {} LU ({} to {} LUFS, {RISE_WINDOW} s each side, measured)",
                signed_str(round1(a - b)),
                round1(b),
                round1(a)
            ),
            _ => " (not measured)".to_string(),
        };
        let word_text = span.last_word.as_ref().map(|w| w.0.as_str()).unwrap_or("");
        payoff_notes.push(format!(
            "the dip under {} holds to the end of its last word \"{word_text}\" at {} s, {} s past the song's drop at {} s, then comes up in {RAMP_MIN} s{rise_part}",
            span.layer_name,
            round3(span.end),
            round2(span.end - *cue),
            round3(*cue)
        ));
    }

    let mut ways_list: Vec<String> = Vec::new();
    if !op.own_line {
        let mut all_spans: Vec<&AudibleSpan> = crossed
            .iter()
            .map(|(s, _)| s)
            .chain(ducked.iter())
            .chain(clear.iter().map(|(s, _)| s))
            .collect();
        all_spans.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut seen_way: Vec<(&str, f64)> = Vec::new();
        for sp in all_spans {
            if seen_way
                .iter()
                .any(|&(id, s)| id == sp.layer_id && (s - sp.start).abs() < 1e-9)
            {
                continue;
            }
            if let (Some(sc), Some(r), Some(ll)) = (song_curve, own, sp.line_level)
                && let Some(under) = heard_loudness(sc, &first, r, sp.start, sp.end, 0.0)
                && let Some(w) = line_ways(LineOverMusicInput {
                    line: ll,
                    around: None,
                    under,
                    ceiling,
                })
            {
                seen_way.push((&sp.layer_id, sp.start));
                ways_list.push(format!(
                    "{} {}-{} s: {}",
                    sp.layer_name,
                    round3(sp.start),
                    round3(sp.end),
                    ways_text(&w, round3(volume_at(&first, sp.start)))
                ));
            }
        }
    }

    let held_count = dips.iter().filter(|d| d.held).count();
    let deeper_count = dips.iter().filter(|d| d.deeper).count();
    let promise = measured_depth.is_some()
        && (!lines.is_empty() || unlined_count > 0)
        && unmeasured == 0
        && !floored;
    let made_levels: Vec<f64> = dips
        .iter()
        .filter(|d| !d.earlier)
        .map(|d| d.level)
        .collect();
    let headline = op.to.unwrap_or_else(|| {
        if !made_levels.is_empty() {
            made_levels.iter().copied().fold(f64::INFINITY, f64::min)
        } else if !dips.is_empty() {
            dips.iter().map(|d| d.level).fold(f64::INFINITY, f64::min)
        } else {
            default_to
        }
    });

    let summary_dips: Vec<(f64, f64, Vec<String>, f64)> =
        if stretches.iter().any(|s| s.chained) && !made_levels.is_empty() {
            dips.iter()
                .filter(|d| !d.earlier)
                .map(|d| (d.start, d.end, d.names.clone(), d.level))
                .collect()
        } else {
            dips.iter()
                .map(|d| (d.start, d.end, d.names.clone(), d.level))
                .collect()
        };

    let summary = if dips.is_empty() && (!clear.is_empty() || !kept_lines.is_empty()) {
        let a = if !kept_lines.is_empty() {
            "keep_line already set it under the kept lines"
        } else {
            ""
        };
        let sep = if !kept_lines.is_empty() && !clear.is_empty() {
            "; "
        } else {
            ""
        };
        let b = if !clear.is_empty() {
            "every line is clear of it as it plays"
        } else {
            ""
        };
        format!("{} is not ducked: {a}{sep}{b}", layer.name)
    } else {
        duck_summary(&layer.name, headline, &summary_dips)
    };

    let final_to =
        if !dips.is_empty() && dips.iter().all(|d| (d.level - dips[0].level).abs() < 1e-12) {
            dips[0].level
        } else {
            headline
        };

    let mut receipt_ways = None;
    if !ways_list.is_empty() {
        let mut shown: Vec<String> = ways_list.iter().take(3).cloned().collect();
        if ways_list.len() > 3 {
            shown.push(format!("+{} more", ways_list.len() - 3));
        }
        receipt_ways = Some(shown);
    }

    Ok(DuckAudioReceipt {
        layer: layer.name.clone(),
        to: final_to,
        dips: dips.len(),
        summary,
        pieces: (piece_ids.len() > 1).then_some(piece_ids.len()),
        times: (!dips.is_empty()).then(|| {
            dips.iter()
                .take(MAX_REPORTED_DIPS)
                .map(|d| [d.start, d.end])
                .collect()
        }),
        more: dips.len().checked_sub(MAX_REPORTED_DIPS).filter(|&n| n > 0),
        words: (!by_words.is_empty()).then(|| {
            let shown: Vec<&str> = by_words.iter().take(3).map(String::as_str).collect();
            let extra = if by_words.len() > 3 {
                format!(" +{}", by_words.len() - 3)
            } else {
                String::new()
            };
            format!(
                "dips follow the words {}{extra} say{} (pauses under {SPEECH_GAP} s stay ducked), not {}",
                shown.join(", "),
                if by_words.len() == 1 { "s" } else { "" },
                if by_words.len() == 1 {
                    "its clip"
                } else {
                    "their clips"
                }
            )
        }),
        loud: (!by_loudness.is_empty()).then(|| {
            let shown: Vec<&str> = by_loudness.iter().take(3).map(String::as_str).collect();
            let extra = if by_loudness.len() > 3 {
                format!(" +{}", by_loudness.len() - 3)
            } else {
                String::new()
            };
            format!(
                "dips follow when {}{extra} {} loud (over {LOUD_LUFS} LUFS, measured), not {}",
                shown.join(", "),
                if by_loudness.len() == 1 { "is" } else { "are" },
                if by_loudness.len() == 1 {
                    "its clip"
                } else {
                    "their clips"
                }
            )
        }),
        depth: (measured_depth.is_some()
            && op.to.is_none()
            && held_count == 0
            && deeper_count == 0)
            .then(|| format!("music {VOICE_OVER_MUSIC} LU under the voice (measured)")),
        held: (held_count > 0).then(|| {
            format!(
                "{held_count} {} over {LONG_DIP} s {} within {} dB of the music's level{}",
                if held_count == 1 { "dip" } else { "dips" },
                if held_count == 1 { "stays" } else { "stay" },
                -LONG_DIP_DB,
                if promise {
                    format!(", each line still {VOICE_OVER_BED} LU or more over it (measured)")
                } else {
                    String::new()
                }
            )
        }),
        deeper: (deeper_count > 0).then(|| {
            format!(
                "{deeper_count} {} {} deeper so each line in {} is {VOICE_OVER_BED} LU or more over the music (measured)",
                if deeper_count == 1 { "dip" } else { "dips" },
                if deeper_count == 1 { "goes" } else { "go" },
                if deeper_count == 1 { "it" } else { "them" }
            )
        }),
        quiet: (!buried_indices.is_empty()).then(|| {
            let shown: Vec<String> = buried_indices
                .iter()
                .take(2)
                .map(|&li| {
                    let (lname, txt, _) = &lines[li];
                    let clip = if txt.chars().count() > 40 {
                        format!("{}...", txt.chars().take(40).collect::<String>())
                    } else {
                        txt.clone()
                    };
                    format!("\"{clip}\" ({lname})")
                })
                .collect();
            let extra = if buried_indices.len() > 2 {
                format!(" +{}", buried_indices.len() - 2)
            } else {
                String::new()
            };
            format!(
                "{}{extra} {} under {VOICE_OVER_BED} LU over the music with the dip at its floor ({DIP_FLOOR} of the music's level): raise that voice's volume, or split the line into its own clip so the export levels it alone",
                shown.join(", "),
                if buried_indices.len() == 1 {
                    "stays"
                } else {
                    "stay"
                }
            )
        }),
        payoff: (!payoff_notes.is_empty()).then(|| {
            payoff_notes
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join(" · ")
        }),
        clear: (!clear.is_empty()).then(|| {
            let shown: Vec<String> = clear
                .iter()
                .take(3)
                .map(|(sp, over)| {
                    format!(
                        "{} {}-{} s ({} LU)",
                        sp.layer_name,
                        round3(sp.start),
                        round3(sp.end),
                        signed_str(*over)
                    )
                })
                .collect();
            let extra = if clear.len() > 3 {
                format!(" +{}", clear.len() - 3)
            } else {
                String::new()
            };
            format!(
                "no dip under {}{extra}: already {VOICE_OVER_BED} LU or more over the song as it plays there (measured; ways: no dip needed); to:<volume> dips anyway",
                shown.join(", ")
            )
        }),
        kept_lines: (!kept_lines.is_empty()).then(|| {
            let shown: Vec<String> = kept_lines
                .iter()
                .take(3)
                .map(|(sp, other)| {
                    let end = sp.end.min(scene.duration);
                    let at = (sp.start + end) / 2.0;
                    let now = round3(volume_at(updated_layer, at));
                    let how = if now <= 0.001 {
                        "music out".to_string()
                    } else if now >= round3(volume_at(&first, at)) - 0.001 {
                        if other.voice_level.is_some_and(f64::is_finite) {
                            "song untouched, line lifted".to_string()
                        } else {
                            "song untouched".to_string()
                        }
                    } else {
                        format!("music at {now}")
                    };
                    format!(
                        "{} {}-{} s ({how})",
                        other.name,
                        round3(sp.start),
                        round3(end)
                    )
                })
                .collect();
            let extra = if kept_lines.len() > 3 {
                format!(" +{}", kept_lines.len() - 3)
            } else {
                String::new()
            };
            format!(
                "keep_line set the music under {}{extra}, measured: kept; keep_line on that line again, or duck_audio {{replace:true}}, changes it",
                shown.join(", ")
            )
        }),
        ways: receipt_ways,
        sections: (!apart.is_empty()).then(|| {
            let shown: Vec<String> = apart
                .iter()
                .take(3)
                .map(|c| format!("{} at {} s", c.name, round3(c.time)))
                .collect();
            format!(
                "dips kept apart at the song's {}, so it is heard at full",
                shown.join(", ")
            )
        }),
        warning: (!covered.is_empty()).then(|| {
            let shown: Vec<String> = covered
                .iter()
                .take(3)
                .map(|c| format!("{} at {} s", c.name, round3(c.time)))
                .collect();
            format!(
                "a dip covers the song's {}: the change is heard muffled under the voice; move the line off it, or end the line before it",
                shown.join(", ")
            )
        }),
        note: (!untimed.is_empty()).then(|| {
            let shown: Vec<&str> = untimed.iter().take(3).map(String::as_str).collect();
            format!(
                "{}: length unknown, so ducked to the scene's end; set mediaSourceDuration (the duration import answers) or mediaDuration, then run duck_audio again",
                shown.join(", ")
            )
        }),
        joined: None,
    })
}

fn default_voice_target_lufs() -> f64 {
    VOICE_TARGET_LUFS
}

/// Options for [`auto_mix_plan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMixOptions {
    /// Measured integrated loudness (LUFS) for voice layers, keyed by layer ID.
    #[serde(default)]
    pub voice_lufs: HashMap<String, f64>,
    /// Measured integrated loudness (LUFS) for music layers, keyed by layer ID.
    #[serde(default)]
    pub music_lufs: HashMap<String, f64>,
    /// Layer IDs whose volume is explicitly locked by the caller (left untouched).
    #[serde(default)]
    pub locked_layers: HashSet<String>,
    /// Optional speech intervals per voice layer ID (falls back to audible ranges).
    #[serde(default)]
    pub speech_spans: HashMap<String, Vec<TimeSpan>>,
    /// Target voice loudness in LUFS (defaults to `VOICE_TARGET_LUFS`, -16.0 LUFS).
    #[serde(default = "default_voice_target_lufs")]
    pub target_voice_lufs: f64,
}

impl Default for AutoMixOptions {
    fn default() -> Self {
        Self {
            voice_lufs: HashMap::new(),
            music_lufs: HashMap::new(),
            locked_layers: HashSet::new(),
            speech_spans: HashMap::new(),
            target_voice_lufs: VOICE_TARGET_LUFS,
        }
    }
}

/// Receipt returned by [`auto_mix_plan`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMixReceipt {
    pub leveled_voices: Vec<(String, f64)>,
    pub leveled_music: Vec<(String, f64)>,
    pub ducked_music: Vec<String>,
    pub notes: Vec<String>,
}

fn is_layer_volume_locked(layer: &Layer, locked_ids: &HashSet<String>) -> bool {
    locked_ids.contains(&layer.id)
        || layer
            .extra
            .get("volumeLocked")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
}

fn is_sfx_layer(layer: &Layer) -> bool {
    let lower_id = layer.id.to_ascii_lowercase();
    let lower_name = layer.name.to_ascii_lowercase();
    ["sfx-", "hit-", "flash-", "whoosh-", "riser-"]
        .iter()
        .any(|p| lower_id.starts_with(p) || lower_name.starts_with(p))
}

fn spans_overlap(a: &[TimeSpan], b: &[TimeSpan]) -> bool {
    a.iter().any(|sa| {
        b.iter()
            .any(|sb| sa.start < sb.end - 0.01 && sb.start < sa.end - 0.01)
    })
}

/// Pure deterministic automatic mix pass for a scene:
/// 1. Levels unlocked voice layers toward `VOICE_TARGET_LUFS` (-16 LUFS).
/// 2. Sets unlocked music beds relative to speech via `line_over_music`.
/// 3. Applies anti-churn `apply_duck_audio` wherever speech and music overlap.
pub fn auto_mix_plan(
    document: &mut Document,
    scene_id: &str,
    options: &AutoMixOptions,
) -> Result<AutoMixReceipt, AudioPlanError> {
    let Some(scene_idx) = document.scenes.iter().position(|s| s.id == scene_id) else {
        return Err(AudioPlanError::Plan(format!(
            "scene \"{scene_id}\" not found for auto_mix_plan"
        )));
    };
    let mut receipt = AutoMixReceipt::default();
    let target_lufs = if options.target_voice_lufs.is_finite() {
        options.target_voice_lufs
    } else {
        VOICE_TARGET_LUFS
    };

    let scene_duration = document.scenes[scene_idx].duration;
    let scene_snapshot = document.scenes[scene_idx].clone();
    let mut voice_ids: Vec<(String, Vec<TimeSpan>)> = Vec::new();
    let mut music_ids: Vec<(String, Vec<TimeSpan>)> = Vec::new();

    for layer in &mut document.scenes[scene_idx].layers {
        let locked = is_layer_volume_locked(layer, &options.locked_layers);
        let has_words = options.speech_spans.contains_key(&layer.id)
            || options.voice_lufs.contains_key(&layer.id);
        let is_music = crate::common::is_music_layer(layer, &scene_snapshot, None, has_words);
        let is_audio_like = matches!(layer.layer_type, LayerType::Audio | LayerType::Video);
        if !is_audio_like || is_sfx_layer(layer) {
            continue;
        }
        let spans = options
            .speech_spans
            .get(&layer.id)
            .cloned()
            .unwrap_or_else(|| {
                audible_ranges(&scene_snapshot.layers, layer, scene_duration)
                    .into_iter()
                    .map(|r| TimeSpan {
                        start: r.start,
                        end: r.end,
                    })
                    .collect()
            });
        let active_spans = if spans.is_empty() && scene_duration > 0.0 {
            vec![TimeSpan {
                start: 0.0,
                end: scene_duration,
            }]
        } else {
            spans
        };

        if is_music {
            if !locked {
                music_ids.push((layer.id.clone(), active_spans));
            }
            continue;
        }

        let is_voice = matches!(layer.layer_type, LayerType::Audio)
            || options.voice_lufs.contains_key(&layer.id)
            || options.speech_spans.contains_key(&layer.id);
        if !is_voice {
            continue;
        }

        voice_ids.push((layer.id.clone(), active_spans));
        if locked {
            continue;
        }
        if let Some(&measured) = options.voice_lufs.get(&layer.id)
            && let Some(gain_db) = level_gain(measured, target_lufs, MAX_LEVEL_DB)
        {
            layer.voice_level = Some(round1(target_lufs));
            layer.voice_lift = Some(gain_db);
            receipt.leveled_voices.push((layer.id.clone(), gain_db));
            if gain_db.abs() > 0.05 {
                receipt.notes.push(format!(
                    "voice {} leveled {:+.1} dB toward {:.1} LUFS",
                    layer.name, gain_db, target_lufs
                ));
            }
        }
    }

    let has_voice = !voice_ids.is_empty();
    let mut duck_jobs: Vec<(String, Vec<String>)> = Vec::new();

    for (music_id, music_spans) in music_ids {
        let under: Vec<String> = voice_ids
            .iter()
            .filter(|(_, v_spans)| spans_overlap(&music_spans, v_spans))
            .map(|(vid, _)| vid.clone())
            .collect();

        if has_voice
            && let Some(layer) = document.scenes[scene_idx]
                .layers
                .iter_mut()
                .find(|l| l.id == music_id)
        {
            // Never silently unmute a muted music layer (volume <= 0.0).
            if layer.volume <= 0.0 {
                continue;
            }
            let new_vol = if let Some(&m_lufs) = options.music_lufs.get(&music_id) {
                let result = line_over_music(
                    LineOverMusicInput {
                        line: target_lufs,
                        around: Some(m_lufs),
                        under: m_lufs,
                        ceiling: None,
                    },
                    None,
                    false,
                );
                if let Some(res) = result
                    && res.dip_db.is_finite()
                {
                    (layer.volume * 10f64.powf(res.dip_db / 20.0)).clamp(DIP_FLOOR, 1.0)
                } else {
                    BED_VOLUME
                }
            } else if layer.volume >= 0.99 {
                BED_VOLUME
            } else {
                layer.volume
            };
            let rounded = (new_vol * 1000.0).round() / 1000.0;
            if (rounded - layer.volume).abs() > 1e-4 {
                layer.volume = rounded;
                receipt.leveled_music.push((music_id.clone(), rounded));
                receipt.notes.push(format!(
                    "music {} set to bed volume {:.2} under speech",
                    layer.name, rounded
                ));
            }
        }

        if !under.is_empty() {
            duck_jobs.push((music_id, under));
        }
    }

    for (music_id, under) in duck_jobs {
        let op = DuckAudioOp {
            scene_id: scene_id.to_string(),
            layer_id: music_id.clone(),
            under,
            to: None,
            fade: None,
            fade_up: None,
            replace: true,
            own_line: false,
            payoff_stop: false,
            join: None,
            speech: HashMap::new(),
            levels: HashMap::new(),
        };
        apply_duck_audio(document, &op)?;
        receipt.ducked_music.push(music_id);
    }

    Ok(receipt)
}
