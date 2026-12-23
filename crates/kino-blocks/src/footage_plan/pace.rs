//! Music-led pacing: shot lengths planned as runs, accents on the
//! downbeats, seam-locked song sections, and an optional burst over an onset-dense passage.

use super::input::num;
use super::json::J;
use super::{jmax, jmin, max_of, min_of, order, round, whole};
use serde_json::Value;

/// A pace: beats a shot, the longest hero hold, and its line.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    pub beats: f64,
    pub hero: f64,
    pub line: &'static str,
}

pub(crate) const PROMO: Pace = Pace {
    beats: 2.0,
    hero: 5.5,
    line: "promo pace: about 2 beats a shot, one hero hold up to 5.5 s",
};
pub(crate) const VELOCITY: Pace = Pace {
    beats: 1.0,
    hero: 5.5,
    line: "velocity pace: 1 beat a shot",
};

/// `PACES[name]`.
/// `PACE_NAMES`: the paces compose {footage} takes.
pub const PACE_NAMES: [&str; 2] = ["promo", "velocity"];

pub(crate) fn pace_named(name: &str) -> Option<Pace> {
    match name {
        "promo" => Some(PROMO),
        "velocity" => Some(VELOCITY),
        _ => None,
    }
}

pub(crate) const FREE_BEAT: f64 = 0.6;
const DEFAULT_BEATS_PER_BAR: i64 = 4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Phrase {
    pub from: i64,
    pub to: i64,
    pub beats: f64,
}

/// Inputs for the 2-bar phrase-varying rhythm arc solver.
#[derive(Debug, Clone, Default)]
pub struct RhythmArcInput<'a> {
    pub pace: &'a str,
    pub total_beats: i64,
    pub beats_per_bar: i64,
    pub beat_times: &'a [f64],
    pub onsets: &'a [f64],
    pub sections: &'a [Section],
    pub seed: u32,
}

fn arc_hash(mut x: u32) -> u32 {
    x = (x ^ 0x9e37_79b9).wrapping_mul(0x85eb_ca6b);
    x = (x ^ (x >> 15)).wrapping_mul(0xc2b2_ae35);
    x ^ (x >> 13)
}

/// Solve a deterministic 2-bar phrase-varying rhythm arc over `total_beats`.
///
/// Reads `song_shape` sections, local onset density, and seeded motifs so that no two consecutive
/// 2-bar phrases share the same inter-cut beat spacing.
pub(crate) fn solve_rhythm_arc(input: &RhythmArcInput<'_>) -> Vec<Phrase> {
    let Some(base) = pace_named(input.pace).map(|p| p.beats) else {
        return Vec::new();
    };
    let count = input.total_beats;
    if count <= 0 {
        return Vec::new();
    }
    let bpb = if input.beats_per_bar > 0 {
        input.beats_per_bar
    } else {
        DEFAULT_BEATS_PER_BAR
    };
    let two_bars = (bpb * 2).max(2);
    // Split short passages into two distinct phrases when possible so even brief edits vary.
    let step = if count > two_bars {
        two_bars
    } else if count >= 4 {
        count / 2
    } else {
        count
    };

    // Allowed inter-cut beat spacings ordered from fastest to widest.
    // Velocity favors tighter upper bounds; promo breathes wider across 1 to 4 beats.
    let pool: &[f64] = if base <= 1.0 {
        &[1.0, 2.0, 3.0]
    } else {
        &[1.0, 2.0, 3.0, 4.0]
    };

    // Seeded tension/release motifs (indexes into `pool`) so adjacent phrases always contrast.
    const MOTIFS: [[usize; 4]; 4] = [[2, 0, 3, 1], [3, 1, 2, 0], [1, 3, 0, 2], [2, 1, 3, 0]];
    let motif = &MOTIFS[(arc_hash(input.seed) as usize) % MOTIFS.len()];

    // Median onset density per phrase window when beat_times & onsets are present.
    let window_density = |from_b: i64, to_b: i64| -> Option<f64> {
        if input.onsets.is_empty() || input.beat_times.is_empty() {
            return None;
        }
        let fi = from_b.max(0) as usize;
        let ti = (to_b.max(from_b + 1) as usize).min(input.beat_times.len().saturating_sub(1));
        if fi >= input.beat_times.len() || ti <= fi {
            return None;
        }
        let t0 = input.beat_times[fi];
        let t1 = input.beat_times[ti];
        if !(t1 > t0) {
            return None;
        }
        let hits = input
            .onsets
            .iter()
            .filter(|&&o| o >= t0 - 0.02 && o < t1 - 0.02)
            .count();
        Some(hits as f64 / (ti - fi) as f64)
    };

    let mut windows: Vec<(i64, i64)> = Vec::new();
    let mut cur = 0i64;
    while cur < count {
        let end = (cur + step).min(count);
        windows.push((cur, end));
        cur = end;
    }

    let densities: Vec<f64> = windows
        .iter()
        .filter_map(|&(f, t)| window_density(f, t))
        .collect();
    let median_density = if densities.is_empty() {
        None
    } else {
        let mut sorted = densities;
        sorted.sort_by(|a, b| order(a - b));
        Some(sorted[sorted.len() / 2])
    };

    let mut phrases: Vec<Phrase> = Vec::with_capacity(windows.len());
    let mut prev_beats: Option<f64> = None;

    for (idx, &(from, to)) in windows.iter().enumerate() {
        let section = if !input.sections.is_empty() && !input.beat_times.is_empty() {
            let mid_b = (((from + to) / 2).max(0) as usize).min(input.beat_times.len() - 1);
            let t_mid = input.beat_times[mid_b];
            input
                .sections
                .iter()
                .find(|s| t_mid >= s.from - 1e-6 && t_mid < s.to - 1e-6)
        } else {
            None
        };

        let is_final = idx + 1 == windows.len() && windows.len() >= 3;
        let energy = section.map_or(0.5, |s| s.energy);
        let smooth = section.is_some_and(|s| s.smooth);
        let dense_ratio = match (window_density(from, to), median_density) {
            (Some(d), Some(med)) if med > 1e-6 => d / med,
            _ => 1.0,
        };

        let preferred: f64 = if is_final {
            1.0
        } else if smooth || energy < 1.0 / 3.0 {
            let wide = pool[pool.len() - 1];
            let next_wide = pool[pool.len().saturating_sub(2)];
            if idx % 2 == 0 { wide } else { next_wide }
        } else if energy >= 2.0 / 3.0 || dense_ratio >= 1.35 {
            if idx % 2 == 0 { 1.0 } else { 2.0 }
        } else {
            let pick = motif[(idx + (arc_hash(input.seed.wrapping_add(idx as u32)) as usize % 2))
                % motif.len()];
            pool[pick % pool.len()]
        };

        // Never repeat the immediately preceding 2-bar phrase's inter-cut spacing.
        let beats = if prev_beats == Some(preferred) {
            let candidates: Vec<f64> = pool
                .iter()
                .copied()
                .filter(|&v| prev_beats != Some(v))
                .collect();
            let h = arc_hash(input.seed.wrapping_mul(31).wrapping_add(idx as u32)) as usize;
            // Pick the closest different spacing biased toward the section energy, alternating deterministically.
            if smooth || energy < 1.0 / 3.0 {
                candidates
                    .into_iter()
                    .max_by(|a, b| order(*a - *b))
                    .unwrap_or(preferred)
            } else if energy >= 2.0 / 3.0 || dense_ratio >= 1.35 {
                candidates
                    .into_iter()
                    .min_by(|a, b| order(*a - *b))
                    .unwrap_or(preferred)
            } else {
                candidates[h % candidates.len()]
            }
        } else {
            preferred
        };

        phrases.push(Phrase { from, to, beats });
        prev_beats = Some(beats);
    }

    phrases
}

/// `phrasePlan(pace, count)`: deterministic 2-bar phrase-varying rhythm arc.
pub(crate) fn phrase_plan(pace: &str, count: i64) -> Vec<Phrase> {
    let seed = if pace == "velocity" { 2 } else { 1 };
    solve_rhythm_arc(&RhythmArcInput {
        pace,
        total_beats: count,
        beats_per_bar: DEFAULT_BEATS_PER_BAR,
        beat_times: &[],
        onsets: &[],
        sections: &[],
        seed,
    })
}

/// `rateAt(phrases, at)`: {beats, until}.
pub(crate) fn rate_at(phrases: &[Phrase], at: i64) -> Option<(f64, i64)> {
    phrases
        .iter()
        .find(|p| at >= p.from && at < p.to)
        .or(phrases.last())
        .map(|p| (p.beats, p.to))
}

/// `runsOf(lengths, beat)`: [{beats, count}].
pub(crate) fn runs_of(lengths: &[f64], beat: f64) -> Vec<(Option<f64>, usize)> {
    let mut runs: Vec<(Option<f64>, usize)> = Vec::new();
    for length in lengths {
        let beats = whole(length / beat);
        let full = (length - beats * beat).abs() < 0.002 && beats > 0.0;
        match runs.last_mut() {
            Some(last) if full && last.0 == Some(beats) => last.1 += 1,
            _ => runs.push((if full { Some(beats) } else { None }, 1)),
        }
    }
    runs
}

pub(crate) fn runs_json(runs: &[(Option<f64>, usize)]) -> J {
    J::Arr(
        runs.iter()
            .map(|(beats, count)| J::obj([("beats", J::from(*beats)), ("count", J::from(*count))]))
            .collect(),
    )
}

const ENERGY_SPREAD: f64 = 12.0;
const REST_MOST: f64 = 4.0;

/// `sectionBeats(energy)`.
pub(crate) fn section_beats(energy: f64) -> [f64; 2] {
    if energy >= 2.0 / 3.0 {
        [1.0, 2.0]
    } else if energy >= 1.0 / 3.0 {
        [2.0, 4.0]
    } else {
        [4.0, 8.0]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Seam {
    pub at: f64,
    pub kind: String,
    pub weight: Option<f64>,
}

impl Seam {
    pub fn to_json(&self) -> J {
        let mut out = J::obj([
            ("at", J::Num(self.at)),
            ("kind", J::from(self.kind.as_str())),
        ]);
        if let Some(weight) = self.weight {
            out.set("weight", J::Num(weight));
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rest {
    pub from: f64,
    pub to: f64,
}

impl Rest {
    pub fn to_json(&self) -> J {
        J::obj([("from", J::Num(self.from)), ("to", J::Num(self.to))])
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub from: f64,
    pub to: f64,
    pub kind: String,
    pub energy: f64,
    pub smooth: bool,
    pub beats: [f64; 2],
    /// False when the song starts part way into the section.
    pub starts: bool,
}

impl Section {
    pub fn to_json(&self) -> J {
        let mut out = J::obj([
            ("from", J::Num(self.from)),
            ("to", J::Num(self.to)),
            ("kind", J::from(self.kind.as_str())),
            ("energy", J::Num(self.energy)),
            ("smooth", J::Bool(self.smooth)),
            (
                "beats",
                J::Arr(vec![J::Num(self.beats[0]), J::Num(self.beats[1])]),
            ),
        ]);
        if !self.starts {
            out.set("starts", J::Bool(false));
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    pub seams: Vec<Seam>,
    pub rests: Vec<Rest>,
    pub sections: Vec<Section>,
}

fn marks_of(shape: &Value, key: &str) -> Vec<(f64, String, Option<f64>)> {
    let mut list: Vec<(f64, String, Option<f64>)> = shape
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let at = num(entry, "at").filter(|a| a.is_finite())?;
            let kind = entry.get("kind")?.as_str()?.to_string();
            Some((at, kind, num(entry, "weight").filter(|w| w.is_finite())))
        })
        .collect();
    list.sort_by(|a, b| order(a.0 - b.0));
    list
}

/// One stretch of the song file the edit plays: file seconds
/// `from..to`, `full` the file second its fade in reaches full volume, and `at` the edit second
/// of a file second inside it.
pub struct PlayWindow<'a> {
    pub from: f64,
    pub to: f64,
    pub full: f64,
    pub at: Box<dyn Fn(f64) -> f64 + 'a>,
}

/// `songSections(shape, {offset, curve, to, scale})` (no `plays`: the song plays straight).
pub(crate) fn song_sections(
    shape: &Value,
    offset: f64,
    curve: &[f64],
    to: f64,
    scale: f64,
) -> Option<Song> {
    let straight = PlayWindow {
        from: 0.0,
        to: f64::INFINITY,
        full: 0.0,
        at: Box::new(move |time| time - offset),
    };
    song_sections_played(shape, &[straight], curve, to, scale)
}

/// `songSections(shape, {plays, curve, to, scale})`: each seam and section read through every
/// piece that plays it (`windows`), a part no piece plays left out.
pub fn song_sections_played(
    shape: &Value,
    windows: &[PlayWindow<'_>],
    curve: &[f64],
    to: f64,
    scale: f64,
) -> Option<Song> {
    let parts = marks_of(shape, "sections");
    let marks = marks_of(shape, "seams");
    if parts.is_empty() && marks.is_empty() {
        return None;
    }
    let heard = |time: f64| -> Vec<f64> {
        windows
            .iter()
            .filter(|w| time >= w.from - 1e-6 && time < w.to - 1e-6)
            .map(|w| round((w.at)(jmax(time, w.full))))
            .collect()
    };
    let mut spans: Vec<(f64, String)> = Vec::new();
    if parts.first().map_or(f64::INFINITY, |p| p.0) > 0.0 {
        spans.push((0.0, "open".into()));
    }
    spans.extend(parts.iter().map(|(a, k, _)| (*a, k.clone())));
    let loudness: Vec<Option<f64>> = spans
        .iter()
        .enumerate()
        .map(|(index, (start, _))| {
            let end = spans
                .get(index + 1)
                .map_or(curve.len() as f64 / 2.0, |s| s.0);
            let lo = (start * 2.0).floor();
            let hi = jmax(lo + 1.0, (end * 2.0).ceil());
            let lo_i = (lo.max(0.0) as usize).min(curve.len());
            let hi_i = (hi.max(0.0) as usize).min(curve.len());
            let values = if hi_i > lo_i {
                &curve[lo_i..hi_i]
            } else {
                &[][..]
            };
            if values.is_empty() {
                None
            } else {
                Some(values.iter().fold(0.0, |s, v| s + v) / values.len() as f64)
            }
        })
        .collect();
    let known: Vec<f64> = loudness
        .iter()
        .flatten()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    let (low, high) = (min_of(known.iter().copied()), max_of(known.iter().copied()));
    let middle = (low + high) / 2.0;
    let spread = jmax(high - low, ENERGY_SPREAD);
    let mut sections: Vec<Section> = windows
        .iter()
        .flat_map(|w| {
            spans
                .iter()
                .enumerate()
                .filter_map(|(index, (start, kind))| {
                    let lo = jmax(*start, w.from);
                    let hi = jmin(spans.get(index + 1).map_or(f64::INFINITY, |s| s.0), w.to);
                    if !(hi > lo) {
                        return None;
                    }
                    let energy = match loudness[index].filter(|v| v.is_finite()) {
                        Some(loud) => whole((0.5 + (loud - middle) / spread) * 100.0) / 100.0,
                        None => 0.5,
                    };
                    let beats = section_beats(energy).map(|count| jmax(1.0, whole(count * scale)));
                    let from = jmax(0.0, round((w.at)(jmin(hi, jmax(lo, w.full)))));
                    let smooth = matches!(kind.as_str(), "intro" | "break" | "outro")
                        || (kind == "open" && energy < 1.0 / 3.0);
                    Some(Section {
                        from,
                        to: jmin(to, round((w.at)(hi))),
                        kind: kind.clone(),
                        energy,
                        smooth,
                        beats,
                        starts: *start >= w.from - 1e-6,
                    })
                })
                .collect::<Vec<_>>()
        })
        .filter(|part| part.to > part.from)
        .collect();
    sections.sort_by(|a, b| order(a.from - b.from));
    let mut rests: Vec<Rest> = Vec::new();
    for (index, (seam_at, kind, _)) in marks.iter().enumerate() {
        if kind != "dropout" {
            continue;
        }
        let back = marks[index + 1..]
            .iter()
            .find(|m| m.1 == "return")
            .map_or(f64::INFINITY, |m| m.0);
        let edge = parts
            .iter()
            .find(|p| p.0 > seam_at + 1e-6)
            .map_or(f64::INFINITY, |p| p.0);
        let end = jmin(back, edge);
        if end - seam_at > REST_MOST {
            continue;
        }
        for w in windows {
            let (lo, hi) = (jmax(*seam_at, w.from), jmin(end, w.to));
            if hi > lo {
                rests.push(Rest {
                    from: round((w.at)(lo)),
                    to: round((w.at)(hi)),
                });
            }
        }
    }
    let in_rest = |time: f64| {
        rests
            .iter()
            .any(|r| time > r.from + 1e-6 && time < r.to - 1e-6)
    };
    let seams_of = |list: &[&(f64, String, Option<f64>)]| -> Vec<Seam> {
        list.iter()
            .flat_map(|(time, kind, weight)| {
                heard(*time).into_iter().map(|a| Seam {
                    at: a,
                    kind: kind.clone(),
                    weight: *weight,
                })
            })
            .collect()
    };
    let mut seams = seams_of(&parts.iter().collect::<Vec<_>>());
    let locked: Vec<&(f64, String, Option<f64>)> = marks
        .iter()
        .filter(|m| matches!(m.1.as_str(), "return" | "vocal-in" | "switch"))
        .collect();
    seams.extend(seams_of(&locked).into_iter().filter(|s| !in_rest(s.at)));
    let mut seams: Vec<Seam> = seams
        .into_iter()
        .filter(|s| s.at > 0.0 && s.at < to)
        .collect();
    seams.sort_by(|a, b| order(a.at - b.at));
    if seams.is_empty() && !rests.iter().any(|r| r.to > 0.0 && r.from < to) {
        return None;
    }
    let rests = rests
        .into_iter()
        .filter(|r| r.to > 0.0 && r.from < to)
        .collect();
    Some(Song {
        seams,
        rests,
        sections,
    })
}

const DENSE_HITS: usize = 3;
const BURST_BEATS: [usize; 2] = [4, 8];
const BURST_RATIO: f64 = 1.75;
pub(crate) const BURST_SHOT: f64 = 0.1;

#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    pub from: f64,
    pub to: f64,
    pub cuts: Vec<f64>,
    pub density: f64,
}

impl Passage {
    pub fn to_json(&self) -> J {
        J::obj([
            ("from", J::Num(self.from)),
            ("to", J::Num(self.to)),
            ("cuts", J::from(self.cuts.clone())),
            ("density", J::Num(self.density)),
        ])
    }
}

/// `burstPassages(hits, beatTimes, song)`.
pub(crate) fn burst_passages(hits: &[f64], beat_times: &[f64], song: &Song) -> Vec<Passage> {
    if beat_times.len() < 2 || hits.is_empty() {
        return Vec::new();
    }
    let counts: Vec<usize> = beat_times[..beat_times.len() - 1]
        .iter()
        .enumerate()
        .map(|(index, at)| {
            hits.iter()
                .filter(|&&hit| hit >= at - 0.02 && hit < beat_times[index + 1] - 0.02)
                .count()
        })
        .collect();
    let mut sorted = counts.clone();
    sorted.sort_unstable();
    let typical = sorted[counts.len() / 2] as f64;
    let mut passages: Vec<Passage> = Vec::new();
    let mut index = 0;
    while index < counts.len() {
        if counts[index] < DENSE_HITS {
            index += 1;
            continue;
        }
        let mut last = index;
        while last + 1 < counts.len() && counts[last + 1] >= DENSE_HITS {
            last += 1;
        }
        let (from, to) = (beat_times[index], beat_times[last + 1]);
        let length = last - index + 1;
        let density = counts[index..=last].iter().sum::<usize>() as f64 / length as f64;
        let part = song
            .sections
            .iter()
            .find(|e| from >= e.from - 1e-6 && from < e.to - 1e-6);
        let fits = length >= BURST_BEATS[0]
            && length <= BURST_BEATS[1]
            && density >= BURST_RATIO * jmax(1.0, typical)
            && part.is_some_and(|p| !p.smooth && p.energy >= 1.0 / 3.0 && to <= p.to + 1e-6)
            && !song
                .seams
                .iter()
                .any(|s| s.at > from + 1e-6 && s.at < to - 1e-6)
            && !song
                .rests
                .iter()
                .any(|r| r.from < to - 1e-6 && r.to > from + 1e-6);
        if fits {
            let mut cuts: Vec<f64> = Vec::new();
            for &hit in hits {
                if hit < cuts.last().copied().unwrap_or(from) + BURST_SHOT - 1e-6
                    || hit > to - BURST_SHOT + 1e-6
                {
                    continue;
                }
                cuts.push(whole(hit * 1000.0) / 1000.0);
            }
            passages.push(Passage {
                from,
                to,
                cuts,
                density: whole(density * 100.0) / 100.0,
            });
        }
        index = last + 1;
    }
    passages.sort_by(|a, b| order(b.density - a.density));
    passages
}

/// `accentTimes(downbeats, {from, to, ending, quiet})`.
pub(crate) fn accent_times(
    downbeats: &[f64],
    from: f64,
    to: f64,
    ending: f64,
    quiet: &[(f64, f64)],
) -> Vec<f64> {
    let mut times = Vec::new();
    let mut bar = 0;
    for &at in downbeats {
        if at < from - 1e-6 || at >= to - 1e-6 {
            continue;
        }
        let early = at < ending - 1e-6;
        bar += 1;
        if early && bar % 2 == 0 {
            continue;
        }
        if quiet
            .iter()
            .any(|(start, end)| at > start - 0.05 && at < end + 0.05)
        {
            continue;
        }
        times.push(at);
    }
    times
}
