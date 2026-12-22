//! Reads a YouTube reference's public "most replayed" heatmap graph:
//! kept with the reference, read as humps, and lined up with what kino measured at those seconds.
//! Facts only: nothing here feeds a check, a score, a default or a rule.
//!
//! The graph comes from yt-dlp's page read of the video (`--dump-json`, nothing downloaded, with
//! the same private arguments as every yt-dlp run: no config, cookies or cache, yt-dlp's own user
//! agent). It is asked once per reference (`replayAt`), never for a file on this Mac, never offline
//! or in the pause after YouTube's bot check, and a read waits for it at most 10 s.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The fewest and most parts a graph may have (the page sends 100).
const MIN_PARTS: usize = 20;
const MAX_PARTS: usize = 200;
/// A hump must stand this far above the graph's median to be named. A starting guess, printed.
const HUMP_RISE: f64 = 0.1;
/// At most this many humps are named (the start's, if any, comes apart from them).
const MAX_HUMPS: usize = 3;
/// How long a reference read waits for the graph (`REPLAY_WAIT_MS`).
const REPLAY_WAIT: Duration = Duration::from_secs(10);
/// The fixed caveat printed under the humps.
const CAVEAT: &str = "each video's graph is scaled to itself (not comparable across videos), nobody publishes how it is computed, and a hump can be a part people liked or one they did not understand.";

/// A graph as kept: how long it spans and one 0..1 number a part, 3 decimals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Replay {
    pub seconds: f64,
    pub values: Vec<f64>,
}

/// `Number(value.toFixed(places))`.
fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

fn median(numbers: &[f64]) -> f64 {
    let mut sorted = numbers.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

/// yt-dlp's heatmap (`[{start_time, end_time, value}]`) as a graph, or None when the video has
/// none, or it is not a graph of 20 to 200 parts from second 0 with values from 0 to 1.
pub(crate) fn read_replay(heatmap: Option<&Value>) -> Option<Replay> {
    let parts = heatmap?.as_array()?;
    if parts.len() < MIN_PARTS || parts.len() > MAX_PARTS {
        return None;
    }
    let number = |part: &Value, key: &str| part.get(key).and_then(Value::as_f64);
    let mut values = Vec::with_capacity(parts.len());
    for part in parts {
        let value = number(part, "value").filter(|v| (0.0..=1.0).contains(v))?;
        let (start, end) = (number(part, "start_time")?, number(part, "end_time")?);
        // JSON numbers are never NaN, so "not after" is "at or before".
        if end <= start {
            return None;
        }
        values.push(round(value, 3));
    }
    let seconds = number(parts.last()?, "end_time")?;
    if seconds <= 0.0 || number(&parts[0], "start_time") != Some(0.0) {
        return None;
    }
    Some(Replay {
        seconds: round(seconds, 2),
        values,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Hump {
    start: f64,
    end: f64,
    top: f64,
}

struct Humps {
    width: f64,
    median: f64,
    humps: Vec<Hump>,
    opening: Option<Hump>,
}

/// The humps of a graph (`replayHumps`): a hump is the stretch around a peak that stays at least
/// halfway from the median up to the peak, named when its top stands HUMP_RISE above the median;
/// the highest MAX_HUMPS that do not overlap, in time order, and one that begins at second 0
/// apart. None for a graph that cannot be read.
fn replay_humps(replay: &Replay) -> Option<Humps> {
    let usable = replay.seconds > 0.0
        && replay.values.len() >= MIN_PARTS
        && replay.values.iter().all(|v| (0.0..=1.0).contains(v));
    if !usable {
        return None;
    }
    let values = &replay.values;
    let count = values.len();
    let width = replay.seconds / count as f64;
    let mid = median(values);
    // Parts no lower than either neighbor and higher than one, the highest first (`peakParts`).
    let mut peaks: Vec<usize> = (0..count)
        .filter(|&i| {
            let before = if i > 0 { values[i - 1] } else { values[i] };
            let after = values.get(i + 1).copied().unwrap_or(values[i]);
            values[i] >= before && values[i] >= after && (values[i] > before || values[i] > after)
        })
        .collect();
    peaks.sort_by(|a, b| values[*b].total_cmp(&values[*a]));
    let mut taken: Vec<(usize, usize, f64)> = Vec::new();
    for peak in peaks {
        let value = values[peak];
        if value - mid < HUMP_RISE {
            break;
        }
        let edge = mid + (value - mid) / 2.0;
        let (mut from, mut to) = (peak, peak);
        while from > 0 && values[from - 1] >= edge {
            from -= 1;
        }
        while to < count - 1 && values[to + 1] >= edge {
            to += 1;
        }
        if taken.iter().any(|&(f, t, _)| from <= t && to >= f) {
            continue;
        }
        taken.push((from, to, value));
    }
    let view = |&(from, to, top): &(usize, usize, f64)| Hump {
        start: round(from as f64 * width, 2),
        end: round((to + 1) as f64 * width, 2),
        top,
    };
    let opening = taken.iter().position(|&(from, _, _)| from == 0);
    let mut humps: Vec<(usize, usize, f64)> = taken
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != opening)
        .map(|(_, hump)| *hump)
        .take(MAX_HUMPS)
        .collect();
    humps.sort_by_key(|&(from, _, _)| from);
    Some(Humps {
        width: round(width, 2),
        median: round(mid, 3),
        humps: humps.iter().map(view).collect(),
        opening: opening.map(|i| view(&taken[i])),
    })
}

/// What kino measured of a reference, for its humps: the measured seconds and cut times, and
/// what its sound measure heard (`heard.change`, `heard.lines`).
pub(crate) struct Measured<'a> {
    pub seconds: f64,
    pub cuts: &'a [f64],
    pub heard: Option<&'a Value>,
}

/// The facts kino holds for the stretch [from, to] (`measuredThere`), "" for none.
fn measured_there(measured: Option<&Measured<'_>>, from: f64, to: f64) -> String {
    let Some(numbers) = measured.filter(|m| m.seconds > 0.0) else {
        return String::new();
    };
    let total = round(numbers.seconds, 1);
    if from >= numbers.seconds {
        return format!("past the {total} s kino measured");
    }
    let end = to.min(numbers.seconds);
    let mut parts = Vec::new();
    let mut edges = vec![0.0];
    edges.extend_from_slice(numbers.cuts);
    edges.push(numbers.seconds);
    let lengths: Vec<f64> = edges
        .windows(2)
        .filter(|pair| pair[0] < end && pair[1] > from)
        .map(|pair| pair[1] - pair[0])
        .collect();
    if !lengths.is_empty() {
        let plural = if lengths.len() == 1 { "" } else { "s" };
        parts.push(format!(
            "{} shot{plural}, median {} s",
            lengths.len(),
            round(median(&lengths), 2)
        ));
    }
    let heard = numbers.heard;
    if let Some(change) = heard
        .and_then(|h| h.get("change"))
        .filter(|c| c.is_object())
        && let Some(at) = change.get("at").and_then(Value::as_f64)
        && at >= from
        && at <= end
    {
        let kind = change
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("change");
        parts.push(format!("the loudest change ({kind}) at {} s", round(at, 1)));
    }
    let lines = heard.and_then(|h| h.get("lines")).and_then(Value::as_array);
    let said = lines.into_iter().flatten().find_map(|line| {
        let at = line.get("at").and_then(Value::as_f64)?;
        (at >= from && at <= end).then_some((at, line))
    });
    if let Some((at, line)) = said {
        let text = match line.get("text") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        let text: String = text.chars().take(40).collect();
        parts.push(format!("a heard line \"{text}\" at {} s", round(at, 1)));
    }
    if parts.is_empty() {
        return String::new();
    }
    if end < to {
        format!(
            "kino measured {}-{total} s of it: {}",
            round(from, 1),
            parts.join(", ")
        )
    } else {
        format!("kino measured there: {}", parts.join(", "))
    }
}

fn with_measures(measured: Option<&Measured<'_>>, hump: &Hump) -> String {
    let there = measured_there(measured, hump.start, hump.end);
    let span = format!("{}-{} s", round(hump.start, 1), round(hump.end, 1));
    if there.is_empty() {
        format!("{span} top {}", hump.top)
    } else {
        format!("{span} top {} ({there})", hump.top)
    }
}

/// The lines a reference's printed text carries for its graph (`replayLines`): none without a
/// graph; otherwise the humps in seconds (each with what kino measured there), then the caveat.
/// `duration` is the video's length.
pub(crate) fn replay_lines(
    replay: Option<&Replay>,
    duration: f64,
    measured: Option<&Measured<'_>>,
) -> Vec<String> {
    let Some((replay, found)) = replay.and_then(|r| Some((r, replay_humps(r)?))) else {
        return Vec::new();
    };
    let spans = if duration != 0.0 && (replay.seconds - duration).abs() > 0.5 {
        format!(", it spans {} s, the video {duration} s", replay.seconds)
    } else {
        String::new()
    };
    let head = format!(
        "most replayed (viewers' public graph, {} parts of {} s, graph median {}, a hump rises {HUMP_RISE} over it (a starting guess){spans})",
        replay.values.len(),
        found.width,
        found.median
    );
    let mut named: Vec<String> = found
        .humps
        .iter()
        .map(|hump| with_measures(measured, hump))
        .collect();
    if let Some(opening) = &found.opening {
        named.push(format!(
            "at the start, apart: {}",
            with_measures(measured, opening)
        ));
    }
    let body = if named.is_empty() {
        format!("no part rises {HUMP_RISE} over the median")
    } else {
        named.join(" · ")
    };
    vec![format!("{head}: {body}"), CAVEAT.to_string()]
}

/// The graph of one video from its page (`lookupYouTube` then `.replay`): None when it has none.
/// Blocking.
fn lookup_replay(command: &Path, video_id: &str) -> Result<Option<Replay>, String> {
    let entry = crate::ref_fetch::lookup_video(command, video_id)?;
    Ok(read_replay(entry.get("heatmap")))
}

/// The asks in flight, by reference id: a second read of the same reference waits for the
/// first ask instead of asking again (`replayAsks`).
fn asks() -> &'static Mutex<HashMap<String, tokio::sync::watch::Receiver<bool>>> {
    static ASKS: OnceLock<Mutex<HashMap<String, tokio::sync::watch::Receiver<bool>>>> =
        OnceLock::new();
    ASKS.get_or_init(Mutex::default)
}

/// Asks once for a YouTube reference's graph and keeps it on its cached entry with `replayAt`
/// (`fillReplay`), waiting at most 10 s (the ask goes on and is kept after). Nothing is asked for
/// an entry already asked, a sound, offline (`ytdlp` None) or in the pause after the bot check;
/// an ask that fails leaves `replayAt` unset, so a later read asks again.
pub(crate) async fn fill_replay(data_dir: &Path, entry: &Value, ytdlp: Option<PathBuf>) {
    let Some(command) = ytdlp else {
        return;
    };
    let Some(video_id) = entry
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| id.strip_prefix("yt:"))
        .map(str::to_string)
    else {
        return;
    };
    let sound = entry.get("kind").and_then(Value::as_str) == Some("sound");
    if sound || entry.get("replayAt").is_some_and(|at| !at.is_null()) {
        return;
    }
    if crate::ref_fetch::youtube_paused() {
        return;
    }
    let mut waiting = {
        let Ok(mut open) = asks().lock() else {
            return;
        };
        if let Some(waiting) = open.get(&video_id) {
            waiting.clone()
        } else {
            let (done, waiting) = tokio::sync::watch::channel(false);
            open.insert(video_id.clone(), waiting.clone());
            let data_dir = data_dir.to_path_buf();
            let id = video_id.clone();
            tokio::task::spawn_blocking(move || {
                if let Ok(graph) = lookup_replay(&command, &id) {
                    keep_graph(&data_dir, &format!("yt:{id}"), graph.as_ref());
                }
                if let Ok(mut asks) = asks().lock() {
                    asks.remove(&id);
                }
                let _ = done.send(true);
            });
            waiting
        }
    };
    let _ = tokio::time::timeout(REPLAY_WAIT, waiting.wait_for(|done| *done)).await;
}

/// Keeps the graph of a page already read on the reference's cached entry, so it is not asked
/// for again. A reference with no cached entry keeps nothing.
pub(crate) fn keep_replay(data_dir: &Path, id: &str, heatmap: Option<&Value>) {
    keep_graph(data_dir, id, read_replay(heatmap).as_ref());
}

fn keep_graph(data_dir: &Path, id: &str, graph: Option<&Replay>) {
    crate::inspire::update_cached_ref(data_dir, id, |entry| {
        entry.insert(
            "replayAt".into(),
            Value::String(chrono::Utc::now().to_rfc3339()),
        );
        if let Some(graph) = graph {
            entry.insert(
                "replay".into(),
                serde_json::to_value(graph).unwrap_or(Value::Null),
            );
        }
    });
}

/// The kept graph on a cached entry, if any.
pub(crate) fn kept_replay(entry: &Value) -> Option<Replay> {
    serde_json::from_value(entry.get("replay")?.clone()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A 100-part graph of a 200 s video: flat at 0.2, high at the start, one hump at 100-110 s
    /// topping at 0.9 and a smaller one at 150-156 s. The start's hump is its first part only:
    /// halfway up is 0.6000000000000001 in floating point, as in the original, so the 0.6 after
    /// it is left out.
    fn heatmap() -> Value {
        let parts: Vec<Value> = (0..100)
            .map(|i| {
                let value = match i {
                    0 => 1.0,
                    1 => 0.6,
                    50..=54 => [0.5, 0.7, 0.9, 0.7, 0.5][i - 50],
                    75..=77 => [0.35, 0.45, 0.35][i - 75],
                    _ => 0.2,
                };
                json!({ "start_time": i as f64 * 2.0, "end_time": (i + 1) as f64 * 2.0, "value": value })
            })
            .collect();
        Value::Array(parts)
    }

    #[test]
    fn a_heatmap_is_read_as_humps_beside_what_kino_measured() {
        let replay = read_replay(Some(&heatmap())).expect("graph");
        assert_eq!((replay.seconds, replay.values.len()), (200.0, 100));
        // Too few parts, a value past 1 or a graph not from second 0 is no graph.
        let short = Value::Array(heatmap().as_array().unwrap()[..19].to_vec());
        assert_eq!(read_replay(Some(&short)), None);
        let mut high = heatmap();
        high[3]["value"] = json!(1.5);
        assert_eq!(read_replay(Some(&high)), None);
        let mut late = heatmap();
        late[0]["start_time"] = json!(1.0);
        assert_eq!(read_replay(Some(&late)), None);
        // Measured: the first 90 s with cuts at 30 and 60 s; the 100-110 s hump is past them.
        let heard = json!({ "change": { "at": 1.0, "kind": "drop" }, "lines": [{ "at": 2.0, "text": "hello there" }] });
        let measured = Measured {
            seconds: 90.0,
            cuts: &[30.0, 60.0],
            heard: Some(&heard),
        };
        let lines = replay_lines(Some(&replay), 212.0, Some(&measured));
        assert_eq!(
            lines,
            [
                "most replayed (viewers' public graph, 100 parts of 2 s, graph median 0.2, a hump rises 0.1 over it (a starting guess), it spans 200 s, the video 212 s): 102-108 s top 0.9 (past the 90 s kino measured) · 150-156 s top 0.45 (past the 90 s kino measured) · at the start, apart: 0-2 s top 1 (kino measured there: 1 shot, median 30 s, the loudest change (drop) at 1 s, a heard line \"hello there\" at 2 s)",
                CAVEAT,
            ]
        );
        // A flat graph names no hump; no graph prints nothing.
        let flat = Replay {
            seconds: 100.0,
            values: vec![0.5; 50],
        };
        assert_eq!(
            replay_lines(Some(&flat), 100.0, None)[0],
            "most replayed (viewers' public graph, 50 parts of 2 s, graph median 0.5, a hump rises 0.1 over it (a starting guess)): no part rises 0.1 over the median"
        );
        assert!(replay_lines(None, 100.0, None).is_empty());
    }
}
