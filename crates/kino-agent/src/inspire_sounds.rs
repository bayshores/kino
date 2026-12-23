//! YouTube sound-effect search, vetting, and measurement for `library {topic:"inspire", kind:"sounds"}`.
//!
//! A search asks yt-dlp for 20 results of "<words> sound effect" (nothing downloaded), keeps the
//! 12 best of 60 s or less that are not junk, and measures each in the background, one at a time
//! at low priority: the first 60 s of its sound (yt-dlp, 120 s limit), the sounding stretch with
//! silence trimmed, its 64-bar shape, loudest moment and hits, CLAP's vector of that stretch (when
//! the model is installed), and a mono AAC preview of that stretch with its loudness. Records and
//! previews are kept in `<data_dir>/inspire/sounds` (64 MiB in all, the oldest deleted first).
//! `name:"yt:<id>"` reads one (measuring it now when it is not yet), `sounds <n>` ranks a search
//! (sound_rank.rs), and `project import yt:<id>` brings the preview into the media library with
//! its credit. Offline (`no_outside`) kino searches and downloads nothing.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::types::{AgentError, CallerContext, ToolResponse};

/// Limits for sound search results: kept count, max duration in seconds, and peak bar count.
pub(crate) const SOUND_SEARCH_COUNT: usize = 12;
pub(crate) const MAX_SOUND_SECONDS: f64 = 60.0;
const SOUND_PEAKS: usize = 64;
/// Extra results asked for, for the junk filter (`SOUND_SEARCH_SPARE`).
const SOUND_SEARCH_SPARE: usize = 8;
const SOUND_FLOOR_DB: f64 = -45.0;
const SOUND_WINDOW_SECONDS: f64 = 0.01;
/// The longest query kept (`MAX_QUERY_LENGTH`).
const MAX_QUERY_LENGTH: usize = 120;
/// A search is stopped after 60 s, a sound's download after 120 s (`runYtDlp`, `downloadSound`).
const SEARCH_SECONDS: u64 = 60;
const DOWNLOAD_SECONDS: u64 = 120;
/// Sound records and previews kept on disk, the oldest deleted first.
pub(crate) const SOUNDS_KEPT_BYTES: u64 = 64 * 1024 * 1024;
/// A project's searches kept (`MAX_SEARCHES`).
const SEARCHES_KEPT: usize = 30;
const DECODE_RATE: u32 = 22_050;
/// Where a project keeps its sounds searches (agent state).
pub(crate) const STATE_KEY: &str = "soundSearches";
/// The kinds a search takes (`SEARCH_KINDS`).
pub(crate) const KINDS: [&str; 3] = ["videos", "shorts", "sounds"];

/// One sound measured at a time; the id and phase of the one being measured.
static MEASURING: Mutex<()> = Mutex::new(());
static CURRENT: Mutex<Option<(String, &'static str)>> = Mutex::new(None);

/// A found sound effect, as kept in `<data_dir>/inspire/sounds/<video id>.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SoundRef {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub duration: f64,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub views: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub verified: bool,
    /// found, measured or failed.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<Shape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<String>,
}

/// A sound effect's shape (`soundShape`) and the preview's loudness.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Shape {
    pub peaks: Vec<f64>,
    pub peak_at: f64,
    pub start: f64,
    pub end: f64,
    pub length: f64,
    pub onsets: u32,
    #[serde(default)]
    pub loudness: Option<f64>,
    /// CLAP's `{model, vector}` of the sounding stretch, when the model is installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<kino_ml::embeddings::StoredEmbedding>,
}

/// Rounds `value` to `places` decimal places with halves rounded toward +infinity.
fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale + 0.5).floor() / scale
}

fn num(value: f64) -> String {
    crate::board_look::num(value)
}

/// Formats a duration in seconds as `m:ss` or `h:mm:ss` (e.g. `0:05`, `1:02:03`).
fn clock(seconds: f64) -> String {
    let whole = (seconds.max(0.0) + 0.5).floor() as u64;
    let (hours, minutes, rest) = (whole / 3600, (whole % 3600) / 60, whole % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{rest:02}")
    } else {
        format!("{minutes}:{rest:02}")
    }
}

/// Whitespace runs as one space, at most `most` characters.
fn squeeze(text: &str, most: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(most)
        .collect()
}

/// A view count in a few letters: 618, 12k, 1.2M, 3.4B (`viewsShort`).
fn views_short(views: u64) -> String {
    let views = views as f64;
    let (size, letter) = [(1e9, "B"), (1e6, "M"), (1e3, "k")]
        .into_iter()
        .find(|(step, _)| views >= *step)
        .unwrap_or((1.0, ""));
    let value = views / size;
    let shown = if value < 10.0 && !letter.is_empty() {
        (value * 10.0).floor() / 10.0
    } else {
        value.floor()
    };
    format!("{}{letter}", num(shown))
}

static COMPILATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)compilation|\b\d{2,}\s*(?:\+\s*)?(?:sound|sfx|effects?)\b|sound ?effects? ?pack|sfx ?pack|\ball sound effects\b|\bevery sound\b|top \d+|\bbest sound effects\b|\bfor editing\b.*\b(?:pack|collection)\b|\bcollection\b").expect("compilation pattern")
});
static MEME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bmeme\b|earrape|ear ?rape|\bbruh\b|vine boom|\bmlg\b|\bairhorn\b|\bdank\b|fart|\bsus\b|among us|\bmoan|loud (?:af|as hell)|\bbass ?boosted\b|\bspongebob\b|\bdisappointed\b").expect("meme pattern")
});
pub(crate) static LONG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:\d+\s*(?:hours?|hrs?|minutes?|mins?)|1 ?hour|loop(?:ed)?|ambien(?:ce|t)|atmosphere|background|white noise|for sleep|relax)").expect("long pattern")
});
static SCIFI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)sci[- ]?fi|laser|spaceship|space ?ship|futuristic|robot|cyber|hologram|warp|teleport|alien|ufo|blaster|phaser|transformer").expect("sci-fi pattern")
});
static HIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:hit|tap|click|pop|whoosh|swoosh|swish|thud|knock|snap|ding|clap|cheer|slide|swipe|impact|beep|boop|tick|clink|riser|transition|short)\b").expect("hit pattern")
});

/// Why a YouTube sound result is junk for the search `words`, or None (`junkSound`): a
/// compilation or pack, a meme sound, an ambience or long loop when a hit is asked (or anything
/// over 20 s then), sci-fi when the words do not ask for it.
pub(crate) fn junk_sound(title: &str, words: &str, seconds: f64) -> Option<&'static str> {
    if COMPILATION.is_match(title) {
        return Some("compilation");
    }
    if MEME.is_match(title) && !MEME.is_match(words) {
        return Some("meme");
    }
    let hit = HIT.is_match(words) && !LONG.is_match(words);
    if hit && (LONG.is_match(title) || seconds > 20.0) {
        return Some("long");
    }
    if SCIFI.is_match(title) && !SCIFI.is_match(words) {
        return Some("sci-fi");
    }
    None
}

/// Separate hits in a sound's 10 ms levels (`countOnsets`).
fn count_onsets(levels: &[f64], loudest: f64) -> u32 {
    let (mut onsets, mut quiet) = (0, 5);
    for level in levels {
        if *level >= loudest * 0.5 {
            if quiet >= 5 {
                onsets += 1;
            }
            quiet = 0;
        } else if *level < loudest * 0.25 {
            quiet += 1;
        }
    }
    onsets
}

/// The shape of a sound effect from its mono samples, the first 60 s (`soundShape`).
pub(crate) fn sound_shape(samples: &[f32], rate: u32) -> Result<Shape, String> {
    let rate_f = f64::from(rate);
    let total = samples
        .len()
        .min((MAX_SOUND_SECONDS * rate_f).round() as usize);
    let window = ((SOUND_WINDOW_SECONDS * rate_f).round() as usize).max(1);
    let levels: Vec<f64> = samples[..total]
        .chunks(window)
        .map(|part| {
            let sum: f64 = part.iter().map(|v| f64::from(*v).powi(2)).sum();
            (sum / part.len() as f64).sqrt()
        })
        .collect();
    let loudest = levels.iter().copied().fold(0.0, f64::max);
    let silent = || "The sound is silent.".to_string();
    if loudest <= 1e-4 {
        return Err(silent());
    }
    let floor = (loudest * 10f64.powf(SOUND_FLOOR_DB / 20.0)).max(10f64.powf(-60.0 / 20.0));
    let first = levels.iter().position(|l| *l >= floor).ok_or_else(silent)?;
    let last = levels
        .iter()
        .rposition(|l| *l >= floor)
        .ok_or_else(silent)?;
    let (start, end) = (first * window, ((last + 1) * window).min(total));
    let mut bars = [0f64; SOUND_PEAKS];
    let (mut peak, mut peak_index) = (0f64, start);
    for (index, sample) in samples.iter().enumerate().take(end).skip(start) {
        let value = f64::from(sample.abs());
        let bar = (SOUND_PEAKS - 1)
            .min((((index - start) as f64 / (end - start) as f64) * SOUND_PEAKS as f64) as usize);
        bars[bar] = bars[bar].max(value);
        if value > peak {
            peak = value;
            peak_index = index;
        }
    }
    Ok(Shape {
        peaks: bars
            .iter()
            .map(|v| round(if peak > 0.0 { v / peak } else { 0.0 }, 3))
            .collect(),
        peak_at: round((peak_index - start) as f64 / rate_f, 2),
        start: round(start as f64 / rate_f, 2),
        end: round(end as f64 / rate_f, 2),
        length: round((end - start) as f64 / rate_f, 2),
        onsets: count_onsets(&levels[first..=last], loudest),
        loudness: None,
        embedding: None,
    })
}

fn is_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Search results from yt-dlp's `--flat-playlist --dump-json` lines (`parseSearchLines`): each
/// video once, never live or upcoming, with a length, on YouTube.
pub(crate) fn parse_results(printed: &str) -> Vec<SoundRef> {
    let mut seen = std::collections::HashSet::new();
    let mut found = Vec::new();
    for line in printed.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(video) = entry["id"].as_str().filter(|id| is_video_id(id)) else {
            continue;
        };
        let live = entry["live_status"].as_str();
        if seen.contains(video) || matches!(live, Some("is_live" | "is_upcoming" | "post_live")) {
            continue;
        }
        let Some(duration) = entry["duration"]
            .as_f64()
            .filter(|d| d.is_finite() && *d > 0.0)
        else {
            continue;
        };
        if let Some(url) = entry["url"].as_str()
            && !url.starts_with("https://www.youtube.com/")
            && !url.starts_with("https://youtube.com/")
            && !url.starts_with("https://m.youtube.com/")
            && !url.starts_with("https://youtu.be/")
        {
            continue;
        }
        seen.insert(video.to_string());
        let shorts = entry["url"]
            .as_str()
            .is_some_and(|u| u.contains("/shorts/"));
        let text = |key: &str, most: usize| -> String {
            entry[key]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(most)
                .collect()
        };
        let channel = entry["channel"]
            .as_str()
            .or_else(|| entry["uploader"].as_str())
            .unwrap_or("");
        found.push(SoundRef {
            id: format!("yt:{video}"),
            title: text("title", 200),
            channel: channel.chars().take(100).collect(),
            duration: (duration + 0.5).floor(),
            url: if shorts {
                format!("https://www.youtube.com/shorts/{video}")
            } else {
                format!("https://www.youtube.com/watch?v={video}")
            },
            views: entry["view_count"]
                .as_f64()
                .map(|v| v.max(0.0).round() as u64),
            verified: entry["channel_is_verified"] == json!(true),
            state: "found".to_string(),
            ..SoundRef::default()
        });
    }
    found
}

fn sounds_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("inspire").join("sounds")
}

fn video_of(id: &str) -> Option<&str> {
    id.strip_prefix("yt:").filter(|v| is_video_id(v))
}

/// Where a sound's record is kept.
pub(crate) fn record_file(data_dir: &Path, id: &str) -> Option<PathBuf> {
    Some(sounds_dir(data_dir).join(format!("{}.json", video_of(id)?)))
}

/// A kept sound record, when one is on disk.
pub(crate) fn read_sound(data_dir: &Path, id: &str) -> Option<SoundRef> {
    let text = fs::read_to_string(record_file(data_dir, id)?).ok()?;
    serde_json::from_str::<SoundRef>(&text)
        .ok()
        .filter(|s| s.id == id)
}

fn write_sound(data_dir: &Path, record: &SoundRef) {
    let Some(video) = video_of(&record.id) else {
        return;
    };
    let path = sounds_dir(data_dir).join(format!("{video}.json"));
    if let Ok(bytes) = serde_json::to_vec(record) {
        let _ = kino_store::atomic::write_atomic_fast(&path, &bytes, kino_store::atomic::FILE_MODE);
    }
}

/// The kept preview of a measured sound, when it is on disk (`soundFile`).
pub(crate) fn preview_file(data_dir: &Path, id: &str) -> Option<PathBuf> {
    let video = video_of(id)?;
    Some(sounds_dir(data_dir).join(format!("{video}.m4a"))).filter(|p| p.is_file())
}

/// Whether a record still waits for its measure (`unmeasured` for a sound).
fn unmeasured(data_dir: &Path, record: &SoundRef) -> bool {
    record.state != "failed"
        && (record.sound.is_none() || preview_file(data_dir, &record.id).is_none())
}

/// A measured sound in a line: "2.1 s, peak 1.1 s, -18 LUFS" (`soundLine`).
fn sound_line(sound: &Shape) -> String {
    let loudness = sound
        .loudness
        .map_or("too short for LUFS".to_string(), |l| {
            format!("{} LUFS", num(l))
        });
    format!(
        "{} s, peak {} s, {loudness}",
        num(sound.length),
        num(sound.peak_at)
    )
}

/// Where a sound is in its measure (`summary` state, place and phase).
fn state_of(data_dir: &Path, record: &SoundRef, queue: &[String]) -> (String, Value) {
    let current = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some((_, phase)) = current.filter(|(id, _)| *id == record.id) {
        return ("measuring".to_string(), json!(phase));
    }
    if record.state == "failed" {
        return ("failed".to_string(), Value::Null);
    }
    if !unmeasured(data_dir, record) {
        return ("measured".to_string(), Value::Null);
    }
    match queue.iter().position(|id| *id == record.id) {
        Some(at) => ("queued".to_string(), json!(at + 1)),
        None => ("found".to_string(), Value::Null),
    }
}

/// How far a sound's measure is, or its shape (`numbersLine` for a sound).
fn numbers_line(data_dir: &Path, record: &SoundRef, queue: &[String]) -> String {
    match state_of(data_dir, record, queue) {
        (state, phase) if state == "measuring" => {
            let words = match phase.as_str() {
                Some("fetching") => "fetching the sound",
                Some(other) => other,
                None => "starting",
            };
            format!("measuring ({words})")
        }
        (state, place) if state == "queued" => {
            format!("waiting to be measured ({} in line)", place)
        }
        (state, _) if state == "failed" => format!(
            "not measured: {}",
            record.error.as_deref().unwrap_or("unknown")
        ),
        _ => record
            .sound
            .as_ref()
            .map_or("not measured".to_string(), sound_line),
    }
}

/// A sound effect result: yt:<id> "title" 2.1 s, peak 1.1 s, -18 LUFS, or how far its measure is
/// (`soundResultLine`).
fn result_line(data_dir: &Path, record: &SoundRef, queue: &[String]) -> String {
    let title = format!("\"{}\"", squeeze(&record.title, 70));
    match (&record.sound, unmeasured(data_dir, record)) {
        (Some(sound), false) => format!("{} {title} {}", record.id, sound_line(sound)),
        _ => format!(
            "{} {title} {} · {}",
            record.id,
            clock(record.duration),
            numbers_line(data_dir, record, queue)
        ),
    }
}

/// A sound as the answer's data shows it (`summary` of a sound).
fn summary(data_dir: &Path, record: &SoundRef, queue: &[String]) -> Value {
    let (state, extra) = state_of(data_dir, record, queue);
    let mut out = json!({
        "id": record.id, "title": record.title, "channel": record.channel,
        "duration": record.duration, "url": record.url, "kind": "sound", "state": state,
    });
    match out["state"].as_str() {
        Some("measuring") => out["phase"] = extra,
        Some("queued") => out["place"] = extra,
        _ => {}
    }
    if let Some(views) = record.views {
        out["views"] = json!(views);
    }
    if record.verified {
        out["verified"] = json!(true);
    }
    // The shape without its embedding vector, marked embedded (`soundView`).
    if let Some(sound) = record.sound.as_ref().filter(|_| state == "measured") {
        out["sound"] = json!(sound);
        if let Some(shown) = out["sound"].as_object_mut()
            && shown.remove("embedding").is_some()
        {
            shown.insert("embedded".into(), json!(true));
        }
    }
    if let Some(error) = &record.error {
        out["error"] = json!(error);
    }
    if let Some(at) = &record.measured_at {
        out["measuredAt"] = json!(at);
    }
    out
}

/// The refusal for a kind that is not one of the three (`inspireSearch`).
pub(crate) fn bad_kind(kind: &Value) -> AgentError {
    AgentError::InvalidInput(format!(
        "kind is \"videos\" (edits to learn from), \"shorts\" (short vertical edits: YouTube Shorts) or \"sounds\" (sound effects, {} s or less), not {kind}.",
        num(MAX_SOUND_SECONDS)
    ))
}

fn offline() -> AgentError {
    AgentError::Internal(
        "YouTube could not be reached (kino is offline), so kino searches and downloads no sound effects. kino's own sounds: library {topic:\"sounds\", search:\"<words>\"}.".to_string(),
    )
}

/// Where a forget keeps the next search number, so a forgotten number is not given again.
pub(crate) const NEXT_SEARCH_KEY: &str = "nextSearch";

/// The next search number of a project: one past the newest of its video and sounds searches,
/// and never below the number kept by a forget.
pub(crate) fn next_search(state: &kino_store::AgentState) -> u64 {
    let past_newest = ["refSearches", STATE_KEY]
        .iter()
        .filter_map(|key| state.extra.get(*key).and_then(Value::as_array))
        .flatten()
        .filter_map(|one| one["n"].as_u64())
        .max()
        .unwrap_or(0)
        + 1;
    let kept = state
        .extra
        .get(NEXT_SEARCH_KEY)
        .and_then(Value::as_u64)
        .unwrap_or(0);
    past_newest.max(kept)
}

/// Keeps a sounds search on the project (`state.searches`, newest 30): runs inside the call's one
/// bookkeeping write (`inspire::keep_for_compare`).
pub(crate) fn keep_search(state: &mut kino_store::AgentState, query: &str, data: &Value) {
    let n = data["search"]
        .as_u64()
        .unwrap_or_else(|| next_search(state));
    let ids: Vec<Value> = data["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["id"].as_str().map(|id| json!(id)))
        .collect();
    let list = state
        .extra
        .entry(STATE_KEY.to_string())
        .or_insert_with(|| json!([]));
    if !list.is_array() {
        *list = json!([]);
    }
    if let Some(list) = list.as_array_mut() {
        list.retain(|one| one["n"].as_u64() != Some(n));
        list.push(json!({ "n": n, "query": query, "kind": "sounds", "ids": ids }));
        let over = list.len().saturating_sub(SEARCHES_KEPT);
        list.drain(..over);
    }
}

/// `library {topic:"inspire", search, kind:"sounds"}`: YouTube sound effects of 60 s or less,
/// measured in the background one at a time.
pub(crate) async fn search(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    query: &str,
) -> Result<ToolResponse, AgentError> {
    let words = squeeze(query, MAX_QUERY_LENGTH);
    if crate::inspire::is_offline(svc) {
        return Err(offline());
    }
    let project_id = crate::call_target::need_project(svc, input, caller)?;
    let n = next_search(&svc.agent_state().read(&project_id).await?);
    let command = crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref());
    let asked: String = format!("{words} sound effect")
        .chars()
        .take(MAX_QUERY_LENGTH)
        .collect();
    let args: Vec<OsString> = vec![
        "--flat-playlist".into(),
        "--dump-json".into(),
        format!(
            "ytsearch{}:{asked}",
            SOUND_SEARCH_COUNT + SOUND_SEARCH_SPARE
        )
        .into(),
    ];
    let ran = {
        let command = command.clone();
        tokio::task::spawn_blocking(move || {
            crate::ref_fetch::run_ytdlp(&command, &args, Duration::from_secs(SEARCH_SECONDS))
        })
        .await
        .map_err(|e| AgentError::Internal(format!("yt-dlp join error: {e}")))?
    };
    let printed = match ran {
        Ok(printed) => printed,
        Err(why) if why == crate::ref_fetch::NO_YTDLP => {
            return Ok(ToolResponse::error("unavailable", why));
        }
        Err(why) => {
            if why == crate::ref_fetch::BOT_CHECK {
                crate::ref_fetch::note_bot_check();
            }
            return Err(AgentError::Internal(why));
        }
    };
    let data_dir = svc.config().data_dir.clone();
    let mut results: Vec<SoundRef> = parse_results(&printed)
        .into_iter()
        .filter(|r| {
            r.duration <= MAX_SOUND_SECONDS && junk_sound(&r.title, &words, r.duration).is_none()
        })
        .take(SOUND_SEARCH_COUNT)
        .collect();
    // A sound kino knew keeps its measure, with the search's newer title and numbers.
    for result in &mut results {
        if let Some(known) = read_sound(&data_dir, &result.id) {
            result.state = known.state;
            result.sound = known.sound;
            result.error = known.error;
            result.measured_at = known.measured_at;
        }
        write_sound(&data_dir, result);
    }
    let queue: Vec<String> = results
        .iter()
        .filter(|r| unmeasured(&data_dir, r))
        .map(|r| r.id.clone())
        .collect();
    let text = search_text(&data_dir, &words, &results, &queue);
    let listed: Vec<Value> = results
        .iter()
        .map(|r| summary(&data_dir, r, &queue))
        .collect();
    if !queue.is_empty() {
        measure_later(data_dir, queue, command);
    }
    Ok(ToolResponse::ok(
        json!({ "topic": "inspire", "search": n, "kind": "sounds", "results": listed }),
        text,
    ))
}

/// A sounds search's answer: one line per result, then what to do next (`searchText`).
fn search_text(data_dir: &Path, query: &str, results: &[SoundRef], queue: &[String]) -> String {
    let max = num(MAX_SOUND_SECONDS);
    let Some(first) = results.first() else {
        return format!(
            "inspire \"{query}\": nothing found on YouTube (sound effects of {max} s or less). Try other words."
        );
    };
    let mut lines = vec![format!(
        "inspire sounds \"{query}\": {} sound effect{} on YouTube ({max} s or less). kino measures each, one at a time: length (silence trimmed), loudest moment, loudness, and keeps a short preview.",
        results.len(),
        if results.len() == 1 { "" } else { "s" }
    )];
    for (index, record) in results.iter().enumerate() {
        let channel = if record.channel.is_empty() {
            "?"
        } else {
            &record.channel
        };
        lines.push(format!(
            "{}) {} · {channel}",
            index + 1,
            result_line(data_dir, record, queue)
        ));
    }
    lines.push(format!(
        "Ranked by how each sounds against the words, once measured: library {{topic:\"inspire\", name:\"sounds <search n>\"}}. One sound (waits for its measure): library {{topic:\"inspire\", name:\"{id}\"}}. Use one: project {{action:\"import\", source:\"{id}\"}} (credit kept).",
        id = first.id
    ));
    lines.join("\n")
}

/// Measures the queued sounds on a background thread, one at a time.
fn measure_later(data_dir: PathBuf, ids: Vec<String>, command: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("kino-sound-measure".to_string())
        .spawn(move || {
            #[cfg(target_os = "macos")]
            // SAFETY: changes the scheduling class of this new thread only (its CLAP vector runs
            // here too).
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
            }
            for id in ids {
                let _ = measure_once(&data_dir, &id, &command, false);
            }
        });
}

/// Measures one sound unless it is measured (or failed) already: under the one-at-a-time lock,
/// so a read and the background never measure the same sound twice. Blocking.
fn measure_once(data_dir: &Path, id: &str, command: &Path, force: bool) -> Option<SoundRef> {
    let _one = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    let mut record = read_sound(data_dir, id)?;
    if !unmeasured(data_dir, &record) && !(force && record.state == "failed") {
        return Some(record);
    }
    set_current(Some((id.to_string(), "fetching")));
    let measured = measure_sound(data_dir, &record, command, force);
    set_current(None);
    match measured {
        Ok(sound) => {
            record.state = "measured".to_string();
            record.sound = Some(sound);
            record.error = None;
            record.measured_at = Some(chrono::Utc::now().to_rfc3339());
        }
        Err(why) => {
            record.state = "failed".to_string();
            record.error = Some(why.lines().next().unwrap_or("").chars().take(200).collect());
        }
    }
    write_sound(data_dir, &record);
    Some(record)
}

fn set_current(value: Option<(String, &'static str)>) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = value;
}

/// The yt-dlp arguments that download a sound effect's audio into `folder`, after PRIVATE_ARGS
/// (`soundDownloadArgs`).
pub(crate) fn sound_download_args(
    video_id: &str,
    folder: &Path,
    ffmpeg: Option<&Path>,
    runtime: Option<&(String, PathBuf)>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    if let Some((name, path)) = runtime {
        args.push("--js-runtimes".into());
        args.push(format!("{name}:{}", path.display()).into());
    }
    for arg in [
        "--no-playlist",
        "--no-part",
        "--no-mtime",
        "--no-write-thumbnail",
        "--no-write-info-json",
        "-f",
        "ba[abr<=160]/ba/wa",
        "--download-sections",
        &format!("*0-{}", num(MAX_SOUND_SECONDS)),
    ] {
        args.push(arg.into());
    }
    if let Some(ffmpeg) = ffmpeg {
        args.push("--ffmpeg-location".into());
        args.push(ffmpeg.into());
    }
    args.push("-o".into());
    args.push(folder.join("sound.%(ext)s").into());
    args.push(format!("https://www.youtube.com/watch?v={video_id}").into());
    args
}

/// Downloads a sound's first 60 s, measures its shape, keeps a mono AAC preview of its sounding
/// stretch and measures that preview's loudness (`measureSound`). Blocking.
fn measure_sound(
    data_dir: &Path,
    record: &SoundRef,
    command: &Path,
    force: bool,
) -> Result<Shape, String> {
    let video = video_of(&record.id).ok_or("not a YouTube sound")?;
    if !force && crate::ref_fetch::youtube_paused() {
        return Err(crate::ref_fetch::BOT_CHECK.to_string());
    }
    let dir = sounds_dir(data_dir);
    let work = dir.join(format!(
        ".{video}.{}",
        &uuid::Uuid::new_v4().to_string()[..8]
    ));
    fs::create_dir_all(&work).map_err(|e| format!("its work folder could not be made: {e}"))?;
    let made = (|| {
        let folders = crate::ref_fetch::tool_folders();
        let runtime = crate::ref_fetch::js_runtime(&folders);
        let ffmpeg = kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path;
        let located = ffmpeg.is_absolute().then_some(ffmpeg.as_path());
        let args = sound_download_args(video, &work, located, runtime.as_ref());
        let ran =
            crate::ref_fetch::run_ytdlp(command, &args, Duration::from_secs(DOWNLOAD_SECONDS));
        if let Err(why) = &ran {
            if why == crate::ref_fetch::BOT_CHECK {
                crate::ref_fetch::note_bot_check();
            }
            if runtime.is_none() && why.starts_with("yt-dlp failed") {
                return Err(format!("{why} {}", crate::ref_fetch::NO_JS_RUNTIME));
            }
        }
        ran?;
        let file = fs::read_dir(&work)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|entry| entry.path())
            .find(|p| p.file_stem().is_some_and(|s| s == "sound"))
            .ok_or("yt-dlp downloaded nothing.")?;
        set_current(Some((record.id.clone(), "reading the sound")));
        let samples = crate::audio_measure::decode_mono_at(&file, DECODE_RATE)?;
        let mut shape = sound_shape(&samples, DECODE_RATE)?;
        // CLAP's vector of the sounding stretch, when the model is installed (`embedSound`).
        let rate = f64::from(DECODE_RATE);
        let from = ((shape.start * rate).round() as usize).min(samples.len());
        let to = ((shape.end * rate).round() as usize).clamp(from, samples.len());
        shape.embedding = crate::sound_heard::clap_audio(data_dir, &samples[from..to], DECODE_RATE)
            .map(|vector| kino_ml::embeddings::StoredEmbedding {
                model: kino_ml::embeddings::CLAP_MODEL.to_string(),
                vector: kino_ml::embeddings::encode_vector(&vector),
            });
        set_current(Some((record.id.clone(), "keeping a preview")));
        let preview = work.join("preview.m4a");
        let mut cmd = Command::new(&ffmpeg);
        cmd.args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-ss",
        ])
        .arg(num(shape.start))
        .arg("-t")
        .arg(num((shape.end - shape.start).max(0.05)))
        .arg("-i")
        .arg(&file)
        .args([
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-ac",
            "1",
            "-map_metadata",
            "-1",
        ])
        .args(["-c:a", "aac", "-b:a", "96k", "-movflags", "+faststart"])
        .arg(&preview)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        crate::audio_peaks::lower_priority(&mut cmd);
        let out = cmd
            .output()
            .map_err(|e| format!("ffmpeg could not start: {e}"))?;
        if !out.status.success() || !preview.is_file() {
            let said = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "ffmpeg could not keep the preview: {}",
                said.trim().lines().last().unwrap_or("no file")
            ));
        }
        shape.loudness = crate::ref_heard::file_lufs(&preview);
        let kept = dir.join(format!("{video}.m4a"));
        kino_store::atomic::move_into_place(&preview, &kept)
            .map_err(|e| format!("its preview could not be kept: {e}"))?;
        crate::ref_fetch::prune_clips(&dir, SOUNDS_KEPT_BYTES, &kept);
        Ok(shape)
    })();
    let _ = fs::remove_dir_all(&work);
    made
}

/// Whether `target` names a sound effect a sounds search found (`isSound`).
pub(crate) fn is_found_sound(data_dir: &Path, target: &str) -> bool {
    crate::inspire::extract_ref_id(target).is_some_and(|id| read_sound(data_dir, &id).is_some())
}

/// The sound a read or an import names, measured now when it is not yet (the import waits for
/// it, as `reference(id, {wait})` does). Offline nothing is downloaded.
async fn measured(svc: &AgentService, id: &str) -> Option<SoundRef> {
    let data_dir = svc.config().data_dir.clone();
    let record = read_sound(&data_dir, id)?;
    if !unmeasured(&data_dir, &record) || crate::inspire::is_offline(svc) {
        return Some(record);
    }
    let command = crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref());
    let id = id.to_string();
    tokio::task::spawn_blocking(move || measure_once(&data_dir, &id, &command, false))
        .await
        .ok()
        .flatten()
}

/// `library {topic:"inspire", name:"yt:<id>"}` for a found sound effect: its line, shape and the
/// import call (`referenceText` of a sound).
pub(crate) async fn read(svc: &AgentService, target: &str) -> Result<ToolResponse, AgentError> {
    let id = crate::inspire::extract_ref_id(target).unwrap_or_default();
    let data_dir = svc.config().data_dir.clone();
    let record = measured(svc, &id)
        .await
        .ok_or_else(|| AgentError::NotFound(format!("{id} is not in kino's references.")))?;
    let channel = if record.channel.is_empty() {
        "?"
    } else {
        &record.channel
    };
    let mut source = String::new();
    if let Some(views) = record.views {
        source.push_str(&format!(" · {} views", views_short(views)));
    }
    if record.verified {
        source.push_str(" · verified");
    }
    let head = format!(
        "{} '{}' · {channel} · {}{source} · {}",
        record.id,
        squeeze(&record.title, 70),
        clock(record.duration),
        record.url
    );
    let text = match record.sound.as_ref().filter(|_| !unmeasured(&data_dir, &record)) {
        Some(s) => [
            head,
            format!(
                "sound effect: {} · sounds from {} s to {} s of the upload",
                sound_line(s),
                num(s.start),
                num(s.end)
            ),
            format!(
                "shape ({} bars, loudest 9): {}",
                s.peaks.len(),
                s.peaks
                    .iter()
                    .map(|v| ((v * 9.0 + 0.5).floor() as u8).to_string())
                    .collect::<String>()
            ),
            format!(
                "import: project {{action:\"import\", source:\"{}\"}} (the {} s preview, credit kept). Line its peak ({} s in) up with the moment it marks.",
                record.id,
                num(s.length),
                num(s.peak_at)
            ),
        ]
        .join("\n"),
        None => format!(
            "{head}\nsound effect: {}",
            numbers_line(&data_dir, &record, &[])
        ),
    };
    Ok(ToolResponse::ok(
        json!({ "topic": "inspire", "ref": summary(&data_dir, &record, &[]) }),
        text,
    ))
}

/// `library {topic:"inspire", name:"sounds <n>"}`: a sounds search's results, ranked once kino can
/// hear how each sounds against the words (`rankedSoundsText`).
pub(crate) async fn ranked(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    rest: &str,
) -> Result<ToolResponse, AgentError> {
    let refused = || {
        AgentError::InvalidInput(
            "sounds names a sounds search by its number: library {topic:\"inspire\", name:\"sounds 2\"} (library {topic:\"inspire\"} lists them).".to_string(),
        )
    };
    let n: u64 = rest.trim().parse().map_err(|_| refused())?;
    let project_id = crate::call_target::need_project(svc, input, caller)?;
    let state = svc.agent_state().read(&project_id).await?;
    let search = state
        .extra
        .get(STATE_KEY)
        .and_then(Value::as_array)
        .and_then(|list| list.iter().find(|one| one["n"].as_u64() == Some(n)))
        .cloned()
        .ok_or_else(refused)?;
    let data_dir = svc.config().data_dir.clone();
    let query = search["query"].as_str().unwrap_or("").to_string();
    let ids: Vec<String> = search["ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| Some(id.as_str()?.to_string()))
        .collect();
    let records: Vec<SoundRef> = ids
        .iter()
        .filter_map(|id| read_sound(&data_dir, id))
        .collect();
    let ranks = {
        let (data_dir, query, ids) = (data_dir.clone(), query.clone(), ids.clone());
        tokio::task::spawn_blocking(move || crate::sound_rank::sound_ranks(&data_dir, &query, &ids))
            .await
            .unwrap_or_else(|_| json!({}))
    };
    let text = ranked_text(&data_dir, n, &query, &records, &ranks);
    Ok(ToolResponse::ok(
        json!({ "topic": "inspire", "search": n, "ranks": ranks }),
        text,
    ))
}

/// A sounds search ranked (`rankedSoundsText`): the best 8 with their match, taste, folded
/// twins and why, then the import call for the best.
fn ranked_text(
    data_dir: &Path,
    n: u64,
    query: &str,
    records: &[SoundRef],
    ranks: &Value,
) -> String {
    let waiting = records.iter().filter(|r| unmeasured(data_dir, r)).count();
    let mut ranked: Vec<(&String, &Value)> = ranks
        .as_object()
        .map(|m| m.iter().collect())
        .unwrap_or_default();
    ranked.sort_by_key(|(_, row)| row["order"].as_u64().unwrap_or(u64::MAX));
    let Some((best, _)) = ranked.first() else {
        return format!(
            "sounds {n} \"{query}\": nothing ranked yet ({waiting} still measuring; embeddings need the CLAP model). Ask again in a minute."
        );
    };
    let tasted = ranked.iter().any(|(_, row)| !row["taste"].is_null());
    let mut lines = vec![format!(
        "sounds {n} \"{query}\" ranked by match to the words{}{}:",
        if tasted { " and your taste" } else { "" },
        if waiting > 0 {
            format!(" ({waiting} still measuring)")
        } else {
            String::new()
        }
    )];
    for (index, (id, row)) in ranked.iter().take(8).enumerate() {
        let line = records
            .iter()
            .find(|r| r.id == **id)
            .map_or_else(|| id.to_string(), |r| result_line(data_dir, r, &[]));
        let matched = row["match"]
            .as_i64()
            .map_or("?".to_string(), |m| m.to_string());
        let mut extra = String::new();
        if let Some(taste) = row["taste"].as_i64() {
            extra.push_str(&format!(" · taste {taste}"));
        }
        if let Some(alike) = row["alike"].as_array() {
            extra.push_str(&format!(" · {} alike folded in", alike.len()));
        }
        if let Some(why) = row["why"].as_str() {
            extra.push_str(&format!(" ({why})"));
        }
        lines.push(format!("{}) {line} · match {matched}{extra}", index + 1));
    }
    lines.push(format!(
        "Use one: project {{action:\"import\", source:\"{best}\"}}. Sound effects only on visible actions, one at a time."
    ));
    lines.join("\n")
}

/// `project import yt:<id>` of a found sound effect: its preview comes into the media library
/// with its credit (`importSound`); None when `file` names no found sound.
pub(crate) async fn import(
    svc: &AgentService,
    file: &str,
) -> Option<Result<ToolResponse, AgentError>> {
    let id = crate::inspire::extract_ref_id(file).filter(|id| id.starts_with("yt:"))?;
    let data_dir = svc.config().data_dir.clone();
    read_sound(&data_dir, &id)?;
    Some(import_found(svc, &data_dir, &id).await)
}

/// The `file` of a found sound's credit. Until credits kept their kind, only this told it.
const PREVIEW_FILE: &str = "AAC from YouTube";
/// The `kind` in the credit of an imported sound effect.
const EFFECT: &str = "effect";

/// Whether an imported sound's credit says it is a sound effect found here. A song can have the
/// same video's id.
pub(crate) fn is_found_effect(credit: &Value) -> bool {
    credit["kind"] == EFFECT || credit["file"] == PREVIEW_FILE
}

async fn import_found(
    svc: &AgentService,
    data_dir: &Path,
    id: &str,
) -> Result<ToolResponse, AgentError> {
    let record = measured(svc, id).await.unwrap_or_default();
    let Some(preview) = preview_file(data_dir, id).filter(|_| record.sound.is_some()) else {
        return Ok(ToolResponse::error(
            "not_ready",
            format!(
                "{id} is not measured yet ({}). library {{topic:\"inspire\", name:\"{id}\"}} waits for it.",
                numbers_line(data_dir, &record, &[])
            ),
        ));
    };
    let channel = if record.channel.is_empty() {
        "unknown"
    } else {
        &record.channel
    };
    let line = format!("\"{}\" by {channel} (YouTube) {}", record.title, record.url);
    let mut credit = json!({ "source": "youtube", "id": id, "title": record.title,
        "channel": record.channel, "url": record.url, "license": "unknown" });
    if record.verified {
        credit["verified"] = json!(true);
    }
    credit["line"] = json!(line);
    credit["file"] = json!(PREVIEW_FILE);
    credit["kind"] = json!(EFFECT);
    let mut fields = Map::new();
    fields.insert("credit".into(), credit);
    let name: String = format!("{}.m4a", record.title).chars().take(200).collect();
    let made = crate::media_import::import_media_file_with(
        svc.media(),
        &preview,
        Some(&name),
        None,
        fields,
    )
    .await?;
    svc.emit_event(json!({ "type": "media_imported", "projectId": null, "media": &made.record }));
    let text = format!(
        "{}\ncredit kept with the file: {line}.",
        crate::media_import::imported_text(&made, None)
    );
    Ok(ToolResponse::ok(json!({ "media": &made.record }), text))
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sound_shape_trims_silence_and_finds_its_peak() {
        // 1000 samples a second: 0.5 s of silence, a 1 s burst loudest 0.8 s into it, then silence.
        let mut samples = vec![0f32; 3000];
        for (index, sample) in samples.iter_mut().enumerate().take(1500).skip(500) {
            *sample = 0.2 * (index as f32).sin();
        }
        samples[1300] = 0.9;
        let shape = sound_shape(&samples, 1000).expect("shape");
        assert_eq!(shape.peaks.len(), 64);
        assert!(shape.peaks.contains(&1.0) && shape.peaks.iter().all(|v| (0.0..=1.0).contains(v)));
        let read = (shape.start, shape.end, shape.length, shape.peak_at);
        assert_eq!(read, (0.5, 1.5, 1.0, 0.8));
        assert_eq!(
            sound_shape(&[0.0; 100], 1000),
            Err("The sound is silent.".to_string())
        );
    }

    #[test]
    fn junk_sounds_are_dropped_by_title_and_length() {
        assert_eq!(
            junk_sound("Top 10 whoosh sounds", "whoosh", 3.0),
            Some("compilation")
        );
        assert_eq!(junk_sound("Vine boom", "door", 1.0), Some("meme"));
        assert_eq!(junk_sound("Whoosh", "whoosh", 60.0), Some("long"));
        assert_eq!(junk_sound("Laser whoosh", "whoosh", 2.0), Some("sci-fi"));
        assert_eq!(junk_sound("Laser blast", "laser blast", 2.0), None);
        assert_eq!(junk_sound("Wind ambience", "wind", 40.0), None);
    }
}
