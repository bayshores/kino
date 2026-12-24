//! Music fitting (`fit_music`), music section/key/join mapping (`musicMap`), song event
//! snapping & ring endings (`songEvents`), song editing moves (`song_move`), and limiter
//! peak trimming (`peakTrim`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;

use kino_anim::{
    MediaPlaybackRange, animates_speed, animates_volume, constant_speed, enabled_animations,
    is_remapped, is_reversed, media_playback_range, media_scene_time, media_sound_time, volume_at,
};
use kino_schema::{
    Animation, AudioFxRack, Cue, CueKind, DelayFx, Document, Layer, LayerType, MediaPitch, Rhythm,
    Scene, create_layer_with_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AudioPlanError;
use crate::beats::{BeatAnalysis, CONFIDENT, SongSection, bar_grid, bar_index_at, bar_of};
use crate::common::{
    RemoveCuesFilter, TAIL_FADE, anim_duration, anim_touches_volume, audible_ranges, churn_run,
    fit_music_head, is_effect, is_music_layer, layer_enabled, make_cue, make_lowpass_anim,
    make_speed_anim, make_volume_anim, median_f64, new_id, round1, round2, round3, set_anim_id,
    set_fit_music_head, shown_with_groups, split_media_layer_in_place, with_cues,
};
use crate::mix::{BarLineMark, FIT_NAME_IN, FIT_NAME_OUT, kept_lines_of};
use crate::phrase_cut::{PhraseCut, RING_LEAST, follow, plan_phrases, straighten};
pub use crate::song_data::{SongBars, SongLastBar, SongSeam, SongShape};

// ---------------------------------------------------------------- Fit-music constants

const EPS: f64 = 1e-6;
const CUT_SLACK: f64 = 0.05;
const RUN_UP_BARS: usize = 16;
const FADE_OUT_MAX: f64 = 4.0;
const LEAD_SHARE: f64 = 0.45;
const JOIN_LEAD: f64 = 0.002;
const HIT_LEAD: f64 = -0.012;
const HIT_LEAD_MIN: usize = 8;
const END_FADE_MIN: f64 = 0.05;
const JOIN_FADE_HIT: f64 = 0.003;
const JOIN_FADE_LINE: f64 = 0.005;
const JOIN_FADE_OUT: f64 = 0.005;
const LATE_HEARD: f64 = 0.06;
const GROUP_BARS: usize = 4;
const SILENCE_BARS: usize = 2;
const LATE_START: f64 = 0.05;
const TAKE_PHRASE: f64 = 0.25;
pub const RING_HOLD: f64 = 0.04;
/// The name of the fade that rings a hit out to the end.
const RING_NAME: &str = "Ring";
pub const RING_MIN: f64 = 0.3;
pub const RING_MAX: f64 = 1.2;
pub const RING_EASE: &str = "quart-out";
/// How long the echo of a song's last hit is heard, and how far after the hit the video ends.
pub const ECHO_MIN: f64 = 1.8;
const ECHO_MAX: f64 = 1.95;
/// The piece of the song that echoes: from just before the hit, this long.
const ECHO_LEAD: f64 = 0.02;
const ECHO_PIECE: f64 = 0.24;
/// An echo alone reads quieter than the hit it follows.
const ECHO_LIFT: f64 = 1.2;
/// What each second the video's end has to move takes off a hit's weight when hits are ranked.
const END_MOVE_COST: f64 = 0.1;
/// The id a ring's echo starts with; the hit's time in ms and the scene follow.
const ECHO_ID: &str = "song-ring-";

// Music map constants
const ENERGY_RANGE: f64 = 24.0;
const MIN_SECTION_BARS: usize = 2;
const ON_BAR: f64 = 0.06;
const FADE_OK: f64 = 0.003;
const VOCAL_SHARE: f64 = 0.5;
const SOME_VOCAL_SHARE: f64 = 0.15;
const MAX_MAP_LINES: usize = 15;

/// Where a piece enters that is the song's last chord.
const LAST_CHORD: &str = "the last chord";

const NOTES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];
const MAJOR_PROFILE: [f64; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];
const MINOR_PROFILE: [f64; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.6, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

// Song event constants
pub const STRONG_WEIGHT: f64 = 0.5;
pub const HIT_SPAN: f64 = 2.0;
const ON_LINE: f64 = 0.06;
const MIN_SHOT: f64 = 0.067;
const EDGE_TOL: f64 = 0.002;

// Song move constants
pub const SONG_MOVE_NAMES: [&str; 6] = [
    "gap",
    "stutter",
    "reverse",
    "muffle",
    "tape_stop",
    "echo_out",
];
pub const MOVE_FADE: f64 = 0.004;
const SNAP_FRAMES: f64 = 3.0;
const ECHO_FEEDBACK: f64 = 0.5;
const ECHO_FIRST_HZ: f64 = 8000.0;
const ECHO_FLOOR_DB: f64 = -36.0;
pub const MUFFLE_HZ: f64 = 450.0;
const MUFFLE_CLOSE: f64 = 0.06;
const MUFFLE_OPEN: f64 = 0.015;
const TAPE_FADE_SHARE: f64 = 0.25;
const MAX_SLICES: usize = 16;
const MIN_PIECE: f64 = 1.0 / 60.0;
const FAST_CUTS: usize = 2;
const CALM_CUTS: usize = 1;
const DROP_WEIGHT: f64 = 0.6;
pub const MAX_PASS_MOVES: usize = 4;

// Peak trim constants
pub const PEAK_NAME_DOWN: &str = "Peak down";
pub const PEAK_NAME_HOLD: &str = "Peak hold";
pub const PEAK_NAME_UP: &str = "Peak up";
pub const PEAK_RAMP: f64 = 0.05;
const WHOLE_MARGIN: f64 = 0.3;
const PEAK_STEP: f64 = 0.01;
const FOLLOW_REACH: f64 = 10.0;
const FOLLOW_PIECES: usize = 40;
const MOST_SHARE: f64 = 0.5;
const MIN_CAUSE_FACTOR: f64 = 0.3;
/// The most a sound effect gives way before the music under it is turned down too.
const EFFECT_GIVES: f64 = 0.5;

// ---------------------------------------------------------------- Data structures

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FitMusicPlanKind {
    Stretch,
    Stop,
    Recut,
    /// Whole phrases to the song's own last chord; the picture follows the song (`phrase_cut`).
    Phrases,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FitMusicPiece {
    pub from: f64,
    pub to: f64,
    pub at: f64,
    pub fade_in: f64,
    pub fade_out: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_ease: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacedSection {
    pub at: f64,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RingPlan {
    pub at: f64,
    pub kind: String,
    pub tail: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferPlan {
    pub at: f64,
    pub kind: String,
    pub frames: i64,
    #[serde(default)]
    pub blocked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongEndingPlan {
    pub end: f64,
    #[serde(default)]
    pub taken: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring: Option<RingPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<OfferPlan>,
    #[serde(default)]
    pub song_offset: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayoffPlan {
    pub payoff: f64,
    pub groups: usize,
    pub fade: f64,
    pub one_group: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_seconds: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopFacts {
    pub stop: f64,
    pub drop_from: f64,
    pub bars: Option<usize>,
    pub ending: Option<f64>,
}

/// Output of `plan_fit_music`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FitMusicPlan {
    pub pieces: Vec<FitMusicPiece>,
    pub sections: Vec<PlacedSection>,
    pub ending: Option<f64>,
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<StopFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close: Option<SongEndingPlan>,
    /// How the picture follows the song (plan "phrases").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<PhraseCut>,
}

/// Input to `plan_fit_music`.
#[derive(Debug, Clone, PartialEq)]
pub struct FitMusicPlanInput {
    pub sections: Vec<SongSection>,
    pub seams: Vec<SongSeam>,
    pub seconds: f64,
    pub whole: bool,
    pub bar: f64,
    pub beat: f64,
    pub downbeat: f64,
    pub payoff: f64,
    pub turn: Option<f64>,
    pub end: f64,
    pub bars: Option<SongBars>,
    pub drop: Option<f64>,
    pub plan: FitMusicPlanKind,
    pub pinned: bool,
    pub roomy: Option<PayoffPlan>,
    pub free: bool,
    pub floor: f64,
    pub fps: f64,
}

/// Operation parameters for `fit_music`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FitMusicOp {
    pub scene_id: String,
    pub layer_id: String,
    #[serde(default)]
    pub payoff: Option<f64>,
    #[serde(default)]
    pub turn: Option<f64>,
    #[serde(default)]
    pub end: Option<f64>,
    #[serde(default)]
    pub plan: Option<FitMusicPlanKind>,
    #[serde(default)]
    pub recut: bool,
    #[serde(default)]
    pub drop: Option<f64>,
    #[serde(default)]
    pub pinned: Option<String>,
    pub shape: SongShape,
    pub analysis: BeatAnalysis,
}

/// Receipt returned by `apply_fit_music`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FitMusicReceipt {
    pub layer: String,
    pub pieces: usize,
    pub plays: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payoff: Option<String>,
    pub sections: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ending: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rhythm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plans: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<String>>,
}

// ---------------------------------------------------------------- Fit-music implementation

pub(crate) fn fit_fail(msg: impl AsRef<str>) -> AudioPlanError {
    AudioPlanError::Plan(format!("fit_music: {}", msg.as_ref()))
}

#[derive(Debug, Clone)]
pub(crate) struct SectionPart {
    pub(crate) kind: String,
    pub(crate) at: f64,
    pub(crate) heard: f64,
    pub(crate) weight: Option<f64>,
}

pub(crate) fn place_sections(
    parts: &[SectionPart],
    seams: &[SongSeam],
    pieces: &[FitMusicPiece],
    payoff: f64,
    turn: Option<f64>,
) -> Vec<PlacedSection> {
    let mut all_parts: Vec<SectionPart> = parts.to_vec();
    for s in seams {
        if s.at.is_finite() && !s.kind.is_empty() {
            all_parts.push(SectionPart {
                kind: s.kind.clone(),
                at: s.at,
                heard: s.at,
                weight: s.weight,
            });
        }
    }
    let full = |idx: usize, p: &FitMusicPiece| p.from + if idx == 0 { 0.0 } else { p.fade_in };
    let plays = |idx: usize, p: &FitMusicPiece, t: f64| t >= full(idx, p) - EPS && t < p.to - EPS;

    let mut placed = Vec::new();
    for part in all_parts {
        let mut owners: Vec<usize> = pieces
            .iter()
            .enumerate()
            .filter(|&(i, p)| plays(i, p, part.heard))
            .map(|(i, _)| i)
            .collect();
        if owners.is_empty() {
            owners = pieces
                .iter()
                .enumerate()
                .filter(|&(i, p)| plays(i, p, part.at) && part.heard < p.to)
                .map(|(i, _)| i)
                .collect();
        }
        for i in owners {
            let p = &pieces[i];
            let offset = p.at - p.from;
            let at = round3(part.heard.max(full(i, p)) + offset);
            let label = if part.kind == "drop" && (part.at + offset - payoff).abs() < 0.01 {
                Some("payoff".to_string())
            } else if part.kind == "drop"
                && turn.is_some_and(|t| (part.at + offset - t).abs() < 0.01)
            {
                Some("turn".to_string())
            } else {
                None
            };
            placed.push(PlacedSection {
                at,
                kind: part.kind.clone(),
                weight: part.weight.filter(|v| v.is_finite()),
                label,
            });
        }
    }
    placed
}

/// Default payoff time and drop group budget for a video of `length` seconds (`payoffPlan`).
pub fn payoff_plan(length: f64, bar: f64, drop_seconds: Option<f64>) -> PayoffPlan {
    if length.is_nan() || length <= 0.0 {
        return PayoffPlan {
            payoff: 0.0,
            groups: 0,
            fade: 0.0,
            one_group: None,
            section_seconds: None,
        };
    }
    if bar.is_nan() || bar <= 0.0 {
        return PayoffPlan {
            payoff: round3(length * 0.75),
            groups: 0,
            fade: 0.0,
            one_group: None,
            section_seconds: None,
        };
    }
    let group = GROUP_BARS as f64 * bar;
    let fade_of = |count: usize| {
        if count <= 1 {
            bar
        } else {
            FADE_OUT_MAX.min(2.0 * bar)
        }
    };
    let lead = |count: usize| length - fade_of(count) - count as f64 * group;
    let floor = length * LEAD_SHARE;
    let most = match drop_seconds {
        Some(ds) if ds > 0.0 => ((ds / group + EPS).floor() as usize).max(1),
        _ => ((length / group).floor() as usize).max(1),
    };
    let mut groups = 1usize;
    for count in 2..=most {
        if lead(count) >= floor - EPS {
            groups = count;
        }
    }
    if lead(groups) >= floor - EPS {
        let payoff = round3((length * 0.75).min(lead(groups)));
        return PayoffPlan {
            payoff,
            groups,
            fade: fade_of(groups),
            one_group: Some(payoff),
            section_seconds: None,
        };
    }
    PayoffPlan {
        payoff: round3((length * 0.75).min(floor)),
        groups: 0,
        fade: bar,
        one_group: (lead(1) >= 1.0).then(|| round3(lead(1))),
        section_seconds: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn stretch_drop_internal(
    sections: &[SongSection],
    seconds: f64,
    whole: bool,
    bar: f64,
    beat: f64,
    downbeat: f64,
    payoff: f64,
    turn: Option<f64>,
    end: f64,
) -> (Option<SectionPart>, Vec<SectionPart>) {
    let snap = |time: f64| downbeat + ((time - downbeat) / bar).round() * bar;
    let parts: Vec<SectionPart> = sections
        .iter()
        .map(|p| SectionPart {
            kind: p.kind.clone(),
            at: snap(p.at).max(0.0),
            heard: p.at,
            weight: p.weight,
        })
        .collect();
    let mut drops: Vec<SectionPart> = Vec::new();
    for p in &parts {
        if p.kind == "drop" && !drops.iter().any(|d| (d.at - p.at).abs() < 1e-9) {
            drops.push(p.clone());
        }
    }
    if drops.is_empty() {
        return (None, parts);
    }
    let run_up = |drop: &SectionPart, from: f64| -> bool {
        let lo = from.max(drop.at - RUN_UP_BARS as f64 * bar) - EPS;
        parts
            .iter()
            .any(|p| (p.kind == "break" || p.kind == "build") && p.at < drop.at - EPS && p.at >= lo)
    };
    let change_near = |drop: &SectionPart, time: f64| -> Option<f64> {
        parts
            .iter()
            .filter(|p| (p.at - drop.at).abs() > 1e-9 && p.kind != "intro" && p.kind != "outro")
            .map(|p| p.at + payoff - drop.at)
            .filter(|&lands| lands > bar && lands < payoff - bar + EPS)
            .min_by(|a, b| (*a - time).abs().total_cmp(&(*b - time).abs()))
    };
    let cost = |drop: &SectionPart| -> f64 {
        let from = drop.at - payoff;
        let to = drop.at + (end - payoff);
        let mut total = (1.0 - drop.weight.filter(|v| v.is_finite()).unwrap_or(0.5)) * 4.0;
        if from < -CUT_SLACK {
            total += 50.0 - from;
        }
        if to > seconds + 2.0 * bar {
            total += 100.0;
        } else if whole && to > seconds - CUT_SLACK && to <= seconds + bar {
            total -= 2.0;
        }
        if !run_up(drop, from) {
            total += 3.0;
        }
        if let Some(t) = turn {
            total += match change_near(drop, t) {
                None => 4.0,
                Some(lands) => 4.0_f64.min((lands - t).abs() / bar),
            };
        }
        if from > CUT_SLACK && !parts.iter().any(|p| (p.at - from).abs() <= beat) {
            total += 1.0;
        }
        total
    };
    drops.sort_by(|a, b| {
        cost(a)
            .total_cmp(&cost(b))
            .then_with(|| a.at.total_cmp(&b.at))
    });
    (drops.into_iter().next(), parts)
}

/// Public drop chooser matching `stretchDrop`.
#[allow(clippy::too_many_arguments)]
pub fn stretch_drop(
    sections: &[SongSection],
    seconds: f64,
    whole: bool,
    bar: f64,
    beat: f64,
    downbeat: f64,
    payoff: f64,
    turn: Option<f64>,
    end: f64,
) -> Option<SongSection> {
    let (drop, _) = stretch_drop_internal(
        sections, seconds, whole, bar, beat, downbeat, payoff, turn, end,
    );
    drop.map(|d| SongSection {
        kind: d.kind,
        at: d.heard,
        weight: d.weight,
        bar: None,
    })
}

/// Two-pass payoff selection using the chosen drop's measured section length (`songPayoff`).
#[allow(clippy::too_many_arguments)]
pub fn song_payoff(
    sections: &[SongSection],
    seconds: f64,
    whole: bool,
    bar: f64,
    beat: f64,
    downbeat: f64,
    length: f64,
    turn: Option<f64>,
) -> PayoffPlan {
    let first = payoff_plan(length, bar, None);
    if bar.is_nan() || bar <= 0.0 || sections.is_empty() || seconds.is_nan() || seconds <= 0.0 {
        return first;
    }
    let (drop, _) = stretch_drop_internal(
        sections,
        seconds,
        whole,
        bar,
        beat,
        downbeat,
        first.payoff,
        turn,
        length,
    );
    let Some(drop) = drop else {
        return first;
    };
    let next = sections
        .iter()
        .map(|p| p.at)
        .filter(|&at| at.is_finite() && at > drop.heard + EPS)
        .min_by(|a, b| a.total_cmp(b));
    let section_seconds = round3(next.unwrap_or(seconds) - drop.heard);
    let mut second = payoff_plan(length, bar, Some(section_seconds));
    let (second_drop, _) = stretch_drop_internal(
        sections,
        seconds,
        whole,
        bar,
        beat,
        downbeat,
        second.payoff,
        turn,
        length,
    );
    let same = second_drop.is_some_and(|sd| (sd.at - drop.at).abs() < 1e-9);
    if same {
        second.section_seconds = Some(section_seconds);
        second
    } else {
        let mut out = first;
        out.section_seconds = Some(section_seconds);
        out
    }
}

/// Determine whether a stretch snaps to a phrase end or rings from its last hit.
#[allow(clippy::too_many_arguments)]
pub fn song_ending_plan(
    payoff: f64,
    bar: f64,
    beat: f64,
    end: f64,
    start: f64,
    song_end: f64,
    floor: f64,
    fps: f64,
) -> SongEndingPlan {
    let frames = |seconds: f64| (seconds * fps).round() as i64;
    let phrase = GROUP_BARS as f64 * bar;
    let near = ((end - payoff) / phrase).round() as i64;
    let mut phrases: Vec<f64> = [near - 1, near, near + 1]
        .into_iter()
        .filter(|&n| n >= 1)
        .map(|n| round3(((payoff + n as f64 * phrase) * fps).round() / fps))
        .filter(|&t| t <= song_end + EPS)
        .collect();
    phrases.sort_by(|a, b| (*a - end).abs().total_cmp(&(*b - end).abs()));
    let nearest = phrases.first().copied();
    let mut offer = nearest.map(|at| OfferPlan {
        at,
        kind: "phrase end".to_string(),
        frames: frames(at - end),
        blocked: false,
    });
    let close = nearest
        .is_some_and(|n| n <= end + EPS && end - n <= TAKE_PHRASE + EPS && n - payoff >= bar - EPS);
    if close {
        let n = nearest.unwrap();
        if n > floor + EPS {
            return SongEndingPlan {
                end: n,
                taken: true,
                ring: None,
                offer,
                song_offset: 0.0,
            };
        }
        if let Some(ref mut o) = offer {
            o.blocked = true;
        }
    }
    let latest = |step: f64, max: f64| -> Option<f64> {
        let time = payoff + ((end - RING_MIN - payoff) / step + EPS).floor() * step;
        (end - time <= max + EPS && time > start + EPS).then_some(time)
    };
    let on_bar_line = latest(bar, RING_MAX);
    let hit = on_bar_line.or_else(|| latest(beat, RING_MAX.max(RING_MIN + beat)));
    let Some(hit) = hit else {
        return SongEndingPlan {
            end,
            taken: false,
            ring: None,
            offer,
            song_offset: 0.0,
        };
    };
    let in_phrase = (hit - payoff) / phrase;
    let kind = if on_bar_line.is_none() {
        "beat"
    } else if (in_phrase - in_phrase.round()).abs() < EPS {
        "phrase line"
    } else {
        "bar line"
    };
    SongEndingPlan {
        end,
        taken: false,
        ring: Some(RingPlan {
            at: round3(hit),
            kind: kind.to_string(),
            tail: round3(end - hit),
        }),
        offer,
        song_offset: 0.0,
    }
}

fn joins_of(lines: &[f64], bars: &SongBars) -> (HashSet<usize>, usize, f64) {
    let mut leads: Vec<f64> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, &line)| bars.hits.get(i).and_then(|h| *h).map(|hit| hit - line))
        .collect();
    leads.sort_by(|a, b| a.total_cmp(b));
    let lead = if leads.len() >= HIT_LEAD_MIN {
        leads[leads.len() / 2]
    } else {
        HIT_LEAD
    };
    let out: HashSet<usize> = bars.out.iter().copied().collect();
    let last_bar = bars
        .last
        .as_ref()
        .and_then(|l| l.bar)
        .unwrap_or_else(|| lines.len().saturating_sub(1));
    (out, last_bar, lead)
}

fn enter_delta(lines: &[f64], bars: &SongBars, lead: f64, index: usize) -> f64 {
    let hit = bars
        .hits
        .get(index)
        .and_then(|h| *h)
        .unwrap_or_else(|| lines[index] + lead);
    round3(hit - JOIN_LEAD - lines[index])
}

fn ending_of(
    lines: &[f64],
    bars: &SongBars,
    last_bar: usize,
    seconds: f64,
    bar: f64,
) -> (f64, f64, f64) {
    let song_end = bars
        .last
        .as_ref()
        .and_then(|l| l.end)
        .filter(|&e| e.is_finite() && e > lines[last_bar])
        .unwrap_or_else(|| lines[last_bar] + 2.0 * bar)
        .min(seconds);
    let next_line = lines.get(last_bar + 1).copied().unwrap_or(song_end);
    let end_fade = round3((song_end - next_line).max(END_FADE_MIN).min(bar));
    let tail = song_end - lines[last_bar];
    (song_end, end_fade, tail)
}

fn start_kind_of(lines: &[f64], beat: f64, start: f64, early: f64) -> u8 {
    if start.abs() <= beat {
        0
    } else if lines
        .iter()
        .any(|&line| line - start >= -0.02 && line - start <= 0.02 + early)
    {
        1
    } else {
        2
    }
}

fn opening_fade(lines: &[f64], beat: f64, payoff: f64, start: f64, early: f64) -> f64 {
    if start.is_nan() || start <= 0.0 {
        return 0.0;
    }
    let line = lines
        .iter()
        .copied()
        .find(|&t| t >= start + beat - EPS)
        .unwrap_or_else(|| *lines.last().unwrap_or(&start));
    if start_kind_of(lines, beat, start, early) == 2 {
        round3(line - start).min(round3(payoff / 2.0))
    } else {
        JOIN_FADE_LINE
    }
}

fn grid_bars(seconds: f64, whole: bool, bar: f64, downbeat: f64) -> SongBars {
    let first = downbeat - ((downbeat + EPS) / bar).floor() * bar;
    let mut lines = Vec::new();
    let mut n = 0usize;
    while first + n as f64 * bar <= seconds + EPS {
        lines.push(round3(first + n as f64 * bar));
        n += 1;
    }
    let last_bar = lines
        .iter()
        .rposition(|&line| line + bar <= seconds + CUT_SLACK)
        .unwrap_or(0);
    SongBars {
        lines,
        out: Vec::new(),
        hits: Vec::new(),
        all: Vec::new(),
        last: Some(SongLastBar {
            bar: Some(last_bar),
            end: Some(seconds),
            ends: Some(if whole { "own" } else { "fade" }.to_string()),
            chord: None,
        }),
    }
}

/// Plan how to fit a song onto a scene (`stretch`, `stop`, or `recut`) (`planFitMusic`).
pub fn plan_fit_music(input: &FitMusicPlanInput) -> Result<FitMusicPlan, AudioPlanError> {
    if input.bar.is_nan() || input.bar <= 0.0 {
        return Err(fit_fail(
            "the song has no steady beat, so it cannot be fit on bar lines.",
        ));
    }
    match input.plan {
        FitMusicPlanKind::Stretch => plan_stretch(input),
        FitMusicPlanKind::Stop => plan_stop(input),
        FitMusicPlanKind::Recut => plan_recut(input),
        FitMusicPlanKind::Phrases => Err(fit_fail("plan \"phrases\" needs the whole scene.")),
    }
}

fn plan_stretch(input: &FitMusicPlanInput) -> Result<FitMusicPlan, AudioPlanError> {
    let (found_drop, mut parts) = stretch_drop_internal(
        &input.sections,
        input.seconds,
        input.whole,
        input.bar,
        input.beat,
        input.downbeat,
        input.payoff,
        input.turn,
        input.end,
    );
    let mut notes = Vec::new();
    let mut drop = found_drop.clone();

    let drop_time = input.drop.filter(|v| v.is_finite()).or_else(|| {
        if input.pinned {
            found_drop.as_ref().map(|d| d.heard)
        } else {
            None
        }
    });
    if let Some(dt) = drop_time {
        let how = if input.drop.is_some() {
            "as given"
        } else {
            "on the pinned shot's cut"
        };
        let near_idx = parts
            .iter()
            .enumerate()
            .filter(|(_, p)| p.kind == "drop" && (p.heard - dt).abs() <= 2.0 * input.bar)
            .min_by(|a, b| (a.1.heard - dt).abs().total_cmp(&(b.1.heard - dt).abs()))
            .map(|(i, _)| i);
        let idx = match near_idx {
            Some(i) => i,
            None => {
                parts.push(SectionPart {
                    kind: "drop".to_string(),
                    at: dt,
                    heard: dt,
                    weight: None,
                });
                parts.len() - 1
            }
        };
        parts[idx].at = dt;
        parts[idx].heard = dt;
        drop = Some(parts[idx].clone());
        let picked_heard = found_drop.as_ref().map(|d| d.heard);
        let mut others: Vec<&SectionPart> = parts
            .iter()
            .enumerate()
            .filter(|&(i, p)| p.kind == "drop" && i != idx)
            .map(|(_, p)| p)
            .collect();
        others.sort_by(|a, b| {
            let ap = picked_heard.is_some_and(|h| (a.heard - h).abs() < 1e-9);
            let bp = picked_heard.is_some_and(|h| (b.heard - h).abs() < 1e-9);
            bp.cmp(&ap).then_with(|| a.heard.total_cmp(&b.heard))
        });
        let other_strs: Vec<String> = others
            .iter()
            .map(|p| {
                let mut tags = Vec::new();
                if let Some(w) = p.weight.filter(|v| v.is_finite()) {
                    tags.push(format!("weight {w}"));
                }
                if picked_heard.is_some_and(|h| (p.heard - h).abs() < 1e-9) {
                    tags.push("kino's pick without drop".to_string());
                }
                if tags.is_empty() {
                    format!("{} s", round3(p.heard))
                } else {
                    format!("{} s ({})", round3(p.heard), tags.join(", "))
                }
            })
            .collect();
        notes.push(format!(
            "drop {} s of the song lands exactly on the payoff, {how}{}",
            round3(dt),
            if other_strs.is_empty() {
                String::new()
            } else {
                format!("; drops not taken: {}", other_strs.join(", "))
            }
        ));
    }

    let drop = drop.ok_or_else(|| {
        fit_fail("the song has no drop (no point where the kick and bass come in strong); pick a song with one, or place it with update_layer.")
    })?;
    let from_raw = drop.at - input.payoff;
    let has_run_up = parts.iter().any(|p| {
        (p.kind == "break" || p.kind == "build")
            && p.at < drop.at - EPS
            && p.at >= from_raw.max(drop.at - RUN_UP_BARS as f64 * input.bar) - EPS
    });
    if !has_run_up {
        notes.push(
            "no break or build before the drop in this stretch: nothing quiets the line before the payoff"
                .to_string(),
        );
    }

    let offset = input.payoff - drop.at;
    let start = offset.max(0.0);
    let from = start - offset;
    let song_end = input.seconds + offset;
    let mut end = input.end;

    let mut close =
        if input.free && !(input.whole && song_end <= end + CUT_SLACK) && end - input.payoff >= 1.0
        {
            let mut c = song_ending_plan(
                input.payoff,
                input.bar,
                input.beat,
                end,
                start,
                song_end,
                input.floor,
                input.fps,
            );
            c.song_offset = offset;
            Some(c)
        } else {
            None
        };
    if let Some(ref c) = close
        && c.taken
    {
        end = c.end;
    }

    let own = input.whole && song_end <= end + CUT_SLACK;
    let stop = end.min(song_end);
    if start > CUT_SLACK {
        notes.push(format!(
            "the song starts at {} s (its drop is {} s in): a later payoff, or a song with a later drop, fills the opening",
            round3(start),
            round3(drop.at)
        ));
    }
    let fade_in = if from > CUT_SLACK && !parts.iter().any(|p| (p.at - from).abs() <= CUT_SLACK) {
        let line = input.downbeat
            + ((from + input.beat - EPS - input.downbeat) / input.bar).ceil() * input.bar;
        round3(line - from)
    } else {
        0.0
    };

    let ring = if !own {
        close
            .as_ref()
            .and_then(|c| c.ring.clone())
            .filter(|r| r.at < stop)
    } else {
        None
    };
    let fade_out = if own {
        0.0
    } else if let Some(ref r) = ring {
        round3(stop - r.at - RING_HOLD)
    } else {
        let c1 = FADE_OUT_MAX;
        let c2 = 2.0 * input.bar;
        let c3 = input.bar.max((stop - input.payoff) / 2.0);
        let c4 = input
            .bar
            .max(stop - input.payoff - GROUP_BARS as f64 * input.bar);
        let c5 = stop - start;
        round3(c1.min(c2).min(c3).min(c4).min(c5))
    };

    let pieces = vec![FitMusicPiece {
        from: round3(from),
        to: round3(stop - offset),
        at: round3(start),
        fade_in,
        fade_out,
        fade_ease: ring.as_ref().map(|_| RING_EASE.to_string()),
    }];

    if own && song_end < end - input.bar - EPS {
        notes.push(format!(
            "the song ends at {} s, {} s before the end",
            round3(song_end),
            round3(end - song_end)
        ));
    }

    let heard = stop - fade_out - input.payoff;
    let plan_ref = input
        .roomy
        .clone()
        .unwrap_or_else(|| payoff_plan(end, input.bar, None));
    let roomy = if plan_ref.groups >= 1 {
        Some(plan_ref.payoff)
    } else {
        plan_ref.one_group
    };
    let gives = if plan_ref.groups > 1 {
        format!(
            "{} groups of 4 bars and {} s",
            plan_ref.groups,
            round3(plan_ref.fade)
        )
    } else {
        "4 bars and a bar".to_string()
    };
    if !own
        && let Some(r) = roomy
        && heard < GROUP_BARS as f64 * input.bar - input.beat
        && r < input.payoff - input.beat
    {
        notes.push(format!(
                    "the drop plays {} s before the {}, under 4 bars: payoff {r} s gives it {gives} to fade",
                    round3(heard),
                    if ring.is_some() { "ring" } else { "fade" }
                ));
    }
    if !own && close.is_none() {
        let phrase = 4.0 * input.bar;
        let line = input.payoff + ((end - input.payoff) / phrase).round() * phrase;
        if (line - end).abs() > input.beat && line > input.payoff + input.bar {
            notes.push(format!(
                "the song's phrase ends at {} s: end the video there and the fade closes the phrase (at {} s it fades mid-phrase)",
                round3(line),
                round3(end)
            ));
        }
    }

    if let Some(turn) = input.turn {
        let turn_lands = parts
            .iter()
            .filter(|p| (p.at - drop.at).abs() > 1e-9 && p.kind != "intro" && p.kind != "outro")
            .map(|p| p.at + input.payoff - drop.at)
            .filter(|&lands| lands > input.bar && lands < input.payoff - input.bar + EPS)
            .min_by(|a, b| (*a - turn).abs().total_cmp(&(*b - turn).abs()));
        match turn_lands {
            None => notes.push("no song change before the payoff for the turn".to_string()),
            Some(tl) if (tl - turn).abs() > 0.01 => {
                let delta = round3(tl - turn);
                notes.push(format!(
                    "the song changes at {} s ({}{} s from the turn): move the turn there for a hit",
                    round3(tl),
                    if delta > 0.0 { "+" } else { "" },
                    delta
                ));
            }
            _ => {}
        }
    }

    let mut placed = place_sections(&parts, &input.seams, &pieces, input.payoff, None);
    if own {
        placed.push(PlacedSection {
            at: round3(song_end),
            kind: "ending".to_string(),
            weight: None,
            label: None,
        });
    } else if let Some(ref r) = ring {
        placed.push(PlacedSection {
            at: r.at,
            kind: "ring".to_string(),
            weight: None,
            label: None,
        });
    } else {
        placed.push(PlacedSection {
            at: round3(stop - fade_out),
            kind: "fade".to_string(),
            weight: None,
            label: None,
        });
    }
    if close.as_ref().is_some_and(|c| c.taken) && !own {
        placed.push(PlacedSection {
            at: round3(end),
            kind: "end".to_string(),
            weight: None,
            label: None,
        });
    }
    if !own && !input.whole {
        notes.push("the measured song stops before its end: it fades out".to_string());
    }
    placed.sort_by(|a, b| a.at.total_cmp(&b.at));

    if let Some(ref mut c) = close {
        c.ring = ring;
        c.end = round3(end);
    }

    Ok(FitMusicPlan {
        pieces,
        sections: placed,
        ending: own.then(|| round3(song_end)),
        notes,
        facts: None,
        close,
        picture: None,
    })
}

fn plan_stop(input: &FitMusicPlanInput) -> Result<FitMusicPlan, AudioPlanError> {
    let bars = input.bars.as_ref().ok_or_else(|| {
        fit_fail(
            "the song has no measured bars, so plan \"stop\" cannot be used; use plan \"stretch\".",
        )
    })?;
    let lines = &bars.lines;
    if lines.len() < 2 {
        return Err(fit_fail(
            "the song has no measured bars, so plan \"stop\" cannot be used; use plan \"stretch\".",
        ));
    }
    let (out, last_bar, lead) = joins_of(lines, bars);
    let mut notes = Vec::new();
    let bars_out = |from: usize, to: usize| (from..to).any(|i| out.contains(&i));
    let clean_run = |from: usize| -> usize {
        let mut count = 0;
        while from + count <= last_bar && !out.contains(&(from + count)) {
            count += 1;
        }
        count
    };
    let bar_of_part = |p: &SongSection| p.bar.unwrap_or_else(|| bar_index_at(lines, p.at));

    let mut drops: Vec<(usize, f64, Option<f64>)> = Vec::new();
    for p in &input.sections {
        if p.kind == "drop" && p.at.is_finite() {
            let b = bar_of_part(p);
            if !drops.iter().any(|d| d.0 == b) {
                drops.push((b, p.at, p.weight));
            }
        }
    }
    if let Some(dt) = input.drop.filter(|v| v.is_finite()) {
        let near = drops
            .iter()
            .copied()
            .filter(|d| (d.1 - dt).abs() <= 2.0 * input.bar)
            .min_by(|a, b| (a.1 - dt).abs().total_cmp(&(b.1 - dt).abs()));
        let idx = bar_index_at(lines, dt);
        drops = vec![near.unwrap_or((idx, lines[idx], None))];
    }
    if drops.is_empty() {
        return Err(fit_fail(
            "the song has no drop (no point where the kick and bass come in strong); pick a song with one, or place it with update_layer.",
        ));
    }
    let drop_cost = |d: &(usize, f64, Option<f64>)| -> f64 {
        (1.0 - d.2.filter(|v| v.is_finite()).unwrap_or(0.5)) * 4.0
            + if (d.1 - lines[d.0]).abs() > LATE_HEARD {
                2.0
            } else {
                0.0
            }
            + if clean_run(d.0) < GROUP_BARS {
                3.0
            } else {
                0.0
            }
    };
    drops.sort_by(|a, b| {
        drop_cost(a)
            .total_cmp(&drop_cost(b))
            .then_with(|| a.1.total_cmp(&b.1))
    });

    #[derive(Clone, Copy)]
    struct StopCandidate {
        s: usize,
        run: usize,
        start: f64,
    }
    let stops_before = |drop_bar: usize| -> Vec<StopCandidate> {
        let mut found = Vec::new();
        for (s, &line_s) in lines
            .iter()
            .enumerate()
            .take(drop_bar.min(last_bar + 1))
            .skip(1)
        {
            if !out.contains(&(s - 1)) {
                continue;
            }
            let mut run = s - 1;
            while run > 0 && out.contains(&(run - 1)) {
                run -= 1;
            }
            if s - run > 2 {
                continue;
            }
            let going = (run.saturating_sub(6)..run)
                .filter(|i| !out.contains(i))
                .count();
            if going >= 4 {
                found.push(StopCandidate {
                    s,
                    run,
                    start: line_s - input.payoff,
                });
            }
        }
        found
    };

    type StopDropChoice = ((usize, f64, Option<f64>), StopCandidate);
    let mut chosen: Option<StopDropChoice> = None;
    for cand in drops {
        let mut stops = stops_before(cand.0);
        let mut fits: Vec<StopCandidate> = stops
            .iter()
            .copied()
            .filter(|st| st.start >= -LATE_START)
            .collect();
        fits.sort_by(|a, b| {
            start_kind_of(lines, input.beat, a.start, 0.0)
                .cmp(&start_kind_of(lines, input.beat, b.start, 0.0))
                .then_with(|| (b.s - b.run).cmp(&(a.s - a.run)))
                .then_with(|| a.start.total_cmp(&b.start))
        });
        stops.sort_by(|a, b| b.start.total_cmp(&a.start));
        if let Some(st) = fits.first().or_else(|| stops.first()).copied() {
            chosen = Some((cand, st));
            break;
        }
    }
    let Some((drop, stop)) = chosen else {
        return Err(fit_fail(
            "the song has no stop to open on (a bar or two where the kick and bass leave, after the song was going) before a drop; use plan \"stretch\" for one unbroken stretch.",
        ));
    };

    let d_bar = drop.0;
    let first = stop.start.max(0.0);
    let at0 = (-stop.start).max(0.0);
    if stop.start < -LATE_START {
        notes.push(format!(
            "the song starts at {} s (its stop is {} s in): a later payoff fills the opening",
            round3(at0),
            round3(lines[stop.s])
        ));
    }
    let first_bar = lines[0];
    if ((lines[stop.s] - first_bar) - input.payoff).abs() > input.beat
        && lines[stop.s] - first_bar > 0.0
    {
        notes.push(format!(
            "payoff at {} s starts the song on its first bar",
            round3(lines[stop.s] - first_bar)
        ));
    }

    let own = input.whole
        && bars.last.as_ref().and_then(|l| l.ends.as_deref()) == Some("own")
        && last_bar > d_bar;
    let (song_end, end_fade, tail) = if own {
        ending_of(lines, bars, last_bar, input.seconds, input.bar)
    } else {
        (0.0, 0.0, 0.0)
    };
    let group_end = |g: usize| input.payoff + lines[d_bar + GROUP_BARS * g] - lines[d_bar];
    let reach = |g: usize| group_end(g) + tail;
    let max_groups = last_bar.saturating_sub(d_bar) / GROUP_BARS;
    let mut groups = 0usize;
    for g in 1..=max_groups {
        if reach(g) <= input.end + 0.05 {
            groups = g;
        }
    }
    let mut ending = own;
    if own && groups == 0 && max_groups >= 1 && reach(1) <= input.end + input.bar {
        groups = 1;
    }
    if groups == 0 {
        ending = false;
        if own {
            notes.push(format!(
                "4 bars of the drop and the song's own ending do not fit before {} s: the drop plays to the end and fades",
                round3(input.end)
            ));
        } else if max_groups >= 1 {
            notes.push(format!(
                "4 bars of the drop do not fit before {} s: the drop plays to the end and fades",
                round3(input.end)
            ));
        }
    }
    while groups > 1 && bars_out(d_bar, d_bar + GROUP_BARS * groups) {
        groups -= 1;
    }

    let d_delta = enter_delta(lines, bars, lead, d_bar);
    let drop_at = round3(input.payoff + d_delta);
    let drop_from = round3(lines[d_bar] + d_delta);
    let fade_in = opening_fade(lines, input.beat, input.payoff, stop.start, 0.0);
    let opening = FitMusicPiece {
        from: round3(first),
        to: round3(round3(first) + (drop_at - round3(at0))),
        at: round3(at0),
        fade_in,
        fade_out: JOIN_FADE_OUT,
        fade_ease: None,
    };
    let mut drop_piece = FitMusicPiece {
        from: drop_from,
        to: 0.0,
        at: drop_at,
        fade_in: JOIN_FADE_HIT,
        fade_out: 0.0,
        fade_ease: None,
    };
    let mut pieces = vec![opening];
    let mut end_at: Option<f64> = None;

    if groups > 0 {
        let line_end = d_bar + GROUP_BARS * groups;
        let last_delta = if ending {
            enter_delta(lines, bars, lead, last_bar)
        } else {
            0.0
        };
        let join = round3(input.payoff + lines[line_end] - lines[d_bar] + last_delta);
        if ending && line_end == last_bar {
            drop_piece.to = round3(song_end);
            drop_piece.fade_out = end_fade;
            end_at = Some(round3(drop_at + drop_piece.to - drop_piece.from));
            pieces.push(drop_piece);
        } else if ending {
            drop_piece.to = round3(drop_from + (join - drop_at));
            drop_piece.fade_out = JOIN_FADE_OUT;
            pieces.push(drop_piece);
            let last_from = round3(lines[last_bar] + last_delta);
            pieces.push(FitMusicPiece {
                from: last_from,
                to: round3(song_end),
                at: join,
                fade_in: JOIN_FADE_HIT,
                fade_out: end_fade,
                fade_ease: None,
            });
            end_at = Some(round3(join + song_end - last_from));
        } else {
            drop_piece.to = round3(lines[line_end]);
            drop_piece.fade_out = round3(lines[line_end] - lines[line_end - 1]);
            pieces.push(drop_piece);
        }
    } else {
        let cut_at = input.end.min(input.payoff + (input.seconds - lines[d_bar]));
        drop_piece.to = round3(drop_from + (cut_at - drop_at));
        drop_piece.fade_out = round3(
            FADE_OUT_MAX
                .min(2.0 * input.bar)
                .min(input.bar.max((cut_at - input.payoff) / 2.0))
                .min(cut_at - drop_at),
        );
        pieces.push(drop_piece);
    }

    if own
        && let Some(ea) = end_at
        && (ea - input.end).abs() > input.beat
    {
        notes.push(format!(
            "the song ends at {} s: end the video there",
            round3(ea)
        ));
    }

    let drop_full = pieces[1].from + pieces[1].fade_in;
    let mut parts: Vec<SectionPart> = input
        .sections
        .iter()
        .map(|p| {
            let b = bar_of_part(p);
            let at = lines.get(b).copied().unwrap_or(p.at);
            let heard = if p.kind == "drop" && (at - lines[d_bar]).abs() < 1e-9 {
                p.at.max(drop_full)
            } else {
                p.at
            };
            SectionPart {
                kind: p.kind.clone(),
                at,
                heard,
                weight: p.weight,
            }
        })
        .collect();
    if !parts
        .iter()
        .any(|p| p.kind == "drop" && (p.at - lines[d_bar]).abs() < 1e-9)
    {
        parts.push(SectionPart {
            kind: "drop".to_string(),
            at: lines[d_bar],
            heard: drop_full,
            weight: None,
        });
    }
    let mut placed = place_sections(&parts, &input.seams, &pieces, input.payoff, None);
    let stop_at = round3(lines[stop.run] + pieces[0].at - pieces[0].from);
    placed.push(PlacedSection {
        at: stop_at.max(pieces[0].at),
        kind: "stop".to_string(),
        weight: None,
        label: None,
    });
    let last = pieces.last().unwrap();
    let stop_time = round3(last.at + (last.to - last.from));
    if let Some(ea) = end_at {
        placed.push(PlacedSection {
            at: ea,
            kind: "ending".to_string(),
            weight: None,
            label: None,
        });
    } else {
        placed.push(PlacedSection {
            at: round3(stop_time - last.fade_out),
            kind: "fade".to_string(),
            weight: None,
            label: None,
        });
    }
    if let Some(turn) = input.turn {
        let diff = round3(stop_at - turn);
        let tail_msg = if (stop_at - turn).abs() > 0.01 {
            format!(
                " ({}{} s from the turn): move the turn there for a hit",
                if diff > 0.0 { "+" } else { "" },
                diff
            )
        } else {
            ", on the turn".to_string()
        };
        notes.push(format!("the song stops at {stop_at} s{tail_msg}"));
    }
    placed.sort_by(|a, b| a.at.total_cmp(&b.at));

    Ok(FitMusicPlan {
        pieces,
        sections: placed,
        ending: end_at,
        notes,
        facts: Some(StopFacts {
            stop: lines[stop.run],
            drop_from: lines[d_bar],
            bars: (groups > 0).then_some(GROUP_BARS * groups),
            ending: end_at,
        }),
        close: None,
        picture: None,
    })
}

fn plan_recut(input: &FitMusicPlanInput) -> Result<FitMusicPlan, AudioPlanError> {
    let measured = input.bars.as_ref().is_some_and(|b| b.lines.len() >= 2);
    let shape = if measured {
        input.bars.clone().unwrap()
    } else {
        grid_bars(input.seconds, input.whole, input.bar, input.downbeat)
    };
    let lines = &shape.lines;
    if lines.len() < 2 {
        return Err(fit_fail("the song is shorter than a bar."));
    }
    let (out, last_bar, lead) = joins_of(lines, &shape);
    let mut notes = Vec::new();
    let bar_of_part = |p: &SongSection| {
        if measured {
            p.bar.unwrap_or_else(|| bar_index_at(lines, p.at))
        } else {
            bar_index_at(lines, p.at)
        }
    };

    let mut kinds: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for p in &input.sections {
        if p.at.is_finite() {
            kinds
                .entry(bar_of_part(p))
                .or_default()
                .push(p.kind.clone());
        }
    }
    let section_bars: Vec<usize> = kinds.keys().copied().collect();
    let starts_as = |index: usize, list: &[&str]| -> bool {
        kinds
            .get(&index)
            .is_some_and(|ks| ks.iter().any(|k| list.contains(&k.as_str())))
    };
    let enterable = |index: usize| {
        index <= last_bar && (!out.contains(&index) || starts_as(index, &["break", "build"]))
    };

    let mut drops: Vec<(usize, f64, Option<f64>)> = Vec::new();
    for p in &input.sections {
        if p.kind == "drop" && p.at.is_finite() {
            let b = bar_of_part(p);
            if !drops.iter().any(|d| d.0 == b) {
                drops.push((b, p.at, p.weight));
            }
        }
    }
    if drops.is_empty() {
        return Err(fit_fail(
            "the song has no drop (no point where the kick and bass come in strong); pick a song with one, or place it with update_layer.",
        ));
    }
    let mut usable: Vec<(usize, f64, Option<f64>)> = drops
        .iter()
        .copied()
        .filter(|d| d.0 < last_bar && enterable(d.0))
        .collect();
    usable.sort_by_key(|a| std::cmp::Reverse(a.0));
    if usable.is_empty() {
        return Err(fit_fail(
            "no drop of the song can be entered: the kick and bass are out on the bar line of each.",
        ));
    }
    let mut picked: Option<(usize, f64, Option<f64>)> = None;
    if let Some(dt) = input.drop.filter(|v| v.is_finite()) {
        let near = drops
            .iter()
            .copied()
            .filter(|d| (d.1 - dt).abs() <= 2.0 * input.bar)
            .min_by(|a, b| (a.1 - dt).abs().total_cmp(&(b.1 - dt).abs()));
        let idx = bar_index_at(lines, dt);
        let p = near.unwrap_or((idx, lines[idx], None));
        if !(p.0 < last_bar && enterable(p.0)) {
            return Err(fit_fail(format!(
                "the song cannot be entered on the bar line at {} s (the kick and bass are out there, or it is the song's last bar): pick another drop.",
                round3(lines[p.0])
            )));
        }
        picked = Some(p);
        usable = vec![p];
    }

    let weight_cost = |d: &(usize, f64, Option<f64>)| -> f64 {
        (1.0 - d.2.filter(|v| v.is_finite()).unwrap_or(0.5)) * 4.0
            + if (d.1 - lines[d.0]).abs() > LATE_HEARD {
                2.0
            } else {
                0.0
            }
    };
    let run_up = |drop_bar: usize| -> Option<usize> {
        let lo = drop_bar.saturating_sub(RUN_UP_BARS);
        let near: Vec<usize> = section_bars
            .iter()
            .copied()
            .filter(|&idx| idx < drop_bar && idx >= lo && enterable(idx))
            .collect();
        near.iter()
            .rev()
            .copied()
            .find(|&idx| starts_as(idx, &["break"]))
            .or_else(|| {
                near.iter()
                    .rev()
                    .copied()
                    .find(|&idx| starts_as(idx, &["build"]))
            })
    };
    let entries_of = |drop_bar: usize| -> Vec<usize> {
        match run_up(drop_bar) {
            Some(r) => vec![r, drop_bar],
            None => vec![drop_bar],
        }
    };

    let phrase_bars: Vec<usize> = section_bars
        .iter()
        .copied()
        .filter(|&idx| starts_as(idx, &["drop", "break", "build"]))
        .collect();
    let left_on_group = |f0: f64, x: usize| -> bool {
        let mut first = 0usize;
        while first < x && lines[first] < f0 - 0.02 {
            first += 1;
        }
        if x < first + GROUP_BARS {
            return false;
        }
        let base = phrase_bars
            .iter()
            .rev()
            .copied()
            .find(|&idx| idx >= first && idx < x)
            .unwrap_or(first);
        (x - base).is_multiple_of(GROUP_BARS)
    };

    #[derive(Clone)]
    struct HeadChoice {
        f0: f64,
        x: Option<usize>,
        cost: f64,
        note: Option<String>,
    }
    let before = |e: usize, ve: f64| -> HeadChoice {
        let roll = lines[e] - ve;
        if ve <= LATE_START || roll <= input.bar + CUT_SLACK {
            return HeadChoice {
                f0: roll,
                x: None,
                cost: if roll < -CUT_SLACK { 50.0 - roll } else { 0.0 },
                note: None,
            };
        }
        let mut found: Vec<(f64, usize)> = Vec::new();
        for (x, &line_x) in lines.iter().enumerate().take(e).skip(1) {
            let f0 = line_x - ve;
            if f0 >= -CUT_SLACK && left_on_group(f0, x) {
                found.push((f0, x));
            }
        }
        found.sort_by(|a, b| {
            let ma = if !(e - a.1).is_multiple_of(GROUP_BARS) {
                1
            } else {
                0
            };
            let mb = if !(e - b.1).is_multiple_of(GROUP_BARS) {
                1
            } else {
                0
            };
            ma.cmp(&mb).then_with(|| a.0.total_cmp(&b.0))
        });
        if let Some(&(f0, x)) = found.first() {
            return HeadChoice {
                f0,
                x: Some(x),
                cost: 0.0,
                note: None,
            };
        }
        let why = if ve < GROUP_BARS as f64 * input.bar {
            "are less than 4 bars, so no opening piece fits"
        } else {
            "do not fit an opening of whole 4-bar groups"
        };
        HeadChoice {
            f0: roll,
            x: None,
            cost: 2.0,
            note: Some(format!(
                "the first {} s {why}: the song starts {} s in",
                round3(ve),
                round3(roll)
            )),
        }
    };

    let own_end = input.whole && shape.last.as_ref().and_then(|l| l.ends.as_deref()) == Some("own");
    let closing = own_end.then(|| ending_of(lines, &shape, last_bar, input.seconds, input.bar));

    #[derive(Clone)]
    struct TailChoice {
        x: Option<usize>,
        gap: f64,
        fade_at: Option<usize>,
        fade_bars: usize,
        cost: f64,
        note: Option<String>,
    }
    let tail_of = |e: usize, d: usize, accept: &dyn Fn(usize) -> bool| -> TailChoice {
        let at_line = |line: usize| input.payoff + lines[line] - lines[d];
        let own = closing.is_some() && last_bar > d;
        if own {
            let (_, _, tail) = closing.unwrap();
            let lo = (d + GROUP_BARS)
                .saturating_sub(e)
                .div_ceil(GROUP_BARS)
                .max(1);
            let hi = last_bar.saturating_sub(e) / GROUP_BARS;
            let mut g = 0usize;
            for k in lo..=hi {
                let x = e + GROUP_BARS * k;
                if at_line(x) + tail <= input.end + CUT_SLACK
                    && (x == last_bar || enterable(last_bar))
                    && accept(x)
                {
                    g = k;
                }
            }
            if g > 0 {
                let x = e + GROUP_BARS * g;
                let gap = input.end - (at_line(x) + tail);
                return TailChoice {
                    x: Some(x),
                    gap,
                    fade_at: None,
                    fade_bars: 0,
                    cost: 4.0_f64.min(gap.abs() / input.bar),
                    note: None,
                };
            }
        }
        let mut fade_at = None;
        for (line, &line_t) in lines.iter().enumerate().skip(d + 1) {
            if line > last_bar + 1 || line_t > input.seconds + CUT_SLACK {
                break;
            }
            if at_line(line) <= input.end + EPS {
                fade_at = Some(line);
            }
        }
        let fade_bars = if fade_at.is_some_and(|fa| fa >= d + GROUP_BARS) {
            2
        } else {
            1
        };
        TailChoice {
            x: None,
            gap: f64::INFINITY,
            fade_at,
            fade_bars,
            cost: if own { 3.0 } else { 0.0 },
            note: own.then(|| {
                format!(
                    "4 bars of the drop and the song's own ending do not fit before {} s: the drop plays to the end and fades",
                    round3(input.end)
                )
            }),
        }
    };

    let turn_room = input
        .turn
        .is_some_and(|t| input.payoff - t >= GROUP_BARS as f64 * input.bar - input.bar / 2.0);
    let extra_entries = |index: usize| -> Vec<usize> {
        let base_entries = entries_of(index);
        let lo = index.saturating_sub(RUN_UP_BARS);
        (lo..=index)
            .filter(|&i| !out.contains(&i) && !base_entries.contains(&i))
            .collect()
    };

    #[derive(Clone)]
    struct TurnOption {
        e: usize,
        x: usize,
        lands: f64,
        head: HeadChoice,
        cost: f64,
    }
    let turn_options = |d: usize, e: usize, ve: f64, extra: bool| -> (Vec<TurnOption>, bool) {
        let Some(turn) = input.turn else {
            return (Vec::new(), false);
        };
        let mut found = Vec::new();
        let mut ruled_out = false;
        for early in &drops {
            let t = early.0;
            if t >= d || !enterable(t) {
                continue;
            }
            let candidates = if extra {
                extra_entries(t)
            } else {
                entries_of(t)
            };
            for et in candidates {
                let start_g = (t + GROUP_BARS).saturating_sub(et).div_ceil(GROUP_BARS);
                let mut x = et + GROUP_BARS * start_g;
                while x <= e {
                    let vt = ve - (lines[x] - lines[et]);
                    let lands = vt + lines[t] - lines[et];
                    if lands < -CUT_SLACK {
                        break;
                    }
                    let head = before(et, vt);
                    if head.x.is_none() && x != e && !left_on_group(head.f0, x) {
                        ruled_out = true;
                        x += GROUP_BARS;
                        continue;
                    }
                    let c = 4.0_f64.min((lands - turn).abs() / input.bar)
                        + weight_cost(early) / 4.0
                        + if et == t && run_up(t).is_some() {
                            1.5
                        } else {
                            0.0
                        }
                        + if extra { 1.0 } else { 0.0 };
                    found.push(TurnOption {
                        e: et,
                        x,
                        lands,
                        head,
                        cost: c,
                    });
                    x += GROUP_BARS;
                }
            }
        }
        found.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        found.truncate(4);
        (found, ruled_out)
    };

    #[derive(Clone)]
    struct RecutChoice {
        head: HeadChoice,
        tail: TailChoice,
        turn: Option<TurnOption>,
        cost: f64,
    }
    let preferred = |a: &RecutChoice, b: &RecutChoice| -> bool {
        let closes = |c: &RecutChoice| {
            c.tail.x.is_some() && c.tail.gap <= SILENCE_BARS as f64 * input.bar + EPS
        };
        let ca = closes(a);
        let cb = closes(b);
        if ca != cb { ca } else { a.cost < b.cost - EPS }
    };

    type RecutBest = ((usize, f64, Option<f64>), usize, Option<usize>, RecutChoice);
    let mut best: Option<RecutBest> = None;
    for drop in &usable {
        let d = drop.0;
        let run = run_up(d);
        let mut blocked = false;
        let mut consider = |e: usize, extra: bool, blocked: &mut bool| {
            let free = tail_of(e, d, &|_| true);
            let ve = input.payoff - (lines[d] - lines[e]);
            let own_cost = |tail: &TailChoice| -> f64 {
                weight_cost(drop)
                    + tail.cost
                    + match run {
                        None => 5.0,
                        Some(r) if e == r => 0.0,
                        _ if extra => 1.0,
                        _ => 3.0,
                    }
            };
            let plain = before(e, ve);
            let tail_plain = if plain.x.is_none() {
                tail_of(e, d, &|x| left_on_group(plain.f0, x))
            } else {
                free.clone()
            };
            if tail_plain.x != free.x {
                *blocked = true;
            }
            let base_cost =
                own_cost(&tail_plain) + plain.cost + if input.turn.is_some() { 4.0 } else { 0.0 };
            let mut choice = RecutChoice {
                head: plain,
                tail: tail_plain,
                turn: None,
                cost: base_cost,
            };
            if turn_room {
                let (mut options, ruled_out) = turn_options(d, e, ve, extra);
                if options.is_empty() && !extra && ruled_out {
                    options = turn_options(d, e, ve, true).0;
                }
                for opt in options {
                    let tail = if opt.x == e && opt.head.x.is_none() {
                        tail_of(e, d, &|x| left_on_group(opt.head.f0, x))
                    } else {
                        free.clone()
                    };
                    let c = own_cost(&tail) + opt.cost + opt.head.cost;
                    let next = RecutChoice {
                        head: opt.head.clone(),
                        tail,
                        turn: Some(opt),
                        cost: c,
                    };
                    if preferred(&next, &choice) {
                        choice = next;
                    }
                }
            }
            if best.as_ref().is_none_or(|b| preferred(&choice, &b.3)) {
                best = Some((*drop, e, run, choice));
            }
        };
        for e in entries_of(d) {
            consider(e, false, &mut blocked);
        }
        if blocked {
            for e in extra_entries(d) {
                consider(e, true, &mut blocked);
            }
        }
    }

    let (drop, e, best_run, choice) = best.ok_or_else(|| fit_fail("no valid recut plan found."))?;
    let tail = &choice.tail;
    if best_run.is_none() {
        notes.push(
            "no break or build before the drop in this song: nothing quiets the line before the payoff"
                .to_string(),
        );
    }
    if input.turn.is_some() && choice.turn.is_none() {
        if !turn_room {
            notes.push("the turn is less than 4 bars before the payoff: an earlier drop cannot play 4 bars up to it, so the turn has no drop of its own".to_string());
        } else if usable.iter().any(|o| o.0 < drop.0) {
            notes.push(
                "no earlier drop can land on the turn and play whole 4-bar groups".to_string(),
            );
        } else {
            notes.push("no earlier drop for the turn".to_string());
        }
    }

    #[derive(Clone)]
    struct ChainSeg {
        first: bool,
        f0: f64,
        e: usize,
        x: Option<usize>,
        ending: bool,
        fade_at: Option<usize>,
        fade_bars: usize,
    }
    let mut chain: Vec<ChainSeg> = Vec::new();
    let mut lay = |head: &HeadChoice, mut seg: ChainSeg| {
        if let Some(n) = &head.note {
            notes.push(n.clone());
        }
        if let Some(hx) = head.x {
            chain.push(ChainSeg {
                first: true,
                f0: head.f0,
                e: 0,
                x: Some(hx),
                ending: false,
                fade_at: None,
                fade_bars: 0,
            });
            chain.push(seg);
        } else {
            seg.first = true;
            seg.f0 = head.f0;
            chain.push(seg);
        }
    };
    let payoff_seg = ChainSeg {
        first: false,
        f0: 0.0,
        e,
        x: tail.x,
        ending: false,
        fade_at: tail.fade_at,
        fade_bars: tail.fade_bars,
    };
    if let Some(ref t) = choice.turn {
        lay(
            &t.head,
            ChainSeg {
                first: false,
                f0: 0.0,
                e: t.e,
                x: Some(t.x),
                ending: false,
                fade_at: None,
                fade_bars: 0,
            },
        );
        chain.push(payoff_seg);
    } else {
        lay(&choice.head, payoff_seg);
    }
    if tail.x.is_some() {
        chain.push(ChainSeg {
            first: false,
            f0: 0.0,
            e: last_bar,
            x: None,
            ending: true,
            fade_at: None,
            fade_bars: 0,
        });
    }
    if let Some(n) = &tail.note {
        notes.push(n.clone());
    }

    let mut joined: Vec<ChainSeg> = Vec::new();
    for seg in chain {
        if let Some(prev) = joined.last_mut()
            && prev.x == Some(seg.e)
        {
            prev.x = seg.x;
            prev.ending = seg.ending;
            prev.fade_at = seg.fade_at;
            prev.fade_bars = seg.fade_bars;
            continue;
        }
        joined.push(seg);
    }

    let (song_end, end_fade, _) = closing.unwrap_or((0.0, 0.0, 0.0));
    let mut pieces = Vec::new();
    let mut enter_at = 0.0;
    let mut end_at: Option<f64> = None;

    for (idx, seg) in joined.iter().enumerate() {
        let next = joined.get(idx + 1);
        let (from, at, fade_in) = if seg.first {
            (
                seg.f0.max(0.0),
                (-seg.f0).max(0.0),
                opening_fade(lines, input.beat, input.payoff, seg.f0, LATE_START - 0.02),
            )
        } else {
            let delta = enter_delta(lines, &shape, lead, seg.e);
            (lines[seg.e] + delta, enter_at + delta, JOIN_FADE_HIT)
        };
        let shift = at - from;
        let (to, fade_out) = if let Some(nx) = next {
            let sx = seg.x.unwrap_or(last_bar);
            enter_at = lines[sx] + shift;
            let next_delta = enter_delta(lines, &shape, lead, nx.e);
            (lines[sx] + next_delta, JOIN_FADE_OUT)
        } else if seg.ending {
            end_at = Some(round3(at + song_end - from));
            (song_end, end_fade)
        } else if let Some(fa) = seg.fade_at {
            (
                lines[fa],
                round3(lines[fa] - lines[fa.saturating_sub(seg.fade_bars)]),
            )
        } else {
            let cut = input.end.min(shift + input.seconds);
            let fo = round3(
                FADE_OUT_MAX
                    .min(2.0 * input.bar)
                    .min(input.bar.max((cut - input.payoff) / 2.0))
                    .min(cut - at),
            );
            (cut - shift, fo)
        };
        pieces.push(FitMusicPiece {
            from: round3(from),
            to: round3(to),
            at: round3(at),
            fade_in,
            fade_out,
            fade_ease: None,
        });
    }

    let mut parts: Vec<SectionPart> = input
        .sections
        .iter()
        .map(|p| {
            let b = bar_of_part(p);
            SectionPart {
                kind: p.kind.clone(),
                at: lines.get(b).copied().unwrap_or(p.at),
                heard: p.at,
                weight: p.weight,
            }
        })
        .collect();
    if picked.is_some()
        && !parts
            .iter()
            .any(|p| p.kind == "drop" && (p.at - lines[drop.0]).abs() < 1e-9)
    {
        parts.push(SectionPart {
            kind: "drop".to_string(),
            at: lines[drop.0],
            heard: lines[drop.0],
            weight: None,
        });
    }
    let turn_lands = choice.turn.as_ref().map(|t| t.lands);
    let mut placed = place_sections(&parts, &input.seams, &pieces, input.payoff, turn_lands);
    if let (Some(t), Some(tl)) = (input.turn, turn_lands)
        && (tl - t).abs() > 0.01
    {
        let d = round3(tl - t);
        notes.push(format!(
            "the turn's drop lands at {} s ({}{} s): move the turn there for a hit",
            round3(tl),
            if d > 0.0 { "+" } else { "" },
            d
        ));
    }
    let last = pieces.last().unwrap();
    if let Some(ea) = end_at {
        placed.push(PlacedSection {
            at: ea,
            kind: "ending".to_string(),
            weight: None,
            label: None,
        });
        if ea < input.end - input.bar - EPS {
            notes.push(format!(
                "the song ends at {ea} s, {} s before the end",
                round3(input.end - ea)
            ));
        }
    } else {
        placed.push(PlacedSection {
            at: round3(last.at + (last.to - last.from) - last.fade_out),
            kind: "fade".to_string(),
            weight: None,
            label: None,
        });
        if !input.whole {
            notes.push(
                "the measured song stops before its end: it fades out on a bar line".to_string(),
            );
        }
    }
    placed.sort_by(|a, b| a.at.total_cmp(&b.at));

    Ok(FitMusicPlan {
        pieces,
        sections: placed,
        ending: end_at,
        notes,
        facts: None,
        close: None,
        picture: None,
    })
}

fn clock_fmt(time: f64) -> String {
    let total = time.max(0.0).floor() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

pub(crate) fn latest_start_in_scene(
    document: &Document,
    scene: &Scene,
    song_ids: &HashSet<String>,
    end: f64,
) -> (f64, Option<String>) {
    let mut best_time = 0.0_f64;
    let mut best_what: Option<String> = None;
    let mut seen = |time: f64, what: String| {
        if time.is_finite() && time < end - EPS && time >= best_time {
            best_time = time;
            best_what = Some(what);
        }
    };
    for layer in &scene.layers {
        if song_ids.contains(&layer.id) {
            continue;
        }
        let name = if layer.name.is_empty() {
            &layer.id
        } else {
            &layer.name
        };
        if layer.media_duration > 0.0 {
            seen(layer.media_start, format!("\"{name}\""));
        }
        for anim in &layer.animations {
            let aname = if anim.name().is_empty() {
                "animation"
            } else {
                anim.name()
            };
            seen(anim.start(), format!("\"{name}\" {aname}"));
        }
    }
    if let Some(board) = &document.board {
        for (idx, shot) in board.shots.iter().enumerate() {
            seen(shot.cue, format!("shot {}", idx + 1));
        }
    }
    (best_time, best_what)
}

fn trim_scene_end(document: &mut Document, scene_idx: usize, song_ids: &HashSet<String>, to: f64) {
    let scene = &mut document.scenes[scene_idx];
    for layer in &mut scene.layers {
        if song_ids.contains(&layer.id) {
            continue;
        }
        if layer.media_duration > 0.0 && layer.media_start + layer.media_duration > to {
            layer.media_duration = round3(to - layer.media_start);
        }
        for anim in &mut layer.animations {
            let s = anim.start();
            let d = anim_duration(anim);
            if s < to && s + d > to {
                let next_d = round3(to - s);
                match anim {
                    Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                        t.duration = next_d;
                    }
                    Animation::Counter(c) => c.duration = next_d,
                    Animation::Effect(e) => e.duration = next_d,
                    _ => {}
                }
            }
        }
    }
    scene.duration = to;
    if let Some(board) = &mut document.board {
        for shot in &mut board.shots {
            if shot.cue < to && shot.cue + shot.dur > to {
                shot.dur = round3(to - shot.cue);
            }
        }
    }
}

/// The `song-<kind>-<n>` cues that mark a fitted song's sections.
fn section_cues_of(sections: &[PlacedSection]) -> Vec<Cue> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    sections
        .iter()
        .map(|part| {
            let n = counts.entry(part.kind.clone()).or_insert(0);
            *n += 1;
            let mut c = make_cue(format!("song-{}-{n}", part.kind), part.at, CueKind::Marker);
            c.fitted = Some(true);
            c.weight = part.weight.filter(|v| v.is_finite());
            c
        })
        .collect()
}

/// Apply `fit_music` to `document` in place.
pub fn apply_fit_music(
    document: &mut Document,
    op: &FitMusicOp,
) -> Result<FitMusicReceipt, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == op.scene_id)
        .ok_or_else(|| fit_fail(format!("scene {} was not found.", op.scene_id)))?;
    let straight = straighten(document, scene_idx, op);
    let op = straight.as_ref().unwrap_or(op);
    let scene_duration = document.scenes[scene_idx].duration;
    let layer = document.scenes[scene_idx]
        .layers
        .iter()
        .find(|l| l.id == op.layer_id)
        .cloned()
        .ok_or_else(|| fit_fail("layer must be an audio (or video) layer with a sound."))?;
    if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video) || layer.src.is_empty() {
        return Err(fit_fail(
            "layer must be an audio (or video) layer with a sound.",
        ));
    }

    for (field, value) in [("payoff", op.payoff), ("turn", op.turn), ("end", op.end)] {
        if let Some(v) = value
            && !(v.is_finite() && v >= 0.0 && v <= scene_duration + EPS)
        {
            return Err(fit_fail(format!(
                "{field} is a time in seconds within the scene (0 to {scene_duration})."
            )));
        }
    }
    let end = op.end.unwrap_or(scene_duration);
    let grid = bar_grid(&op.analysis, &op.shape.sections).ok_or_else(|| {
        fit_fail("no steady beat was found in the song, so it cannot be cut on bar lines.")
    })?;
    let seconds = op.shape.seconds.unwrap_or(op.analysis.duration);
    let chosen = op.payoff.is_none();
    let picked = song_payoff(
        &op.shape.sections,
        seconds,
        op.shape.whole,
        grid.bar,
        grid.beat,
        grid.downbeat,
        end,
        op.turn,
    );
    let payoff = op.payoff.unwrap_or(picked.payoff);
    if end < payoff + 1.0 {
        return Err(fit_fail("end must be at least 1 s after the payoff."));
    }
    if op.turn.is_some_and(|t| t >= payoff) {
        return Err(fit_fail("turn must come before the payoff."));
    }
    let which = op.plan.unwrap_or(if op.recut {
        FitMusicPlanKind::Recut
    } else {
        FitMusicPlanKind::Stretch
    });
    if let Some(d) = op.drop
        && !(d.is_finite() && d >= 0.0)
    {
        return Err(fit_fail(
            "drop is a time in the song in seconds (0 or more): the drop that lands on the payoff.",
        ));
    }
    if which == FitMusicPlanKind::Stop && op.shape.bars.as_ref().is_none_or(|b| b.lines.is_empty())
    {
        return Err(fit_fail(
            "the song has no measured bars, so plan \"stop\" cannot be used; use plan \"stretch\".",
        ));
    }

    let head_id = fit_music_head(&layer)
        .map(str::to_string)
        .unwrap_or_else(|| layer.id.clone());
    let old: Vec<Layer> = document.scenes[scene_idx]
        .layers
        .iter()
        .filter(|l| l.id == head_id || fit_music_head(l) == Some(head_id.as_str()))
        .cloned()
        .collect();
    let old_ids: HashSet<String> = old.iter().map(|l| l.id.clone()).collect();
    let fps = document
        .fps
        .map(|f| f.as_f64())
        .filter(|&v| v > 0.0)
        .unwrap_or(30.0);
    let free = op.end.is_none();
    let (floor_time, floor_what) = if free {
        latest_start_in_scene(document, &document.scenes[scene_idx], &old_ids, end)
    } else {
        (0.0, None)
    };

    let plan_input = FitMusicPlanInput {
        sections: op.shape.sections.clone(),
        seams: op.shape.seams.clone(),
        seconds,
        whole: op.shape.whole,
        bar: grid.bar,
        beat: grid.beat,
        downbeat: grid.downbeat,
        payoff,
        turn: op.turn,
        end,
        bars: op.shape.bars.clone(),
        drop: op.drop,
        plan: which,
        pinned: op.pinned.is_some(),
        roomy: Some(picked.clone()),
        free,
        floor: floor_time,
        fps,
    };
    let phrases = plan_phrases(op, &plan_input, &document.scenes[scene_idx], &old_ids);
    let mut other_plans_list: Vec<String> = Vec::new();
    let plan = match (which, phrases) {
        (FitMusicPlanKind::Phrases, plan) => plan?,
        (_, phrases) => {
            if let Some(cut) = phrases.ok().and_then(|plan| plan.picture) {
                other_plans_list.push(cut.offer());
            }
            plan_fit_music(&plan_input)?
        }
    };
    if let Some(cut) = &plan.picture {
        follow(document, scene_idx, &old_ids, cut);
    }
    if plan.close.as_ref().is_some_and(|c| c.taken) {
        trim_scene_end(
            document,
            scene_idx,
            &old_ids,
            plan.close.as_ref().unwrap().end,
        );
    }

    let head = old
        .iter()
        .find(|l| l.id == head_id)
        .cloned()
        .unwrap_or(layer);
    let base = head.name.clone();
    let volume = head.volume;
    let dropped_vol_anims = old.iter().any(|l| {
        l.animations
            .iter()
            .any(|a| anim_touches_volume(a) && a.name() != FIT_NAME_IN && a.name() != FIT_NAME_OUT)
    });
    let non_head_old: Vec<&Layer> = old.iter().filter(|l| l.id != head.id).collect();
    let total_pieces = plan.pieces.len();

    let made: Vec<Layer> = plan
        .pieces
        .iter()
        .enumerate()
        .map(|(number, piece)| {
            let mut copy = head.clone();
            copy.id = if number == 0 {
                head.id.clone()
            } else {
                non_head_old
                    .get(number - 1)
                    .map(|l| l.id.clone())
                    .unwrap_or_else(new_id)
            };
            copy.name = if number == 0 {
                base.clone()
            } else {
                format!("{base}-{}", number + 1)
            };
            if number == 0 {
                set_fit_music_head(&mut copy, None);
            } else {
                set_fit_music_head(&mut copy, Some(&head.id));
            }
            copy.media_start = piece.at;
            copy.media_offset = piece.from;
            copy.media_duration = round3(piece.to - piece.from);
            copy.playback_windows.clear();
            let gain = (plan.picture.as_ref()).map_or(1.0, |cut| cut.gain(number));
            let volume = volume * gain;
            copy.volume = volume;
            let stop = round3(piece.at + copy.media_duration);
            let mut anims: Vec<Animation> = copy
                .animations
                .into_iter()
                .filter(|a| !anim_touches_volume(a))
                .map(|mut a| {
                    if number > 0 {
                        set_anim_id(&mut a, new_id());
                    }
                    a
                })
                .collect();
            if piece.fade_in > 0.0 {
                anims.push(make_volume_anim(
                    FIT_NAME_IN,
                    piece.at,
                    piece.fade_in,
                    "linear",
                    0.0,
                    volume,
                ));
            }
            if piece.fade_out > 0.0 {
                let ease = piece
                    .fade_ease
                    .as_deref()
                    .unwrap_or(if number + 1 == total_pieces {
                        "ease-in"
                    } else {
                        "linear"
                    });
                anims.push(make_volume_anim(
                    FIT_NAME_OUT,
                    round3(stop - piece.fade_out),
                    piece.fade_out,
                    ease,
                    volume,
                    0.0,
                ));
            }
            copy.animations = anims;
            copy
        })
        .collect();

    let insert_at = document.scenes[scene_idx]
        .layers
        .iter()
        .position(|l| old_ids.contains(&l.id))
        .unwrap_or(0);
    document.scenes[scene_idx]
        .layers
        .retain(|l| !old_ids.contains(&l.id) && !(l.id.starts_with(ECHO_ID) && l.src == head.src));
    let at = insert_at.min(document.scenes[scene_idx].layers.len());
    for (i, layer_item) in made.into_iter().enumerate() {
        document.scenes[scene_idx].layers.insert(at + i, layer_item);
    }

    let cues = section_cues_of(&plan.sections);
    let next_cues = with_cues(
        document.cues.as_deref(),
        cues,
        &RemoveCuesFilter {
            kinds: vec![CueKind::Marker],
            prefix: Some("song-".to_string()),
            names: Vec::new(),
        },
    );
    document.cues = if next_cues.is_empty() {
        None
    } else {
        Some(next_cues)
    };

    let rhythm_set = if !animates_speed(&head)
        && (constant_speed(&head) - 1.0).abs() < 1e-12
        && op.analysis.bpm.is_some_and(|b| (30.0..=300.0).contains(&b))
        && op.analysis.confidence >= CONFIDENT
        && op.analysis.beats.len() >= 2
    {
        let p0 = &plan.pieces[0];
        op.analysis
            .beats
            .iter()
            .copied()
            .find(|&t| t >= p0.from - EPS && t < p0.to)
            .map(|first| {
                let r = Rhythm {
                    bpm: op.analysis.bpm.unwrap(),
                    offset: round3(p0.at + first - p0.from),
                };
                document.rhythm = Some(r.clone());
                r
            })
    } else {
        None
    };

    let section_lines: Vec<String> = plan
        .sections
        .iter()
        .map(|part| {
            let w = part
                .weight
                .map(|v| format!(", weight {v}"))
                .unwrap_or_default();
            let l = part
                .label
                .as_deref()
                .map(|s| format!(" ({s})"))
                .unwrap_or_default();
            format!("{} s {}{w}{l}", part.at, part.kind)
        })
        .collect();

    for kind in [
        FitMusicPlanKind::Stretch,
        FitMusicPlanKind::Stop,
        FitMusicPlanKind::Recut,
    ] {
        if kind == which {
            continue;
        }
        let mut alt_in = plan_input.clone();
        alt_in.plan = kind;
        if let Ok(alt) = plan_fit_music(&alt_in) {
            let text = match kind {
                FitMusicPlanKind::Phrases => continue,
                FitMusicPlanKind::Recut => {
                    "recut: the song re-arranged, its drops on turn and payoff".to_string()
                }
                FitMusicPlanKind::Stop => {
                    let f = &alt.pieces[0];
                    let facts = alt.facts.as_ref().unwrap();
                    let bars_str = facts
                        .bars
                        .map(|b| format!(" for {b} bars"))
                        .unwrap_or_default();
                    let end_str = match alt.ending {
                        Some(e) => format!("the song's last bar ends {e} s"),
                        None => "then it fades out".to_string(),
                    };
                    format!(
                        "stop: opening {}-{}, the song stops at {} s, drop {} on the payoff{bars_str}, {end_str}",
                        clock_fmt(f.from),
                        clock_fmt(f.to),
                        facts.stop,
                        clock_fmt(facts.drop_from)
                    )
                }
                FitMusicPlanKind::Stretch => {
                    let f = &alt.pieces[0];
                    format!(
                        "stretch: {}-{}, {}",
                        clock_fmt(f.from),
                        clock_fmt(f.to),
                        if alt.ending.is_some() {
                            "plays to the song's own ending"
                        } else {
                            "fades out"
                        }
                    )
                }
            };
            other_plans_list.push(text.chars().take(140).collect());
        }
    }

    let mut final_notes: Vec<String> = plan
        .notes
        .into_iter()
        .filter(|n| !(chosen && n.starts_with("the drop plays ")))
        .collect();
    if dropped_vol_anims {
        final_notes.push(format!(
            "its volume animations (ducks, fades) were removed: run duck_audio {{layer:\"{base}\"}} again (it ducks every piece)"
        ));
    }

    let ending_str = plan.close.as_ref().map(|c| {
        let song_at = |t: f64| round3(t - c.song_offset);
        let mv = |frames: i64| {
            format!(
                "{}{frames} frame{}",
                if frames > 0 { "+" } else { "" },
                if frames.abs() == 1 { "" } else { "s" }
            )
        };
        if c.taken {
            let offer = c.offer.as_ref().unwrap();
            if offer.frames == 0 {
                format!(
                    "{} at {} s (song {} s): the video ends on it",
                    offer.kind,
                    c.end,
                    song_at(c.end)
                )
            } else {
                format!(
                    "{} at {} s (song {} s): the scene end moved {} (was {} s); end:{} keeps it",
                    offer.kind,
                    c.end,
                    song_at(c.end),
                    mv(offer.frames),
                    round3(end),
                    round3(end)
                )
            }
        } else {
            let blocked = match (&c.offer, &floor_what) {
                (Some(o), Some(what)) if o.blocked => {
                    format!(" (not taken: {what} starts at {} s)", round3(floor_time))
                }
                _ => String::new(),
            };
            let there = c
                .offer
                .as_ref()
                .map(|o| {
                    format!(
                        "; {} at {} s (song {} s) would need the scene end moved {}{blocked}",
                        o.kind,
                        o.at,
                        song_at(o.at),
                        mv(o.frames)
                    )
                })
                .unwrap_or_default();
            if let Some(ref r) = c.ring {
                format!(
                    "the song's hit at {} s (song {} s, {}) fades {} s to the end (check's ending: line has the edit that lets it echo){there}",
                    r.at,
                    song_at(r.at),
                    r.kind,
                    r.tail
                )
            } else {
                format!("fades to the end{there}")
            }
        }
    });

    let payoff_str = if let Some(ref pinned) = op.pinned {
        Some(format!("{payoff} s (the cut of board {pinned})"))
    } else if chosen {
        let section_note = picked
            .section_seconds
            .map(|s| format!("; its section runs {s} s in the song"))
            .unwrap_or_default();
        if plan.pieces.len() != 1 {
            let g = picked.groups.max(1);
            Some(format!(
                "{payoff} s (none given: room for {g} group{} of 4 bars and the fade{section_note})",
                if g > 1 { "s" } else { "" }
            ))
        } else {
            let p0 = &plan.pieces[0];
            let heard = round3(p0.at + (p0.to - p0.from) - p0.fade_out - payoff);
            let group_len = GROUP_BARS as f64 * grid.bar;
            let groups = ((heard + grid.beat / 2.0) / group_len).floor() as usize;
            let then = if let Some(r) = plan.close.as_ref().and_then(|c| c.ring.as_ref()) {
                format!("then its last hit fades {} s", r.tail)
            } else if p0.fade_out > 0.0 {
                format!("then {} s to fade", round3(p0.fade_out))
            } else {
                "then the song's own ending".to_string()
            };
            if groups >= 1 {
                Some(format!(
                    "{payoff} s (none given: the drop plays {groups} group{} of 4 bars, {heard} s, {then}{section_note})",
                    if groups == 1 { "" } else { "s" }
                ))
            } else {
                let offer = picked
                    .one_group
                    .filter(|&og| og < payoff)
                    .map(|og| format!("; payoff {og} s gives it the group"))
                    .unwrap_or_default();
                Some(format!(
                    "{payoff} s (none given: 45% of the video before the drop; it plays {heard} s, under one group of 4 bars ({} s), {then}{offer}{section_note})",
                    round3(group_len)
                ))
            }
        }
    } else {
        None
    };

    Ok(FitMusicReceipt {
        layer: base,
        pieces: total_pieces,
        plays: plan
            .pieces
            .iter()
            .map(|p| format!("{}-{}", clock_fmt(p.from), clock_fmt(p.to)))
            .collect::<Vec<_>>()
            .join(", "),
        payoff: payoff_str,
        sections: section_lines,
        ending: ending_str,
        rhythm: rhythm_set.map(|r| {
            format!(
                "{} bpm, first beat {} s (set from the song's measured beats)",
                r.bpm, r.offset
            )
        }),
        plans: (!other_plans_list.is_empty()).then_some(other_plans_list),
        notes: (!final_notes.is_empty()).then_some(final_notes),
    })
}

// ---------------------------------------------------------------- Music map

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyEstimate {
    pub tonic: usize,
    pub minor: bool,
    pub name: String,
    pub score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhraseGrid {
    pub four: usize,
    pub eight: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicMapSection {
    pub from: f64,
    pub to: f64,
    pub bar: usize,
    pub bars: usize,
    pub kind: String,
    pub energy: u8,
    pub vocals: Option<String>,
    pub key: Option<String>,
    pub edge: u8,
    pub no_kick: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicMap {
    pub name: String,
    pub seconds: f64,
    pub bar: f64,
    pub bpm: f64,
    pub lines: Vec<f64>,
    pub energy: Vec<u8>,
    pub key: Option<KeyEstimate>,
    pub phrase: PhraseGrid,
    pub voice: Vec<[f64; 2]>,
    pub vocals_measured: bool,
    pub chroma: Option<Vec<[f64; 12]>>,
    /// When the last chord is struck, for a song that lets it ring out alone.
    pub chord: Option<f64>,
    pub sections: Vec<MusicMapSection>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NearestPhraseEdge {
    pub t: f64,
    pub bar: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinSideFacts {
    pub t: f64,
    pub bar: usize,
    pub beat: f64,
    pub on: Option<String>,
    pub edge: u8,
    pub kind: Option<String>,
    pub energy: Option<u8>,
    pub key: Option<KeyEstimate>,
    pub chroma: Option<[f64; 12]>,
    pub sung: bool,
    pub nearest: Option<NearestPhraseEdge>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClickRisk {
    pub risk: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongJoin {
    pub at: f64,
    pub kind: String,
    pub gap: f64,
    pub left: Option<JoinSideFacts>,
    pub right: Option<JoinSideFacts>,
    pub step: Option<i32>,
    pub key_distance: Option<usize>,
    pub chroma: Option<f64>,
    pub click: ClickRisk,
    pub flags: Vec<String>,
    pub advice: Vec<String>,
    pub layers: Vec<String>,
}

fn pearson_corr(a: &[f64; 12], b: &[f64; 12]) -> f64 {
    let ma: f64 = a.iter().sum::<f64>() / 12.0;
    let mb: f64 = b.iter().sum::<f64>() / 12.0;
    let (mut dot, mut na, mut nb) = (0.0, 0.0, 0.0);
    for i in 0..12 {
        let da = a[i] - ma;
        let db = b[i] - mb;
        dot += da * db;
        na += da * da;
        nb += db * db;
    }
    if na > 0.0 && nb > 0.0 {
        dot / (na * nb).sqrt()
    } else {
        0.0
    }
}

/// Krumhansl-Kessler key detection from a 12-bin chroma vector (`keyOf`).
pub fn key_of(chroma: &[f64; 12]) -> Option<KeyEstimate> {
    if !chroma.iter().any(|&v| v > 0.0) {
        return None;
    }
    let mut best: Option<KeyEstimate> = None;
    for tonic in 0..12 {
        for (minor, profile) in [(false, &MAJOR_PROFILE), (true, &MINOR_PROFILE)] {
            let mut rotated = [0.0; 12];
            for i in 0..12 {
                rotated[i] = profile[(i + 12 - tonic) % 12];
            }
            let score = pearson_corr(chroma, &rotated);
            if best.as_ref().is_none_or(|b| score > b.score) {
                best = Some(KeyEstimate {
                    tonic,
                    minor,
                    name: format!("{}{}", NOTES[tonic], if minor { "m" } else { "" }),
                    score: round2(score),
                });
            }
        }
    }
    best
}

/// Circle-of-fifths distance (0..=6) between two keys (`keyDistance`).
pub fn key_distance(a: Option<&KeyEstimate>, b: Option<&KeyEstimate>) -> Option<usize> {
    let (a, b) = (a?, b?);
    let major = |k: &KeyEstimate| if k.minor { (k.tonic + 3) % 12 } else { k.tonic };
    let fifths = |t: usize| (t * 7) % 12;
    let gap = fifths(major(a)).abs_diff(fifths(major(b)));
    Some(gap.min(12 - gap))
}

fn sum_chroma(rows: &[[f64; 12]]) -> [f64; 12] {
    let mut sum = [0.0; 12];
    for row in rows {
        for i in 0..12 {
            sum[i] += row[i];
        }
    }
    sum
}

fn cosine_12(a: &[f64; 12], b: &[f64; 12]) -> Option<f64> {
    let (mut dot, mut na, mut nb) = (0.0, 0.0, 0.0);
    for i in 0..12 {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    (na > 0.0 && nb > 0.0).then(|| dot / (na * nb).sqrt())
}

fn energy_of_db(db: f64) -> u8 {
    (((ENERGY_RANGE + db) / ENERGY_RANGE) * 100.0)
        .clamp(0.0, 100.0)
        .round() as u8
}

fn edge_of(grid: PhraseGrid, bar: usize) -> u8 {
    if (bar as isize - grid.eight as isize).rem_euclid(8) == 0 {
        8
    } else if (bar as isize - grid.four as isize).rem_euclid(4) == 0 {
        4
    } else {
        0
    }
}

/// Build a bar-grid section/energy/key map from a song shape.
pub fn build_music_map(shape: &SongShape, name: &str) -> Option<MusicMap> {
    let bars = shape.bars.as_ref()?;
    let lines = &bars.lines;
    if lines.len() < 4 {
        return None;
    }
    let gaps: Vec<f64> = lines.windows(2).map(|w| w[1] - w[0]).collect();
    let bar = median_f64(&gaps);
    if bar.is_nan() || bar <= 0.0 {
        return None;
    }
    let last_bar = bars
        .last
        .as_ref()
        .and_then(|l| l.bar)
        .unwrap_or(lines.len() - 1);
    let total = last_bar + 1;
    let energy: Vec<u8> = bars.all.iter().copied().map(energy_of_db).collect();
    let out: HashSet<usize> = bars.out.iter().copied().collect();
    let seconds = shape
        .seconds
        .unwrap_or_else(|| lines.last().copied().unwrap_or(0.0) + bar);
    let vocals_measured = shape.vocals.as_deref() == Some("whisper");

    struct Edge {
        bar: usize,
        kind: Option<String>,
        weight: f64,
    }
    let sure = |at: f64, idx: usize| (1.0 - (2.0 * (at - lines[idx]).abs()) / bar).max(0.1);
    let mut found = vec![Edge {
        bar: 0,
        kind: None,
        weight: 1.0,
    }];
    for part in &shape.sections {
        let idx = bar_index_at(lines, part.at).min(total - 1);
        let w = if part.kind == "drop" { 2.0 } else { 1.5 };
        found.push(Edge {
            bar: idx,
            kind: Some(part.kind.clone()),
            weight: w * sure(part.at, idx),
        });
    }
    for &at in &shape.marks {
        let idx = bar_index_at(lines, at).min(total - 1);
        found.push(Edge {
            bar: idx,
            kind: None,
            weight: sure(at, idx),
        });
    }
    found.sort_by(|a, b| {
        a.bar
            .cmp(&b.bar)
            .then_with(|| b.kind.is_some().cmp(&a.kind.is_some()))
    });

    let mut kept: Vec<Edge> = Vec::new();
    for edge in found {
        if let Some(last) = kept.last_mut() {
            if edge.bar == last.bar {
                if last.kind.is_none() && edge.kind.is_some() {
                    *last = edge;
                }
                continue;
            }
            if edge.bar - last.bar < MIN_SECTION_BARS {
                if edge.kind.is_some() && last.kind.is_none() && last.bar > 0 {
                    kept.pop();
                } else if edge.kind.is_none() || last.kind.is_some() {
                    continue;
                }
            }
        }
        kept.push(edge);
    }

    let phrase = {
        let starts: Vec<&Edge> = kept
            .iter()
            .filter(|e| e.bar > 0 || e.kind.is_some())
            .collect();
        let score = |modulus: usize| -> Vec<f64> {
            (0..modulus)
                .map(|phase| {
                    starts
                        .iter()
                        .filter(|e| e.bar % modulus == phase)
                        .map(|e| e.weight)
                        .sum()
                })
                .collect()
        };
        let four = score(4);
        let p4 = four
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(i, _)| i)
            .unwrap_or(0);
        let eight = score(8);
        let p8 = eight
            .iter()
            .enumerate()
            .filter(|&(phase, _)| phase % 4 == p4)
            .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(i, _)| i)
            .unwrap_or(p4);
        PhraseGrid {
            four: p4,
            eight: p8,
        }
    };

    let mut energy_slice: Vec<f64> = energy.iter().take(total).map(|&e| e as f64).collect();
    energy_slice.sort_by(|a, b| a.total_cmp(b));
    let loud = if energy_slice.is_empty() {
        0.0
    } else {
        let idx =
            ((0.75 * (energy_slice.len() - 1) as f64).floor() as usize).min(energy_slice.len() - 1);
        energy_slice[idx]
    };
    let has_drop = kept.iter().any(|e| e.kind.as_deref() == Some("drop"));
    let mut seen_loud = false;

    let vocals_in = |from: f64, to: f64| -> Option<String> {
        if !vocals_measured {
            return None;
        }
        let mut covered = 0.0;
        for &[a, b] in &shape.voice {
            covered += (b.min(to) - a.max(from)).max(0.0);
        }
        let share = covered / (to - from).max(0.001);
        Some(
            if share >= VOCAL_SHARE {
                "vocals"
            } else if share >= SOME_VOCAL_SHARE {
                "some vocals"
            } else {
                "no vocals"
            }
            .to_string(),
        )
    };

    let sections: Vec<MusicMapSection> = kept
        .iter()
        .enumerate()
        .map(|(idx, edge)| {
            let end = kept.get(idx + 1).map(|e| e.bar).unwrap_or(total);
            let span_len = end.saturating_sub(edge.bar).max(1);
            let level = if edge.bar < energy.len() {
                let s = &energy[edge.bar..end.min(energy.len())];
                if s.is_empty() {
                    0.0
                } else {
                    s.iter().map(|&v| v as f64).sum::<f64>() / s.len() as f64
                }
            } else {
                0.0
            };
            let out_count = (edge.bar..end).filter(|b| out.contains(b)).count();
            let quiet = out_count as f64 / span_len as f64 >= 0.5;
            let kind = match &edge.kind {
                Some(k) => k.clone(),
                None => {
                    if idx == 0 {
                        "intro".to_string()
                    } else if level >= loud - 6.0 {
                        if has_drop { "drop" } else { "chorus" }.to_string()
                    } else if level < loud - 15.0 || quiet {
                        if end >= total && seen_loud {
                            "outro"
                        } else {
                            "break"
                        }
                        .to_string()
                    } else if seen_loud {
                        "bridge".to_string()
                    } else {
                        "verse".to_string()
                    }
                }
            };
            if kind == "drop" || kind == "chorus" {
                seen_loud = true;
            }
            let from = if edge.bar == 0 { 0.0 } else { lines[edge.bar] };
            let to = if end >= total {
                seconds.min(
                    bars.last
                        .as_ref()
                        .and_then(|l| l.end)
                        .unwrap_or_else(|| lines[total - 1] + bar),
                )
            } else {
                lines[end]
            };
            let key = shape.chroma.as_ref().and_then(|ch| {
                let slice = &ch[edge.bar.min(ch.len())..end.min(ch.len())];
                key_of(&sum_chroma(slice)).map(|k| k.name)
            });
            MusicMapSection {
                from: round3(from),
                to: round3(to),
                bar: edge.bar,
                bars: end.saturating_sub(edge.bar),
                kind,
                energy: level.clamp(0.0, 100.0).round() as u8,
                vocals: vocals_in(from, to),
                key,
                edge: edge_of(phrase, edge.bar),
                no_kick: quiet,
            }
        })
        .collect();

    let overall_key = shape
        .chroma
        .as_ref()
        .and_then(|ch| key_of(&sum_chroma(&ch[..total.min(ch.len())])));

    Some(MusicMap {
        name: name.to_string(),
        seconds,
        bar: round3(bar),
        bpm: (240.0 / bar).round(),
        lines: lines.clone(),
        energy,
        key: overall_key,
        phrase,
        voice: shape.voice.clone(),
        vocals_measured,
        chroma: shape.chroma.clone(),
        chord: bars.last.as_ref().and_then(|last| last.chord),
        sections,
    })
}

/// Section playing at song second `time` (`sectionAt`).
pub fn section_at(map: &MusicMap, time: f64) -> Option<&MusicMapSection> {
    let mut found = map.sections.first()?;
    for part in &map.sections {
        if part.from <= time + 1e-6 {
            found = part;
        }
    }
    Some(found)
}

/// Render the music map as text (at most `limit` lines, default 15) (`musicMapText`).
pub fn music_map_text(map: Option<&MusicMap>, limit: usize) -> String {
    let Some(map) = map else {
        return "music: no steady beat, so no bar grid and no map (the song's sections are in `song sections:`)"
            .to_string();
    };
    let limit = if limit == 0 { MAX_MAP_LINES } else { limit };
    let key_part = map
        .key
        .as_ref()
        .map(|k| format!(", key {}", k.name))
        .unwrap_or_default();
    let voc_part = if map.vocals_measured {
        ""
    } else {
        "; vocals not measured"
    };
    let head = format!(
        "music {}: {} s, {} bars of {} s ({} bpm){key_part}; 4-bar phrases start on bar {}, 8-bar on bar {}{voc_part}; bars count from 1, e = energy 0-100",
        map.name,
        round1(map.seconds),
        map.lines.len(),
        round2(map.bar),
        map.bpm,
        map.phrase.four + 1,
        map.phrase.eight + 1
    );
    let mut rows: Vec<String> = map
        .sections
        .iter()
        .map(|part| {
            let edge_str = match part.edge {
                8 => "an 8-bar edge",
                4 => "a 4-bar edge",
                _ => "off the phrase grid",
            };
            let kick = if part.no_kick { ", no kick" } else { "" };
            let voc = part
                .vocals
                .as_deref()
                .map(|v| format!(", {v}"))
                .unwrap_or_default();
            let k = part
                .key
                .as_deref()
                .map(|v| format!(", {v}"))
                .unwrap_or_default();
            format!(
                "  {:<6} {:.1}-{:.1} s, bars {}-{}, e{}{kick}{voc}{k}, {} {edge_str}",
                part.kind,
                part.from,
                part.to,
                part.bar + 1,
                part.bar + part.bars,
                part.energy,
                if part.edge > 0 { "starts on" } else { "starts" }
            )
        })
        .collect();
    let room = limit.saturating_sub(1).max(1);
    if rows.len() > room {
        let extra = rows.len() - room + 1;
        let last_to = map.sections.last().map(|s| s.to).unwrap_or(0.0);
        rows.truncate(room - 1);
        rows.push(format!("  and {extra} more sections up to {last_to:.1} s"));
    }
    let mut out = vec![head];
    out.extend(rows);
    out.join("\n")
}

fn nearest_phrase_edge(map: &MusicMap, t: f64) -> Option<NearestPhraseEdge> {
    let mut best: Option<NearestPhraseEdge> = None;
    for bar in 0..map.lines.len() {
        if edge_of(map.phrase, bar) == 0 {
            continue;
        }
        let lt = map.lines[bar];
        if best
            .as_ref()
            .is_none_or(|b| (lt - t).abs() < (b.t - t).abs())
        {
            best = Some(NearestPhraseEdge {
                t: round3(lt),
                bar: bar + 1,
            });
        }
    }
    best
}

/// Measure bar/beat/phrase/key/vocal facts at song second `t` on `"left"` or `"right"` side (`sideFacts`).
pub fn side_facts(map: &MusicMap, t: f64, is_left: bool) -> JoinSideFacts {
    let index = bar_of(&map.lines, t);
    let length = map
        .lines
        .get(index + 1)
        .copied()
        .unwrap_or_else(|| map.lines[index] + map.bar)
        - map.lines[index];
    let beat = ((t - map.lines[index]) / length.max(1e-6)).max(0.0) * 4.0;
    let near_beat = beat.round() as usize;
    let away = (beat - near_beat as f64).abs() * (length / 4.0);
    let on_bar = near_beat == 0 || near_beat == 4;
    let bar = index + usize::from(near_beat == 4);
    let on = (away <= ON_BAR).then(|| {
        if on_bar {
            "the 1".to_string()
        } else {
            format!("beat {}", near_beat + 1)
        }
    });
    let starts_bar = away <= ON_BAR && on_bar;

    let near = if is_left { t - 0.01 } else { t + 0.01 };
    let part = section_at(map, near);
    let here = bar_of(&map.lines, near);
    let chroma = map.chroma.as_ref().and_then(|ch| {
        let slice = if is_left {
            &ch[here.saturating_sub(1).min(ch.len())..(here + 1).min(ch.len())]
        } else {
            &ch[here.min(ch.len())..(here + 2).min(ch.len())]
        };
        (!slice.is_empty()).then(|| sum_chroma(slice))
    });
    let sung = map.vocals_measured
        && map
            .voice
            .iter()
            .any(|&[from, to]| t > from + 0.3 && t < to - 0.3);
    // The last chord is a place to enter on its own, wherever the phrases stand.
    let ends = !is_left && (map.chord).is_some_and(|chord| (t - chord).abs() <= ON_BAR);
    let edge = match (ends, starts_bar) {
        (true, _) => GROUP_BARS as u8,
        (_, true) => edge_of(map.phrase, bar),
        _ => 0,
    };
    let on = if ends {
        Some(LAST_CHORD.to_string())
    } else {
        on
    };
    let energy = if !map.energy.is_empty() {
        Some(map.energy[here.min(map.energy.len() - 1)])
    } else {
        None
    };

    JoinSideFacts {
        t: round2(t),
        bar: bar + 1,
        beat: round1(beat + 1.0),
        on,
        edge,
        kind: part.map(|p| p.kind.clone()),
        energy,
        key: chroma.as_ref().and_then(key_of),
        chroma,
        sung,
        nearest: if edge > 0 {
            None
        } else {
            nearest_phrase_edge(map, t)
        },
    }
}

/// Fade length (seconds) at start (`dir > 0`) or end (`dir < 0`) of a layer (`fadeLength`).
pub fn fade_length(layer: &Layer, range: kino_anim::MediaPlaybackRange, dir: i32) -> f64 {
    let edge = if dir > 0 {
        range.start
    } else {
        range.end - 1e-4
    };
    let plateau = volume_at(layer, (range.start + range.end) / 2.0);
    if plateau.is_nan() || plateau <= 0.0 {
        return 0.0;
    }
    let reaches = |t: f64| {
        let sample_t = if dir > 0 { edge + t } else { edge - t };
        volume_at(layer, sample_t) >= plateau * 0.95
    };
    if reaches(0.0) {
        return 0.0;
    }
    let limit = 4.0_f64.min(range.end - range.start);
    let mut t = 0.002;
    while t <= limit {
        if reaches(t) {
            return round3(t);
        }
        t += 0.002;
    }
    round3(limit)
}

/// Analyze every song entry, jump, gap, song change, and early cut in `scene` (`songJoins`).
pub fn song_joins(scene: &Scene, maps: &HashMap<String, MusicMap>) -> Vec<SongJoin> {
    struct PieceInfo<'a> {
        layer: &'a Layer,
        start: f64,
        end: f64,
        from: f64,
        to: f64,
        fade_in: f64,
        fade_out: f64,
    }
    let mut pieces: Vec<PieceInfo<'_>> = Vec::new();
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Audio
            || layer.src.is_empty()
            || !layer_enabled(layer)
            || is_effect(layer)
            || is_move_layer(layer)
            || !maps.contains_key(&layer.src)
            || layer.volume.is_nan()
            || layer.volume <= 0.0
        {
            continue;
        }
        let Some(range) = media_playback_range(layer, scene.duration) else {
            continue;
        };
        if range.remapped {
            continue;
        }
        pieces.push(PieceInfo {
            layer,
            start: range.start,
            end: range.end,
            from: range.offset,
            to: range.offset + range.duration,
            fade_in: fade_length(layer, range, 1),
            fade_out: fade_length(layer, range, -1),
        });
    }
    pieces.sort_by(|a, b| {
        a.start
            .total_cmp(&b.start)
            .then_with(|| a.end.total_cmp(&b.end))
    });

    let click_of = |out: f64, into: f64| -> ClickRisk {
        let a = out >= FADE_OK;
        let b = into >= FADE_OK;
        let fades = format!(
            "fade out {} ms, in {} ms",
            (out * 1000.0).round() as i64,
            (into * 1000.0).round() as i64
        );
        if a && b {
            ClickRisk {
                risk: "none".to_string(),
                text: format!("no click ({fades})"),
            }
        } else if a || b {
            ClickRisk {
                risk: "low".to_string(),
                text: format!(
                    "click risk low: only the {} side fades ({fades})",
                    if a { "left" } else { "right" }
                ),
            }
        } else {
            ClickRisk {
                risk: "high".to_string(),
                text: format!("click risk high: neither side fades ({fades})"),
            }
        }
    };

    let make_join = |map_a: &MusicMap,
                     map_b: &MusicMap,
                     a: &PieceInfo<'_>,
                     b: &PieceInfo<'_>,
                     at: f64,
                     kind: &str|
     -> SongJoin {
        let left = side_facts(map_a, a.to, true);
        let right = side_facts(map_b, b.from, false);
        let mut flags = Vec::new();
        if left.edge == 0 {
            flags.push(format!(
                "left is {}",
                if left.on.is_some() {
                    "off the phrase"
                } else {
                    "mid-bar"
                }
            ));
        }
        if right.edge == 0 {
            flags.push(format!(
                "right is {}",
                if right.on.is_some() {
                    "off the phrase"
                } else {
                    "mid-bar"
                }
            ));
        }
        if left.sung {
            flags.push("left cuts through a sung line".to_string());
        }
        // A song may come to rest on its last chord, and one chord has no key of its own.
        let ends = right.on.as_deref() == Some(LAST_CHORD);
        let step = match (left.energy, right.energy) {
            (Some(le), Some(re)) if !ends => Some(re as i32 - le as i32),
            _ => None,
        };
        let keys = (!ends)
            .then(|| key_distance(left.key.as_ref(), right.key.as_ref()))
            .flatten();
        let similarity = match (&left.chroma, &right.chroma) {
            (Some(lc), Some(rc)) => cosine_12(lc, rc).map(round2),
            _ => None,
        };
        let mut advice = Vec::new();
        if right.edge == 0
            && let Some(ref nr) = right.nearest
        {
            advice.push(format!(
                    "enter on the phrase edge: {{\"op\":\"update_layer\",\"layer\":\"{}\",\"properties\":{{\"mediaOffset\":{}}}}}",
                    b.layer.name, nr.t
                ));
        }
        if left.edge == 0
            && let Some(ref nl) = left.nearest
        {
            advice.push(format!(
                    "end {} on the phrase edge at song {} s (bar {}): its mediaDuration {} becomes {} (the join moves {} s; move its fade out and the next piece with it)",
                    a.layer.name,
                    nl.t,
                    nl.bar,
                    round3(if a.layer.media_duration > 0.0 { a.layer.media_duration } else { a.end - a.start }),
                    round3((a.end - a.start) + nl.t - a.to),
                    round2(nl.t - a.to)
                ));
        }
        SongJoin {
            at: round2(at),
            kind: kind.to_string(),
            gap: round3((b.start - a.end).max(0.0)),
            left: Some(left),
            right: Some(right),
            step,
            key_distance: keys,
            chroma: similarity,
            click: click_of(a.fade_out, b.fade_in),
            flags,
            advice,
            layers: vec![a.layer.name.clone(), b.layer.name.clone()],
        }
    };

    let mut joins = Vec::new();
    if let Some(first) = pieces.first()
        && first.from > 0.3
    {
        let right = side_facts(&maps[&first.layer.src], first.from, false);
        let flags = if right.edge > 0 {
            Vec::new()
        } else {
            vec![format!(
                "starts {}",
                if right.on.is_some() {
                    "off the phrase"
                } else {
                    "mid-bar"
                }
            )]
        };
        let advice = if right.edge == 0 {
            right
                    .nearest
                    .as_ref()
                    .map(|n| {
                        vec![format!(
                            "enter on the phrase edge: {{\"op\":\"update_layer\",\"layer\":\"{}\",\"properties\":{{\"mediaOffset\":{}}}}}",
                            first.layer.name, n.t
                        )]
                    })
                    .unwrap_or_default()
        } else {
            Vec::new()
        };
        let click = if first.fade_in >= FADE_OK {
            ClickRisk {
                risk: "none".to_string(),
                text: format!(
                    "no click (fade in {} ms)",
                    (first.fade_in * 1000.0).round() as i64
                ),
            }
        } else {
            ClickRisk {
                risk: "high".to_string(),
                text: "click risk high: no fade in".to_string(),
            }
        };
        joins.push(SongJoin {
            at: round2(first.start),
            kind: "in".to_string(),
            gap: 0.0,
            left: None,
            right: Some(right),
            step: None,
            key_distance: None,
            chroma: None,
            click,
            flags,
            advice,
            layers: vec![first.layer.name.clone()],
        });
    }

    for pair in pieces.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let gap = b.start - a.end;
        if gap > 1.0 {
            continue;
        }
        let map_a = &maps[&a.layer.src];
        let map_b = &maps[&b.layer.src];
        if a.layer.src != b.layer.src {
            joins.push(make_join(map_a, map_b, a, b, b.start, "song change"));
            continue;
        }
        let jump = b.from - (a.from + (b.start - a.start));
        if jump.abs() > 0.05 {
            joins.push(make_join(map_a, map_b, a, b, b.start, "jump"));
        } else if gap >= 0.05 {
            joins.push(make_join(map_a, map_b, a, b, b.start, "gap"));
        }
    }

    if let Some(last) = pieces.last() {
        let map = &maps[&last.layer.src];
        let ends = map.sections.last().map(|s| s.to).unwrap_or(map.seconds);
        let rings = (map.chord).is_some_and(|chord| last.to >= chord + RING_LEAST);
        if !rings && last.to < ends - 0.5_f64.max(map.bar / 2.0) && last.to > 0.0 {
            let left = side_facts(map, last.to, true);
            let mut flags = if left.edge > 0 {
                Vec::new()
            } else {
                vec![format!(
                    "ends {}",
                    if left.on.is_some() {
                        "off the phrase"
                    } else {
                        "mid-bar"
                    }
                )]
            };
            if left.sung {
                flags.push("cuts through a sung line".to_string());
            }
            let advice = if left.edge == 0 {
                left.nearest
                    .as_ref()
                    .map(|n| {
                        vec![format!(
                            "end {} on the phrase edge at song {} s (bar {}), then fade out",
                            last.layer.name, n.t, n.bar
                        )]
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let click = if last.fade_out >= FADE_OK {
                ClickRisk {
                    risk: "none".to_string(),
                    text: format!(
                        "no click (fade out {} ms)",
                        (last.fade_out * 1000.0).round() as i64
                    ),
                }
            } else {
                ClickRisk {
                    risk: "high".to_string(),
                    text: "click risk high: no fade out".to_string(),
                }
            };
            joins.push(SongJoin {
                at: round2(last.end),
                kind: "out".to_string(),
                gap: 0.0,
                left: Some(left),
                right: None,
                step: None,
                key_distance: None,
                chroma: None,
                click,
                flags,
                advice,
                layers: vec![last.layer.name.clone()],
            });
        }
    }

    joins
}

/// Format join list as text (`joinsText`).
pub fn joins_text(joins: &[SongJoin], limit: usize) -> String {
    if joins.is_empty() {
        return String::new();
    }
    let limit = if limit == 0 { 6 } else { limit };
    let where_str = |s: &JoinSideFacts| -> String {
        let detail = match s.on.as_deref() {
            Some("the 1") => "on the 1".to_string(),
            Some(o) => format!("on {o}"),
            None => format!("beat {} (mid-beat)", s.beat),
        };
        format!("bar {} {detail}", s.bar)
    };
    let side_str = |s: &JoinSideFacts| -> String {
        let edge = if s.edge > 0 {
            format!("({}-bar edge)", s.edge)
        } else {
            "(off the phrase edge)".to_string()
        };
        let kind = s
            .kind
            .as_deref()
            .map(|k| format!(", {k} e{}", s.energy.unwrap_or(0)))
            .unwrap_or_default();
        let key = s
            .key
            .as_ref()
            .map(|k| format!(", {}", k.name))
            .unwrap_or_default();
        format!("{} {edge}{kind}{key}", where_str(s))
    };
    let mut lines: Vec<String> = joins
        .iter()
        .take(limit)
        .map(|join| {
            let head = format!("  {:.1} s {}", join.at, join.kind);
            let sides = match (&join.left, &join.right) {
                (Some(l), Some(r)) => {
                    format!(
                        ": left song {} s {} | right song {} s {}",
                        l.t,
                        side_str(l),
                        r.t,
                        side_str(r)
                    )
                }
                (None, Some(r)) => format!(": from song {} s {}", r.t, side_str(r)),
                (Some(l), None) => format!(": to song {} s {}", l.t, side_str(l)),
                _ => String::new(),
            };
            let mut facts = Vec::new();
            if let Some(st) = join.step {
                facts.push(format!("energy {}{st}", if st > 0 { "+" } else { "" }));
            }
            if let Some(kd) = join.key_distance {
                facts.push(format!("key {kd} fifths apart"));
            }
            if let Some(ch) = join.chroma {
                facts.push(format!("chroma {ch}"));
            }
            facts.push(join.click.text.clone());
            facts.extend(join.flags.iter().cloned());
            let adv = if join.advice.is_empty() {
                String::new()
            } else {
                format!("\n    to move it: {}", join.advice.join(" | "))
            };
            format!("{head}{sides}; {}{adv}", facts.join("; "))
        })
        .collect();
    if joins.len() > limit {
        lines.push(format!("  and {} more joins", joins.len() - limit));
    }
    format!("song joins (facts, not rules):\n{}", lines.join("\n"))
}

// ---------------------------------------------------------------- Song events

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SongEventOnset {
    pub at: f64,
    pub weight: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SongEventGrid {
    #[serde(default)]
    pub onsets: Vec<SongEventOnset>,
    #[serde(default)]
    pub beats: Vec<f64>,
    #[serde(default)]
    pub bars: Vec<BarLineMark>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitAround {
    pub at: f64,
    pub weight: f64,
    pub line: Option<String>,
    pub strongest: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MovedCut {
    pub from: f64,
    pub to: f64,
    pub event: String,
    pub layers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StayedCut {
    pub at: f64,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapCutsResult {
    pub reach: f64,
    pub reach_from: String,
    pub moved: Vec<MovedCut>,
    pub stayed: Vec<StayedCut>,
}

fn line_at_grid(grid: &SongEventGrid, at: f64) -> Option<String> {
    grid.bars
        .iter()
        .find(|b| (b.at - at).abs() <= ON_LINE)
        .map(|b| format!("{} line", b.kind))
}

/// Where a video that ends at `end` ends instead when its song rings out from `hit`.
fn ring_end(hit: f64, end: f64) -> f64 {
    round2((hit + ECHO_MAX).min((hit + ECHO_MIN).max(end)))
}

/// Strong onsets within `HIT_SPAN` s of `end`: phrase lines first, then bar lines, and in each the
/// strongest that moves the end least.
pub fn hits_around(grid: &SongEventGrid, end: f64, plays_to: f64, count: usize) -> Vec<HitAround> {
    let near: Vec<&SongEventOnset> = grid
        .onsets
        .iter()
        .filter(|o| {
            o.weight.is_finite()
                && o.weight >= STRONG_WEIGHT
                && (o.at - end).abs() <= HIT_SPAN
                && o.at < plays_to - RING_MIN
        })
        .collect();
    if near.is_empty() {
        return Vec::new();
    }
    let top = near
        .iter()
        .map(|o| o.weight)
        .fold(f64::NEG_INFINITY, f64::max);
    let rank = |h: &HitAround| match h.line.as_deref() {
        Some("phrase line") => 0u8,
        Some("bar line") => 1,
        _ => 2,
    };
    let mut hits: Vec<HitAround> = near
        .into_iter()
        .map(|o| HitAround {
            at: round2(o.at),
            weight: round2(o.weight),
            line: line_at_grid(grid, o.at),
            strongest: (o.weight - top).abs() < 1e-12,
        })
        .collect();
    let worth = |h: &HitAround| h.weight - END_MOVE_COST * (ring_end(h.at, end) - end).abs();
    hits.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| worth(b).total_cmp(&worth(a)))
            .then_with(|| (a.at - end).abs().total_cmp(&(b.at - end).abs()))
    });
    hits.truncate(count);
    hits
}

/// The echo [`end_on_hit_ops`] gave `song`'s last hit.
fn ring_echo<'a>(scene: &'a Scene, song: &Layer) -> Option<&'a Layer> {
    (scene.layers.iter()).find(|l| l.id.starts_with(ECHO_ID) && l.src == song.src)
}

/// The scene second of the hit that `song` already rings from to the end.
pub fn ringing_hit(song: &Layer, scene: &Scene) -> Option<f64> {
    let ring = song.animations.iter().find(|a| a.name() == RING_NAME)?;
    let hit = round2(ring.start() - RING_HOLD);
    let echo = ring_echo(scene, song)?;
    let after = scene.duration - hit;
    ((echo.media_start + ECHO_LEAD - hit).abs() <= 0.02
        && (ECHO_MIN - 0.02..=ECHO_MAX + 0.02).contains(&after))
    .then_some(hit)
}

/// Whether the song ends the way kino's own ops end it: fit_music's fade, or the ring of
/// [`end_on_hit_ops`], reaching silence at `end`.
pub fn planned_ending(song: &Layer, end: f64) -> bool {
    song.animations.iter().any(|a| {
        let long = anim_duration(a);
        (a.name() == FIT_NAME_OUT || (a.name() == RING_NAME && long <= RING_MAX))
            && (a.start() + long - end).abs() <= 0.02
    })
}

/// The longest last hit of an ending made of a stop, a silence and one hit, seconds.
const LAST_HIT_MAX: f64 = 2.0;
/// The shortest silence before that hit.
const STOP_MIN: f64 = 0.2;

/// An ending made of a song stop, a silence and one last hit: when the silence starts and when
/// the hit does. `songs` are the scene's music layers, heard together. None for any other ending.
pub fn hit_after_silence(scene: &Scene, songs: &[&Layer]) -> Option<(f64, f64)> {
    const STEP: f64 = 0.02;
    let parts: Vec<(&Layer, Vec<MediaPlaybackRange>)> = songs
        .iter()
        .map(|song| (*song, audible_ranges(&scene.layers, song, scene.duration)))
        .collect();
    let sounds = |time: f64| {
        parts.iter().any(|(song, ranges)| {
            ranges.iter().any(|r| time >= r.start && time < r.end) && volume_at(song, time) > 0.02
        })
    };
    // Backwards from the end: the ring's silent tail, the hit, the silence, the song.
    let steps = (scene.duration / STEP).floor() as usize;
    let mut back = (0..=steps).rev().map(|step| step as f64 * STEP);
    let hit_end = back.find(|time| sounds(*time))?;
    let silent = back.find(|time| !sounds(*time))?;
    let hit = silent + STEP;
    // The fade every new song gets starts at its full level: over a silent end it is a blip.
    let blip = songs.iter().any(|song| {
        (song.animations.iter())
            .any(|a| a.name() == TAIL_FADE && (a.start() - hit).abs() <= 2.0 * STEP)
    });
    if blip || hit_end - hit > LAST_HIT_MAX || scene.duration - hit_end > LAST_HIT_MAX {
        return None;
    }
    let stop = back.find(|time| sounds(*time))? + STEP;
    (hit - stop >= STOP_MIN).then(|| (round2(stop), round2(hit)))
}

pub fn hits_text(hits: &[HitAround]) -> String {
    let items: Vec<String> = hits
        .iter()
        .map(|h| {
            let mut parts = Vec::new();
            if let Some(ref l) = h.line {
                parts.push(l.clone());
            }
            parts.push(h.weight.to_string());
            if h.strongest {
                parts.push(format!("strongest in {HIT_SPAN} s"));
            }
            format!("{} ({})", h.at, parts.join(", "))
        })
        .collect();
    format!(
        "nearest hits (onsets of weight {STRONG_WEIGHT}+, a starting guess, within {HIT_SPAN} s): {}",
        items.join(", ")
    )
}

/// What a picture plays over a later end (`endOnHitOps`' holds): held, it stops at its file's
/// next shot change at scene second `from`; else it plays on in its file `file_from..file_to`.
#[derive(Debug, Clone, PartialEq)]
pub struct RingHold {
    pub layer: String,
    pub held: bool,
    pub from: f64,
    pub file_from: f64,
    pub file_to: f64,
}

/// The one edit that ends the video on a hit (`endOnHitOps`): the new end, each op as JSON text
/// in the original's key order, and what the pictures play over a later end.
#[derive(Debug, Clone, PartialEq)]
pub struct EndOnHit {
    pub end: f64,
    pub ops: Vec<String>,
    pub holds: Vec<RingHold>,
}

impl EndOnHit {
    /// The ops as one JSON array (`JSON.stringify(call.ops)`).
    pub fn ops_text(&self) -> String {
        format!("[{}]", self.ops.join(","))
    }
}

fn json_text(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

fn display_name(layer: &Layer) -> &str {
    if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    }
}

/// How long a silent song takes to be back for the hit it ends on, seconds.
const LIFT: f64 = 0.02;

/// The loudest a song is set to play: its own level or one its animations bring it to.
fn loudest_level(song: &Layer) -> f64 {
    let loudest = song
        .animations
        .iter()
        .filter_map(|animation| match animation {
            Animation::In(timed) | Animation::Out(timed) | Animation::Custom(timed) => {
                let level = |values: &BTreeMap<String, Value>| {
                    values.get("volume").and_then(Value::as_f64).unwrap_or(0.0)
                };
                Some(level(&timed.from).max(level(&timed.to)))
            }
            _ => None,
        })
        .fold(song.volume, f64::max);
    if loudest > 0.02 { loudest } else { 1.0 }
}

/// The ending on `hit`: the song stops right after it and an echo of the hit alone rings to the
/// end, ECHO_MIN to ECHO_MAX after the hit; the pictures that end with the video play on to a
/// later end, a video only up to its file's next shot change (`seams`: each video's saved shot
/// starts, file seconds); the song's Volume moves past the hit go.
pub fn end_on_hit_ops(
    scene: &Scene,
    song: &Layer,
    hit: &HitAround,
    volume: f64,
    seams: &HashMap<String, Vec<f64>>,
) -> EndOnHit {
    if ringing_hit(song, scene).is_some_and(|at| (at - hit.at).abs() <= 0.01) {
        return EndOnHit {
            end: scene.duration,
            ops: Vec::new(),
            holds: Vec::new(),
        };
    }
    let end = ring_end(hit.at, scene.duration);
    let stop = hit.at + RING_MIN;
    let layer = json_text(display_name(song));
    let mut ops = Vec::new();
    let mut holds = Vec::new();
    if (end - scene.duration).abs() > 0.005 {
        ops.push(format!(
            r#"{{"op":"update_scene","sceneId":{},"properties":{{"duration":{end}}}}}"#,
            json_text(&scene.id)
        ));
    }
    if song.media_duration <= 0.0 || (song.media_start + song.media_duration - stop).abs() > 0.005 {
        ops.push(format!(
            r#"{{"op":"update_layer","layer":{layer},"properties":{{"mediaDuration":{}}}}}"#,
            round3(stop - song.media_start)
        ));
    }
    if end > scene.duration + 0.005 {
        let at = |time: f64| (time - scene.duration).abs() <= 0.02;
        for picture in &scene.layers {
            if picture.id == song.id
                || !matches!(picture.layer_type, LayerType::Video | LayerType::Image)
            {
                continue;
            }
            if picture.media_duration > 0.0 && at(picture.media_start + picture.media_duration) {
                let speed = picture.media_speed.filter(|s| *s > 0.0).unwrap_or(1.0);
                let file_at = picture.media_offset + picture.media_duration * speed;
                let seam = if picture.layer_type == LayerType::Video {
                    seams
                        .get(&picture.id)
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|time| *time > file_at + 0.001)
                        .fold(f64::INFINITY, f64::min)
                } else {
                    f64::INFINITY
                };
                let room = if seam.is_finite() {
                    ((seam - file_at) / speed - 0.034).max(0.0)
                } else {
                    f64::INFINITY
                };
                let plays = (end - picture.media_start).min(picture.media_duration + room);
                let held = plays < end - picture.media_start - 0.005;
                let freeze = if held
                    && matches!(
                        picture.media_freeze,
                        kino_schema::MediaFreeze::None | kino_schema::MediaFreeze::First
                    ) {
                    r#","mediaFreeze":"both""#
                } else {
                    ""
                };
                if picture.layer_type == LayerType::Video {
                    holds.push(RingHold {
                        layer: display_name(picture).to_string(),
                        held,
                        from: round2(picture.media_start + plays),
                        file_from: round2(file_at),
                        file_to: round2(file_at + (plays - picture.media_duration) * speed),
                    });
                }
                ops.push(format!(
                    r#"{{"op":"update_layer","layer":{},"properties":{{"mediaDuration":{}{freeze}}}}}"#,
                    json_text(&picture.id),
                    round3(plays)
                ));
            }
            for animation in &picture.animations {
                if matches!(animation, Animation::Hide(_)) && at(animation.start()) {
                    ops.push(format!(
                        r#"{{"op":"update_animation","animation":{},"properties":{{"start":{end}}}}}"#,
                        json_text(animation.id())
                    ));
                }
            }
        }
    }
    // Song Volume moves past the hit go, and so does a fade to silence at the old end when the
    // end moves later (it would leave the song out before the hit).
    let mut kept = song.clone();
    kept.animations.clear();
    for animation in &song.animations {
        let (moves, fades_out) = match animation {
            Animation::In(timed) | Animation::Out(timed) | Animation::Custom(timed) => {
                let stops = timed.start + timed.duration;
                let to = timed.to.get("volume").and_then(Value::as_f64);
                (
                    timed.from.contains_key("volume") || timed.to.contains_key("volume"),
                    to.is_some_and(|v| v <= 0.02) && stops >= scene.duration - 0.02,
                )
            }
            _ => (false, false),
        };
        let stops = animation.start() + anim_duration(animation);
        if moves && (stops > hit.at + 0.005 || fades_out) {
            ops.push(format!(
                r#"{{"op":"delete_animation","layer":{layer},"animation":{}}}"#,
                json_text(animation.id())
            ));
        } else {
            kept.animations.push(animation.clone());
        }
    }
    // The ring starts from the level the song plays at the hit once those are gone.
    let mut from = if kept.animations.is_empty() {
        volume
    } else {
        round3(volume_at(&kept, hit.at + RING_HOLD))
    };
    if from <= 0.02 {
        // The song is silent there without the moves that went: the hit comes back at the level
        // it played at, or else at the song's loudest.
        let played = volume_at(song, hit.at + RING_HOLD);
        from = round3(if played > 0.05 {
            played
        } else {
            loudest_level(song)
        });
        let start = round3((hit.at - LIFT).max(0.0));
        ops.push(format!(
            r#"{{"op":"add_animation","layer":{layer},"animation":{{"kind":"custom","name":"Hit","start":{start},"duration":{LIFT},"easing":"linear","from":{{"volume":0}},"to":{{"volume":{from}}}}}}}"#
        ));
    }
    ops.push(format!(
        r#"{{"op":"add_animation","layer":{layer},"animation":{{"kind":"out","name":"{RING_NAME}","start":{},"duration":{},"easing":"{RING_EASE}","from":{{"volume":{from}}},"to":{{"volume":0}}}}}}"#,
        round3(hit.at + RING_HOLD),
        round3(RING_MIN - RING_HOLD)
    ));
    if let Some(old) = ring_echo(scene, song) {
        ops.push(format!(
            r#"{{"op":"delete_layer","layer":{}}}"#,
            json_text(&old.id)
        ));
    }
    let start = round3((hit.at - ECHO_LEAD).max(song.media_start));
    // The song as it plays on to the hit, when the hit comes after its old end.
    let mut longer = song.clone();
    longer.media_duration = longer.media_duration.max(stop - longer.media_start);
    let mut echo = json!({
        "id": format!("{ECHO_ID}{}-{}", (hit.at * 1000.0).round(), scene.id),
        "name": format!("{} rings", display_name(song)),
        "role": "sfx",
        "src": song.src,
        "mediaStart": start,
        "mediaOffset": round3(media_sound_time(&longer, start)),
        "mediaDuration": ECHO_PIECE,
        "volume": round3((from * ECHO_LIFT).min(1.0)),
        "audioFx": { "reverb": { "mix": 1, "decayS": 1.8, "damping": 0.45, "preDelayMs": 0,
            "tailS": round3(end - start - ECHO_PIECE) } },
    });
    if let Some(speed) = song.media_speed {
        echo["mediaSpeed"] = json!(speed);
    }
    if let Some(pitch) = song.media_pitch {
        echo["mediaPitch"] = json!(pitch);
    }
    ops.push(format!(
        r#"{{"op":"add_layer","sceneId":{},"layerType":"audio","properties":{echo}}}"#,
        json_text(&scene.id)
    ));
    ops.push(format!(
        r#"{{"op":"set_cues","cues":[{{"name":"song-ring-1","time":{}}}]}}"#,
        round3(hit.at)
    ));
    EndOnHit { end, ops, holds }
}

/// What the pictures play over a later end (`holdsText`), or "".
pub fn holds_text(holds: &[RingHold]) -> String {
    if holds.is_empty() {
        return String::new();
    }
    let each: Vec<String> = holds
        .iter()
        .map(|hold| {
            if hold.held {
                format!(
                    "{} plays to its file's next shot change (its saved shots) at {} s, then holds that frame",
                    hold.layer, hold.from
                )
            } else {
                format!(
                    "{} plays on in its file {}-{} s, no shot change saved there",
                    hold.layer, hold.file_from, hold.file_to
                )
            }
        })
        .collect();
    format!(" ({})", each.join("; "))
}

fn layer_edges(layer: &Layer) -> (Vec<f64>, Vec<f64>) {
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    for anim in &layer.animations {
        match anim {
            Animation::Show(v) if v.start.is_finite() => starts.push(v.start),
            Animation::Hide(v) if v.start.is_finite() => ends.push(v.start),
            _ => {}
        }
    }
    if matches!(layer.layer_type, LayerType::Video | LayerType::Image)
        && layer.media_start.is_finite()
        && layer.media_duration > 0.0
    {
        starts.push(layer.media_start);
        ends.push(layer.media_start + layer.media_duration);
    }
    (starts, ends)
}

fn near_edge(list: &[f64], at: f64) -> bool {
    list.iter().any(|&t| (t - at).abs() <= EDGE_TOL)
}

/// Picture cut times inside `[from, to]`.
pub fn cuts_in(scene: &Scene, from: f64, to: f64) -> Vec<f64> {
    let pictures: Vec<&Layer> = scene
        .layers
        .iter()
        .filter(|l| matches!(l.layer_type, LayerType::Video | LayerType::Image) && layer_enabled(l))
        .filter(|l| shown_with_groups(&scene.layers, l))
        .collect();
    let mut times: Vec<f64> = Vec::new();
    for layer in &pictures {
        let (starts, _) = layer_edges(layer);
        for at in starts {
            if at < from - EDGE_TOL
                || at > to + EDGE_TOL
                || times.iter().any(|&t| (t - at).abs() <= EDGE_TOL)
            {
                continue;
            }
            if pictures
                .iter()
                .any(|other| other.id != layer.id && near_edge(&layer_edges(other).1, at))
            {
                times.push(round3(at));
            }
        }
    }
    times.sort_by(|a, b| a.total_cmp(b));
    times
}

/// Default snap reach: half the median shot length between cuts (`defaultReach`).
pub fn default_reach(cuts: &[f64]) -> Option<(f64, f64)> {
    if cuts.len() < 2 {
        return None;
    }
    let shots: Vec<f64> = cuts.windows(2).map(|w| w[1] - w[0]).collect();
    let med = median_f64(&shots);
    Some((round3(med / 2.0), round3(med)))
}

/// Snap picture cuts in `[from, to]` onto the nearest strong song onset or beat (`moveCutsToEvents`).
pub fn move_cuts_to_events(
    scene: &mut Scene,
    from: f64,
    to: f64,
    reach: Option<f64>,
    grid: &SongEventGrid,
) -> SnapCutsResult {
    let cuts = cuts_in(scene, from, to);
    let measured = default_reach(&cuts);
    let (span, reach_from) = match reach.filter(|v| v.is_finite() && *v > 0.0) {
        Some(r) => (r, "given".to_string()),
        None => match measured {
            Some((r, med)) => (
                r,
                format!(
                    "half the median shot ({med} s) between the {} cuts of {}-{} s",
                    cuts.len(),
                    round2(from),
                    round2(to)
                ),
            ),
            None => (
                0.25,
                "a starting guess (under two cuts in the span)".to_string(),
            ),
        },
    };
    let kept = kept_lines_of(scene, true);
    #[derive(Clone)]
    struct Ev {
        at: f64,
        kind: String,
        weight: Option<f64>,
    }
    let onsets: Vec<Ev> = grid
        .onsets
        .iter()
        .filter(|o| o.weight >= STRONG_WEIGHT)
        .map(|o| Ev {
            at: o.at,
            kind: match line_at_grid(grid, o.at) {
                Some(l) => format!("onset on the {l}"),
                None => "onset".to_string(),
            },
            weight: Some(round2(o.weight)),
        })
        .collect();
    let beats: Vec<Ev> = grid
        .beats
        .iter()
        .map(|&at| Ev {
            at,
            kind: line_at_grid(grid, at).unwrap_or_else(|| "beat".to_string()),
            weight: None,
        })
        .collect();

    let mut used: Vec<f64> = Vec::new();
    let mut moved = Vec::new();
    let mut stayed = Vec::new();
    let mut floor = f64::NEG_INFINITY;

    let pick = |list: &[Ev], at: f64, used: &[f64]| -> Option<Ev> {
        list.iter()
            .filter(|e| {
                !used.iter().any(|&u| (u - e.at).abs() < 1e-9) && (e.at - at).abs() <= span + 1e-6
            })
            .min_by(|a, b| (a.at - at).abs().total_cmp(&(b.at - at).abs()))
            .cloned()
    };

    for (idx, &at) in cuts.iter().enumerate() {
        let next = cuts.get(idx + 1).copied().unwrap_or(f64::INFINITY);
        let Some(ev) = pick(&onsets, at, &used).or_else(|| pick(&beats, at, &used)) else {
            stayed.push(StayedCut {
                at,
                why: format!("no strong onset or beat within {span} s"),
            });
            floor = at;
            continue;
        };
        let target = round3(ev.at);
        if target <= floor + MIN_SHOT || target >= next - MIN_SHOT {
            stayed.push(StayedCut {
                at,
                why: format!("{target} s would pass the next or last cut"),
            });
            floor = at;
            continue;
        }
        let by = target - at;
        if by.abs() < EDGE_TOL {
            used.push(ev.at);
            stayed.push(StayedCut {
                at,
                why: format!("already on the {} at {} s", ev.kind, round2(target)),
            });
            floor = at;
            continue;
        }
        let ending_ids: Vec<usize> = scene
            .layers
            .iter()
            .enumerate()
            .filter(|(_, l)| {
                let (s, e) = layer_edges(l);
                near_edge(&e, at) && !near_edge(&s, at)
            })
            .map(|(i, _)| i)
            .collect();
        let starting_ids: Vec<usize> = scene
            .layers
            .iter()
            .enumerate()
            .filter(|(_, l)| {
                let (s, e) = layer_edges(l);
                near_edge(&s, at) && !near_edge(&e, at)
            })
            .map(|(i, _)| i)
            .collect();

        let mut block_reason: Option<String> = None;
        for &li in &ending_ids {
            let layer = &scene.layers[li];
            if by < 0.0
                && let Some(line) = kept
                    .iter()
                    .find(|k| k.name == layer.id && k.end > target + EDGE_TOL && k.start < at)
            {
                block_reason = Some(format!(
                    "it would cut the kept line on {} ({}-{} s)",
                    layer.name,
                    round2(line.start),
                    round2(line.end)
                ));
                break;
            }
            if layer.layer_type == LayerType::Video && by > 0.0 && !animates_speed(layer) {
                let file_end = if layer.media_source_duration > 0.0 {
                    layer.media_source_duration
                } else {
                    f64::INFINITY
                };
                let needs =
                    layer.media_offset + (layer.media_duration + by) * constant_speed(layer);
                if needs > file_end + 0.034 {
                    block_reason = Some(format!(
                        "{} would play past its file's end ({} s)",
                        layer.name,
                        round2(file_end)
                    ));
                    break;
                }
            }
        }
        if block_reason.is_none() {
            for &li in &starting_ids {
                let layer = &scene.layers[li];
                if by > 0.0
                    && let Some(line) = kept
                        .iter()
                        .find(|k| k.name == layer.id && k.start < target - EDGE_TOL && k.end > at)
                {
                    block_reason = Some(format!(
                        "it would cut the kept line on {} ({}-{} s)",
                        layer.name,
                        round2(line.start),
                        round2(line.end)
                    ));
                    break;
                }
                if layer.layer_type == LayerType::Video
                    && !animates_speed(layer)
                    && layer.media_offset + by * constant_speed(layer) < -0.001
                {
                    block_reason = Some(format!(
                        "{} would start before its file's start",
                        layer.name
                    ));
                    break;
                }
            }
        }
        if let Some(why) = block_reason {
            stayed.push(StayedCut { at, why });
            floor = at;
            continue;
        }

        let mut layer_names = Vec::new();
        for &li in &ending_ids {
            let layer = &mut scene.layers[li];
            if matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
                layer_names.push(layer.name.clone());
                if (layer.media_start + layer.media_duration - at).abs() <= EDGE_TOL {
                    layer.media_duration = round3(layer.media_duration + by);
                }
            }
            for anim in &mut layer.animations {
                if let Animation::Hide(v) = anim
                    && (v.start - at).abs() <= EDGE_TOL
                {
                    v.start = round3(at + by);
                }
            }
        }
        for &li in &starting_ids {
            let layer = &mut scene.layers[li];
            let speed = animates_speed(layer);
            let whole = speed || layer.move_ref.is_some();
            if matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
                layer_names.push(layer.name.clone());
                if (layer.media_start - at).abs() <= EDGE_TOL {
                    layer.media_start = round3(at + by);
                    layer.media_duration = round3(layer.media_duration - by);
                    if layer.layer_type == LayerType::Video && !speed {
                        let spd = constant_speed(layer);
                        layer.media_offset = round3(layer.media_offset + by * spd);
                    }
                }
            }
            for anim in &mut layer.animations {
                let s = anim.start();
                let is_hide = matches!(anim, Animation::Hide(_));
                if (s - at).abs() <= EDGE_TOL || (whole && s > at && !is_hide) {
                    crate::common::set_anim_start(anim, round3(s + by));
                }
            }
        }

        used.push(ev.at);
        moved.push(MovedCut {
            from: at,
            to: target,
            event: match ev.weight {
                Some(w) => format!("{} {w}", ev.kind),
                None => ev.kind.clone(),
            },
            layers: layer_names,
        });
        floor = target;
    }

    SnapCutsResult {
        reach: span,
        reach_from,
        moved,
        stayed,
    }
}

pub fn snap_text(res: &SnapCutsResult) -> String {
    let moves = if res.moved.is_empty() {
        "none".to_string()
    } else {
        res.moved
            .iter()
            .map(|e| format!("{}→{} ({})", round2(e.from), round2(e.to), e.event))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let stayed = if res.stayed.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = res
            .stayed
            .iter()
            .map(|e| format!("{} s ({})", round2(e.at), e.why))
            .collect();
        format!(" · stayed: {}", list.join(", "))
    };
    format!(
        "snap to song: {} cut{} moved, reach {} s ({}), each layer keeps its file time: {moves}{stayed}",
        res.moved.len(),
        if res.moved.len() == 1 { "" } else { "s" },
        res.reach,
        res.reach_from
    )
}

// ---------------------------------------------------------------- Song play

/// One stretch of a song file the scene plays: scene seconds
/// `start..end` and file seconds `from..to`.
#[derive(Debug, Clone)]
pub struct SongPlay<'a> {
    pub layer: &'a Layer,
    pub start: f64,
    pub end: f64,
    pub from: f64,
    pub to: f64,
    /// The file second its fade in reaches full volume (`from` for a piece at the scene's start).
    pub full: f64,
    offset: f64,
    speed: bool,
}

impl SongPlay<'_> {
    /// The scene second of file second `time` inside `from..to`.
    pub fn at(&self, time: f64) -> Option<f64> {
        if self.speed {
            media_scene_time(self.layer, time)
        } else {
            Some(self.start + (time - self.offset))
        }
    }
}

/// The stretches of file `src` the scene plays, in scene order: one per enabled audible audio
/// or video layer with that src (sound effects, a song move's own slices and a piece played
/// backwards are left out).
pub fn song_plays<'a>(scene: &'a Scene, src: &str) -> Vec<SongPlay<'a>> {
    if src.is_empty() {
        return Vec::new();
    }
    let mut plays = Vec::new();
    for layer in &scene.layers {
        if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
            || layer.src != src
            || !layer_enabled(layer)
            || layer.id.starts_with("sfx-")
            || is_move_layer(layer)
            || layer.volume.is_nan()
            || layer.volume <= 0.0
            || is_reversed(layer)
        {
            continue;
        }
        let Some(range) = media_playback_range(layer, scene.duration) else {
            continue;
        };
        let speed = range.remapped || animates_speed(layer);
        let (a, b) = if speed {
            (
                media_sound_time(layer, range.start),
                media_sound_time(layer, range.end),
            )
        } else {
            (range.offset, range.offset + range.duration)
        };
        let (from, to) = (a.min(b), a.max(b));
        if from.is_nan() || to.is_nan() || to <= from {
            continue;
        }
        let fade_in = if range.start > 1e-3 {
            fade_length(layer, range, 1)
        } else {
            0.0
        };
        let full = if fade_in > 0.0 {
            to.min(from + fade_in * ((to - from) / (range.end - range.start)))
        } else {
            from
        };
        plays.push(SongPlay {
            layer,
            start: range.start,
            end: range.end,
            from,
            to,
            full,
            offset: range.offset,
            speed,
        });
    }
    plays.sort_by(|x, y| x.start.total_cmp(&y.start).then(x.end.total_cmp(&y.end)));
    plays
}

/// The scene seconds (earliest first) at which file second `time` is heard, once per piece that
/// plays it, at the file's own second (without fade gating, for a beat or bar grid).
pub fn heard_at_file(plays: &[SongPlay], time: f64) -> Vec<f64> {
    let mut found: Vec<f64> = plays
        .iter()
        .filter(|play| time >= play.from - EPS && time < play.to - EPS)
        .filter_map(|play| {
            let at = play.at(time)?;
            (at.is_finite() && at >= play.start - EPS && at <= play.end + EPS).then(|| round3(at))
        })
        .collect();
    found.sort_by(f64::total_cmp);
    found
}

/// The scene seconds (earliest first) at which file second `time` is heard at full volume: a
/// change in a piece's fade in is heard where the fade ends.
pub fn heard_at(plays: &[SongPlay], time: f64) -> Vec<f64> {
    let mut found: Vec<f64> = plays
        .iter()
        .filter(|play| time >= play.from - EPS && time < play.to - EPS)
        .filter_map(|play| {
            let at = play.at(time.max(play.full))?;
            (at.is_finite() && at >= play.start - EPS && at <= play.end + EPS).then(|| round3(at))
        })
        .collect();
    found.sort_by(f64::total_cmp);
    found
}

/// The loudest change of a song as the scene plays it, `(scene time, kind)`, or `None`:
/// the section start with the most weight that is heard (not the
/// intro or outro, nor one the song starts in), through every piece of the file.
pub fn loudest_played(scene: &Scene, src: &str, sections: &[SongSection]) -> Option<(f64, String)> {
    let plays = song_plays(scene, src);
    let first = plays.first()?;
    let least = plays
        .iter()
        .map(|play| play.from)
        .fold(f64::INFINITY, f64::min);
    let mut heard: Vec<(f64, f64, &str)> = Vec::new();
    for part in sections {
        let Some(weight) = part.weight.filter(|w| w.is_finite()) else {
            continue;
        };
        if part.kind == "intro" || part.kind == "outro" || !part.at.is_finite() {
            continue;
        }
        for at in heard_at(&plays, part.at) {
            if at > first.start + 1e-3 && part.at > least + EPS {
                heard.push((at, weight, part.kind.as_str()));
            }
        }
    }
    // Earliest first, then the most weight; a tie keeps the earliest.
    heard.sort_by(|x, y| x.0.total_cmp(&y.0));
    heard
        .into_iter()
        .fold(None::<(f64, f64, &str)>, |best, part| match best {
            Some(best) if part.1 <= best.1 => Some(best),
            _ => Some(part),
        })
        .map(|(at, _, kind)| (round3(at), kind.to_string()))
}

/// The scene's song events in scene seconds: onsets with
/// their weights and beats from the song file's saved `.beats` (`beats`), bar and phrase lines
/// (a phrase every 4 bars from the first drop) from its saved song shape (`shape`), each read
/// through every piece of a song cut into pieces. `first` is the scene's song layer. `None` with
/// neither reading (or a song played at another speed, which has no steady grid).
pub fn song_event_grid(
    scene: &Scene,
    first: &Layer,
    beats: Option<&Value>,
    shape: Option<&Value>,
) -> Option<SongEventGrid> {
    let plays = song_plays(scene, &first.src);
    let layer = plays
        .iter()
        .fold(None::<&SongPlay>, |last, play| match last {
            Some(last) if play.end <= last.end => Some(last),
            _ => Some(play),
        })
        .map_or(first, |play| play.layer);
    let range = media_playback_range(layer, scene.duration)?;
    if range.remapped {
        return None;
    }
    let straight = |time: f64| round3(range.start + time - range.offset);
    // The last piece's file plays on past the scene's end, so a time after the end counts.
    let through = |time: f64| -> Vec<f64> {
        if plays.is_empty() {
            return vec![straight(time)];
        }
        let heard = heard_at_file(&plays, time);
        if !heard.is_empty() || time < range.offset + range.duration {
            heard
        } else {
            vec![straight(time)]
        }
    };
    let numbers = |value: &Value| -> Vec<f64> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_f64)
            .filter(|n| n.is_finite())
            .collect()
    };
    let mut grid: Option<SongEventGrid> = None;
    if let Some(beats) = beats.filter(|b| b.is_object()) {
        let mut onsets: Vec<SongEventOnset> = beats["onsets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|onset| {
                let time = onset["time"].as_f64().filter(|t| t.is_finite())?;
                let weight = onset["weight"]
                    .as_f64()
                    .filter(|w| w.is_finite())
                    .unwrap_or(0.0);
                Some((time, weight))
            })
            .flat_map(|(time, weight)| {
                through(time)
                    .into_iter()
                    .map(move |at| SongEventOnset { at, weight })
            })
            .filter(|onset| onset.at.is_finite())
            .collect();
        onsets.sort_by(|a, b| a.at.total_cmp(&b.at));
        let mut times: Vec<f64> = numbers(&beats["beats"])
            .into_iter()
            .flat_map(&through)
            .collect();
        times.sort_by(f64::total_cmp);
        grid = Some(SongEventGrid {
            onsets,
            beats: times,
            bars: Vec::new(),
        });
    }
    let lines = shape
        .map(|s| numbers(&s["bars"]["lines"]))
        .unwrap_or_default();
    if lines.len() >= 2 {
        let drop_bar = shape
            .and_then(|s| s["sections"].as_array())
            .into_iter()
            .flatten()
            .find_map(|part| {
                (part["kind"] == "drop")
                    .then(|| part["bar"].as_i64())
                    .flatten()
            })
            .unwrap_or(0);
        let mut bars: Vec<BarLineMark> = lines
            .iter()
            .enumerate()
            .flat_map(|(index, &time)| {
                let kind = if (index as i64 - drop_bar) % 4 == 0 {
                    "phrase"
                } else {
                    "bar"
                };
                through(time).into_iter().map(move |at| BarLineMark {
                    at,
                    kind: kind.to_string(),
                })
            })
            .collect();
        bars.sort_by(|a, b| a.at.total_cmp(&b.at));
        let mut whole = grid.unwrap_or_default();
        whole.bars = bars;
        grid = Some(whole);
    }
    grid
}

// ---------------------------------------------------------------- Song moves

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SongMoveKind {
    Gap,
    Stutter,
    Reverse,
    Muffle,
    TapeStop,
    EchoOut,
}

impl SongMoveKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gap => "gap",
            Self::Stutter => "stutter",
            Self::Reverse => "reverse",
            Self::Muffle => "muffle",
            Self::TapeStop => "tape_stop",
            Self::EchoOut => "echo_out",
        }
    }

    pub fn is_into(self) -> bool {
        matches!(
            self,
            Self::Gap | Self::Stutter | Self::Reverse | Self::Muffle
        )
    }

    pub fn default_beats(self) -> f64 {
        match self {
            Self::Gap => 0.5,
            Self::Stutter => 2.0,
            Self::Reverse => 1.0,
            Self::Muffle => 8.0,
            Self::TapeStop => 2.0,
            Self::EchoOut => 4.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongMoveSpec {
    pub r#move: SongMoveKind,
    pub at: f64,
    #[serde(default)]
    pub beats: Option<f64>,
    #[serde(default)]
    pub slice: Option<String>,
    #[serde(default)]
    pub snap: Option<bool>,
    #[serde(default)]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongMoveResult {
    pub r#move: SongMoveKind,
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nearest: Option<f64>,
    pub song: String,
    pub layers: Vec<String>,
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongMovesReceipt {
    pub moves: Vec<SongMoveResult>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pieces: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongMoveOp {
    pub scene_id: String,
    #[serde(default)]
    pub layer_id: Option<String>,
    #[serde(default)]
    pub auto: bool,
    #[serde(default)]
    pub moves: Vec<SongMoveSpec>,
    #[serde(default)]
    pub actions: Vec<SongMoveActionHint>,
    #[serde(default)]
    pub fps: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SongMoveActionHint {
    pub at: f64,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SongGrid {
    pub bpm: Option<f64>,
    pub beat: f64,
    pub beats: Vec<(f64, bool)>,
    pub bars: Vec<f64>,
    pub hits: Vec<(f64, Option<f64>, String)>,
}

/// True when `layer` is an audio slice created by `song_move` (`isMoveLayer`).
pub fn is_move_layer(layer: &Layer) -> bool {
    let id = layer.id.as_str();
    for prefix in [
        "song-stutter-",
        "song-reverse-",
        "song-tapestop-",
        "song-echo-",
        ECHO_ID,
    ] {
        if let Some(rest) = id.strip_prefix(prefix)
            && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    false
}

/// Extract the song's rhythm, beats, bars, and onset/accent hits from `document` (`songGrid`).
pub fn song_grid(document: &Document) -> SongGrid {
    let bpm = document.rhythm.as_ref().map(|r| r.bpm).filter(|&b| b > 0.0);
    let cues = document.cues.as_deref().unwrap_or(&[]);
    let mut beats: Vec<(f64, bool)> = cues
        .iter()
        .filter(|c| c.kind == CueKind::Beat && c.time.is_finite())
        .map(|c| (c.time, c.downbeat == Some(true)))
        .collect();
    beats.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut hits: Vec<(f64, Option<f64>, String)> = cues
        .iter()
        .filter(|c| matches!(c.kind, CueKind::Onset | CueKind::Accent) && c.time.is_finite())
        .map(|c| (c.time, c.weight.filter(|v| v.is_finite()), c.name.clone()))
        .collect();
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    let bars: Vec<f64> = beats.iter().filter(|b| b.1).map(|b| b.0).collect();
    SongGrid {
        bpm,
        beat: bpm.map(|b| 60.0 / b).unwrap_or(0.5),
        beats,
        bars,
        hits,
    }
}

fn on_bar(grid: &SongGrid, time: f64) -> bool {
    grid.bars.iter().any(|&b| (b - time).abs() <= 0.06)
}

/// Snap a song move's hit time to the nearest onset/accent or beat within 3 frames (`snapToSong`).
pub fn snap_to_song(grid: &SongGrid, at: f64, fps: f64) -> (f64, Option<String>, Option<f64>) {
    let reach = SNAP_FRAMES / if fps > 0.0 { fps } else { 30.0 } + 1e-6;
    if let Some((ht, weight, name)) = grid
        .hits
        .iter()
        .filter(|h| (h.0 - at).abs() <= reach)
        .min_by(|a, b| (a.0 - at).abs().total_cmp(&(b.0 - at).abs()))
    {
        let w = weight
            .map(|v| format!(" weight {}", round2(v)))
            .unwrap_or_default();
        let b = if on_bar(grid, *ht) {
            ", on a bar line"
        } else {
            ""
        };
        return (*ht, Some(format!("{name}{w}{b}")), None);
    }
    if let Some(&(bt, down)) = grid
        .beats
        .iter()
        .filter(|b| (b.0 - at).abs() <= reach)
        .min_by(|a, b| (a.0 - at).abs().total_cmp(&(b.0 - at).abs()))
    {
        return (
            bt,
            Some(if down { "a bar line" } else { "a beat" }.to_string()),
            None,
        );
    }
    let nearest = grid
        .hits
        .iter()
        .min_by(|a, b| (a.0 - at).abs().total_cmp(&(b.0 - at).abs()))
        .map(|h| h.0);
    (at, None, nearest)
}

fn slice_beats(name: &str) -> Option<f64> {
    match name {
        "1/4" => Some(1.0),
        "1/8" => Some(0.5),
        "1/16" => Some(0.25),
        _ => None,
    }
}

fn plays_at(scene: &Scene, layer: &Layer, at: f64) -> bool {
    media_playback_range(layer, scene.duration)
        .is_some_and(|r| at >= r.start - 1e-6 && at <= r.end + 1e-6)
}

fn song_pieces_for_src<'a>(scene: &'a Scene, src: &str) -> Vec<&'a Layer> {
    scene
        .layers
        .iter()
        .filter(|l| {
            l.layer_type == LayerType::Audio
                && l.src == src
                && !is_move_layer(l)
                && !l.id.starts_with("sfx-")
        })
        .collect()
}

/// Find the song layer to edit at `at` (`songLayerFor`).
pub fn song_layer_for<'a>(
    scene: &'a Scene,
    layer_id: Option<&str>,
    at: f64,
) -> Result<&'a Layer, AudioPlanError> {
    if let Some(id) = layer_id {
        let named = scene
            .layers
            .iter()
            .find(|l| l.id == id)
            .ok_or_else(|| AudioPlanError::Plan(format!("Layer {id} was not found.")))?;
        if named.layer_type != LayerType::Audio || named.src.is_empty() {
            return Err(AudioPlanError::Plan(format!(
                "song_move edits an audio layer's song; {} is a {} layer.",
                named.name,
                named.layer_type.as_str()
            )));
        }
        if let Some(playing) = song_pieces_for_src(scene, &named.src)
            .into_iter()
            .find(|l| plays_at(scene, l, at))
        {
            return Ok(playing);
        }
        return Ok(named);
    }
    let mut songs: Vec<&Layer> = scene
        .layers
        .iter()
        .filter(|l| {
            l.layer_type == LayerType::Audio
                && !l.src.is_empty()
                && !is_move_layer(l)
                && !is_effect(l)
                && l.volume > 0.0
                && plays_at(scene, l, at)
        })
        .collect();
    songs.sort_by(|a, b| {
        let la = media_playback_range(a, scene.duration)
            .map(|r| r.duration)
            .unwrap_or(0.0);
        let lb = media_playback_range(b, scene.duration)
            .map(|r| r.duration)
            .unwrap_or(0.0);
        lb.total_cmp(&la)
    });
    songs.first().copied().ok_or_else(|| {
        AudioPlanError::Plan(format!(
            "song_move: no song plays at {} s; give layer, the song's audio layer.",
            round3(at)
        ))
    })
}

/// Other pieces of a song linked via `fitMusic` (`songPieces`).
pub fn song_pieces<'a>(scene: &'a Scene, song_id: &str) -> Vec<&'a Layer> {
    let Some(song) = scene.layers.iter().find(|l| l.id == song_id) else {
        return Vec::new();
    };
    if song.layer_type != LayerType::Audio || song.src.is_empty() || fit_music_head(song).is_some()
    {
        return Vec::new();
    }
    let mut out: Vec<&Layer> = scene
        .layers
        .iter()
        .filter(|l| l.id != song_id && fit_music_head(l) == Some(song_id))
        .collect();
    out.sort_by(|a, b| a.media_start.total_cmp(&b.media_start));
    out
}

pub fn pieces_note(scene: &Scene, song_id: &str) -> Option<String> {
    let pieces = song_pieces(scene, song_id);
    if pieces.is_empty() {
        return None;
    }
    let mut ids = vec![song_id.to_string()];
    ids.extend(pieces.iter().map(|p| p.id.clone()));
    Some(format!(
        "{song_id} now plays as {} pieces ({}): an op on {song_id} (duck_audio, keep_line, volume, lowpass, a fade, delete) reaches every piece; a piece's own ID reaches that piece only",
        pieces.len() + 1,
        ids.join(", ")
    ))
}

pub fn song_move_line(entry: &SongMoveResult) -> String {
    let where_str = match &entry.on {
        Some(on) => format!("on {on}"),
        None => format!(
            "off the song's hits{}",
            entry
                .nearest
                .map(|n| format!(" (nearest hit {} s)", round3(n)))
                .unwrap_or_default()
        ),
    };
    let why = entry
        .why
        .as_deref()
        .map(|w| format!("; why: {w}"))
        .unwrap_or_default();
    format!(
        "{} at {} s ({where_str}): {}{why}; layers {}",
        entry.r#move.as_str(),
        entry.at,
        entry.what,
        entry.layers.join(", ")
    )
}

fn beats_text(beats: f64) -> String {
    if (beats - 0.5).abs() < 1e-9 {
        "half a beat".to_string()
    } else if (beats - 1.0).abs() < 1e-9 {
        "a beat".to_string()
    } else if (beats - 2.0).abs() < 1e-9 {
        "half a bar".to_string()
    } else if (beats - 4.0).abs() < 1e-9 {
        "a bar".to_string()
    } else if (beats % 4.0).abs() < 1e-9 {
        format!("{} bars", (beats / 4.0).round() as i64)
    } else {
        format!("{} beats", round2(beats))
    }
}

#[allow(clippy::too_many_arguments)]
fn make_slice_layer(
    song: &Layer,
    id: String,
    name: String,
    start: f64,
    offset: f64,
    seconds: f64,
    volume: f64,
    reverse: bool,
    lowpass: f64,
) -> Layer {
    let mut layer = create_layer_with_id(LayerType::Audio, id);
    layer.name = name;
    layer.src = song.src.clone();
    layer.media_start = round3(start);
    layer.media_offset = round3(offset);
    layer.media_duration = round3(seconds);
    layer.volume = round3(volume);
    if song.media_source_duration > 0.0 {
        layer.media_source_duration = song.media_source_duration;
    }
    if reverse {
        layer.media_reverse = Some(true);
    }
    if lowpass > 0.0 {
        layer.lowpass = Some(lowpass.round());
    }
    let edge = MOVE_FADE.min(seconds / 4.0);
    layer.animations = vec![
        make_volume_anim("Move in", start, edge, "linear", 0.0, round3(volume)),
        make_volume_anim(
            "Move out",
            start + seconds - edge,
            edge,
            "linear",
            round3(volume),
            0.0,
        ),
    ];
    layer
}

fn take_out(
    scene: &mut Scene,
    song_id: &str,
    from: f64,
    to: f64,
    next_piece_id: &mut dyn FnMut(&str) -> String,
) -> Result<(Option<String>, Option<String>, f64), AudioPlanError> {
    let song = scene
        .layers
        .iter()
        .find(|l| l.id == song_id)
        .cloned()
        .ok_or_else(|| AudioPlanError::Plan(format!("Layer {song_id} was not found.")))?;
    let range = media_playback_range(&song, scene.duration).ok_or_else(|| {
        AudioPlanError::Plan(format!(
            "song_move: {} does not play in this scene.",
            song.name
        ))
    })?;
    let level_before = volume_at(&song, from - MOVE_FADE);
    let level_after = volume_at(&song, to + MOVE_FADE);
    let mut before: Option<String> = None;
    let mut after: Option<String> = None;
    let mut middle = song_id.to_string();

    if from > range.start + MIN_PIECE {
        let cid = next_piece_id(song_id);
        let copy_id = split_media_layer_in_place(scene, song_id, from, cid, song.name.clone())?;
        before = Some(song_id.to_string());
        middle = copy_id;
    }
    if to < range.end - MIN_PIECE {
        let cid = next_piece_id(song_id);
        let copy_id = split_media_layer_in_place(scene, &middle, to, cid, song.name.clone())?;
        after = Some(copy_id);
    }
    if before.is_none() && after.is_none() {
        return Err(AudioPlanError::Plan(format!(
            "song_move: the move would take out all of {}.",
            song.name
        )));
    }
    scene.layers.retain(|l| l.id != middle);
    if before.is_none()
        && middle == song_id
        && let Some(ref after_id) = after
    {
        if let Some(l) = scene.layers.iter_mut().find(|l| &l.id == after_id) {
            l.id = song_id.to_string();
        }
        after = Some(song_id.to_string());
    }
    let head = fit_music_head(&song)
        .map(str::to_string)
        .unwrap_or_else(|| song_id.to_string());
    for id in before.iter().chain(after.iter()) {
        if let Some(l) = scene.layers.iter_mut().find(|l| &l.id == id) {
            if id == &head {
                set_fit_music_head(l, None);
            } else {
                set_fit_music_head(l, Some(&head));
            }
        }
    }
    if let Some(ref bid) = before
        && level_before > 0.0
        && let Some(l) = scene.layers.iter_mut().find(|l| &l.id == bid)
    {
        l.animations.push(make_volume_anim(
            FIT_NAME_OUT,
            from - MOVE_FADE,
            MOVE_FADE,
            "linear",
            round3(level_before),
            0.0,
        ));
    }
    if let Some(ref aid) = after
        && level_after > 0.0
        && let Some(l) = scene.layers.iter_mut().find(|l| &l.id == aid)
    {
        l.animations.push(make_volume_anim(
            FIT_NAME_IN,
            to,
            MOVE_FADE,
            "linear",
            0.0,
            round3(level_after),
        ));
    }
    let level = if level_before > 0.0 {
        level_before
    } else {
        level_after
    };
    Ok((before, after, level))
}

fn strip_part_suffix(id: &str) -> &str {
    if let Some(pos) = id.rfind("-part-")
        && id[pos + 6..].chars().all(|c| c.is_ascii_digit())
        && !id[pos + 6..].is_empty()
    {
        return &id[..pos];
    }
    id
}

/// Apply explicit `song_move` moves to `document`.
pub fn apply_song_moves(
    document: &mut Document,
    op: &SongMoveOp,
) -> Result<SongMovesReceipt, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == op.scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {} was not found.", op.scene_id)))?;
    if op.moves.is_empty() {
        return Err(AudioPlanError::Plan(format!(
            "song_move needs move ({}) and at (the hit, seconds).",
            SONG_MOVE_NAMES.join(", ")
        )));
    }
    let grid = song_grid(document);
    let mut used: HashSet<String> = document
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter().map(|l| l.id.clone()))
        .collect();
    let fps = op.fps.unwrap_or(30.0);
    let mut sorted = op.moves.clone();
    sorted.sort_by(|a, b| a.at.total_cmp(&b.at));

    let mut done = Vec::new();
    for entry in sorted {
        let scene_dur = document.scenes[scene_idx].duration;
        if !entry.at.is_finite() || entry.at < 0.0 || entry.at > scene_dur {
            return Err(AudioPlanError::Plan(format!(
                "song_move at {} is outside the scene (0 to {scene_dur} s).",
                entry.at
            )));
        }
        let (at, on, nearest) = if entry.snap == Some(false) {
            (entry.at, None, None)
        } else {
            snap_to_song(&grid, entry.at, fps)
        };
        let beats = entry
            .beats
            .filter(|&b| b.is_finite() && b > 0.0)
            .unwrap_or_else(|| entry.r#move.default_beats());
        let seconds = beats * grid.beat;
        let (from, to) = if entry.r#move.is_into() {
            (at - seconds, at)
        } else {
            (at, at + seconds)
        };
        let lookup_at = if entry.r#move.is_into() {
            (from + MIN_PIECE).max(0.0)
        } else {
            at
        };
        let song = song_layer_for(
            &document.scenes[scene_idx],
            op.layer_id.as_deref(),
            lookup_at,
        )?
        .clone();
        if is_remapped(&song) {
            return Err(AudioPlanError::Plan(format!(
                "song_move needs a song that plays forward at speed 1; {} has a speed, Speed animations or plays backwards.",
                song.name
            )));
        }
        let range = media_playback_range(&song, scene_dur).ok_or_else(|| {
            AudioPlanError::Plan(format!(
                "song_move: {} does not play in this scene.",
                song.name
            ))
        })?;
        if from < range.start - 1e-6 {
            return Err(AudioPlanError::Plan(format!(
                "song_move {} needs {} ({} s) of the song before {} s; {} starts at {} s.",
                entry.r#move.as_str(),
                beats_text(beats),
                round3(seconds),
                round3(at),
                song.name,
                round3(range.start)
            )));
        }
        if from + MIN_PIECE > range.end + 1e-6 {
            return Err(AudioPlanError::Plan(format!(
                "song_move {}: {} does not play at {} s (it ends at {} s, or another move is there).",
                entry.r#move.as_str(),
                song.name,
                round3(from),
                round3(range.end)
            )));
        }

        let file_time = |time: f64| (song.media_offset + time - song.media_start).max(0.0);
        let mut next_id_fn = |base: &str| -> String {
            let mut n = 1usize;
            while used.contains(&format!("{base}-{n}")) {
                n += 1;
            }
            let out = format!("{base}-{n}");
            used.insert(out.clone());
            out
        };
        let mut layers_touched: Vec<String> = Vec::new();
        let insert_after = |scene: &mut Scene,
                            piece_id: Option<&str>,
                            added: Vec<Layer>,
                            layers_touched: &mut Vec<String>| {
            let idx = piece_id
                .and_then(|pid| scene.layers.iter().position(|l| l.id == pid))
                .map(|i| i + 1)
                .unwrap_or(scene.layers.len());
            for (offset, item) in added.into_iter().enumerate() {
                layers_touched.push(item.id.clone());
                scene.layers.insert(idx + offset, item);
            }
        };

        let scene = &mut document.scenes[scene_idx];

        let what: String = match entry.r#move {
            SongMoveKind::Muffle => {
                for piece in &mut scene.layers {
                    if piece.layer_type != LayerType::Audio
                        || piece.src != song.src
                        || is_move_layer(piece)
                        || piece.id.starts_with("sfx-")
                    {
                        continue;
                    }
                    if let Some(own) = media_playback_range(piece, scene_dur)
                        && own.start < to
                        && own.end > from
                    {
                        piece.animations.push(make_lowpass_anim(
                            "Muffle",
                            from,
                            MUFFLE_CLOSE,
                            "ease-out",
                            20000.0,
                            MUFFLE_HZ,
                        ));
                        piece.animations.push(make_lowpass_anim(
                            "Muffle open",
                            to - MUFFLE_OPEN,
                            MUFFLE_OPEN,
                            "ease-in",
                            MUFFLE_HZ,
                            20000.0,
                        ));
                        layers_touched.push(piece.id.clone());
                    }
                }
                format!(
                    "{} low-passed to {MUFFLE_HZ} Hz from {} s and open again at {} s ({})",
                    song.name,
                    round3(from),
                    round3(to),
                    beats_text(beats)
                )
            }
            SongMoveKind::Gap => {
                let (before, after, _) = take_out(scene, &song.id, from, to, &mut |sid| {
                    next_id_fn(&format!("{}-part", strip_part_suffix(sid)))
                })?;
                if let Some(b) = before {
                    layers_touched.push(b);
                }
                if let Some(a) = after {
                    layers_touched.push(a);
                }
                format!(
                    "{} silent from {} to {} s ({}), back on the hit",
                    song.name,
                    round3(from),
                    round3(to),
                    beats_text(beats)
                )
            }
            SongMoveKind::Stutter => {
                let slice_name = entry.slice.as_deref().unwrap_or("1/8");
                let slice = slice_beats(slice_name).ok_or_else(|| {
                    AudioPlanError::Plan("song_move slice is 1/4, 1/8, 1/16.".to_string())
                })?;
                let each = slice * grid.beat;
                let count = ((seconds / each).round() as usize).clamp(2, MAX_SLICES);
                let start = to - count as f64 * each;
                if start < range.start - 1e-6 {
                    return Err(AudioPlanError::Plan(format!(
                        "song_move stutter: {count} slices of {} s start before {} does.",
                        round3(each),
                        song.name
                    )));
                }
                let (before, after, level) = take_out(scene, &song.id, start, to, &mut |sid| {
                    next_id_fn(&format!("{}-part", strip_part_suffix(sid)))
                })?;
                let offset = file_time(start);
                let added: Vec<Layer> = (0..count)
                    .map(|idx| {
                        make_slice_layer(
                            &song,
                            next_id_fn("song-stutter"),
                            format!("Stutter {} of {count}", idx + 1),
                            start + idx as f64 * each,
                            offset,
                            each,
                            level,
                            false,
                            0.0,
                        )
                    })
                    .collect();
                let anchor = before.as_deref().or(after.as_deref()).map(str::to_string);
                if let Some(b) = before {
                    layers_touched.push(b);
                }
                if let Some(a) = after {
                    layers_touched.push(a);
                }
                insert_after(scene, anchor.as_deref(), added, &mut layers_touched);
                format!(
                    "{}'s {slice_name} slice at {} s repeated {count} times up to {} s",
                    song.name,
                    round3(start),
                    round3(to)
                )
            }
            SongMoveKind::Reverse => {
                if at + seconds > range.end + 1e-6 {
                    return Err(AudioPlanError::Plan(format!(
                        "song_move reverse plays the {} s after {} s backwards; {} ends at {} s.",
                        round3(seconds),
                        round3(at),
                        song.name,
                        round3(range.end)
                    )));
                }
                let (before, after, level) = take_out(scene, &song.id, from, to, &mut |sid| {
                    next_id_fn(&format!("{}-part", strip_part_suffix(sid)))
                })?;
                let rev = make_slice_layer(
                    &song,
                    next_id_fn("song-reverse"),
                    "Reverse".to_string(),
                    from,
                    file_time(at),
                    seconds,
                    level,
                    true,
                    0.0,
                );
                let anchor = before.as_deref().or(after.as_deref()).map(str::to_string);
                if let Some(b) = before {
                    layers_touched.push(b);
                }
                if let Some(a) = after {
                    layers_touched.push(a);
                }
                insert_after(scene, anchor.as_deref(), vec![rev], &mut layers_touched);
                format!(
                    "the {} s of {} after {} s ({}) played backwards from {} s into it",
                    round3(seconds),
                    song.name,
                    round3(at),
                    beats_text(beats),
                    round3(from)
                )
            }
            SongMoveKind::TapeStop => {
                let (before, after, level) =
                    take_out(scene, &song.id, from, to.min(range.end), &mut |sid| {
                        next_id_fn(&format!("{}-part", strip_part_suffix(sid)))
                    })?;
                let mut layer = make_slice_layer(
                    &song,
                    next_id_fn("song-tapestop"),
                    "Tape stop".to_string(),
                    from,
                    file_time(from),
                    seconds,
                    level,
                    false,
                    0.0,
                );
                layer.media_pitch = Some(MediaPitch::Follow);
                let tail = seconds * TAPE_FADE_SHARE;
                let first_anim = layer.animations.remove(0);
                layer.animations = vec![
                    first_anim,
                    make_speed_anim("Tape stop", from, seconds, "linear", 1.0, 0.0),
                    make_volume_anim(
                        "Tape fade",
                        from + seconds - tail,
                        tail,
                        "linear",
                        round3(level),
                        0.0,
                    ),
                ];
                let after_note = after
                    .as_ref()
                    .map(|_| format!(", back at {} s", round3(to)))
                    .unwrap_or_default();
                let anchor = before.as_deref().or(after.as_deref()).map(str::to_string);
                if let Some(b) = before {
                    layers_touched.push(b);
                }
                if let Some(a) = after {
                    layers_touched.push(a);
                }
                insert_after(scene, anchor.as_deref(), vec![layer], &mut layers_touched);
                format!(
                    "{} slows from speed 1 to 0 between {} and {} s, pitch falling{after_note}",
                    song.name,
                    round3(from),
                    round3(to)
                )
            }
            SongMoveKind::EchoOut => {
                let slice_name = entry.slice.as_deref().unwrap_or("1/8");
                let beats_per_tap = slice_beats(slice_name).ok_or_else(|| {
                    AudioPlanError::Plan("song_move slice is 1/4, 1/8, 1/16.".to_string())
                })?;
                let delay = beats_per_tap * grid.beat;
                let cut_from = at + delay;
                if cut_from > range.end - MIN_PIECE {
                    return Err(AudioPlanError::Plan(format!(
                        "song_move echo_out: {} ends before its hit's slice does ({} s).",
                        song.name,
                        round3(range.end)
                    )));
                }
                let (before, after, level) =
                    take_out(scene, &song.id, cut_from, to.min(range.end), &mut |sid| {
                        next_id_fn(&format!("{}-part", strip_part_suffix(sid)))
                    })?;
                let limit_end = to.min(scene_dur);
                let mut rep_count = 0usize;
                for index in 1..=MAX_SLICES {
                    let start = cut_from + (index - 1) as f64 * delay;
                    if start >= limit_end - 1e-6 {
                        break;
                    }
                    let amp = ECHO_FEEDBACK.powi(index as i32);
                    if 20.0 * amp.log10() < ECHO_FLOOR_DB {
                        break;
                    }
                    rep_count += 1;
                }
                let tail_seconds =
                    ((rep_count.max(1) as f64) * delay).min((limit_end - cut_from).max(delay));
                let mut echo_layer = make_slice_layer(
                    &song,
                    next_id_fn("song-echo"),
                    "Echo out".to_string(),
                    at,
                    file_time(at),
                    delay.min((scene_dur - at).max(0.01)),
                    level * ECHO_FEEDBACK,
                    false,
                    0.0,
                );
                echo_layer.audio_fx = Some(AudioFxRack {
                    delay: Some(DelayFx {
                        mix: 1.0,
                        time_ms: Some(round3(delay * 1000.0)),
                        beats: Some(beats_per_tap),
                        bpm: grid.bpm,
                        feedback: ECHO_FEEDBACK,
                        ping_pong: true,
                        tone_hz: Some(ECHO_FIRST_HZ),
                        tail_s: Some(round3(tail_seconds)),
                    }),
                    ..AudioFxRack::default()
                });
                let after_note = after
                    .as_ref()
                    .map(|_| format!(", the song back at {} s", round3(to)))
                    .unwrap_or_default();
                let anchor = before.as_deref().or(after.as_deref()).map(str::to_string);
                if let Some(b) = before {
                    layers_touched.push(b);
                }
                if let Some(a) = after {
                    layers_touched.push(a);
                }
                insert_after(
                    scene,
                    anchor.as_deref(),
                    vec![echo_layer],
                    &mut layers_touched,
                );
                format!(
                    "{} cut at {} s; its {slice_name} slice from the {} s hit echoes {rep_count} times via tempo-synced stereo delay, {} dB quieter and darker each{after_note}",
                    song.name,
                    round3(cut_from),
                    round3(at),
                    round2(-20.0 * ECHO_FEEDBACK.log10())
                )
            }
        };

        done.push(SongMoveResult {
            r#move: entry.r#move,
            at: round3(at),
            from: round3(from),
            to: round3(to),
            on,
            nearest,
            song: song.id,
            layers: layers_touched,
            what,
            why: entry.why,
        });
    }

    let after_scene = &document.scenes[scene_idx];
    let mut heads: Vec<String> = Vec::new();
    for entry in &done {
        let head = after_scene
            .layers
            .iter()
            .find(|l| l.id == entry.song)
            .and_then(fit_music_head)
            .map(str::to_string)
            .unwrap_or_else(|| strip_part_suffix(&entry.song).to_string());
        if !heads.contains(&head) {
            heads.push(head);
        }
    }
    let notes: Vec<String> = heads
        .iter()
        .filter_map(|id| pieces_note(after_scene, id))
        .collect();
    let mut parts: Vec<String> = done.iter().map(song_move_line).collect();
    parts.extend(notes.iter().cloned());

    Ok(SongMovesReceipt {
        moves: done,
        summary: parts.join(" · "),
        pieces: (!notes.is_empty()).then_some(notes),
        skipped: None,
    })
}

/// Automatically plan 1..=4 song moves from the song grid and picture cuts (`planSongMoves`).
pub fn plan_song_moves(
    document: &Document,
    scene: &Scene,
    layer_id: Option<&str>,
    actions: &[SongMoveActionHint],
    fps: f64,
) -> (Vec<SongMoveSpec>, Vec<String>) {
    let grid = song_grid(document);
    let mut skipped = Vec::new();
    if grid.bpm.is_none() || !grid.hits.iter().any(|h| h.1.is_some()) {
        return (
            Vec::new(),
            vec!["no tempo or weighted hits (detect_beats)".to_string()],
        );
    }
    let song = match song_layer_for(scene, layer_id, 0.0)
        .or_else(|_| song_layer_for(scene, layer_id, scene.duration / 2.0))
    {
        Ok(s) => s,
        Err(_) => return (Vec::new(), vec!["no song layer".to_string()]),
    };
    if is_remapped(song) {
        return (
            Vec::new(),
            vec![format!("{} plays at a speed or backwards", song.name)],
        );
    }
    let pieces: Vec<kino_anim::MediaPlaybackRange> = song_pieces_for_src(scene, &song.src)
        .into_iter()
        .filter_map(|l| media_playback_range(l, scene.duration))
        .collect();
    if pieces.is_empty() {
        return (Vec::new(), vec!["no song playback range".to_string()]);
    }
    let start = pieces.iter().map(|r| r.start).fold(f64::INFINITY, f64::min);
    let end = pieces
        .iter()
        .map(|r| r.end)
        .fold(f64::NEG_INFINITY, f64::max);
    let beat = grid.beat;
    let bar = beat * 4.0;

    let mut cuts: Vec<f64> = scene
        .layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Video && l.visible)
        .filter_map(|l| media_playback_range(l, scene.duration))
        .filter(|r| r.start > 0.05)
        .map(|r| r.start)
        .collect();
    cuts.sort_by(|a, b| a.total_cmp(b));
    let reach = SNAP_FRAMES / fps + 1e-6;
    let cuts_between = |f: f64, t: f64| {
        cuts.iter()
            .filter(|&&c| c >= f - 1e-6 && c < t - reach)
            .count()
    };

    let mut held: Vec<(f64, f64)> = scene
        .layers
        .iter()
        .filter(|l| is_move_layer(l))
        .filter_map(|l| media_playback_range(l, scene.duration))
        .map(|r| (r.start, r.end))
        .collect();
    let mut sorted_pieces = pieces.clone();
    sorted_pieces.sort_by(|a, b| a.start.total_cmp(&b.start));
    for w in sorted_pieces.windows(2) {
        if w[1].start - w[0].end > 0.01 {
            held.push((w[0].end, w[1].start));
        }
    }
    for layer in song_pieces_for_src(scene, &song.src) {
        let close = layer.animations.iter().find(|a| a.name() == "Muffle");
        let open = layer.animations.iter().find(|a| a.name() == "Muffle open");
        if let (Some(c), Some(o)) = (close, open) {
            held.push((c.start(), o.start() + anim_duration(o)));
        }
    }

    let overlaps = |list: &[(f64, f64)], f: f64, t: f64| {
        list.iter().any(|&(a, b)| t > a + 1e-6 && f < b - 1e-6)
    };
    let mut candidate_drops: Vec<(f64, f64, String)> = grid
        .hits
        .iter()
        .filter_map(|(t, w, name)| {
            let w = (*w)?;
            (w >= DROP_WEIGHT
                && on_bar(&grid, *t)
                && *t >= start + 2.0 * bar - 1e-6
                && *t <= end - beat)
                .then(|| (*t, w, name.clone()))
        })
        .collect();
    candidate_drops.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.total_cmp(&b.0)));
    let mut drops: Vec<(f64, f64, String)> = Vec::new();
    for cand in candidate_drops {
        if drops
            .iter()
            .all(|o| (o.0 - cand.0).abs() >= 4.0 * bar - 1e-6)
        {
            drops.push(cand);
            if drops.len() == 2 {
                break;
            }
        }
    }
    if drops.is_empty() {
        skipped.push(format!(
            "no hit of weight {DROP_WEIGHT} or more on a bar line"
        ));
    }

    let mut planned: Vec<(SongMoveSpec, f64, f64)> = Vec::new();
    let mut add = |spec: SongMoveSpec, f: f64, t: f64| {
        if overlaps(&held, f, t) {
            skipped.push(format!(
                "{} at {} s: a move is already there",
                spec.r#move.as_str(),
                round2(spec.at)
            ));
            return;
        }
        let spans: Vec<(f64, f64)> = planned.iter().map(|p| (p.1, p.2)).collect();
        if planned.len() < MAX_PASS_MOVES && !overlaps(&spans, f, t) {
            planned.push((spec, f, t));
        }
    };

    for (index, (dt, weight, hname)) in drops.into_iter().enumerate() {
        let name = format!(
            "{} ({hname} weight {}, on a bar line)",
            if index == 0 {
                "the main drop"
            } else {
                "a drop"
            },
            round2(weight)
        );
        let rush = actions
            .iter()
            .find(|a| (a.kind == "whoosh" || a.kind == "whip") && (a.at - dt).abs() <= reach);
        let cut_on = cuts.iter().any(|&c| (c - dt).abs() <= reach)
            || actions.iter().any(|a| (a.at - dt).abs() <= reach);
        let fast = cuts_between(dt - beat * 2.0, dt);
        let calm = cuts_between(dt - bar * 2.0, dt);
        if fast >= FAST_CUTS {
            add(
                SongMoveSpec {
                    r#move: SongMoveKind::Stutter,
                    at: dt,
                    beats: Some(2.0),
                    slice: Some("1/8".to_string()),
                    snap: None,
                    why: Some(format!(
                        "the picture cuts {fast} times in the half bar before {name}"
                    )),
                },
                dt - beat * 2.0,
                dt,
            );
        } else if calm <= CALM_CUTS && dt - bar * 2.0 >= start {
            add(
                SongMoveSpec {
                    r#move: SongMoveKind::Muffle,
                    at: dt,
                    beats: Some(8.0),
                    slice: None,
                    snap: None,
                    why: Some(format!(
                        "the picture holds through the 2 bars before {name} ({calm} cut{}), so the song opens with it",
                        if calm == 1 { "" } else { "s" }
                    )),
                },
                dt - bar * 2.0,
                dt,
            );
        } else if let Some(r) = rush {
            if dt + beat <= end {
                add(
                    SongMoveSpec {
                        r#move: SongMoveKind::Reverse,
                        at: dt,
                        beats: Some(1.0),
                        slice: None,
                        snap: None,
                        why: Some(format!("a {} rushes into {name}", r.kind)),
                    },
                    dt - beat,
                    dt,
                );
                continue;
            }
        } else {
            add(
                SongMoveSpec {
                    r#move: SongMoveKind::Gap,
                    at: dt,
                    beats: Some(0.5),
                    slice: None,
                    snap: None,
                    why: Some(format!(
                        "{name}{}: half a beat of silence before it",
                        if cut_on { " lands on a cut" } else { "" }
                    )),
                },
                dt - beat / 2.0,
                dt,
            );
        }
    }

    // Echo out if song ends before scene end
    let last_end = pieces.iter().map(|r| r.end).fold(0.0_f64, f64::max);
    if last_end < scene.duration - 0.5
        && let Some((ht, _, hname)) = grid.hits.iter().rev().find(|h| {
            h.0 + beat / 2.0 <= last_end - 2.0 * MIN_PIECE && h.0 >= last_end - beat * 2.0
        })
    {
        let b = (((scene.duration - *ht) / beat) * 2.0).floor() / 2.0;
        add(
            SongMoveSpec {
                r#move: SongMoveKind::EchoOut,
                at: *ht,
                beats: Some(b.clamp(0.5, 4.0)),
                slice: None,
                snap: None,
                why: Some(format!(
                    "the song stops at {} s on {hname} and the picture runs on to {} s",
                    round2(last_end),
                    round2(scene.duration)
                )),
            },
            *ht,
            scene.duration,
        );
    }

    planned.sort_by(|a, b| a.0.at.total_cmp(&b.0.at));
    (planned.into_iter().map(|p| p.0).collect(), skipped)
}

/// Top-level `song_move` operation dispatcher (handles both explicit and `auto` moves).
pub fn apply_song_move_operation(
    document: &mut Document,
    op: &SongMoveOp,
) -> Result<SongMovesReceipt, AudioPlanError> {
    if !op.auto {
        return apply_song_moves(document, op);
    }
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == op.scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {} was not found.", op.scene_id)))?
        .clone();
    let (moves, skipped) = plan_song_moves(
        document,
        &scene,
        op.layer_id.as_deref(),
        &op.actions,
        op.fps.unwrap_or(30.0),
    );
    if moves.is_empty() {
        let reason = if skipped.is_empty() {
            "no reason in the song or the picture".to_string()
        } else {
            skipped.join("; ")
        };
        return Ok(SongMovesReceipt {
            moves: Vec::new(),
            summary: format!("song moves: none ({reason})"),
            pieces: None,
            skipped: Some(skipped),
        });
    }
    let mut exec_op = op.clone();
    exec_op.auto = false;
    exec_op.moves = moves;
    let mut done = apply_song_moves(document, &exec_op)?;
    done.summary = format!("song moves: {}", done.summary);
    Ok(done)
}

// ---------------------------------------------------------------- Peak trim

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakPlayingClip {
    pub layer_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub peak_dbfs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakPlace {
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub factor: f64,
    #[serde(default)]
    pub over_db: f64,
    #[serde(default)]
    pub peak_dbtp: Option<f64>,
    #[serde(default)]
    pub rest_dbfs: Vec<Option<f64>>,
    #[serde(default)]
    pub playing: Vec<PeakPlayingClip>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakTrimLayerSummary {
    pub name: String,
    pub factor: f64,
    #[serde(default)]
    pub whole: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakTrimPlaceSummary {
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub peak_dbtp: Option<f64>,
    pub layers: Vec<PeakTrimLayerSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakTrimsResult {
    pub ops: Vec<Value>,
    pub fixed: Vec<String>,
    pub dropped: Vec<String>,
    pub trimmed: Vec<PeakTrimPlaceSummary>,
}

fn linear_from_db(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

fn dip_gain(places: &[(f64, f64, f64)], time: f64) -> f64 {
    let down = places
        .iter()
        .map(|&(from, _, factor)| {
            if time >= from {
                factor
            } else if time <= from - PEAK_RAMP {
                1.0
            } else {
                1.0 - (1.0 - factor) * (time - from + PEAK_RAMP) / PEAK_RAMP
            }
        })
        .fold(f64::INFINITY, f64::min);
    let up = places
        .iter()
        .map(|&(_, to, factor)| {
            if time <= to {
                factor
            } else if time >= to + PEAK_RAMP {
                1.0
            } else {
                factor + (1.0 - factor) * (time - to) / PEAK_RAMP
            }
        })
        .fold(f64::INFINITY, f64::min);
    down.max(up)
}

fn piece_at(a: f64, b: f64, share: f64) -> f64 {
    if (a - b).abs() < 1e-12 {
        a
    } else if a == 0.0 {
        b * (share * PI / 2.0).sin()
    } else if b == 0.0 {
        a * (share * PI / 2.0).cos()
    } else {
        a + (b - a) * share
    }
}

/// Build piecewise linear Volume animations following `layer`'s moving volume curve times `dip_gain` (`followDip`).
pub fn follow_dip(
    layer: &Layer,
    places: &[(f64, f64, f64)],
    duration: f64,
) -> Option<Vec<Animation>> {
    if places.is_empty() {
        return None;
    }
    let first = places.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let last = places.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    let start = round3((first - PEAK_RAMP).max(0.0));
    let ramp_end = duration.min(last + PEAK_RAMP);
    let moves: Vec<Animation> = enabled_animations(&layer.animations)
        .unwrap_or_default()
        .into_iter()
        .filter(anim_touches_volume)
        .collect();
    let busy = |time: f64| {
        moves
            .iter()
            .any(|a| a.start() < time - 1e-6 && a.start() + anim_duration(a) > time + 1e-6)
    };
    let mut end = ramp_end;
    while end < duration && busy(end) && end <= ramp_end + FOLLOW_REACH {
        end = round3(end + PEAK_STEP);
    }
    if busy(end) && end < duration {
        return None;
    }
    end = round3(end);

    let gain = |time: f64| {
        if time <= start || time >= ramp_end {
            1.0
        } else {
            dip_gain(places, time)
        }
    };
    let target = |time: f64| volume_at(layer, time) * gain(time);

    let mut knots: Vec<f64> = vec![start, round3(ramp_end), end];
    for &(pf, pt, _) in places {
        for t in [pf - PEAK_RAMP, pf, pt, pt + PEAK_RAMP] {
            if t > start && t < end {
                knots.push(round3(t));
            }
        }
    }
    let mut t = start;
    while t < end {
        knots.push(round3(t));
        t += PEAK_STEP;
    }
    let mut move_starts = Vec::new();
    for a in &moves {
        let ae = a.start() + anim_duration(a);
        if ae > start && ae < end {
            knots.push(round3(ae));
        }
        if a.start() > start && a.start() < end {
            move_starts.push(a.start());
            knots.push(a.start());
        }
    }
    knots.retain(|&k| k >= start && k <= end);
    knots.sort_by(|a, b| a.total_cmp(b));
    knots.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    if knots.len() < 2 {
        return None;
    }

    let is_move_start = |x: f64| move_starts.iter().any(|&ms| (ms - x).abs() < 1e-9);
    let mut kept = vec![knots[0]];
    for idx in 1..knots.len() - 1 {
        let from = *kept.last().unwrap();
        let next = knots[idx + 1];
        let a = round3(target(from));
        let b = round3(target(next));
        let from_idx = knots
            .iter()
            .position(|&k| (k - from).abs() < 1e-9)
            .unwrap_or(0);
        let fits = knots[from_idx + 1..=idx + 1].iter().all(|&tk| {
            let tg = target(tk);
            (piece_at(a, b, (tk - from) / (next - from)) - tg).abs() <= 0.001 + 0.02 * tg
        });
        if !fits || is_move_start(knots[idx]) {
            kept.push(knots[idx]);
        }
    }
    kept.push(*knots.last().unwrap());
    if kept.len() - 1 > FOLLOW_PIECES {
        return None;
    }

    let mut pieces = Vec::new();
    for pair in kept.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let name = if to <= first + 1e-6 {
            PEAK_NAME_DOWN
        } else if from >= last - 1e-6 {
            PEAK_NAME_UP
        } else {
            PEAK_NAME_HOLD
        };
        pieces.push(make_volume_anim(
            name,
            from,
            (to - from).max(0.001),
            "linear",
            round3(target(from)),
            round3(target(to)),
        ));
    }

    let mut check_layer = layer.clone();
    check_layer.animations.extend(pieces.clone());
    let mut ct = start;
    let check_end = duration.min(end + 0.2);
    while ct <= check_end {
        let tg = target(ct);
        if (volume_at(&check_layer, ct) - tg).abs() > 0.003 + 0.03 * tg {
            return None;
        }
        ct += PEAK_STEP;
    }
    Some(pieces)
}

fn is_steady(layer: &Layer, start: f64, end: f64, level: f64) -> bool {
    let mut t = start;
    while t <= end + 1e-9 {
        if (volume_at(layer, t) - level).abs() > 0.001 + 0.005 * level {
            return false;
        }
        t += PEAK_STEP;
    }
    true
}

/// Build a `PEAK_RAMP` dip on `layer` over `[from, to]` by `factor`.
pub fn dip_at(
    layer: &Layer,
    from: f64,
    to: f64,
    factor: f64,
    duration: f64,
) -> Option<Vec<Animation>> {
    let start = round3((from - PEAK_RAMP).max(0.0));
    let end = round3(duration.min(to + PEAK_RAMP));
    let level = volume_at(layer, start);
    if (level.is_nan() || level <= 0.0)
        && volume_at(layer, from).partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        && volume_at(layer, to).partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
    {
        return Some(Vec::new());
    }
    if level > 0.0 && is_steady(layer, start, end, level) {
        let low = round3(level * factor);
        let high = round3(level);
        let mut dip = vec![make_volume_anim(
            PEAK_NAME_DOWN,
            start,
            (from - start).max(0.001),
            "smooth",
            high,
            low,
        )];
        if to < duration - 0.001 {
            dip.push(make_volume_anim(
                PEAK_NAME_UP,
                to,
                (end - to).max(0.001),
                "smooth",
                low,
                high,
            ));
        }
        let mut dipped = layer.clone();
        dipped.animations.extend(dip.clone());
        if (volume_at(&dipped, (from + to) / 2.0) - low).abs() <= 0.002
            && (end >= duration - 0.001
                || (volume_at(&dipped, end + PEAK_STEP) - volume_at(layer, end + PEAK_STEP)).abs()
                    <= 0.002)
        {
            return Some(dip);
        }
    }
    follow_dip(layer, &[(from, to, factor)], duration)
}

/// Identify which playing layers cause a peak and each layer's required attenuation (`peakCauses`).
pub fn peak_causes(place: &PeakPlace) -> Option<BTreeMap<String, f64>> {
    let peak_dbtp = place.peak_dbtp.filter(|v| v.is_finite())?;
    let mut own: HashMap<&str, f64> = HashMap::new();
    for clip in &place.playing {
        if !clip.layer_id.is_empty() && !own.contains_key(clip.layer_id.as_str()) {
            let pk = clip.peak_dbfs.filter(|v| v.is_finite())?;
            own.insert(clip.layer_id.as_str(), pk);
        }
    }
    if own.len() < 2 {
        return None;
    }
    let mix = linear_from_db(peak_dbtp);
    let target = mix * place.factor;
    let mut sorted: Vec<(&str, f64)> = own.into_iter().collect();
    sorted.sort_by(|a, b| b.1.total_cmp(&a.1));

    for count in 1..sorted.len() {
        let measured = if count == sorted.len() - 1 {
            Some(Some(sorted.last().unwrap().1))
        } else {
            place.rest_dbfs.get(count - 1).copied()
        };
        let mut factor = match measured {
            Some(opt_db) => {
                let rest = opt_db.map(linear_from_db).unwrap_or(0.0);
                if (mix - rest).is_nan() || mix - rest <= 0.0 {
                    continue;
                }
                (target - rest) / (mix - rest)
            }
            None => {
                let cut: f64 = sorted[..count]
                    .iter()
                    .map(|&(_, pk)| linear_from_db(pk))
                    .sum();
                let rest: f64 = sorted[count..]
                    .iter()
                    .map(|&(_, pk)| linear_from_db(pk))
                    .sum();
                (target - rest) / cut
            }
        };
        factor = (100.0 * factor).floor() / 100.0;
        if factor >= MIN_CAUSE_FACTOR {
            return Some(
                sorted[..count]
                    .iter()
                    .map(|&(id, _)| (id.to_string(), factor.min(1.0)))
                    .collect(),
            );
        }
    }
    None
}

/// The turn-downs that keep the music: the sound effects over it give way first, and the music
/// takes only what is left. `None` when no effect plays over music there.
fn effects_give_way(scene: &Scene, place: &PeakPlace) -> Option<BTreeMap<String, f64>> {
    let layer_of = |id: &str| scene.layers.iter().find(|l| l.id == id);
    let mix = linear_from_db(place.peak_dbtp.filter(|v| v.is_finite())?);
    let (mut effects, mut music, mut others) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    for clip in &place.playing {
        let layer = layer_of(&clip.layer_id)?;
        let peak = linear_from_db(clip.peak_dbfs.filter(|v| v.is_finite())?);
        if is_effect(layer) {
            effects.insert(clip.layer_id.clone(), peak);
        } else if is_music_layer(layer, scene, None, false) {
            music.insert(clip.layer_id.clone(), peak);
        } else {
            others.insert(clip.layer_id.clone(), peak);
        }
    }
    if effects.is_empty() || music.is_empty() {
        return None;
    }
    let bed: f64 = music.values().sum();
    let rest = bed + others.values().sum::<f64>();
    // What the effects add to this peak: their peaks rarely fall on the music's own.
    let added = mix - rest;
    if added <= 0.0 {
        return None;
    }
    let target = mix * place.factor;
    let down = |factor: f64| (100.0 * factor).floor() / 100.0;
    let all = |ids: &BTreeMap<String, f64>, factor: f64| -> BTreeMap<String, f64> {
        ids.keys().map(|id| (id.clone(), factor)).collect()
    };
    let alone = down((target - rest) / added);
    if alone >= EFFECT_GIVES {
        return Some(all(&effects, alone));
    }
    let left = down((target - EFFECT_GIVES * added - (rest - bed)) / bed);
    (left >= MIN_CAUSE_FACTOR).then(|| {
        let mut turned = all(&effects, EFFECT_GIVES);
        if left < 1.0 {
            turned.extend(all(&music, left));
        }
        turned
    })
}

/// Plan peak-limiting edits for `places` on `scene`.
pub fn peak_trims(scene: &Scene, places: &[PeakPlace]) -> PeakTrimsResult {
    let mut ops = Vec::new();
    let mut fixed = Vec::new();
    let mut dropped = Vec::new();
    let mut trimmed = Vec::new();
    let mut layers: HashMap<String, Layer> = HashMap::new();
    let mut whole: BTreeMap<String, f64> = BTreeMap::new();
    let mut added: BTreeMap<String, Vec<Animation>> = BTreeMap::new();

    for place in places {
        if !(place.factor > 0.0 && place.factor < 1.0) {
            continue;
        }
        let causes = effects_give_way(scene, place).or_else(|| peak_causes(place));
        let ids: Vec<String> = match &causes {
            Some(map) => map.keys().cloned().collect(),
            None => {
                let mut seen = HashSet::new();
                place
                    .playing
                    .iter()
                    .filter(|c| !c.layer_id.is_empty() && seen.insert(c.layer_id.clone()))
                    .map(|c| c.layer_id.clone())
                    .collect()
            }
        };
        let mut changed_layers: Vec<PeakTrimLayerSummary> = Vec::new();
        let mut desc = Vec::new();
        for id in ids {
            let Some(original) = scene.layers.iter().find(|l| l.id == id) else {
                continue;
            };
            let factor = causes
                .as_ref()
                .and_then(|c| c.get(&id).copied())
                .unwrap_or(place.factor);
            if factor.is_nan() || factor >= 1.0 {
                continue;
            }
            let layer = layers.entry(id.clone()).or_insert_with(|| original.clone());
            let spans = if layer.layer_type == LayerType::Video {
                crate::common::audible_ranges(&scene.layers, layer, scene.duration)
            } else {
                media_playback_range(layer, scene.duration)
                    .into_iter()
                    .collect()
            };
            if !animates_volume(layer)
                && !spans.is_empty()
                && spans.iter().all(|s| {
                    s.start >= place.from - WHOLE_MARGIN && s.end <= place.to + WHOLE_MARGIN
                })
            {
                let from_vol = layer.volume;
                layer.volume = round3(from_vol * factor);
                whole.insert(id.clone(), layer.volume);
                desc.push(format!("{} {}", layer.name, layer.volume));
                changed_layers.push(PeakTrimLayerSummary {
                    name: layer.name.clone(),
                    factor,
                    whole: true,
                });
                continue;
            }
            match dip_at(layer, place.from, place.to, factor, scene.duration) {
                Some(dip) if !dip.is_empty() => {
                    layer.animations.extend(dip.clone());
                    added.entry(id.clone()).or_default().extend(dip);
                    desc.push(format!("{} x{factor}", layer.name));
                    changed_layers.push(PeakTrimLayerSummary {
                        name: layer.name.clone(),
                        factor,
                        whole: false,
                    });
                }
                Some(_) => {}
                None => {
                    let is_bed = is_music_layer(original, scene, None, false);
                    let spans_total: f64 = spans.iter().map(|s| (s.end - s.start).max(0.0)).sum();
                    let cover = ((place.to + PEAK_RAMP) - (place.from - PEAK_RAMP)).max(0.0);
                    let share = if spans_total > 0.0 {
                        (cover / spans_total).min(1.0)
                    } else {
                        0.0
                    };
                    if is_bed && share > MOST_SHARE {
                        let from_vol = original.volume;
                        layer.volume = round3(from_vol * factor);
                        whole.insert(id.clone(), layer.volume);
                        desc.push(format!("{} x{factor} whole", layer.name));
                        changed_layers.push(PeakTrimLayerSummary {
                            name: layer.name.clone(),
                            factor,
                            whole: true,
                        });
                    } else {
                        dropped.push(format!(
                            "mix {} s {}: its volume moves there (a fade or a dip): lower it by hand x{factor}",
                            place.at, layer.name
                        ));
                    }
                }
            }
        }
        if !changed_layers.is_empty() {
            fixed.push(format!(
                "mix {} s ({}-{} s, {} dB over): {}",
                place.at,
                place.from,
                place.to,
                place.over_db,
                desc.join(", ")
            ));
            trimmed.push(PeakTrimPlaceSummary {
                at: place.at,
                from: place.from,
                to: place.to,
                peak_dbtp: place.peak_dbtp,
                layers: changed_layers,
            });
        }
    }

    // Check churn on modified music layers; if churn occurs, leave untouched in ops and report
    for (id, volume) in &whole {
        ops.push(json!({
            "op": "update_layer",
            "sceneId": scene.id,
            "layerId": id,
            "properties": { "volume": volume }
        }));
    }
    for (id, anims) in &added {
        if let (Some(orig), Some(mod_l)) =
            (scene.layers.iter().find(|l| &l.id == id), layers.get(id))
            && is_music_layer(orig, scene, None, false)
            && churn_run(orig, scene).is_none()
            && churn_run(mod_l, scene).is_some()
        {
            dropped.push(format!(
                "mix {}: dips would cause volume_churn; keep level or lower whole",
                orig.name
            ));
            continue;
        }
        for anim in anims {
            if let Ok(mut v) = serde_json::to_value(anim) {
                if let Some(obj) = v.as_object_mut() {
                    obj.remove("id");
                }
                ops.push(json!({
                    "op": "add_animation",
                    "sceneId": scene.id,
                    "layerId": id,
                    "animation": v
                }));
            }
        }
    }

    PeakTrimsResult {
        ops,
        fixed,
        dropped,
        trimmed,
    }
}
