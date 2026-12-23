//! What plays on the song's strong cues (its drop and section starts) and on the story's (the payoff
//! and the longest shot). For each cue, the shot on it and
//! whether that stretch of its file was already shown earlier in the edit (same file, by file time,
//! so speed and reverse count), and, when it was, the unused scanned shots whose tags (light,
//! subject size, face) differ most from what was shown. Also each file that fills over half the
//! edit. Facts only: no finding, nothing moved.

use serde_json::{Map, Value, json};

use super::round_to;

/// A file stretch within this many file seconds of an earlier one continues it.
pub(crate) const NEAR_SECONDS: f64 = 1.0;
/// A file that fills more than this share of the edit's runtime is named.
pub(crate) const TAKE_SHARE: f64 = 0.5;
/// Unused scanned shots listed on a cue whose shot was seen before.
pub(crate) const FRESH_MOST: usize = 3;
/// Cues listed (the drop first, then the earliest section starts).
pub(crate) const CUES_MOST: usize = 4;
/// Earlier stretches named on one line (the latest ones; the rest are counted).
pub const SEEN_MOST: usize = 3;
/// A shot that started more than this before the cue was already on screen: no cut on the cue.
pub const ON_CUE_SECONDS: f64 = 0.1;

const EPS: f64 = 1e-3;

/// One shot in edit time: its file (a key, `None` for no footage) and how the file plays.
pub struct CueSpan<'a> {
    pub at: f64,
    pub end: f64,
    /// `label`, or `shot {n}`.
    pub label: String,
    pub name: Option<String>,
    pub file: Option<String>,
    /// The file second played at edit time `t`.
    pub file_at: Box<dyn Fn(f64) -> f64 + 'a>,
    /// A picture: the same file before "shows again".
    pub still: bool,
    /// `{light, size, face}` when the shot was scanned.
    pub tags: Option<Value>,
}

/// A cue: `(at, kind)`.
pub type Cue = (f64, String);

/// One cue row.
#[derive(Debug, Clone, PartialEq)]
pub struct CueRow {
    pub at: f64,
    pub kind: String,
    pub shot: Option<String>,
    pub name: Option<String>,
    /// The file stretch the cue's shot plays from the cue on, low to high.
    pub file: Option<[f64; 2]>,
    /// File seconds of that stretch already shown before the cue.
    pub shared: f64,
    /// The file gap to the closest earlier stretch within `NEAR_SECONDS`, when none overlaps.
    pub near: Option<f64>,
    /// The edit times of those earlier stretches.
    pub seen_at: Vec<[f64; 2]>,
    /// The shot's start when it began over `ON_CUE_SECONDS` before the cue (no cut on it).
    pub since: Option<f64>,
    /// The unused scanned shots that differ most from what was shown, each with its `far`.
    pub fresh: Vec<Value>,
    pub still: bool,
}

/// A file that fills over half the edit.
#[derive(Debug, Clone, PartialEq)]
pub struct CueTake {
    pub name: Option<String>,
    pub seconds: f64,
    pub share: f64,
}

/// `cueShows`: the rows and the takes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CueFacts {
    pub cues: Vec<CueRow>,
    pub takes: Vec<CueTake>,
}

impl CueFacts {
    /// The original's JSON shape (`seenAt`, `fresh`, `takes: [{name, seconds, share}]`).
    #[must_use]
    pub fn to_value(&self) -> Value {
        let cues: Vec<Value> = self
            .cues
            .iter()
            .map(|row| {
                json!({
                    "at": row.at, "kind": row.kind, "shot": row.shot, "name": row.name,
                    "file": row.file, "shared": row.shared, "near": row.near,
                    "seenAt": row.seen_at, "since": row.since, "fresh": row.fresh,
                    "still": row.still,
                })
            })
            .collect();
        let takes: Vec<Value> = self
            .takes
            .iter()
            .map(|take| json!({"name": take.name, "seconds": take.seconds, "share": take.share}))
            .collect();
        json!({"cues": cues, "takes": takes})
    }
}

/// The file stretch a span plays between edit times `from` and `to`, low to high.
fn file_range(span: &CueSpan<'_>, from: f64, to: f64) -> [f64; 2] {
    let (a, b) = ((span.file_at)(from), (span.file_at)(to));
    [a.min(b), a.max(b)]
}

/// Merged length of `[lo, hi]` ranges.
fn union_length(ranges: &[[f64; 2]]) -> f64 {
    let mut sorted: Vec<[f64; 2]> = ranges
        .iter()
        .copied()
        .filter(|r| r[1] - r[0] > EPS)
        .collect();
    sorted.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let (mut total, mut end) = (0.0, f64::NEG_INFINITY);
    for [lo, hi] in sorted {
        if hi <= end {
            continue;
        }
        total += hi - lo.max(end);
        end = hi;
    }
    total
}

/// Evaluates JSON value truthiness (false, null, 0, NaN, and empty string are falsy).
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0 && !v.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// The mean tags of the shown spans before `at`: `[light, size, face]` (face: share of tagged
/// spans with a face), each `None` when no shown span measured it.
fn shown_profile(spans: &[&CueSpan<'_>], at: f64) -> [Option<f64>; 3] {
    let tagged: Vec<&Value> = spans
        .iter()
        .filter(|span| span.at < at - EPS)
        .filter_map(|span| span.tags.as_ref().filter(|tags| truthy(tags)))
        .collect();
    let mean = |key: &str, face: bool| {
        let values: Vec<f64> = tagged
            .iter()
            .map(|tags| &tags[key])
            .filter(|value| !value.is_null())
            .filter_map(|value| {
                if face {
                    Some(if truthy(value) { 1.0 } else { 0.0 })
                } else {
                    value.as_f64()
                }
            })
            .collect();
        (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
    };
    [
        mean("light", false),
        mean("size", false),
        mean("face", true),
    ]
}

/// How far a scanned shot's tags sit from the profile, 0 to 1 (the mean over the tags both have),
/// or `None` when they share none.
fn distance(tags: &Value, [light, size, face]: [Option<f64>; 3]) -> Option<f64> {
    let mut parts = Vec::new();
    if let (Some(value), Some(mean)) = (tags["light"].as_f64(), light) {
        parts.push((value - mean).abs() / 255.0);
    }
    if let (Some(value), Some(mean)) = (tags["size"].as_f64(), size) {
        parts.push((value - mean).abs() / 100.0);
    }
    if let (Some(value), Some(mean)) = (tags["face"].as_bool(), face) {
        parts.push((if value { 1.0 } else { 0.0 } - mean).abs());
    }
    (!parts.is_empty()).then(|| parts.iter().sum::<f64>() / parts.len() as f64)
}

/// The unused scanned shots (`pool`, `[{label, tags}]`) that differ most from what played before
/// `at`, farthest first.
fn fresh_shots(ordered: &[&CueSpan<'_>], at: f64, pool: &[Value]) -> Vec<Value> {
    let profile = shown_profile(ordered, at);
    let mut found: Vec<(f64, Value)> = pool
        .iter()
        .filter_map(|entry| {
            let tags = entry.get("tags").filter(|tags| !tags.is_null());
            let far = distance(tags.unwrap_or(&Value::Null), profile)?;
            let mut out = entry.as_object().cloned().unwrap_or_else(Map::new);
            out.insert("far".into(), json!(far));
            Some((far, Value::Object(out)))
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found
        .into_iter()
        .take(FRESH_MOST)
        .map(|(_, entry)| entry)
        .collect()
}

/// `cueShows`: for each cue (at most `CUES_MOST` song cues, the drop first, then every story cue,
/// one joining a song cue it falls on), the shot on it and what of its file was shown before;
/// `seconds` is the edit's runtime, `pool` the unused scanned shots.
#[must_use]
pub fn cue_shows(
    spans: &[CueSpan<'_>],
    cues: &[Cue],
    story: &[Cue],
    seconds: f64,
    pool: &[Value],
) -> CueFacts {
    let mut ordered: Vec<&CueSpan<'_>> = spans.iter().collect();
    ordered.sort_by(|a, b| a.at.total_cmp(&b.at));
    let drop = cues.iter().filter(|c| c.1.contains("drop"));
    let rest = cues.iter().filter(|c| !c.1.contains("drop"));
    let mut chosen: Vec<Cue> = drop.chain(rest).take(CUES_MOST).cloned().collect();
    for cue in story {
        match chosen
            .iter_mut()
            .find(|other| (other.0 - cue.0).abs() <= ON_CUE_SECONDS)
        {
            Some(same) => same.1 = format!("{} and {}", same.1, cue.1),
            None => chosen.push(cue.clone()),
        }
    }
    chosen.sort_by(|a, b| a.0.total_cmp(&b.0));
    let rows = chosen
        .into_iter()
        .map(|(at, kind)| {
            // The latest-starting span on the cue: the last cut before it.
            let on = ordered
                .iter()
                .rev()
                .find(|span| span.at <= at + EPS && span.end > at + EPS)
                .copied();
            let since = on
                .filter(|span| span.at < at - ON_CUE_SECONDS)
                .map(|span| span.at);
            let mut row = CueRow {
                at,
                kind,
                shot: on.map(|span| span.label.clone()),
                name: on.and_then(|span| span.name.clone()),
                file: None,
                shared: 0.0,
                near: None,
                seen_at: Vec::new(),
                since,
                fresh: Vec::new(),
                still: on.is_some_and(|span| span.still),
            };
            let Some(on) = on.filter(|span| span.file.as_deref().is_some_and(|f| !f.is_empty()))
            else {
                return row;
            };
            let [lo, hi] = file_range(on, at, on.end);
            row.file = Some([lo, hi]);
            let mut overlaps = Vec::new();
            for other in &ordered {
                if std::ptr::eq(*other, on) || other.file != on.file || other.at >= at - EPS {
                    continue;
                }
                let until = other.end.min(at);
                // A still has no file time: the same picture shown before is seen again.
                if on.still || other.still {
                    row.still = true;
                    row.seen_at.push([other.at, until]);
                    continue;
                }
                let [a, b] = file_range(other, other.at, until);
                let overlap = [lo.max(a), hi.min(b)];
                let gap = (a - hi).max(lo - b);
                if overlap[1] - overlap[0] > EPS {
                    overlaps.push(overlap);
                } else if gap <= NEAR_SECONDS {
                    let gap = gap.max(0.0);
                    row.near = Some(row.near.map_or(gap, |near| near.min(gap)));
                } else {
                    continue;
                }
                row.seen_at.push([other.at, until]);
            }
            row.shared = round_to(union_length(&overlaps), 2);
            if row.shared > 0.0 {
                row.near = None;
            }
            if !row.seen_at.is_empty() || since.is_some() {
                row.fresh = fresh_shots(&ordered, at, pool);
            }
            row
        })
        .collect();
    // Each file's runtime: the union of its spans' edit times (two layers of one file at once
    // count once).
    let mut by_file: Vec<(String, Option<String>, Vec<[f64; 2]>)> = Vec::new();
    for span in &ordered {
        let Some(file) = span.file.as_ref().filter(|f| !f.is_empty()) else {
            continue;
        };
        let time = [
            span.at.max(0.0),
            span.end.min(if seconds != 0.0 && !seconds.is_nan() {
                seconds
            } else {
                span.end
            }),
        ];
        match by_file.iter_mut().find(|entry| &entry.0 == file) {
            Some(entry) => entry.2.push(time),
            None => by_file.push((file.clone(), span.name.clone(), vec![time])),
        }
    }
    let takes = if seconds > 0.0 {
        by_file
            .into_iter()
            .map(|(_, name, times)| {
                let length = union_length(&times);
                CueTake {
                    name,
                    seconds: length,
                    share: length / seconds,
                }
            })
            .filter(|take| take.share > TAKE_SHARE)
            .collect()
    } else {
        Vec::new()
    };
    CueFacts { cues: rows, takes }
}
