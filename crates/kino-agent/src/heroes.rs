//! `look {mode:"heroes"}`: ranks a project's hero moments before the story is written.
//! Editors pick the best
//! moments first and put them on the song's pivots; this ranks them by measured signals only.
//!
//! 1. `file_moments`: from one clip's footage measure (`footage_measure`: 4 samples a second and
//!    its events) and its loudness curve, up to PER_FILE candidate moments, each with raw numbers:
//!    motion, change, impact, loud, light, reveal, face and look (numbers for how unlike the rest
//!    it is).
//! 2. `rank_heroes`: every file's moments together. Each signal becomes a percentile over all the
//!    moments, "unlike" is the distance from the average look, and a moment scores by its weighted
//!    mean and its best signal. Picked best first, GAP seconds apart in one file and at most a few
//!    a file, so one clip cannot fill the list.
//! 3. A file's moments are made once, kept beside it as `.heroes-v3` with the file's size and
//!    modified time (the key), and in memory (at most LIMIT files, oldest first).

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use kino_render_gpu::look::{CropRect, LookTile, compose_sheet};
use kino_schema::{Document, LayerType};
use kino_store::{AgentState, MediaRecord, media_allowed_in};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AgentService;
use crate::footage_events::{js_round, r2, r3};
use crate::stage_media::StageMedia;
use crate::types::{AgentError, ToolResponse};

// Version 3: sound against the clip's running level, the edge rule, action-led weights, the
// camera's share of the motion.
pub(crate) const HEROES_VERSION: u64 = 3;
/// Candidate moments kept a file, and seconds between two of one file.
const PER_FILE: usize = 8;
const GAP: f64 = 1.5;
/// A moment this close (seconds) to a burned-in subtitle counts as inside it, and keeps this share
/// of its score.
const SUBTITLE_NEAR: f64 = 0.25;
const SUBTITLED: f64 = 0.6;
/// A clip's first and last seconds (at most a quarter of it) keep only its clear peak.
const EDGE: f64 = 1.5;
/// A face this big (share of the frame) is a close-up.
const CLOSE_FACE: f64 = 0.04;
/// Files whose moments are kept in memory.
const LIMIT: usize = 500;
/// The heroes a project lists, and how many the agent picks.
const HEROES_MOST: usize = 15;
const HEROES_PLACED: usize = 3;
/// Heroes drawn as strips (3 frames each, 0.3 s apart).
const HERO_STRIPS: usize = 10;
const TILE: (u32, u32) = (256, 144);

/// One candidate moment of a file, with its raw numbers (null when not measured).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Moment {
    pub t: f64,
    #[serde(default)]
    pub camera: Option<f64>,
    #[serde(default)]
    pub motion: Option<f64>,
    #[serde(default)]
    pub change: Option<f64>,
    #[serde(default)]
    pub impact: Option<f64>,
    #[serde(default)]
    pub loud: Option<f64>,
    #[serde(default)]
    pub light: Option<f64>,
    #[serde(default)]
    pub reveal: Option<f64>,
    #[serde(default)]
    pub face: Option<f64>,
    #[serde(default)]
    pub look: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<f64>,
}

struct Sample<'a> {
    t: f64,
    raw: &'a Value,
}

impl Sample<'_> {
    fn num(&self, key: &str) -> Option<f64> {
        self.raw[key].as_f64()
    }
}

fn area(b: &Value) -> f64 {
    match b.as_array() {
        Some(b) if b.len() >= 4 => {
            let side = |v: &Value| v.as_f64().unwrap_or(0.0).max(0.0);
            side(&b[2]) * side(&b[3])
        }
        _ => 0.0,
    }
}

fn largest(boxes: &Value) -> f64 {
    boxes
        .as_array()
        .map_or(0.0, |list| list.iter().map(area).fold(0.0, f64::max))
}

/// A sample's subject: its largest face, body or subject-mask box (share of the frame), or None
/// when that sample was not read for subjects.
fn subject_of(sample: &Sample) -> Option<f64> {
    let lists: Vec<&Value> = ["faces", "people", "foreground"]
        .iter()
        .map(|key| &sample.raw[*key])
        .filter(|v| v.is_array())
        .collect();
    (!lists.is_empty()).then(|| lists.iter().map(|l| largest(l)).fold(0.0, f64::max))
}

/// A clip's running sound level: the median of its sounding half seconds (dB).
fn running_level(curve: &[f64]) -> f64 {
    let mut sounding: Vec<f64> = curve.iter().copied().filter(|db| *db > -60.0).collect();
    sounding.sort_by(f64::total_cmp);
    sounding.get(sounding.len() >> 1).copied().unwrap_or(-60.0)
}

struct Measured<'a> {
    samples: &'a [Sample<'a>],
    events: Vec<(f64, &'a str, f64)>,
    curve: Option<&'a [f64]>,
}

/// The signals at time t: the raw numbers, each 0 or more.
fn signals_at(t: f64, m: &Measured) -> Moment {
    let samples = m.samples;
    let near: Vec<&Sample> = samples.iter().filter(|s| (s.t - t).abs() <= 0.5).collect();
    let most = |key: &str| {
        near.iter()
            .fold(None, |best: Option<f64>, s| match s.num(key) {
                Some(v) => Some(best.unwrap_or(0.0).max(v)),
                None => best,
            })
    };
    let event_most = |kind: &str, within: f64| {
        m.events
            .iter()
            .filter(|(at, k, _)| *k == kind && (at - t).abs() <= within)
            .fold(0.0, |best, (_, _, c)| f64::max(best, *c))
    };
    let closest = |list: &[&Sample<'_>], at: f64| -> Option<f64> {
        let mut best = *list.first()?;
        for s in list {
            if (s.t - at).abs() < (best.t - at).abs() {
                best = s;
            }
        }
        Some(best.num("luma").unwrap_or(0.0))
    };
    let all: Vec<&Sample> = samples.iter().collect();
    // Brightness half a second after against half a second before.
    let jump =
        (closest(&all, t + 0.5).unwrap_or(0.0) - closest(&all, t - 0.5).unwrap_or(0.0)).abs();
    // The sound at t above the clip's own running level.
    let mut loud = 0.0;
    if let Some(curve) = m.curve.filter(|c| c.len() > 2) {
        let index = ((t / 0.5).floor().max(0.0) as usize).min(curve.len() - 1);
        if curve[index] > -40.0 {
            loud = (curve[index] - running_level(curve)).max(0.0);
        }
    }
    // A subject where none was 0.5 to 1.5 s before.
    let read: Vec<(&Sample, f64)> = samples
        .iter()
        .filter_map(|s| subject_of(s).map(|v| (s, v)))
        .collect();
    let now = read
        .iter()
        .filter(|(s, _)| (s.t - t).abs() <= 0.5)
        .fold(0.0, |best, (_, v)| f64::max(best, *v));
    let earlier: Vec<f64> = read
        .iter()
        .filter(|(s, _)| s.t >= t - 1.5 && s.t <= t - 0.5)
        .map(|(_, v)| *v)
        .collect();
    // A speck (under 5% of the frame) is no reveal.
    let reveal = if now >= 0.05 && !earlier.is_empty() && earlier.iter().all(|v| *v < 0.005) {
        now
    } else {
        0.0
    };
    let face = near
        .iter()
        .fold(0.0, |best, s| f64::max(best, largest(&s.raw["faces"])));
    let at_luma = {
        let start = near.first().copied().or(samples.first());
        let mut best = start;
        for s in &near {
            if let Some(b) = best
                && (s.t - t).abs() < (b.t - t).abs()
            {
                best = Some(s);
            }
        }
        best.and_then(|s| s.num("luma")).unwrap_or(0.0)
    };
    // A close face's movement is a talking head, not action: its motion and change count half.
    let close = if face >= CLOSE_FACE { 0.5 } else { 1.0 };
    // Motion that is mostly the camera's counts less, down to 0.4 when all of it is.
    let moving: Vec<&&Sample> = near
        .iter()
        .filter(|s| s.num("camera").is_some() && s.num("motion").unwrap_or(0.0) > 0.0)
        .collect();
    let camera_share = if moving.is_empty() {
        0.0
    } else {
        let camera: f64 = moving.iter().map(|s| s.num("camera").unwrap_or(0.0)).sum();
        let motion: f64 = moving.iter().map(|s| s.num("motion").unwrap_or(0.0)).sum();
        (camera / motion).min(1.0)
    };
    let whip = 1.0 - 0.6 * (camera_share - 0.5).max(0.0) / 0.5;
    let (motion, change) = (most("motion"), most("change"));
    Moment {
        t,
        camera: Some(r2(camera_share)),
        motion: motion.map(|v| r3(v * close * whip)),
        change: Some(r3(change.unwrap_or(0.0) * close * whip)),
        impact: Some(r3(
            event_most("impact", 0.3) * if whip < 1.0 { 0.7 } else { 1.0 }
        )),
        loud: Some(r2(loud)),
        light: Some(event_most("light", 0.5).max(jump)),
        reveal: Some(r3(reveal)),
        face: Some(r3(face)),
        look: Some(vec![
            r3(at_luma),
            r3(change.unwrap_or(0.0)),
            r3(motion.unwrap_or(0.0)),
            r3(face),
            r3(now),
        ]),
        highlight: None,
    }
}

/// How strong a moment is within its own file, before the project ranks it (fixed scales).
fn strength(m: &Moment) -> f64 {
    [
        (m.motion, 0.5),
        (m.change, 0.12),
        (m.impact, 1.0),
        (m.loud, 12.0),
        (m.light, 0.25),
        (m.reveal, 0.25),
        (m.face, 0.2),
    ]
    .iter()
    .map(|(value, scale)| (value.unwrap_or(0.0) / scale).min(1.0))
    .sum()
}

/// Up to PER_FILE candidate moments of one clip, strongest first. `measured` is its footage
/// measure, `curve` its loudness every half second (None: no sound), `shots` the cuts inside it.
pub(crate) fn file_moments(
    measured: &Value,
    curve: Option<&[f64]>,
    shots: Option<&[(f64, f64)]>,
) -> Vec<Moment> {
    let samples: Vec<Sample> = measured["samples"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|raw| {
            Some(Sample {
                t: raw["t"].as_f64()?,
                raw,
            })
        })
        .collect();
    let Some(last) = samples.last() else {
        return Vec::new();
    };
    let events: Vec<(f64, &str, f64)> = measured["events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some((
                e["t"].as_f64()?,
                e["kind"].as_str().unwrap_or_default(),
                e["confidence"].as_f64().unwrap_or(0.0),
            ))
        })
        .collect();
    let end = measured["duration"]
        .as_f64()
        .filter(|d| *d != 0.0)
        .unwrap_or(last.t);
    // Where to look: every event, the biggest frame differences, brightness jumps, subjects entering.
    let mut times: Vec<f64> = Vec::new();
    let add = |t: f64, times: &mut Vec<f64>| {
        if !times.contains(&t) {
            times.push(t);
        }
    };
    for (t, ..) in &events {
        add(*t, &mut times);
    }
    let mut by_change: Vec<&Sample> = samples.iter().collect();
    by_change.sort_by(|a, b| {
        b.num("change")
            .unwrap_or(0.0)
            .total_cmp(&a.num("change").unwrap_or(0.0))
    });
    for s in by_change.iter().take(6) {
        add(s.t, &mut times);
    }
    for (index, sample) in samples.iter().enumerate() {
        let Some(before) = index.checked_sub(2).map(|i| &samples[i]) else {
            continue;
        };
        if (sample.num("luma").unwrap_or(0.0) - before.num("luma").unwrap_or(0.0)).abs() > 0.12 {
            add(sample.t, &mut times);
        }
        if subject_of(before).is_some_and(|was| was < 0.005)
            && subject_of(sample).is_some_and(|now| now > 0.01)
        {
            add(sample.t, &mut times);
        }
    }
    if let Some(curve) = curve {
        let level = running_level(curve);
        for (index, db) in curve.iter().enumerate() {
            if *db > -40.0 && db - level >= 6.0 {
                add(index as f64 * 0.5, &mut times);
            }
        }
    }
    // Each shot of the clip (else the whole clip). Never on a shot's first or last frames, and in
    // its first or last EDGE seconds only the clip's clear peak.
    let mut parts: Vec<(f64, f64)> = shots
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|(start, stop)| stop > start)
        .collect();
    if parts.is_empty() {
        parts.push((0.0, end));
    }
    let place = |t: f64| {
        let (start, stop) = parts
            .iter()
            .copied()
            .find(|(start, stop)| t >= *start && t < *stop)
            .unwrap_or(parts[parts.len() - 1]);
        let length = stop - start;
        let hard = (length * 0.15).min(0.4);
        let edge = (length * 0.25).min(EDGE);
        (
            t - start < hard || stop - t < hard / 2.0,
            t - start < edge || stop - t < edge,
        )
    };
    // A picture coming out of black is no moment: no black sample in the 0.6 s before.
    let from_black = |t: f64| {
        samples
            .iter()
            .any(|s| s.t >= t - 0.6 && s.t < t && s.num("luma").unwrap_or(1.0) < 0.04)
    };
    let measured = Measured {
        samples: &samples,
        events,
        curve,
    };
    let mut candidates: Vec<(Moment, f64, bool)> = times
        .iter()
        .copied()
        .filter(|t| *t >= 0.0 && *t <= end && !place(*t).0 && !from_black(*t))
        .map(|t| {
            let mut moment = signals_at(t, &measured);
            moment.t = r2(t);
            let strong = strength(&moment);
            let edge = place(moment.t).1;
            (moment, strong, edge)
        })
        .collect();
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.t.total_cmp(&b.0.t)));
    let inside = candidates.iter().find(|c| !c.2).map_or(0.0, |c| c.1);
    let mut kept: Vec<Moment> = Vec::new();
    let mut edges = 0;
    for (moment, strong, on_edge) in candidates {
        if kept.len() >= PER_FILE {
            break;
        }
        if on_edge && (edges >= 1 || strong < 1.25 * inside) {
            continue;
        }
        if kept.iter().any(|other| (other.t - moment.t).abs() < GAP) {
            continue;
        }
        if on_edge {
            edges += 1;
        }
        kept.push(moment);
    }
    kept
}

/// One file's moments for the ranking.
pub(crate) struct HeroFile {
    pub src: String,
    pub name: String,
    pub moments: Vec<Moment>,
    /// Transcript lines: (start, text).
    pub lines: Vec<(f64, String)>,
    /// Burned-in subtitle ranges (file seconds).
    pub subtitles: Vec<(f64, f64)>,
}

/// A ranked hero.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Hero {
    pub src: String,
    pub name: String,
    pub t: f64,
    pub luma: Option<f64>,
    pub score: i64,
    pub reason: String,
    pub signals: serde_json::Map<String, Value>,
}

/// The signals a hero can be picked for, their weight, and whether it is action (only action
/// gives the best-signal bonus).
const SIGNALS: [(&str, f64, bool); 9] = [
    ("impact", 1.2, true),
    ("motion", 1.2, true),
    ("change", 0.6, true),
    ("loud", 0.5, false),
    ("light", 0.4, false),
    ("reveal", 0.7, true),
    ("face", 0.3, false),
    ("line", 0.8, true),
    ("unlike", 0.3, false),
];

struct Candidate {
    m: Moment,
    src: String,
    name: String,
    line: Option<String>,
    subtitled: bool,
    unlike: f64,
}

impl Candidate {
    fn value(&self, key: &str) -> f64 {
        let m = &self.m;
        match key {
            "impact" => m.impact,
            "motion" => m.motion,
            "change" => m.change,
            "loud" => m.loud,
            "light" => m.light,
            "reveal" => m.reveal,
            "face" => m.face,
            "line" => Some(if self.line.is_some() { 1.0 } else { 0.0 }),
            _ => Some(self.unlike),
        }
        .unwrap_or(0.0)
    }

    fn says(&self, key: &str) -> String {
        let m = &self.m;
        let n = |v: Option<f64>| v.unwrap_or(0.0);
        match key {
            "impact" => format!("impact {}", r2(n(m.impact))),
            "motion" => format!("motion {} fw/s", r2(n(m.motion))),
            "change" => format!("frame change {}", r2(n(m.change))),
            "loud" => format!("sound +{} dB over its level", js_round(n(m.loud))),
            "light" => format!("light change {}", r2(n(m.light))),
            "reveal" => format!(
                "subject enters ({}% of frame)",
                js_round(n(m.reveal) * 100.0)
            ),
            "face" => format!("face {}% of frame", js_round(n(m.face) * 100.0)),
            "line" => format!(
                "says \"{}\"",
                self.line
                    .as_deref()
                    .unwrap_or_default()
                    .chars()
                    .take(40)
                    .collect::<String>()
            ),
            _ => "unlike the rest".to_string(),
        }
    }
}

/// The share of `values` at or under each value, 0 for a value of 0 or less.
fn percentiles(values: &[f64]) -> Vec<f64> {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| *v > 0.0).collect();
    sorted.sort_by(f64::total_cmp);
    values
        .iter()
        .map(|value| {
            if *value <= 0.0 || sorted.is_empty() {
                return 0.0;
            }
            let low = sorted.partition_point(|v| v <= value);
            (values.len() - sorted.len() + low) as f64 / values.len() as f64
        })
        .collect()
}

/// The project's heroes, best first: at most `most`, GAP seconds apart within a file and at most
/// `per_file` from one file (default: a fair share, 2 or more). A line said joins the moment
/// within a second of it, or becomes a moment of its own.
pub(crate) fn rank_heroes(files: &[HeroFile], most: usize, per_file: Option<usize>) -> Vec<Hero> {
    let mut all: Vec<Candidate> = Vec::new();
    for file in files {
        let mut moments: Vec<Candidate> = file
            .moments
            .iter()
            .map(|m| Candidate {
                m: m.clone(),
                src: file.src.clone(),
                name: file.name.clone(),
                line: None,
                subtitled: file
                    .subtitles
                    .iter()
                    .any(|(from, to)| *from < m.t + SUBTITLE_NEAR && *to > m.t - SUBTITLE_NEAR),
                unlike: 0.0,
            })
            .collect();
        for (start, text) in &file.lines {
            if !start.is_finite() || text.is_empty() {
                continue;
            }
            if let Some(near) = moments.iter_mut().find(|c| (c.m.t - start).abs() <= 1.0) {
                near.line.get_or_insert_with(|| text.clone());
            } else {
                moments.push(Candidate {
                    m: Moment {
                        t: r2(*start),
                        ..Moment::default()
                    },
                    src: file.src.clone(),
                    name: file.name.clone(),
                    line: Some(text.clone()),
                    subtitled: false,
                    unlike: 0.0,
                });
            }
        }
        all.extend(moments);
    }
    if all.is_empty() {
        return Vec::new();
    }
    // How unlike the rest: the distance of a moment's look numbers from their average, each
    // number in standard deviations over all the moments.
    let looks: Vec<&Vec<f64>> = all.iter().filter_map(|c| c.m.look.as_ref()).collect();
    let size = looks.first().map_or(0, |l| l.len());
    let count = looks.len() as f64;
    let mean: Vec<f64> = (0..size)
        .map(|k| {
            looks
                .iter()
                .map(|l| l.get(k).copied().unwrap_or(0.0))
                .sum::<f64>()
                / count
        })
        .collect();
    let spread: Vec<f64> = mean
        .iter()
        .enumerate()
        .map(|(k, average)| {
            let s = (looks
                .iter()
                .map(|l| (l.get(k).copied().unwrap_or(0.0) - average).powi(2))
                .sum::<f64>()
                / count)
                .sqrt();
            if s == 0.0 || s.is_nan() { 1.0 } else { s }
        })
        .collect();
    let enough = looks.len() >= 3;
    for c in &mut all {
        c.unlike = match (&c.m.look, enough) {
            (Some(look), true) => r2(look
                .iter()
                .enumerate()
                .map(|(k, v)| {
                    let (m, s) = (
                        mean.get(k).copied().unwrap_or(0.0),
                        spread.get(k).copied().unwrap_or(1.0),
                    );
                    ((v - m) / s).powi(2)
                })
                .sum::<f64>()
                .sqrt()),
            _ => 0.0,
        };
    }
    let ranks: Vec<Vec<f64>> = SIGNALS
        .iter()
        .map(|(key, ..)| percentiles(&all.iter().map(|c| c.value(key)).collect::<Vec<_>>()))
        .collect();
    // How much the picture looks like a highlight scales the score from 0.6 to 1.4; a clip with
    // no picture vector stays at 1.
    let known: Vec<f64> = {
        let mut known: Vec<f64> = all.iter().filter_map(|c| c.m.highlight).collect();
        known.sort_by(f64::total_cmp);
        known
    };
    let total_weight: f64 = SIGNALS.iter().map(|(_, w, _)| w).sum();
    let mut scored: Vec<Hero> = all
        .iter()
        .enumerate()
        .map(|(index, c)| {
            let look_rank = match c.m.highlight {
                Some(value) if known.len() >= 2 => {
                    known.iter().filter(|o| **o <= value).count() as f64 / known.len() as f64
                }
                _ => 0.5,
            };
            let signals: Vec<f64> = (0..SIGNALS.len()).map(|s| r2(ranks[s][index])).collect();
            let mean = SIGNALS
                .iter()
                .zip(&signals)
                .map(|((_, w, _), v)| w * v)
                .sum::<f64>()
                / total_weight;
            let best = SIGNALS
                .iter()
                .zip(&signals)
                .filter(|((_, _, action), _)| *action)
                .map(|((_, w, _), v)| w * v / 1.2)
                .fold(f64::NEG_INFINITY, f64::max);
            // The reason names its signals in the top quarter (its best one at least).
            let mut order: Vec<usize> = (0..SIGNALS.len()).filter(|s| signals[*s] > 0.0).collect();
            order.sort_by(|a, b| {
                (SIGNALS[*b].1 * signals[*b]).total_cmp(&(SIGNALS[*a].1 * signals[*a]))
            });
            let mut top: Vec<usize> = order.iter().take(1).copied().collect();
            top.extend(order.iter().skip(1).filter(|s| signals[**s] >= 0.75));
            top.truncate(3);
            let top_share = |rank: f64| js_round((1.0 - rank) * 100.0).max(1.0);
            let mut parts: Vec<String> = Vec::new();
            if let Some(h) = c.m.highlight {
                parts.push(format!(
                    "looks like a highlight {}{} (top {}%)",
                    if h >= 0.0 { "+" } else { "" },
                    h,
                    top_share(look_rank)
                ));
            }
            parts.extend(top.iter().map(|s| {
                format!(
                    "{} (top {}%)",
                    c.says(SIGNALS[*s].0),
                    top_share(signals[*s])
                )
            }));
            parts.truncate(3);
            let reason = if parts.is_empty() {
                "no strong signal".to_string()
            } else {
                parts.join(" · ")
            };
            let scale = 0.6 + 0.8 * look_rank;
            let kept = if c.subtitled { SUBTITLED } else { 1.0 };
            let mut map = serde_json::Map::new();
            for ((key, ..), value) in SIGNALS.iter().zip(&signals) {
                map.insert((*key).to_string(), json!(value));
            }
            map.insert("highlight".into(), json!(r2(look_rank)));
            Hero {
                src: c.src.clone(),
                name: c.name.clone(),
                t: c.m.t,
                luma: c.m.look.as_ref().and_then(|l| l.first().copied()),
                score: js_round(100.0 * (0.5 * mean + 0.5 * best) * scale * kept / 1.4) as i64,
                reason: if c.subtitled {
                    format!("{reason} · a subtitle is burned in here")
                } else {
                    reason
                },
                signals: map,
            }
        })
        .collect();
    scored.sort_by(|a, b| b.score.cmp(&a.score).then(a.t.total_cmp(&b.t)));
    let file_count = all.iter().map(|c| &c.src).collect::<HashSet<_>>().len();
    let cap = per_file.unwrap_or_else(|| ((2 * most).div_ceil(file_count)).max(2));
    let mut picked: Vec<Hero> = Vec::new();
    for hero in scored {
        if picked.len() >= most {
            break;
        }
        let same: Vec<&Hero> = picked.iter().filter(|o| o.src == hero.src).collect();
        if same.len() >= cap || same.iter().any(|o| (o.t - hero.t).abs() < GAP) {
            continue;
        }
        picked.push(hero);
    }
    picked
}

/// Formats seconds to one decimal place with halves rounded toward +infinity.
fn fixed1(t: f64) -> String {
    let quarter = t * 4.0;
    if quarter.fract() == 0.0 && (quarter as i64) % 2 != 0 && t > 0.0 {
        format!("{:.1}", t + 0.01)
    } else {
        format!("{t:.1}")
    }
}

/// One line a hero: "1 F43.31 4.2 s · 82 · impact 0.9 (top 3%) · ...".
fn hero_line(hero: &Hero, index: usize) -> String {
    format!(
        "{} {} {} s · {} · {}",
        index + 1,
        hero.name,
        fixed1(hero.t),
        hero.score,
        hero.reason
    )
}

// ---- the kept moments ------------------------------------------------------------------------

static MEMORY: Mutex<VecDeque<(String, Vec<Moment>)>> = Mutex::new(VecDeque::new());

fn stamp(file: &Path) -> Option<(u64, f64)> {
    let meta = std::fs::metadata(file).ok()?;
    // As Node's mtimeMs: seconds in ms plus the nanoseconds as a fraction.
    let since = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let modified = since.as_secs() as f64 * 1000.0 + f64::from(since.subsec_nanos()) / 1e6;
    Some((meta.len(), modified))
}

fn remember(key: &str, moments: &[Moment]) {
    if let Ok(mut memory) = MEMORY.lock() {
        memory.retain(|(k, _)| k != key);
        memory.push_back((key.to_string(), moments.to_vec()));
        while memory.len() > LIMIT {
            memory.pop_front();
        }
    }
}

fn sidecar(file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.heroes-v{HEROES_VERSION}", file.display()))
}

/// A file's kept moments for its size and modified time (memory, then the file beside it).
fn kept_moments(file: &Path) -> Option<Vec<Moment>> {
    let (size, modified) = stamp(file)?;
    let key = format!("{}|{size}|{modified}", file.display());
    let found = MEMORY
        .lock()
        .ok()?
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, m)| m.clone());
    if let Some(found) = found {
        remember(&key, &found);
        return Some(found);
    }
    let saved: Value = serde_json::from_slice(&std::fs::read(sidecar(file)).ok()?).ok()?;
    let same = saved["version"].as_u64() == Some(HEROES_VERSION)
        && saved["size"].as_u64() == Some(size)
        && saved["mtimeMs"]
            .as_f64()
            .is_some_and(|m| (m - modified).abs() < 0.5);
    if !same {
        return None;
    }
    let moments: Vec<Moment> = serde_json::from_value(saved["moments"].clone()).ok()?;
    remember(&key, &moments);
    Some(moments)
}

fn keep_moments(file: &Path, moments: &[Moment]) {
    let Some((size, modified)) = stamp(file) else {
        return;
    };
    let saved =
        json!({ "version": HEROES_VERSION, "size": size, "mtimeMs": modified, "moments": moments });
    crate::audio_measure::keep(file, &format!(".heroes-v{HEROES_VERSION}"), &saved);
    remember(&format!("{}|{size}|{modified}", file.display()), moments);
}

fn number(record: &MediaRecord, key: &str) -> Option<f64> {
    record.extra.get(key).and_then(Value::as_f64)
}

/// Measures one clip and makes its moments (the footage measure and loudness are kept too).
async fn make_moments(
    svc: &AgentService,
    record: &MediaRecord,
    file: &Path,
) -> Result<Vec<Moment>, String> {
    let size = (
        number(record, "width").unwrap_or(0.0),
        number(record, "height").unwrap_or(0.0),
        number(record, "duration").unwrap_or(0.0),
    );
    if size.0 <= 0.0 || size.1 <= 0.0 {
        return Err("the clip's size is unknown".into());
    }
    let measured = Box::pin(crate::footage_measure::clip_footage(
        svc, record, file, size,
    ))
    .await?;
    let sound = if record.extra.get("hasAudio") == Some(&Value::Bool(false)) {
        None
    } else {
        Box::pin(crate::footage_measure::loudness(file)).await.ok()
    };
    let curve: Option<Vec<f64>> = sound.and_then(|s| {
        s["curve"]
            .as_array()
            .map(|c| c.iter().filter_map(Value::as_f64).collect())
    });
    let shots: Option<Vec<(f64, f64)>> =
        record
            .extra
            .get("shots")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|s| Some((s["start"].as_f64()?, s["end"].as_f64()?)))
                    .collect()
            });
    Ok(file_moments(&measured, curve.as_deref(), shots.as_deref()))
}

/// The project's heroes, its video files, the files not measured and why (for those a measure
/// refused, such as a 4K source).
struct ProjectHeroes {
    heroes: Vec<Hero>,
    files: usize,
    unmeasured: usize,
    refused: Vec<String>,
}

/// The project's heroes. `measure` measures a clip not measured yet (once, kept beside the file);
/// otherwise only kept moments count.
async fn project_heroes(
    svc: &AgentService,
    doc: &Document,
    state: &AgentState,
    records: &[MediaRecord],
    measure: bool,
) -> Result<ProjectHeroes, AgentError> {
    let used: HashSet<&str> = doc
        .scenes
        .iter()
        .flat_map(|s| &s.layers)
        .filter(|l| l.layer_type == LayerType::Video && !l.src.is_empty())
        .map(|l| l.src.as_str())
        .collect();
    let media: Vec<&MediaRecord> = records
        .iter()
        .filter(|r| {
            r.mime.as_deref().is_some_and(|m| m.starts_with("video/"))
                && r.extra.get("hasVideo") != Some(&Value::Bool(false))
                && number(r, "duration").unwrap_or(0.0) > 0.0
                && (media_allowed_in(r, &doc.id)
                    || r.src.as_deref().is_some_and(|s| used.contains(s)))
        })
        .collect();
    let mut files = Vec::new();
    let mut unmeasured = 0;
    let mut refused = Vec::new();
    for record in &media {
        let file = svc.media().media_path(&record.id);
        let mut moments = kept_moments(&file);
        if moments.is_none() && measure && file.is_file() {
            match Box::pin(make_moments(svc, record, &file)).await {
                Ok(made) => {
                    keep_moments(&file, &made);
                    moments = Some(made);
                }
                Err(why) => refused.push(why),
            }
        } else if moments.is_some() && measure {
            crate::footage_measure::save_kept_burned_text(svc, record, &file).await;
        }
        let Some(moments) = moments else {
            unmeasured += 1;
            continue;
        };
        let src = record.src.clone().unwrap_or_default();
        let lines = crate::transcripts::saved(&file, doc, state.brief.as_ref(), &src, true)
            .map(|t| {
                kino_audio_plan::speech::clip_lines(&t, usize::MAX)
                    .into_iter()
                    .map(|line| (line.start, line.text))
                    .collect()
            })
            .unwrap_or_default();
        files.push(HeroFile {
            src,
            name: record.name.clone().unwrap_or_else(|| record.id.clone()),
            moments,
            lines,
            subtitles: Vec::new(),
        });
    }
    Ok(ProjectHeroes {
        heroes: rank_heroes(&files, HEROES_MOST, None),
        files: media.len(),
        unmeasured,
        refused,
    })
}

/// The board's line before the agent picks: the call that shows the candidates.
pub(crate) const HEROES_NOT_PICKED: &str =
    "heroes not picked yet: look {mode:\"heroes\"} and pick 3 by eye.";

/// Where a file plays in the edit: file seconds `from` to `to`, and the scene second of a file
/// second.
struct FilePlay<'a> {
    src: &'a str,
    from: f64,
    to: f64,
    layer: &'a kino_schema::Layer,
    start: f64,
    offset: f64,
    slowed: bool,
}

impl FilePlay<'_> {
    fn at(&self, file: f64) -> Option<f64> {
        if self.slowed {
            kino_anim::playback::media_scene_time(self.layer, file)
        } else {
            Some(self.start + file - self.offset)
        }
    }
}

/// The video layers of the edit's longest scene and the file seconds each plays (`filePlays`).
fn file_plays(doc: &Document) -> Vec<FilePlay<'_>> {
    use kino_anim::playback::{is_remapped, media_playback_range, media_sound_time};
    let Some(scene) = crate::check_facts::video_scene(doc) else {
        return Vec::new();
    };
    scene
        .layers
        .iter()
        .filter(|l| {
            l.layer_type == LayerType::Video
                && !l.src.is_empty()
                && l.extra.get("enabled").and_then(Value::as_bool) != Some(false)
        })
        .filter_map(|layer| {
            let range = media_playback_range(layer, scene.duration)?;
            let slowed = is_remapped(layer);
            let ends = if slowed {
                (range.offset, media_sound_time(layer, range.end))
            } else {
                (range.offset, range.offset + range.duration)
            };
            Some(FilePlay {
                src: &layer.src,
                from: ends.0.min(ends.1),
                to: ends.0.max(ends.1),
                layer,
                start: range.start,
                offset: range.offset,
                slowed,
            })
        })
        .collect()
}

/// Where the first `count` heroes are in the edit, in scene seconds (`heroPlaces`).
fn hero_places(heroes: &[Hero], plays: &[FilePlay], count: usize) -> Vec<(Hero, Option<f64>)> {
    heroes
        .iter()
        .take(count)
        .map(|hero| {
            let play = plays
                .iter()
                .find(|p| p.src == hero.src && hero.t >= p.from - 0.05 && hero.t <= p.to + 0.05);
            (hero.clone(), play.and_then(|p| p.at(hero.t)).map(r2))
        })
        .collect()
}

/// The board's heroes line: each pick and where it is in the edit (`heroPlacesLine`). With `song`
/// (its saved music map) each place names its song section and the advice names the drop and the
/// section starts.
fn hero_places_line(
    places: &[(Hero, Option<f64>)],
    song: Option<&crate::music_maps::SongPlaces>,
) -> Option<String> {
    if places.is_empty() {
        return None;
    }
    let parts: Vec<String> = places
        .iter()
        .enumerate()
        .map(|(i, (hero, at))| {
            format!(
                "{} {} {} s {}",
                i + 1,
                hero.name,
                fixed1(hero.t),
                match at {
                    Some(at) => format!(
                        "at {} s{}",
                        fixed1(*at),
                        song.and_then(|song| song.section_of(*at))
                            .map(|kind| format!(" ({kind})"))
                            .unwrap_or_default()
                    ),
                    None => "not in the edit".into(),
                }
            )
        })
        .collect();
    let pivots = match song.filter(|song| !song.starts.is_empty()) {
        Some(song) => {
            let drop = song
                .starts
                .iter()
                .find(|(kind, _)| kind == "drop")
                .map(|(_, at)| format!("drop at {} s; ", fixed1(*at)))
                .unwrap_or_default();
            let starts: Vec<String> = song
                .starts
                .iter()
                .take(6)
                .map(|(kind, at)| format!("{kind} {}", fixed1(*at)))
                .collect();
            format!(
                "the hook, the turn and the payoff (song: {drop}sections start {} s)",
                starts.join(", ")
            )
        }
        None => "the hook, the turn and the payoff".to_string(),
    };
    let advice = if places.iter().any(|(_, at)| at.is_none()) {
        format!(" Put them on {pivots}.")
    } else {
        String::new()
    };
    Some(format!("heroes picked: {}.{advice}", parts.join(" · ")))
}

/// The heroes lines of look source and the board (kept moments only, never a measure). `places`
/// (the board): where the agent's picks are in the edit, nothing before they are ranked; else
/// the top 5 candidates (`heroesLines`).
pub(crate) async fn heroes_lines(
    svc: &AgentService,
    doc: &Document,
    state: &AgentState,
    records: &[MediaRecord],
    places: bool,
) -> Vec<String> {
    let Ok(found) = Box::pin(project_heroes(svc, doc, state, records, false)).await else {
        return Vec::new();
    };
    if found.files == 0 {
        return Vec::new();
    }
    let picks: Vec<Hero> = state
        .extra
        .get("heroPicks")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|p| {
                    Some(Hero {
                        src: p["src"].as_str()?.to_string(),
                        name: p["name"].as_str().unwrap_or_default().to_string(),
                        t: p["t"].as_f64()?,
                        luma: None,
                        score: 0,
                        reason: String::new(),
                        signals: serde_json::Map::new(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if places {
        if picks.is_empty() {
            return if found.heroes.is_empty() {
                Vec::new()
            } else {
                vec![HEROES_NOT_PICKED.to_string()]
            };
        }
        let places = hero_places(&picks, &file_plays(doc), HEROES_PLACED);
        // The song's sections under the edit, from its saved music map (no decode).
        let song = crate::check_facts::video_scene(doc).and_then(|scene| {
            let maps = crate::music_maps::music_maps_for(svc, scene);
            crate::music_maps::song_places(crate::music_maps::song_pieces(scene, &maps), &maps)
        });
        return hero_places_line(&places, song.as_ref())
            .into_iter()
            .collect();
    }
    let ProjectHeroes {
        heroes,
        files,
        unmeasured,
        ..
    } = found;
    let s = |n: usize| if n == 1 { "" } else { "s" };
    if heroes.is_empty() {
        return vec![format!(
            "hero candidates: not ranked yet ({files} clip{} not measured): look {{mode:\"heroes\"}} measures them once and shows the candidates.",
            s(files)
        )];
    }
    let picked = if picks.is_empty() {
        "pick 3 by eye: look {mode:\"heroes\"}".to_string()
    } else {
        format!(
            "picked: {}",
            picks
                .iter()
                .map(|p| format!("{} {} s", p.name, fixed1(p.t)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let mut lines = vec![format!(
        "hero candidates (measured rank, file s; {} ranked{}; {picked}):",
        heroes.len(),
        if unmeasured > 0 {
            format!(", {unmeasured} clip{} not measured", s(unmeasured))
        } else {
            String::new()
        }
    )];
    lines.extend(
        heroes
            .iter()
            .take(5)
            .enumerate()
            .map(|(i, h)| format!("  {}", hero_line(h, i))),
    );
    lines
}

/// The strips of the first heroes: 3 frames each, 0.3 s apart, cut to 16:9 from the middle.
fn hero_strips(
    media: &StageMedia,
    records: &[(Hero, (f64, f64, f64))],
) -> Result<Option<kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer>, AgentError> {
    let mut tiles = Vec::new();
    for (index, (hero, (width, height, duration))) in records.iter().enumerate() {
        let mut layer = kino_schema::create_layer(LayerType::Video);
        (layer.x, layer.y, layer.width, layer.height) = (0.0, 0.0, *width, *height);
        layer.src = hero.src.clone();
        layer.name = "source".to_string();
        layer.volume = 0.0;
        layer.media_source_duration = *duration;
        let mut doc = kino_schema::create_document();
        let scene = &mut doc.scenes[0];
        (scene.width, scene.height, scene.duration) = (*width, *height, *duration);
        scene.layers = vec![layer];
        let last = (duration - 1.0 / 30.0).max(0.0);
        let times: Vec<f64> = [hero.t - 0.3, hero.t, hero.t + 0.3]
            .iter()
            .map(|t| r2(t.clamp(0.0, last)))
            .collect();
        // Big enough that the middle 16:9 fills a 256x144 tile.
        let wide = width / height > 16.0 / 9.0;
        let scale = if wide {
            f64::from(TILE.1) / height
        } else {
            f64::from(TILE.0) / width
        };
        let edge = (width.max(*height) * scale).round().clamp(64.0, 1024.0) as u32;
        let scene = doc.scenes[0].clone();
        let (frames, w, h) = crate::look::render_times(media, &doc, &scene, &times, edge, false)?;
        let (w, h) = (f64::from(w), f64::from(h));
        let crop = if w / h > 16.0 / 9.0 {
            let cw = h * 16.0 / 9.0;
            CropRect {
                x: ((w - cw) / 2.0).round() as u32,
                y: 0,
                width: cw.round() as u32,
                height: h as u32,
            }
        } else {
            let ch = w * 9.0 / 16.0;
            CropRect {
                x: 0,
                y: ((h - ch) / 2.0).round() as u32,
                width: w as u32,
                height: ch.round() as u32,
            }
        };
        for (at, frame) in frames.into_iter().enumerate() {
            let label = if at == 1 {
                format!("{} {} {}s", index + 1, hero.name, times[1])
            } else {
                format!("{}s", times[at])
            };
            tiles.push(LookTile {
                frame,
                label,
                crop: Some(crop),
            });
        }
    }
    if tiles.is_empty() {
        return Ok(None);
    }
    Ok(Some(compose_sheet(&tiles, 6, TILE.0, TILE.1)?))
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// look {mode:"heroes"}: the project's best moments, ranked, measuring each clip not measured
/// yet once; strips of the top HERO_STRIPS. pick:[n, n, n] saves the agent's picks for the board.
pub(crate) async fn look_heroes(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    state: &AgentState,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let started = Instant::now();
    let records = svc.media().read_all_records()?;
    let ProjectHeroes {
        heroes,
        files,
        unmeasured,
        refused,
    } = Box::pin(project_heroes(svc, doc, state, &records, true)).await?;
    if files == 0 {
        return Err(AgentError::NotFound(
            "No video clips in this project yet: project {action:\"import\", file} brings one in."
                .into(),
        ));
    }
    let why = if refused.is_empty() {
        String::new()
    } else {
        format!(" ({})", refused.join("; "))
    };
    if heroes.is_empty() {
        return Err(AgentError::Internal(format!(
            "None of the {files} clips could be measured, so no moments are ranked.{why}"
        )));
    }
    if let Some(pick) = input.get("pick").filter(|p| !p.is_null()) {
        let raw: Vec<&Value> = match pick.as_array() {
            Some(list) => list.iter().collect(),
            None => vec![pick],
        };
        let numbers: Vec<Option<usize>> = raw
            .iter()
            .map(|v| {
                v.as_u64()
                    .map(|n| n as usize)
                    .filter(|n| *n >= 1 && *n <= heroes.len())
            })
            .collect();
        let distinct: HashSet<&Option<usize>> = numbers.iter().collect();
        if numbers.is_empty()
            || numbers.len() > HEROES_PLACED
            || numbers.iter().any(Option::is_none)
            || distinct.len() != numbers.len()
        {
            return Err(AgentError::InvalidInput(format!(
                "pick is 1 to {HEROES_PLACED} different candidate numbers from 1 to {}, strongest first: look {{mode:\"heroes\", pick:[4, 9, 2]}}.",
                heroes.len()
            )));
        }
        let picks: Vec<Value> = numbers
            .iter()
            .flatten()
            .map(|n| {
                let hero = &heroes[n - 1];
                json!({ "src": hero.src, "name": hero.name, "t": hero.t })
            })
            .collect();
        let saved = json!(picks);
        svc.agent_state()
            .update(project_id, move |draft| {
                draft.extra.insert("heroPicks".into(), saved);
            })
            .await?;
        let said: Vec<String> = numbers
            .iter()
            .flatten()
            .enumerate()
            .map(|(index, n)| {
                let hero = &heroes[n - 1];
                format!("{} {} {} s", index + 1, hero.name, fixed1(hero.t))
            })
            .collect();
        let text = format!(
            "heroes picked (saved; the board says where they are): {}. Put them on the hook, the turn and the payoff.",
            said.join(" · ")
        );
        return Ok(ToolResponse::ok(
            json!({ "mode": "heroes", "rev": rev, "picks": picks }),
            text,
        ));
    }
    let shown: Vec<(Hero, (f64, f64, f64))> = heroes
        .iter()
        .take(HERO_STRIPS)
        .filter_map(|hero| {
            let record = records
                .iter()
                .find(|r| r.src.as_deref() == Some(&hero.src))?;
            let size = (
                number(record, "width")?,
                number(record, "height")?,
                number(record, "duration")?,
            );
            // No 4K decoding: a clip over 1080p kept from an older measure gets no strip.
            (size.0 > 0.0
                && size.1 > 0.0
                && size.2 > 0.0
                && !crate::footage_measure::over_1080p(size.0, size.1))
            .then(|| (hero.clone(), size))
        })
        .collect();
    let media = StageMedia::new(svc.media());
    let count = shown.len();
    let image = tokio::task::spawn_blocking(move || {
        let image = hero_strips(&media, &shown)?;
        let missing = media.problems();
        Ok::<_, AgentError>((image, missing))
    })
    .await
    .map_err(|e| AgentError::Internal(format!("heroes worker failed: {e}")))??;
    let seconds = js_round(started.elapsed().as_millis() as f64 / 100.0) / 10.0;
    let measured = files - unmeasured;
    let mut lines = vec![format!(
        "heroes: {} candidates from {} (file s), by measured rank (each % is its rank among all moments); a rank is not a pick. Strips: the first {count}, 3 frames 0.3 s apart ({seconds} s{}).",
        heroes.len(),
        plural(measured, "clip"),
        if unmeasured > 0 {
            format!(
                "; {} could not be measured{why}",
                plural(unmeasured, "clip")
            )
        } else {
            String::new()
        }
    )];
    lines.extend(heroes.iter().enumerate().map(|(i, h)| hero_line(h, i)));
    lines.push(format!(
        "Pick the {HEROES_PLACED} strongest by what the frames show (a landing, an impact, a reveal), not by rank, and save them: look {{mode:\"heroes\", pick:[<n>, <n>, <n>]}}. The board says where they are."
    ));
    let (image, missing) = image;
    if !missing.is_empty() {
        lines.push(format!("Not drawn: {}.", missing.join("; ")));
    }
    let listed: Vec<Value> = heroes
        .iter()
        .map(|h| json!({ "src": h.src, "name": h.name, "t": h.t, "score": h.score, "reason": h.reason }))
        .collect();
    let mut data = json!({ "mode": "heroes", "rev": rev, "heroes": listed });
    if let Some(image) = image {
        let path =
            crate::look::cache_picture(&svc.config().data_dir, project_id, "heroes", rev, &image)?;
        data["path"] = json!(path);
        data["width"] = json!(image.width);
        data["height"] = json!(image.height);
    }
    Ok(ToolResponse::ok(data, lines.join("\n"))
        .with_next("look {mode:\"heroes\", pick:[<n>, <n>, <n>]}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same made-up clip the original's fileMoments and rankHeroes were run on (node, then
    /// the script deleted): the same moments, scores and reasons.
    #[test]
    fn heroes_rank_as_the_original_does() {
        let samples: Vec<Value> = (0..32)
            .map(|i| {
                let t = i as f64 / 4.0;
                let motion = if (12..=14).contains(&i) { 0.9 } else { 0.05 };
                let mut s = json!({ "t": t, "luma": if i == 20 { 0.8 } else { 0.4 },
                    "change": if i == 13 { 0.2 } else { 0.01 }, "motion": motion, "camera": motion / 4.0 });
                if i % 2 == 0 {
                    s["faces"] = if i >= 24 { json!([[0.1, 0.1, 0.3, 0.3]]) } else { json!([]) };
                }
                s
            })
            .collect();
        let measured = json!({ "duration": 8.0, "samples": samples,
            "events": [{ "t": 3.25, "kind": "impact", "confidence": 0.8 }, { "t": 5.0, "kind": "light", "confidence": 0.6 }] });
        let curve: Vec<f64> = (0..16)
            .map(|i| if i == 6 { -10.0 } else { -25.0 })
            .collect();
        let moments = file_moments(&measured, Some(&curve), None);
        let other = json!({ "duration": 4.0, "samples": (0..16).map(|i| json!({ "t": i as f64 / 4.0, "luma": 0.3,
            "change": if i == 8 { 0.1 } else { 0.0 }, "motion": null })).collect::<Vec<_>>(), "events": [] });
        let files = [
            HeroFile {
                src: "/api/media/a.mp4".into(),
                name: "a.mp4".into(),
                moments: moments.clone(),
                lines: vec![(7.0, "here we go".into())],
                subtitles: Vec::new(),
            },
            HeroFile {
                src: "/api/media/b.mp4".into(),
                name: "b.mp4".into(),
                moments: file_moments(&other, None, None),
                lines: Vec::new(),
                subtitles: vec![(1.9, 2.3)],
            },
        ];
        let heroes = rank_heroes(&files, HEROES_MOST, None);
        let lines: Vec<String> = heroes
            .iter()
            .enumerate()
            .map(|(i, h)| hero_line(h, i))
            .collect();
        let times: Vec<f64> = moments.iter().map(|m| m.t).collect();
        assert_eq!(times, EXPECTED_TIMES.to_vec(), "{moments:#?}");
        assert_eq!(lines, EXPECTED_LINES.to_vec());
    }

    const EXPECTED_TIMES: [f64; 2] = [3.0, 5.5];
    const EXPECTED_LINES: [&str; 4] = [
        "1 a.mp4 3.0 s · 58 · impact 0.8 (top 1%) · motion 0.9 fw/s (top 1%) · frame change 0.2 (top 1%)",
        "2 a.mp4 5.5 s · 44 · motion 0.03 fw/s (top 25%) · subject enters (9% of frame) (top 1%) · light change 0.6 (top 1%)",
        "3 a.mp4 7.0 s · 29 · says \"here we go\" (top 1%)",
        "4 b.mp4 2.0 s · 10 · frame change 0.1 (top 25%) · a subtitle is burned in here",
    ];

    /// The original's footage-events test: the places alone, then with the song's saved map each
    /// place names its section and the advice the drop and the section starts.
    #[test]
    fn heroes_line_names_the_song_sections_as_the_original_does() {
        use crate::music_maps::tests::test_map;
        use crate::music_maps::{SongPiece, song_places};
        let hero = |src: &str, name: &str, t: f64| Hero {
            src: src.into(),
            name: name.into(),
            t,
            luma: None,
            score: 0,
            reason: String::new(),
            signals: serde_json::Map::new(),
        };
        let places = vec![
            (hero("a", "F1.2", 4.0), Some(11.0)),
            (hero("b", "F3.1", 1.5), None),
            (hero("a", "F1.2", 9.0), None),
        ];
        assert_eq!(
            hero_places_line(&places, None).as_deref(),
            Some(
                "heroes picked: 1 F1.2 4.0 s at 11.0 s · 2 F3.1 1.5 s not in the edit · 3 F1.2 9.0 s not in the edit. Put them on the hook, the turn and the payoff."
            )
        );
        let maps = std::collections::HashMap::from([(
            "song".to_string(),
            test_map(&[
                ("intro", 0.0, 12.0),
                ("build", 12.0, 20.0),
                ("drop", 20.0, 40.0),
            ]),
        )]);
        let piece = SongPiece {
            src: "song".into(),
            start: 0.0,
            end: 30.0,
            from: 10.0,
            to: 40.0,
        };
        let song = song_places(vec![piece], &maps);
        assert_eq!(
            hero_places_line(&places, song.as_ref()).as_deref(),
            Some(
                "heroes picked: 1 F1.2 4.0 s at 11.0 s (drop) · 2 F3.1 1.5 s not in the edit · 3 F1.2 9.0 s not in the edit. Put them on the hook, the turn and the payoff (song: drop at 10.0 s; sections start intro 0.0, build 2.0, drop 10.0 s)."
            )
        );
    }

    #[tokio::test]
    async fn clips_with_kept_moments_still_get_their_burned_text() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-heroes-text-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("service");
        let id = "44444444-0000-4000-8000-000000000001.mp4";
        let src = format!("/api/media/{id}");
        let file = svc.media().media_path(id);
        std::fs::create_dir_all(file.parent().expect("media folder")).expect("media folder");
        // Dummy bytes: a decode would fail, so the text can only come from the kept measure.
        std::fs::write(&file, b"not-a-real-mp4").expect("clip");
        let record = json!({ "id": id, "src": src, "mime": "video/mp4", "duration": 4, "width": 1920, "height": 1080 });
        std::fs::write(
            file.with_file_name(format!("{id}.json")),
            record.to_string(),
        )
        .expect("record");
        let said = json!({ "box": [0.35, 0.85, 0.3, 0.06], "s": "Watch this part" });
        let measure = json!({ "version": 2, "duration": 4, "vision": { "text": true }, "samples": [
            { "t": 0.5, "text": [said] }, { "t": 1.0, "text": [said] }, { "t": 1.5, "text": [] },
        ] });
        crate::audio_measure::keep(&file, ".footage-v2", &measure);
        keep_moments(&file, &[Moment::default()]);
        let mut layer = kino_schema::create_layer(LayerType::Video);
        layer.src = src;
        let mut doc = kino_schema::create_document();
        doc.scenes[0].layers = vec![layer];

        // The board and look source (no measure) write nothing; look heroes saves the text.
        for measure in [false, true] {
            let records = svc.media().read_all_records().expect("records");
            let state = AgentState::default();
            let found = Box::pin(project_heroes(&svc, &doc, &state, &records, measure)).await;
            assert_eq!(found.expect("heroes").heroes.len(), 1);
            let saved = svc.media().read_record(id).expect("read").expect("record");
            let words = saved.extra.get("burnedText");
            let words = words.map(|burned| &burned["subtitles"][0]["words"]);
            assert_eq!(words, measure.then_some(&json!("Watch this part")));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn seconds_round_as_to_fixed_does() {
        assert_eq!(fixed1(1.25), "1.3");
        assert_eq!(fixed1(0.75), "0.8");
        assert_eq!(fixed1(4.2), "4.2");
        assert_eq!(fixed1(0.0), "0.0");
    }
}
