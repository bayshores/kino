//! Reference fingerprint text measurement: Apple Vision reads text on every 3rd frame of 12 a
//! second (4 a second) of the first 90 s, at most 640 px on the long side; kino follows each line
//! across those samples (`trackText`), says how each appeared (`classifyReveals`) and keeps the
//! shares, counts and limits on the reference's record (`fingerprint.text`), so reference_range's
//! text row reads them and the measure never runs again for that file.
//!
//! One run of the kino-measure helper and one FFmpeg decode, streamed frame by frame (no frame is
//! kept), both at low priority, stopped after `READ_LIMIT`. Without the helper (not macOS, not
//! built, KINO_MEASURE_HELPER=none) the text is null and `vision.text` says why.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use kino_platform::helpers::{
    HelperDiscovery, HelperKind, MeasureAbilities, MeasureFrameAnswer, MeasureJobs,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::footage_events::js_round;

/// Text lines smaller than this (share of the frame's height) are small print (`BIG_TEXT`).
const BIG_TEXT: f64 = 0.035;
/// How text appears is read from every line at least this tall (`READABLE_TEXT`).
const READABLE_TEXT: f64 = 0.02;
/// Frames a second sampled, how often text is read, the longest side measured at and the part of
/// a reference measured (`SAMPLE_FPS`, `TEXT_EVERY`, `MEASURE_SIDE`, `MEASURE_SECONDS`).
const SAMPLE_FPS: f64 = 12.0;
const TEXT_EVERY: usize = 3;
const MEASURE_SIDE: f64 = 640.0;
pub(crate) const MEASURE_SECONDS: f64 = 90.0;
/// The helper and its decode are stopped after this long.
const READ_LIMIT: Duration = Duration::from_secs(180);

fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    js_round(value * scale) / scale + 0.0
}

/// The text part of a reference's fingerprint as the original keeps it (`fingerprint.text`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct RefText {
    pub share: f64,
    pub big_share: f64,
    pub on_plain: f64,
    pub only_share: f64,
    pub area: f64,
    pub per_second: f64,
    pub counts: RevealCounts,
    pub examples: RevealExamples,
    pub dominant: Option<String>,
    pub lowercase: Option<f64>,
    pub lines: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<TextLimits>,
}

/// How many lines appeared each way (`classifyReveals` counts).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct RevealCounts {
    pub whole: usize,
    pub words: usize,
    pub letters: usize,
    pub slides: usize,
    pub grows: usize,
}

impl RevealCounts {
    pub fn total(&self) -> usize {
        self.whole + self.words + self.letters + self.slides + self.grows
    }
}

/// Up to 3 example times (seconds, 1 decimal) of each reveal style.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct RevealExamples {
    pub whole: Vec<f64>,
    pub words: Vec<f64>,
    pub letters: Vec<f64>,
    pub slides: Vec<f64>,
    pub grows: Vec<f64>,
}

/// How far the video's text goes (`textLimits`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TextLimits {
    pub hold: f64,
    pub height: f64,
    pub edge: f64,
    pub lines: usize,
}

/// What a reference's fingerprint keeps of its text measure (`fingerprint`: version, the
/// measured seconds, what Vision could do and the text).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct RefFingerprint {
    pub version: u32,
    pub seconds: f64,
    pub vision: serde_json::Map<String, Value>,
    pub text: Option<RefText>,
    /// How much of it is still and its longest still stretch (optical flow, `motion`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motion: Option<kino_quality::flow::MotionFacts>,
    /// How much of it has the camera moving (`camera`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<kino_quality::flow::CameraFacts>,
    /// How its cuts hand off (`handoff`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff: Option<kino_quality::flow::Handoff>,
    /// Sampled OCR hits (time, text snippet, plain background) for local Reel Study auto-labeling.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text_hits: Vec<TextHit>,
}

/// One sampled OCR hit recorded during reference text measurement.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct TextHit {
    pub t: f64,
    pub text: String,
    pub plain: bool,
}

/// Maximum number of per-moment OCR hits retained on a reference fingerprint.
const MAX_TEXT_HITS: usize = 36;

impl RefFingerprint {
    /// Text entrances per 10 s (`referenceRanges` entrances): every counted reveal over the
    /// measured seconds.
    pub fn entrances_per_10s(&self) -> Option<f64> {
        let text = self.text.as_ref()?;
        (self.seconds > 0.0).then(|| text.counts.total() as f64 / self.seconds * 10.0)
    }
}

/// One line Vision read: its box `[x, y, w, h]` (fractions from the top left) and its words.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    pub bx: [f64; 4],
    pub s: String,
}

/// One text sample: its time, the lines read and whether the frame is a plain background.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sample {
    pub t: f64,
    pub lines: Vec<Line>,
    pub plain: bool,
}

#[derive(Debug, Clone)]
struct Sighting {
    t: f64,
    bx: [f64; 4],
    s: String,
}

/// A line followed across samples (`trackText`).
#[derive(Debug, Clone)]
pub(crate) struct Track {
    seen: Vec<Sighting>,
}

impl Track {
    fn first(&self) -> &Sighting {
        &self.seen[0]
    }
    fn last(&self) -> &Sighting {
        &self.seen[self.seen.len() - 1]
    }
    /// Observed on-screen duration of this tracked text line.
    pub(crate) fn hold_seconds(&self, spacing: f64) -> f64 {
        (self.last().t - self.first().t).max(0.0) + spacing
    }
}

// ---- text math ----------------------------------------------------------

/// Lowercase letters, digits and single spaces (`normalize`), as UTF-16 code units so lengths and
/// slices match the original's.
fn normalize(text: &str) -> Vec<u16> {
    let kept: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphabetic() || c.is_numeric() || c.is_whitespace())
        .collect();
    let joined = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.encode_utf16().collect()
}

fn no_spaces(text: &str) -> Vec<u16> {
    normalize(text)
        .into_iter()
        .filter(|&c| c != u16::from(b' '))
        .collect()
}

fn words(text: &[u16]) -> usize {
    text.split(|&c| c == u16::from(b' '))
        .filter(|w| !w.is_empty())
        .count()
}

fn center(bx: &[f64; 4]) -> (f64, f64) {
    (bx[0] + bx[2] / 2.0, bx[1] + bx[3] / 2.0)
}

/// The lines at least `min` tall with at least two letters or digits (`bigLines`).
fn big_lines(lines: &[Line], min: f64) -> Vec<&Line> {
    lines
        .iter()
        .filter(|line| line.bx[3] >= min && no_spaces(&line.s).len() >= 2)
        .collect()
}

fn pairs_of(text: &[u16]) -> HashMap<(u16, u16), usize> {
    let mut found = HashMap::new();
    for pair in text.windows(2) {
        *found.entry((pair[0], pair[1])).or_insert(0) += 1;
    }
    found
}

/// Whether two readings are the same line of text (`sameLine`).
fn same_line(a: &str, b: &str) -> bool {
    let (x, y) = (no_spaces(a), no_spaces(b));
    if x.is_empty() || y.is_empty() {
        return false;
    }
    let (short, long) = if x.len() <= y.len() {
        (&x, &y)
    } else {
        (&y, &x)
    };
    if long.starts_with(short) || (short.len() >= 3 && long.starts_with(&short[..short.len() - 1]))
    {
        return true;
    }
    let (px, py) = (pairs_of(&x), pairs_of(&y));
    let shared: usize = px
        .iter()
        .map(|(pair, count)| (*count).min(py.get(pair).copied().unwrap_or(0)))
        .sum();
    (2 * shared) as f64 / ((x.len() - 1 + y.len() - 1).max(1)) as f64 >= 0.5
}

/// Follows text lines across the samples (`trackText`): the same place on consecutive samples,
/// one missed sample forgiven.
pub(crate) fn track_text(samples: &[Sample]) -> Vec<Track> {
    let mut tracks: Vec<Track> = Vec::new();
    let mut last_seen: Vec<usize> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for (index, sample) in samples.iter().enumerate() {
        let mut claimed: Vec<usize> = Vec::new();
        let mut next: Vec<usize> = Vec::new();
        for line in big_lines(&sample.lines, READABLE_TEXT) {
            let (cx, cy) = center(&line.bx);
            let mut best: Option<usize> = None;
            let mut best_score = f64::INFINITY;
            for &id in &open {
                if claimed.contains(&id) {
                    continue;
                }
                let last = tracks[id].last();
                let (lx, ly) = center(&last.bx);
                let dy = (cy - ly).abs();
                let overlap = (line.bx[0] + line.bx[2]).min(last.bx[0] + last.bx[2])
                    - line.bx[0].max(last.bx[0]);
                if dy > 0.06 || (overlap < 0.0 && (cx - lx).abs() > 0.12) {
                    continue;
                }
                if !same_line(&last.s, &line.s) {
                    continue;
                }
                let score = dy + (cx - lx).abs();
                if score < best_score {
                    best = Some(id);
                    best_score = score;
                }
            }
            let sighting = Sighting {
                t: sample.t,
                bx: line.bx,
                s: line.s.clone(),
            };
            if let Some(id) = best {
                claimed.push(id);
                tracks[id].seen.push(sighting);
                last_seen[id] = index;
                next.push(id);
            } else {
                tracks.push(Track {
                    seen: vec![sighting],
                });
                last_seen.push(index);
                next.push(tracks.len() - 1);
            }
        }
        // A track not seen now stays open for one more sample.
        for &id in &open {
            if !claimed.contains(&id) && index - last_seen[id] < 2 {
                next.push(id);
            }
        }
        open = next;
    }
    tracks
}

/// How one tracked line appeared (`revealOf`).
fn reveal_of(track: &Track) -> Option<&'static str> {
    let seen = &track.seen;
    if seen.len() < 2 {
        return None;
    }
    let (first, last) = (track.first(), track.last());
    let (a, b) = (normalize(&first.s), normalize(&last.s));
    let grew = seen.iter().enumerate().skip(1).any(|(index, sighting)| {
        let now = normalize(&sighting.s);
        let before = normalize(&seen[index - 1].s);
        now.len() > before.len() + 1 && now.starts_with(&before[..before.len().saturating_sub(1)])
    });
    if grew && b.len() > a.len() {
        let from = a.len().saturating_sub(1).min(b.len());
        let spaced = b[from..].contains(&u16::from(b' '));
        return Some(if words(&b) > words(&a) && spaced {
            "words"
        } else {
            "letters"
        });
    }
    let entrance: Vec<&Sighting> = seen.iter().filter(|s| s.t - first.t <= 1.0).collect();
    let after: Vec<&Sighting> = seen.iter().filter(|s| s.t - first.t > 1.0).collect();
    if after.len() >= 2 {
        let (ax, ay) = center(&after[0].bx);
        let (bx, by) = center(&after[after.len() - 1].bx);
        if (bx - ax).hypot(by - ay) > 0.04 {
            return None;
        }
    }
    let settled = entrance[entrance.len() - 1];
    let (x0, y0) = center(&first.bx);
    let (x1, y1) = center(&settled.bx);
    let moved = (x1 - x0).hypot(y1 - y0);
    let scaled = settled.bx[3] / first.bx[3].max(1e-6);
    if !(0.8..=1.2).contains(&scaled) {
        return Some("grows");
    }
    if moved > 0.04 {
        return Some("slides");
    }
    Some("whole")
}

fn median(values: &mut [f64]) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let half = values.len() / 2;
    match values.len() {
        0 => None,
        n if n % 2 == 1 => Some(values[half]),
        _ => Some((values[half - 1] + values[half]) / 2.0),
    }
}

/// How far the video's text goes (`textLimits`), from lines seen on 2 samples or more.
fn text_limits(tracks: &[Track], spacing: f64, tall: f64) -> Option<TextLimits> {
    let seen: Vec<&Track> = tracks.iter().filter(|t| t.seen.len() >= 2).collect();
    if seen.is_empty() {
        return None;
    }
    let low = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        values[(0.1 * values.len() as f64).floor() as usize]
    };
    let holds = seen
        .iter()
        .map(|t| t.last().t - t.first().t + spacing)
        .collect();
    let heights = seen
        .iter()
        .map(|t| {
            let mut hs: Vec<f64> = t.seen.iter().map(|s| s.bx[3]).collect();
            median(&mut hs).unwrap_or(0.0) * tall
        })
        .collect();
    let edges = seen
        .iter()
        .map(|t| {
            t.seen
                .iter()
                .map(|s| {
                    let [x, y, w, h] = s.bx;
                    x.min(y).min(1.0 - x - w).min(1.0 - y - h).max(0.0)
                })
                .fold(f64::INFINITY, f64::min)
        })
        .collect();
    Some(TextLimits {
        hold: round(low(holds), 2),
        height: round(low(heights), 3),
        edge: round(low(edges), 3),
        lines: seen.len(),
    })
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphabetic()).count()
}

/// Short words (1 to 3, mostly letters): a caption shown a few words at a time (`wordLike`).
fn word_like(track: &Track) -> bool {
    let text = normalize(&track.last().s);
    let as_text = String::from_utf16_lossy(&text);
    let count = letters(&as_text);
    let length = text.iter().filter(|&&c| c != u16::from(b' ')).count();
    words(&text) <= 3 && count >= 2 && count as f64 >= 0.6 * length as f64
}

/// The counts, examples, dominant style and lowercase share of how text appears
/// (`classifyReveals`): `(counts, examples, dominant, lowercase, lines)`.
fn classify_reveals(
    tracks: &[Track],
) -> (
    RevealCounts,
    RevealExamples,
    Option<String>,
    Option<f64>,
    usize,
) {
    let mut counts = RevealCounts::default();
    let mut examples = RevealExamples::default();
    let mut add = |style: &str, t: f64| {
        let (count, list) = match style {
            "whole" => (&mut counts.whole, &mut examples.whole),
            "words" => (&mut counts.words, &mut examples.words),
            "letters" => (&mut counts.letters, &mut examples.letters),
            "slides" => (&mut counts.slides, &mut examples.slides),
            _ => (&mut counts.grows, &mut examples.grows),
        };
        *count += 1;
        if list.len() < 3 {
            list.push(round(t, 1));
        }
    };
    let mut ordered: Vec<usize> = (0..tracks.len()).collect();
    ordered.sort_by(|&a, &b| tracks[a].first().t.total_cmp(&tracks[b].first().t));
    let mut in_run: Vec<usize> = Vec::new();
    for index in 0..ordered.len() {
        if !word_like(&tracks[ordered[index]]) {
            continue;
        }
        let mut run = vec![ordered[index]];
        for &after_id in &ordered[index + 1..] {
            let before = &tracks[run[run.len() - 1]];
            let after = &tracks[after_id];
            let gap = after.first().t - before.last().t;
            if gap < -0.01 {
                continue;
            }
            if gap > 0.8 {
                break;
            }
            let (x0, y0) = center(&before.last().bx);
            let (x1, y1) = center(&after.first().bx);
            let ratio = after.first().bx[3] / before.last().bx[3].max(1e-6);
            if (y1 - y0).abs() > 0.03 || (x1 - x0).abs() > 0.05 || ratio > 1.3 || ratio < 0.77 {
                continue;
            }
            if !word_like(after) || same_line(&after.last().s, &before.last().s) {
                break;
            }
            run.push(after_id);
        }
        if run.len() >= 3 {
            for id in run {
                if !in_run.contains(&id) {
                    in_run.push(id);
                    add("words", tracks[id].first().t);
                }
            }
        }
    }
    let (mut lower, mut cased) = (0usize, 0usize);
    for &id in &ordered {
        let text = &tracks[id].last().s;
        lower += text.chars().filter(|c| c.is_lowercase()).count();
        cased += text
            .chars()
            .filter(|c| c.is_lowercase() || c.is_uppercase())
            .count();
        if in_run.contains(&id) {
            continue;
        }
        if let Some(style) = reveal_of(&tracks[id]) {
            add(style, tracks[id].first().t);
        }
    }
    let ranked = [
        ("whole", counts.whole),
        ("words", counts.words),
        ("letters", counts.letters),
        ("slides", counts.slides),
        ("grows", counts.grows),
    ];
    let dominant = (counts.total() > 0).then(|| {
        let most = ranked.iter().map(|r| r.1).max().unwrap_or(0);
        ranked
            .iter()
            .find(|r| r.1 == most)
            .map_or("whole", |r| r.0)
            .to_string()
    });
    let lowercase = (cased >= 8).then(|| round(lower as f64 / cased as f64, 2));
    (counts, examples, dominant, lowercase, tracks.len())
}

/// The text part of the fingerprint from the text samples (`fingerprint` text, dense), over
/// `seconds` measured at `width` x `height`.
pub(crate) fn text_of(samples: &[Sample], seconds: f64, (width, height): (f64, f64)) -> RefText {
    let n = samples.len().max(1) as f64;
    let any = samples
        .iter()
        .filter(|s| s.lines.iter().any(|l| no_spaces(&l.s).len() >= 2))
        .count();
    let big = samples
        .iter()
        .filter(|s| !big_lines(&s.lines, BIG_TEXT).is_empty())
        .count();
    let mut coverage: Vec<f64> = samples
        .iter()
        .map(|s| {
            big_lines(&s.lines, BIG_TEXT)
                .iter()
                .map(|l| l.bx[2] * l.bx[3])
                .sum::<f64>()
        })
        .filter(|v| *v > 0.0)
        .collect();
    let with_text: Vec<&Sample> = samples
        .iter()
        .filter(|s| !big_lines(&s.lines, READABLE_TEXT).is_empty())
        .collect();
    let text_only = with_text.iter().filter(|s| s.plain).count();
    let per_second = round(samples.len() as f64 / seconds.max(1e-6), 1);
    let tracks = track_text(samples);
    let (counts, examples, dominant, lowercase, lines) = classify_reveals(&tracks);
    let tall = if width > 0.0 && height > 0.0 {
        height / width.min(height)
    } else {
        1.0
    };
    RefText {
        share: round(any as f64 / n, 2),
        big_share: round(big as f64 / n, 2),
        on_plain: if with_text.is_empty() {
            0.0
        } else {
            round(text_only as f64 / with_text.len() as f64, 2)
        },
        only_share: round(text_only as f64 / n, 2),
        area: round(median(&mut coverage).unwrap_or(0.0), 3),
        per_second,
        counts,
        examples,
        dominant,
        lowercase,
        lines,
        limits: text_limits(&tracks, 1.0 / per_second.max(1e-6), tall),
    }
}

/// The size a picture is measured at: the long side at most 640, even (`measureSize`).
fn measure_size(width: f64, height: f64) -> (usize, usize) {
    let scale = (MEASURE_SIDE / width.max(height)).min(1.0);
    let even = |value: f64| (2.0 * js_round(value * scale / 2.0)).max(16.0) as usize;
    (even(width), even(height))
}

// ---- the measure --------------------------------------------------------------------------

/// The kino-measure helper when it can read text, else why not (`measureAbilities` text).
/// Its abilities are asked once per helper in this process.
pub(crate) fn text_helper(repo_root: Option<PathBuf>) -> Result<PathBuf, String> {
    if std::env::var("KINO_MEASURE_HELPER").as_deref() == Ok("none") {
        return Err("Apple Vision is turned off (KINO_MEASURE_HELPER=none)".into());
    }
    let Some(helper) = HelperDiscovery::for_current_process(repo_root).resolve(HelperKind::Measure)
    else {
        return Err(if cfg!(target_os = "macos") {
            "the kino-measure helper is not built (npm run desktop:tools, or install the Xcode command line tools)".into()
        } else {
            "reading text in pictures is not on this system yet".into()
        });
    };
    static ABLE: OnceLock<Mutex<HashMap<PathBuf, Result<bool, String>>>> = OnceLock::new();
    let able = ABLE.get_or_init(Mutex::default);
    let known = able
        .lock()
        .ok()
        .and_then(|found| found.get(&helper).cloned());
    let text = known.unwrap_or_else(|| {
        let asked = Command::new(&helper)
            .arg("--abilities")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| e.to_string())
            .and_then(|out| {
                if !out.status.success() {
                    return Err(format!("exit {}", out.status.code().unwrap_or(-1)));
                }
                serde_json::from_slice::<MeasureAbilities>(&out.stdout)
                    .map(|info| info.text)
                    .map_err(|_| "it printed something kino cannot read".to_string())
            });
        if let Ok(mut found) = able.lock() {
            found.insert(helper.clone(), asked.clone());
        }
        asked
    });
    match text {
        Ok(true) => Ok(helper),
        Ok(false) => Err("text recognition is missing".into()),
        Err(why) => Err(format!("the kino-measure helper could not start: {why}")),
    }
}

/// reference_drift's flow on frames kino draws (the original's measureRendered flow): the same
/// kino-measure helper a reference's study runs.
pub(crate) struct HelperFlow {
    pub helper: PathBuf,
}

impl kino_quality::flow::FlowReader for HelperFlow {
    fn session(&self, width: u32, height: u32) -> Option<Box<dyn kino_quality::flow::FlowSession>> {
        let mut read = Command::new(&self.helper);
        read.args([
            "--width",
            &width.to_string(),
            "--height",
            &height.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        crate::audio_peaks::lower_priority(&mut read);
        let mut child = read.spawn().ok()?;
        let (done, watch) = watchdog(vec![child.id()], READ_LIMIT);
        let stdout = child.stdout.take()?;
        let input = child.stdin.take()?;
        // Answers are read as they come, so the helper never waits on a full pipe.
        let answers = std::thread::spawn(move || {
            let mut found: Vec<Option<kino_quality::flow::FlowGrid>> = Vec::new();
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(answer) = serde_json::from_str::<MeasureFrameAnswer>(line.trim()) else {
                    continue;
                };
                let at = answer.i;
                if found.len() <= at {
                    found.resize_with(at + 1, || None);
                }
                found[at] = answer
                    .flow
                    .as_ref()
                    .and_then(kino_quality::flow::FlowGrid::from_json);
            }
            found
        });
        Some(Box::new(HelperFlowSession {
            child,
            input: Some(input),
            answers,
            done,
            watch,
            frame: Vec::new(),
            pairs: 0,
        }))
    }
}

struct HelperFlowSession {
    child: std::process::Child,
    input: Option<std::process::ChildStdin>,
    answers: std::thread::JoinHandle<Vec<Option<kino_quality::flow::FlowGrid>>>,
    done: mpsc::Sender<()>,
    watch: std::thread::JoinHandle<bool>,
    frame: Vec<u8>,
    pairs: usize,
}

impl kino_quality::flow::FlowSession for HelperFlowSession {
    fn pair(&mut self, first: &[u8], second: &[u8]) -> bool {
        let Some(input) = self.input.as_mut() else {
            return false;
        };
        // The helper reads BGRA: the first frame with no job, the second with the flow from it.
        for (jobs, rgba) in [(0u16, first), (MeasureJobs::FLOW, second)] {
            self.frame.clear();
            self.frame.extend(
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|&[r, g, b, a]| [b, g, r, a]),
            );
            if input.write_all(&jobs.to_le_bytes()).is_err()
                || input.write_all(&self.frame).is_err()
            {
                self.input = None;
                return false;
            }
        }
        self.pairs += 1;
        true
    }

    fn finish(mut self: Box<Self>) -> Option<Vec<Option<kino_quality::flow::FlowGrid>>> {
        drop(self.input.take());
        let status = self.child.wait();
        let _ = self.done.send(());
        let stopped = self.watch.join().unwrap_or(true);
        let found = self.answers.join().ok()?;
        if stopped || !status.is_ok_and(|s| s.success()) {
            return None;
        }
        let flows: Vec<_> = (0..self.pairs)
            .map(|pair| found.get(pair * 2 + 1).cloned().flatten())
            .collect();
        flows.iter().any(Option::is_some).then_some(flows)
    }
}

fn lines_of(text: &Value) -> Option<Vec<Line>> {
    let lines = text.as_array()?;
    Some(
        lines
            .iter()
            .filter_map(|line| {
                let bx = line["box"].as_array()?;
                let n = |i: usize| bx.get(i).and_then(Value::as_f64);
                Some(Line {
                    bx: [n(0)?, n(1)?, n(2)?, n(3)?],
                    s: match &line["s"] {
                        Value::String(s) => s.clone(),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    },
                })
            })
            .collect(),
    )
}

/// Stops both processes when the read takes longer than its limit.
fn watchdog(pids: Vec<u32>, limit: Duration) -> (mpsc::Sender<()>, std::thread::JoinHandle<bool>) {
    let (done, wait) = mpsc::channel::<()>();
    let handle = std::thread::spawn(move || {
        if wait.recv_timeout(limit) != Err(mpsc::RecvTimeoutError::Timeout) {
            return false;
        }
        #[cfg(unix)]
        for pid in pids {
            if let Ok(pid) = i32::try_from(pid) {
                // SAFETY: kill only signals the two processes this measure started.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
        true
    });
    (done, handle)
}

/// Maximum keyframes per reference receiving heavy Vision flags
/// (`SALIENCY | FACES | PEOPLE | FOREGROUND`) and `PRINT` in the single-pass stream.
pub(crate) const MAX_HEAVY_KEYFRAMES: usize = 120;

/// Per-keyframe Vision detections extracted in the single-pass 12 fps decode stream.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct VisionKeyframe {
    pub t: f64,
    pub frame_index: usize,
    pub saliency: Vec<[f64; 4]>,
    pub faces: Vec<[f64; 4]>,
    pub people: Vec<[f64; 4]>,
    pub foreground: Vec<[f64; 4]>,
    pub foreground_cover: f64,
    pub feature_print: Option<Vec<f32>>,
}

/// Rich in-memory Vision and optical-flow extraction from the single 12 fps reference pass,
/// consumed directly by `ref_dna` to assemble `RefDna` without extra video decodes.
#[derive(Debug, Clone, Default)]
pub(crate) struct VisionExtract {
    pub fps: f64,
    pub transforms: Vec<kino_quality::flow::FlowTransform>,
    pub frame_lumas: Vec<f64>,
    pub text_samples: Vec<Sample>,
    pub keyframes: Vec<VisionKeyframe>,
    pub cut_feature_sims: Vec<Option<f64>>,
}

/// Raw line emitted by `kino-measure` including `cover` alongside all 7 Vision request outputs.
#[derive(Debug, Clone, Deserialize)]
struct RawMeasureAnswer {
    pub i: usize,
    #[serde(default)]
    pub flow: Option<Value>,
    #[serde(default)]
    pub text: Option<Value>,
    #[serde(default)]
    pub print: Option<Value>,
    #[serde(default)]
    pub saliency: Option<Value>,
    #[serde(default)]
    pub faces: Option<Value>,
    #[serde(default)]
    pub people: Option<Value>,
    #[serde(default)]
    pub foreground: Option<Value>,
    #[serde(default)]
    pub cover: Option<f64>,
    #[serde(default)]
    pub errors: serde_json::Map<String, Value>,
}

/// Reads the text of the first `seconds` of a video (`width` x `height`) with the helper, every
/// 3rd frame of 12 a second. `frames` is how many frames of 12 a second the video has (the cut
/// scan's count), so the measured seconds are the original's (`records.length / SAMPLE_FPS`).
/// Blocking.
pub(crate) fn measure_text(
    file: &Path,
    (width, height): (f64, f64),
    seconds: f64,
    (frames, cuts): (usize, &[f64]),
    helper: Result<PathBuf, String>,
) -> RefFingerprint {
    measure_text_and_vision(file, (width, height), seconds, (frames, cuts), helper).0
}

/// Single-pass 7-flag Apple Vision extraction (`FLOW` @ 12 fps, `TEXT` @ 4 fps,
/// `SALIENCY | FACES | PEOPLE | FOREGROUND` capped at <= 120 keyframes, `PRINT` at shot
/// midpoints and cut boundaries) returning both the compact [`RefFingerprint`] and the full
/// in-memory [`VisionExtract`] for `RefDna` assembly. Blocking.
pub(crate) fn measure_text_and_vision(
    file: &Path,
    (width, height): (f64, f64),
    seconds: f64,
    (frames, cuts): (usize, &[f64]),
    helper: Result<PathBuf, String>,
) -> (RefFingerprint, VisionExtract) {
    let measured = seconds.min(frames as f64 / SAMPLE_FPS);
    let mut print = RefFingerprint {
        version: 1,
        seconds: round(measured, 1),
        vision: serde_json::Map::new(),
        ..RefFingerprint::default()
    };
    let size = measure_size(width, height);
    let mut extract = VisionExtract {
        fps: SAMPLE_FPS,
        ..VisionExtract::default()
    };
    let cuts_in_span: Vec<f64> = cuts.iter().copied().filter(|c| *c < measured).collect();
    let expected_frames = ((measured * SAMPLE_FPS).ceil() as usize).max(frames.min(1200));
    let read = helper.and_then(|helper| {
        read_samples(
            file,
            (width, height),
            seconds,
            expected_frames,
            &cuts_in_span,
            &helper,
        )
    });
    match read {
        Ok(measured_out) => {
            let MeasuredStream {
                samples,
                flows,
                frame_lumas,
                keyframes,
            } = measured_out;
            print.vision.insert("text".into(), json!(true));
            // No frame read stays null text, as the original (`if (samples.length)`).
            print.text = (!samples.is_empty())
                .then(|| text_of(&samples, measured, (size.0 as f64, size.1 as f64)));
            print.text_hits = collect_text_hits(&samples, MAX_TEXT_HITS);
            let dt = 1.0 / SAMPLE_FPS;
            let fsize = (size.0 as f64, size.1 as f64);
            let transforms: Vec<kino_quality::flow::FlowTransform> = flows
                .iter()
                .enumerate()
                .skip(1)
                .filter_map(|(index, flow)| {
                    let t = index as f64 / SAMPLE_FPS;
                    if kino_quality::flow::spans_cut(t, dt, &cuts_in_span) {
                        return Some(kino_quality::flow::FlowTransform::cut(t, dt));
                    }
                    flow.as_ref()
                        .map(|grid| kino_quality::flow::pair_transform(grid, fsize, t, dt))
                })
                .collect();
            let pairs: Vec<kino_quality::flow::FlowPair> = transforms
                .iter()
                .copied()
                .map(|tr| tr.to_flow_pair())
                .collect();
            let flowed = flows.iter().any(Option::is_some);
            print.vision.insert(
                "flow".into(),
                if flowed {
                    json!(true)
                } else {
                    json!("optical flow is missing")
                },
            );
            if flowed {
                (print.motion, print.camera, print.handoff) =
                    kino_quality::flow::flow_facts(&pairs, &cuts_in_span);
            }
            if keyframes.iter().any(|k| !k.saliency.is_empty()) {
                print.vision.insert("saliency".into(), json!(true));
            }
            if keyframes.iter().any(|k| !k.faces.is_empty()) {
                print.vision.insert("faces".into(), json!(true));
            }
            if keyframes.iter().any(|k| !k.people.is_empty()) {
                print.vision.insert("people".into(), json!(true));
            }
            if keyframes
                .iter()
                .any(|k| !k.foreground.is_empty() || k.foreground_cover > 0.0)
            {
                print.vision.insert("foreground".into(), json!(true));
            }
            if keyframes.iter().any(|k| k.feature_print.is_some()) {
                print.vision.insert("print".into(), json!(true));
            }
            extract.cut_feature_sims = compute_cut_feature_sims(&keyframes, &cuts_in_span);
            extract.transforms = transforms;
            extract.frame_lumas = frame_lumas;
            extract.text_samples = samples;
            extract.keyframes = keyframes;
        }
        Err(why) => {
            print.vision.insert("text".into(), json!(why));
        }
    }
    (print, extract)
}

/// Whether a word read from a picture reads as a word: letters that can be said, in a case people
/// write. Stray marks and half-drawn letters come back as "hN" or "lJ4ihnk".
fn reads_as_word(word: &str) -> bool {
    let core = word.trim_matches(|c: char| !c.is_alphanumeric());
    let letters: Vec<char> = (core.chars())
        .filter(|c| !matches!(c, '\'' | '\u{2019}' | '-' | '.' | '&'))
        .collect();
    let bare = (letters.iter().collect::<String>())
        .trim_matches(|c: char| c.is_numeric())
        .to_string();
    let count = bare.chars().count();
    if !bare.chars().all(char::is_alphabetic) || count == 0 {
        return false;
    }
    if !bare.is_ascii() {
        return true;
    }
    if count < 2 {
        return false;
    }
    let caps = bare.chars().all(|c| c.is_ascii_uppercase());
    let low = bare.to_ascii_lowercase();
    let vowel = |c: char| "aeiouy".contains(c);
    if !low.contains(vowel) {
        // NBA and CSS, not hnk.
        return caps && count <= 5;
    }
    // A capital inside a word follows two small letters (YouTube) or opens a name (iPhone).
    let kinds: Vec<bool> = bare.chars().map(|c| c.is_ascii_uppercase()).collect();
    let cased = caps
        || (1..kinds.len()).all(|at| {
            !kinds[at]
                || (at >= 2 && !kinds[at - 1] && !kinds[at - 2])
                || (at == 1 && count >= 4 && (low.starts_with('i') || low.starts_with('e')))
        });
    let run = low.split(vowel).map(str::len).max().unwrap_or(0);
    let tail = low.rsplit(vowel).next().unwrap_or("");
    cased && run <= 5 && !(tail.len() >= 3 && tail.starts_with('h'))
}

/// The hits with only the words that read as words and were read in more than one frame. Numbers
/// stay beside such a word.
pub(crate) fn clear_text(hits: &[TextHit]) -> Vec<TextHit> {
    let key = |word: &str| {
        (word.chars().filter(|c| c.is_alphanumeric()))
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let mut seen: HashMap<String, usize> = HashMap::new();
    for hit in hits {
        let words: HashSet<String> = hit.text.split_whitespace().map(key).collect();
        for word in words {
            *seen.entry(word).or_default() += 1;
        }
    }
    let twice = |word: &str| seen.get(&key(word)).is_some_and(|count| *count >= 2);
    (hits.iter())
        .map(|hit| {
            let words = || hit.text.split_whitespace().filter(|word| twice(word));
            let small = |word: &str| {
                let key = key(word);
                matches!(key.as_str(), "a" | "i")
                    || (!key.is_empty() && key.chars().all(char::is_numeric))
            };
            let text = if words().any(reads_as_word) {
                words()
                    .filter(|word| reads_as_word(word) || small(word))
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                String::new()
            };
            TextHit {
                text,
                ..hit.clone()
            }
        })
        .collect()
}

/// Keep a bounded list of sampled OCR hits (and plain-frame markers) for auto Reel Study labeling.
fn collect_text_hits(samples: &[Sample], limit: usize) -> Vec<TextHit> {
    if limit == 0 {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let step = (samples.len() / limit.max(1)).max(1);
    for (idx, sample) in samples.iter().enumerate() {
        let joined: String = sample
            .lines
            .iter()
            .map(|l| l.s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if joined.is_empty() && !(sample.plain && idx % step == 0) {
            continue;
        }
        let text: String = joined.chars().take(64).collect();
        hits.push(TextHit {
            t: round(sample.t, 2),
            text,
            plain: sample.plain,
        });
        if hits.len() >= limit {
            break;
        }
    }
    hits
}

/// Output of the single-pass 7-flag Vision stream over the reference video.
struct MeasuredStream {
    samples: Vec<Sample>,
    flows: Vec<Option<kino_quality::flow::FlowGrid>>,
    frame_lumas: Vec<f64>,
    keyframes: Vec<VisionKeyframe>,
}

/// Schedule frame indices for heavy Vision flags (`SALIENCY | FACES | PEOPLE | FOREGROUND`) and
/// `PRINT` within `<= MAX_HEAVY_KEYFRAMES` (120) each: shot midpoints first, then 1 fps fill for
/// heavy flags, and shot midpoints + cut-boundary pairs (`cut - 2`, `cut + 2`) for `PRINT`.
pub(crate) fn schedule_vision_keyframes(
    total_frames: usize,
    cuts: &[f64],
    fps: f64,
) -> (HashSet<usize>, HashSet<usize>) {
    if total_frames == 0 || fps <= 0.0 {
        return (HashSet::new(), HashSet::new());
    }
    let last = total_frames.saturating_sub(1);
    let mut edges = Vec::with_capacity(cuts.len() + 2);
    edges.push(0.0);
    let dur_s = total_frames as f64 / fps;
    for &c in cuts {
        if c.is_finite() && c > 0.02 && c < dur_s - 0.02 {
            edges.push(c);
        }
    }
    edges.push(dur_s);
    edges.sort_by(f64::total_cmp);

    let mut midpoints: Vec<usize> = edges
        .windows(2)
        .map(|w| (((w[0] + w[1]) * 0.5 * fps).round() as usize).min(last))
        .collect();
    midpoints.sort_unstable();
    midpoints.dedup();

    let mut heavy = HashSet::new();
    // 1. Prioritize shot midpoints (evenly thinned if > MAX_HEAVY_KEYFRAMES).
    if midpoints.len() <= MAX_HEAVY_KEYFRAMES {
        heavy.extend(midpoints.iter().copied());
    } else {
        for i in 0..MAX_HEAVY_KEYFRAMES {
            let pick = (i * (midpoints.len() - 1)) / (MAX_HEAVY_KEYFRAMES - 1);
            heavy.insert(midpoints[pick]);
        }
    }
    // 2. Fill remaining budget up to MAX_HEAVY_KEYFRAMES at <= 1 fps.
    let one_fps_step = fps.round().max(1.0) as usize;
    let one_fps_candidates: Vec<usize> = (0..total_frames)
        .step_by(one_fps_step)
        .filter(|idx| !heavy.contains(idx))
        .collect();
    let room = MAX_HEAVY_KEYFRAMES.saturating_sub(heavy.len());
    if one_fps_candidates.len() <= room {
        heavy.extend(one_fps_candidates);
    } else if room > 0 {
        for i in 0..room {
            let pick = (i * (one_fps_candidates.len() - 1)) / (room.saturating_sub(1).max(1));
            heavy.insert(one_fps_candidates[pick]);
        }
    }

    // PRINT at shot midpoints + +/-2 frame pairs around cuts (capped at MAX_HEAVY_KEYFRAMES).
    let mut prints = HashSet::new();
    let mut cut_pairs = Vec::new();
    for &c in cuts {
        if c.is_finite() && c > 0.02 && c < dur_s - 0.02 {
            let center = (c * fps).round() as usize;
            let pre = center.saturating_sub(2).min(last);
            let post = (center + 2).min(last);
            cut_pairs.push((pre, post));
        }
    }
    let max_cut_pairs = (MAX_HEAVY_KEYFRAMES / 3).max(1);
    if cut_pairs.len() <= max_cut_pairs {
        for (pre, post) in cut_pairs {
            prints.insert(pre);
            prints.insert(post);
        }
    } else {
        for i in 0..max_cut_pairs {
            let pick = (i * (cut_pairs.len() - 1)) / (max_cut_pairs - 1).max(1);
            let (pre, post) = cut_pairs[pick];
            prints.insert(pre);
            prints.insert(post);
        }
    }
    let print_room = MAX_HEAVY_KEYFRAMES.saturating_sub(prints.len());
    if midpoints.len() <= print_room {
        prints.extend(midpoints);
    } else if print_room > 0 {
        for i in 0..print_room {
            let pick = (i * (midpoints.len() - 1)) / (print_room.saturating_sub(1).max(1));
            prints.insert(midpoints[pick]);
        }
    }

    (heavy, prints)
}

fn mean_luma_bgra(frame: &[u8], w: usize, h: usize) -> f64 {
    if w == 0 || h == 0 || frame.len() < w * h * 4 {
        return 0.0;
    }
    let step = ((w.min(h)) / 64).max(1);
    let (mut sum, mut count) = (0.0, 0usize);
    for y in (0..h).step_by(step) {
        for x in (0..w).step_by(step) {
            let at = (y * w + x) * 4;
            let b = f64::from(frame[at]);
            let g = f64::from(frame[at + 1]);
            let r = f64::from(frame[at + 2]);
            sum += (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
            count += 1;
        }
    }
    if count > 0 { sum / count as f64 } else { 0.0 }
}

fn boxes_of(value: Option<&Value>) -> Vec<[f64; 4]> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            let arr = item
                .as_array()
                .or_else(|| item.get("box").and_then(Value::as_array))?;
            let n = |i: usize| arr.get(i).and_then(Value::as_f64);
            Some([n(0)?, n(1)?, n(2)?, n(3)?])
        })
        .collect()
}

pub(crate) fn decode_feature_print(value: &Value) -> Option<Vec<f32>> {
    let b64 = value.get("b64").and_then(Value::as_str)?;
    let bytes = BASE64_STANDARD.decode(b64).ok()?;
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("f32");
    let vec: Vec<f32> = if kind == "f64" {
        bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| f64::from_le_bytes(*chunk) as f32)
            .collect()
    } else {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect()
    };
    (!vec.is_empty()).then_some(vec)
}

pub(crate) fn feature_print_cosine(a: &[f32], b: &[f32]) -> Option<f64> {
    if a.is_empty() || a.len() != b.len() {
        return None;
    }
    let (mut dot, mut na, mut nb) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (&x, &y) in a.iter().zip(b.iter()) {
        let (xf, yf) = (f64::from(x), f64::from(y));
        dot += xf * yf;
        na += xf * xf;
        nb += yf * yf;
    }
    let denom = (na * nb).sqrt();
    if denom <= 1e-12 || !denom.is_finite() {
        None
    } else {
        Some((dot / denom).clamp(-1.0, 1.0))
    }
}

fn compute_cut_feature_sims(keyframes: &[VisionKeyframe], cuts: &[f64]) -> Vec<Option<f64>> {
    let printed: Vec<(f64, &[f32])> = keyframes
        .iter()
        .filter_map(|k| Some((k.t, k.feature_print.as_deref()?)))
        .collect();
    if printed.is_empty() {
        return vec![None; cuts.len()];
    }
    cuts.iter()
        .map(|&cut| {
            let before = printed
                .iter()
                .filter(|(t, _)| *t < cut - 1e-3 && cut - *t <= 0.55)
                .min_by(|a, b| (cut - a.0).total_cmp(&(cut - b.0)))?;
            let after = printed
                .iter()
                .filter(|(t, _)| *t > cut + 1e-3 && *t - cut <= 0.55)
                .min_by(|a, b| (a.0 - cut).total_cmp(&(b.0 - cut)))?;
            feature_print_cosine(before.1, after.1)
        })
        .collect()
}

fn read_samples(
    file: &Path,
    (width, height): (f64, f64),
    seconds: f64,
    expected_frames: usize,
    cuts: &[f64],
    helper: &Path,
) -> Result<MeasuredStream, String> {
    let (w, h) = measure_size(width, height);
    let mut decode = Command::new(kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path);
    decode
        .args(["-hide_banner", "-nostdin", "-v", "error", "-t"])
        .arg(seconds.to_string())
        .arg("-i")
        .arg(file)
        .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
        .arg(format!(
            "fps={SAMPLE_FPS},scale={w}:{h}:flags=area,format=bgra"
        ))
        .args(["-f", "rawvideo", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::audio_peaks::lower_priority(&mut decode);
    let mut decode = decode
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let mut read = Command::new(helper);
    read.args(["--width", &w.to_string(), "--height", &h.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::audio_peaks::lower_priority(&mut read);
    let mut reader = match read.spawn() {
        Ok(child) => child,
        Err(e) => {
            let _ = decode.kill();
            let _ = decode.wait();
            return Err(format!("the kino-measure helper stopped: {e}"));
        }
    };
    let (done, watch) = watchdog(vec![decode.id(), reader.id()], READ_LIMIT);
    let stdout = reader.stdout.take();
    let answers = std::thread::spawn(move || {
        let mut found: Vec<Option<RawMeasureAnswer>> = Vec::new();
        let mut unreadable = false;
        if let Some(stdout) = stdout {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<RawMeasureAnswer>(line.trim()) {
                    Ok(answer) => {
                        let at = answer.i;
                        if found.len() <= at {
                            found.resize_with(at + 1, || None);
                        }
                        found[at] = Some(answer);
                    }
                    Err(_) => unreadable = true,
                }
            }
        }
        (found, unreadable)
    });
    let stderr = reader.stderr.take();
    let said = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut text);
        }
        text.trim().lines().last().unwrap_or_default().to_string()
    });
    let (heavy_frames, print_frames) =
        schedule_vision_keyframes(expected_frames.max(1), cuts, SAMPLE_FPS);
    // Single pass @ 12 fps: FLOW on every frame > 0, TEXT every 3rd frame (4 fps),
    // SALIENCY|FACES|PEOPLE|FOREGROUND on <= 120 keyframes, PRINT on shot midpoints & cut pairs.
    let mut plain = Vec::new();
    let mut frame_lumas = Vec::with_capacity(expected_frames.min(1200));
    let mut frames = 0usize;
    let mut frame = vec![0u8; w * h * 4];
    if let (Some(mut picture), Some(mut input)) = (decode.stdout.take(), reader.stdin.take()) {
        while picture.read_exact(&mut frame).is_ok() {
            frame_lumas.push(mean_luma_bgra(&frame, w, h));
            let mut jobs = if frames > 0 { MeasureJobs::FLOW } else { 0 };
            if frames.is_multiple_of(TEXT_EVERY) {
                plain.push(kino_quality::flow::plain_frame(&frame, w, h, true));
                jobs |= MeasureJobs::TEXT;
            }
            if heavy_frames.contains(&frames) {
                jobs |= MeasureJobs::SALIENCY
                    | MeasureJobs::FACES
                    | MeasureJobs::PEOPLE
                    | MeasureJobs::FOREGROUND;
            }
            if print_frames.contains(&frames) {
                jobs |= MeasureJobs::PRINT;
            }
            frames += 1;
            if input.write_all(&jobs.to_le_bytes()).is_err() || input.write_all(&frame).is_err() {
                break;
            }
        }
    }
    let _ = decode.wait();
    let status = reader.wait();
    let _ = done.send(());
    let stopped = watch.join().unwrap_or(false);
    let (found, unreadable) = answers.join().unwrap_or_default();
    let said = said.join().unwrap_or_default();
    if stopped {
        return Err(format!(
            "the kino-measure helper stopped: it took longer than {} s",
            READ_LIMIT.as_secs()
        ));
    }
    match status {
        Ok(status) if !status.success() => {
            let why = if said.is_empty() {
                format!("exit {}", status.code().unwrap_or(-1))
            } else {
                said
            };
            return Err(format!("the kino-measure helper stopped: {why}"));
        }
        Err(e) => return Err(format!("the kino-measure helper stopped: {e}")),
        Ok(_) if unreadable => {
            return Err(
                "the kino-measure helper stopped: the helper printed a line kino cannot read"
                    .into(),
            );
        }
        Ok(_) => {}
    }
    let mut failure = None;
    let mut samples = Vec::new();
    for (sample, is_plain) in plain.into_iter().enumerate() {
        let index = sample * TEXT_EVERY;
        let answer = found.get(index).and_then(Option::as_ref);
        if let Some(why) = answer.and_then(|a| a.errors.get("text")) {
            failure.get_or_insert_with(|| {
                why.as_str().map_or_else(|| why.to_string(), str::to_string)
            });
        }
        if let Some(lines) = answer.and_then(|a| a.text.as_ref()).and_then(lines_of) {
            samples.push(Sample {
                t: index as f64 / SAMPLE_FPS,
                lines,
                plain: is_plain,
            });
        }
    }
    let flows = (0..frames)
        .map(|index| {
            let answer = found.get(index).and_then(Option::as_ref)?;
            kino_quality::flow::FlowGrid::from_json(answer.flow.as_ref()?)
        })
        .collect();
    let mut keyframes = Vec::new();
    for index in 0..frames {
        if !heavy_frames.contains(&index) && !print_frames.contains(&index) {
            continue;
        }
        let Some(answer) = found.get(index).and_then(Option::as_ref) else {
            continue;
        };
        let saliency = boxes_of(answer.saliency.as_ref());
        let faces = boxes_of(answer.faces.as_ref());
        let people = boxes_of(answer.people.as_ref());
        let foreground = boxes_of(answer.foreground.as_ref());
        let foreground_cover = answer.cover.unwrap_or(0.0).clamp(0.0, 1.0);
        let feature_print = answer.print.as_ref().and_then(decode_feature_print);
        if !saliency.is_empty()
            || !faces.is_empty()
            || !people.is_empty()
            || !foreground.is_empty()
            || foreground_cover > 0.0
            || feature_print.is_some()
        {
            keyframes.push(VisionKeyframe {
                t: index as f64 / SAMPLE_FPS,
                frame_index: index,
                saliency,
                faces,
                people,
                foreground,
                foreground_cover,
                feature_print,
            });
        }
    }
    match failure {
        Some(why) if samples.is_empty() => Err(format!("Vision could not: {why}")),
        _ => Ok(MeasuredStream {
            samples,
            flows,
            frame_lumas,
            keyframes,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(x: f64, y: f64, w: f64, h: f64, s: &str) -> Line {
        Line {
            bx: [x, y, w, h],
            s: s.into(),
        }
    }

    fn sample(t: f64, lines: Vec<Line>) -> Sample {
        Sample {
            t,
            lines,
            plain: false,
        }
    }

    /// Text track and reveal counting cases: a title in place, a line typed on, and a
    /// caption that swaps words.
    #[test]
    fn only_words_that_read_as_words_and_stay_are_kept() {
        let hits = |texts: &[&str]| -> Vec<String> {
            let hits: Vec<TextHit> = (texts.iter().enumerate())
                .map(|(i, text)| TextHit {
                    t: i as f64 * 0.25,
                    text: text.to_string(),
                    plain: true,
                })
                .collect();
            clear_text(&hits).into_iter().map(|hit| hit.text).collect()
        };
        let noise = [
            "hN", "hN", "hlk", "hlk", "'A hnk", "'A hnk", ".L Thnk", ".L Thnk", ".lJ4ihnk",
            ".lJ4ihnk", ".hiihlk", ".hiihlk",
        ];
        assert_eq!(hits(&noise), [""; 12]);
        let title = "Made by a friend, 3 YouTube tips";
        assert_eq!(hits(&["Mxde", title, title]), ["", title, title]);
        assert_eq!(hits(&["Strengths", "NBA", "NBA"]), ["", "NBA", "NBA"]);
        assert_eq!(
            hits(&["\u{6771}\u{4eac}", "\u{6771}\u{4eac}"])
                .concat()
                .chars()
                .count(),
            4
        );
    }

    #[test]
    fn text_tracks_and_reveals_count_as_the_original() {
        assert!(same_line("Hello world", "hello worl"));
        assert!(same_line("HELLO", "Hell"));
        assert!(!same_line("one", "two"));
        let title = |t| sample(t, vec![line(0.3, 0.4, 0.4, 0.1, "BIG TITLE")]);
        let typed = ["Mak", "Make it", "Make it move"];
        let mut samples: Vec<Sample> = (0..4).map(|i| title(f64::from(i) * 0.25)).collect();
        for (i, words) in typed.iter().enumerate() {
            samples.push(sample(
                2.0 + i as f64 * 0.25,
                vec![line(0.1, 0.1, 0.3, 0.05, words)],
            ));
        }
        for (i, word) in ["one", "two", "three"].iter().enumerate() {
            samples.push(sample(
                4.0 + i as f64 * 0.25,
                vec![line(0.45, 0.8, 0.1, 0.05, word)],
            ));
        }
        let text = text_of(&samples, 10.0, (640.0, 360.0));
        let counts = &text.counts;
        // Expected counts for these samples: whole 1, words 4 (the run's words first);
        // lowercase 0.69; limits hold 1.5, height 0.05, edge 0.1, 2 lines.
        assert_eq!(
            (counts.whole, counts.words, counts.letters),
            (1, 4, 0),
            "{text:?}"
        );
        assert_eq!(text.examples.words, vec![4.0, 4.3, 4.5]);
        assert_eq!(text.examples.whole, vec![0.0]);
        assert_eq!(text.dominant.as_deref(), Some("words"));
        assert_eq!(text.lowercase, Some(0.69));
        assert_eq!((text.share, text.per_second, text.lines), (1.0, 1.0, 5));
        let limits = text.limits.expect("limits");
        let measured = (limits.hold, limits.height, limits.edge, limits.lines);
        assert_eq!(measured, (1.5, 0.05, 0.1, 2));
        let print = RefFingerprint {
            version: 1,
            seconds: 10.0,
            text: Some(RefText {
                counts: RevealCounts {
                    whole: 1,
                    words: 3,
                    letters: 1,
                    ..RevealCounts::default()
                },
                ..RefText::default()
            }),
            ..RefFingerprint::default()
        };
        assert_eq!(print.entrances_per_10s(), Some(5.0));
        let plain_frame = |bytes: &[u8]| kino_quality::flow::plain_frame(bytes, 320, 180, true);
        assert!(plain_frame(&vec![40u8; 320 * 180 * 4]));
        let noisy: Vec<u8> = (0..320 * 180 * 4).map(|i| ((i * 37) % 251) as u8).collect();
        assert!(!plain_frame(&noisy));
        // Motion classification (pair motion, camera movement, and cut handoff) from
        // flow grids at 12 a second: a still second, then a pan of 4 px a frame, a cut at 1.5 s.
        use kino_quality::flow::{FlowGrid, PairKind, flow_facts, pair_motion, spans_cut};
        let grid = |u: f64| FlowGrid {
            cols: 16,
            rows: 9,
            u: vec![u; 144],
            v: vec![0.0; 144],
        };
        let (dt, cuts) = (1.0 / 12.0, [1.5]);
        let pairs: Vec<_> = (1..24)
            .map(|i| {
                let t = f64::from(i) / 12.0;
                if spans_cut(t, dt, &cuts) {
                    return kino_quality::flow::FlowPair {
                        t,
                        dt: None,
                        speed: 0.0,
                        kind: PairKind::Cut,
                    };
                }
                pair_motion(
                    &grid(if t <= 1.0 { 0.0 } else { 4.0 }),
                    (640.0, 360.0),
                    t,
                    dt,
                )
            })
            .collect();
        assert_eq!(pairs[11].kind, PairKind::Still);
        assert_eq!(pairs[12].kind, PairKind::Camera);
        let (motion, camera, handoff) = flow_facts(&pairs, &cuts);
        let motion = motion.expect("motion");
        // 12 still pairs of 21 (the two pairs touching the cut frame at 1.5 s are left out); the
        // still run from 0 to 1 s.
        assert_eq!(
            (motion.still_share, motion.longest_still.seconds),
            (0.57, 1.0)
        );
        assert_eq!(camera.expect("camera").moving, 0.43);
        // 4 px a frame over a 734 px diagonal is 0.065 a second: the cut lands in motion.
        let handoff = handoff.expect("handoff");
        assert_eq!((handoff.cuts, handoff.in_motion), (1, 1));
    }

    #[test]
    fn vision_keyframe_schedule_respects_120_frame_cap_and_decodes_feature_prints() {
        // 90 s @ 12 fps = 1080 frames with 180 rapid cuts: both heavy and print sets stay <= 120.
        let cuts: Vec<f64> = (1..=180).map(|i| f64::from(i) * 0.48).collect();
        let (heavy, prints) = schedule_vision_keyframes(1080, &cuts, 12.0);
        assert!(!heavy.is_empty() && heavy.len() <= MAX_HEAVY_KEYFRAMES);
        assert!(!prints.is_empty() && prints.len() <= MAX_HEAVY_KEYFRAMES);

        // Short 6 s clip with 2 cuts includes shot midpoints and cut-boundary pairs.
        let (heavy_short, prints_short) = schedule_vision_keyframes(72, &[2.0, 4.0], 12.0);
        assert!(heavy_short.contains(&12)); // midpoint of 0..2s = 1.0s = frame 12
        assert!(heavy_short.contains(&36)); // midpoint of 2..4s = 3.0s = frame 36
        assert!(prints_short.contains(&22) && prints_short.contains(&26)); // +/-2 around frame 24

        // Feature print base64 f32 roundtrip + cosine similarity.
        let bytes_a: Vec<u8> = [1.0f32, 0.0, 0.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let bytes_b: Vec<u8> = [0.0f32, 1.0, 0.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let pa = decode_feature_print(&json!({
            "type": "f32",
            "n": 4,
            "b64": BASE64_STANDARD.encode(&bytes_a),
        }))
        .expect("decode a");
        let pb = decode_feature_print(&json!({
            "type": "f32",
            "n": 4,
            "b64": BASE64_STANDARD.encode(&bytes_b),
        }))
        .expect("decode b");
        assert!((feature_print_cosine(&pa, &pa).unwrap() - 1.0).abs() < 1e-6);
        assert!(feature_print_cosine(&pa, &pb).unwrap().abs() < 1e-6);
    }
}
