//! A song's shape from its sound: sections where the sound
//! changes or the low band (kick and bass) comes in or drops out, seams (dropouts, returns,
//! switches), and with a beat analysis the song's bars and a chroma per bar. fit_music reads the
//! result from the `.song` sidecar beside the media file.
//!
//! Pure DSP on mono samples; the caller decodes the file and keeps the result.

use serde_json::{Value, json};

use crate::beats::{
    BarLinesResult, BeatAnalysis, Onset, SongSection, bar_index_at, bar_lines, fft,
};
use crate::phrase_cut::last_chord;

/// Bump when the sections change.
pub const SONG_SHAPE_VERSION: u32 = 10;
/// The first version whose bars start on the right beat.
pub const BARS_SINCE: u32 = 9;

const BANDS: usize = 24;
const REST_DB: f64 = 15.0;
const REST_SECONDS: [f64; 2] = [0.1, 4.0];
const RETURN_DB: f64 = 12.0;
const SWITCH_MIN: f64 = 0.5;
const SAME_HIT: f64 = 0.05;
const STOP_DB: f64 = 15.0;
const STOP_SECONDS: [f64; 2] = [0.75, 4.0];
const FULL_DB: f64 = 6.0;
/// How far under the beat's own hit, and its bass, a drop marked too early is.
const WEAK_DB: f64 = 8.0;
const THIN_DB: f64 = 6.0;
/// How near that level the bass of a bar is once the beat is full.
const STAY_DB: f64 = 3.0;
/// The longest swell before a drop, in bars.
const SWELL_BARS: usize = 2;
const GROOVE_STOPS: usize = 4;
const OUT_DB: f64 = 12.0;
const OUT_LOUD: f64 = 0.75;
const HIT_SPAN: f64 = 0.035;
const HIT_WINDOW: f64 = 0.008;
const HIT_RISE_DB: f64 = 12.0;
const HIT_FLOOR: f64 = 0.003;
const SOUND_DB: f64 = 50.0;
const FADE_DB: f64 = 12.0;
const FADE_SECONDS: f64 = 4.0;
const CHROMA_HZ: [f64; 2] = [130.0, 2000.0];

/// Round to `places` decimals with halves rounded toward +infinity, normalizing `-0.0` to `0.0`.
fn jround(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    ((value * scale + 0.5).floor() / scale) + 0.0
}

fn mean(list: &[f64]) -> f64 {
    if list.is_empty() {
        0.0
    } else {
        list.iter().sum::<f64>() / list.len() as f64
    }
}

fn percentile(list: &[f64], share: f64) -> f64 {
    if list.is_empty() {
        return 0.0;
    }
    let mut sorted = list.to_vec();
    sorted.sort_by(f64::total_cmp);
    let at = (share * (sorted.len() - 1) as f64).floor().max(0.0) as usize;
    sorted[at.min(sorted.len() - 1)]
}

fn db_of(value: f64) -> f64 {
    10.0 * (value + 1e-12).log10()
}

fn weight_of(db: f64, full: f64) -> f64 {
    jround((db / full).clamp(0.0, 1.0), 2)
}

fn clamp100(value: f64) -> f64 {
    jround(value.clamp(0.0, 100.0), 0)
}

/// Clamped slice `list[from..to]` (empty when `from >= to`).
fn slice(list: &[f64], from: i64, to: i64) -> &[f64] {
    let n = list.len() as i64;
    let a = from.clamp(0, n) as usize;
    let b = to.clamp(0, n) as usize;
    if a >= b { &[] } else { &list[a..b] }
}

/// Short spectral frames of the song (`spectralFrames`).
#[derive(Debug, Clone)]
pub struct Frames {
    pub hop_seconds: f64,
    pub count: usize,
    pub low: Vec<f64>,
    pub voice: Vec<f64>,
    pub high: Vec<f64>,
    pub total: Vec<f64>,
    pub flux: Vec<f64>,
    bands: Vec<f64>,
}

/// Frames of about `frame` seconds, `overlap` of them over each moment: per frame the low
/// (20-150 Hz), voice (300-3400 Hz), high (2-8 kHz) and total energy, the onset strength of the
/// whole spectrum, and 24 log-spaced band energies.
pub fn spectral_frames(samples: &[f32], sample_rate: f64, frame: f64, overlap: usize) -> Frames {
    let size = 2usize.pow((sample_rate * frame).log2().round().max(1.0) as u32);
    let hop = size / overlap;
    let count = if samples.len() >= size {
        (samples.len() - size) / hop + 1
    } else {
        0
    };
    let bin_hz = sample_rate / size as f64;
    let top = (sample_rate / 2.0).min(11_000.0);
    let half = size / 2;
    let band_of: Vec<i32> = (0..half)
        .map(|k| {
            let hz = k as f64 * bin_hz;
            if k >= 1 && hz >= 30.0 && hz < top {
                (((hz / 30.0).ln() / (top / 30.0).ln()) * BANDS as f64)
                    .floor()
                    .min((BANDS - 1) as f64) as i32
            } else {
                -1
            }
        })
        .collect();
    let window: Vec<f64> = (0..size)
        .map(|i| 0.5 - 0.5 * ((2.0 * std::f64::consts::PI * i as f64) / (size - 1) as f64).cos())
        .collect();
    let mut frames = Frames {
        hop_seconds: hop as f64 / sample_rate,
        count,
        low: vec![0.0; count],
        voice: vec![0.0; count],
        high: vec![0.0; count],
        total: vec![0.0; count],
        flux: vec![0.0; count],
        bands: vec![0.0; count * BANDS],
    };
    let mut re = vec![0.0; size];
    let mut im = vec![0.0; size];
    let mut previous = vec![0.0f64; half];
    let mut current = vec![0.0f64; half];
    for f in 0..count {
        let offset = f * hop;
        for i in 0..size {
            re[i] = f64::from(samples[offset + i]) * window[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        let (mut low, mut voice, mut high, mut total, mut flux) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for k in 1..half {
            let power = re[k] * re[k] + im[k] * im[k];
            let hz = k as f64 * bin_hz;
            let magnitude = (1000.0 * power.sqrt()).ln_1p();
            current[k] = magnitude;
            let rise = magnitude - previous[k];
            if rise > 0.0 {
                flux += rise;
            }
            if (20.0..150.0).contains(&hz) {
                low += power;
            }
            if (300.0..3400.0).contains(&hz) {
                voice += power;
            }
            if (2000.0..8000.0).contains(&hz) {
                high += power;
            }
            total += power;
            if band_of[k] >= 0 {
                frames.bands[f * BANDS + band_of[k] as usize] += power;
            }
        }
        frames.low[f] = low;
        frames.voice[f] = voice;
        frames.high[f] = high;
        frames.total[f] = total;
        frames.flux[f] = flux;
        std::mem::swap(&mut previous, &mut current);
    }
    frames
}

fn per_second(series: &[f64], frames: &Frames, seconds: usize) -> Vec<f64> {
    let per = 1.0 / frames.hop_seconds;
    (0..seconds)
        .map(|s| {
            let a = (s as f64 * per).floor() as i64;
            let b = ((s + 1) as f64 * per).floor() as i64;
            mean(slice(series, a, b))
        })
        .collect()
}

/// Decibels to 0-100: 100 at the song's 95th percentile, 0 at `range` dB under it.
fn levels(energies: &[f64], range: f64) -> Vec<f64> {
    let db: Vec<f64> = energies.iter().map(|&v| db_of(v)).collect();
    let reference = percentile(&db, 0.95);
    db.iter()
        .map(|v| clamp100(((v - (reference - range)) / range) * 100.0))
        .collect()
}

/// Spectral novelty each second (0 to 1): Foote's checkerboard kernel along the diagonal of the
/// cosine self-similarity matrix of the per-second band spectra (`spectralNovelty`).
fn spectral_novelty(vectors: &[Vec<f64>], half: usize) -> Vec<f64> {
    let n = vectors.len();
    let width = vectors.first().map_or(0, Vec::len);
    let mut z: Vec<Vec<f64>> = vectors.to_vec();
    for b in 0..width {
        let column: Vec<f64> = z.iter().map(|v| v[b]).collect();
        let m = mean(&column);
        let sd = mean(&column.iter().map(|v| (v - m).powi(2)).collect::<Vec<_>>()).sqrt();
        let sd = if sd == 0.0 || !sd.is_finite() {
            1.0
        } else {
            sd
        };
        for vector in &mut z {
            vector[b] = (vector[b] - m) / sd;
        }
    }
    let norms: Vec<f64> = z
        .iter()
        .map(|v| {
            let norm = v.iter().map(|x| x * x).sum::<f64>().sqrt();
            if norm == 0.0 { 1.0 } else { norm }
        })
        .collect();
    let sim = |i: usize, j: usize| {
        let dot: f64 = (0..width).map(|b| z[i][b] * z[j][b]).sum();
        dot / (norms[i] * norms[j])
    };
    let mut novelty = vec![0.0; n];
    let sigma = half as f64 / 2.0;
    let h = half as i64;
    for (i, slot) in novelty
        .iter_mut()
        .enumerate()
        .take(n.saturating_sub(half))
        .skip(half)
    {
        let mut sum = 0.0;
        for a in -h..h {
            for b in -h..h {
                let sign = if (a < 0) == (b < 0) { 1.0 } else { -1.0 };
                let (fa, fb) = (a as f64 + 0.5, b as f64 + 0.5);
                let taper = (-(fa * fa + fb * fb) / (2.0 * sigma * sigma)).exp();
                sum += sign * taper * sim((i as i64 + a) as usize, (i as i64 + b) as usize);
            }
        }
        *slot = sum.max(0.0);
    }
    let top = novelty.iter().copied().fold(1e-9, f64::max);
    novelty.iter().map(|v| v / top).collect()
}

/// Local peaks: the highest point within `radius` and at least `floor` (`peaks`).
fn peaks(curve: &[f64], radius: usize, floor: f64) -> Vec<usize> {
    let mut found = Vec::new();
    if curve.len() < 3 {
        return found;
    }
    for i in 1..curve.len() - 1 {
        if curve[i] < floor {
            continue;
        }
        let lo = i.saturating_sub(radius);
        let hi = (i + radius).min(curve.len() - 1);
        let best = (lo..=hi).all(|j| !(curve[j] > curve[i] || (curve[j] == curve[i] && j < i)));
        if best {
            found.push(i);
        }
    }
    found
}

#[derive(Debug, Clone, PartialEq)]
struct Edge {
    at: f64,
    kind: &'static str,
    weight: Option<f64>,
}

struct Part {
    from: usize,
    to: usize,
    low: f64,
}

/// Sections from per-second curves (`sectionsFromCurves`): `at` in whole seconds.
fn sections_from_curves(low: &[f64], rise: &[f64], novelty: &[f64], whole: bool) -> Vec<Edge> {
    let n = low.len();
    let ni = n as i64;
    let step: Vec<f64> = (0..n)
        .map(|t| {
            let ti = t as i64;
            if ti >= 4 && ti <= ni - 4 {
                mean(slice(low, ti, ti + 4)) - mean(slice(low, ti - 4, ti))
            } else {
                0.0
            }
        })
        .collect();
    let negated: Vec<f64> = step.iter().map(|v| -v).collect();
    let mut marks: Vec<usize> = peaks(&step, 4, 18.0);
    marks.extend(peaks(&negated, 4, 18.0));
    marks.sort_unstable();
    for at in peaks(novelty, 6, 0.35) {
        if !marks.iter().any(|&m| (m as i64 - at as i64).abs() <= 4) {
            marks.push(at);
        }
    }
    marks.sort_unstable();
    let mut bounds = vec![0usize];
    bounds.extend(
        marks
            .iter()
            .copied()
            .filter(|&at| at >= 4 && (at as i64) <= ni - 4),
    );
    bounds.push(n);
    let mut parts: Vec<Part> = Vec::new();
    for w in bounds.windows(2) {
        if w[1] >= w[0] + 2 {
            parts.push(Part {
                from: w[0],
                to: w[1],
                low: mean(&low[w[0]..w[1]]),
            });
        }
    }
    let mut sections: Vec<Edge> = Vec::new();
    let section = |at: usize, kind: &'static str| Edge {
        at: at as f64,
        kind,
        weight: None,
    };
    if parts.len() > 1 && parts[0].low < 50.0 {
        sections.push(section(0, "intro"));
    }
    for i in 1..parts.len() {
        let (before, part) = (&parts[i - 1], &parts[i]);
        let mut stays = i;
        while stays + 1 < parts.len() && parts[stays + 1].low >= 60.0 {
            stays += 1;
        }
        let mut was = i - 1;
        while was > 0 && parts[was - 1].low >= part.low + 20.0 {
            was -= 1;
        }
        if part.low >= 70.0 && part.low - before.low >= 20.0 && parts[stays].to - part.from >= 8 {
            let from = before.from.max(part.from.saturating_sub(16));
            let window = &rise[from..part.from];
            let lowest_value = window.iter().copied().fold(f64::INFINITY, f64::min);
            let lowest = from + window.iter().position(|&v| v == lowest_value).unwrap_or(0);
            let climb = mean(&rise[part.from - 2..part.from]) - rise[lowest];
            let labeled = sections.iter().any(|e| e.at == before.from as f64);
            if climb >= 8.0
                && (lowest as i64) < part.from as i64 - 2
                && !(labeled && lowest <= before.from + 2)
            {
                sections.push(section(lowest, "build"));
            }
            sections.push(section(part.from, "drop"));
        } else if before.low - part.low >= 20.0
            && part.low < 80.0
            && before.to - parts[was].from >= 8
        {
            let last = i == parts.len() - 1;
            let outro = last && whole && part.from as f64 >= n as f64 * 0.6 && n - part.from >= 4;
            sections.push(section(part.from, if outro { "outro" } else { "break" }));
        }
    }
    sections.sort_by(|a, b| {
        a.at.total_cmp(&b.at)
            .then((a.kind != "build").cmp(&(b.kind != "build")))
    });
    sections
}

#[derive(Clone, Copy)]
enum Band {
    Low,
    High,
    Total,
}

/// Where a change is sharpest near `at`, to a few milliseconds (`fineEdge`): (at, change in dB).
fn fine_edge(
    samples: &[f32],
    sample_rate: f64,
    at: f64,
    band: Band,
    direction: f64,
    radius: f64,
    window: f64,
) -> (f64, f64) {
    let pad = radius + window + 0.03;
    let start = ((at - pad) * sample_rate).floor().max(0.0) as usize;
    let stop = (((at + pad) * sample_rate).ceil().max(0.0) as usize).min(samples.len());
    if start >= stop {
        return (at, 0.0);
    }
    let frames = spectral_frames(&samples[start..stop], sample_rate, 0.012, 4);
    let hop = frames.hop_seconds;
    let series = match band {
        Band::Low => &frames.low,
        Band::High => &frames.high,
        Band::Total => &frames.total,
    };
    let mut sums = vec![0.0];
    for &value in series {
        sums.push(sums.last().copied().unwrap_or(0.0) + db_of(value));
    }
    let w = ((window / hop).round() as usize).max(2);
    let mut best = (at, 0.0);
    let mut best_score = f64::NEG_INFINITY;
    if frames.count < w * 2 {
        return best;
    }
    for f in w..=frames.count - w {
        let time = start as f64 / sample_rate + (f as f64 - 0.5) * hop + 2.0 * hop;
        if (time - at).abs() > radius {
            continue;
        }
        let wf = w as f64;
        let change = (sums[f + w] - sums[f]) / wf - (sums[f] - sums[f - w]) / wf;
        if direction * change > best_score {
            best_score = direction * change;
            best = (time, direction * change);
        }
    }
    best
}

/// A section placed to a few milliseconds, with its weight (`refine`).
fn refine(part: &Edge, frames: &Frames, samples: &[f32], sample_rate: f64) -> Edge {
    if part.at <= 0.0 {
        return Edge {
            at: 0.0,
            ..part.clone()
        };
    }
    let per = 1.0 / frames.hop_seconds;
    let mut at = part.at;
    if part.kind != "build" {
        let db: Vec<f64> = frames.low.iter().map(|&v| db_of(v)).collect();
        let span = (per / 4.0).round() as i64;
        let mut best_step = f64::NEG_INFINITY;
        let from = span.max(((part.at - 2.0) * per).floor() as i64);
        let to = (db.len() as i64 - span).min(((part.at + 2.0) * per).ceil() as i64);
        for f in from..to {
            let change = mean(slice(&db, f, f + span)) - mean(slice(&db, f - span, f));
            let score = if part.kind == "drop" { change } else { -change };
            if score > best_step {
                best_step = score;
                at = f as f64 * frames.hop_seconds;
            }
        }
    }
    let (edge_at, change) = if part.kind == "build" {
        fine_edge(samples, sample_rate, at, Band::Total, 1.0, 0.5, 0.25)
    } else {
        let direction = if part.kind == "drop" { 1.0 } else { -1.0 };
        fine_edge(samples, sample_rate, at, Band::Low, direction, 0.15, 0.1)
    };
    Edge {
        at: jround(edge_at, 3),
        kind: part.kind,
        weight: Some(weight_of(change, 30.0)),
    }
}

/// A bass that swells into the beat changes a bar or two before the beat is there, and one soft
/// kick can mark that change. A drop with a weaker hit and a thinner bass than the beat that comes
/// moves to the first of the next bar lines where the bass is as full as it stays. True when one
/// moved.
fn settle_drops(sections: &mut [Edge], frames: &Frames, lines: &[f64]) -> bool {
    let db: Vec<f64> = frames.low.iter().map(|&v| db_of(v)).collect();
    let frame = |at: f64| (at / frames.hop_seconds).round() as i64;
    let mut moved = false;
    for i in 0..sections.len() {
        let at = sections[i].at;
        let first = lines.partition_point(|&line| line <= at);
        if sections[i].kind != "drop" || first == 0 || first >= lines.len() {
            continue;
        }
        let half = (lines[first] - lines[first - 1]) / 2.0;
        let bass = |from: f64| slice(&db, frame(from), frame(from + half));
        let hit = |from: f64| bass(from).iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let until = sections.get(i + 1).map_or(f64::INFINITY, |next| next.at);
        let later: Vec<f64> = (lines[first..].iter().copied())
            .skip(SWELL_BARS)
            .take(8)
            .take_while(|line| line + half <= until)
            .collect();
        let usual = |level: &dyn Fn(f64) -> f64| {
            percentile(
                &later.iter().map(|&line| level(line)).collect::<Vec<_>>(),
                0.5,
            )
        };
        let level = |from: f64| mean(bass(from));
        let (strong, stays) = (usual(&hit), usual(&level));
        if later.len() < 2 || strong - hit(at) < WEAK_DB || stays - level(at) < THIN_DB {
            continue;
        }
        let mut next = lines[first..].iter().copied().take(SWELL_BARS + 1);
        if let Some(full) = next.find(|&line| level(line) >= stays - STAY_DB) {
            sections[i].at = jround(full, 3);
            moved = true;
        }
    }
    moved
}

/// The median of the 8 s around each second of a dB series.
fn medians(db: &[f64], frames: &Frames) -> Vec<f64> {
    let per = 1.0 / frames.hop_seconds;
    let seconds = (frames.count as f64 * frames.hop_seconds).ceil() as usize;
    (0..seconds)
        .map(|s| {
            let a = ((s as f64 - 4.0) * per).floor() as i64;
            let b = ((s as f64 + 5.0) * per).floor() as i64;
            percentile(slice(db, a.max(0), b), 0.5)
        })
        .collect()
}

struct Stop {
    from: f64,
    to: f64,
    change: f64,
}

/// Drops that come back after a stop of the kick and bass (`stopReturns`).
fn stop_returns(frames: &Frames) -> Vec<Stop> {
    let per = 1.0 / frames.hop_seconds;
    let second = per.round() as usize;
    let low: Vec<f64> = frames.low.iter().map(|&v| db_of(v)).collect();
    let level =
        |series: &[f64], from: usize, to: usize| db_of(mean(slice(series, from as i64, to as i64)));
    let loud = |series: &[f64]| {
        let count = series.len().saturating_sub(second).max(1);
        let list: Vec<f64> = (0..count).map(|f| level(series, f, f + second)).collect();
        percentile(&list, 0.75)
    };
    let (loud_low, loud_total) = (loud(&frames.low), loud(&frames.total));
    let median = medians(&low, frames);
    let out: Vec<bool> = low
        .iter()
        .enumerate()
        .map(|(f, &v)| v < median[(f as f64 * frames.hop_seconds) as usize] - STOP_DB)
        .collect();
    let mut found = Vec::new();
    for f in second.max(1)..out.len() {
        if !out[f] || out[f - 1] {
            continue;
        }
        let mut end = f;
        while end < out.len() && out[end] {
            end += 1;
        }
        let length = (end - f) as f64 * frames.hop_seconds;
        if !(STOP_SECONDS[0]..=STOP_SECONDS[1]).contains(&length) || end + second > out.len() {
            continue;
        }
        let full = level(&frames.low, f - second, f) >= loud_low - FULL_DB
            && level(&frames.low, end, end + second) >= loud_low - FULL_DB
            && level(&frames.total, end, end + second) >= loud_total - FULL_DB;
        if full {
            let half = (per / 2.0).round() as usize;
            found.push(Stop {
                from: f as f64 * frames.hop_seconds,
                to: end as f64 * frames.hop_seconds,
                change: level(&frames.low, end, end + half) - mean(&low[f..end]),
            });
        }
    }
    without_groove(found)
}

/// Drops the stops of a groove: 4 or more of one length at an even spacing (`withoutGroove`).
fn without_groove(found: Vec<Stop>) -> Vec<Stop> {
    let mut groove = vec![false; found.len()];
    let mut run: Vec<usize> = Vec::new();
    let close = |run: &[usize], groove: &mut [bool]| {
        if run.len() >= GROOVE_STOPS {
            for &i in run {
                groove[i] = true;
            }
        }
    };
    for (index, stop) in found.iter().enumerate() {
        let last = run.last().map(|&i| &found[i]);
        let prev = run.len().checked_sub(2).map(|i| &found[run[i]]);
        let same_length =
            last.is_some_and(|l| (stop.to - stop.from - (l.to - l.from)).abs() <= 0.3);
        let even = match (prev, last) {
            (Some(p), Some(l)) => (stop.from - l.from - (l.from - p.from)).abs() <= 0.3,
            _ => true,
        };
        if same_length && even {
            run.push(index);
        } else {
            close(&run, &mut groove);
            run = vec![index];
        }
    }
    close(&run, &mut groove);
    found
        .into_iter()
        .zip(groove)
        .filter(|(_, g)| !g)
        .map(|(s, _)| s)
        .collect()
}

struct Rest {
    from: f64,
    to: f64,
    depth: f64,
}

/// Short rests of the whole sound, alone within 1.5 s (`restsOf`).
fn rests_of(frames: &Frames) -> Vec<Rest> {
    let db: Vec<f64> = frames.total.iter().map(|&v| db_of(v)).collect();
    let per = 1.0 / frames.hop_seconds;
    let median = medians(&db, frames);
    let out: Vec<bool> = db
        .iter()
        .enumerate()
        .map(|(f, &v)| v < median[(f as f64 * frames.hop_seconds) as usize] - REST_DB)
        .collect();
    let center = |f: usize| (f + 1) as f64 * frames.hop_seconds;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for f in 0..out.len() {
        if !out[f] || (f > 0 && out[f - 1]) {
            continue;
        }
        let mut end = f;
        while end < out.len() && out[end] {
            end += 1;
        }
        runs.push((f, end));
    }
    let alone = (1.5 * per).round() as usize;
    let mut rests = Vec::new();
    for (index, &(f, end)) in runs.iter().enumerate() {
        let from = center(f) - frames.hop_seconds / 2.0;
        let to = center(end) - frames.hop_seconds / 2.0;
        let level = median[(f as f64 * frames.hop_seconds) as usize];
        let crowded_before = index > 0 && f - runs[index - 1].1 < alone;
        let crowded_after = runs.get(index + 1).is_some_and(|next| next.0 - end < alone);
        let length = to - from;
        if !crowded_before
            && !crowded_after
            && (REST_SECONDS[0]..=REST_SECONDS[1]).contains(&length)
            && f > 0
            && end + 1 < out.len()
            && from >= 0.5
        {
            rests.push(Rest {
                from,
                to,
                depth: level - mean(&db[f..end]),
            });
        }
    }
    rests
}

/// Where the high band comes back 12 dB or more while the low band played on (`filterReturns`).
fn filter_returns(frames: &Frames) -> Vec<f64> {
    let per = 1.0 / frames.hop_seconds;
    let prefix = |series: &[f64]| {
        let mut sums = vec![0.0];
        for &v in series {
            sums.push(sums.last().copied().unwrap_or(0.0) + db_of(v));
        }
        sums
    };
    let (hs, ls) = (prefix(&frames.high), prefix(&frames.low));
    let between = |sums: &[f64], a: usize, b: usize| {
        if b > a {
            (sums[b] - sums[a]) / (b - a) as f64
        } else {
            0.0
        }
    };
    let n = frames.high.len();
    let back = (2.0 * per).round() as usize;
    let ahead = per.round() as usize;
    let step: Vec<f64> = (0..n)
        .map(|f| {
            if f >= back && f + ahead <= n {
                between(&hs, f, f + ahead) - between(&hs, f - back, f)
            } else {
                0.0
            }
        })
        .collect();
    let mut up_to = Vec::with_capacity(n);
    let mut top = f64::NEG_INFINITY;
    for f in 0..n {
        if f >= ahead {
            top = top.max(between(&hs, f - ahead, f));
        }
        up_to.push(top);
    }
    peaks(&step, back, RETURN_DB)
        .into_iter()
        .filter(|&f| {
            let end = (f + ahead).min(n);
            let after = between(&hs, f, end);
            let was_up = f >= back && up_to[f - back] >= after - 4.0;
            let low_kept = f >= back && between(&ls, f - back, f) >= between(&ls, f, end) - 10.0;
            was_up && low_kept
        })
        .map(|f| f as f64 * frames.hop_seconds + frames.hop_seconds)
        .collect()
}

/// The autocorrelation of the onset strength from frame `from` to `to`, lags 2 on (`rhythmOf`).
fn rhythm_of(flux: &[f64], from: i64, to: i64, lags: usize) -> Vec<f64> {
    let part = slice(flux, from.max(0), to);
    let m = mean(part);
    let centered: Vec<f64> = part.iter().map(|v| v - m).collect();
    (0..lags)
        .map(|index| {
            let lag = index + 2;
            let total: f64 = (0..centered.len().saturating_sub(lag))
                .map(|i| centered[i] * centered[i + lag])
                .sum();
            total / (centered.len() as f64 - lag as f64).max(1.0)
        })
        .collect()
}

fn rhythm_change(a: &[f64], b: &[f64]) -> f64 {
    let (mut dot, mut na, mut nb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na > 0.0 && nb > 0.0 {
        1.0 - dot / (na * nb).sqrt()
    } else {
        0.0
    }
}

/// Where the pattern of hits changes while the low band plays on both sides (`beatSwitches`).
fn beat_switches(frames: &Frames, low: &[f64]) -> Vec<(f64, f64)> {
    let per = 1.0 / frames.hop_seconds;
    let side = (4.0 * per).round() as i64;
    let lags = (1.5 * per).round() as usize;
    let n = low.len() as i64;
    let flux = &frames.flux;
    let curve: Vec<f64> = (0..n)
        .map(|t| {
            if t >= 4
                && t <= n - 4
                && mean(slice(low, t - 4, t)) >= 50.0
                && mean(slice(low, t, t + 4)) >= 50.0
            {
                let at = (t as f64 * per).round() as i64;
                rhythm_change(
                    &rhythm_of(flux, at - side, at, lags),
                    &rhythm_of(flux, at, at + side, lags),
                )
            } else {
                0.0
            }
        })
        .collect();
    let onsets = peaks(flux, 2, percentile(flux, 0.6) * 1.2);
    peaks(&curve, 4, SWITCH_MIN)
        .into_iter()
        .filter_map(|t| {
            let mut best: Option<(usize, f64)> = None;
            for &f in &onsets {
                if (f as f64 * frames.hop_seconds - t as f64).abs() > 1.5 {
                    continue;
                }
                let fi = f as i64;
                let change = rhythm_change(
                    &rhythm_of(flux, fi - side, fi, lags),
                    &rhythm_of(flux, fi, fi + side, lags),
                );
                if best.is_none_or(|(_, b)| change > b + 0.02) {
                    best = Some((f, change));
                }
            }
            best.map(|(f, change)| (f as f64 * frames.hop_seconds + frames.hop_seconds, change))
        })
        .collect()
}

/// The song's seams beyond its sections, sorted by time (`seamsOf`; no vocal-in without whisper).
fn seams_of(
    frames: &Frames,
    samples: &[f32],
    sample_rate: f64,
    sections: &[Edge],
    low: &[f64],
) -> Vec<Edge> {
    let mut seams: Vec<Edge> = Vec::new();
    let near = |seams: &[Edge], at: f64, gap: f64| {
        sections
            .iter()
            .chain(seams)
            .any(|s| (s.at - at).abs() < gap)
    };
    for rest in rests_of(frames) {
        let out = fine_edge(
            samples,
            sample_rate,
            rest.from,
            Band::Total,
            -1.0,
            0.15,
            0.04,
        );
        let back = fine_edge(samples, sample_rate, rest.to, Band::Total, 1.0, 0.15, 0.04);
        if !near(&seams, out.0, SAME_HIT) {
            seams.push(Edge {
                at: jround(out.0, 3),
                kind: "dropout",
                weight: Some(weight_of(rest.depth, 30.0)),
            });
        }
        if !near(&seams, back.0, SAME_HIT) {
            seams.push(Edge {
                at: jround(back.0, 3),
                kind: "return",
                weight: Some(weight_of(back.1, 30.0)),
            });
        }
    }
    for at in filter_returns(frames) {
        if near(&seams, at, 1.0) {
            continue;
        }
        let edge = fine_edge(samples, sample_rate, at, Band::High, 1.0, 0.2, 0.1);
        seams.push(Edge {
            at: jround(edge.0, 3),
            kind: "return",
            weight: Some(weight_of(edge.1, 30.0)),
        });
    }
    for (at, change) in beat_switches(frames, low) {
        if near(&seams, at, 2.0) {
            continue;
        }
        let edge = fine_edge(samples, sample_rate, at, Band::Total, 1.0, 0.08, 0.03);
        seams.push(Edge {
            at: jround(edge.0, 3),
            kind: "switch",
            weight: Some(jround(change.min(1.0), 2)),
        });
    }
    seams.sort_by(|a, b| a.at.total_cmp(&b.at));
    seams
}

/// The frames whose centers fall in [from, to): [first, end). A frame is two steps long.
fn frames_in(frames: &Frames, from: f64, to: f64) -> (usize, usize) {
    let at =
        |time: f64| ((time / frames.hop_seconds - 1.0).ceil().max(0.0) as usize).min(frames.count);
    (at(from), at(to))
}

fn level_between(series: &[f64], frames: &Frames, from: f64, to: f64) -> f64 {
    let (a, b) = frames_in(frames, from, to);
    if b > a {
        db_of(series[a..b].iter().sum::<f64>() / (b - a) as f64)
    } else {
        db_of(0.0)
    }
}

/// The attack within HIT_SPAN of `time` where the sound rises steeply (`attackNear`).
fn attack_near(samples: &[f32], sample_rate: f64, time: f64) -> Option<f64> {
    let window = (HIT_WINDOW * sample_rate).round() as i64;
    let step = ((sample_rate / 1000.0).round() as i64).max(1);
    let first = window.max(((time - HIT_SPAN) * sample_rate).round() as i64);
    let last =
        (samples.len() as i64 - window).min(((time + HIT_SPAN) * sample_rate).round() as i64);
    if last < first {
        return None;
    }
    let from = first - window;
    let length = (last + window - from + 1) as usize;
    let mut energy = vec![0.0f64; length];
    for i in 0..length - 1 {
        let s = f64::from(samples[(from as usize) + i]);
        energy[i + 1] = energy[i] + s * s;
    }
    let sum_of = |a: i64, b: i64| energy[(b - from) as usize] - energy[(a - from) as usize];
    let mut rises: Vec<(i64, f64)> = Vec::new();
    let mut best = f64::NEG_INFINITY;
    let mut at = first;
    while at <= last {
        let after = sum_of(at, at + window) / window as f64;
        let before = sum_of(at - window, at) / window as f64;
        let rise = if after < HIT_FLOOR * HIT_FLOOR {
            f64::NEG_INFINITY
        } else {
            db_of(after) - db_of(before)
        };
        rises.push((at, rise));
        best = best.max(rise);
        at += step;
    }
    if best < HIT_RISE_DB {
        return None;
    }
    let last_near = rises.iter().rev().find(|(_, rise)| *rise >= best - 0.5)?;
    Some(jround(last_near.0 as f64 / sample_rate, 3))
}

/// What each bar of the song holds, on its bar lines (`barsOf`).
fn bars_of(
    frames: &Frames,
    grid: &BarLinesResult,
    onsets: &[Onset],
    samples: &[f32],
    sample_rate: f64,
) -> Value {
    let lines = &grid.lines;
    let end = frames.count as f64 * frames.hop_seconds + frames.hop_seconds;
    let mut edges = lines.clone();
    edges.push(end.max(lines.last().copied().unwrap_or(0.0) + grid.bar));
    let span = |index: usize| (edges[index].max(0.0), edges[index + 1]);
    let loudest = frames.total.iter().copied().fold(0.0, f64::max);
    let sounding = |f: usize| db_of(frames.total[f]) >= db_of(loudest) - SOUND_DB;
    let (mut low, mut all, mut tail, mut sounded) = (vec![], vec![], vec![], vec![]);
    for index in 0..lines.len() {
        let (from, to) = span(index);
        low.push(level_between(&frames.low, frames, from, to));
        all.push(level_between(&frames.total, frames, from, to));
        tail.push(level_between(&frames.low, frames, (from + to) / 2.0, to));
        let (a, b) = frames_in(frames, from, to);
        let heard = (a..b).filter(|&f| sounding(f)).count();
        sounded.push(if b > a {
            heard as f64 / (b - a) as f64
        } else {
            0.0
        });
    }
    let top_low = low.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let top_all = all.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let last_bar = sounded.iter().rposition(|&share| share > 0.5).unwrap_or(0);
    let last_frame = (0..frames.count)
        .rev()
        .find(|&f| sounding(f))
        .map_or(-1, |f| f as i64);
    let last_sound = (last_frame + 2) as f64 * frames.hop_seconds;
    let last_time = edges[last_bar + 1].min(last_sound);
    let loud = percentile(&tail[..=last_bar], OUT_LOUD);
    let out: Vec<usize> = (0..last_bar)
        .filter(|&i| tail[i] <= loud - OUT_DB)
        .collect();
    let level_at = |index: usize| {
        let to = if index == last_bar {
            last_time
        } else {
            edges[index + 1]
        };
        level_between(&frames.total, frames, lines[index].max(0.0), to)
    };
    let mut first = last_bar;
    while first > 0 && level_at(first - 1) >= level_at(first) + 1.0 {
        first -= 1;
    }
    let falls = level_at(first) - level_at(last_bar);
    let ends = if first < last_bar && last_time - lines[first] >= FADE_SECONDS && falls >= FADE_DB {
        "fade"
    } else {
        "own"
    };
    let chord = last_chord(onsets, last_sound);
    json!({
        "lines": lines,
        "low": low.iter().map(|v| jround(v - top_low, 1)).collect::<Vec<_>>(),
        "all": all.iter().map(|v| jround(v - top_all, 1)).collect::<Vec<_>>(),
        "out": out,
        "hits": lines.iter().map(|&t| attack_near(samples, sample_rate, t)).collect::<Vec<_>>(),
        "last": {
            "bar": last_bar,
            "at": lines[last_bar],
            "end": jround(last_sound.min(edges[last_bar + 1] + grid.bar), 3),
            "ends": ends,
            "chord": chord.map(|at| jround(at, 3)),
        },
    })
}

/// A chroma per bar: each of the 12 pitch classes (C first), 0 to 99 (`chromaOfBars`).
fn chroma_of_bars(samples: &[f32], sample_rate: f64, lines: &[f64]) -> Vec<[u32; 12]> {
    let size = 2usize.pow((sample_rate * 0.186).log2().round() as u32);
    let hop = size / 2;
    let pitch_of: Vec<i32> = (0..size / 2)
        .map(|k| {
            let hz = k as f64 * sample_rate / size as f64;
            if k >= 1 && (CHROMA_HZ[0]..=CHROMA_HZ[1]).contains(&hz) {
                ((jround(12.0 * (hz / 440.0).log2(), 0) as i32) + 9).rem_euclid(12)
            } else {
                -1
            }
        })
        .collect();
    let window: Vec<f64> = (0..size)
        .map(|i| 0.5 - 0.5 * ((2.0 * std::f64::consts::PI * i as f64) / (size - 1) as f64).cos())
        .collect();
    let mut sums = vec![[0.0f64; 12]; lines.len()];
    let mut re = vec![0.0; size];
    let mut im = vec![0.0; size];
    let mut bar = 0usize;
    let mut offset = 0usize;
    while offset + size <= samples.len() && !lines.is_empty() {
        let center = (offset + size / 2) as f64 / sample_rate;
        while bar + 1 < lines.len() && lines[bar + 1] <= center {
            bar += 1;
        }
        for i in 0..size {
            re[i] = f64::from(samples[offset + i]) * window[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        for k in 1..size / 2 {
            if pitch_of[k] >= 0 {
                sums[bar][pitch_of[k] as usize] += (re[k] * re[k] + im[k] * im[k]).sqrt();
            }
        }
        offset += hop;
    }
    sums.iter()
        .map(|sum| {
            let top = sum.iter().copied().fold(1e-12, f64::max);
            sum.map(|v| jround(v / top * 99.0, 0) as u32)
        })
        .collect()
}

fn edge_json(edge: &Edge, lines: Option<&[f64]>) -> Value {
    let mut out = serde_json::Map::new();
    out.insert("at".into(), json!(edge.at));
    out.insert("kind".into(), json!(edge.kind));
    if let Some(weight) = edge.weight {
        out.insert("weight".into(), json!(weight));
    }
    if let Some(lines) = lines {
        out.insert("bar".into(), json!(bar_index_at(lines, edge.at)));
    }
    Value::Object(out)
}

/// The song's sections, seams and (with the beat analysis) bars, chroma and novelty marks, as the
/// `.song` sidecar keeps them: `{version, seconds, whole, sections, seams, bars?, chroma?, marks?,
/// vocals}`. Mono `samples` at `sample_rate`; vocal spans are not measured ("none"), as the agent
/// service's shape cache gives no whisper pass.
pub fn song_shape(samples: &[f32], sample_rate: f64, beats: Option<&BeatAnalysis>) -> Value {
    let seconds_exact = jround(samples.len() as f64 / sample_rate, 3);
    let mut result = serde_json::Map::new();
    result.insert("version".into(), json!(SONG_SHAPE_VERSION));
    result.insert("seconds".into(), json!(seconds_exact));
    result.insert("whole".into(), json!(true));
    let frames = spectral_frames(samples, sample_rate, 0.093, 2);
    let seconds = (frames.count as f64 * frames.hop_seconds).floor() as usize;
    if seconds < 8 {
        result.insert("sections".into(), json!([]));
        result.insert("seams".into(), json!([]));
        if beats.is_some() {
            result.insert("bars".into(), Value::Null);
        }
        result.insert("vocals".into(), json!("none"));
        return Value::Object(result);
    }
    let low = levels(&per_second(&frames.low, &frames, seconds), 30.0);
    let loud = levels(&per_second(&frames.total, &frames, seconds), 30.0);
    let high = levels(&per_second(&frames.high, &frames, seconds), 30.0);
    let rise: Vec<f64> = loud.iter().zip(&high).map(|(a, b)| (a + b) / 2.0).collect();
    let per = 1.0 / frames.hop_seconds;
    let vectors: Vec<Vec<f64>> = (0..seconds)
        .map(|s| {
            let from = (s as f64 * per).floor() as usize;
            let to = (((s + 1) as f64 * per).floor() as usize).min(frames.count);
            let mut vector = [0.0; BANDS];
            for f in from..to {
                for (b, slot) in vector.iter_mut().enumerate() {
                    *slot += frames.bands[f * BANDS + b];
                }
            }
            let count = to.saturating_sub(from).max(1) as f64;
            vector.iter().map(|v| (v / count + 1e-9).log10()).collect()
        })
        .collect();
    let novelty = spectral_novelty(&vectors, 8.min(seconds / 4));
    let mut sections: Vec<Edge> = sections_from_curves(&low, &rise, &novelty, true)
        .iter()
        .map(|part| refine(part, &frames, samples, sample_rate))
        .collect();
    let marks: Vec<usize> = peaks(&novelty, 6, 0.35)
        .into_iter()
        .filter(|&at| at >= 4 && at + 4 <= seconds)
        .collect();
    for stop in stop_returns(&frames) {
        let edge = fine_edge(samples, sample_rate, stop.to, Band::Low, 1.0, 0.15, 0.1);
        if !sections
            .iter()
            .any(|p| p.at >= stop.from - 1.0 && p.at <= edge.0 + 1.0)
        {
            sections.push(Edge {
                at: jround(edge.0, 3),
                kind: "drop",
                weight: Some(weight_of(stop.change, 30.0)),
            });
        }
    }
    sections.sort_by(|a, b| a.at.total_cmp(&b.at));
    let grid_of = |sections: &[Edge]| {
        let marked: Vec<SongSection> = sections
            .iter()
            .map(|e| SongSection {
                kind: e.kind.to_string(),
                at: e.at,
                weight: e.weight,
                bar: None,
            })
            .collect();
        bar_lines(beats?, &marked)
    };
    let mut grid = grid_of(&sections);
    if let Some(found) = grid.as_ref()
        && settle_drops(&mut sections, &frames, &found.lines)
    {
        grid = grid_of(&sections);
    }
    let seams = seams_of(&frames, samples, sample_rate, &sections, &low);
    let bars = grid
        .as_ref()
        .zip(beats)
        .map(|(g, beats)| bars_of(&frames, g, &beats.onsets, samples, sample_rate));
    let lines = grid.as_ref().map(|g| g.lines.as_slice());
    result.insert(
        "sections".into(),
        Value::Array(sections.iter().map(|e| edge_json(e, lines)).collect()),
    );
    result.insert(
        "seams".into(),
        Value::Array(seams.iter().map(|e| edge_json(e, lines)).collect()),
    );
    if beats.is_some() {
        result.insert("bars".into(), bars.clone().unwrap_or(Value::Null));
    }
    if let Some(grid) = grid.as_ref() {
        result.insert(
            "chroma".into(),
            json!(chroma_of_bars(samples, sample_rate, &grid.lines)),
        );
        result.insert("marks".into(), json!(marks));
    }
    result.insert("vocals".into(), json!("none"));
    Value::Object(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quiet hat-only intro, then kick and bass from `drop` seconds, at 120 beats a minute.
    fn track(seconds: f64, drop: f64, rate: f64) -> Vec<f32> {
        let n = (seconds * rate) as usize;
        let mut out = vec![0.0f32; n];
        for (i, slot) in out.iter_mut().enumerate() {
            let t = i as f64 / rate;
            let beat = t % 0.5;
            // A soft high tick on every beat all the way through.
            let tick = if beat < 0.01 {
                0.05 * (t * 2.0 * std::f64::consts::PI * 6000.0).sin()
            } else {
                0.0
            };
            // Kick (60 Hz, decaying) and a bass note after the drop.
            let low = if t >= drop {
                0.8 * (-beat * 12.0).exp() * (t * 2.0 * std::f64::consts::PI * 60.0).sin()
                    + 0.3 * (t * 2.0 * std::f64::consts::PI * 80.0).sin()
            } else {
                0.0
            };
            // A 0.6 s rest of everything at 28 s, then hats and an off-beat stab.
            let rest = if (28.0..28.6).contains(&t) { 0.0 } else { 1.0 };
            let hat = if t >= 32.0 && t % 0.25 < 0.02 {
                0.2 * (t * 2.0 * std::f64::consts::PI * 5000.0).sin()
            } else {
                0.0
            };
            let stab = if t >= 34.0 && beat > 0.3 && beat < 0.33 {
                0.5 * (t * 2.0 * std::f64::consts::PI * 200.0).sin()
            } else {
                0.0
            };
            *slot = ((tick + low + hat + stab) * rest) as f32;
        }
        out
    }

    #[test]
    fn a_kick_and_bass_coming_in_is_a_drop_on_its_bar() {
        let rate = 22_050.0;
        let samples = track(40.0, 16.0, rate);
        let beats = crate::beats::analyze_beats(&samples, rate);
        let shape = song_shape(&samples, rate, Some(&beats));
        assert_eq!(shape["version"], json!(SONG_SHAPE_VERSION));
        assert_eq!(shape["vocals"], json!("none"));
        // Verify the expected seams, marks, and last bar for this signal.
        assert_eq!(
            shape["seams"],
            json!([
                { "at": 28.005, "bar": 14, "kind": "dropout", "weight": 1.0 },
                { "at": 28.595, "bar": 14, "kind": "return", "weight": 1.0 },
            ])
        );
        assert_eq!(shape["marks"], json!([15, 30]));
        assert_eq!(
            shape["bars"]["last"],
            json!({ "at": 38.0, "bar": 19, "end": 39.985, "ends": "own", "chord": null })
        );
        let drop = shape["sections"]
            .as_array()
            .expect("sections")
            .iter()
            .find(|s| s["kind"] == "drop")
            .unwrap_or_else(|| panic!("no drop in {shape}"));
        let at = drop["at"].as_f64().expect("at");
        assert!((at - 16.0).abs() < 0.2, "{shape}");
        assert!(drop["bar"].is_u64(), "{drop}");
        assert!(
            shape["bars"]["lines"]
                .as_array()
                .is_some_and(|l| l.len() > 8),
            "{}",
            shape["bars"]
        );
        assert_eq!(
            shape["chroma"].as_array().map(Vec::len),
            shape["bars"]["lines"].as_array().map(Vec::len)
        );
        // Too short to have a shape: no sections, bars null.
        let short = song_shape(&samples[..(5.0 * rate) as usize], rate, Some(&beats));
        assert_eq!(short["sections"], json!([]));
        assert_eq!(short["bars"], Value::Null);
    }

    /// Soft kicks with rests between them, then a bass that swells for one bar into the full beat
    /// at `full` seconds, at 120 beats a minute.
    fn swell_track(seconds: f64, full: f64, rate: f64) -> Vec<f32> {
        let tone = |t: f64, hz: f64| (t * std::f64::consts::TAU * hz).sin();
        (0..(seconds * rate) as usize)
            .map(|i| {
                let t = i as f64 / rate;
                let kick = (-(t % 0.5) * 12.0).exp() * tone(t % 0.5, 60.0);
                let tick = if t % 0.5 < 0.01 {
                    0.05 * tone(t, 6000.0)
                } else {
                    0.0
                };
                let low = if t >= full {
                    0.6 * kick + 0.3 * tone(t, 80.0)
                } else if t >= full - 2.0 {
                    0.3 * 10f64.powf((t - full) * 0.6) * tone(t, 80.0)
                } else if t % 4.0 < 0.5 {
                    0.06 * kick
                } else {
                    0.0
                };
                (tick + low + 0.004 * tone(t, 80.0)) as f32
            })
            .collect()
    }

    #[test]
    fn a_bass_that_swells_into_the_beat_drops_where_the_beat_is_full() {
        let rate = 22_050.0;
        let samples = swell_track(48.0, 18.0, rate);
        let beats = crate::beats::analyze_beats(&samples, rate);
        let shape = song_shape(&samples, rate, Some(&beats));
        let drops: Vec<f64> = (shape["sections"].as_array().expect("sections").iter())
            .filter(|s| s["kind"] == "drop")
            .filter_map(|s| s["at"].as_f64())
            .collect();
        assert_eq!(drops.len(), 1, "{shape}");
        assert!((drops[0] - 18.0).abs() < 0.1, "{drops:?} {shape}");
    }
}
