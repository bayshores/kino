//! Brief-driven soundtrack finder (`library {topic:"soundtrack"}`).
//!
//! Sources, reached only when asked:
//! - Wikimedia Commons songs (`commons.rs`), always.
//! - Openverse (CC0, CC BY, CC BY-SA, Public Domain Mark) and Internet Archive netlabels
//!   (same usable licenses) by default when the Settings switch "Find music
//!   and clips online" (`sounds.search`) is on.
//! - Optional YouTube search via `yt-dlp` only when explicitly asked (`source:"youtube"`,
//!   `song:"<title> by <artist>"` / YouTube link / `yt:<id>`, `like:"yt:<id>"`, or `explore`).
//!
//! Candidates, brief, and story shape live in `agent_state.extra["soundtrack"]` in the exact shape
//! `audio_measure::song_facts`, `order::song_title`, `order::draft_spine`, and `status` read.
//! Likes (heard in every project) and rejects (each counts in its own project only) live in
//! `<data_dir>/song-taste.json` (taste_file.rs).
//! Search answers are cached on disk for 24 h (bounded to 256 files, oldest dropped first), and
//! song previews are kept in `<data_dir>/soundtrack/songs/<key>.m4a` (newest 24 stay).
//! Audio is never played, ffmpeg is never run in parallel, and 4K is never decoded.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Utc;
use kino_audio_plan::beats::{SongSection, analyze_beats};
use kino_audio_plan::music::{song_payoff, stretch_drop};
use kino_audio_plan::phrase_cut::{Picture, picture_of};
use kino_audio_plan::song_shape::song_shape;
use kino_ml::catalogs::MUSIC_LANES;
use kino_ml::embeddings::{
    CLAP_MODEL, decode_vector, dot, encode_vector, l2_normalize, mean_vector, song_windows,
};
use kino_schema::{Document, LayerType, Scene};
use kino_store::AgentState;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::AgentService;
use crate::ref_fetch::{BOT_CHECK, NO_JS_RUNTIME};
use crate::song_cut_fit;
use crate::taste_file::{self, Taste};
use crate::types::{AgentError, CallerContext, ToolResponse};

// ---- Limits and endpoints -----------------------------------------------------------------

const OPENVERSE_API: &str = "https://api.openverse.org/v1/audio/";
const ARCHIVE_API: &str = "https://archive.org";
const LISTENBRAINZ_API: &str = "https://api.listenbrainz.org/1";
const USER_AGENT: &str = "kino (https://github.com/bayshores/kino)";
const OPENVERSE_NOTE: &str = "Made using Openverse. Not endorsed or certified by Openverse.";

pub(crate) const RESULTS_LIMIT: usize = 5;
const WORDS_LIMIT: usize = 120;
const MIN_SECONDS: f64 = 20.0;
const CACHE_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const CACHE_FILES_MAX: usize = 256;
const MEASURE_SECONDS: usize = 240;
const MAX_MEGABYTES: u64 = 15;
pub(crate) const KEPT_CANDIDATES: usize = 24;
const PREVIEW_SECONDS: f64 = 90.0;
const PREVIEWS_MAX: usize = 24;
const MIX_LIMIT: usize = 12;
const SEARCH_TIMEOUT_SECS: u64 = 60;
const GRACE_MS: u64 = 8_000;
const DOWNLOAD_TIMEOUT_SECS: u64 = 90;
/// An imported song is taken whole up to this length; a longer upload gives its first part.
const IMPORT_SECONDS: usize = 900;
const WORDS_KEPT: usize = 100;
const DECODE_RATE: u32 = 22_050;
const ENOUGH_MEASURED: usize = 3;
const SONG_WAIT_MS: u64 = 12_000;
/// The longest a song search waits for Wikimedia Commons.
const COMMONS_WAIT: Duration = Duration::from_secs(20);
/// What is off, whose choice it is, and what works without it.
const SEARCH_OFF: &str = "Openverse and Internet Archive songs are off: only the person can turn them on, in kino Settings, \"Find music and clips online\". Without it: songs from Wikimedia Commons (this search), kino's own tracks (library {topic:\"music\"}) and the person's files.";

/// One style that sits at a tempo (up to this BPM): files do not state their tempo, so a search
/// that names one asks for the style first. One plain style each: a longer question is what
/// Commons calls too busy.
const TEMPO_STYLES: [(f64, &str); 7] = [
    (72.0, "ambient"),
    (100.0, "hip hop"),
    (116.0, "funk"),
    (128.0, "house music"),
    (138.0, "techno"),
    (156.0, "trance"),
    (185.0, "drum and bass"),
];

const FILE_HOSTS: [&str; 5] = [
    "jamendo.com",
    "freesound.org",
    "wikimedia.org",
    "ccmixter.org",
    "archive.org",
];

const USABLE_LICENSES: [&str; 4] = ["cc0", "by", "by-sa", "pdm"];
const FEATURES: [&str; 5] = ["bass", "brightness", "density", "dynamics", "vocals"];

/// Each sound lane with its MusicBrainz genre tags and brief-matching words (`EXPLORE_LANES`).
pub(crate) const EXPLORE_LANES: &[(&str, &[&str], &str)] = &[
    (
        "electronic pop",
        &["electropop", "synthpop", "dance-pop"],
        "bright upbeat catchy synth pop electronic modern playful",
    ),
    (
        "house",
        &["french house", "nu disco", "house"],
        "dance club disco groove driving energetic four floor",
    ),
    (
        "guitar",
        &["indie rock", "funk", "indie pop"],
        "band guitar rock funk indie energetic",
    ),
    (
        "hip-hop",
        &["hip hop", "boom bap"],
        "rap hip hop drums sampled",
    ),
    (
        "lo-fi",
        &["lo-fi", "chillhop"],
        "chill mellow relaxed study lo fi",
    ),
    (
        "cinematic",
        &["soundtrack", "modern classical"],
        "cinematic orchestral strings piano epic score film",
    ),
    (
        "synthwave",
        &["synthwave", "chillwave"],
        "retro 80s neon synth driving",
    ),
    (
        "ambient",
        &["ambient", "downtempo"],
        "calm ambient atmospheric slow downtempo",
    ),
    (
        "folk",
        &["indie folk", "folk pop"],
        "acoustic folk singing warm",
    ),
    ("trap", &["trap"], "trap 808 hi hats hard"),
];

const DEFAULT_LANES: [&str; 6] = [
    "electronic pop",
    "guitar",
    "hip-hop",
    "cinematic",
    "house",
    "ambient",
];

const PLAIN_WORDS: [&str; 16] = [
    "music", "beat", "beats", "sound", "song", "songs", "with", "and", "the", "a", "an", "or",
    "no", "not", "very", "some",
];

// ---- Shared locks, rate limits and test stubs ---------------------------------------------

/// Per-source rate limit expiry (ms since epoch).
static BLOCKED_UNTIL: LazyLock<Mutex<HashMap<&'static str, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// Serializes measuring/decoding/preview encoding so ffmpeg never runs in parallel.
static MEASURING_LOCK: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));
/// Serializes taste and word-vector disk writes.
static DISK_WRITES: Mutex<()> = Mutex::new(());
/// Tracks active per-project background measuring tasks so plain list can wait briefly.
static EXPLORING: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Notify>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Default, Clone)]
struct EndpointStubs {
    openverse: Option<String>,
    archive: Option<String>,
    listenbrainz: Option<String>,
    grace_ms: Option<u64>,
    song_wait_ms: Option<u64>,
}

static STUBS: LazyLock<Mutex<EndpointStubs>> =
    LazyLock::new(|| Mutex::new(EndpointStubs::default()));

#[cfg(test)]
fn set_stubs(stubs: EndpointStubs) {
    *STUBS.lock().unwrap_or_else(|e| e.into_inner()) = stubs;
}

fn openverse_api() -> String {
    STUBS
        .lock()
        .ok()
        .and_then(|s| s.openverse.clone())
        .or_else(|| {
            std::env::var("KINO_SOUNDTRACK_OPENVERSE_API")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| OPENVERSE_API.to_string())
}

pub(crate) fn archive_api() -> String {
    STUBS
        .lock()
        .ok()
        .and_then(|s| s.archive.clone())
        .or_else(|| {
            std::env::var("KINO_SOUNDTRACK_ARCHIVE_API")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| ARCHIVE_API.to_string())
}

fn listenbrainz_api() -> String {
    STUBS
        .lock()
        .ok()
        .and_then(|s| s.listenbrainz.clone())
        .or_else(|| {
            std::env::var("KINO_SOUNDTRACK_LISTENBRAINZ_API")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| LISTENBRAINZ_API.to_string())
}

fn grace_ms() -> u64 {
    STUBS
        .lock()
        .ok()
        .and_then(|s| s.grace_ms)
        .unwrap_or(GRACE_MS)
}

fn song_wait_ms() -> u64 {
    STUBS
        .lock()
        .ok()
        .and_then(|s| s.song_wait_ms)
        .unwrap_or(SONG_WAIT_MS)
}

// ---- Regexes ------------------------------------------------------------------------------

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("soundtrack pattern")
}

static OPENVERSE_ID_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^openverse:([0-9a-f-]{36})$"));
static YT_ID_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^yt:([A-Za-z0-9_-]{11})$"));
static ARCHIVE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^archive:([A-Za-z0-9._-]{1,100})/([^\s/]{1,240})$"));
static SONG_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:yt-[A-Za-z0-9_-]{11}|ov-[0-9a-f-]{36}|ia-[A-Za-z0-9_-]{1,120}|cm-[0-9]{1,12})$")
});
static LICENSE_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)creativecommons\.org/(?:licenses/([a-z-]+)|publicdomain/(zero|mark))/(\d+(?:\.\d+)?)")
});
static EXPLICIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(?:fuck\w*|shit\w*|bitch\w*|cunt\w*|nigg\w*|fagg\w*|porn\w*|pussy|whore\w*|slut\w*)\b",
    )
});
static ARCHIVE_IDENT_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9._-]{1,100}$"));
static JUNK_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)type beat|\[\s*free\s*\]|\bfree\b[^|]*\bbeats?\b|beat ?tape|\bloops?\b|\b\d{2,3}\s?bpm\b|\bpractice\b|drum(?:less)? track|backing track|play[- ]?along|geometry dash|gameplay|\blevel\b|minecraft|fortnite|roblox|\bhow to\b|\btutorial\b|\b1 ?hour\b|\b\d+\s*hours?\b|slowed|reverb|sped up|nightcore|\bcover\b",
    )
});
static NOT_THE_SONG_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(review|reaction|tutorial|deconstruction|breakdown|full album|live|lyrics?|slowed|sped up|reverb|nightcore|8d|mix|mixtape|best of|cover|remake|karaoke|instrumental|\d+\s*hours?)\b",
    )
});
static MIX_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:original|radio|extended|club|dub|vocal|instrumental)\s+$"));
static OFFICIAL_BRACKET_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\(official[^)]*\)|\[[^\]]*\]"));
static TOPIC_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\s+-\s+Topic$"));
static YT_LINK_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?:youtube\.com/(?:watch\?(?:.*&)?v=|shorts/)|youtu\.be/)([A-Za-z0-9_-]{11})")
});
static FEAT_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\((?:feat|ft)\.?[^)]*\)|\s(?:feat|ft)\.?\s.*$"));
static PAREN_OR_BRACKET_RE: LazyLock<Regex> = LazyLock::new(|| re(r"\([^)]*\)|\[[^\]]*\]"));
static MBID_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"));
static USE_NO_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(use|no)\s+(\S+)$"));
static NON_ALNUM_RE: LazyLock<Regex> = LazyLock::new(|| re(r"[^a-z0-9]+"));
static NON_SAFE_KEY_RE: LazyLock<Regex> = LazyLock::new(|| re(r"[^A-Za-z0-9_-]+"));
static UNASKED_RECORDING_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"\b(?:live|karaoke|lyrics?|instrumental|remix)\b"));

// ---- Small numeric and text helpers -------------------------------------------------------

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale + 0.5).floor() / scale
}

fn round_int(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

fn clamp01(value: f64) -> f64 {
    value.clamp(0.0, 1.0)
}

fn clamp100(value: f64) -> i64 {
    round_int(value.clamp(0.0, 100.0))
}

fn mean_f64(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

fn percentile_f64(values: &[f64], share: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = ((share * (sorted.len() - 1) as f64).floor() as isize)
        .clamp(0, (sorted.len() - 1) as isize) as usize;
    sorted[idx]
}

fn fmt_num(value: f64) -> String {
    let v = value + 0.0;
    if v.fract().abs() < 1e-9 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

fn clean_str(value: Option<&Value>, fallback: &str) -> String {
    let raw = match value {
        None | Some(Value::Null) => fallback.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    let folded: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    if folded.is_empty() {
        fallback.to_string()
    } else {
        folded
    }
}

fn clean_text(raw: &str, max_chars: usize) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}

fn short_title(title: &str) -> String {
    if title.chars().count() > 24 {
        format!("{}\u{2026}", title.chars().take(23).collect::<String>())
    } else {
        title.to_string()
    }
}

fn plain_text(text: &str) -> String {
    let folded: String = text
        .to_lowercase()
        .nfkd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect();
    NON_ALNUM_RE.replace_all(&folded, " ").trim().to_string()
}

fn core_title(title: &str) -> String {
    let without_feat = FEAT_RE.replace_all(title, "");
    let without_parens = PAREN_OR_BRACKET_RE.replace_all(&without_feat, "");
    plain_text(&without_parens)
}

fn words_of(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    NON_ALNUM_RE
        .split(&lower)
        .filter(|w| !w.is_empty() && !PLAIN_WORDS.contains(w))
        .map(String::from)
        .collect()
}

fn search_terms(words: &str) -> Vec<String> {
    let lower = words.to_lowercase();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for word in NON_ALNUM_RE.split(&lower) {
        if word.len() <= 2
            || word == "bpm"
            || word.bytes().any(|b| b.is_ascii_digit())
            || matches!(word, "and" | "not" | "the")
        {
            continue;
        }
        if seen.insert(word.to_string()) {
            out.push(word.to_string());
            if out.len() >= 6 {
                break;
            }
        }
    }
    out
}

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_encode_path_segment(input: &str) -> String {
    // Percent-encode URI component (leaves ! ' ( ) * unencoded in download URLs).
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let safe = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if safe {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// ---- Song keys, licenses and parsing ------------------------------------------------------

/// File-safe key for a candidate song ID: `yt-<id>`, `ov-<uuid>`, `ia-<archive>` or
/// `cm-<Commons page>`.
pub(crate) fn song_key(id: &str) -> Option<String> {
    if let Some(cap) = YT_ID_RE.captures(id) {
        return Some(format!("yt-{}", &cap[1]));
    }
    if ARCHIVE_ID_RE.is_match(id) {
        return Some(format!("ia-{}", archive_key(id)));
    }
    if let Some(cap) = OPENVERSE_ID_RE.captures(id) {
        return Some(format!("ov-{}", cap[1].to_ascii_lowercase()));
    }
    if let Some(page) = id.strip_prefix("commons:")
        && (1..=12).contains(&page.len())
        && page.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(format!("cm-{page}"));
    }
    None
}

fn archive_key(id: &str) -> String {
    let tail = id.strip_prefix("archive:").unwrap_or(id);
    let name = NON_SAFE_KEY_RE.replace_all(tail, "_").into_owned();
    if name.len() <= 120 {
        return name;
    }
    let mut hash: u32 = 0x811c_9dc5;
    for ch in id.chars() {
        hash = (hash ^ (ch as u32)).wrapping_mul(0x0100_0193);
    }
    format!("{}_{hash:08x}", &name[..111])
}

/// Human-readable license label: `CC0 1.0`, `CC BY 4.0`, `Public Domain Mark 1.0`.
pub(crate) fn license_name(license: &str, version: Option<&str>) -> String {
    let id = license.to_ascii_lowercase();
    if id == "cc0" {
        return "CC0 1.0".to_string();
    }
    if id == "pdm" {
        return "Public Domain Mark 1.0".to_string();
    }
    match version.filter(|v| !v.is_empty()) {
        Some(v) => format!("CC {} {v}", id.to_ascii_uppercase()),
        None => format!("CC {}", id.to_ascii_uppercase()),
    }
}

/// Parse a Creative Commons URL into `(short_license, version)`.
pub(crate) fn license_from_url(url: &str) -> Option<(String, String)> {
    let cap = LICENSE_URL_RE.captures(url)?;
    let license = if let Some(kind) = cap.get(1) {
        kind.as_str().to_ascii_lowercase()
    } else if cap
        .get(2)
        .is_some_and(|m| m.as_str().eq_ignore_ascii_case("zero"))
    {
        "cc0".to_string()
    } else {
        "pdm".to_string()
    };
    let version = cap.get(3)?.as_str().to_string();
    Some((license, version))
}

/// `" · CC BY 4.0"` when a candidate has a stated license, empty for YouTube or unknown.
pub(crate) fn license_tag(candidate: &Value) -> String {
    let license = candidate
        .get("license")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !license.is_empty() && !license.to_ascii_lowercase().contains("unknown") {
        format!(" · {license}")
    } else {
        String::new()
    }
}

fn allowed_filetype(ft: &str) -> bool {
    matches!(ft, "mp3" | "wav" | "ogg" | "flac")
}

/// Parse Openverse audio search JSON into soundtrack candidates.
pub(crate) fn parse_openverse_music(body: &Value) -> Vec<Value> {
    let Some(records) = body.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for record in records {
        let Some(id) = record.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(url) = record.get("url").and_then(Value::as_str) else {
            continue;
        };
        let license = record
            .get("license")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if !USABLE_LICENSES.contains(&license.as_str()) {
            continue;
        }
        let raw_ft = record
            .get("filetype")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut filetype = if raw_ft.len() == 4
            && raw_ft.starts_with("mp3")
            && raw_ft.as_bytes()[3].is_ascii_digit()
        {
            "mp3".to_string()
        } else {
            raw_ft
        };
        if filetype.is_empty()
            && let Ok(parsed) = url::Url::parse(url)
        {
            let seg = parsed.path().rsplit('/').next().unwrap_or("");
            if let Some((_, ext)) = seg.rsplit_once('.') {
                filetype = ext.to_ascii_lowercase();
            }
        }
        if !allowed_filetype(&filetype) {
            continue;
        }
        let duration_ms = record
            .get("duration")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let seconds = round_to(duration_ms / 1000.0, 1);
        if seconds < MIN_SECONDS {
            continue;
        }
        let title = clean_str(record.get("title"), "untitled song");
        let creator = clean_str(record.get("creator"), "unknown");
        let page = record
            .get("foreign_landing_url")
            .and_then(Value::as_str)
            .map(String::from);
        let version = record.get("license_version").and_then(Value::as_str);
        let lic_name = license_name(&license, version);
        let license_url = record
            .get("license_url")
            .and_then(Value::as_str)
            .map(String::from);
        let provider_val = record
            .get("source")
            .filter(|v| !v.is_null())
            .or_else(|| record.get("provider"));
        let provider = clean_str(provider_val, "openverse");
        let credit = format!(
            "\"{title}\" by {creator}{}, {lic_name}{}",
            page.as_deref()
                .map(|p| format!(" ({p})"))
                .unwrap_or_default(),
            license_url
                .as_deref()
                .map(|u| format!(" ({u})"))
                .unwrap_or_default()
        );
        out.push(json!({
            "id": format!("openverse:{}", id.to_ascii_lowercase()),
            "source": "openverse",
            "use": "licensed",
            "title": title,
            "creator": creator,
            "seconds": seconds,
            "provider": provider,
            "page": page,
            "url": url,
            "filetype": filetype,
            "license": lic_name,
            "licenseUrl": license_url,
            "credit": credit,
        }));
    }
    out
}

#[derive(Debug, Clone)]
pub(crate) struct ArchiveItem {
    pub identifier: String,
    pub album: String,
    pub creator: String,
    pub license: String,
    pub license_url: Option<String>,
}

fn first_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => Some(s.clone()),
        Value::Array(arr) => arr.iter().find_map(|v| v.as_str().map(String::from)),
        _ => None,
    }
}

fn clock_seconds(text: &str) -> f64 {
    let trimmed = text.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return 0.0;
    }
    let mut sum = 0.0;
    for part in parts {
        if part.is_empty()
            || part.len() > 2 && sum > 0.0
            || !part.bytes().all(|b| b.is_ascii_digit())
        {
            return 0.0;
        }
        let Ok(n) = part.parse::<f64>() else {
            return 0.0;
        };
        sum = sum * 60.0 + n;
    }
    sum
}

fn length_seconds(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => {
            if s.contains(':') {
                clock_seconds(s)
            } else {
                s.trim().parse::<f64>().unwrap_or(0.0)
            }
        }
        _ => 0.0,
    }
}

/// Parse Internet Archive `advancedsearch.php` response into usable-license items.
pub(crate) fn parse_archive_search(body: &Value) -> Vec<ArchiveItem> {
    let Some(docs) = body
        .get("response")
        .and_then(|r| r.get("docs"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for doc in docs {
        let identifier = doc.get("identifier").and_then(Value::as_str).unwrap_or("");
        if !ARCHIVE_IDENT_RE.is_match(identifier) {
            continue;
        }
        let license_url = first_string(doc.get("licenseurl"));
        let Some((license, version)) = license_url.as_deref().and_then(license_from_url) else {
            continue;
        };
        if !USABLE_LICENSES.contains(&license.as_str()) {
            continue;
        }
        let raw_title = first_string(doc.get("title"));
        let raw_creator = first_string(doc.get("creator"));
        let combined = format!(
            "{} {}",
            raw_title.as_deref().unwrap_or(""),
            raw_creator.as_deref().unwrap_or("")
        );
        if EXPLICIT_RE.is_match(&combined) {
            continue;
        }
        let album = raw_title
            .as_deref()
            .map(|t| clean_text(t, 120))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| identifier.to_string());
        let creator = raw_creator
            .as_deref()
            .map(|c| clean_text(c, 120))
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        out.push(ArchiveItem {
            identifier: identifier.to_string(),
            album,
            creator,
            license: license_name(&license, Some(&version)),
            license_url,
        });
    }
    out
}

/// Parse one Archive item's `metadata/<id>/files` JSON into track candidates.
pub(crate) fn parse_archive_files(item: &ArchiveItem, body: &Value, words: &str) -> Vec<Value> {
    let Some(files) = body.get("result").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut group_order: Vec<String> = Vec::new();
    let mut songs: HashMap<String, Vec<(usize, &Value)>> = HashMap::new();
    for (index, file) in files.iter().enumerate() {
        let name = file.get("name").and_then(Value::as_str).unwrap_or("");
        let format = file.get("format").and_then(Value::as_str).unwrap_or("");
        if !name.to_ascii_lowercase().ends_with(".mp3")
            || !format.to_ascii_lowercase().contains("mp3")
        {
            continue;
        }
        let key = if file.get("source").and_then(Value::as_str) == Some("derivative")
            && let Some(orig) = file.get("original").and_then(Value::as_str)
        {
            orig.to_string()
        } else {
            name.to_string()
        };
        if !songs.contains_key(&key) {
            group_order.push(key.clone());
        }
        songs.entry(key).or_default().push((index, file));
    }
    let size_limit = MAX_MEGABYTES * 1024 * 1024;
    let wanted = search_terms(words);
    let page = format!("https://archive.org/details/{}", item.identifier);
    let lic_clause = format!(
        "{}{}",
        item.license,
        item.license_url
            .as_deref()
            .map(|u| format!(" ({u})"))
            .unwrap_or_default()
    );
    let size_of = |file: &Value| -> u64 {
        match file.get("size") {
            Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
            Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
            _ => 0,
        }
    };
    let parse_track = |value: Option<&Value>| -> i64 {
        let text = match value {
            Some(Value::String(s)) => s.as_str(),
            Some(Value::Number(n)) => return n.as_i64().unwrap_or(1000),
            _ => return 1000,
        };
        let digits: String = text
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        digits.parse::<i64>().unwrap_or(1000)
    };

    let mut ranked: Vec<((u8, i64, usize), Value)> = Vec::new();
    for key in group_order {
        let Some(versions) = songs.get(&key) else {
            continue;
        };
        let mut eligible: Vec<(usize, &Value)> = versions
            .iter()
            .copied()
            .filter(|(_, f)| size_of(f) <= size_limit)
            .collect();
        eligible.sort_by_key(|a| std::cmp::Reverse(size_of(a.1)));
        let Some(&(file_idx, file)) = eligible.first() else {
            continue;
        };
        let seconds = round_to(
            versions
                .iter()
                .find_map(|(_, f)| f.get("length").filter(|v| !v.is_null()))
                .map(|v| length_seconds(Some(v)))
                .unwrap_or(0.0),
            1,
        );
        if seconds < MIN_SECONDS {
            continue;
        }
        let name = file.get("name").and_then(Value::as_str).unwrap_or("");
        let id = format!(
            "archive:{}/{}",
            item.identifier,
            percent_encode_component(name)
        );
        if !ARCHIVE_ID_RE.is_match(&id) {
            continue;
        }
        let named = versions.iter().find_map(|(_, f)| {
            f.get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| (t, *f))
        });
        let raw_title = named.map(|(t, _)| t.to_string()).unwrap_or_else(|| {
            let base = name.rsplit('/').next().unwrap_or(name);
            base.strip_suffix(".mp3")
                .or_else(|| base.strip_suffix(".MP3"))
                .unwrap_or(base)
                .to_string()
        });
        let title = clean_text(&raw_title, 120);
        let title = if title.is_empty() {
            "untitled song".to_string()
        } else {
            title
        };
        if EXPLICIT_RE.is_match(&title) {
            continue;
        }
        let creator = versions
            .iter()
            .find_map(|(_, f)| f.get("creator").and_then(Value::as_str))
            .map(|c| clean_text(c, 120))
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| item.creator.clone());
        let encoded_path = name
            .split('/')
            .map(percent_encode_path_segment)
            .collect::<Vec<_>>()
            .join("/");
        let url = format!(
            "https://archive.org/download/{}/{encoded_path}",
            item.identifier
        );
        let credit = format!(
            "\"{title}\" by {creator} (from \"{}\", {page}), {lic_clause}",
            item.album
        );
        let title_lower = title.to_lowercase();
        let word_hit: u8 = if wanted.iter().any(|w| title_lower.contains(w)) {
            0
        } else {
            1
        };
        let track_num = parse_track(
            named
                .and_then(|(_, f)| f.get("track"))
                .or_else(|| file.get("track")),
        );
        ranked.push((
            (word_hit, track_num, file_idx),
            json!({
                "id": id,
                "source": "archive",
                "use": "licensed",
                "title": title,
                "creator": creator,
                "seconds": seconds,
                "album": item.album,
                "provider": "archive.org",
                "page": page,
                "url": url,
                "filetype": "mp3",
                "license": item.license,
                "licenseUrl": item.license_url,
                "credit": credit,
            }),
        ));
    }
    ranked.sort_by_key(|(order, _)| *order);
    ranked.into_iter().map(|(_, c)| c).collect()
}

/// Build the Internet Archive `advancedsearch.php` query restricted to usable CC netlabel audio.
pub(crate) fn archive_query(words: &str) -> String {
    let terms = search_terms(words);
    let match_clause = if terms.is_empty() {
        String::new()
    } else {
        let any = terms.join(" OR ");
        format!(" AND (title:({any}) OR subject:({any}) OR description:({any}))")
    };
    let mut licenses = Vec::new();
    for scheme in ["http", "https"] {
        for kind in ["by", "by-sa"] {
            for version in ["1.0", "2.0", "2.5", "3.0", "4.0"] {
                licenses.push(format!(
                    "licenseurl:\"{scheme}://creativecommons.org/licenses/{kind}/{version}/\""
                ));
            }
        }
        licenses.push(format!(
            "licenseurl:\"{scheme}://creativecommons.org/publicdomain/zero/1.0/\""
        ));
        licenses.push(format!(
            "licenseurl:\"{scheme}://creativecommons.org/publicdomain/mark/1.0/\""
        ));
    }
    format!(
        "collection:netlabels AND mediatype:audio{match_clause} AND ({})",
        licenses.join(" OR ")
    )
}

/// True for a YouTube title that is never a song itself (`JUNK`).
pub(crate) fn junk_title(title: &str) -> bool {
    JUNK_RE.is_match(title)
}

fn not_the_song_matches(text: &str) -> Vec<String> {
    NOT_THE_SONG_RE
        .find_iter(text)
        .filter_map(|m| {
            let word = m.as_str().to_lowercase();
            if word == "mix" && MIX_PREFIX_RE.is_match(&text[..m.start()]) {
                return None;
            }
            Some(word)
        })
        .collect()
}

/// Filter and normalize raw yt-dlp JSON results into YouTube song candidates.
pub(crate) fn youtube_candidates(results: &[Value], query: &str) -> Vec<Value> {
    let asked: HashSet<String> = not_the_song_matches(query).into_iter().collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in results {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        let duration = entry.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        if !(MIN_SECONDS..=600.0).contains(&duration) {
            continue;
        }
        let title = entry.get("title").and_then(Value::as_str).unwrap_or("");
        if junk_title(title) {
            continue;
        }
        if not_the_song_matches(title)
            .iter()
            .any(|word| !asked.contains(word))
        {
            continue;
        }
        let lower_title = title.to_lowercase();
        let cleaned = OFFICIAL_BRACKET_RE.replace_all(&lower_title, "");
        let norm: String = NON_ALNUM_RE.replace_all(&cleaned, "").into_owned();
        if !seen.insert(norm) {
            continue;
        }
        out.push(song_candidate(entry, id));
    }
    out
}

fn song_candidate(entry: &Value, id: &str) -> Value {
    let raw_channel = entry
        .get("channel")
        .or_else(|| entry.get("uploader"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_topic = TOPIC_SUFFIX_RE.is_match(raw_channel);
    let creator_raw = TOPIC_SUFFIX_RE.replace(raw_channel, "");
    let creator = clean_text(&creator_raw, 120);
    let creator = if creator.is_empty() {
        "unknown".to_string()
    } else {
        creator
    };
    let title = clean_str(entry.get("title"), "untitled");
    let seconds = round_to(
        entry.get("duration").and_then(Value::as_f64).unwrap_or(0.0),
        1,
    );
    let page = entry
        .get("url")
        .or_else(|| entry.get("webpage_url"))
        .and_then(Value::as_str)
        .map(String::from);
    let mut obj = Map::new();
    obj.insert("id".into(), json!(id));
    obj.insert("source".into(), json!("youtube"));
    obj.insert("title".into(), json!(title));
    obj.insert("creator".into(), json!(creator));
    obj.insert("seconds".into(), json!(seconds));
    obj.insert("page".into(), json!(page));
    obj.insert("license".into(), Value::Null);
    if is_topic {
        obj.insert("topic".into(), json!(true));
    }
    if entry.get("verified").and_then(Value::as_bool) == Some(true)
        || entry.get("channel_is_verified").and_then(Value::as_bool) == Some(true)
    {
        obj.insert("verified".into(), json!(true));
    }
    Value::Object(obj)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NamedSong {
    pub id: Option<String>,
    pub artist: Option<String>,
    pub title: Option<String>,
    pub words: String,
}

/// Parse a user-named song (`"Title by Artist"`, `"Artist - Title"`, YouTube link, or `yt:<id>`).
pub(crate) fn named_song(text: &str) -> Option<NamedSong> {
    let asked = clean_text(text, WORDS_LIMIT);
    if asked.is_empty() {
        return None;
    }
    if let Some(cap) = YT_LINK_RE
        .captures(&asked)
        .or_else(|| YT_ID_RE.captures(&asked))
    {
        let vid = cap[1].to_string();
        return Some(NamedSong {
            id: Some(format!("yt:{vid}")),
            artist: None,
            title: None,
            words: vid,
        });
    }
    static BY_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(.+?)\s+by\s+(.+)$"));
    static DASH_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^(.+?)\s+[-\u{2013}]\s+(.+)$"));
    if let Some(cap) = BY_RE.captures(&asked) {
        let title = cap[1]
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .to_string();
        let artist = cap[2].trim().to_string();
        let words = catalog_query(&artist, &title);
        return Some(NamedSong {
            id: None,
            artist: Some(artist),
            title: Some(title),
            words,
        });
    }
    if let Some(cap) = DASH_RE.captures(&asked) {
        let artist = cap[1].trim().to_string();
        let title = cap[2].trim().to_string();
        let words = catalog_query(&artist, &title);
        return Some(NamedSong {
            id: None,
            artist: Some(artist),
            title: Some(title),
            words,
        });
    }
    Some(NamedSong {
        id: None,
        artist: None,
        title: None,
        words: asked,
    })
}

/// YouTube search query for one catalog song (`"Artist - Title"`).
pub(crate) fn catalog_query(artist: &str, title: &str) -> String {
    static FEAT_PAREN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\((?:feat|ft)\.?[^)]*\)"));
    let clean_t = FEAT_PAREN.replace_all(title, "");
    format!("{artist} - {}", clean_t.trim())
        .chars()
        .take(120)
        .collect()
}

/// Pick the best YouTube result matching a catalog `(artist, title, seconds)`.
pub(crate) fn pick_recording(
    results: &[Value],
    artist: &str,
    title: &str,
    seconds: Option<f64>,
) -> Option<Value> {
    let wanted_title = core_title(title);
    let wanted_artist = plain_text(artist);
    let own = plain_text(title);
    if wanted_title.is_empty() {
        return None;
    }
    let mut best: Option<(&Value, f64)> = None;
    for entry in results {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        let raw_title = entry.get("title").and_then(Value::as_str).unwrap_or("");
        let raw_channel = entry
            .get("channel")
            .or_else(|| entry.get("uploader"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let named = plain_text(raw_title);
        let channel = plain_text(raw_channel)
            .strip_suffix(" topic")
            .unwrap_or(&plain_text(raw_channel))
            .to_string();
        if junk_title(raw_title) || !named.contains(&wanted_title) {
            continue;
        }
        if !channel.contains(&wanted_artist)
            && !named.contains(&wanted_artist)
            && !(!channel.is_empty() && wanted_artist.contains(&channel))
        {
            continue;
        }
        let stripped = named.replace(&own, "");
        if UNASKED_RECORDING_RE.is_match(&stripped) {
            continue;
        }
        if let Some(secs) = seconds.filter(|s| *s > 0.0) {
            let dur = entry.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
            if (dur - secs).abs() > (secs * 0.15).max(20.0) {
                continue;
            }
        }
        let mut score = 0.0;
        if TOPIC_SUFFIX_RE.is_match(raw_channel) {
            score += 3.0;
        }
        if named.contains("official audio") {
            score += 2.0;
        }
        if entry.get("verified").and_then(Value::as_bool) == Some(true)
            || entry.get("channel_is_verified").and_then(Value::as_bool) == Some(true)
        {
            score += 1.0;
        }
        if named.contains("official") {
            score += 0.5;
        }
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((entry, score));
        }
    }
    best.and_then(|(entry, _)| {
        youtube_candidates(std::slice::from_ref(entry), title)
            .into_iter()
            .next()
    })
}

/// Cap candidates to `limit`, keeping valued ones (queued, measured, noted, picked) and dropping
/// rejected then unvalued oldest first.
pub(crate) fn keep_candidates(list: &[Value], limit: usize) -> Vec<Value> {
    let valued = |entry: &Value| {
        truthy(&entry["queued"])
            || truthy(&entry["measure"])
            || truthy(&entry["note"])
            || truthy(&entry["picked"])
    };
    let mut extra = list.len().saturating_sub(limit);
    let mut kept = Vec::with_capacity(list.len());
    for entry in list {
        if extra > 0 && truthy(&entry["rejected"]) && !truthy(&entry["picked"]) {
            extra -= 1;
            continue;
        }
        kept.push(entry.clone());
    }
    let mut kept2 = Vec::with_capacity(kept.len());
    for entry in kept {
        if extra > 0 && !valued(&entry) {
            extra -= 1;
            continue;
        }
        kept2.push(entry);
    }
    if kept2.len() > limit {
        kept2.drain(..kept2.len() - limit);
    }
    kept2
}

/// Names the earlier songs that `after` no longer holds, but not the ones the agent rejected.
fn left_the_list(before: &[Value], after: &[Value]) -> Option<String> {
    let gone: Vec<&Value> = (before.iter())
        .filter(|song| !truthy(&song["rejected"]))
        .filter(|song| !after.iter().any(|kept| kept["id"] == song["id"]))
        .collect();
    let named: Vec<&str> = (gone.iter().take(3))
        .map(|song| song["title"].as_str().or(song["id"].as_str()))
        .collect::<Option<_>>()?;
    let more = match gone.len().saturating_sub(named.len()) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    (!named.is_empty()).then(|| {
        format!(
            "Left the list, which keeps {KEPT_CANDIDATES} songs: {}{more}. A song you measure or queue stays: do that right after its search.",
            named.join(", ")
        )
    })
}

/// Choose 4 to 6 lanes for `explore`, skipping closed and `brief.not`-matched lanes.
pub(crate) fn explore_lanes(
    brief: Option<&SoundtrackBrief>,
    scores: Option<&HashMap<String, f64>>,
    excluded: &[String],
    count: usize,
) -> Vec<String> {
    let wanted = if count == 0 { 5 } else { count }.clamp(4, 6);
    let closed: HashSet<&str> = excluded.iter().map(String::as_str).collect();
    let lane_words = |id: &str| -> HashSet<String> {
        let Some(&(_, tags, words)) = EXPLORE_LANES.iter().find(|(k, _, _)| *k == id) else {
            return HashSet::new();
        };
        words_of(&format!("{id} {} {words}", tags.join(" ")))
            .into_iter()
            .collect()
    };
    let named_in_not = |id: &str| -> bool {
        let Some(brief) = brief else { return false };
        let set = lane_words(id);
        brief
            .not
            .iter()
            .any(|phrase| words_of(phrase).iter().any(|w| set.contains(w)))
    };
    let want_words = brief.map(|b| words_of(&b.want)).unwrap_or_default();
    let mut order: Vec<&str> = DEFAULT_LANES.to_vec();
    for &(id, _, _) in EXPLORE_LANES {
        if !order.contains(&id) {
            order.push(id);
        }
    }
    let mut ranked: Vec<(String, usize, f64)> = order
        .into_iter()
        .filter(|id| !closed.contains(id) && !named_in_not(id))
        .enumerate()
        .map(|(place, id)| {
            let score = if brief.is_some() {
                let set = lane_words(id);
                let vec_score = scores.and_then(|s| s.get(id)).copied().unwrap_or(0.0) * 100.0;
                let word_hits = want_words.iter().filter(|w| set.contains(*w)).count() as f64;
                vec_score + word_hits
            } else {
                0.0
            };
            (id.to_string(), place, score)
        })
        .collect();
    ranked.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.1.cmp(&b.1)));
    ranked
        .into_iter()
        .take(wanted)
        .map(|(id, _, _)| id)
        .collect()
}

/// Parse ListenBrainz `lb-radio/tags` response into sorted recording MBIDs.
pub(crate) fn parse_tag_recordings(body: &Value) -> Vec<String> {
    let Some(rows) = body.as_array() else {
        return Vec::new();
    };
    let mut items: Vec<(String, u8, i64, usize)> = rows
        .iter()
        .enumerate()
        .filter_map(|(place, row)| {
            let id = row.get("recording_mbid").and_then(Value::as_str)?;
            if !MBID_RE.is_match(id) {
                return None;
            }
            let by = match row.get("source").and_then(Value::as_str) {
                Some("recording") => 0,
                Some("release-group") => 1,
                _ => 2,
            };
            let count = row.get("tag_count").and_then(Value::as_i64).unwrap_or(0);
            Some((id.to_string(), by, count, place))
        })
        .collect();
    items.sort_by(|a, b| a.1.cmp(&b.1).then(b.2.cmp(&a.2)).then(a.3.cmp(&b.3)));
    items.into_iter().map(|(id, _, _, _)| id).collect()
}

#[derive(Debug, Clone)]
pub(crate) struct CatalogSong {
    pub artist: String,
    pub title: String,
    pub seconds: Option<f64>,
    pub tags: Vec<String>,
}

/// Parse ListenBrainz `metadata/recording` response in `ids` order.
pub(crate) fn parse_recordings(body: &Value, ids: &[String], tag: &str) -> Vec<CatalogSong> {
    let mut out = Vec::new();
    for id in ids {
        let Some(row) = body.get(id) else {
            continue;
        };
        let artist_val = row
            .get("artist")
            .and_then(|a| a.get("artists"))
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|a| a.get("name"))
            .or_else(|| row.get("artist").and_then(|a| a.get("name")));
        let artist = clean_str(artist_val, "");
        let title = clean_str(row.get("recording").and_then(|r| r.get("name")), "");
        if artist.is_empty() || title.is_empty() || EXPLICIT_RE.is_match(&title) {
            continue;
        }
        let secs = row
            .get("recording")
            .and_then(|r| r.get("length"))
            .and_then(Value::as_f64)
            .map(|ms| ms / 1000.0)
            .filter(|s| s.is_finite() && *s > 0.0);
        if let Some(s) = secs
            && !(60.0..=600.0).contains(&s)
        {
            continue;
        }
        out.push(CatalogSong {
            artist,
            title,
            seconds: secs.map(|s| round_to(s, 1)),
            tags: vec![tag.to_string()],
        });
    }
    out
}

/// Preview stretch: whole song if short, else `limit` seconds anchored before build or drop.
pub(crate) fn preview_stretch(seconds: f64, sections: &[Value], limit: f64) -> (f64, f64) {
    let length = seconds.max(0.0);
    if length <= limit {
        return (0.0, round_to(length, 1));
    }
    let drop = sections
        .iter()
        .find(|p| p.get("kind").and_then(Value::as_str) == Some("drop"))
        .and_then(|p| p.get("at").and_then(Value::as_f64));
    let build = sections
        .iter()
        .rfind(|p| {
            p.get("kind").and_then(Value::as_str) == Some("build")
                && p.get("at")
                    .and_then(Value::as_f64)
                    .is_some_and(|at| drop.is_none_or(|d| at <= d))
        })
        .and_then(|p| p.get("at").and_then(Value::as_f64));
    let anchor = if let Some(b) = build {
        b - 5.0
    } else if let Some(d) = drop {
        d - 20.0
    } else {
        0.0
    };
    let from = round_to(anchor.clamp(0.0, (length - limit).max(0.0)), 1);
    (from, limit)
}

// ---- Energy curve, audio features, and compare-to-story -----------------------------------

/// Loudness curve per `step` seconds, 0..=100 (100 is loudest second, 0 is 50 dB quieter or silent).
pub(crate) fn energy_curve(samples: &[f32], sample_rate: f64, step: f64) -> Vec<i64> {
    let size = ((sample_rate * step).round() as usize).max(1);
    let mut decibels = Vec::new();
    let mut start = 0;
    while start < samples.len() {
        let end = (start + size).min(samples.len());
        let sum: f64 = samples[start..end]
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum();
        let rms = (sum / (end - start).max(1) as f64).sqrt();
        decibels.push(if rms > 0.0 {
            20.0 * rms.log10()
        } else {
            -120.0
        });
        start += size;
    }
    let loudest = decibels.iter().copied().fold(-120.0_f64, f64::max);
    decibels
        .into_iter()
        .map(|db| clamp100(((db - (loudest - 50.0)) / 50.0) * 100.0))
        .collect()
}

/// Fallback section detection from a 1 s energy curve (`songSections`).
pub(crate) fn song_sections_from_curve(curve: &[i64]) -> Vec<Value> {
    if curve.is_empty() {
        return Vec::new();
    }
    let smooth: Vec<f64> = (0..curve.len())
        .map(|i| {
            let from = i.saturating_sub(1);
            let to = (i + 2).min(curve.len());
            let sum: i64 = curve[from..to].iter().sum();
            sum as f64 / (to - from) as f64
        })
        .collect();
    let before = |index: usize| -> f64 {
        let from = index.saturating_sub(4);
        if from == index {
            smooth[index]
        } else {
            mean_f64(&smooth[from..index])
        }
    };
    let mut sections: Vec<(usize, &'static str)> = Vec::new();
    let last_of = |list: &[(usize, &str)], kind: &str| -> isize {
        list.iter()
            .rev()
            .find(|(_, k)| *k == kind)
            .map_or(isize::MIN / 2, |(at, _)| *at as isize)
    };
    for index in 4..smooth.len() {
        let last_drop = last_of(&sections, "drop");
        if smooth[index] >= 70.0
            && smooth[index] - before(index) >= 20.0
            && (index as isize) - last_drop >= 8
        {
            let from = index.saturating_sub(12);
            let mut low = from;
            for j in (from + 1)..index {
                if smooth[j] < smooth[low] {
                    low = j;
                }
            }
            if smooth[index] - smooth[low] >= 15.0 && low + 1 < index && (low as isize) > last_drop
            {
                sections.push((low, "build"));
            }
            sections.push((index, "drop"));
        } else if smooth[index] <= 50.0
            && before(index) - smooth[index] >= 25.0
            && (index as isize) - last_of(&sections, "break") >= 8
            && index + 10 < smooth.len()
        {
            sections.push((index, "break"));
        }
    }
    let middle = percentile_f64(&smooth, 0.5);
    let mut outro = smooth.len();
    while outro > 0 && smooth[outro - 1] <= middle - 15.0 {
        outro -= 1;
    }
    if outro + 2 < smooth.len() && (outro as f64) > smooth.len() as f64 * 0.6 {
        sections.push((outro, "outro"));
    }
    sections.sort_by_key(|(at, _)| *at);
    sections
        .into_iter()
        .map(|(at, kind)| json!({ "at": at, "kind": kind }))
        .collect()
}

/// Compute lightweight spectral audio features (`groove`, `bass`, `brightness`, `density`,
/// `dynamics`, `vocals`) and rough `voiceGuess` spans for ranking without CLAP/whisper.
fn compute_audio_features(
    samples: &[f32],
    sample_rate: f64,
    bpm: Option<f64>,
) -> (Value, Vec<[f64; 2]>) {
    let seconds = (samples.len() as f64 / sample_rate).floor() as usize;
    if seconds < 8 {
        return (
            json!({
                "groove": "free",
                "bass": 0,
                "brightness": 0,
                "density": 0,
                "dynamics": 0,
                "vocals": 0,
            }),
            Vec::new(),
        );
    }
    // Simple 93 ms frame energy estimates using fast time-domain band-split filters:
    // low (<150 Hz via moving average), high (>2 kHz via first-difference), voice (mid band).
    let frame_len = ((sample_rate * 0.093).round() as usize).max(64);
    let hop = frame_len / 2;
    let count = (samples.len().saturating_sub(frame_len)) / hop + 1;
    let hop_seconds = hop as f64 / sample_rate;
    let low_alpha = (2.0 * std::f64::consts::PI * 150.0 / sample_rate)
        / (1.0 + 2.0 * std::f64::consts::PI * 150.0 / sample_rate);
    let high_alpha = 1.0 / (1.0 + 2.0 * std::f64::consts::PI * 2000.0 / sample_rate);

    let mut low_e = Vec::with_capacity(count);
    let mut voice_e = Vec::with_capacity(count);
    let mut high_e = Vec::with_capacity(count);
    let mut total_e = Vec::with_capacity(count);
    let mut low_flux = Vec::with_capacity(count);
    let mut flux = Vec::with_capacity(count);

    let mut prev_low = 0.0_f64;
    let mut prev_total = 0.0_f64;
    for f in 0..count {
        let offset = f * hop;
        let slice = &samples[offset..offset + frame_len];
        let mut lp = 0.0_f64;
        let mut hp = 0.0_f64;
        let mut prev_x = 0.0_f64;
        let mut l_sum = 0.0_f64;
        let mut h_sum = 0.0_f64;
        let mut t_sum = 0.0_f64;
        for &s in slice {
            let x = f64::from(s);
            lp += low_alpha * (x - lp);
            hp = high_alpha * (hp + x - prev_x);
            prev_x = x;
            l_sum += lp * lp;
            h_sum += hp * hp;
            t_sum += x * x;
        }
        let v_sum = (t_sum - l_sum - h_sum).max(0.0);
        let l_log = (1.0 + 1000.0 * l_sum.sqrt()).ln();
        let t_log = (1.0 + 1000.0 * t_sum.sqrt()).ln();
        low_flux.push((l_log - prev_low).max(0.0));
        flux.push((t_log - prev_total).max(0.0));
        prev_low = l_log;
        prev_total = t_log;
        low_e.push(l_sum);
        voice_e.push(v_sum);
        high_e.push(h_sum);
        total_e.push(t_sum);
    }

    let per = 1.0 / hop_seconds;
    let per_sec = |series: &[f64]| -> Vec<f64> {
        (0..seconds)
            .map(|s| {
                let from = (s as f64 * per).floor() as usize;
                let to = (((s + 1) as f64 * per).floor() as usize).min(series.len());
                if from < to {
                    mean_f64(&series[from..to])
                } else {
                    0.0
                }
            })
            .collect()
    };

    let low_sum: f64 = low_e.iter().sum();
    let high_sum: f64 = high_e.iter().sum();
    let total_sum: f64 = total_e.iter().sum::<f64>().max(1e-12);
    let flux_thresh = percentile_f64(&flux, 0.6) * 1.2;
    let mut flux_peaks = 0usize;
    for i in 2..flux.len().saturating_sub(2) {
        if flux[i] >= flux_thresh
            && flux[i] > flux[i - 1]
            && flux[i] >= flux[i + 1]
            && flux[i] > flux[i - 2]
            && flux[i] >= flux[i + 2]
        {
            flux_peaks += 1;
        }
    }
    let second_db: Vec<f64> = per_sec(&total_e)
        .into_iter()
        .map(|v| 10.0 * (v + 1e-12).log10())
        .collect();

    // Voice guess: seconds where mid/voice band carries 1.3x the song's median share.
    let v_sec = per_sec(&voice_e);
    let t_sec = per_sec(&total_e);
    let shares: Vec<f64> = v_sec
        .iter()
        .zip(&t_sec)
        .map(|(v, t)| if *t > 1e-12 { v / t } else { 0.0 })
        .collect();
    let line = percentile_f64(&shares, 0.5) * 1.3;
    let raw_spans: Vec<[f64; 2]> = shares
        .iter()
        .enumerate()
        .filter(|(_, s)| **s >= line && line > 0.0)
        .map(|(t, _)| [t as f64, (t + 1) as f64])
        .collect();
    let vocals = join_spans(&raw_spans);
    let vocal_secs: f64 = vocals.iter().map(|[a, b]| (b - a).max(0.0)).sum();
    let vocal_pct = clamp100((vocal_secs / (seconds.max(1) as f64)) * 100.0);

    let groove = groove_of(&low_flux, hop_seconds, bpm);
    let bass = clamp100(((low_sum / total_sum - 0.4) / 0.55) * 100.0);
    let brightness =
        clamp100(((10.0 * (high_sum / total_sum + 1e-9).log10() + 28.0) / 20.0) * 100.0);
    let density = clamp100(((flux_peaks as f64 / seconds as f64) - 1.0) / 7.0 * 100.0);
    let dynamics = clamp100(
        ((percentile_f64(&second_db, 0.95) - percentile_f64(&second_db, 0.1)) / 20.0) * 100.0,
    );
    (
        json!({
            "groove": groove,
            "bass": bass,
            "brightness": brightness,
            "density": density,
            "dynamics": dynamics,
            "vocals": vocal_pct,
        }),
        vocals,
    )
}

fn join_spans(spans: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut joined: Vec<[f64; 2]> = Vec::new();
    for &[from, to] in spans {
        if let Some(last) = joined.last_mut()
            && from - last[1] <= 1.5
        {
            last[1] = last[1].max(to);
        } else {
            joined.push([from, to]);
        }
    }
    joined.into_iter().filter(|[a, b]| b - a >= 1.5).collect()
}

fn groove_of(kicks: &[f64], hop_seconds: f64, bpm: Option<f64>) -> &'static str {
    let Some(bpm) = bpm.filter(|&b| (60.0..=200.0).contains(&b)) else {
        return "free";
    };
    let bar_frames = (60.0 / bpm / hop_seconds) * 4.0;
    if kicks.len() < (bar_frames * 2.0) as usize {
        return "free";
    }
    let step = bar_frames / 16.0;
    let mut hist = [0.0_f64; 16];
    let stride = (bar_frames * 2.0).round().max(1.0) as usize;
    let mut start = 0usize;
    while start + stride <= kicks.len() {
        let mut fine = [0.0_f64; 64];
        for (offset, &kick) in kicks[start..(start + stride)].iter().enumerate() {
            let idx = (((offset as f64 / step) * 4.0).floor() as usize) % 64;
            fine[idx] += kick;
        }
        let mut shift = 0usize;
        let mut best = -1.0_f64;
        for r in 0..64 {
            let sum: f64 = [0usize, 16, 32, 48]
                .iter()
                .map(|b| fine[(b + r) % 64] + fine[(b + r + 1) % 64] + fine[(b + r + 63) % 64])
                .sum();
            if sum > best {
                best = sum;
                shift = r;
            }
        }
        for i in 0..64 {
            let bin = ((i as f64 / 4.0).round() as usize) % 16;
            hist[bin] += fine[(i + shift) % 64];
        }
        start += stride;
    }
    let total: f64 = hist.iter().sum();
    if total <= 0.0 {
        return "free";
    }
    let first = [0usize, 4, 8, 12]
        .into_iter()
        .max_by(|&a, &b| hist[a].total_cmp(&hist[b]))
        .unwrap_or(0);
    let h: Vec<f64> = (0..16).map(|i| hist[(i + first) % 16]).collect();
    let peak = h.iter().copied().fold(0.0_f64, f64::max).max(1e-12);
    let n: Vec<f64> = h.iter().map(|v| v / peak).collect();
    let off_vals: Vec<f64> = n
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 4 != 0)
        .map(|(_, v)| *v)
        .collect();
    let off_mean = mean_f64(&off_vals);
    let beats = [n[0], n[4], n[8], n[12]];
    let beat_share = (h[0] + h[4] + h[8] + h[12]) / total;
    if beat_share < 0.3 && off_mean > 0.5 {
        return "free";
    }
    let min_beat = beats.iter().copied().fold(f64::INFINITY, f64::min);
    if min_beat >= 0.55 && min_beat >= 1.5 * off_mean {
        return "four-on-the-floor";
    }
    let sparse = n.iter().filter(|&&v| v >= 0.55).count();
    if bpm >= 140.0 && n[8] < 0.55 && sparse <= 3 {
        return "half-time";
    }
    if beats.iter().filter(|&&v| v >= 0.55).count() <= 2
        && [6usize, 7, 10, 11, 14].iter().any(|&i| n[i] >= 0.5)
        && off_mean < 0.5
    {
        return "two-step";
    }
    if n[8] < 0.5 && n[4] < 0.5 && n[12] < 0.5 && off_mean < 0.35 {
        return "half-time";
    }
    "breakbeat"
}

#[derive(Debug, Clone)]
pub(crate) struct StoryBeat {
    pub from: f64,
    pub to: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct StorySpec {
    pub length: f64,
    pub beats: Vec<StoryBeat>,
}

#[derive(Debug, Clone)]
pub(crate) struct ComparisonBeat {
    pub n: usize,
    pub from: f64,
    pub to: f64,
    pub energy: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct WindowSection {
    pub kind: String,
    pub at: f64,
    pub weight: Option<f64>,
    pub playing: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct StoryComparison {
    pub start: f64,
    pub end: f64,
    pub payoff: f64,
    pub drop_at: Option<f64>,
    pub drop_off: Option<f64>,
    pub drop_weight: Option<f64>,
    pub sections: Vec<WindowSection>,
    pub vocals: Vec<[f64; 2]>,
    pub beats: Vec<ComparisonBeat>,
    pub rise: i64,
    pub breaks: Vec<f64>,
    pub short: f64,
    pub bpm: Option<f64>,
}

impl StoryComparison {
    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("start".into(), json!(self.start));
        obj.insert("end".into(), json!(self.end));
        obj.insert("payoff".into(), json!(self.payoff));
        obj.insert("dropAt".into(), json!(self.drop_at));
        obj.insert("dropOff".into(), json!(self.drop_off));
        if let Some(w) = self.drop_weight {
            obj.insert("dropWeight".into(), json!(w));
        }
        obj.insert(
            "sections".into(),
            json!(
                self.sections
                    .iter()
                    .map(|s| {
                        let mut m = Map::new();
                        m.insert("kind".into(), json!(s.kind));
                        m.insert("at".into(), json!(s.at));
                        if let Some(w) = s.weight {
                            m.insert("weight".into(), json!(w));
                        }
                        if s.playing {
                            m.insert("playing".into(), json!(true));
                        }
                        Value::Object(m)
                    })
                    .collect::<Vec<_>>()
            ),
        );
        obj.insert("vocals".into(), json!(self.vocals));
        obj.insert(
            "beats".into(),
            json!(
                self.beats
                    .iter()
                    .map(|b| json!({ "n": b.n, "from": b.from, "to": b.to, "energy": b.energy }))
                    .collect::<Vec<_>>()
            ),
        );
        obj.insert("rise".into(), json!(self.rise));
        obj.insert("breaks".into(), json!(self.breaks));
        obj.insert("short".into(), json!(self.short));
        obj.insert("bpm".into(), json!(self.bpm));
        Value::Object(obj)
    }
}

fn parse_sections(measure: &Value) -> Vec<SongSection> {
    measure
        .get("sections")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let kind = v.get("kind").and_then(Value::as_str)?.to_string();
                    let at = v.get("at").and_then(Value::as_f64)?;
                    let weight = v.get("weight").and_then(Value::as_f64);
                    let bar = v.get("bar").and_then(Value::as_u64).map(|b| b as usize);
                    Some(SongSection {
                        kind,
                        at,
                        weight,
                        bar,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_vocals(measure: &Value) -> Vec<[f64; 2]> {
    measure
        .get("vocals")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let pair = v.as_array()?;
                    if pair.len() < 2 {
                        return None;
                    }
                    Some([pair[0].as_f64()?, pair[1].as_f64()?])
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Line up a measured song against the story beats, using the exact same `song_payoff` and
/// `stretch_drop` rules as `fit_music` and `order::draft_spine`.
pub(crate) fn compare_to_story(measure: &Value, story: &StorySpec) -> StoryComparison {
    let curve: Vec<f64> = measure
        .get("energy")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    let seconds = measure
        .get("seconds")
        .and_then(Value::as_f64)
        .filter(|s| *s > 0.0)
        .unwrap_or(curve.len() as f64);
    let beats: Vec<StoryBeat> = if story.beats.is_empty() {
        vec![StoryBeat {
            from: 0.0,
            to: story.length,
        }]
    } else {
        story.beats.clone()
    };
    let bpm = measure
        .get("bpm")
        .and_then(Value::as_f64)
        .filter(|b| *b > 0.0);
    let bar = bpm.map(|b| 240.0 / b);
    let listed = parse_sections(measure);
    let first_drop = listed.iter().find(|s| s.kind == "drop");
    let payoff = if beats.len() > 1 {
        beats.last().map_or(0.0, |b| b.from)
    } else {
        let plan = song_payoff(
            &listed,
            seconds,
            false,
            bar.unwrap_or(f64::NAN),
            bar.map_or(f64::NAN, |b| b / 4.0),
            first_drop.map_or(0.0, |d| d.at),
            story.length,
            None,
        );
        round_to(plan.payoff, 1)
    };
    let picked = first_drop.and_then(|first| {
        let bar_val = bar.unwrap_or(2.0);
        stretch_drop(
            &listed,
            seconds,
            false,
            bar_val,
            bar_val / 4.0,
            first.at,
            payoff,
            None,
            story.length,
        )
    });
    let drop_at_song = picked.as_ref().map(|d| d.at);
    let start = match drop_at_song {
        None => 0.0,
        Some(drop) => (drop - payoff).clamp(0.0, (seconds - story.length).max(0.0)),
    };
    let mean_range = |from: f64, to: f64| -> i64 {
        let lo = (from.floor().max(0.0) as usize).min(curve.len());
        let hi = ((to.ceil().max(0.0) as usize).max(lo + 1)).min(curve.len());
        if lo < hi {
            round_int(mean_f64(&curve[lo..hi]))
        } else {
            0
        }
    };
    let rows: Vec<ComparisonBeat> = beats
        .iter()
        .enumerate()
        .map(|(i, beat)| ComparisonBeat {
            n: i + 1,
            from: beat.from,
            to: beat.to,
            energy: mean_range(start + beat.from, start + beat.to),
        })
        .collect();
    let inside = |at: f64| at >= start && at < start + story.length;
    let playing_idx = listed
        .iter()
        .enumerate()
        .rev()
        .find(|(_, s)| s.at <= start && s.kind != "outro")
        .map(|(idx, _)| idx);
    let held: Vec<WindowSection> = listed
        .iter()
        .enumerate()
        .filter(|(idx, s)| inside(s.at) || Some(*idx) == playing_idx)
        .map(|(idx, s)| WindowSection {
            kind: s.kind.clone(),
            at: round_to((s.at - start).max(0.0), 1),
            weight: s.weight,
            playing: Some(idx) == playing_idx && s.at < start,
        })
        .collect();
    let vocals: Vec<[f64; 2]> = parse_vocals(measure)
        .into_iter()
        .filter(|[from, to]| *to > start && *from < start + story.length)
        .map(|[from, to]| {
            [
                round_to((from - start).max(0.0), 1),
                round_to((to - start).min(story.length), 1),
            ]
        })
        .collect();
    let breaks: Vec<f64> = listed
        .iter()
        .filter(|s| s.kind == "break" && inside(s.at))
        .map(|s| round_to(s.at - start, 1))
        .collect();
    let rise = if rows.len() > 1 {
        rows.last().unwrap().energy - rows[0].energy
    } else {
        0
    };
    StoryComparison {
        start: round_to(start, 2),
        end: round_to(seconds.min(start + story.length), 1),
        payoff,
        drop_at: drop_at_song.map(|d| round_to(d - start, 1)),
        drop_off: drop_at_song.map(|d| round_to(d - start - payoff, 1)),
        drop_weight: picked.and_then(|d| d.weight),
        sections: held,
        vocals,
        beats: rows,
        rise,
        breaks,
        short: round_to((story.length - (seconds - start)).max(0.0), 1),
        bpm,
    }
}

/// Format one measured candidate's comparison table (`compareText`).
pub(crate) fn compare_text(candidate: &Value, c: &StoryComparison) -> String {
    let id = candidate.get("id").and_then(Value::as_str).unwrap_or("");
    let title = candidate
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("untitled");
    let creator = candidate
        .get("creator")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let seconds = candidate
        .get("seconds")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let bpm_text = match candidate
        .get("measure")
        .and_then(|m| m.get("bpm"))
        .and_then(Value::as_f64)
        .filter(|b| *b > 0.0)
    {
        Some(bpm) => {
            let alt = candidate
                .get("measure")
                .and_then(|m| m.get("alt"))
                .and_then(Value::as_f64)
                .filter(|a| *a > 0.0)
                .map(|a| format!(" (or {})", round_int(a)))
                .unwrap_or_default();
            format!("{} bpm{alt}", round_int(bpm))
        }
        None => "no steady beat".to_string(),
    };
    let mut lines = vec![
        format!(
            "{id} '{title}' by {creator}{} · {bpm_text} · {}s",
            license_tag(candidate),
            fmt_num(seconds)
        ),
        format!(
            "  start at {}s in the song (to {}s){}",
            fmt_num(c.start),
            fmt_num(c.end),
            if c.short > 0.0 {
                format!(", {}s short of the video", fmt_num(c.short))
            } else {
                String::new()
            }
        ),
    ];
    let drop_line = match (c.drop_at, c.drop_off) {
        (Some(at), Some(off)) => {
            let weight = c
                .drop_weight
                .map(|w| format!(" (weight {})", fmt_num(w)))
                .unwrap_or_default();
            let sign = if off >= 0.0 { "+" } else { "" };
            format!(
                "at {}s in the video{weight}, payoff at {}s ({sign}{}s)",
                fmt_num(at),
                fmt_num(c.payoff),
                fmt_num(off)
            )
        }
        _ => "none lands in the video".to_string(),
    };
    let breaks_clause = if c.breaks.is_empty() {
        String::new()
    } else {
        format!(
            " · breaks at {}s",
            c.breaks
                .iter()
                .map(|b| fmt_num(*b))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    lines.push(format!("  drop: {drop_line}{breaks_clause}"));
    let sec_text = if c.sections.is_empty() {
        "no measured section".to_string()
    } else {
        c.sections
            .iter()
            .map(|s| {
                let prefix = if s.playing { "in " } else { "" };
                let weight = if s.kind == "drop" {
                    s.weight
                        .map(|w| format!(" (weight {})", fmt_num(w)))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let where_s = if s.playing {
                    "from 0s".to_string()
                } else {
                    format!("at {}s", fmt_num(s.at))
                };
                format!("{prefix}{}{weight} {where_s}", s.kind)
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let vocal_text = if c.vocals.is_empty() {
        "none".to_string()
    } else {
        c.vocals
            .iter()
            .map(|[a, b]| format!("{}-{}s", fmt_num(*a), fmt_num(*b)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    lines.push(format!("  the window: {sec_text} · vocal {vocal_text}"));
    lines.extend(song_cut_fit::line(&candidate["measure"]));
    if c.beats.len() > 1 {
        let sign = if c.rise >= 0 { "+" } else { "" };
        let beat_str = c
            .beats
            .iter()
            .map(|b| {
                format!(
                    "{} {}-{}s {}",
                    b.n,
                    fmt_num(b.from),
                    fmt_num(b.to),
                    b.energy
                )
            })
            .collect::<Vec<_>>()
            .join(" · ");
        lines.push(format!(
            "  energy by beat: {beat_str} (rise {sign}{})",
            c.rise
        ));
    }
    if let Some(note) = candidate.get("note").and_then(Value::as_object)
        && let (Some(v), Some(why)) = (
            note.get("verdict").and_then(Value::as_str),
            note.get("why").and_then(Value::as_str),
        )
    {
        lines.push(format!("  {v}: {why}"));
    }
    lines.join("\n")
}

// ---- Song taste and ranking -----------------------------------------------

fn song_taste_file(data_dir: &Path) -> PathBuf {
    data_dir.join("song-taste.json")
}

pub(crate) fn taste_entry(candidate: &Value) -> Value {
    let measure = candidate.get("measure");
    let curve: Vec<f64> = measure
        .and_then(|m| m.get("energy"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    let energy = if curve.is_empty() {
        Value::Null
    } else {
        let level = mean_f64(&curve);
        let spread = mean_f64(
            &curve
                .iter()
                .map(|v| (v - level).powi(2))
                .collect::<Vec<_>>(),
        )
        .sqrt();
        json!({ "level": round_int(level), "spread": round_int(spread) })
    };
    json!({
        "id": candidate["id"],
        "title": candidate["title"],
        "creator": candidate["creator"],
        "source": candidate["source"],
        "bpm": measure.and_then(|m| m.get("bpm")).cloned().unwrap_or(Value::Null),
        "features": measure.and_then(|m| m.get("features")).cloned().unwrap_or(Value::Null),
        "embedding": measure.and_then(|m| m.get("embedding")).cloned().unwrap_or(Value::Null),
        "energy": energy,
        "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    })
}

fn write_json_atomic(file: &Path, value: &Value) -> std::io::Result<()> {
    kino_store::write_atomic(file, &serde_json::to_vec_pretty(value)?).map(drop)
}

/// How close two tempos are, 0 to 1 (equal = 1, 15% apart = 0; half/double time match).
pub(crate) fn tempo_closeness(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    let (a, b) = (a?, b?);
    if !(a > 0.0 && b > 0.0) {
        return None;
    }
    let gap = [1.0, 2.0, 0.5]
        .iter()
        .map(|f| (a * f - b).abs() / b)
        .fold(f64::INFINITY, f64::min);
    Some(clamp01(1.0 - gap / 0.15))
}

fn song_closeness(a: &Value, b: &Value) -> f64 {
    let mut parts = Vec::new();
    if let Some(t) = tempo_closeness(a["bpm"].as_f64(), b["bpm"].as_f64()) {
        parts.push(t);
    }
    if let (Some(fa), Some(fb)) = (a["features"].as_object(), b["features"].as_object()) {
        let gaps: Vec<f64> = FEATURES
            .iter()
            .filter_map(|name| Some((fa.get(*name)?.as_f64()? - fb.get(*name)?.as_f64()?).abs()))
            .collect();
        if !gaps.is_empty() {
            parts.push(clamp01(1.0 - mean_f64(&gaps) / 50.0));
        }
        if let (Some(ga), Some(gb)) = (
            fa.get("groove").and_then(Value::as_str),
            fb.get("groove").and_then(Value::as_str),
        ) {
            parts.push(if ga == gb { 1.0 } else { 0.0 });
        }
    } else if let (Some(ea), Some(eb)) = (a["energy"].as_object(), b["energy"].as_object())
        && let (Some(la), Some(lb), Some(sa), Some(sb)) = (
            ea.get("level").and_then(Value::as_f64),
            eb.get("level").and_then(Value::as_f64),
            ea.get("spread").and_then(Value::as_f64),
            eb.get("spread").and_then(Value::as_f64),
        )
    {
        parts.push(clamp01(1.0 - ((la - lb).abs() + (sa - sb).abs()) / 60.0));
    }
    mean_f64(&parts)
}

struct FallbackTaste {
    score: i64,
    like_title: Option<String>,
    reject_title: Option<String>,
}

fn fallback_taste_score(candidate: &Value, taste: &Taste) -> Option<FallbackTaste> {
    let id = candidate["id"].as_str().unwrap_or("");
    let comparable = |item: &Value| {
        item["bpm"].as_f64().is_some_and(|b| b > 0.0)
            || item["features"].is_object()
            || item["energy"].is_object()
    };
    let liked_all: Vec<&Value> = taste.liked.iter().filter(|e| comparable(e)).collect();
    let rejected_all: Vec<&Value> = taste.rejected.iter().filter(|e| comparable(e)).collect();
    if liked_all.is_empty() && rejected_all.is_empty() {
        return None;
    }
    if liked_all.iter().any(|e| e["id"].as_str() == Some(id)) {
        return Some(FallbackTaste {
            score: 100,
            like_title: None,
            reject_title: None,
        });
    }
    if rejected_all.iter().any(|e| e["id"].as_str() == Some(id)) {
        return Some(FallbackTaste {
            score: 0,
            like_title: None,
            reject_title: None,
        });
    }
    let song = taste_entry(candidate);
    let nearest = |list: &[&Value]| -> (f64, Option<String>) {
        list.iter()
            .filter(|e| e["id"].as_str() != Some(id))
            .fold((0.0_f64, None), |best, entry| {
                let c = song_closeness(&song, entry);
                if c > best.0 {
                    (c, entry["title"].as_str().map(String::from))
                } else {
                    best
                }
            })
    };
    let (like_c, like_t) = nearest(&liked_all);
    let (rej_c, rej_t) = nearest(&rejected_all);
    let raw = (if liked_all.is_empty() {
        50.0
    } else {
        like_c * 100.0
    }) - rej_c * 50.0;
    Some(FallbackTaste {
        score: clamp100(raw),
        like_title: (like_c >= 0.6).then_some(like_t).flatten(),
        reject_title: (rej_c >= 0.6).then_some(rej_t).flatten(),
    })
}

fn span_overlap(a: &[[f64; 2]], b: &[[f64; 2]]) -> f64 {
    let mut total = 0.0;
    for &[from, to] in a {
        for &[start, end] in b {
            total += (to.min(end) - from.max(start)).max(0.0);
        }
    }
    total
}

#[derive(Debug, Clone)]
pub(crate) struct StoryScore {
    pub score: i64,
    pub drop: f64,
    pub rise: f64,
    pub clash: f64,
}

/// Story fit 0 to 100 from `compare_to_story` and spoken spans (`storyScore`).
pub(crate) fn story_score(
    measure: &Value,
    c: &StoryComparison,
    spoken: &[[f64; 2]],
    length: f64,
) -> StoryScore {
    let drop = match c.drop_off {
        None => 0.3,
        Some(off) => clamp01(1.0 - off.abs() / 4.0),
    };
    let loudest = c.beats.len() > 1 && {
        let max_prev = c.beats[..c.beats.len() - 1]
            .iter()
            .map(|b| b.energy)
            .max()
            .unwrap_or(0);
        c.beats.last().unwrap().energy >= max_prev
    };
    let rise = if c.beats.len() > 1 {
        clamp01(0.4 + c.rise as f64 / 50.0 + if loudest { 0.2 } else { 0.0 })
    } else {
        0.6
    };
    let video = if length > 0.0 {
        length
    } else {
        (c.end - c.start).max(1.0)
    };
    let cover = clamp01(1.0 - c.short / video);
    let speech: f64 = spoken.iter().map(|[a, b]| (b - a).max(0.0)).sum();
    let clash = if speech > 0.0 {
        let sung: Vec<[f64; 2]> = parse_vocals(measure)
            .into_iter()
            .map(|[a, b]| [a - c.start, b - c.start])
            .collect();
        clamp01(span_overlap(&sung, spoken) / speech)
    } else {
        0.0
    };
    let shape = 0.45 * drop + 0.35 * rise + 0.2 * cover;
    // A song that cannot be cut cleanly to a drawn picture is heard as a bad edit.
    let shape = song_cut_fit::score(measure).map_or(shape, |cut| 0.5 * shape + 0.5 * cut);
    let score = clamp100(100.0 * shape - 40.0 * clash);
    StoryScore {
        score,
        drop,
        rise,
        clash,
    }
}

fn z_scores(values: &[f64]) -> Vec<f64> {
    let avg = mean_f64(values);
    let spread = mean_f64(&values.iter().map(|v| (v - avg).powi(2)).collect::<Vec<_>>()).sqrt();
    values
        .iter()
        .map(|v| {
            if spread > 1e-6 {
                (v - avg) / spread
            } else {
                0.0
            }
        })
        .collect()
}

fn song_vector(embedding: Option<&Value>, model: &str) -> Option<Vec<f32>> {
    let obj = embedding?.as_object()?;
    if obj.get("model").and_then(Value::as_str) != Some(model) {
        return None;
    }
    let b64 = obj.get("vector").and_then(Value::as_str)?;
    decode_vector(b64).ok()
}

#[derive(Debug, Clone)]
pub(crate) struct BriefVectors {
    pub want: Vec<f32>,
    pub not: Vec<Vec<f32>>,
}

/// Rank all measured candidates with taste, lane classification/exclusion, brief, story fit, and
/// MMR shortlist ordering (`rankSongs`).
pub(crate) fn rank_songs(
    candidates: &[Value],
    taste: &Taste,
    story: &StorySpec,
    spoken: &[[f64; 2]],
    lanes: Option<&[(String, Vec<f32>)]>,
    brief: Option<&BriefVectors>,
    model: &str,
) -> Vec<Value> {
    let measured_indices: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, e)| e.get("measure").is_some_and(Value::is_object))
        .map(|(i, _)| i)
        .collect();

    let mut vector_of: HashMap<String, Vec<f32>> = HashMap::new();
    for &idx in &measured_indices {
        let e = &candidates[idx];
        if let (Some(id), Some(vec)) = (
            e.get("id").and_then(Value::as_str),
            song_vector(e["measure"].get("embedding"), model),
        ) {
            vector_of.entry(id.to_string()).or_insert(vec);
        }
    }
    for e in taste.liked.iter().chain(&taste.rejected) {
        if let (Some(id), Some(vec)) = (
            e.get("id").and_then(Value::as_str),
            song_vector(e.get("embedding"), model),
        ) {
            vector_of.entry(id.to_string()).or_insert(vec);
        }
    }

    let pool: Vec<&[f32]> = vector_of.values().map(Vec::as_slice).collect();
    let center = if pool.len() >= 4 {
        mean_vector(&pool)
    } else {
        None
    };
    let centered: HashMap<String, Vec<f32>> = vector_of
        .into_iter()
        .map(|(id, vec)| {
            let shifted = match &center {
                Some(c) => vec.iter().zip(c).map(|(v, m)| v - m).collect::<Vec<f32>>(),
                None => vec,
            };
            (id, l2_normalize(&shifted))
        })
        .collect();

    let lane_vectors: Vec<(String, Vec<f32>)> = match lanes {
        Some(list) if !list.is_empty() => {
            let slices: Vec<&[f32]> = list.iter().map(|(_, v)| v.as_slice()).collect();
            let lc = mean_vector(&slices);
            list.iter()
                .map(|(id, v)| {
                    let shifted = match &lc {
                        Some(c) => v.iter().zip(c).map(|(a, b)| a - b).collect::<Vec<f32>>(),
                        None => v.clone(),
                    };
                    (id.clone(), l2_normalize(&shifted))
                })
                .collect()
        }
        _ => Vec::new(),
    };

    let lane_of = |id: &str| -> Option<String> {
        let vec = centered.get(id)?;
        if lane_vectors.is_empty() {
            return None;
        }
        lane_vectors
            .iter()
            .max_by(|a, b| dot(vec, &a.1).total_cmp(&dot(vec, &b.1)))
            .map(|(id, _)| id.clone())
    };

    let mut rejects_in: HashMap<String, usize> = HashMap::new();
    for e in &taste.rejected {
        if let Some(id) = e["id"].as_str()
            && let Some(lane) = lane_of(id)
        {
            *rejects_in.entry(lane).or_insert(0) += 1;
        }
    }
    let mut likes_in: HashMap<String, usize> = HashMap::new();
    for e in &taste.liked {
        if let Some(id) = e["id"].as_str()
            && let Some(lane) = lane_of(id)
        {
            *likes_in.entry(lane).or_insert(0) += 1;
        }
    }

    let liked_vecs: Vec<&Value> = taste
        .liked
        .iter()
        .filter(|e| e["id"].as_str().is_some_and(|id| centered.contains_key(id)))
        .collect();
    let rejected_vecs: Vec<&Value> = taste
        .rejected
        .iter()
        .filter(|e| e["id"].as_str().is_some_and(|id| centered.contains_key(id)))
        .collect();

    let nearest_vec = |vec: &[f32], list: &[&Value], self_id: &str| -> (f64, Option<String>) {
        list.iter()
            .filter(|e| e["id"].as_str() != Some(self_id))
            .fold((-1.0_f64, None), |best, entry| {
                let id = entry["id"].as_str().unwrap_or("");
                let c = centered.get(id).map_or(-1.0, |v| f64::from(dot(vec, v)));
                if c > best.0 {
                    (c, entry["title"].as_str().map(String::from))
                } else {
                    best
                }
            })
    };

    struct Row {
        id: String,
        rejected_flag: bool,
        comparison: StoryComparison,
        story: StoryScore,
        lane: Option<String>,
        own: Option<&'static str>,
        taste_value: Option<f64>,
        brief_value: Option<f64>,
        taste_z: Option<f64>,
        brief_z: Option<f64>,
        excluded: usize,
        why: Vec<String>,
        fit_score: i64,
        fit_json: Value,
    }

    let mut rows: Vec<Row> = measured_indices
        .iter()
        .map(|&idx| {
            let entry = &candidates[idx];
            let id = entry["id"].as_str().unwrap_or("").to_string();
            let measure = &entry["measure"];
            let comparison = compare_to_story(measure, story);
            let story_sc = story_score(measure, &comparison, spoken, story.length);
            let vector = centered.get(&id);
            let lane = lane_of(&id);
            let mut why = Vec::from_iter(song_cut_fit::why(measure));
            let own = if taste.liked.iter().any(|i| i["id"].as_str() == Some(&id)) {
                Some("liked")
            } else if taste.rejected.iter().any(|i| i["id"].as_str() == Some(&id)) {
                Some("rejected")
            } else {
                None
            };
            let mut taste_value = None;
            if let Some(own) = own {
                taste_value = Some(if own == "liked" { 100.0 } else { 0.0 });
                why.push(format!("you {own} it"));
            } else if let Some(vec) = vector
                && (!liked_vecs.is_empty() || !rejected_vecs.is_empty())
            {
                let (like_c, like_t) = nearest_vec(vec, &liked_vecs, &id);
                let (rej_c, rej_t) = nearest_vec(vec, &rejected_vecs, &id);
                let raw = (if liked_vecs.is_empty() { 0.0 } else { like_c }) - 0.5 * rej_c.max(0.0);
                taste_value = Some(clamp100(50.0 + 50.0 * raw) as f64);
                if like_c >= 0.4
                    && let Some(t) = like_t
                {
                    why.push(format!("like {}", short_title(&t)));
                }
                if rej_c >= 0.4
                    && let Some(t) = rej_t
                {
                    why.push(format!("near rejected {}", short_title(&t)));
                }
            } else if let Some(old) = fallback_taste_score(entry, taste) {
                taste_value = Some(old.score as f64);
                if let Some(t) = old.like_title {
                    why.push(format!("like {}", short_title(&t)));
                }
                if let Some(t) = old.reject_title {
                    why.push(format!("near rejected {}", short_title(&t)));
                }
            }
            let brief_value = match (vector, brief) {
                (Some(vec), Some(b)) => {
                    let want = f64::from(dot(vec, &b.want));
                    let not_sum: f64 = b.not.iter().map(|n| f64::from(dot(vec, n))).sum();
                    Some(want - not_sum)
                }
                _ => None,
            };
            let excluded = match &lane {
                Some(l) if own != Some("liked") => {
                    let rej = rejects_in.get(l).copied().unwrap_or(0);
                    let lik = likes_in.get(l).copied().unwrap_or(0);
                    if rej >= 2 && lik == 0 { rej } else { 0 }
                }
                _ => 0,
            };
            Row {
                id,
                rejected_flag: truthy(&entry["rejected"]),
                comparison,
                story: story_sc,
                lane,
                own,
                taste_value,
                brief_value,
                taste_z: None,
                brief_z: None,
                excluded,
                why,
                fit_score: 0,
                fit_json: Value::Null,
            }
        })
        .collect();

    // Spread taste and brief values over the pool using z-scores when >= 3 rows exist.
    let taste_idxs: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.taste_value.is_some())
        .map(|(i, _)| i)
        .collect();
    let taste_vals: Vec<f64> = taste_idxs
        .iter()
        .map(|&i| rows[i].taste_value.unwrap())
        .collect();
    let taste_zs = if taste_vals.len() >= 3 {
        z_scores(&taste_vals)
    } else {
        taste_vals.iter().map(|v| (v - 50.0) / 25.0).collect()
    };
    for (idx, z) in taste_idxs.into_iter().zip(taste_zs) {
        rows[idx].taste_z = Some(z);
    }

    let brief_idxs: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.brief_value.is_some())
        .map(|(i, _)| i)
        .collect();
    let brief_vals: Vec<f64> = brief_idxs
        .iter()
        .map(|&i| rows[i].brief_value.unwrap())
        .collect();
    let brief_zs = if brief_vals.len() >= 3 {
        z_scores(&brief_vals)
    } else {
        brief_vals.iter().map(|v| v * 6.0).collect()
    };
    for (idx, z) in brief_idxs.into_iter().zip(brief_zs) {
        rows[idx].brief_z = Some(z);
    }

    let compared = rows
        .iter()
        .any(|r| r.taste_value.is_some() || r.brief_value.is_some());
    for row in &mut rows {
        let mut num = 0.0;
        let mut weight = 0.0;
        if let Some(tz) = row.taste_z {
            num += tz * 0.6;
            weight += 0.6;
        }
        if let Some(bz) = row.brief_z {
            num += bz * 0.4;
            weight += 0.4;
        }
        let pref = if weight > 0.0 {
            Some((50.0 + 20.0 * (num / weight)).clamp(0.0, 100.0))
        } else if compared {
            Some(50.0)
        } else {
            None
        };
        let mut fit = match pref {
            None => row.story.score,
            Some(p) => round_int(0.75 * p + 0.25 * row.story.score as f64),
        };
        if row.own == Some("liked") {
            fit = fit.max(90);
        }
        if row.own == Some("rejected") || row.excluded > 0 {
            fit = fit.min(15);
        }
        let mut why = Vec::new();
        if let Some(l) = &row.lane {
            why.push(l.clone());
            if row.excluded > 0 {
                why.push(format!("you said no to {} {l} songs here", row.excluded));
            }
        }
        why.extend(row.why.clone());
        if let Some(bz) = row.brief_z {
            if bz >= 0.8 {
                why.push("matches the brief".to_string());
            } else if bz <= -0.8 {
                why.push("far from the brief".to_string());
            }
        }
        match row.comparison.drop_off {
            None => why.push("no drop in the video".to_string()),
            Some(_) if row.story.drop >= 0.75 => why.push("drop on the payoff".to_string()),
            Some(off) => why.push(format!("drop {}s off the payoff", fmt_num(off.abs()))),
        }
        if row.story.rise >= 0.8 {
            why.push("energy rises".to_string());
        } else if row.story.rise < 0.4 {
            why.push("energy falls".to_string());
        }
        if row.story.clash >= 0.25 {
            why.push("vocals over the voice".to_string());
        }
        let brief_score = row.brief_z.map(|bz| clamp100(50.0 + 50.0 * bz / 2.5));
        row.fit_score = fit;
        row.fit_json = json!({
            "fit": fit,
            "taste": row.taste_value.map(round_int),
            "story": row.story.score,
            "brief": brief_score,
            "lane": row.lane,
            "excluded": row.excluded,
            "why": why.join(", "),
        });
    }

    // MMR ordering: lambda = 0.8 once 2 songs are liked, else 0.5 for lane diversity.
    let lambda = if taste.liked.len() >= 2 { 0.8 } else { 0.5 };
    let mut open: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.excluded == 0 && r.own != Some("rejected") && !r.rejected_flag)
        .map(|(i, _)| i)
        .collect();
    let mut picked: Vec<usize> = Vec::with_capacity(open.len());
    while !open.is_empty() {
        let mut best_pos = 0usize;
        let mut best_score = f64::NEG_INFINITY;
        for (pos, &row_idx) in open.iter().enumerate() {
            let row = &rows[row_idx];
            let vec = centered.get(&row.id);
            let alike = picked.iter().fold(0.0_f64, |most, &other_idx| {
                let near = match (vec, centered.get(&rows[other_idx].id)) {
                    (Some(a), Some(b)) => f64::from(dot(a, b)).max(0.0),
                    _ => 0.0,
                };
                most.max(near)
            });
            let score = lambda * (row.fit_score as f64 / 100.0) - (1.0 - lambda) * alike;
            if score > best_score {
                best_score = score;
                best_pos = pos;
            }
        }
        picked.push(open.remove(best_pos));
    }
    let picked_set: HashSet<usize> = picked.iter().copied().collect();
    let mut last: Vec<usize> = (0..rows.len())
        .filter(|i| !picked_set.contains(i))
        .collect();
    last.sort_by(|&a, &b| rows[b].fit_score.cmp(&rows[a].fit_score));

    let mut fits: HashMap<String, Value> = HashMap::new();
    for (order_idx, row_idx) in picked.into_iter().chain(last).enumerate() {
        let mut fit_val = rows[row_idx].fit_json.clone();
        fit_val["order"] = json!(order_idx + 1);
        fits.insert(rows[row_idx].id.clone(), fit_val);
    }

    candidates
        .iter()
        .map(|entry| {
            let mut copy = entry.clone();
            if let Some(id) = entry.get("id").and_then(Value::as_str)
                && let Some(fit) = fits.get(id)
            {
                copy["fit"] = fit.clone();
            }
            copy
        })
        .collect()
}

// ---- Song step helper -----------------------------------------------------

struct ListMove {
    line: String,
    next: String,
}

fn song_list_move(candidates: &[Value], ranked: &[Value]) -> Option<ListMove> {
    let usable: Vec<&Value> = ranked
        .iter()
        .filter(|e| {
            !truthy(&e["rejected"])
                && e.get("fit")
                    .and_then(|f| f.get("excluded"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    == 0
        })
        .collect();
    let open: Vec<&Value> = candidates
        .iter()
        .filter(|e| !truthy(&e["measure"]) && !truthy(&e["failed"]) && !truthy(&e["rejected"]))
        .collect();
    let waiting = open.iter().filter(|e| truthy(&e["queued"])).count();
    if let Some(best) = usable.first()
        && (waiting == 0 || usable.len() >= ENOUGH_MEASURED)
    {
        let id = best["id"].as_str().unwrap_or("");
        let title = best["title"].as_str().unwrap_or("");
        return Some(ListMove {
            line: format!(
                "best fit of {} measured: {id} '{title}'. Import it (next), or measure more first.",
                usable.len()
            ),
            next: format!("project {{\"action\":\"import\",\"file\":{}}}", json!(id)),
        });
    }
    if waiting > 0 {
        return Some(ListMove {
            line: format!("{waiting} still measuring (about 20 s each): list again (next)."),
            next: "library {\"topic\":\"soundtrack\"}".to_string(),
        });
    }
    if !open.is_empty() {
        return Some(ListMove {
            line: "None measured yet: measure the likeliest two or three (next), then list again."
                .to_string(),
            next: "library {\"topic\":\"soundtrack\",\"measure\":\"<id of the likeliest song above>\"}"
                .to_string(),
        });
    }
    if let Some(failed) = candidates.iter().find(|e| truthy(&e["failed"])) {
        let why = clean_text(failed["failed"].as_str().unwrap_or("error"), 100);
        return Some(ListMove {
            line: format!(
                "No song could be fetched ({why}): kino's own tracks are the fallback (next)."
            ),
            next: "library {\"topic\":\"music\"}".to_string(),
        });
    }
    None
}

// ---- Bounded disk cache & lane/text vectors -----------------------------------------------

fn cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("soundtrack").join("cache")
}

fn cache_file(data_dir: &Path, key: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(key.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    cache_dir(data_dir).join(format!("{hex}.json"))
}

fn read_cache(data_dir: &Path, key: &str) -> Option<Value> {
    let path = cache_file(data_dir, key);
    let meta = fs::metadata(&path).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    if now_ms().saturating_sub(modified) > CACHE_TTL_MS {
        let _ = fs::remove_file(&path);
        return None;
    }
    serde_json::from_slice(&fs::read(&path).ok()?).ok()
}

fn write_cache(data_dir: &Path, key: &str, value: &Value) {
    let path = cache_file(data_dir, key);
    if write_json_atomic(&path, value).is_ok() {
        prune_cache(data_dir);
    }
}

fn prune_cache(data_dir: &Path) {
    let dir = cache_dir(data_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64)> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .map(|p| {
            let mtime = fs::metadata(&p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            (p, mtime)
        })
        .collect();
    if files.len() <= CACHE_FILES_MAX {
        return;
    }
    files.sort_by_key(|(_, t)| *t);
    let drop_count = files.len() - CACHE_FILES_MAX;
    for (p, _) in files.into_iter().take(drop_count) {
        let _ = fs::remove_file(p);
    }
}

type LaneVectors = Vec<(String, Vec<f32>)>;

/// Bundled lane vectors from `music-lane-vectors.json`, decoded once and kept in memory.
fn bundled_lane_vectors(repo_root: Option<&Path>) -> Option<LaneVectors> {
    static KEPT: OnceLock<Option<LaneVectors>> = OnceLock::new();
    KEPT.get_or_init(|| {
        let candidates = [
            repo_root.map(|r| r.join("assets").join("music-lane-vectors.json")),
            kino_platform::discover_asset("music-lane-vectors.json", repo_root),
        ];
        let path = candidates.into_iter().flatten().find(|p| p.is_file())?;
        let table: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        if table.get("model").and_then(Value::as_str) != Some(CLAP_MODEL) {
            return None;
        }
        let prompts = table.get("prompts")?.as_object()?;
        let out: Vec<(String, Vec<f32>)> = MUSIC_LANES
            .iter()
            .filter_map(|&(id, prompt)| {
                let b64 = prompts.get(prompt)?.as_str()?;
                Some((id.to_string(), decode_vector(b64).ok()?))
            })
            .collect();
        (!out.is_empty()).then_some(out)
    })
    .clone()
}

fn words_cache_file(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join("clap-words.json")
}

/// Cached or freshly computed CLAP text vector for a prompt (blocking, returns None if text model
/// is not installed).
fn prompt_vector(data_dir: &Path, prompt: &str) -> Option<Vec<f32>> {
    let file = words_cache_file(data_dir);
    let read_list = || -> Vec<Value> {
        fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .filter(|v| v["model"] == CLAP_MODEL)
            .and_then(|v| v["prompts"].as_array().cloned())
            .unwrap_or_default()
    };
    if let Some(found) = read_list()
        .iter()
        .find(|pair| pair[0].as_str() == Some(prompt))
        .and_then(|pair| decode_vector(pair[1].as_str()?).ok())
    {
        return Some(found);
    }
    if !crate::sound_heard::clap_text_installed(data_dir) {
        return None;
    }
    let vector = crate::sound_heard::clap_text(data_dir, prompt)?;
    let _guard = DISK_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = read_list();
    list.retain(|pair| pair[0].as_str() != Some(prompt));
    list.push(json!([prompt, encode_vector(&vector)]));
    if list.len() > WORDS_KEPT {
        list.drain(..list.len() - WORDS_KEPT);
    }
    let _ = write_json_atomic(&file, &json!({ "model": CLAP_MODEL, "prompts": list }));
    Some(vector)
}

fn brief_vectors_for(data_dir: &Path, brief: &SoundtrackBrief) -> Option<BriefVectors> {
    let want = prompt_vector(data_dir, &brief.want)?;
    let mut not = Vec::with_capacity(brief.not.len());
    for phrase in &brief.not {
        not.push(prompt_vector(data_dir, phrase)?);
    }
    Some(BriefVectors { want, not })
}

// ---- Network and yt-dlp helpers -----------------------------------------------------------

fn source_label(source: &'static str) -> &'static str {
    match source {
        "openverse" => "Openverse",
        "archive" => "Internet Archive",
        "listenbrainz" => "ListenBrainz",
        "commons" => "Wikimedia Commons",
        _ => source,
    }
}

fn is_stub_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    let host_port = |u: &url::Url| {
        format!(
            "{}:{}",
            u.host_str().unwrap_or(""),
            u.port_or_known_default().unwrap_or(0)
        )
    };
    let target = host_port(&parsed);
    for (current, default) in [
        (openverse_api(), OPENVERSE_API),
        (archive_api(), ARCHIVE_API),
        (listenbrainz_api(), LISTENBRAINZ_API),
    ] {
        if current != default
            && let Ok(stub) = url::Url::parse(&current)
            && host_port(&stub) == target
        {
            return true;
        }
    }
    crate::commons::is_stub(url)
}

fn allowed_file_host(url: &url::Url) -> bool {
    if is_stub_url(url.as_str()) {
        return true;
    }
    if url.scheme() != "https" {
        return false;
    }
    let host = url.host_str().unwrap_or("");
    FILE_HOSTS
        .iter()
        .any(|allowed| host == *allowed || host.ends_with(&format!(".{allowed}")))
}

const MAX_DOWNLOAD_REDIRECTS: usize = 5;

async fn http_get(
    svc: &AgentService,
    url: &str,
    timeout_secs: u64,
    source: &'static str,
) -> Result<reqwest::Response, (String, String)> {
    http_get_with(svc, url, timeout_secs, source, false).await
}

async fn http_get_with(
    svc: &AgentService,
    url: &str,
    timeout_secs: u64,
    source: &'static str,
    restrict_hosts: bool,
) -> Result<reqwest::Response, (String, String)> {
    let name = source_label(source);
    if crate::inspire::is_offline(svc) && !is_stub_url(url) {
        return Err((
            "failed".to_string(),
            format!("{name} could not be reached (kino is offline)."),
        ));
    }
    {
        let blocked = BLOCKED_UNTIL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(source)
            .copied()
            .unwrap_or(0);
        let now = now_ms();
        if blocked > now {
            let wait = (blocked - now).div_ceil(1000);
            let extra = if source == "openverse" {
                " (20 a minute, 200 a day without an account)"
            } else {
                ""
            };
            return Err((
                "rate_limited".to_string(),
                format!("{name} limits searches{extra}. Try again in {wait} s."),
            ));
        }
    }
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(USER_AGENT);
    if restrict_hosts {
        builder = builder.redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_DOWNLOAD_REDIRECTS {
                return attempt.error("too many redirects");
            }
            if !allowed_file_host(attempt.url()) {
                let host = attempt.url().host_str().unwrap_or("").to_string();
                return attempt.error(format!(
                    "The song's file redirected to {host}, which kino does not download from."
                ));
            }
            attempt.follow()
        }));
    }
    let client = builder.build().map_err(|e| {
        (
            "failed".to_string(),
            format!("{name} could not be reached ({e})."),
        )
    })?;
    let response = match client.get(url).send().await {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return Err((
                "failed".to_string(),
                format!(
                    "{name} did not answer within {timeout_secs} s; try again later or send a track."
                ),
            ));
        }
        Err(e) => {
            let mut src: Option<&(dyn std::error::Error + 'static)> = Some(&e);
            while let Some(err) = src {
                let text = err.to_string();
                if text.contains("which kino does not download from")
                    || text.contains("too many redirects")
                {
                    return Err(("refused".to_string(), text));
                }
                src = err.source();
            }
            return Err((
                "failed".to_string(),
                format!("{name} could not be reached ({e})."),
            ));
        }
    };
    let status = response.status().as_u16();
    if status == 429 {
        let after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let wait_secs = after.max(60.0) as u64;
        BLOCKED_UNTIL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(source, now_ms() + wait_secs * 1000);
        return Err((
            "rate_limited".to_string(),
            format!("{name} limits searches; try again in {wait_secs} s."),
        ));
    }
    if !response.status().is_success() {
        return Err(("failed".to_string(), format!("{name} answered {status}.")));
    }
    Ok(response)
}

fn query_string(pairs: &[(&str, &str)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

async fn fetch_openverse(svc: &AgentService, words: &str) -> Result<Vec<Value>, String> {
    let key = format!("openverse\n{}", words.to_lowercase());
    if let Some(Value::Array(cached)) = read_cache(&svc.config().data_dir, &key) {
        return Ok(cached);
    }
    let params = query_string(&[
        ("q", words),
        ("category", "music"),
        ("license_type", "commercial,modification"),
        ("page_size", "20"),
        ("mature", "false"),
    ]);
    let url = format!("{}?{params}", openverse_api());
    let resp = http_get(svc, &url, SEARCH_TIMEOUT_SECS, "openverse")
        .await
        .map_err(|(_, m)| m)?;
    let body: Value = resp.json().await.map_err(|_| {
        "Openverse did not answer with JSON (a browser check on this network, most likely)."
            .to_string()
    })?;
    let mut found = parse_openverse_music(&body);
    found.truncate(RESULTS_LIMIT);
    write_cache(&svc.config().data_dir, &key, &Value::Array(found.clone()));
    Ok(found)
}

async fn fetch_archive(svc: &AgentService, words: &str) -> Result<Vec<Value>, String> {
    let key = format!("archive\n{}", words.to_lowercase());
    if let Some(Value::Array(cached)) = read_cache(&svc.config().data_dir, &key) {
        return Ok(cached);
    }
    let query = archive_query(words);
    let params = query_string(&[
        ("q", &query),
        ("rows", "20"),
        ("output", "json"),
        ("fl[]", "identifier"),
        ("fl[]", "title"),
        ("fl[]", "creator"),
        ("fl[]", "licenseurl"),
        ("sort[]", "downloads desc"),
    ]);
    let base = archive_api();
    let url = format!("{}/advancedsearch.php?{params}", base.trim_end_matches('/'));
    let resp = http_get(svc, &url, SEARCH_TIMEOUT_SECS, "archive")
        .await
        .map_err(|(_, m)| m)?;
    let body: Value = resp
        .json()
        .await
        .map_err(|_| "Internet Archive did not answer with JSON.".to_string())?;
    if let Some(err) = body.get("error").filter(|v| !v.is_null()) {
        return Err(format!(
            "Internet Archive search failed ({}).",
            clean_str(Some(err), "error")
                .chars()
                .take(80)
                .collect::<String>()
        ));
    }
    let mut items = parse_archive_search(&body);
    items.truncate(RESULTS_LIMIT);
    let mut lists: Vec<Vec<Value>> = Vec::with_capacity(items.len());
    for item in items {
        let meta_url = format!(
            "{}/metadata/{}/files",
            base.trim_end_matches('/'),
            item.identifier
        );
        let tracks = match http_get(svc, &meta_url, SEARCH_TIMEOUT_SECS, "archive").await {
            Ok(r) => match r.json::<Value>().await {
                Ok(meta_body) => {
                    let mut parsed = parse_archive_files(&item, &meta_body, words);
                    parsed.truncate(2);
                    parsed
                }
                Err(_) => Vec::new(),
            },
            Err(_) => Vec::new(),
        };
        lists.push(tracks);
    }
    let mut found = Vec::new();
    for round in 0..2 {
        for list in &lists {
            if let Some(track) = list.get(round)
                && found.len() < RESULTS_LIMIT
            {
                found.push(track.clone());
            }
        }
    }
    write_cache(&svc.config().data_dir, &key, &Value::Array(found.clone()));
    Ok(found)
}

fn parse_ytdlp_lines(printed: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in printed.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(mut row) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let raw_id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = if raw_id.starts_with("yt:") {
            raw_id.clone()
        } else if raw_id.len() == 11
            && raw_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            format!("yt:{raw_id}")
        } else {
            continue;
        };
        let vid = id.strip_prefix("yt:").unwrap_or(&raw_id).to_string();
        row["id"] = json!(id);
        if row.get("url").and_then(Value::as_str).is_none() {
            row["url"] = json!(format!("https://www.youtube.com/watch?v={vid}"));
        }
        out.push(row);
    }
    out
}

async fn search_youtube_raw(
    svc: &AgentService,
    query: &str,
    count: usize,
) -> Result<Vec<Value>, String> {
    if crate::inspire::is_offline(svc) && svc.config().ytdlp.is_none() {
        return Err("YouTube could not be reached (kino is offline).".to_string());
    }
    let command = crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref());
    let target = format!("ytsearch{count}:{query}");
    let args: Vec<OsString> = vec![
        "--flat-playlist".into(),
        "--dump-json".into(),
        target.into(),
    ];
    let printed = tokio::task::spawn_blocking(move || {
        crate::ref_fetch::run_ytdlp(&command, &args, Duration::from_secs(SEARCH_TIMEOUT_SECS))
    })
    .await
    .map_err(|e| format!("yt-dlp join error: {e}"))??;
    Ok(parse_ytdlp_lines(&printed))
}

async fn mix_youtube_raw(
    svc: &AgentService,
    video_id: &str,
    count: usize,
) -> Result<Vec<Value>, String> {
    if crate::inspire::is_offline(svc) && svc.config().ytdlp.is_none() {
        return Err("YouTube could not be reached (kino is offline).".to_string());
    }
    let command = crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref());
    let url = format!("https://www.youtube.com/watch?v={video_id}&list=RD{video_id}");
    let args: Vec<OsString> = vec![
        "--flat-playlist".into(),
        "--dump-json".into(),
        "--playlist-end".into(),
        count.to_string().into(),
        url.into(),
    ];
    let printed = tokio::task::spawn_blocking(move || {
        crate::ref_fetch::run_ytdlp(&command, &args, Duration::from_secs(SEARCH_TIMEOUT_SECS))
    })
    .await
    .map_err(|e| format!("yt-dlp join error: {e}"))??;
    Ok(parse_ytdlp_lines(&printed))
}

async fn fetch_listenbrainz_tag(
    svc: &AgentService,
    tag: &str,
) -> Result<Vec<CatalogSong>, (String, String)> {
    let key = format!("listenbrainz\n{tag}");
    if let Some(Value::Array(cached)) = read_cache(&svc.config().data_dir, &key) {
        let parsed: Vec<CatalogSong> = cached
            .into_iter()
            .filter_map(|v| {
                Some(CatalogSong {
                    artist: v.get("artist")?.as_str()?.to_string(),
                    title: v.get("title")?.as_str()?.to_string(),
                    seconds: v.get("seconds").and_then(Value::as_f64),
                    tags: v
                        .get("tags")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_else(|| vec![tag.to_string()]),
                })
            })
            .collect();
        return Ok(parsed);
    }
    let base = listenbrainz_api();
    let get_lb = |url: String| async move {
        let resp = match http_get(svc, &url, SEARCH_TIMEOUT_SECS, "listenbrainz").await {
            Ok(r) => r,
            Err((code, msg)) if code == "rate_limited" => return Err((code, msg)),
            Err(_) => http_get(svc, &url, SEARCH_TIMEOUT_SECS, "listenbrainz").await?,
        };
        resp.json::<Value>().await.map_err(|_| {
            (
                "failed".to_string(),
                "ListenBrainz did not answer with JSON.".to_string(),
            )
        })
    };
    let params = query_string(&[
        ("tag", tag),
        ("operator", "or"),
        ("pop_begin", "50"),
        ("pop_end", "100"),
        ("count", "40"),
    ]);
    let tag_url = format!("{}/lb-radio/tags?{params}", base.trim_end_matches('/'));
    let mut ids = parse_tag_recordings(&get_lb(tag_url).await?);
    ids.truncate(40);
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let meta_params = query_string(&[("recording_mbids", &ids.join(",")), ("inc", "artist")]);
    let meta_url = format!(
        "{}/metadata/recording/?{meta_params}",
        base.trim_end_matches('/')
    );
    let songs = parse_recordings(&get_lb(meta_url).await?, &ids, tag);
    let cached_val: Vec<Value> = songs
        .iter()
        .map(|s| {
            json!({
                "artist": s.artist,
                "title": s.title,
                "seconds": s.seconds,
                "tags": s.tags,
            })
        })
        .collect();
    write_cache(&svc.config().data_dir, &key, &Value::Array(cached_val));
    Ok(songs)
}

/// The words that name a song's sound, and the tempo asked for: "a CC-licensed song with hard
/// drums around 170 BPM" is ("hard drums", 170).
fn sound_words(search: &str) -> (String, Option<f64>) {
    const ASKING: [&str; 21] = [
        "find", "me", "for", "of", "to", "at", "in", "around", "about", "bpm", "cc", "license",
        "licensed", "licence", "commons", "creative", "free", "track", "tracks", "tempo", "is",
    ];
    let mut tempo = None;
    let lower = search.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| !word.is_empty())
        .filter(|word| {
            let number = word.trim_end_matches("bpm").parse::<f64>().ok();
            if let Some(bpm) = number.filter(|n| (50.0..=200.0).contains(n)) {
                tempo = Some(bpm);
            }
            number.is_none() && !ASKING.contains(word) && !PLAIN_WORDS.contains(word)
        })
        .collect();
    (words.join(" "), tempo)
}

/// Said when the songs found have only some of the words.
const SOME_WORDS: &str =
    "Wikimedia Commons: no song has all of these words; these have some of them.";

/// Songs of Wikimedia Commons for a search, and what to say about them. A search that names a
/// tempo asks for the style that sits at it, and for its other words only when that finds few.
async fn fetch_commons(svc: &AgentService, words: &str) -> (Vec<Value>, Vec<String>) {
    let limit = MAX_MEGABYTES * 1024 * 1024;
    let (sound, tempo) = sound_words(words);
    let style = tempo
        .and_then(|bpm| TEMPO_STYLES.iter().find(|(most, _)| bpm <= *most))
        .map(|(_, style)| *style);
    let mut notes = Vec::new();
    let mut found: Vec<Value> = Vec::new();
    for ask in [style, Some(sound.as_str())].into_iter().flatten() {
        if ask.is_empty() || found.len() >= ENOUGH_MEASURED {
            continue;
        }
        match crate::commons::songs(svc, ask, limit, RESULTS_LIMIT).await {
            Ok(songs) => {
                if let (Some(bpm), true) = (tempo, Some(ask) == style && !songs.is_empty()) {
                    notes.push(format!(
                        "The first {} are {ask}, a style that often runs near {} BPM: a file does not state its tempo, so measure 3 or more.",
                        songs.len(),
                        fmt_num(bpm)
                    ));
                }
                for song in songs {
                    if found.len() < RESULTS_LIMIT && !found.iter().any(|f| f["id"] == song["id"]) {
                        found.push(song);
                    }
                }
            }
            // Asking a busy search again with other words does not help.
            Err(why) => {
                notes.push(why);
                break;
            }
        }
    }
    // A search needs every word in a file's title or description. When no file has them all, those
    // with the most of them.
    let some = sound.split(' ').collect::<Vec<_>>();
    if found.is_empty()
        && notes.is_empty()
        && some.len() > 1
        && let Ok(songs) =
            crate::commons::songs(svc, &some.join(" OR "), limit, RESULTS_LIMIT).await
        && !songs.is_empty()
    {
        found = songs;
        notes.push(SOME_WORDS.to_string());
    }
    if found.is_empty() && notes.is_empty() {
        notes.push("Wikimedia Commons: no song for these words; it matches titles and descriptions, so name one style (\"drum and bass\", \"piano\").".to_string());
    }
    (found, notes)
}

// ---- Download, measure and preview --------------------------------------------------------

/// The song's file in `folder`: `whole` for an import, else what measuring needs.
async fn download_candidate(
    svc: &AgentService,
    candidate: &Value,
    folder: &Path,
    whole: bool,
) -> Result<PathBuf, String> {
    let source = candidate["source"].as_str().unwrap_or("");
    let id = candidate["id"].as_str().unwrap_or("");
    if source == "youtube" {
        if crate::inspire::is_offline(svc) && svc.config().ytdlp.is_none() {
            return Err("YouTube could not be reached (kino is offline).".to_string());
        }
        if crate::ref_fetch::youtube_paused() {
            return Err(BOT_CHECK.to_string());
        }
        let Some(video_id) = id.strip_prefix("yt:") else {
            return Err(format!("Invalid YouTube id: {id}"));
        };
        let _gate = crate::ref_fetch::job_lock().lock().await;
        let command = crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref());
        let folders = crate::ref_fetch::tool_folders();
        let runtime = crate::ref_fetch::js_runtime(&folders);
        let mut args: Vec<OsString> = Vec::new();
        if let Some((name, path)) = &runtime {
            args.push("--js-runtimes".into());
            args.push(format!("{name}:{}", path.display()).into());
        }
        for flag in [
            "--no-playlist",
            "--no-part",
            "--no-mtime",
            "--no-write-thumbnail",
            "--no-write-info-json",
            "-f",
            if whole { "ba[ext=m4a]/ba/b" } else { "ba/b" },
        ] {
            args.push(flag.into());
        }
        let length = candidate["seconds"].as_f64().unwrap_or(0.0);
        let most = if whole {
            IMPORT_SECONDS
        } else {
            MEASURE_SECONDS
        };
        if !whole || length <= 0.0 || length > most as f64 {
            args.push("--download-sections".into());
            args.push(format!("*0-{most}").into());
        }
        let ffmpeg = kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path;
        if ffmpeg.is_absolute() {
            args.push("--ffmpeg-location".into());
            args.push(ffmpeg.into());
        }
        args.push("-o".into());
        args.push(folder.join("song.%(ext)s").into());
        args.push(format!("https://www.youtube.com/watch?v={video_id}").into());
        let ran = tokio::task::spawn_blocking(move || {
            crate::ref_fetch::run_ytdlp(&command, &args, Duration::from_secs(DOWNLOAD_TIMEOUT_SECS))
        })
        .await
        .map_err(|e| format!("yt-dlp join error: {e}"))?;
        if let Err(why) = ran {
            if why == BOT_CHECK {
                crate::ref_fetch::note_bot_check();
            }
            if runtime.is_none() && why.contains("JavaScript") {
                return Err(NO_JS_RUNTIME.to_string());
            }
            return Err(why);
        }
        let file = fs::read_dir(folder)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.is_file() && fs::metadata(p).is_ok_and(|m| m.len() > 0))
            .ok_or_else(|| "yt-dlp saved no audio file.".to_string())?;
        return Ok(file);
    }

    if source != "commons" && !crate::sound_search::search_on(svc) {
        return Err(format!("{id} is not downloaded: {SEARCH_OFF}"));
    }
    let raw_url = candidate
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{id} has no downloadable URL."))?;
    let parsed = url::Url::parse(raw_url).map_err(|e| format!("Invalid URL: {e}"))?;
    if !allowed_file_host(&parsed) {
        return Err(format!(
            "The song's file is on {}, which kino does not download from.",
            parsed.host_str().unwrap_or("")
        ));
    }
    let src_tag: &'static str = match source {
        "archive" => "archive",
        "commons" => "commons",
        _ => "openverse",
    };
    let resp = http_get_with(svc, parsed.as_str(), DOWNLOAD_TIMEOUT_SECS, src_tag, true)
        .await
        .map_err(|(_, m)| m)?;
    if !allowed_file_host(resp.url()) {
        return Err(format!(
            "The song's file redirected to {}, which kino does not download from.",
            resp.url().host_str().unwrap_or("")
        ));
    }
    let limit = MAX_MEGABYTES * 1024 * 1024;
    let bytes = read_bounded_body(resp, limit, id).await?;
    let ext = candidate
        .get("filetype")
        .and_then(Value::as_str)
        .filter(|e| allowed_filetype(e))
        .unwrap_or("mp3");
    let path = folder.join(format!("song.{ext}"));
    fs::write(&path, &bytes).map_err(|e| format!("Could not write temporary song: {e}"))?;
    Ok(path)
}

/// `project import` of a song the soundtrack finder listed (`yt:<id>`, its link or
/// `archive:<id>`): the whole song, with its credit and its beat measured. None when the open
/// project has no such candidate.
pub(crate) async fn import_song(
    svc: &AgentService,
    file: &str,
    project_id: Option<&str>,
) -> Option<Result<ToolResponse, AgentError>> {
    let project_id = project_id?;
    let id = crate::inspire::extract_ref_id(file).unwrap_or_else(|| file.trim().to_string());
    let state = svc.agent_state().read(project_id).await.ok()?;
    let song = (state.extra.get("soundtrack")?["candidates"].as_array()?)
        .iter()
        .find(|c| c["id"].as_str() == Some(&id))?;
    Some(import_candidate(svc, song, &id, project_id).await)
}

async fn import_candidate(
    svc: &AgentService,
    song: &Value,
    id: &str,
    project_id: &str,
) -> Result<ToolResponse, AgentError> {
    let said = |key: &str| song[key].as_str().unwrap_or_default().to_string();
    let (title, creator, page) = (said("title"), said("creator"), said("page"));
    let kept = (svc.media().read_all_records().unwrap_or_default())
        .into_iter()
        .find(|r| {
            r.extra.get("credit").is_some_and(|c| c["id"] == json!(id))
                && svc.media().media_path(&r.id).is_file()
        });
    let made = match kept {
        Some(record) => crate::media_import::ImportedMedia { record, note: None },
        None => {
            let folder = std::env::temp_dir().join(format!("kino-song-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&folder)?;
            let made = async {
                let file = (download_candidate(svc, song, &folder, true).await)
                    .map_err(|why| AgentError::Internal(format!("{id} was not imported: {why}")))?;
                let end = file.extension().map_or("m4a".into(), |e| e.to_string_lossy());
                let name = format!("{title}.{end}");
                let license = match license_tag(song) {
                    tag if tag.is_empty() => String::new(),
                    tag => tag.replacen(" · ", ", ", 1),
                };
                let mut credit = json!({ "source": song["source"], "id": id, "title": title,
                    "creator": creator, "page": page,
                    "license": song["license"].as_str().unwrap_or("unknown"),
                    "line": format!("\"{title}\" by {creator}{license} ({})", if page.is_empty() { id } else { &page }) });
                if let Some(url) = song["licenseUrl"].as_str().filter(|url| !url.is_empty()) {
                    credit["licenseUrl"] = json!(url);
                }
                if song["verified"] == json!(true) {
                    credit["verified"] = json!(true);
                }
                let fields = Map::from_iter([("credit".to_string(), credit)]);
                let project = Some(project_id.to_string());
                crate::media_import::import_for_project_with(
                    svc, &file, Some(&name), project, fields,
                )
                .await
            }
            .await;
            let _ = fs::remove_dir_all(&folder);
            made?
        }
    };
    let path = svc.media().media_path(&made.record.id);
    let measured =
        tokio::task::spawn_blocking(move || crate::audio_measure::measure(&path, true)).await;
    let beat = match measured {
        Ok(Ok((beats, _))) if beats.bpm.is_some() => {
            format!("\n{:.0} BPM", beats.bpm.unwrap_or_default())
        }
        _ => String::new(),
    };
    let line = made.record.extra["credit"]["line"].as_str().unwrap_or(id);
    let text = format!(
        "{}{beat}\ncredit kept with the file: {line}.",
        crate::media_import::imported_text(&made, None)
    );
    Ok(ToolResponse::ok(json!({ "media": &made.record }), text))
}

async fn read_bounded_body(
    mut resp: reqwest::Response,
    limit: u64,
    id: &str,
) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|n| n > limit) {
        return Err(format!("{id} is over {MAX_MEGABYTES} MB."));
    }
    let cap = resp
        .content_length()
        .map(|n| (n as usize).min(limit as usize))
        .unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Download failed ({e})."))?
    {
        if (bytes.len() as u64).saturating_add(chunk.len() as u64) > limit {
            return Err(format!("{id} is over {MAX_MEGABYTES} MB."));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn songs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("soundtrack").join("songs")
}

fn keep_preview(
    data_dir: &Path,
    candidate_id: &str,
    file: &Path,
    seconds: f64,
    sections: &[Value],
) -> Option<Value> {
    let key = song_key(candidate_id)?;
    let (from, len) = preview_stretch(seconds, sections, PREVIEW_SECONDS);
    let dir = songs_dir(data_dir);
    fs::create_dir_all(&dir).ok()?;
    let part = dir.join(format!("{key}.part.m4a"));
    let target = dir.join(format!("{key}.m4a"));
    let ffmpeg = kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path;
    let mut cmd = Command::new(&ffmpeg);
    cmd.args([
        "-v",
        "error",
        "-y",
        "-ss",
        &format!("{from:.2}"),
        "-t",
        &format!("{len:.2}"),
        "-i",
    ])
    .arg(file)
    .args(["-vn", "-c:a", "aac", "-b:a", "96k"])
    .arg(&part)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    crate::audio_peaks::lower_priority(&mut cmd);
    let ok = cmd.status().is_ok_and(|s| s.success());
    if !ok {
        let _ = fs::remove_file(&part);
        return None;
    }
    kino_store::atomic::move_into_place(&part, &target).ok()?;
    prune_previews(&dir);
    Some(json!({ "from": from, "seconds": len }))
}

fn prune_previews(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, String, u64)> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "m4a"))
        .map(|p| {
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mtime = fs::metadata(&p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            (p, stem, mtime)
        })
        .collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.2));
    let mut kept = 0usize;
    for (path, stem, _) in files {
        if SONG_KEY_RE.is_match(&stem) && kept < PREVIEWS_MAX {
            kept += 1;
        } else {
            let _ = fs::remove_file(path);
        }
    }
}

/// Measure one candidate: download -> decode mono 22,050 Hz (first 240 s) -> beat analysis +
/// song shape + energy curve + features + optional CLAP embedding + optional preview.
/// Runs one song at a time behind `MEASURING_LOCK`.
async fn measure_candidate(svc: &AgentService, candidate: &Value) -> Result<Value, String> {
    let _one = MEASURING_LOCK.lock().await;
    let folder = std::env::temp_dir().join(format!("kino-sound-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&folder).map_err(|e| format!("Could not create temp dir: {e}"))?;
    let outcome = async {
        let file = download_candidate(svc, candidate, &folder, false).await?;
        let data_dir = svc.config().data_dir.clone();
        let cand_id = candidate["id"].as_str().unwrap_or("").to_string();
        tokio::task::spawn_blocking(move || {
            let mut samples = crate::audio_measure::decode_mono_at(&file, DECODE_RATE)?;
            let max_samples = DECODE_RATE as usize * MEASURE_SECONDS;
            let whole = samples.len() <= max_samples;
            samples.truncate(max_samples);
            if samples.is_empty() {
                return Err("The song has no sound.".to_string());
            }
            let rate = f64::from(DECODE_RATE);
            let beats = analyze_beats(&samples, rate);
            let energy = energy_curve(&samples, rate, 1.0);
            let seconds = round_to(samples.len() as f64 / rate, 1);
            let mut shape = song_shape(&samples, rate, Some(&beats));
            if !whole {
                shape["whole"] = json!(false);
            }
            song_cut_fit::keep_bars(&data_dir, &cand_id, &shape);
            let shape_sections = shape
                .get("sections")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let sections = if shape_sections.is_empty() {
                song_sections_from_curve(&energy)
            } else {
                shape_sections
            };
            let (features, vocals) = compute_audio_features(&samples, rate, beats.bpm);
            let preview = keep_preview(&data_dir, &cand_id, &file, seconds, &sections);
            // Optional local CLAP embedding (3 x 10 s windows, averaged and normalized).
            let embedding = {
                let windows = song_windows(&samples, DECODE_RATE);
                let vecs: Vec<Vec<f32>> = windows
                    .iter()
                    .filter_map(|w| crate::sound_heard::clap_audio(&data_dir, w, 48_000))
                    .collect();
                if vecs.is_empty() {
                    None
                } else {
                    let slices: Vec<&[f32]> = vecs.iter().map(Vec::as_slice).collect();
                    mean_vector(&slices).map(|avg| {
                        let norm = l2_normalize(&avg);
                        json!({
                            "model": CLAP_MODEL,
                            "vector": encode_vector(&norm),
                        })
                    })
                }
            };
            let mut measure = Map::new();
            measure.insert("seconds".into(), json!(seconds));
            // From the one channel kept for measuring: about right, not the master's own number.
            let both =
                kino_audio::StereoAudio::new(samples.clone(), samples, DECODE_RATE, DECODE_RATE, 2);
            if let Ok(report) = kino_audio::analyze_loudness(&both)
                && let Some(lufs) = report.integrated_lufs
            {
                measure.insert("lufs".into(), json!(round_to(lufs, 1)));
            }
            measure.insert("bpm".into(), json!(beats.bpm));
            if let Some(alt) = beats.alt {
                measure.insert("alt".into(), json!(alt));
            }
            measure.insert("confidence".into(), json!(round_to(beats.confidence, 2)));
            measure.insert("beats".into(), json!(beats.beats.len()));
            measure.insert("energy".into(), json!(energy));
            measure.insert("sections".into(), json!(sections));
            measure.insert("features".into(), features);
            measure.insert("vocals".into(), json!(vocals));
            measure.insert("vocalsBy".into(), json!("guess"));
            if let Some(p) = preview {
                measure.insert("preview".into(), p);
            }
            if let Some(emb) = embedding {
                measure.insert("embedding".into(), emb);
            }
            measure.insert(
                "at".into(),
                json!(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
            );
            Ok(Value::Object(measure))
        })
        .await
        .map_err(|e| format!("Measuring stopped: {e}"))?
    }
    .await;
    let _ = fs::remove_dir_all(&folder);
    outcome
}

struct ExploringGuard {
    project_id: String,
    notify: Arc<tokio::sync::Notify>,
}

impl Drop for ExploringGuard {
    fn drop(&mut self) {
        let mut map = EXPLORING.lock().unwrap_or_else(|e| e.into_inner());
        if map
            .get(&self.project_id)
            .is_some_and(|n| Arc::ptr_eq(n, &self.notify))
        {
            map.remove(&self.project_id);
        }
        self.notify.notify_waiters();
    }
}

fn spawn_measure_queued(svc: AgentService, project_id: String, ids: Vec<String>) {
    if ids.is_empty() || std::env::var("KINO_PREPARE_IMPORTS").is_ok_and(|v| v == "0") {
        return;
    }
    let notify = Arc::new(tokio::sync::Notify::new());
    EXPLORING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(project_id.clone(), notify.clone());
    tokio::spawn(async move {
        let _guard = ExploringGuard {
            project_id: project_id.clone(),
            notify,
        };
        for id in ids {
            let Ok(state) = svc.agent_state().read(&project_id).await else {
                break;
            };
            let entry = state
                .extra
                .get("soundtrack")
                .and_then(|s| s["candidates"].as_array())
                .and_then(|arr| arr.iter().find(|c| c["id"].as_str() == Some(&id)))
                .cloned();
            let Some(entry) = entry else {
                continue;
            };
            if entry.get("measure").is_some_and(Value::is_object) {
                continue;
            }
            let measured = measure_candidate(&svc, &entry).await;
            let _ = svc
                .agent_state()
                .update(&project_id, |draft| {
                    if let Some(list) = draft
                        .extra
                        .get_mut("soundtrack")
                        .and_then(|s| s.get_mut("candidates"))
                        .and_then(Value::as_array_mut)
                        && let Some(item) = list.iter_mut().find(|c| c["id"].as_str() == Some(&id))
                        && let Some(obj) = item.as_object_mut()
                    {
                        obj.remove("queued");
                        match &measured {
                            Ok(m) => {
                                obj.insert("measure".into(), m.clone());
                            }
                            Err(err) => {
                                obj.insert(
                                    "failed".into(),
                                    json!(err.chars().take(160).collect::<String>()),
                                );
                            }
                        }
                    }
                })
                .await;
        }
    });
}

// ---- Project / story / spoken helpers -----------------------------------------------------

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SoundtrackBrief {
    pub want: String,
    pub not: Vec<String>,
}

impl SoundtrackBrief {
    fn from_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let want = clean_text(obj.get("want").and_then(Value::as_str).unwrap_or(""), 160);
        if want.is_empty() {
            return None;
        }
        let not = match obj.get("not") {
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(Value::as_str)
                .map(|w| clean_text(w, 80))
                .filter(|w| !w.is_empty())
                .take(6)
                .collect(),
            Some(Value::String(s)) => {
                let t = clean_text(s, 80);
                if t.is_empty() { Vec::new() } else { vec![t] }
            }
            _ => Vec::new(),
        };
        Some(Self { want, not })
    }

    fn to_json(&self) -> Value {
        json!({ "want": self.want, "not": self.not })
    }
}

fn story_for(scene: Option<&Scene>, state: &AgentState) -> StorySpec {
    let Some(scene) = scene else {
        return StorySpec {
            length: 0.0,
            beats: Vec::new(),
        };
    };
    let length = round_to(scene.duration, 1);
    let beats: Vec<StoryBeat> = state
        .extra
        .get("story")
        .and_then(|s| s.get("intents"))
        .and_then(|i| i.get(&scene.id))
        .and_then(|entry| entry.get("beats"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|b| {
                    Some(StoryBeat {
                        from: b.get("from")?.as_f64()?,
                        to: b.get("to")?.as_f64()?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    StorySpec { length, beats }
}

fn spoken_spans_for(
    svc: &AgentService,
    doc: &Document,
    state: &AgentState,
    scene: Option<&Scene>,
) -> Vec<[f64; 2]> {
    let Some(scene) = scene else {
        return Vec::new();
    };
    let words = crate::transcripts::saved_scene_words(svc, doc, state.brief.as_ref(), scene);
    let mut spans: Vec<[f64; 2]> = words.into_iter().map(|(s, e, _)| [s, e]).collect();
    spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut merged: Vec<[f64; 2]> = Vec::new();
    for [from, to] in spans {
        if let Some(last) = merged.last_mut()
            && from <= last[1] + 0.3
        {
            last[1] = last[1].max(to);
        } else {
            merged.push([from, to]);
        }
    }
    merged
}

fn has_song_in_project(doc: &Document) -> bool {
    doc.scenes
        .iter()
        .filter(|s| !s.is_component)
        .flat_map(|s| &s.layers)
        .any(|l| l.layer_type == LayerType::Audio && !l.src.is_empty() && !l.id.starts_with("sfx-"))
}

fn treatments_picked(state: &AgentState) -> bool {
    state
        .brief
        .as_ref()
        .and_then(|b| b.get("treatments"))
        .and_then(|t| t.get("picked"))
        .is_some_and(truthy)
}

fn strip_internal_fields(entry: &Value) -> Value {
    let mut copy = entry.clone();
    if let Some(obj) = copy.as_object_mut() {
        obj.remove("url");
        obj.remove("filetype");
    }
    copy
}

fn is_youtube_junk(entry: &Value) -> bool {
    entry["source"].as_str() == Some("youtube")
        && !truthy(&entry["picked"])
        && junk_title(entry["title"].as_str().unwrap_or(""))
}

// ---- Public dispatch API for library.rs ---------------------------------------------------

/// True when the caller supplied any soundtrack-finder action beyond a bare `topic:"soundtrack"`.
pub(crate) fn has_action(input: &Value, name: Option<&str>, search: &str) -> bool {
    !search.is_empty()
        || name.is_some()
        || ["brief", "note", "measure", "song", "like", "source"]
            .iter()
            .any(|k| input.get(*k).is_some())
        || input
            .get("explore")
            .is_some_and(|v| !matches!(v, Value::Null | Value::Bool(false)))
}

struct SoundtrackCtx<'a> {
    svc: &'a AgentService,
    project_id: String,
    doc: Document,
    state: AgentState,
    story: StorySpec,
    /// The picture a song is cut to, or why it cannot follow one.
    picture: Result<Picture, String>,
    spoken: Vec<[f64; 2]>,
    kept: Vec<Value>,
    taste: Taste,
    brief: Option<SoundtrackBrief>,
    by_you: bool,
    lanes: Option<Vec<(String, Vec<f32>)>>,
    brief_vectors: Option<BriefVectors>,
}

impl<'a> SoundtrackCtx<'a> {
    fn find(&self, id: &str) -> Option<&Value> {
        let wanted = id.trim();
        let lower = wanted.to_ascii_lowercase();
        self.kept.iter().find(|e| {
            e["id"]
                .as_str()
                .is_some_and(|eid| eid == wanted || eid == lower)
        })
    }

    fn rank_all(&self, list: &[Value]) -> Vec<Value> {
        rank_songs(
            list,
            &self.taste,
            &self.story,
            &self.spoken,
            self.lanes.as_deref(),
            self.brief_vectors.as_ref(),
            CLAP_MODEL,
        )
    }

    fn story_line(&self) -> String {
        let beats_words = if self.story.beats.is_empty() {
            "no intents yet, so the whole scene is one beat".to_string()
        } else {
            format!(
                "{} from notes intents",
                plural(self.story.beats.len(), "beat")
            )
        };
        let cuts = match &self.picture {
            Ok(picture) => format!(
                " · each cut: is fit_music {{layer, payoff:{}, plan:\"phrases\"}}",
                fmt_num(picture.payoff)
            ),
            Err(why) => format!(" · songs not checked for a clean cut to this video: {why}"),
        };
        format!(
            "story: {beats_words} · {}s{cuts}",
            fmt_num(self.story.length)
        )
    }

    fn brief_line(&self) -> Option<String> {
        let brief = self.brief.as_ref()?;
        let not_clause = if brief.not.is_empty() {
            String::new()
        } else {
            format!(
                ", not {}",
                brief
                    .not
                    .iter()
                    .map(|w| format!("\"{w}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let scored_note = if self.brief_vectors.is_some() {
            ""
        } else {
            " (scored once songs are measured with embeddings)"
        };
        Some(format!(
            "brief: want \"{}\"{not_clause}{scored_note}",
            brief.want
        ))
    }

    fn fit_words(entry: &Value) -> Option<String> {
        let fit = entry.get("fit")?.as_object()?;
        let score = fit.get("fit")?.as_i64()?;
        let why = fit.get("why").and_then(Value::as_str).unwrap_or("");
        if why.is_empty() {
            Some(format!("  fit {score}"))
        } else {
            Some(format!("  fit {score} ({why})"))
        }
    }

    /// Persist ranked candidates, story, brief (and optional inbox item) in ONE coalesced
    /// `agent_state.update` call so total state writes stays <= 2 per tool call.
    async fn save(
        &self,
        candidates: Vec<Value>,
        inbox_text: Option<String>,
        mut reply: ToolResponse,
    ) -> Result<ToolResponse, AgentError> {
        let trimmed = keep_candidates(&candidates, KEPT_CANDIDATES);
        if let Some(line) = left_the_list(&self.kept, &trimmed) {
            reply.text = format!("{}\n{line}", reply.text);
        }
        let ranked = self.rank_all(&trimmed);
        let story_json = json!({
            "length": self.story.length,
            "beats": self.story.beats.iter().map(|b| json!({ "from": b.from, "to": b.to })).collect::<Vec<_>>(),
        });
        let mut soundtrack = Map::new();
        soundtrack.insert("candidates".into(), Value::Array(ranked));
        soundtrack.insert("story".into(), story_json);
        if let Some(brief) = &self.brief {
            soundtrack.insert("brief".into(), brief.to_json());
        }
        let soundtrack_val = Value::Object(soundtrack);
        self.svc
            .agent_state()
            .update(&self.project_id, |draft| {
                draft
                    .extra
                    .insert("soundtrack".to_string(), soundtrack_val.clone());
                if let Some(text) = &inbox_text {
                    draft
                        .inbox
                        .push(json!({ "kind": "soundtrack", "text": text }));
                }
            })
            .await?;
        if let Some(obj) = reply.data.as_object_mut() {
            obj.entry("topic".to_string())
                .or_insert_with(|| json!("soundtrack"));
        }
        Ok(reply)
    }
}

/// Handle `library {topic:"soundtrack", ...}`.
pub(crate) async fn handle(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
    name: Option<&str>,
    search: &str,
) -> Result<ToolResponse, AgentError> {
    let project_id = crate::call_target::need_project(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = (*entry.document).clone();

    let plain_list = search.is_empty()
        && name.is_none()
        && ["brief", "note", "measure", "song", "like"]
            .iter()
            .all(|k| input.get(*k).is_none())
        && matches!(
            input.get("explore"),
            None | Some(Value::Null) | Some(Value::Bool(false))
        );

    if plain_list {
        let notify = EXPLORING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&project_id)
            .cloned();
        if let Some(notify) = notify {
            let _ = tokio::time::timeout(Duration::from_millis(song_wait_ms()), notify.notified())
                .await;
        }
    }

    let state = svc.agent_state().read(&project_id).await?;
    let codes = crate::refs::assign_codes(&state.codes, &doc, &Default::default());
    let worked_on = crate::call_target::worked_on_scene(&doc, &state);
    let scene = Some(crate::call_target::call_scene(
        &doc, &codes, input, worked_on,
    )?);
    let story = story_for(scene, &state);
    let spoken = spoken_spans_for(svc, &doc, &state, scene);
    let by_you = caller.channel == "desktop" && caller.approved.is_none();

    let raw_candidates = state
        .extra
        .get("soundtrack")
        .and_then(|s| s["candidates"].as_array())
        .cloned()
        .unwrap_or_default();
    let had_junk = raw_candidates.iter().any(is_youtube_junk);
    let mut kept: Vec<Value> = raw_candidates
        .into_iter()
        .filter(|e| !is_youtube_junk(e))
        .collect();
    let payoff = (story.beats.len() > 1).then(|| story.beats[story.beats.len() - 1].from);
    let picture = match scene {
        Some(scene) if spoken.is_empty() => picture_of(&doc, scene, payoff),
        _ => Err("someone speaks in it".to_string()),
    };
    for song in &mut kept {
        song_cut_fit::mark(&svc.config().data_dir, picture.as_ref().ok(), song);
    }

    // Parse optional brief update (`brief` or `explore: {want, not}`).
    let existing_brief = state
        .extra
        .get("soundtrack")
        .and_then(|s| s.get("brief"))
        .and_then(SoundtrackBrief::from_value);
    let brief_input = if input.get("brief").is_some() {
        Some(input.get("brief").unwrap())
    } else if let Some(exp) = input.get("explore").and_then(Value::as_object)
        && exp.contains_key("want")
    {
        Some(input.get("explore").unwrap())
    } else {
        None
    };

    let brief = if let Some(raw_brief) = brief_input {
        if by_you {
            return Err(AgentError::InvalidInput(
                "The agent writes the soundtrack brief from your words.".to_string(),
            ));
        }
        if raw_brief.is_null() {
            None
        } else {
            let parsed = SoundtrackBrief::from_value(raw_brief).ok_or_else(|| {
                AgentError::InvalidInput(
                    "brief is {want:\"upbeat, playful, modern electronic\", not:[\"cinematic\", \"vocals\"]}: want is the sound in words (a lane, mood, instruments), each not one thing to avoid. brief:null clears it."
                        .to_string(),
                )
            })?;
            Some(parsed)
        }
    } else {
        existing_brief
    };

    let taste = taste_file::read(&song_taste_file(&svc.config().data_dir), &project_id);
    let has_any_embedding = kept.iter().any(|e| {
        e.get("measure")
            .and_then(|m| m.get("embedding"))
            .is_some_and(Value::is_object)
    }) || taste
        .liked
        .iter()
        .chain(&taste.rejected)
        .any(|e| e.get("embedding").is_some_and(Value::is_object));
    let lanes = if has_any_embedding || input.get("explore").is_some() {
        bundled_lane_vectors(svc.config().repo_root.as_deref())
    } else {
        None
    };
    let brief_vectors = if let Some(b) = &brief
        && (has_any_embedding || input.get("explore").is_some())
    {
        let data_dir = svc.config().data_dir.clone();
        let b_clone = b.clone();
        tokio::task::spawn_blocking(move || brief_vectors_for(&data_dir, &b_clone))
            .await
            .ok()
            .flatten()
    } else {
        None
    };

    let mut sc = SoundtrackCtx {
        svc,
        project_id,
        doc,
        state,
        story,
        picture,
        spoken,
        kept,
        taste,
        brief,
        by_you,
        lanes,
        brief_vectors,
    };

    if input.get("brief").is_some() {
        let text = match &sc.brief {
            Some(b) => {
                let not_clause = if b.not.is_empty() {
                    String::new()
                } else {
                    format!(
                        ", not {}",
                        b.not
                            .iter()
                            .map(|w| format!("\"{w}\""))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                format!(
                    "brief saved: want \"{}\"{not_clause}. Measured songs rank by it; search with its words.",
                    b.want
                )
            }
            None => "Brief cleared.".to_string(),
        };
        let data = json!({
            "topic": "soundtrack",
            "brief": sc.brief.as_ref().map(SoundtrackBrief::to_json),
        });
        return sc
            .save(sc.kept.clone(), None, ToolResponse::ok(data, text))
            .await;
    }

    if let Some(name_str) = name
        && let Some(cap) = USE_NO_RE.captures(name_str.trim())
    {
        return handle_choice(&mut sc, cap[1].eq_ignore_ascii_case("use"), &cap[2]).await;
    }

    if let Some(note_val) = input.get("note") {
        return handle_note(&sc, note_val).await;
    }

    if let Some(measure_val) = input.get("measure") {
        let id = measure_val.as_str().unwrap_or("").trim();
        return handle_measure(&sc, id).await;
    }

    if let Some(song_val) = input.get("song") {
        let text = song_val.as_str().unwrap_or("");
        return handle_song(&sc, text).await;
    }

    if let Some(like_val) = input.get("like") {
        let seed = like_val.as_str().unwrap_or("").trim();
        return handle_like(&sc, seed).await;
    }

    if let Some(explore_val) = input.get("explore")
        && !matches!(explore_val, Value::Null | Value::Bool(false))
    {
        return handle_explore(&sc, explore_val).await;
    }

    if !search.is_empty() {
        let source = input
            .get("source")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        return handle_search(&sc, search, source).await;
    }

    // Plain list of candidates (only write if junk had to be pruned).
    handle_list(&sc, had_junk).await
}

async fn handle_choice(
    sc: &mut SoundtrackCtx<'_>,
    yes: bool,
    target_id: &str,
) -> Result<ToolResponse, AgentError> {
    if !sc.by_you {
        let label = if yes { "to use" } else { "as no" };
        return Err(AgentError::InvalidInput(format!(
            "Only the person marks a song {label}, on the inspire screen. Note your verdict with library {{topic:\"soundtrack\", note:{{id, why, verdict}}}}."
        )));
    }
    let entry = sc.find(target_id).cloned().ok_or_else(|| {
        AgentError::NotFound(format!(
            "{target_id} is not one of this video's soundtrack candidates."
        ))
    })?;
    let entry_id = entry["id"].as_str().unwrap_or("").to_string();
    let entry_title = entry["title"].as_str().unwrap_or("").to_string();
    let entry_source = entry["source"].as_str().unwrap_or("");

    let taste_path = song_taste_file(&sc.svc.config().data_dir);
    taste_file::mark(&taste_path, &sc.project_id, yes, taste_entry(&entry))?;
    sc.taste = taste_file::read(&taste_path, &sc.project_id);
    let inbox_text = if !yes {
        format!(
            "you said no to {entry_id} '{entry_title}': songs like it now rank lower in this video (library {{topic:\"soundtrack\"}})"
        )
    } else if entry_source == "youtube" {
        format!(
            "you liked {entry_id} '{entry_title}' for the soundtrack: project {{action:\"import\", file:\"{entry_id}\"}}, or more like it (library {{topic:\"soundtrack\", like:\"{entry_id}\"}})"
        )
    } else {
        format!(
            "you picked {entry_id} '{entry_title}' for the soundtrack: project {{action:\"import\", file:\"{entry_id}\"}}"
        )
    };
    let next: Vec<Value> = sc
        .kept
        .iter()
        .map(|item| {
            let mut copy = item.clone();
            let same = item["id"].as_str() == Some(&entry_id);
            if yes {
                copy["picked"] = json!(same);
                if same {
                    copy["rejected"] = json!(false);
                }
            } else if same {
                copy["picked"] = json!(false);
                copy["rejected"] = json!(true);
            }
            copy
        })
        .collect();
    let text = if yes {
        format!("Marked {entry_title} to use: the agent hears it on its next call.")
    } else {
        format!("No to {entry_title}: songs like it rank lower in this video.")
    };
    let data = if yes {
        json!({ "topic": "soundtrack", "picked": entry_id })
    } else {
        json!({ "topic": "soundtrack", "rejected": entry_id })
    };
    sc.save(next, Some(inbox_text), ToolResponse::ok(data, text))
        .await
}

async fn handle_note(sc: &SoundtrackCtx<'_>, note: &Value) -> Result<ToolResponse, AgentError> {
    if sc.by_you {
        return Err(AgentError::InvalidInput(
            "The agent writes why a song fits; you mark one to use.".to_string(),
        ));
    }
    let id = note.get("id").and_then(Value::as_str).unwrap_or("");
    let entry = sc.find(id).cloned().ok_or_else(|| {
        AgentError::NotFound(
            "note.id is one of this video's candidates (library {topic:\"soundtrack\"} lists them)."
                .to_string(),
        )
    })?;
    let entry_id = entry["id"].as_str().unwrap_or("").to_string();
    let verdict = note.get("verdict").and_then(Value::as_str).unwrap_or("");
    if !matches!(verdict, "pick" | "maybe" | "no") {
        return Err(AgentError::InvalidInput(
            "note.verdict is \"pick\", \"maybe\" or \"no\".".to_string(),
        ));
    }
    let why = clean_text(note.get("why").and_then(Value::as_str).unwrap_or(""), 1000);
    let len = why.chars().count();
    if !(8..=300).contains(&len) {
        return Err(AgentError::InvalidInput(
            "note.why says in 8 to 300 characters why the song fits this story or not (where its drop lands, how its energy follows the beats)."
                .to_string(),
        ));
    }
    let next: Vec<Value> = sc
        .kept
        .iter()
        .map(|item| {
            let mut copy = item.clone();
            if item["id"].as_str() == Some(&entry_id) {
                copy["note"] = json!({ "verdict": verdict, "why": why });
            }
            copy
        })
        .collect();
    let data = json!({ "topic": "soundtrack", "id": entry_id, "verdict": verdict });
    let text = format!("{entry_id}: {verdict} saved. The person sees it on the inspire screen.");
    sc.save(next, None, ToolResponse::ok(data, text)).await
}

/// How loud a song is between two times, 0 to 100 (the curve has one number a second).
fn part_loudness(measure: &Value, from: f64, to: Option<f64>) -> Option<i64> {
    let curve = measure["energy"].as_array()?;
    let from = (from.round() as usize).min(curve.len());
    let to = to.map_or(curve.len(), |to| to.round() as usize);
    let part = &curve[from..to.clamp(from, curve.len())];
    let sum: f64 = part.iter().filter_map(Value::as_f64).sum();
    (!part.is_empty()).then(|| (sum / part.len() as f64).round() as i64)
}

async fn handle_measure(
    sc: &SoundtrackCtx<'_>,
    target_id: &str,
) -> Result<ToolResponse, AgentError> {
    let entry = sc.find(target_id).cloned().ok_or_else(|| {
        AgentError::NotFound(format!(
            "{target_id} is not in this project's song list, which keeps {KEPT_CANDIDATES}: songs neither measured nor queued leave it first. Search for it again, then measure it: library {{topic:\"soundtrack\", search}}."
        ))
    })?;
    let entry_id = entry["id"].as_str().unwrap_or("").to_string();
    let measure = measure_candidate(sc.svc, &entry)
        .await
        .map_err(AgentError::Internal)?;
    let mut measured = entry.clone();
    measured["measure"] = measure.clone();
    if let Some(obj) = measured.as_object_mut() {
        obj.remove("queued");
        obj.remove("failed");
    }
    song_cut_fit::mark(
        &sc.svc.config().data_dir,
        sc.picture.as_ref().ok(),
        &mut measured,
    );
    let compare = compare_to_story(&measure, &sc.story);
    let next: Vec<Value> = sc
        .kept
        .iter()
        .map(|item| {
            if item["id"].as_str() == Some(&entry_id) {
                measured.clone()
            } else {
                item.clone()
            }
        })
        .collect();
    let ranked = sc.rank_all(&next);
    let ranked_entry = ranked
        .iter()
        .find(|e| e["id"].as_str() == Some(&entry_id))
        .cloned()
        .unwrap_or_else(|| measured.clone());
    let sections_text = measure
        .get("sections")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .map(|arr| {
            arr.iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    let at = p.get("at")?.as_f64()?;
                    let end = arr.get(i + 1).and_then(|next| next.get("at")?.as_f64());
                    let loud = part_loudness(&measure, at, end)
                        .map(|loud| format!(" ({loud})"))
                        .unwrap_or_default();
                    Some(format!(
                        "{} {}s{loud}",
                        p.get("kind")?.as_str()?,
                        fmt_num(at)
                    ))
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|| "no clear sections".to_string());
    let bpm_part = match measure
        .get("bpm")
        .and_then(Value::as_f64)
        .filter(|b| *b > 0.0)
    {
        Some(bpm) => format!(
            "{} bpm (beat confidence {})",
            round_int(bpm),
            fmt_num(measure["confidence"].as_f64().unwrap_or(0.0))
        ),
        None => "no steady beat".to_string(),
    };
    let sound_line = measure.get("features").and_then(Value::as_object).map(|f| {
        let vocals_str = {
            let v = parse_vocals(&measure);
            if v.is_empty() {
                "none".to_string()
            } else {
                v.iter()
                    .take(8)
                    .map(|[a, b]| format!("{}-{}s", fmt_num(*a), fmt_num(*b)))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        };
        let guessed = if measure["vocalsBy"].as_str() == Some("guess") {
            " (guessed: whisper is not installed)"
        } else {
            ""
        };
        format!(
            "  sound: {} · bass {} · bright {} · dense {} · dynamic {} · vocals {}{guessed}: {vocals_str}",
            f.get("groove").and_then(Value::as_str).unwrap_or("free"),
            f.get("bass").and_then(Value::as_i64).unwrap_or(0),
            f.get("brightness").and_then(Value::as_i64).unwrap_or(0),
            f.get("density").and_then(Value::as_i64).unwrap_or(0),
            f.get("dynamics").and_then(Value::as_i64).unwrap_or(0),
            f.get("vocals").and_then(Value::as_i64).unwrap_or(0),
        )
    });
    let mut lines = vec![format!(
        "measured {entry_id}: {bpm_part} · {}s · {sections_text}",
        fmt_num(measure["seconds"].as_f64().unwrap_or(0.0))
    )];
    if let Some(lufs) = measure["lufs"].as_f64() {
        lines.push(format!(
            "  loudness: about {} LUFS; the number after each part is how loud it is, 0 to 100",
            fmt_num(lufs)
        ));
    }
    if let Some(s) = sound_line {
        lines.push(s);
    }
    lines.push(sc.story_line());
    lines.push(compare_text(&measured, &compare));
    if let Some(fit_line) = SoundtrackCtx::fit_words(&ranked_entry) {
        lines.push(fit_line);
    }
    lines.push(format!(
        "Write why it fits or not: library {{topic:\"soundtrack\", note:{{id:\"{entry_id}\", why, verdict:\"pick\"|\"maybe\"|\"no\"}}}}."
    ));
    let data = json!({
        "topic": "soundtrack",
        "id": entry_id,
        "bpm": measure["bpm"],
        "sections": measure["sections"],
        "features": measure["features"],
        "vocals": measure["vocals"],
        "compare": compare.to_json(),
        "fit": ranked_entry["fit"],
    });
    sc.save(next, None, ToolResponse::ok(data, lines.join("\n")))
        .await
}

async fn handle_song(sc: &SoundtrackCtx<'_>, raw_text: &str) -> Result<ToolResponse, AgentError> {
    let named = named_song(raw_text).ok_or_else(|| {
        AgentError::InvalidInput(
            "song is the song the person named: \"Night Drive by Example Artist\", \"Example Artist - Night Drive\" or a YouTube link."
                .to_string(),
        )
    })?;
    let cache_key = format!("song\n{}", named.words.to_lowercase());
    let results =
        if let Some(Value::Array(cached)) = read_cache(&sc.svc.config().data_dir, &cache_key) {
            cached
        } else {
            let fetched = search_youtube_raw(sc.svc, &named.words, 8)
                .await
                .map_err(AgentError::Internal)?;
            write_cache(
                &sc.svc.config().data_dir,
                &cache_key,
                &Value::Array(fetched.clone()),
            );
            fetched
        };

    let hit = if let Some(wanted_id) = &named.id {
        results
            .iter()
            .find(|r| r["id"].as_str() == Some(wanted_id.as_str()))
            .map(|r| song_candidate(r, wanted_id))
    } else if let (Some(artist), Some(title)) = (&named.artist, &named.title) {
        pick_recording(&results, artist, title, None).or_else(|| {
            let wanted_plain = plain_text(title);
            let matched: Vec<Value> = results
                .iter()
                .filter(|r| plain_text(r["title"].as_str().unwrap_or("")).contains(&wanted_plain))
                .cloned()
                .collect();
            youtube_candidates(&matched, &named.words)
                .into_iter()
                .next()
        })
    } else {
        youtube_candidates(&results, &named.words)
            .into_iter()
            .next()
    };

    let mut hit = hit.ok_or_else(|| {
        AgentError::Internal(format!(
            "YouTube has no song for \"{}\": check the title and artist, or paste the song's YouTube link.",
            named.words
        ))
    })?;
    if let (Some(artist), Some(title)) = (&named.artist, &named.title) {
        hit["title"] = json!(title);
        if hit["creator"].as_str() == Some("unknown") {
            hit["creator"] = json!(artist);
        }
    }

    let hit_id = hit["id"].as_str().unwrap_or("").to_string();
    let old = sc.find(&hit_id).cloned();
    let had_measure = old
        .as_ref()
        .is_some_and(|o| o.get("measure").is_some_and(Value::is_object));
    let mut entry = old.unwrap_or(hit);
    entry["picked"] = json!(true);
    entry["rejected"] = json!(false);
    let named_label: String = raw_text.trim().chars().take(120).collect();
    entry["named"] = json!(named_label);
    if !had_measure {
        entry["queued"] = json!(true);
    }

    let mut next: Vec<Value> = sc
        .kept
        .iter()
        .filter(|i| i["id"].as_str() != Some(&hit_id))
        .map(|i| {
            let mut copy = i.clone();
            copy["picked"] = json!(false);
            copy
        })
        .collect();
    next.push(entry.clone());

    let title = entry["title"].as_str().unwrap_or("untitled");
    let creator = entry["creator"].as_str().unwrap_or("unknown");
    let seconds = entry["seconds"].as_f64().unwrap_or(0.0);
    let bg_note = if had_measure {
        ""
    } else {
        "; its beats and drop are measured in the background (library {topic:\"soundtrack\"} shows them)"
    };
    let text = format!(
        "found {hit_id} '{title}' by {creator} · {}s for \"{named_label}\": picked, since the person named it.\nImport it: project {{action:\"import\", file:\"{hit_id}\"}}{bg_note}.",
        fmt_num(seconds)
    );
    let data = json!({
        "topic": "soundtrack",
        "picked": hit_id,
        "title": title,
        "creator": creator,
        "seconds": seconds,
    });
    let resp = ToolResponse::ok(data, text).with_next(format!(
        "project {{\"action\":\"import\",\"file\":{}}}",
        json!(hit_id)
    ));
    let reply = sc.save(next, None, resp).await?;
    if !had_measure {
        spawn_measure_queued(sc.svc.clone(), sc.project_id.clone(), vec![hit_id]);
    }
    Ok(reply)
}

async fn handle_like(sc: &SoundtrackCtx<'_>, asked: &str) -> Result<ToolResponse, AgentError> {
    let seeds: Vec<String> = if !asked.is_empty() {
        vec![asked.to_string()]
    } else {
        sc.taste
            .liked
            .iter()
            .filter(|e| {
                e["source"].as_str() == Some("youtube")
                    || e["id"].as_str().is_some_and(|id| id.starts_with("yt:"))
            })
            .take(3)
            .filter_map(|e| e["id"].as_str().map(String::from))
            .collect()
    };
    if seeds.is_empty() {
        return Err(AgentError::InvalidInput(
            "like is a YouTube song id (like:\"yt:<id>\"); with no id it uses the songs the person marked \"use\", and there are none yet."
                .to_string(),
        ));
    }
    let mut skip: HashSet<String> = sc
        .kept
        .iter()
        .chain(&sc.taste.rejected)
        .filter_map(|e| e["id"].as_str().map(String::from))
        .collect();
    for seed in &seeds {
        skip.insert(seed.clone());
    }
    let mut fresh = Vec::new();
    let mut notes = Vec::new();
    for seed in &seeds {
        let Some(cap) = YT_ID_RE.captures(seed.trim()) else {
            let msg =
                format!("like is a YouTube song id (yt:<11 characters>); \"{seed}\" is not one.");
            if !asked.is_empty() {
                return Err(AgentError::InvalidInput(msg));
            }
            notes.push(format!("{seed}: {msg}"));
            continue;
        };
        let vid = cap[1].to_string();
        let cache_key = format!("mix\n{vid}");
        let found =
            if let Some(Value::Array(cached)) = read_cache(&sc.svc.config().data_dir, &cache_key) {
                Ok(cached)
            } else {
                match mix_youtube_raw(sc.svc, &vid, 25).await {
                    Ok(raw) => {
                        let seed_id = format!("yt:{vid}");
                        let mut parsed: Vec<Value> = youtube_candidates(&raw, "")
                            .into_iter()
                            .filter(|e| e["id"].as_str() != Some(seed_id.as_str()))
                            .collect();
                        parsed.truncate(MIX_LIMIT);
                        write_cache(
                            &sc.svc.config().data_dir,
                            &cache_key,
                            &Value::Array(parsed.clone()),
                        );
                        Ok(parsed)
                    }
                    Err(why) => Err(why),
                }
            };
        match found {
            Ok(list) => {
                for mut item in list {
                    let id = item["id"].as_str().unwrap_or("").to_string();
                    if skip.insert(id) {
                        item["like"] = json!(seed);
                        fresh.push(item);
                    }
                }
            }
            Err(why) => {
                if !asked.is_empty() {
                    return Err(AgentError::Internal(why));
                }
                notes.push(format!("{seed}: {why}"));
            }
        }
    }
    let mut lines = vec![format!(
        "{} like {} (YouTube's mix):",
        plural(fresh.len(), "new song"),
        seeds.join(", ")
    )];
    for entry in &fresh {
        lines.push(format!(
            "{} '{}' by {} · {}s",
            entry["id"].as_str().unwrap_or(""),
            entry["title"].as_str().unwrap_or(""),
            entry["creator"].as_str().unwrap_or(""),
            fmt_num(entry["seconds"].as_f64().unwrap_or(0.0))
        ));
    }
    lines.extend(notes.clone());
    lines.push(if fresh.is_empty() {
        "Nothing new: try another seed song.".to_string()
    } else {
        "Measure the likely ones (library {topic:\"soundtrack\", measure:\"<id>\"}): measured songs rank by fit to the person's taste and the story.".to_string()
    });
    let mut next = sc.kept.clone();
    next.extend(fresh.clone());
    let data = json!({
        "topic": "soundtrack",
        "seeds": seeds,
        "results": fresh.iter().map(strip_internal_fields).collect::<Vec<_>>(),
        "notes": notes,
    });
    sc.save(next, None, ToolResponse::ok(data, lines.join("\n")))
        .await
}

async fn handle_explore(
    sc: &SoundtrackCtx<'_>,
    explore: &Value,
) -> Result<ToolResponse, AgentError> {
    if crate::inspire::is_offline(sc.svc) && sc.svc.config().ytdlp.is_none() {
        return Err(AgentError::Internal(
            "Explore could not reach ListenBrainz or YouTube (kino is offline).".to_string(),
        ));
    }
    let excluded: Vec<String> = sc
        .kept
        .iter()
        .filter(|e| {
            e.get("fit")
                .and_then(|f| f.get("excluded"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                > 0
        })
        .filter_map(|e| e["fit"]["lane"].as_str().map(String::from))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let scores: Option<HashMap<String, f64>> = match (&sc.lanes, &sc.brief_vectors) {
        (Some(lanes), Some(bv)) => {
            let map = lanes
                .iter()
                .map(|(id, vec)| {
                    let max_not = bv
                        .not
                        .iter()
                        .map(|n| f64::from(dot(vec, n)))
                        .fold(0.0_f64, f64::max);
                    (id.clone(), f64::from(dot(vec, &bv.want)) - max_not)
                })
                .collect();
            Some(map)
        }
        _ => None,
    };

    let lane_count = explore
        .get("lanes")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(5);
    let per_lane = explore
        .get("per")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(2, 3))
        .unwrap_or(2);
    let lanes = explore_lanes(sc.brief.as_ref(), scores.as_ref(), &excluded, lane_count);

    let mut skip: HashSet<String> = HashSet::new();
    for entry in &sc.kept {
        if let Some(id) = entry["id"].as_str() {
            skip.insert(id.to_string());
        }
        let key = format!(
            "{} - {}",
            entry["creator"].as_str().unwrap_or(""),
            entry["title"].as_str().unwrap_or("")
        )
        .to_lowercase();
        skip.insert(key);
    }
    for entry in &sc.taste.rejected {
        if let Some(id) = entry["id"].as_str() {
            skip.insert(id.to_string());
        }
    }

    let mut results = Vec::new();
    let mut notes = Vec::new();
    for lane in &lanes {
        let tags: Vec<&str> = EXPLORE_LANES
            .iter()
            .find(|(k, _, _)| *k == lane.as_str())
            .map(|(_, t, _)| t.to_vec())
            .unwrap_or_else(|| vec![lane.as_str()]);
        let mut lists = Vec::new();
        for tag in tags {
            match fetch_listenbrainz_tag(sc.svc, tag).await {
                Ok(songs) => lists.push(songs),
                Err((code, msg)) => {
                    notes.push(format!("{lane} ({tag}): {msg}"));
                    if code == "rate_limited" {
                        break;
                    }
                }
            }
        }
        let mut interleaved = Vec::new();
        let mut place = 0usize;
        while interleaved.len() < 40 && lists.iter().any(|l| place < l.len()) {
            for list in &lists {
                if let Some(song) = list.get(place) {
                    interleaved.push(song.clone());
                }
            }
            place += 1;
        }
        let mut found_in_lane = 0usize;
        let mut tried = 0usize;
        for song in &interleaved {
            if found_in_lane >= per_lane || tried >= per_lane + 3 {
                break;
            }
            let key = format!("{} - {}", song.artist, song.title).to_lowercase();
            if !skip.insert(key.clone()) {
                continue;
            }
            tried += 1;
            let cache_key = format!("catalog-song\n{key}");
            let hit = if let Some(cached) = read_cache(&sc.svc.config().data_dir, &cache_key) {
                if cached.is_null() { None } else { Some(cached) }
            } else {
                match search_youtube_raw(sc.svc, &catalog_query(&song.artist, &song.title), 6).await
                {
                    Ok(raw) => {
                        let picked = pick_recording(&raw, &song.artist, &song.title, song.seconds);
                        write_cache(
                            &sc.svc.config().data_dir,
                            &cache_key,
                            &picked.clone().unwrap_or(Value::Null),
                        );
                        picked
                    }
                    Err(why) => {
                        notes.push(format!("{lane}: YouTube {why}"));
                        break;
                    }
                }
            };
            let Some(mut hit) = hit else {
                continue;
            };
            let hit_id = hit["id"].as_str().unwrap_or("").to_string();
            if !skip.insert(hit_id) {
                continue;
            }
            hit["creator"] = json!(song.artist);
            hit["title"] = json!(song.title);
            hit["lane"] = json!(lane);
            hit["tags"] = json!(song.tags);
            hit["catalog"] = json!("ListenBrainz");
            hit["queued"] = json!(true);
            found_in_lane += 1;
            results.push(hit);
        }
        if found_in_lane == 0 && !interleaved.is_empty() {
            notes.push(format!(
                "{lane}: none of {tried} catalog songs found on YouTube."
            ));
        } else if interleaved.is_empty()
            && !notes.iter().any(|l| l.starts_with(&format!("{lane} (")))
        {
            notes.push(format!("{lane}: no catalog songs for its tags."));
        }
    }

    let fresh: Vec<Value> = results
        .into_iter()
        .filter(|e| sc.find(e["id"].as_str().unwrap_or("")).is_none())
        .collect();
    let queued_ids: Vec<String> = fresh
        .iter()
        .filter_map(|e| e["id"].as_str().map(String::from))
        .collect();

    let closed_clause = if excluded.is_empty() {
        String::new()
    } else {
        format!(" (closed: {})", excluded.join(", "))
    };
    let mut lines = vec![format!(
        "explored {}{closed_clause}: {} queued to measure:",
        lanes.join(", "),
        plural(fresh.len(), "song")
    )];
    for entry in &fresh {
        let tags_str = entry["tags"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        lines.push(format!(
            "{} '{}' by {} · {} ({tags_str})",
            entry["id"].as_str().unwrap_or(""),
            entry["title"].as_str().unwrap_or(""),
            entry["creator"].as_str().unwrap_or(""),
            entry["lane"].as_str().unwrap_or("")
        ));
    }
    lines.extend(notes.iter().take(6).cloned());
    lines.push(if fresh.is_empty() {
        "Nothing new: explore again with other lanes, or a brief.".to_string()
    } else {
        "Measuring in the background, one at a time (about 20 s each). Wait, then list them ranked: library {topic:\"soundtrack\"}; a song still \"not measured\" is not done yet.".to_string()
    });

    let mut next = sc.kept.clone();
    next.extend(fresh);
    let data = json!({
        "topic": "soundtrack",
        "lanes": lanes,
        "queued": queued_ids,
        "notes": notes,
    });
    let reply = sc
        .save(next, None, ToolResponse::ok(data, lines.join("\n")))
        .await?;
    spawn_measure_queued(sc.svc.clone(), sc.project_id.clone(), queued_ids);
    Ok(reply)
}

async fn handle_search(
    sc: &SoundtrackCtx<'_>,
    raw_search: &str,
    source: Option<&str>,
) -> Result<ToolResponse, AgentError> {
    let words = clean_text(raw_search, WORDS_LIMIT);
    if words.is_empty() {
        return Err(AgentError::InvalidInput(
            "soundtrack needs search: mood, genre and tempo words (\"tense cinematic build, 120 bpm\")."
                .to_string(),
        ));
    }
    if let Some(src) = source
        && !matches!(src, "openverse" | "archive" | "commons" | "youtube")
    {
        return Err(AgentError::InvalidInput(
            "source is \"commons\", \"openverse\", \"archive\" or \"youtube\" (default: the first three)."
                .to_string(),
        ));
    }
    let asks = |name: &str| match source {
        Some(s) => s == name,
        None => name != "youtube",
    };
    let web_on = crate::sound_search::search_on(sc.svc);
    let grace = Duration::from_millis(grace_ms());
    // Wikimedia Commons needs no switch; it is asked beside the others.
    let commons = asks("commons").then(|| {
        let (svc, words) = (sc.svc.clone(), words.clone());
        tokio::spawn(async move { fetch_commons(&svc, &words).await })
    });

    let mut ov_results = Vec::new();
    let mut ov_notes = Vec::new();
    let mut ov_answered = false;
    let mut ia_results = Vec::new();
    let mut ia_notes = Vec::new();
    let mut yt_results = Vec::new();
    let mut yt_notes = Vec::new();

    if asks("openverse") && asks("archive") {
        if web_on {
            let svc_ov = sc.svc.clone();
            let words_ov = words.clone();
            let ov_task = tokio::spawn(async move {
                let mut notes = Vec::new();
                match fetch_openverse(&svc_ov, &words_ov).await {
                    Ok(mut found) => {
                        if found.is_empty() {
                            let short: String = words_ov
                                .split(' ')
                                .filter(|w| {
                                    !w.eq_ignore_ascii_case("bpm")
                                        && !w.bytes().any(|b| b.is_ascii_digit())
                                })
                                .take(2)
                                .collect::<Vec<_>>()
                                .join(" ");
                            if !short.is_empty()
                                && short != words_ov
                                && let Ok(retry) = fetch_openverse(&svc_ov, &short).await
                                && !retry.is_empty()
                            {
                                found = retry;
                                notes.push(format!(
                                    "Openverse: nothing for all the words; these are for \"{short}\"."
                                ));
                            }
                        }
                        Ok((found, notes))
                    }
                    Err(e) => Err(e),
                }
            });
            let svc_ia = sc.svc.clone();
            let words_ia = words.clone();
            let ia_task = tokio::spawn(async move { fetch_archive(&svc_ia, &words_ia).await });

            tokio::pin!(ov_task);
            tokio::pin!(ia_task);

            let (ov_done, ia_done) = tokio::select! {
                ov = &mut ov_task => {
                    let ia = match tokio::time::timeout(grace, &mut ia_task).await {
                        Ok(res) => Some(res),
                        Err(_) => {
                            ia_task.abort();
                            None
                        }
                    };
                    (Some(ov), ia)
                }
                ia = &mut ia_task => {
                    let ov = match tokio::time::timeout(grace, &mut ov_task).await {
                        Ok(res) => Some(res),
                        Err(_) => {
                            ov_task.abort();
                            None
                        }
                    };
                    (ov, Some(ia))
                }
            };

            match ov_done {
                Some(Ok(Ok((found, notes)))) => {
                    ov_answered = true;
                    ov_results = found;
                    ov_notes = notes;
                }
                Some(Ok(Err(e))) => ov_notes.push(format!("Openverse: {e}")),
                Some(Err(e)) => ov_notes.push(format!("Openverse: {e}")),
                None => ov_notes.push(
                    "Openverse: Openverse is slow right now; send the same search again in a minute."
                        .to_string(),
                ),
            }
            match ia_done {
                Some(Ok(Ok(found))) => {
                    if found.is_empty() {
                        ia_notes.push("Internet Archive: nothing for these words.".to_string());
                    }
                    ia_results = found;
                }
                Some(Ok(Err(e))) => ia_notes.push(format!("Internet Archive: {e}")),
                Some(Err(e)) => ia_notes.push(format!("Internet Archive: {e}")),
                None => ia_notes.push(
                    "Internet Archive: Internet Archive is slow right now; send the same search again in a minute."
                        .to_string(),
                ),
            }
        }
    } else if asks("openverse") {
        if web_on {
            match fetch_openverse(sc.svc, &words).await {
                Ok(mut found) => {
                    ov_answered = true;
                    if found.is_empty() {
                        let short: String = words
                            .split(' ')
                            .filter(|w| {
                                !w.eq_ignore_ascii_case("bpm")
                                    && !w.bytes().any(|b| b.is_ascii_digit())
                            })
                            .take(2)
                            .collect::<Vec<_>>()
                            .join(" ");
                        if !short.is_empty()
                            && short != words
                            && let Ok(retry) = fetch_openverse(sc.svc, &short).await
                            && !retry.is_empty()
                        {
                            found = retry;
                            ov_notes.push(format!(
                                "Openverse: nothing for all the words; these are for \"{short}\"."
                            ));
                        }
                    }
                    ov_results = found;
                }
                Err(e) => ov_notes.push(format!("Openverse: {e}")),
            }
        }
    } else if asks("archive") {
        if web_on {
            match fetch_archive(sc.svc, &words).await {
                Ok(found) => {
                    if found.is_empty() {
                        ia_notes.push("Internet Archive: nothing for these words.".to_string());
                    }
                    ia_results = found;
                }
                Err(e) => ia_notes.push(format!("Internet Archive: {e}")),
            }
        }
    } else if asks("youtube") {
        let key = format!("youtube2\n{}", words.to_lowercase());
        if let Some(Value::Array(cached)) = read_cache(&sc.svc.config().data_dir, &key) {
            yt_results = cached;
        } else {
            match search_youtube_raw(sc.svc, &words, 25).await {
                Ok(raw) => {
                    let mut parsed = youtube_candidates(&raw, &words);
                    parsed.truncate(RESULTS_LIMIT);
                    if parsed.is_empty() {
                        yt_notes.push(
                            "YouTube: nothing but mixes, beats and stock uploads for these words; try explore:true (songs by genre)."
                                .to_string(),
                        );
                    } else {
                        write_cache(
                            &sc.svc.config().data_dir,
                            &key,
                            &Value::Array(parsed.clone()),
                        );
                        yt_results = parsed;
                    }
                }
                Err(e) => yt_notes.push(format!("YouTube: {e}")),
            }
        }
    }

    let mut results = Vec::new();
    let mut notes = Vec::new();
    if let Some(mut task) = commons {
        match tokio::time::timeout(COMMONS_WAIT, &mut task).await {
            Ok(Ok((found, said))) => {
                results.extend(found);
                notes.extend(said);
            }
            _ => {
                task.abort();
                notes.push(
                    "Wikimedia Commons is slow right now; send the same search again in a minute."
                        .to_string(),
                );
            }
        }
    }
    if ov_answered {
        results.extend(ov_results);
        notes.extend(ov_notes);
        results.extend(ia_results);
        notes.extend(ia_notes);
    } else {
        results.extend(ia_results);
        notes.extend(ia_notes);
        results.extend(ov_results);
        notes.extend(ov_notes);
    }
    results.extend(yt_results);
    notes.extend(yt_notes);
    if !web_on && (asks("openverse") || asks("archive")) {
        notes.push(SEARCH_OFF.to_string());
    }

    let fresh: Vec<Value> = results
        .iter()
        .filter(|e| sc.find(e["id"].as_str().unwrap_or("")).is_none())
        .cloned()
        .collect();
    let mut lines = vec![format!(
        "{} for \"{words}\":",
        plural(results.len(), "song")
    )];
    for entry in &results {
        lines.push(format!(
            "{} '{}' by {} · {}s{}",
            entry["id"].as_str().unwrap_or(""),
            entry["title"].as_str().unwrap_or(""),
            entry["creator"].as_str().unwrap_or(""),
            fmt_num(entry["seconds"].as_f64().unwrap_or(0.0)),
            license_tag(entry)
        ));
    }
    // No song for all the words: kino's own tracks closest to them, which need no site.
    if (results.is_empty() || notes.iter().any(|note| note == SOME_WORDS))
        && let Some(catalog) = crate::sound_library::load_catalog(sc.svc)
    {
        let (own, _) = crate::library_sounds::find_music(&catalog.music, &words);
        if !own.is_empty() {
            lines.push(
                "kino's own tracks closest to these words (project {action:\"import\", file:\"music:<id>\"}):"
                    .to_string(),
            );
        }
        let own = own.iter().take(3);
        lines.extend(own.map(|track| crate::library_sounds::track_line(track)));
    }
    lines.extend(notes.clone());
    lines.push(if results.is_empty() {
        "Try other mood, genre or tempo words, or a song by name (song:\"<title> by <artist>\")."
            .to_string()
    } else {
        "Measure the likely ones: library {topic:\"soundtrack\", measure:\"<id>\"}.".to_string()
    });
    if results
        .iter()
        .any(|e| e["source"].as_str() == Some("openverse"))
    {
        lines.push(OPENVERSE_NOTE.to_string());
    }
    let data = json!({
        "topic": "soundtrack",
        "results": results.iter().map(strip_internal_fields).collect::<Vec<_>>(),
        "notes": notes,
    });
    let mut resp = ToolResponse::ok(data, lines.join("\n"));
    if !results.is_empty() && treatments_picked(&sc.state) && !has_song_in_project(&sc.doc) {
        resp = resp.with_next(
            "library {\"topic\":\"soundtrack\",\"measure\":\"<id of the likeliest song above>\"}"
                .to_string(),
        );
    }
    let mut next = sc.kept.clone();
    next.extend(fresh);
    sc.save(next, None, resp).await
}

async fn handle_list(sc: &SoundtrackCtx<'_>, had_junk: bool) -> Result<ToolResponse, AgentError> {
    let ranked = sc.rank_all(&sc.kept);
    let mut measured_rows: Vec<Value> = ranked
        .iter()
        .filter(|e| e.get("fit").is_some_and(Value::is_object))
        .cloned()
        .collect();
    measured_rows.sort_by_key(|e| e["fit"]["order"].as_u64().unwrap_or(u64::MAX));

    let rows: Vec<String> = measured_rows
        .iter()
        .map(|entry| {
            let cmp = compare_to_story(&entry["measure"], &sc.story);
            let mut parts = vec![compare_text(entry, &cmp)];
            if let Some(fit_line) = SoundtrackCtx::fit_words(entry) {
                parts.push(fit_line);
            }
            parts.join("\n")
        })
        .collect();

    let taste_more = if sc.taste.liked.is_empty() {
        ""
    } else {
        " (more like them: library {topic:\"soundtrack\", like:\"\"})"
    };
    let taste_line = format!(
        "taste: {}, {} in this video{taste_more}",
        plural(sc.taste.liked.len(), "liked song"),
        plural(sc.taste.rejected.len(), "rejected song")
    );
    let list_move = if treatments_picked(&sc.state) && !has_song_in_project(&sc.doc) {
        song_list_move(&sc.kept, &measured_rows)
    } else {
        None
    };

    let unmeasured: Vec<String> = sc
        .kept
        .iter()
        .filter(|e| !e.get("measure").is_some_and(Value::is_object))
        .map(|entry| {
            let status = if let Some(failed) = entry.get("failed").and_then(Value::as_str) {
                format!(
                    "could not be fetched ({})",
                    failed.chars().take(80).collect::<String>()
                )
            } else if truthy(&entry["queued"]) {
                "measuring".to_string()
            } else {
                "not measured".to_string()
            };
            format!(
                "{} '{}'{} · {status}",
                entry["id"].as_str().unwrap_or(""),
                entry["title"].as_str().unwrap_or(""),
                license_tag(entry)
            )
        })
        .collect();

    let text = if sc.kept.is_empty() {
        "No soundtrack candidates yet: library {topic:\"soundtrack\", song:\"<title> by <artist>\"} (a song the person named), search:\"<mood, genre, tempo words>\", explore:true or like:\"yt:<a song the person likes>\"."
            .to_string()
    } else {
        let mut lines = vec![sc.story_line()];
        if let Some(b) = sc.brief_line() {
            lines.push(b);
        }
        lines.push(taste_line);
        lines.extend(rows);
        lines.extend(unmeasured);
        if let Some(m) = &list_move {
            lines.push(m.line.clone());
        }
        lines.join("\n")
    };

    let ranked_summary: Vec<Value> = measured_rows
        .iter()
        .map(|entry| {
            let mut obj = Map::new();
            obj.insert("id".into(), entry["id"].clone());
            obj.insert("fit".into(), entry["fit"]["fit"].clone());
            if let Some(lane) = entry["fit"].get("lane").filter(|v| !v.is_null()) {
                obj.insert("lane".into(), lane.clone());
            }
            Value::Object(obj)
        })
        .collect();
    let mut data = Map::new();
    data.insert("topic".into(), json!("soundtrack"));
    data.insert("candidates".into(), json!(sc.kept.len()));
    data.insert("measured".into(), json!(measured_rows.len()));
    if let Some(b) = &sc.brief {
        data.insert("brief".into(), b.to_json());
    }
    data.insert("ranked".into(), Value::Array(ranked_summary));

    let mut resp = ToolResponse::ok(Value::Object(data), text);
    if let Some(m) = list_move {
        resp = resp.with_next(m.next);
    }
    if had_junk {
        sc.save(sc.kept.clone(), None, resp).await
    } else {
        Ok(resp)
    }
}

// ---- Unit and agent-path tests ------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ServiceConfig, ToolVerb};
    use kino_schema::create_document;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Mutex as AsyncMutex;

    /// Serialize tests that configure process-global endpoint stubs or inspect global perf counters.
    fn stub_gate() -> &'static AsyncMutex<()> {
        static GATE: OnceLock<AsyncMutex<()>> = OnceLock::new();
        GATE.get_or_init(|| AsyncMutex::new(()))
    }

    struct StubReset;
    impl Drop for StubReset {
        fn drop(&mut self) {
            set_stubs(EndpointStubs::default());
            BLOCKED_UNTIL
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "kino-soundtrack-test-{tag}-{}",
                &uuid::Uuid::new_v4().to_string()[..8]
            ));
            fs::create_dir_all(&path).expect("temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn make_drop_wav(path: &Path, sample_rate: u32, seconds: usize, drop_at: f64) {
        let len = sample_rate as usize * seconds;
        let mut samples = Vec::with_capacity(len);
        for i in 0..len {
            let t = i as f64 / f64::from(sample_rate);
            let mut v = 0.08 * (std::f64::consts::TAU * 600.0 * t).sin();
            let since = t % 0.5; // 120 bpm
            if t >= drop_at && t < (seconds as f64 - 4.0) {
                v += 0.75 * (-since * 12.0).exp() * (std::f64::consts::TAU * 60.0 * t).sin();
            }
            samples.push(v as f32);
        }
        let audio =
            kino_audio::StereoAudio::new(samples.clone(), samples, sample_rate, sample_rate, 2);
        kino_audio::write_wav_file(path, &audio, kino_audio::WavSampleFormat::Pcm16)
            .expect("write wav");
    }

    type StubRoutes = HashMap<String, (u16, String, Vec<u8>)>;

    async fn spawn_http_stub(
        routes: Arc<StubRoutes>,
        seen: Arc<Mutex<Vec<String>>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let routes = routes.clone();
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let req = String::from_utf8_lossy(&buf);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    seen.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(path.clone());
                    let path_only = path.split('?').next().unwrap_or(&path);
                    let matched = routes.get(&path).or_else(|| routes.get(path_only)).cloned();
                    let (status, ct, body) =
                        matched.unwrap_or((404, "text/plain".to_string(), b"not found".to_vec()));
                    let status_text = match status {
                        200 => "200 OK",
                        429 => "429 Too Many Requests",
                        504 => "504 Gateway Timeout",
                        _ => "404 Not Found",
                    };
                    let head = format!(
                        "HTTP/1.1 {status_text}\r\ncontent-type: {ct}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        (base, handle)
    }

    #[test]
    fn songs_that_leave_the_full_list_are_named() {
        let song = |n: usize| json!({ "id": format!("commons:{n}"), "title": format!("Song {n}") });
        let mut before: Vec<Value> = (0..KEPT_CANDIDATES).map(song).collect();
        before[0]["measure"] = json!({ "energy": [1] });
        before[1]["rejected"] = json!(true);
        let found = (100..106).map(song);
        let after: Vec<Value> = before.iter().cloned().chain(found).collect();
        let after = keep_candidates(&after, KEPT_CANDIDATES);
        let line = left_the_list(&before, &after).expect("a line");
        assert!(line.contains("Song 2, Song 3, Song 4 and 2 more"), "{line}");
        assert!(line.contains("measure"), "{line}");
        assert_eq!(left_the_list(&before, &before), None);
    }

    async fn open_project(svc: &AgentService, name: &str, duration: f64) -> String {
        let mut doc = create_document();
        doc.name = name.to_string();
        doc.scenes[0].width = 1280.0;
        doc.scenes[0].height = 720.0;
        doc.scenes[0].duration = duration;
        let created = svc
            .store()
            .create_project(doc, None)
            .await
            .expect("create project");
        svc.current_project()
            .set(Some(created.document.id.clone()))
            .expect("set current project");
        created.document.id
    }

    #[test]
    fn parses_openverse_archive_youtube_and_explore_lanes() {
        let ov = parse_openverse_music(&json!({
            "results": [
                {
                    "id": "1F2E3D4C-0000-4000-8000-000000000001",
                    "title": "Rising Lights",
                    "creator": "Ana Ruiz",
                    "license": "by",
                    "license_version": "4.0",
                    "license_url": "https://creativecommons.org/licenses/by/4.0/",
                    "duration": 132000,
                    "url": "https://cdn.jamendo.com/track/1.mp3",
                    "filetype": "mp32",
                    "source": "jamendo",
                    "foreign_landing_url": "https://www.jamendo.com/track/1"
                },
                {
                    "id": "1F2E3D4C-0000-4000-8000-000000000002",
                    "title": "NC Track",
                    "creator": "Someone",
                    "license": "by-nc",
                    "duration": 120000,
                    "url": "https://cdn.jamendo.com/track/2.mp3",
                    "filetype": "mp3"
                },
                {
                    "id": "1F2E3D4C-0000-4000-8000-000000000003",
                    "title": "Short Blip",
                    "creator": "Someone",
                    "license": "cc0",
                    "duration": 4000,
                    "url": "https://cdn.jamendo.com/track/3.mp3",
                    "filetype": "mp3"
                }
            ]
        }));
        assert_eq!(ov.len(), 1);
        assert_eq!(
            ov[0]["id"],
            "openverse:1f2e3d4c-0000-4000-8000-000000000001"
        );
        assert_eq!(ov[0]["license"], "CC BY 4.0");
        assert_eq!(ov[0]["filetype"], "mp3");
        assert_eq!(ov[0]["seconds"], 132.0);

        let ia_items = parse_archive_search(&json!({
            "response": {
                "docs": [
                    {
                        "identifier": "JOAT022",
                        "title": "The Four Seasons",
                        "creator": "Memphis",
                        "licenseurl": "http://creativecommons.org/licenses/by-sa/3.0/"
                    },
                    {
                        "identifier": "NC_ONLY",
                        "title": "Blocked",
                        "licenseurl": "http://creativecommons.org/licenses/by-nc/3.0/"
                    }
                ]
            }
        }));
        assert_eq!(ia_items.len(), 1);
        let tracks = parse_archive_files(
            &ia_items[0],
            &json!({
                "result": [
                    { "name": "01Spring.mp3", "format": "VBR MP3", "source": "original", "length": "165", "size": "2000000", "track": "1", "title": "Spring I" },
                    { "name": "10Winter.mp3", "format": "VBR MP3", "source": "original", "length": "02:45", "size": "2000000", "track": "10", "title": "Winter I" },
                    { "name": "huge.mp3", "format": "VBR MP3", "source": "original", "length": "165", "size": "20000000" }
                ]
            }),
            "winter build",
        );
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0]["title"], "Winter I");
        assert_eq!(tracks[0]["id"], "archive:JOAT022/10Winter.mp3");
        assert!(archive_query("driving electronic 120 bpm").contains("collection:netlabels"));

        // YouTube junk & NOT_THE_SONG filtering, keeping Original Mix.
        let yt = youtube_candidates(
            &[
                json!({ "id": "yt:aaaaaaaaaaa", "title": "Artist - Track (Original Mix)", "channel": "Artist - Topic", "duration": 200 }),
                json!({ "id": "yt:bbbbbbbbbbb", "title": "Artist - Track [Lyrics]", "channel": "Fan", "duration": 200 }),
                json!({ "id": "yt:ccccccccccc", "title": "Free Type Beat 120 BPM", "channel": "Beats", "duration": 200 }),
                json!({ "id": "yt:ddddddddddd", "title": "Artist - Track (Live at Venue)", "channel": "Live", "duration": 200 }),
            ],
            "artist track",
        );
        assert_eq!(yt.len(), 1);
        assert_eq!(yt[0]["creator"], "Artist");
        assert_eq!(yt[0]["topic"], true);

        // Explore lanes respect brief want and not, plus excluded lanes.
        let brief = SoundtrackBrief {
            want: "upbeat electronic disco club".to_string(),
            not: vec!["cinematic".to_string()],
        };
        let lanes = explore_lanes(Some(&brief), None, &["guitar".to_string()], 5);
        assert_eq!(lanes.len(), 5);
        assert!(!lanes.contains(&"cinematic".to_string()));
        assert!(!lanes.contains(&"guitar".to_string()));
        assert!(lanes[0] == "house" || lanes[0] == "electronic pop");

        // Named song parsing.
        let parsed = named_song("Night Drive by Example Artist").expect("named");
        assert_eq!(parsed.title.as_deref(), Some("Night Drive"));
        assert_eq!(parsed.artist.as_deref(), Some("Example Artist"));
        let linked = named_song("https://youtu.be/sample00001").expect("link");
        assert_eq!(linked.id.as_deref(), Some("yt:sample00001"));
    }

    #[test]
    fn compares_to_story_and_ranks_with_embeddings_taste_and_brief() {
        let curve: Vec<i64> = (0..60)
            .map(|t| {
                if t < 20 {
                    20
                } else if t < 30 {
                    20 + (t - 20) * 3
                } else if t < 45 {
                    90
                } else {
                    20
                }
            })
            .collect();
        let sections = song_sections_from_curve(&curve);
        assert!(sections.iter().any(|s| s["kind"] == "drop"));
        assert!(sections.iter().any(|s| s["kind"] == "build"));
        assert!(sections.iter().any(|s| s["kind"] == "break"));

        let measure = json!({
            "seconds": 60,
            "bpm": 120,
            "energy": curve,
            "sections": [{ "at": 30, "kind": "drop" }, { "at": 45, "kind": "break" }]
        });
        let story = StorySpec {
            length: 20.0,
            beats: vec![
                StoryBeat { from: 0.0, to: 6.0 },
                StoryBeat {
                    from: 6.0,
                    to: 12.0,
                },
                StoryBeat {
                    from: 12.0,
                    to: 20.0,
                },
            ],
        };
        let cmp = compare_to_story(&measure, &story);
        assert_eq!(cmp.payoff, 12.0);
        assert_eq!(cmp.start, 18.0);
        assert_eq!(cmp.drop_at, Some(12.0));
        assert_eq!(cmp.drop_off, Some(0.0));
        assert_eq!(cmp.rise, 67);

        // Embedding ranking: centered cosine taste, lane exclusion after 2 rejects, brief scoring,
        // and MMR diverse top ordering.
        let axis = |n: usize, w: f32| -> Vec<f32> {
            (0..6).map(|i| if i == n { w } else { 0.0 }).collect()
        };
        let sound = |lane: usize, wobble: f32| -> Value {
            let mut v = axis(5, 2.0);
            v[lane] += 1.0;
            v[4] += wobble;
            json!({ "model": "m", "vector": encode_vector(&v) })
        };
        let lanes: Vec<(String, Vec<f32>)> = ["house", "cinematic", "hip-hop", "ambient"]
            .iter()
            .enumerate()
            .map(|(n, id)| (id.to_string(), axis(n, 1.0)))
            .collect();
        let flat_energy: Vec<i64> = vec![50; 30];
        let make_song = |id: &str, lane: usize, wobble: f32| {
            json!({
                "id": id,
                "title": id,
                "source": "youtube",
                "measure": {
                    "seconds": 30,
                    "energy": flat_energy,
                    "sections": [],
                    "embedding": sound(lane, wobble),
                }
            })
        };
        let songs = vec![
            make_song("house1", 0, 0.1),
            make_song("house2", 0, -0.1),
            make_song("film1", 1, 0.1),
            make_song("film2", 1, -0.1),
            make_song("beat1", 2, 0.1),
            make_song("beat2", 2, -0.1),
        ];
        // One yes and two noes to cinematic songs, all said in project "one".
        let ws = TempDir::new("song-taste");
        let file = song_taste_file(&ws.path);
        for (liked, id, lane) in [(true, "liked", 0), (false, "no1", 1), (false, "no2", 1)] {
            let entry = taste_entry(&make_song(id, lane, 0.0));
            taste_file::mark(&file, "one", liked, entry).expect("mark");
        }
        let taste = taste_file::read(&file, "one");
        let short_story = StorySpec {
            length: 10.0,
            beats: Vec::new(),
        };
        let ranked = rank_songs(&songs, &taste, &short_story, &[], Some(&lanes), None, "m");
        let by_id = |id: &str| ranked.iter().find(|r| r["id"] == id).unwrap()["fit"].clone();
        assert_eq!(by_id("house1")["lane"], "house");
        assert_eq!(by_id("film1")["lane"], "cinematic");
        assert!(
            by_id("film1")["why"]
                .as_str()
                .unwrap()
                .starts_with("cinematic, you said no to 2 cinematic songs here")
        );
        assert!(by_id("house1")["fit"].as_i64().unwrap() > by_id("beat1")["fit"].as_i64().unwrap());
        assert!(by_id("beat1")["fit"].as_i64().unwrap() > by_id("film1")["fit"].as_i64().unwrap());
        assert_eq!(by_id("house1")["order"], 1);
        assert!(
            by_id("beat1")["order"].as_u64().unwrap() < by_id("house2")["order"].as_u64().unwrap(),
            "MMR picks another lane before the second house song"
        );
        assert!(by_id("film1")["order"].as_u64().unwrap() >= 5);

        // Another project hears the yes, and cinematic songs are open there.
        let taste = taste_file::read(&file, "two");
        assert_eq!((taste.liked.len(), taste.rejected.len()), (1, 0));
        let ranked = rank_songs(&songs, &taste, &short_story, &[], Some(&lanes), None, "m");
        let film = ranked.iter().find(|r| r["id"] == "film1").unwrap()["fit"].clone();
        assert_eq!(film["excluded"], 0);
        assert!(film["order"].as_u64().unwrap() < 5, "{film}");

        // Brief scoring pushes matching lane up and `not` lane down.
        let bv = BriefVectors {
            want: axis(2, 1.0),
            not: vec![axis(0, 1.0)],
        };
        let brief_ranked = rank_songs(
            &songs,
            &Taste::default(),
            &short_story,
            &[],
            Some(&lanes),
            Some(&bv),
            "m",
        );
        let bfit = |id: &str| brief_ranked.iter().find(|r| r["id"] == id).unwrap()["fit"].clone();
        assert!(bfit("beat1")["fit"].as_i64().unwrap() > bfit("house1")["fit"].as_i64().unwrap());
        assert!(
            bfit("beat1")["why"]
                .as_str()
                .unwrap()
                .contains("matches the brief")
        );
    }

    #[tokio::test]
    async fn soundtrack_agent_path_search_measure_note_choice_and_song_drop_drafting() {
        let _gate = stub_gate().lock().await;
        let _reset = StubReset;
        let ws = TempDir::new("agent-path");
        let wav_path = ws.path.join("rain.wav");
        make_drop_wav(&wav_path, 8_000, 36, 16.0);
        let wav_bytes = fs::read(&wav_path).expect("wav bytes");

        let rain_uuid = "1f2e3d4c-0000-4000-8000-000000000001";
        let rain_id = format!("openverse:{rain_uuid}");
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));

        let mut routes: StubRoutes = HashMap::new();

        // Bind live stub server on a fresh port, serving Openverse + Archive + ListenBrainz + WAV.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind live");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        routes.insert(
            "/v1/audio/".to_string(),
            (
                200,
                "application/json".to_string(),
                json!({
                    "results": [{
                        "id": rain_uuid,
                        "title": "Rain on a roof",
                        "creator": "Ana Ruiz",
                        "license": "cc0",
                        "license_version": "1.0",
                        "license_url": "https://creativecommons.org/publicdomain/zero/1.0/",
                        "duration": 36000,
                        "url": format!("{base}/files/rain.wav"),
                        "filetype": "wav",
                        "source": "jamendo",
                        "foreign_landing_url": "https://www.jamendo.com/track/1"
                    }]
                })
                .to_string()
                .into_bytes(),
            ),
        );
        routes.insert(
            "/files/rain.wav".to_string(),
            (200, "audio/wav".to_string(), wav_bytes.clone()),
        );
        routes.insert(
            "/advancedsearch.php".to_string(),
            (
                200,
                "application/json".to_string(),
                json!({ "response": { "docs": [] } })
                    .to_string()
                    .into_bytes(),
            ),
        );
        routes.insert(
            "/1/lb-radio/tags".to_string(),
            (
                200,
                "application/json".to_string(),
                json!([{
                    "recording_mbid": "11111111-2222-3333-4444-555555555555",
                    "source": "recording",
                    "tag_count": 12
                }])
                .to_string()
                .into_bytes(),
            ),
        );
        routes.insert(
            "/1/metadata/recording/".to_string(),
            (
                200,
                "application/json".to_string(),
                json!({
                    "11111111-2222-3333-4444-555555555555": {
                        "artist": { "name": "Apex" },
                        "recording": { "name": "Never Knew", "length": 200000 }
                    }
                })
                .to_string()
                .into_bytes(),
            ),
        );
        let routes = Arc::new(routes);
        let seen_clone = seen.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let routes = routes.clone();
                let seen = seen_clone.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let req = String::from_utf8_lossy(&buf);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    seen.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(path.clone());
                    let path_only = path.split('?').next().unwrap_or(&path);
                    let (status, ct, body) = routes.get(path_only).cloned().unwrap_or((
                        404,
                        "text/plain".to_string(),
                        b"not found".to_vec(),
                    ));
                    let head = format!(
                        "HTTP/1.1 {} OK\r\ncontent-type: {ct}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        status,
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });

        set_stubs(EndpointStubs {
            openverse: Some(format!("{base}/v1/audio/")),
            archive: Some(base.clone()),
            listenbrainz: Some(format!("{base}/1")),
            grace_ms: Some(150),
            song_wait_ms: Some(50),
        });

        // Stub yt-dlp returning deterministic JSON lines for search/song/explore and a distinct track for mix (--playlist-end).
        let ytdlp_results = ws.path.join("yt-results.jsonl");
        fs::write(
            &ytdlp_results,
            concat!(
                "{\"id\":\"r60ok-Za8cg\",\"title\":\"Never Knew\",\"channel\":\"Apex - Topic\",\"duration\":200}\n",
                "{\"id\":\"abc12345678\",\"title\":\"Never Knew (Live)\",\"channel\":\"Bootleg\",\"duration\":210}\n",
                "{\"id\":\"def12345678\",\"title\":\"Night Drive\",\"channel\":\"Example Artist - Topic\",\"duration\":195}\n"
            ),
        )
        .expect("yt results");
        let ytdlp_mix = ws.path.join("yt-mix.jsonl");
        fs::write(
            &ytdlp_mix,
            concat!(
                "{\"id\":\"def12345678\",\"title\":\"Night Drive\",\"channel\":\"Example Artist - Topic\",\"duration\":195}\n",
                "{\"id\":\"mix99999999\",\"title\":\"Midnight Pulse\",\"channel\":\"Pulse - Topic\",\"duration\":205}\n",
                "{\"id\":\"abc12345678\",\"title\":\"Midnight Pulse (Live)\",\"channel\":\"Bootleg\",\"duration\":210}\n"
            ),
        )
        .expect("yt mix");
        let ytdlp_stub = ws.path.join("yt-dlp");
        fs::write(
            &ytdlp_stub,
            format!(
                "#!/bin/sh\ncase \"$*\" in\n  *ext=m4a*) while [ \"$1\" != -o ]; do shift; done; cp '{}' \"$(dirname \"$2\")/song.wav\" ;;\n  *--playlist-end*) cat '{}' ;;\n  *) cat '{}' ;;\nesac\n",
                wav_path.display(),
                ytdlp_mix.display(),
                ytdlp_results.display()
            ),
        )
        .expect("write stub");
        fs::set_permissions(&ytdlp_stub, fs::Permissions::from_mode(0o755)).expect("chmod");

        let mut cfg = ServiceConfig::new(&ws.path);
        cfg.no_outside = true;
        cfg.ytdlp = Some(ytdlp_stub);
        let svc = AgentService::open(cfg).expect("open service");

        // Bare library {topic:"soundtrack"} with no open project falls back to static music listing.
        let no_proj = svc
            .call(
                ToolVerb::Library,
                json!({ "topic": "soundtrack" }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("bare soundtrack");
        assert!(no_proj.ok);
        assert_eq!(no_proj.data["topic"], "music");

        // Static library {topic:"music"} always returns built-in music + lanes.
        let static_music = svc
            .call(
                ToolVerb::Library,
                json!({ "topic": "music" }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("music");
        assert!(static_music.ok);
        assert_eq!(static_music.data["topic"], "music");
        assert_eq!(static_music.data["lanes"].as_array().unwrap().len(), 10);

        let pid = open_project(&svc, "Soundtrack Test", 20.0).await;
        let agent = CallerContext::for_channel("test");
        let person = CallerContext::for_channel("desktop");

        // With the switch off the answer names it once, and what works without it.
        let off = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "search": "hard drums 170 bpm" }),
                agent.clone(),
            )
            .await
            .expect("search with the switch off");
        assert_eq!(off.text.matches("are off:").count(), 1, "{}", off.text);
        for said in [
            "Find music and clips online",
            "Wikimedia Commons",
            "topic:\"music\"",
        ] {
            assert!(off.text.contains(said), "{}", off.text);
        }
        // What Commons is asked for: the sound words, and the tempo by its styles.
        assert_eq!(
            sound_words("a CC-licensed song with hard drums around 170 BPM"),
            ("hard drums".to_string(), Some(170.0))
        );
        assert_eq!(song_key("commons:42").as_deref(), Some("cm-42"));

        // Enable the Settings switch.
        let mut settings = svc.dashboard_state().settings();
        settings.sounds.search = true;
        svc.dashboard_state()
            .replace_settings(settings)
            .await
            .expect("enable search");

        // Save story intents for comparison.
        svc.call(
            ToolVerb::Notes,
            json!({
                "project": pid,
                "action": "intents",
                "beats": [
                    { "from": 0, "to": 10, "intent": "quiet build before the reveal" },
                    { "from": 10, "to": 20, "intent": "the payoff hits hard" }
                ]
            }),
            agent.clone(),
        )
        .await
        .expect("intents");

        // 1. Save soundtrack brief and verify state write budget (<= 2).
        let before = svc.agent_state().counters().snapshot();
        let brief_res = svc
            .call(
                ToolVerb::Library,
                json!({
                    "project": pid,
                    "topic": "soundtrack",
                    "brief": {
                        "want": "upbeat, playful, modern electronic",
                        "not": ["cinematic", "vocals"]
                    }
                }),
                agent.clone(),
            )
            .await
            .expect("brief");
        let delta = svc.agent_state().counters().snapshot().delta(&before);
        assert!(brief_res.ok, "{}", brief_res.text);
        assert!(
            delta.state_writes <= 2,
            "brief wrote state {} times",
            delta.state_writes
        );
        assert!(brief_res.text.contains("brief saved: want \"upbeat, playful, modern electronic\", not \"cinematic\", \"vocals\""));

        // 2. Search Openverse + Archive (default CC sources, never YouTube), then verify cache hit.
        let before = svc.agent_state().counters().snapshot();
        let found = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "search": "rain electronic 120 bpm" }),
                agent.clone(),
            )
            .await
            .expect("search");
        let delta = svc.agent_state().counters().snapshot().delta(&before);
        assert!(found.ok, "{}", found.text);
        assert!(delta.state_writes <= 2);
        assert!(found.text.contains(&format!(
            "{rain_id} 'Rain on a roof' by Ana Ruiz · 36s · CC0 1.0"
        )));
        assert!(found.text.contains(OPENVERSE_NOTE));

        let ov_hits_before = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.starts_with("/v1/audio/"))
            .count();
        let cached_search = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "search": "rain electronic 120 bpm", "source": "openverse" }),
                agent.clone(),
            )
            .await
            .expect("cached search");
        assert!(cached_search.ok);
        let ov_hits_after = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.starts_with("/v1/audio/"))
            .count();
        assert_eq!(
            ov_hits_before, ov_hits_after,
            "second identical search must hit 24h disk cache"
        );

        // Explicit source:"youtube" uses stubbed yt-dlp and filters live/junk uploads.
        let yt_search = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "search": "night drive synth", "source": "youtube" }),
                agent.clone(),
            )
            .await
            .expect("yt search");
        assert!(yt_search.ok, "{}", yt_search.text);
        assert!(
            yt_search
                .text
                .contains("yt:def12345678 'Night Drive' by Example Artist")
        );
        assert!(
            !yt_search.text.contains("(Live)"),
            "live upload filtered out"
        );

        // 3. Measure the candidate against the story intents.
        let measured = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "measure": rain_id }),
                agent.clone(),
            )
            .await
            .expect("measure");
        assert!(measured.ok, "{}", measured.text);
        assert!(
            measured
                .text
                .contains("story: 2 beats from notes intents · 20s")
        );
        assert!(measured.text.contains(" LUFS; ") && measured.text.contains("s ("));
        assert!(measured.text.contains("energy by beat:"));
        assert!(measured.text.contains("  fit "));
        assert!(measured.data["compare"]["dropAt"].as_f64().is_some());

        // 4. Agent notes verdict; person marks "use" (agent is refused for "use"/"no").
        let noted = svc
            .call(
                ToolVerb::Library,
                json!({
                    "project": pid,
                    "topic": "soundtrack",
                    "note": {
                        "id": rain_id,
                        "verdict": "pick",
                        "why": "drop lands right on the beat 2 payoff and rises cleanly"
                    }
                }),
                agent.clone(),
            )
            .await
            .expect("note");
        assert!(noted.ok, "{}", noted.text);
        assert!(noted.text.contains("pick saved"));

        let agent_use = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "name": format!("use {rain_id}") }),
                agent.clone(),
            )
            .await;
        assert!(agent_use.is_err(), "agent must not mark use");

        let before = svc.agent_state().counters().snapshot();
        let person_use = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "name": format!("use {rain_id}") }),
                person.clone(),
            )
            .await
            .expect("person use");
        let delta = svc.agent_state().counters().snapshot().delta(&before);
        assert!(person_use.ok, "{}", person_use.text);
        assert!(
            delta.state_writes <= 2,
            "choice must coalesce inbox + candidates into <= 2 writes, got {}",
            delta.state_writes
        );
        assert!(person_use.text.contains("Marked Rain on a roof to use"));

        // 5. Plain list drains inbox, shows brief, taste, and ranked fit with <= 1 state write!
        let before = svc.agent_state().counters().snapshot();
        let listed = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack" }),
                agent.clone(),
            )
            .await
            .expect("list");
        let delta = svc.agent_state().counters().snapshot().delta(&before);
        assert!(listed.ok, "{}", listed.text);
        assert!(
            delta.state_writes <= 1,
            "plain list wrote {}",
            delta.state_writes
        );
        assert!(listed.text.contains("you picked openverse:"));
        assert!(
            listed
                .text
                .contains("brief: want \"upbeat, playful, modern electronic\"")
        );
        assert!(
            listed
                .text
                .contains("taste: 1 liked song, 0 rejected songs in this video")
        );
        assert!(listed.text.contains("  fit "));

        // 6. Named song via stubbed yt-dlp: picked & named, feeds order::song_title & status!
        let named = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "song": "Night Drive by Example Artist" }),
                agent.clone(),
            )
            .await
            .expect("named song");
        assert!(named.ok, "{}", named.text);
        assert!(named.text.contains("found yt:def12345678 'Night Drive' by Example Artist · 195s for \"Night Drive by Example Artist\": picked"));

        // Verify persisted candidate feeds order::song_title directly!
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(
            crate::order::song_title(&state),
            "Night Drive by Example Artist"
        );

        // 7. The call the answer names imports the whole song with its credit and measures its
        //    beat; song_facts and the song-drop payoff read the found song from it.
        assert_eq!(
            named.next.as_deref(),
            Some("project {\"action\":\"import\",\"file\":\"yt:def12345678\"}")
        );
        let import = json!({ "project": pid, "action": "import", "file": "yt:def12345678" });
        let imported = svc
            .call(ToolVerb::Project, import.clone(), agent.clone())
            .await
            .expect("import song");
        assert!(
            imported.ok
                && imported.text.contains("\n120 BPM")
                && imported
                    .text
                    .contains("credit kept with the file: \"Night Drive\" by Example Artist"),
            "{}",
            imported.text
        );
        let record = &imported.data["media"];
        assert_eq!(record["credit"]["id"], "yt:def12345678");

        // The whole song's map, by the file's name, with no layer that plays it.
        let look =
            json!({ "project": pid, "mode": "motion", "ref": "sound", "layer": "Night Drive" });
        let mapped = (svc.call(ToolVerb::Look, look, agent.clone()).await).expect("song map");
        for part in [
            "tempo 120",
            "4 beats a bar",
            "drops at: 16.",
            "loudest hits at",
        ] {
            assert!(mapped.text.contains(part), "{part}: {}", mapped.text);
        }

        let again = svc.call(ToolVerb::Project, import, agent.clone()).await;
        assert_eq!(again.expect("again").data["media"]["id"], record["id"]);

        let facts = crate::audio_measure::song_facts(&svc, &pid, &state)
            .expect("song_facts reads candidate persisted by soundtrack_finder");
        let drop = facts
            .sections
            .iter()
            .find(|s| s.kind == "drop")
            .expect("drop section");
        assert!(
            (drop.at - 16.0).abs() < 0.8,
            "expected drop near 16 s, got {:?}",
            drop
        );

        // Verify reference_searches from order.rs picks up the named song title too, AND verify
        // real `status` call drafts the spine's payoff onto the measured song's drop!
        let waived = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [{ "op": "waive_check", "code": "reference", "target": "*", "reason": "test" }]
                }),
                agent.clone(),
            )
            .await
            .expect("waive ref");
        assert!(waived.ok, "{}", waived.text);

        let entry_t = |idea: &str, who: &str, p: f64| {
            json!({
                "idea": idea,
                "who": who,
                "tension": "will it land?",
                "turn": "the lights snap on",
                "move": "whip-pan",
                "ending": "final logo",
                "type": format!("{who} serif"),
                "p": p,
                "source": "clip.mp4"
            })
        };
        let five = json!([
            entry_t("a", "Kai", 0.2),
            entry_t("b", "the city", 0.4),
            entry_t("c", "a runner", 0.9),
            entry_t("d", "night drive", 0.1),
            entry_t("e", "neon", 0.3)
        ]);
        let brief_saved = svc
            .call(
                ToolVerb::Notes,
                json!({
                    "project": pid,
                    "action": "brief",
                    "no_playback": "just start",
                    "fields": {
                        "ask": "Make a trailer for \"Kino\" on youtube with bright electronic music from recorded clips.",
                        "about": { "text": "Kino", "by": "you", "quote": "Kino" },
                        "message": { "text": "Make a trailer for \"Kino\".", "by": "you", "quote": "Make a trailer for \"Kino\"" },
                        "plays_on": { "text": "youtube", "by": "you", "quote": "on youtube" },
                        "look_sound": { "text": "bright electronic", "by": "you", "quote": "bright electronic music" },
                        "made_from": { "text": "recorded clips", "by": "you", "quote": "from recorded clips" },
                        "never": { "text": "no cheesy stock transitions", "by": "guessed" }
                    }
                }),
                agent.clone(),
            )
            .await
            .expect("save brief");
        assert!(brief_saved.ok, "{}", brief_saved.text);
        let t_saved = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "brief", "fields": { "treatments": five } }),
                agent.clone(),
            )
            .await
            .expect("save treatments");
        assert!(t_saved.ok, "{}", t_saved.text);
        let t_picked = svc
            .call(
                ToolVerb::Notes,
                json!({
                    "project": pid,
                    "action": "brief",
                    "log": [{ "q": crate::treatments::PICK_QUESTION, "a": "your call" }],
                    "fields": { "treatments": { "pick": "A", "why": "fits the song" } }
                }),
                agent.clone(),
            )
            .await
            .expect("pick treatment");
        assert!(t_picked.ok, "{}", t_picked.text);

        let briefed_state = svc.agent_state().read(&pid).await.expect("brief state");
        let searches = crate::order::reference_searches(
            &briefed_state,
            &crate::order::song_title(&briefed_state),
        )
        .expect("searches");
        assert!(
            searches.search.contains("Night Drive"),
            "reference search should include named song: {:?}",
            searches
        );

        // The ideas come before the plan; once a sheet was drawn, the signature and spine are next.
        svc.agent_state()
            .update(&pid, |state| {
                state
                    .extra
                    .insert("ideas".into(), json!({ "variants": [] }));
            })
            .await
            .expect("ideas drawn");
        let st = svc
            .call(ToolVerb::Status, json!({ "project": pid }), agent.clone())
            .await
            .expect("status");
        assert!(st.ok, "{}", st.text);
        assert!(
            st.text.contains("save the signature and spine"),
            "expected signature/spine step: {}",
            st.text
        );
        // Without a song, a 20 s video's default payoff starts at 70% = 14 s.
        // With the 120 BPM song whose drop is at 16 s (4-bar drop section -> 8 s after drop),
        // song_payoff shifts the drafted payoff away from 14 s onto the song's drop alignment!
        let next_call = st.next.as_deref().unwrap_or("");
        assert!(
            next_call.contains("\"role\":\"payoff\""),
            "status next should contain drafted payoff beat: {next_call}"
        );
        assert!(
            !next_call.contains("\"role\":\"payoff\",\"from\":14,"),
            "payoff should be shifted from default 14s onto song drop: {next_call}"
        );

        // 8. Like (YouTube mix), person "no" verdict -> song-taste.json, and Explore.
        let liked = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "like": "yt:def12345678" }),
                agent.clone(),
            )
            .await
            .expect("like");
        assert!(liked.ok, "{}", liked.text);
        assert!(
            liked
                .text
                .contains("yt:mix99999999 'Midnight Pulse' by Pulse")
        );
        assert!(!liked.text.contains("Live"), "live upload filtered out");

        let person_no = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "name": "no yt:mix99999999" }),
                person.clone(),
            )
            .await
            .expect("person no");
        assert!(person_no.ok, "{}", person_no.text);
        assert!(person_no.text.contains("No to Midnight Pulse"));
        assert!(person_no.text.contains("in this video"));
        let taste_saved = taste_file::read(&song_taste_file(&ws.path), &pid);
        assert_eq!(taste_saved.liked.len(), 1);
        assert_eq!(taste_saved.rejected.len(), 1);
        assert_eq!(taste_saved.rejected[0]["id"], "yt:mix99999999");

        // The no stays in that video: a mix leaves the song out here and finds it for another.
        let other = open_project(&svc, "Another video", 20.0).await;
        for (project, found) in [(&pid, false), (&other, true)] {
            let mix = svc
                .call(
                    ToolVerb::Library,
                    json!({ "project": project, "topic": "soundtrack", "like": "yt:def12345678" }),
                    agent.clone(),
                )
                .await
                .expect("like again");
            let mut lines = mix.text.lines().filter(|line| !line.starts_with("[inbox]"));
            assert_eq!(
                lines.any(|line| line.contains("Midnight Pulse")),
                found,
                "{}",
                mix.text
            );
        }

        let explored = svc
            .call(
                ToolVerb::Library,
                json!({
                    "project": pid,
                    "topic": "soundtrack",
                    "explore": { "lanes": 4, "per": 2, "want": "energetic house disco", "not": ["cinematic"] }
                }),
                agent.clone(),
            )
            .await
            .expect("explore");
        assert!(explored.ok, "{}", explored.text);
        assert!(explored.text.contains("explored "));
        assert!(!explored.text.contains("cinematic"));

        // 9. Verify song_list_move state transitions directly.
        let m_open = song_list_move(&[json!({ "id": "a" })], &[]).expect("measure move");
        assert!(m_open.next.contains("\"measure\""));
        let m_wait =
            song_list_move(&[json!({ "id": "a", "queued": true })], &[]).expect("wait move");
        assert_eq!(m_wait.next, "library {\"topic\":\"soundtrack\"}");
        let m_best = song_list_move(
            &[json!({ "id": "b", "title": "Best", "measure": {} })],
            &[json!({ "id": "b", "title": "Best", "fit": { "fit": 88, "excluded": 0 } })],
        )
        .expect("import move");
        assert!(m_best.next.contains("\"action\":\"import\""));
        let m_fail = song_list_move(&[json!({ "id": "c", "failed": "offline" })], &[])
            .expect("fallback move");
        assert_eq!(m_fail.next, "library {\"topic\":\"music\"}");

        server.abort();
    }

    #[tokio::test]
    async fn stub_http_handles_openverse_failure_falling_back_to_archive() {
        let _gate = stub_gate().lock().await;
        let _reset = StubReset;
        let ws = TempDir::new("archive-fallback");
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));

        let mut routes = HashMap::new();
        routes.insert(
            "/v1/audio/".to_string(),
            (504, "text/plain".to_string(), b"timeout".to_vec()),
        );
        routes.insert(
            "/advancedsearch.php".to_string(),
            (
                200,
                "application/json".to_string(),
                json!({
                    "response": {
                        "docs": [{
                            "identifier": "JOAT022",
                            "title": "The Four Seasons",
                            "creator": "Memphis",
                            "licenseurl": "https://creativecommons.org/licenses/by/4.0/"
                        }]
                    }
                })
                .to_string()
                .into_bytes(),
            ),
        );
        routes.insert(
            "/metadata/JOAT022/files".to_string(),
            (
                200,
                "application/json".to_string(),
                json!({
                    "result": [{
                        "name": "01Spring.mp3",
                        "format": "VBR MP3",
                        "source": "original",
                        "length": "165",
                        "size": "1500000",
                        "track": "1",
                        "title": "Spring I"
                    }]
                })
                .to_string()
                .into_bytes(),
            ),
        );
        let (base, server) = spawn_http_stub(Arc::new(routes), seen).await;
        set_stubs(EndpointStubs {
            openverse: Some(format!("{base}/v1/audio/")),
            archive: Some(base.clone()),
            listenbrainz: None,
            grace_ms: Some(100),
            song_wait_ms: Some(50),
        });

        let mut cfg = ServiceConfig::new(&ws.path);
        cfg.no_outside = true;
        let svc = AgentService::open(cfg).expect("open");
        let mut settings = svc.dashboard_state().settings();
        settings.sounds.search = true;
        svc.dashboard_state()
            .replace_settings(settings)
            .await
            .expect("enable");
        let pid = open_project(&svc, "Fallback", 15.0).await;
        let res = svc
            .call(
                ToolVerb::Library,
                json!({ "project": pid, "topic": "soundtrack", "search": "spring ambient" }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("search");
        assert!(res.ok, "{}", res.text);
        assert!(
            res.text
                .contains("archive:JOAT022/01Spring.mp3 'Spring I' by Memphis · 165s · CC BY 4.0")
        );
        assert!(res.text.contains("Openverse: Openverse answered 504."));

        server.abort();
    }

    #[tokio::test]
    async fn download_refuses_disallowed_302_redirect_before_connecting_and_caps_chunked_stream() {
        let _gate = stub_gate().lock().await;
        let _reset = StubReset;
        let ws = TempDir::new("redirect-and-chunked");

        // Disallowed target server (not registered in STUBS): must receive ZERO requests.
        let bad_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind bad");
        let bad_addr = bad_listener.local_addr().expect("bad addr");
        let bad_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bad_hits_clone = bad_hits.clone();
        let bad_server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = bad_listener.accept().await else {
                    return;
                };
                bad_hits_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok")
                    .await;
            }
        });

        // Allowed stub server: serves a 302 redirecting to bad_addr, plus a chunked stream with no Content-Length.
        let good_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind good");
        let good_base = format!("http://{}", good_listener.local_addr().expect("good addr"));
        let redirect_target = format!("http://{bad_addr}/secret.mp3");
        let good_server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = good_listener.accept().await else {
                    return;
                };
                let target = redirect_target.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 512];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let req = String::from_utf8_lossy(&buf);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("");
                    if path == "/redirect.mp3" {
                        let reply = format!(
                            "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = socket.write_all(reply.as_bytes()).await;
                    } else if path == "/chunked.mp3" {
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: audio/mpeg\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                        // Stream 4 chunks of 64 bytes each (256 bytes total, no Content-Length).
                        let payload = vec![b'x'; 64];
                        for _ in 0..4 {
                            let _ = socket.write_all(b"40\r\n").await;
                            let _ = socket.write_all(&payload).await;
                            let _ = socket.write_all(b"\r\n").await;
                        }
                        let _ = socket.write_all(b"0\r\n\r\n").await;
                    }
                });
            }
        });

        set_stubs(EndpointStubs {
            openverse: Some(format!("{good_base}/v1/audio/")),
            archive: None,
            listenbrainz: None,
            grace_ms: Some(100),
            song_wait_ms: Some(50),
        });

        let mut cfg = ServiceConfig::new(&ws.path);
        cfg.no_outside = true;
        let svc = AgentService::open(cfg).expect("open");
        let mut settings = svc.dashboard_state().settings();
        settings.sounds.search = true;
        svc.dashboard_state()
            .replace_settings(settings)
            .await
            .expect("enable");

        // 1. 302 redirect to disallowed host must be refused BEFORE connecting to bad_server.
        let cand = json!({
            "id": "openverse:1f2e3d4c-0000-4000-8000-000000000099",
            "source": "openverse",
            "url": format!("{good_base}/redirect.mp3"),
            "filetype": "mp3"
        });
        let err = download_candidate(&svc, &cand, &ws.path, false)
            .await
            .expect_err("disallowed redirect must be refused");
        assert!(
            err.contains("which kino does not download from"),
            "unexpected redirect error: {err}"
        );
        assert_eq!(
            bad_hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "disallowed redirect target must never be contacted"
        );

        // 2. Chunked stream without Content-Length must abort as soon as cumulative bytes exceed limit.
        let resp = http_get_with(
            &svc,
            &format!("{good_base}/chunked.mp3"),
            10,
            "openverse",
            true,
        )
        .await
        .expect("chunked response");
        assert!(
            resp.content_length().is_none(),
            "chunked has no content-length"
        );
        let cap_err = read_bounded_body(resp, 100, "openverse:test")
            .await
            .expect_err("oversized chunked stream must fail");
        assert!(
            cap_err.contains("is over"),
            "unexpected cap error: {cap_err}"
        );

        let resp_ok = http_get_with(
            &svc,
            &format!("{good_base}/chunked.mp3"),
            10,
            "openverse",
            true,
        )
        .await
        .expect("chunked ok response");
        let body = read_bounded_body(resp_ok, 256, "openverse:test")
            .await
            .expect("exact limit passes");
        assert_eq!(body.len(), 256);

        good_server.abort();
        bad_server.abort();
    }
}
