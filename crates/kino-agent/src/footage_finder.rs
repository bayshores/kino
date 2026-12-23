//! YouTube footage finder: `library {topic:"footage", search, source:"youtube"}` lists candidate
//! videos
//! (kept in the project's agent state as `footage.candidates`, each with its F code), and
//! `library {topic:"footage", scan:"F1"}` downloads the stretches worth looking at in 360p,
//! finds their shots, measures them and saves the ranked scan (`footage_scans::keep_scan`), which
//! the cue and variety lines read back; its answer's next imports the best clean shots
//! (`project import file:"F1"`, footage_take.rs). `note` keeps a verdict on a video, and the
//! topic with no search lists the project's found videos.
//!
//! The scan runs in the background, one at a time (YouTube downloads share `ref_fetch::job_lock`;
//! yt-dlp runs at low priority); the call waits up to 50 s for it and a repeated call joins it. A
//! finished scan's answer stays 10 minutes, so the repeat collects it. A long video is measured a
//! minute at a time and each minute kept (`WorkFolder`), so a call that must end sooner answers
//! with the shots so far and the repeat goes on from there. With `want` and kino's image model
//! (film_words.rs) the shots that show it go first; without it they rank on motion, faces, and
//! clean frames.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{Value, json};

use crate::local_models::NotYet;
use crate::ref_fetch::{BOT_CHECK, NO_JS_RUNTIME, NO_YTDLP};
use crate::{AgentError, AgentService, CallerContext, ToolResponse};

/// How many results one YouTube search asks for (`ytsearch20`).
const FOOTAGE_SEARCH_COUNT: usize = 20;
/// How many candidates an answer lists by default.
const FOOTAGE_SHOWN: usize = 10;
/// Longer than this (s) is a stream recording or a compilation, not footage to scan.
const FOOTAGE_MAX_SECONDS: f64 = 3.0 * 3600.0;
/// Shorter than this (s) holds no usable shot.
const FOOTAGE_MIN_SECONDS: f64 = 5.0;
/// Candidates a project keeps (oldest first go, never a scanned, noted or imported one).
const FOOTAGE_KEPT: usize = 24;
/// How long a scan call waits before it answers with the scan's progress.
const FOOTAGE_WAIT: Duration = Duration::from_secs(50);
/// How long a finished scan's answer stays for the repeated call.
pub(crate) const RESULT_KEEP: Duration = Duration::from_secs(10 * 60);
/// Shots a scan answer lists.
const SHOTS_SHOWN: usize = 12;
const TITLE_SHOWN: usize = 70;
/// The most characters of `said` kept (`SAID_SHOWN`).
const SAID_SHOWN: usize = 120;

/// A video this long or shorter is scanned whole; a longer one by its best stretches, this long
/// in all.
const WHOLE_SECONDS: f64 = 8.0 * 60.0;
const SCAN_BUDGET_SECONDS: f64 = 8.0 * 60.0;
/// The longest video whole:true scans.
const WHOLE_MAX_SECONDS: f64 = 30.0 * 60.0;
const PEAK_PAD_SECONDS: f64 = 15.0;
const EVEN_COUNT: usize = 6;
const EVEN_SECONDS: f64 = 60.0;
/// The analysis copy's picture height: a scan never decodes a large picture.
const SCAN_HEIGHT: u32 = 360;
const MIN_WINDOW_SECONDS: f64 = 5.0;
const PROBE_SECONDS: u64 = 60;
const DOWNLOAD_LEAST_SECONDS: f64 = 600.0;
/// How long a scan waits for the image model to arrive before it ranks without it.
const MODEL_WAIT: Duration = Duration::from_secs(300);
/// How long a scan works inside one `kino` command, which ends with its answer: under the 2
/// minutes agents give a command.
const COMMAND_SECONDS: u64 = 80;
/// Seconds of video measured at a time, each kept.
const PIECE_SECONDS: f64 = 60.0;
/// How often a running scan saves the shots it has.
const SAVE_EVERY: Duration = Duration::from_secs(20);
/// Unfinished scans whose downloads and measures are kept (at most about 100 MB each).
const WORK_FOLDERS_MOST: usize = 3;

const STILL_SPEED: f64 = 0.02;
const CAMERA_SHARE: f64 = 0.5;
const SHORT_SECONDS: f64 = 0.4;
const DARK_LUMA: f64 = 0.12;
const TEXT_SHARE: f64 = 0.5;
const SUBTITLE_SHARE: f64 = 0.15;
const SAME_RANGE: f64 = 0.5;
const TOUCH_SECONDS: f64 = 0.1;
/// What one standard deviation nearer to the asked words adds to a shot's score.
const MATCH_WEIGHT: f64 = 10.0;
const TAG_ONLY: [&str; 2] = ["logo", "dark"];

pub(crate) const REUSED_LINE: &str = "already on this computer: reused";
pub(crate) const OFFLINE: &str = "YouTube could not be reached (kino is offline), so kino searches and downloads no footage. The person's own clips, or Commons: library {topic:\"footage\", search, source:\"commons\"}.";
pub(crate) const BOT_CHECK_ANSWER: &str = "YouTube asked for a bot check, so kino pauses YouTube downloads for 15 minutes (no cookies are ever sent). Use the person's own clips, or Commons: library {topic:\"footage\", search, source:\"commons\"}.";

const COMMON: [&str; 21] = [
    "the", "and", "for", "with", "from", "fight", "scene", "scenes", "clip", "clips", "episode",
    "official", "full", "anime", "movie", "trailer", "opening", "ending", "edit", "edits", "raw",
];

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("footage finder pattern")
}

static EDIT_WORD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bedit(?:s|ed)?\b"));
static EDIT_KIND: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(?:amv|mmv|gmv)\b"));
static EDIT_FOR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(?:for|to) $"));
static REACTION: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\breact(?:s|ion|ions|ing)?\b"));
static REVIEW: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\breviews?\b|\bexplained\b|\btier ?list\b"));
static MEMBERS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bmembers?[- ]only\b"));
static UPSCALED: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\b(?:4k|8k|2160p|upscal\w*|ai[- ]?enhanced)\b"));
static REWORD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(?:clips? for edits?|4k|raw|hd)\b"));
static AI_MADE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?iu)(?:^|[^\p{L}\p{N}])(?:#?ai[\s_-]?(?:generated|art|video|videos|animation|film|movie|music|song|voice|cinematic|short|trailer)s?|#ai|(?:made|created|generated|animated) (?:with|by|using|in) (?:an )?ai|(?:openai )?sora ?2|#sora|kling(?: ai| ?[0-9])|#kling|runway ?(?:ml|gen|ai)|midjourney|stable diffusion|veo ?[23]|#veo|hailuo|pika ?labs|luma (?:ai|dream machine)|pixverse|invideo|heygen|hedra|synthesia|suno(?: ai|\.com)|#suno|udio(?: ai|\.com)|elevenlabs)(?:$|[^\p{L}\p{N}])",
    )
});
static HASHTAG: LazyLock<Regex> = LazyLock::new(|| re(r"#[^\s#]+"));
static SEO_TITLE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\bbest\b.*\b(?:videos?|ads?|animations?|explainers?|promos?)\b"));
static TUTORIAL: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(?:tutorials?|how to (?:make|create|animate|edit|design|do)|step[ -]by[ -]step|for beginners|course|lesson)\b",
    )
});
static TEMPLATE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(?:templates?|mogrt|envato|videohive|motion ?array|motion ?elements|placeit|renderforest|(?:after effects|premiere pro|final cut|davinci resolve|capcut|canva) (?:project|preset|pack)|free download|download (?:link|free))\b",
    )
});
static STOCK: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(?:stock (?:footage|video|animation)s?|shutterstock|pond5|storyblocks|adobe stock|istock|royalty[ -]free|no copyright)\b",
    )
});
static YOUTUBE_LINK: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^https://(?:www\.|m\.)?(?:youtube\.com/(?:watch\?v=|shorts/)|youtu\.be/)([A-Za-z0-9_-]{11})",
    )
});

// ---- small words --------------------------------------------------------------------------

pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn short(text: &str, most: usize) -> String {
    if text.chars().count() > most {
        let cut: String = text.chars().take(most.saturating_sub(1)).collect();
        format!("{cut}\u{2026}")
    } else {
        text.to_string()
    }
}

pub(crate) fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

fn round1(value: f64) -> f64 {
    round_to(value, 1)
}

fn round3(value: f64) -> f64 {
    round_to(value, 3)
}

/// "0:39", "3:12", "1:02:05" (`clock`).
fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0).round() as u64;
    let (hours, minutes, rest) = (whole / 3600, (whole % 3600) / 60, whole % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{rest:02}")
    } else {
        format!("{minutes}:{rest:02}")
    }
}

/// "3:17.2": a time in a video to a tenth of a second (`stamp`).
pub(crate) fn stamp(seconds: f64) -> String {
    let tenths = (seconds.max(0.0) * 10.0).round() as u64;
    let minutes = tenths / 600;
    let rest = (tenths - minutes * 600) as f64 / 10.0;
    format!("{minutes}:{}{rest:.1}", if rest < 10.0 { "0" } else { "" })
}

/// `clockOf`: a stamp without its tenth.
pub(crate) fn clock_of(seconds: f64) -> String {
    let full = stamp(seconds);
    match full.rsplit_once('.') {
        Some((head, _)) => head.to_string(),
        None => full,
    }
}

/// A call as the agent types it (`callText`): the tool, then its input as JSON in this order.
pub(crate) fn call_text(tool: &str, fields: &[(&str, Value)]) -> String {
    let body: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("{}:{}", json!(key), value))
        .collect();
    format!("{tool} {{{}}}", body.join(","))
}

pub(crate) fn scan_call(code: &str) -> String {
    call_text(
        "library",
        &[("topic", json!("footage")), ("scan", json!(code))],
    )
}

pub(crate) fn search_call() -> String {
    call_text(
        "library",
        &[
            ("topic", json!("footage")),
            ("search", json!("<series or subject> <scene words>")),
            ("want", json!("<what the shots show>")),
        ],
    )
}

fn list_call() -> String {
    call_text("library", &[("topic", json!("footage"))])
}

pub(crate) fn refuse(code: &str, message: impl Into<String>, next: Option<String>) -> ToolResponse {
    let answer = ToolResponse::error(code, message);
    match next {
        Some(next) => answer.with_next(next),
        None => answer,
    }
}

pub(crate) fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite())
}

// ---- the search --------------------------------------------------------------

/// The EDIT test: amv, mmv or gmv, or "edit", "edits", "edited" not right after "for " or "to ".
fn is_edit_title(title: &str) -> bool {
    EDIT_KIND.is_match(title)
        || EDIT_WORD
            .find_iter(title)
            .any(|found| !EDIT_FOR.is_match(&title[..found.start()]))
}

/// Why a search entry is left out (`dropReason`), or None.
fn drop_reason(entry: &Value) -> Option<&'static str> {
    let live = entry.get("live_status").and_then(Value::as_str);
    if matches!(live, Some("is_live" | "is_upcoming" | "post_live")) {
        return Some("live");
    }
    let availability = entry.get("availability").and_then(Value::as_str);
    if matches!(
        availability,
        Some("subscriber_only" | "premium_only" | "needs_auth")
    ) {
        return Some("members only");
    }
    let title = text_of(entry.get("title"));
    if MEMBERS.is_match(&title) {
        return Some("members only");
    }
    if is_edit_title(&title) {
        return Some("edits");
    }
    if REACTION.is_match(&title) {
        return Some("reactions");
    }
    if REVIEW.is_match(&title) {
        return Some("reviews");
    }
    let seconds = number(entry.get("duration"));
    if seconds.is_some_and(|s| s > FOOTAGE_MAX_SECONDS) {
        return Some("over 3 h");
    }
    if seconds.is_some_and(|s| s > 0.0 && s < FOOTAGE_MIN_SECONDS) {
        return Some("under 5 s");
    }
    None
}

/// inspire's doubts about a result (`doubtOf`, title only, as a footage candidate has no
/// description), plus "upscaled?" (`footageDoubt`).
fn footage_doubt(title: &str, views: Option<f64>, verified: bool, seconds: Option<f64>) -> String {
    let mut doubts: Vec<&str> = Vec::new();
    if AI_MADE.is_match(title) {
        doubts.push("ai title");
    }
    if HASHTAG.find_iter(title).count() >= 4 {
        doubts.push("hashtags");
    }
    if SEO_TITLE.is_match(title) || title.split('|').count() >= 4 {
        doubts.push("seo title");
    }
    if TUTORIAL.is_match(title) {
        doubts.push("tutorial");
    }
    if TEMPLATE.is_match(title) {
        doubts.push("template");
    } else if STOCK.is_match(title) {
        doubts.push("stock");
    }
    if views.is_some_and(|v| v < 1000.0) && !verified {
        doubts.push("few views");
    }
    if seconds.is_some_and(|s| s < 6.0) {
        doubts.push("very short");
    }
    if UPSCALED.is_match(title) {
        doubts.push("upscaled?");
    }
    doubts.join(", ")
}

pub(crate) fn is_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// One yt-dlp entry as a candidate (`parseSearchLines`, then `toCandidate`), or None when it is
/// no playable video with a length.
fn to_candidate(entry: &Value, given: bool) -> Option<Value> {
    let video_id = text_of(entry.get("id"));
    if !is_video_id(&video_id) {
        return None;
    }
    let live = entry.get("live_status").and_then(Value::as_str);
    if matches!(live, Some("is_live" | "is_upcoming" | "post_live")) {
        return None;
    }
    let duration = number(entry.get("duration")).filter(|d| *d > 0.0)?;
    if let Some(url) = entry.get("url").and_then(Value::as_str)
        && !(url.starts_with("https://www.youtube.com/")
            || url.starts_with("https://youtube.com/")
            || url.starts_with("https://m.youtube.com/")
            || url.starts_with("https://youtu.be/"))
    {
        return None;
    }
    let title: String = text_of(entry.get("title")).chars().take(200).collect();
    let channel: String = text_of(entry.get("channel").or_else(|| entry.get("uploader")))
        .chars()
        .take(100)
        .collect();
    let views = number(entry.get("view_count")).map(|v| v.max(0.0).round());
    let verified = entry.get("channel_is_verified") == Some(&Value::Bool(true));
    let followers = number(entry.get("channel_follower_count")).map(f64::round);
    let seconds = duration.round();
    let mut candidate = json!({
        "id": format!("clip:yt-{video_id}"),
        "source": "youtube",
        "videoId": video_id,
        "title": title,
        "creator": channel,
        "seconds": seconds,
        "page": format!("https://www.youtube.com/watch?v={video_id}"),
        "license": "unknown",
    });
    if verified {
        candidate["verified"] = json!(true);
    }
    if let Some(followers) = followers {
        candidate["followers"] = json!(followers);
    }
    if let Some(views) = views {
        candidate["views"] = json!(views);
    }
    if given {
        candidate["given"] = json!(true);
    }
    let doubt = footage_doubt(&title, views, verified, Some(seconds));
    if !doubt.is_empty() {
        candidate["doubt"] = json!(doubt);
    }
    Some(candidate)
}

/// Left-out counts by reason, in the order the reasons first came up.
#[derive(Default)]
struct Dropped(Vec<(String, u64)>);

impl Dropped {
    fn add(&mut self, reason: &str, count: u64) {
        match self.0.iter_mut().find(|(r, _)| r == reason) {
            Some((_, n)) => *n += count,
            None => self.0.push((reason.to_string(), count)),
        }
    }

    fn merge(&mut self, other: Dropped) {
        for (reason, count) in other.0 {
            self.add(&reason, count);
        }
    }

    fn data(&self) -> Value {
        Value::Object(self.0.iter().map(|(r, n)| (r.clone(), json!(n))).collect())
    }
}

/// `parseFootageLines`: candidates in YouTube's order and the dropped counts by reason.
fn parse_footage_lines(printed: &str) -> (Vec<Value>, Dropped) {
    let mut candidates = Vec::new();
    let mut dropped = Dropped::default();
    let mut seen = std::collections::HashSet::new();
    for line in printed.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let id = text_of(entry.get("id"));
        if !entry.is_object() || seen.contains(&id) {
            continue;
        }
        if let Some(reason) = drop_reason(&entry) {
            seen.insert(id);
            dropped.add(reason, 1);
            continue;
        }
        if let Some(candidate) = to_candidate(&entry, false) {
            seen.insert(id);
            candidates.push(candidate);
        }
    }
    (candidates, dropped)
}

fn compact(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// `uploaderMatches`: the channel's name holds a telling word of the search.
fn uploader_matches(channel: &str, words: &str) -> bool {
    let name = compact(channel);
    if name.chars().count() < 3 {
        return false;
    }
    words
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.chars().count() >= 4 && !COMMON.contains(&word) && name.contains(word))
}

/// `rankFootage`: the person's link, verified channels, bigger channels, channels named like the
/// search, then YouTube's order.
fn rank_footage(candidates: Vec<Value>, words: &str) -> Vec<Value> {
    let size = |c: &Value| {
        number(c.get("followers"))
            .filter(|f| *f > 0.0)
            .map_or(-1, |f| f.log10().floor() as i64)
    };
    let flag = |c: &Value, key: &str| c.get(key) == Some(&Value::Bool(true));
    let mut placed: Vec<(usize, bool, Value)> = candidates
        .into_iter()
        .enumerate()
        .map(|(place, c)| {
            let matched = uploader_matches(&text_of(c.get("creator")), words);
            (place, matched, c)
        })
        .collect();
    placed.sort_by(|a, b| {
        flag(&b.2, "given")
            .cmp(&flag(&a.2, "given"))
            .then(flag(&b.2, "verified").cmp(&flag(&a.2, "verified")))
            .then(size(&b.2).cmp(&size(&a.2)))
            .then(b.1.cmp(&a.1))
            .then(a.0.cmp(&b.0))
    });
    placed.into_iter().map(|(_, _, c)| c).collect()
}

/// `rewordQuery`: the search without "4k", "raw", "clips for edits" and "hd", or None.
fn reword_query(words: &str) -> Option<String> {
    let fewer = one_line(&REWORD.replace_all(words, " "));
    (!fewer.is_empty() && fewer.to_lowercase() != words.trim().to_lowercase()).then_some(fewer)
}

struct Found {
    words: String,
    tried: Option<String>,
    candidates: Vec<Value>,
    dropped: Dropped,
}

pub(crate) fn ytdlp_args(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// `searchFootage`: a pasted YouTube link is the person's pick, looked up and ranked first; the
/// words are searched (once more without "4k" and the like when nothing is left). Blocking.
fn search_footage(command: &Path, query: &str, count: usize) -> Result<Found, String> {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    let links: Vec<&str> = tokens
        .iter()
        .copied()
        .filter(|t| YOUTUBE_LINK.is_match(t))
        .collect();
    let words: String = tokens
        .iter()
        .copied()
        .filter(|t| !links.contains(t))
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    if words.is_empty() && links.is_empty() {
        return Err(
            "A footage search needs words, such as <series> fight, or a YouTube link.".into(),
        );
    }
    let wanted = count.clamp(1, FOOTAGE_SEARCH_COUNT);
    let mut given: Vec<Value> = Vec::new();
    let mut dropped = Dropped::default();
    for link in &links {
        let Some(video_id) = YOUTUBE_LINK
            .captures(link)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
        else {
            continue;
        };
        if given.iter().any(|c| text_of(c.get("videoId")) == video_id) {
            continue;
        }
        let url = format!("https://www.youtube.com/watch?v={video_id}");
        let looked = crate::ref_fetch::run_ytdlp(
            command,
            &ytdlp_args(&[
                "--no-playlist",
                "--skip-download",
                "--dump-json",
                "--ignore-no-formats-error",
                &url,
            ]),
            Duration::from_secs(PROBE_SECONDS),
        );
        let found = match looked {
            Err(why) if why == BOT_CHECK || why == NO_YTDLP => return Err(why),
            Err(why) => Err(why),
            Ok(printed) => {
                let last = printed.trim().lines().last().unwrap_or("").to_string();
                match serde_json::from_str::<Value>(&last) {
                    Ok(mut entry) => {
                        if let Some(entry) = entry.as_object_mut() {
                            entry.remove("url");
                        }
                        to_candidate(&entry, true)
                            .filter(|c| text_of(c.get("videoId")) == video_id)
                            .ok_or_else(|| "has no length yet".to_string())
                    }
                    Err(_) => Err(format!("yt-dlp did not describe yt:{video_id}.")),
                }
            }
        };
        match found {
            Ok(candidate) => given.push(candidate),
            Err(why) => {
                let reason = if why.contains("has no length yet") {
                    "live"
                } else if let Some(rest) =
                    why.strip_prefix("yt-dlp cannot play this video from here (")
                {
                    rest.trim_end_matches(").").trim_end_matches(')')
                } else {
                    "unavailable"
                };
                dropped.add(&format!("yours: {reason}"), 1);
            }
        }
    }
    let ask = |text: &str| -> Result<(Vec<Value>, Dropped), String> {
        let printed = crate::ref_fetch::run_ytdlp(
            command,
            &ytdlp_args(&[
                "--flat-playlist",
                "--dump-json",
                &format!("ytsearch{FOOTAGE_SEARCH_COUNT}:{text}"),
            ]),
            Duration::from_secs(PROBE_SECONDS),
        )?;
        Ok(parse_footage_lines(&printed))
    };
    let (mut candidates, more) = if words.is_empty() {
        (Vec::new(), Dropped::default())
    } else {
        ask(&words)?
    };
    dropped.merge(more);
    let mut tried = None;
    if candidates.is_empty()
        && !words.is_empty()
        && let Some(reworded) = reword_query(&words)
    {
        let (again, more) = ask(&reworded)?;
        candidates = again;
        dropped.merge(more);
        tried = Some(reworded);
    }
    let own = given.len();
    let others: Vec<Value> = candidates
        .into_iter()
        .filter(|c| !given.iter().any(|g| g.get("videoId") == c.get("videoId")))
        .collect();
    let all: Vec<Value> = given.into_iter().chain(others).collect();
    let mut ranked = rank_footage(all, &words);
    ranked.truncate(wanted.max(own));
    Ok(Found {
        words: if words.is_empty() {
            links.join(" ")
        } else {
            words
        },
        tried,
        candidates: ranked,
        dropped,
    })
}

/// `candidateLine`: `F1 <channel> (verified) · 23:40 · "<title>" · doubt: upscaled?`.
fn candidate_line(candidate: &Value, code: &str) -> String {
    let creator = text_of(candidate.get("creator"));
    let flag = |key: &str| candidate.get(key) == Some(&Value::Bool(true));
    let who = format!(
        "{}{}",
        if creator.is_empty() {
            "unknown channel".to_string()
        } else {
            creator
        },
        if flag("given") {
            " (yours)"
        } else if flag("verified") {
            " (verified)"
        } else {
            ""
        }
    );
    let title = short(&one_line(&text_of(candidate.get("title"))), TITLE_SHOWN);
    let mut parts = vec![
        format!("{code} {who}"),
        clock(number(candidate.get("seconds")).unwrap_or(0.0)),
        format!("\"{title}\""),
    ];
    let license = text_of(candidate.get("license"));
    if !license.is_empty() && license != "unknown" {
        parts.push(license);
    }
    let doubt = text_of(candidate.get("doubt"));
    if !doubt.is_empty() {
        parts.push(format!("doubt: {doubt}"));
    }
    parts.join(" · ")
}

/// `candidateLabel`: the candidate's line, then whether it is imported or scanned, and its note.
fn candidate_label(candidate: &Value, reused: &[String]) -> String {
    let code = text_of(candidate.get("code"));
    let mut parts = vec![candidate_line(candidate, &code)];
    let mut status = Vec::new();
    if candidate.get("imported").is_some_and(|v| !v.is_null()) {
        status.push("imported".to_string());
    } else if let Some(scan) = candidate.get("scan").filter(|v| v.is_object()) {
        let logo = text_of(scan.get("logo"));
        status.push(format!(
            "scanned, {} shots{}",
            number(scan.get("shots")).unwrap_or(0.0),
            if logo.is_empty() {
                String::new()
            } else {
                format!(", {}", burned_into(&logo))
            }
        ));
    }
    if reused.contains(&text_of(candidate.get("id"))) {
        status.push(REUSED_LINE.to_string());
    }
    if !status.is_empty() {
        parts.push(status.join(" · "));
    }
    if let Some(note) = candidate.get("note").filter(|v| v.is_object()) {
        parts.push(format!(
            "{}: {}",
            text_of(note.get("verdict")),
            short(&text_of(note.get("why")), 60)
        ));
    }
    parts.join(" · ")
}

/// `droppedLine`: `Dropped 6: 3 edits, 2 reactions, 1 live.`, or "".
fn dropped_line(dropped: &Dropped) -> String {
    let mut entries: Vec<(&String, &u64)> = dropped
        .0
        .iter()
        .map(|(r, n)| (r, n))
        .filter(|(_, n)| **n > 0)
        .collect();
    if entries.is_empty() {
        return String::new();
    }
    entries.sort_by(|a, b| b.1.cmp(a.1));
    let total: u64 = entries.iter().map(|(_, n)| **n).sum();
    let parts: Vec<String> = entries.iter().map(|(r, n)| format!("{n} {r}")).collect();
    format!("Dropped {total}: {}.", parts.join(", "))
}

/// `scannedLine`: when fewer than half of the listed are scanned (and one is), the next to scan.
fn scanned_line(listed: &[Value]) -> String {
    let scanned = listed.iter().filter(|c| is_scanned(c)).count();
    if scanned == 0 || scanned * 2 >= listed.len() {
        return String::new();
    }
    listed
        .iter()
        .find(|c| {
            !is_scanned(c)
                && c.get("imported").is_none_or(Value::is_null)
                && c.pointer("/note/verdict").and_then(Value::as_str) != Some("no")
        })
        .map(|next| {
            format!(
                "Found {}, scanned {scanned}: scan the next with {}.",
                listed.len(),
                scan_call(&text_of(next.get("code")))
            )
        })
        .unwrap_or_default()
}

pub(crate) fn is_scanned(candidate: &Value) -> bool {
    candidate.get("scan").is_some_and(Value::is_object)
}

// ---- the project's footage state --------------------------------------------

fn empty_footage() -> Value {
    json!({ "want": "", "next": 1, "order": [], "candidates": [] })
}

pub(crate) fn footage_of(state: &kino_store::AgentState) -> Value {
    let mut footage = state
        .extra
        .get("footage")
        .filter(|f| f.is_object())
        .cloned()
        .unwrap_or_else(empty_footage);
    for key in ["order", "candidates"] {
        if !footage[key].is_array() {
            footage[key] = json!([]);
        }
    }
    footage
}

pub(crate) fn candidates_of(footage: &Value) -> &[Value] {
    footage["candidates"].as_array().map_or(&[], Vec::as_slice)
}

pub(crate) fn order_of(footage: &Value) -> Vec<String> {
    footage["order"]
        .as_array()
        .map(|o| o.iter().map(|c| text_of(Some(c))).collect())
        .unwrap_or_default()
}

fn kept_entry(candidate: &Value) -> bool {
    ["scan", "note", "imported"]
        .iter()
        .any(|key| candidate.get(*key).is_some_and(|v| !v.is_null()))
}

/// `addCandidates`: each found video gets its code (one it had keeps it), the list keeps 24 (the
/// oldest unkept go first), and `order` becomes these videos' codes.
pub(crate) fn add_candidates(footage: &mut Value, found: &[Value]) {
    if footage["next"].as_u64().is_none() {
        footage["next"] = json!(1);
    }
    let mut order = Vec::new();
    for candidate in found {
        let id = text_of(candidate.get("id"));
        let list = footage["candidates"].as_array_mut().expect("candidates");
        if let Some(old) = list.iter_mut().find(|e| text_of(e.get("id")) == id) {
            let code = text_of(old.get("code"));
            if let (Some(old), Some(new)) = (old.as_object_mut(), candidate.as_object()) {
                for (key, value) in new {
                    old.insert(key.clone(), value.clone());
                }
                old.insert("code".into(), json!(code));
            }
            order.push(code);
            continue;
        }
        let next = footage["next"].as_u64().unwrap_or(1);
        let code = format!("F{next}");
        footage["next"] = json!(next + 1);
        let mut entry = candidate.clone();
        entry["code"] = json!(code);
        footage["candidates"]
            .as_array_mut()
            .expect("candidates")
            .push(entry);
        order.push(code);
    }
    let list = footage["candidates"].as_array_mut().expect("candidates");
    while list.len() > FOOTAGE_KEPT {
        let Some(index) = list
            .iter()
            .position(|e| !kept_entry(e) && !order.contains(&text_of(e.get("code"))))
        else {
            break;
        };
        list.remove(index);
    }
    let codes: Vec<String> = list.iter().map(|e| text_of(e.get("code"))).collect();
    order.retain(|code| codes.contains(code));
    footage["order"] = json!(order);
}

pub(crate) enum Ref {
    Top,
    Code(String),
    Id(String),
}

/// `parseRef`: "top", an F code (F3 or F3.12), or a YouTube id (yt:<11>, clip:yt-<11>, a link).
pub(crate) fn parse_ref(text: &str) -> Option<Ref> {
    let text = one_line(text);
    if text.is_empty() || text.eq_ignore_ascii_case("top") {
        return Some(Ref::Top);
    }
    let lower = text.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix('f') {
        let digits = rest.split_once('.').map_or(rest, |(head, tail)| {
            if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
                head
            } else {
                "x"
            }
        });
        if (1..=3).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
            return Some(Ref::Code(format!("F{}", digits.parse::<u64>().ok()?)));
        }
    }
    let id = text
        .strip_prefix("yt:")
        .or_else(|| text.strip_prefix("clip:yt-"))
        .filter(|id| is_video_id(id))
        .map(str::to_string)
        .or_else(|| {
            YOUTUBE_LINK
                .captures(&text)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string())
        });
    id.map(|id| Ref::Id(format!("clip:yt-{id}")))
}

fn listed_in_order(footage: &Value) -> Vec<Value> {
    let list = candidates_of(footage);
    order_of(footage)
        .iter()
        .filter_map(|code| {
            list.iter()
                .find(|e| text_of(e.get("code")) == *code)
                .cloned()
        })
        .collect()
}

/// `findCandidate`: by code or id; top is the best of the last search not scanned yet.
fn find_candidate(footage: &Value, asked: &Ref) -> Option<Value> {
    let list = candidates_of(footage);
    match asked {
        Ref::Code(code) => list
            .iter()
            .find(|e| text_of(e.get("code")) == *code)
            .cloned(),
        Ref::Id(id) => list.iter().find(|e| text_of(e.get("id")) == *id).cloned(),
        Ref::Top => {
            let ordered = listed_in_order(footage);
            ordered
                .iter()
                .find(|e| !is_scanned(e))
                .or_else(|| ordered.first())
                .cloned()
        }
    }
}

/// `nextCandidate`: the one after `code` in the last search that is not scanned yet.
fn next_candidate(footage: &Value, code: &str) -> Option<Value> {
    listed_in_order(footage)
        .into_iter()
        .find(|e| text_of(e.get("code")) != code && !is_scanned(e))
}

fn logo_last(candidates: Vec<Value>) -> Vec<Value> {
    let mut list = candidates;
    list.sort_by_key(|c| c.pointer("/scan/logo").is_some_and(|l| !l.is_null()));
    list
}

pub(crate) fn scan_summary(id: &str, scan: &Value) -> Value {
    let mut summary = json!({
        "id": id,
        "shots": scan["shots"].as_array().map_or(0, Vec::len),
        "at": scan.get("scannedAt").cloned().unwrap_or(Value::Null),
    });
    let marks = scan["marks"].as_array().map_or(&[][..], Vec::as_slice);
    if !marks.is_empty() {
        summary["logo"] = json!(mark_places(marks));
    }
    summary
}

/// `markPlaces`: where a scan's marks sit ("top-left and bottom-right"), or "".
pub(crate) fn mark_places(marks: &[Value]) -> String {
    let mut places: Vec<String> = Vec::new();
    for mark in marks {
        let place = text_of(mark.get("where"));
        if !places.contains(&place) {
            places.push(place);
        }
    }
    places.join(" and ")
}

/// `burnedInto`: "a mark is burned into this clip's top-left".
pub(crate) fn burned_into(places: &str) -> String {
    format!("a mark is burned into this clip's {places}")
}

/// `marksLine`: the scan's marks, said once, and the two ways out.
fn marks_line(marks: &[Value]) -> String {
    if marks.is_empty() {
        return String::new();
    }
    let every = marks
        .iter()
        .all(|m| number(m.get("share")).is_some_and(|s| s >= 0.8));
    format!(
        "Note: {} (on {}). Pick a clean clip (marked ones list last), or crop it out; the import answer gives the numbers.",
        burned_into(&mark_places(marks)),
        if every { "every shot" } else { "most shots" }
    )
}

/// One downloaded stretch of a scan: where it starts in the video, its shots (in its own seconds)
/// and its measured samples.
type Stretch = (f64, Vec<(f64, f64)>, Vec<Value>);

/// The grid `scanMarks` counts text on: cells of 1/24 of the frame.
const MARK_CELLS: usize = 24;
/// A cell seen in this share of the read shots (3 at least) is marked (`MARK_SHARE`).
const MARK_SHARE: f64 = 0.4;
/// A mark is at most this wide and high (`MARK_MOST`).
const MARK_MOST: [f64; 2] = [0.375, 0.25];
/// Where burned-in subtitles sit (x, y, w, h): no mark reaches into it (`SUBTITLE_BAND`).
const SUBTITLE_BAND: [f64; 4] = [0.25, 0.65, 0.5, 0.35];

/// `markLike`: a group box that is logo-sized, near an edge and clear of the subtitle band.
fn mark_like([x, y, w, h]: [f64; 4]) -> bool {
    use kino_blocks::footage_plan::burned_text::MARK_EDGE;
    let slack = 1.0 / MARK_CELLS as f64;
    if w > MARK_MOST[0] + 1e-9 || h > MARK_MOST[1] + 1e-9 {
        return false;
    }
    let near_edge = x + w <= MARK_EDGE + slack
        || x >= 1.0 - MARK_EDGE - slack
        || y + h <= MARK_EDGE + slack
        || y >= 1.0 - MARK_EDGE - slack;
    let [bx, by, bw, bh] = SUBTITLE_BAND;
    let in_band = x < bx + bw && x + w > bx && y < by + bh && y + h > by;
    near_edge && !in_band
}

/// `scanMarks`: the marks of a whole scan, text that stays in one place across shots. One entry a
/// shot: the boxes of every text line read in it, or `None` when its text was not read. Only
/// logo-sized lines count; a grid cell such a line touched in 40% of the read shots (3 at least)
/// is marked, and touching marked cells make one mark. Answers `[{where, box, share}]`, the most
/// shared first.
pub(crate) fn scan_marks(shot_lines: &[Option<Vec<[f64; 4]>>]) -> Vec<Value> {
    use kino_blocks::footage_plan::burned_text::MARK_LINE_MOST;
    let read: Vec<&Vec<[f64; 4]>> = shot_lines.iter().flatten().collect();
    let cells = MARK_CELLS * MARK_CELLS;
    let mut seen = vec![0usize; cells];
    let cell_of =
        |value: f64| ((value * MARK_CELLS as f64).floor().max(0.0) as usize).min(MARK_CELLS - 1);
    for lines in &read {
        let mut touched = std::collections::BTreeSet::new();
        for b in lines.iter() {
            if b[2] > MARK_LINE_MOST[0] || b[3] > MARK_LINE_MOST[1] {
                continue;
            }
            for row in cell_of(b[1])..=cell_of(b[1] + b[3]) {
                for col in cell_of(b[0])..=cell_of(b[0] + b[2]) {
                    touched.insert(row * MARK_CELLS + col);
                }
            }
        }
        for cell in touched {
            seen[cell] += 1;
        }
    }
    let need = (MARK_SHARE * read.len() as f64).max(3.0);
    let on: Vec<bool> = seen.iter().map(|count| *count as f64 >= need).collect();
    let mut done = vec![false; cells];
    let mut marks: Vec<Value> = Vec::new();
    for start in 0..cells {
        if !on[start] || done[start] {
            continue;
        }
        let mut stack = vec![start];
        let mut group = Vec::new();
        done[start] = true;
        while let Some(cell) = stack.pop() {
            group.push(cell);
            let (row, col) = ((cell / MARK_CELLS) as i64, (cell % MARK_CELLS) as i64);
            for dr in -1..=1 {
                for dc in -1..=1 {
                    let (r, c) = (row + dr, col + dc);
                    if r < 0 || c < 0 || r >= MARK_CELLS as i64 || c >= MARK_CELLS as i64 {
                        continue;
                    }
                    let next = r as usize * MARK_CELLS + c as usize;
                    if on[next] && !done[next] {
                        done[next] = true;
                        stack.push(next);
                    }
                }
            }
        }
        let rows: Vec<usize> = group.iter().map(|c| c / MARK_CELLS).collect();
        let cols: Vec<usize> = group.iter().map(|c| c % MARK_CELLS).collect();
        let (top, bottom) = (
            rows.iter().min().copied().unwrap_or(0),
            rows.iter().max().copied().unwrap_or(0),
        );
        let (left, right) = (
            cols.iter().min().copied().unwrap_or(0),
            cols.iter().max().copied().unwrap_or(0),
        );
        let n = MARK_CELLS as f64;
        let b = [
            left as f64 / n,
            top as f64 / n,
            (right - left + 1) as f64 / n,
            (bottom - top + 1) as f64 / n,
        ];
        if !mark_like(b) {
            continue;
        }
        let most = group.iter().map(|c| seen[*c]).max().unwrap_or(0);
        marks.push(json!({
            "where": place_name(&b),
            "box": b.map(round3),
            "share": round3(most as f64 / read.len() as f64),
        }));
    }
    marks.sort_by(|a, b| {
        number(b.get("share"))
            .unwrap_or(0.0)
            .total_cmp(&number(a.get("share")).unwrap_or(0.0))
    });
    marks
}

/// `centerIn`: the middle of `inner` lies inside `outer`, with 0.03 of slack.
fn center_in(inner: [f64; 4], outer: [f64; 4]) -> bool {
    let cx = inner[0] + inner[2] / 2.0;
    let cy = inner[1] + inner[3] / 2.0;
    cx >= outer[0] - 0.03
        && cx <= outer[0] + outer[2] + 0.03
        && cy >= outer[1] - 0.03
        && cy <= outer[1] + outer[3] + 0.03
}

// ---- the call -----------------------------------------------------------------------------

/// True when `library {topic:"footage"}` is the footage finder's (a YouTube search, a scan, a
/// note, want, or the list), not the Commons search.
pub(crate) fn handles(input: &Value) -> bool {
    let has = |key: &str| input.get(key).is_some_and(|v| !v.is_null());
    let source = input.get("source").and_then(Value::as_str);
    source.is_some_and(|s| s != "commons")
        || has("scan")
        || has("note")
        || !(has("search") || has("query"))
}

/// `library {topic:"footage",...}` for the footage finder.
pub(crate) async fn handle(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = crate::look::resolve_project_id(svc, input, caller)?;
    let has = |key: &str| input.get(key).is_some_and(|v| !v.is_null());
    if has("note") {
        return note(svc, &project_id, input).await;
    }
    if has("scan") {
        return scan(svc, &project_id, input).await;
    }
    if has("search") || has("query") {
        return search(svc, &project_id, input).await;
    }
    if has("want") || has("said") {
        let want = has("want").then(|| short(&one_line(&text_of(input.get("want"))), 160));
        let said = has("said").then(|| short(&one_line(&text_of(input.get("said"))), SAID_SHOWN));
        let mut data = json!({});
        let mut lines = Vec::new();
        if let Some(want) = &want {
            data["want"] = json!(want);
            lines.push(format!("want saved: \"{want}\". Scans rank shots by it."));
        }
        if let Some(said) = &said {
            data["said"] = json!(said);
            lines.push(format!(
                "said saved: \"{said}\". Scans put shots that say it first."
            ));
        }
        svc.agent_state()
            .update(&project_id, |state| {
                let mut footage = footage_of(state);
                if let Some(want) = &want {
                    footage["want"] = json!(want);
                }
                if let Some(said) = &said {
                    footage["said"] = json!(said);
                }
                state.extra.insert("footage".into(), footage);
            })
            .await?;
        return Ok(ToolResponse::ok(data, lines.join("\n")).with_next(scan_call("top")));
    }
    list(svc, &project_id).await
}

async fn search(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let words = one_line(&text_of(input.get("search").or_else(|| input.get("query"))));
    let want = input
        .get("want")
        .filter(|v| !v.is_null())
        .map(|w| short(&one_line(&text_of(Some(w))), 160));
    if words.is_empty() {
        return Ok(refuse(
            "bad_input",
            "search needs words: the series or subject and the scene, such as \"<series> fight\".",
            Some(search_call()),
        ));
    }
    let source = input
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("youtube");
    if source != "youtube" {
        return Ok(refuse(
            "bad_input",
            "source is \"commons\" (default) or \"youtube\".",
            Some(search_call()),
        ));
    }
    if crate::inspire::is_offline(svc) {
        return Ok(refuse("offline", OFFLINE, None));
    }
    let count =
        number(input.get("count")).map_or(FOOTAGE_SHOWN, |c| (c.round().max(0.0) as usize).max(1));
    let command = crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref());
    let asked = words.clone();
    // The same search within 24 h answers from today's search and asks YouTube nothing.
    let key = format!(
        "youtube\n{}\n\n{}",
        input
            .get("count")
            .filter(|c| !c.is_null())
            .map(|c| text_of(Some(c)))
            .unwrap_or_default(),
        words.to_lowercase()
    );
    let cache = search_cache_file(&svc.config().data_dir, &key);
    let kept = read_search(&cache);
    let cached = kept.is_some();
    let found = match kept {
        Some(found) => Ok(found),
        None => tokio::task::spawn_blocking(move || {
            let found = search_footage(&command, &asked, count);
            // An empty answer is never kept: YouTube once answered nothing for a moment.
            if let Ok(found) = &found
                && !found.candidates.is_empty()
            {
                keep_search(&cache, found);
            }
            found
        })
        .await
        .map_err(|e| AgentError::Internal(e.to_string()))?,
    };
    let found = match found {
        Ok(found) => found,
        Err(why) if why == BOT_CHECK => {
            crate::ref_fetch::note_bot_check();
            return Ok(refuse("bot_check", BOT_CHECK_ANSWER, None));
        }
        Err(why) => return Ok(refuse("failed", short(&one_line(&why), 240), None)),
    };
    // Videos whose scan is already on this computer list as scanned: their scan answers at once.
    let data_dir = svc.config().data_dir.clone();
    let on_computer: HashMap<String, Value> = found
        .candidates
        .iter()
        .filter_map(|c| {
            let id = text_of(c.get("id"));
            let scan_id = crate::footage_scans::scan_id_of(&id).to_string();
            let have = crate::footage_scans::read_scan(&data_dir, &scan_id)?;
            (have.get("version").and_then(Value::as_u64)
                == Some(crate::footage_scans::SCAN_VERSION)
                && have["shots"].is_array())
            .then(|| (id, scan_summary(&scan_id, &have)))
        })
        .collect();
    let reused: Vec<String> = on_computer.keys().cloned().collect();
    let candidates = found.candidates.clone();
    let want_saved = want.clone();
    let after = svc
        .agent_state()
        .update(project_id, move |state| {
            let mut footage = footage_of(state);
            if !candidates.is_empty() {
                add_candidates(&mut footage, &candidates);
            }
            if let Some(list) = footage["candidates"].as_array_mut() {
                for entry in list {
                    if !is_scanned(entry)
                        && let Some(scan) = on_computer.get(&text_of(entry.get("id")))
                    {
                        entry["scan"] = scan.clone();
                    }
                }
            }
            if let Some(want) = want_saved {
                footage["want"] = json!(want);
            }
            if !candidates.is_empty() || footage != footage_of(state) {
                state.extra.insert("footage".into(), footage.clone());
            }
            footage
        })
        .await?;
    let dropped = found.dropped.data();
    if found.candidates.is_empty() {
        let nothing = format!(
            "Nothing for \"{}\"{}. Try the English title, a character name, or source:\"commons\".",
            found.words,
            found
                .tried
                .as_ref()
                .map(|t| format!(" (also tried \"{t}\")"))
                .unwrap_or_default()
        );
        let text = [nothing, dropped_line(&found.dropped)]
            .into_iter()
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        return Ok(
            ToolResponse::ok(json!({ "candidates": [], "dropped": dropped }), text)
                .with_next(search_call()),
        );
    }
    let listed = logo_last(listed_in_order(&after));
    let want_now = text_of(after.get("want"));
    let mut lines = vec![format!(
        "Found {} for \"{}\"{}{}:",
        listed.len(),
        found.tried.as_deref().unwrap_or(&found.words),
        if cached { " (from today's search)" } else { "" },
        if want_now.is_empty() {
            String::new()
        } else {
            format!("; want: \"{want_now}\"")
        }
    )];
    lines.extend(listed.iter().map(|c| candidate_label(c, &reused)));
    lines.push(dropped_line(&found.dropped));
    let scanned = scanned_line(&listed);
    lines.push(if scanned.is_empty() {
        "Scan one to see its best shots (it waits up to about 50 s).".to_string()
    } else {
        scanned
    });
    let data: Vec<Value> = listed
        .iter()
        .map(|c| {
            json!({
                "code": c.get("code"), "id": c.get("id"), "title": c.get("title"),
                "seconds": c.get("seconds"), "license": c.get("license"),
            })
        })
        .collect();
    let mut answer = ToolResponse::ok(
        json!({ "candidates": data, "dropped": dropped }),
        lines
            .into_iter()
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .with_next(scan_call("top"));
    let pictures = listed
        .iter()
        .map(|c| crate::found_sheet::Found {
            code: text_of(c.get("code")),
            pictures: crate::found_sheet::youtube_pictures(&text_of(c.get("videoId"))),
        })
        .collect();
    crate::found_sheet::attach(svc, input, &mut answer, pictures).await;
    Ok(answer)
}

/// How long a footage search answer is kept (`FOOTAGE_CACHE_MS`), and the kept answers' limits:
/// past them the oldest go first.
const SEARCH_KEEP: Duration = Duration::from_secs(24 * 3600);
const SEARCH_FILES_MOST: usize = 200;
const SEARCH_BYTES_MOST: u64 = 10 * 1024 * 1024;

/// The kept answer's file for a search key (`<data>/footage/cache/<sha256 of the key>.json`).
pub(crate) fn search_cache_file(data_dir: &Path, key: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    data_dir
        .join("footage")
        .join("cache")
        .join(format!("{:x}.json", Sha256::digest(key.as_bytes())))
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}

/// What a kept answer says at any age, for a site that does not answer now.
pub(crate) fn older_answer(file: &Path) -> Option<Value> {
    let mut saved: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    saved.get_mut("results").map(Value::take)
}

/// What a kept answer says while it is still fresh, or `None`.
pub(crate) fn kept_answer(file: &Path) -> Option<Value> {
    let mut saved: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let fresh = now_ms() - number(saved.get("at"))? < SEARCH_KEEP.as_millis() as f64;
    fresh.then(|| saved["results"].take())
}

/// A kept YouTube search still fresh, or `None`.
fn read_search(file: &Path) -> Option<Found> {
    let results = kept_answer(file)?;
    let candidates = results["candidates"].as_array()?.clone();
    let dropped = results["dropped"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|pair| Some((pair.get(0)?.as_str()?.to_string(), pair.get(1)?.as_u64()?)))
        .collect();
    Some(Found {
        words: text_of(results.get("words")),
        tried: results["tried"].as_str().map(str::to_string),
        candidates,
        dropped: Dropped(dropped),
    })
}

/// Keeps a search answer: written under its own temporary name, then renamed, so two searches at
/// once never read a half-written file; the folder stays within its limits.
pub(crate) fn keep_answer(file: &Path, results: &Value) {
    let Some(folder) = file.parent() else {
        return;
    };
    if std::fs::create_dir_all(folder).is_err() {
        return;
    }
    let saved = json!({ "at": now_ms() as u64, "results": results });
    let part = file.with_extension(format!("{}.tmp", std::process::id()));
    if serde_json::to_vec(&saved)
        .ok()
        .is_some_and(|bytes| std::fs::write(&part, bytes).is_ok())
        && std::fs::rename(&part, file).is_ok()
    {
        crate::footage_words::prune(folder, SEARCH_FILES_MOST, SEARCH_BYTES_MOST);
    } else {
        let _ = std::fs::remove_file(&part);
    }
}

fn keep_search(file: &Path, found: &Found) {
    let results = json!({
        "words": found.words, "tried": found.tried, "candidates": found.candidates,
        "dropped": found.dropped.0.iter().map(|(r, n)| json!([r, n])).collect::<Vec<_>>(),
    });
    keep_answer(file, &results);
}

async fn list(svc: &AgentService, project_id: &str) -> Result<ToolResponse, AgentError> {
    let footage = footage_of(&svc.agent_state().read(project_id).await?);
    let candidates = logo_last(candidates_of(&footage).to_vec());
    if candidates.is_empty() {
        return Ok(ToolResponse::ok(
            json!({ "candidates": [] }),
            "No footage found for this video yet. Search with the series or subject and the scene; want names what the shots should show, in visual words.",
        )
        .with_next(search_call()));
    }
    let want = text_of(footage.get("want"));
    let mut lines = vec![format!(
        "{} found video{}{}:",
        candidates.len(),
        if candidates.len() == 1 { "" } else { "s" },
        if want.is_empty() {
            String::new()
        } else {
            format!("; want: \"{want}\"")
        }
    )];
    lines.extend(candidates.iter().map(|c| candidate_label(c, &[])));
    lines.push(scanned_line(&candidates));
    let data: Vec<Value> = candidates
        .iter()
        .map(|c| {
            let mut entry = json!({
                "code": c.get("code"), "id": c.get("id"), "title": c.get("title"),
                "scanned": is_scanned(c),
            });
            if let Some(verdict) = c.pointer("/note/verdict") {
                entry["note"] = verdict.clone();
            }
            if c.get("imported").is_some_and(|v| !v.is_null()) {
                entry["imported"] = json!(true);
            }
            entry
        })
        .collect();
    let next = find_candidate(&footage, &Ref::Top)
        .map_or_else(search_call, |first| scan_call(&text_of(first.get("code"))));
    Ok(ToolResponse::ok(
        json!({ "candidates": data }),
        lines
            .into_iter()
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .with_next(next))
}

async fn note(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let given = input.get("note").cloned().unwrap_or(Value::Null);
    let footage = footage_of(&svc.agent_state().read(project_id).await?);
    let asked_id = text_of(given.get("id"));
    let asked = parse_ref(&asked_id);
    let candidate = match asked {
        Some(Ref::Top) | None => None,
        Some(ref asked) => find_candidate(&footage, asked),
    };
    let Some(candidate) = candidate else {
        return Ok(refuse(
            "not_found",
            "note.id is one of this video's footage codes, such as F3 (library {topic:\"footage\"} lists them).",
            Some(list_call()),
        ));
    };
    let verdict = text_of(given.get("verdict"));
    if !["pick", "maybe", "no"].contains(&verdict.as_str()) {
        return Ok(refuse(
            "bad_input",
            "note.verdict is \"pick\", \"maybe\" or \"no\".",
            None,
        ));
    }
    let why = one_line(&text_of(given.get("why")));
    if !(8..=300).contains(&why.chars().count()) {
        return Ok(refuse(
            "bad_input",
            "note.why says in 8 to 300 characters why this video fits or not (what its shots show, its quality, a watermark).",
            None,
        ));
    }
    let id = text_of(candidate.get("id"));
    let code = text_of(candidate.get("code"));
    let saved = json!({ "verdict": verdict, "why": why });
    let after = svc
        .agent_state()
        .update(project_id, move |state| {
            let mut footage = footage_of(state);
            if let Some(entry) = footage["candidates"]
                .as_array_mut()
                .and_then(|l| l.iter_mut().find(|e| text_of(e.get("id")) == id))
            {
                entry["note"] = saved;
            }
            state.extra.insert("footage".into(), footage.clone());
            footage
        })
        .await?;
    let next = if verdict == "no" {
        next_candidate(&after, &code)
            .map_or_else(search_call, |n| scan_call(&text_of(n.get("code"))))
    } else {
        scan_call(&code)
    };
    Ok(ToolResponse::ok(
        json!({ "code": code, "verdict": verdict }),
        format!("{code}: {verdict} saved."),
    )
    .with_next(next))
}

// ---- the scan -------------------------------------------------------

#[derive(Clone, Debug)]
enum Failure {
    /// The video cannot play from here: members only, age, private, live.
    Unplayable(String),
    Failed(String),
    /// The time was up before a shot was measured; what is done is kept. What was done.
    Later(String),
}

struct Job {
    /// The scan of the part measured so far.
    part: Mutex<Option<Value>>,
    progress: Mutex<String>,
    done: tokio::sync::watch::Sender<Option<Result<Value, Failure>>>,
    finished: Mutex<Option<Instant>>,
}

/// Scans running or finished in the last 10 minutes, by scan id and options.
static SCANS: LazyLock<Mutex<HashMap<String, Arc<Job>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// One scan at a time.
static SCANNING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

struct Window {
    start: f64,
    end: f64,
}

/// `readTime`: 197, "197", "3:17" or "1:02:03" in seconds.
pub(crate) fn read_time(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|n| n.is_finite()),
        Value::String(text) => {
            let parts: Vec<&str> = text.trim().split(':').collect();
            let plain = |p: &&str| {
                let (whole, tenth) = p.split_once('.').unwrap_or((p, "0"));
                !whole.is_empty()
                    && whole.bytes().all(|b| b.is_ascii_digit())
                    && !tenth.is_empty()
                    && tenth.bytes().all(|b| b.is_ascii_digit())
            };
            if parts.len() > 3 || !parts.iter().all(plain) {
                return None;
            }
            parts
                .iter()
                .try_fold(0.0, |total, p| Some(total * 60.0 + p.parse::<f64>().ok()?))
        }
        _ => None,
    }
}

fn given_time(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null() && v.as_str() != Some(""))
}

fn covered(windows: &[Window]) -> f64 {
    let mut sorted: Vec<(f64, f64)> = windows.iter().map(|w| (w.start, w.end)).collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut total = 0.0;
    let mut reach = f64::NEG_INFINITY;
    for (start, end) in sorted {
        let from = start.max(reach);
        if end > from {
            total += end - from;
        }
        reach = reach.max(end);
    }
    total
}

/// `pickWindows`: the stretches of a video to scan.
fn pick_windows(
    probe: &Value,
    want: &str,
    from: Option<&Value>,
    to: Option<&Value>,
    whole: bool,
) -> Result<Vec<Window>, String> {
    let duration = number(probe.get("duration")).unwrap_or(0.0);
    if duration <= 0.0 {
        return Err(
            "This video has no length yet (a live stream or premiere), so kino cannot scan it."
                .into(),
        );
    }
    if from.is_some() || to.is_some() {
        let read = |name: &str, value: Option<&Value>| -> Result<Option<f64>, String> {
            let Some(value) = value else { return Ok(None) };
            let time = read_time(value).filter(|t| *t >= 0.0).ok_or_else(|| {
                format!("\"{name}\" ({}) is not a time: use seconds (197) or minutes and seconds (\"3:17\").", text_of(Some(value)))
            })?;
            if time > duration + 1.0 {
                return Err(format!(
                    "\"{name}\" ({}) is past the end of this video ({}).",
                    clock(time),
                    clock(duration)
                ));
            }
            Ok(Some(time.min(duration)))
        };
        let asked_from = read("from", from)?;
        let asked_to = read("to", to)?;
        let start =
            asked_from.unwrap_or_else(|| (asked_to.unwrap_or(0.0) - SCAN_BUDGET_SECONDS).max(0.0));
        let end = asked_to.unwrap_or_else(|| duration.min(start + SCAN_BUDGET_SECONDS));
        if end <= start {
            return Err(format!(
                "\"to\" ({}) must come after \"from\" ({}).",
                clock(end),
                clock(start)
            ));
        }
        return Ok(vec![Window {
            start: round1(start),
            end: round1(end.min(start + SCAN_BUDGET_SECONDS)),
        }]);
    }
    if whole && duration > WHOLE_MAX_SECONDS {
        return Err(format!(
            "This video is {} long and whole:true scans {} min at most. Scan a stretch of it instead: from and to ({} min at most).",
            clock(duration),
            WHOLE_MAX_SECONDS / 60.0,
            SCAN_BUDGET_SECONDS / 60.0
        ));
    }
    if whole || duration <= WHOLE_SECONDS {
        return Ok(vec![Window {
            start: 0.0,
            end: round1(duration),
        }]);
    }
    let mut chosen: Vec<Window> = Vec::new();
    let add = |chosen: &mut Vec<Window>, start: f64, end: f64| {
        let start = start.max(0.0);
        let mut end = end.min(duration);
        chosen.push(Window { start, end });
        let over = covered(chosen) - SCAN_BUDGET_SECONDS;
        chosen.pop();
        if over > 0.0 {
            end -= over;
        }
        chosen.push(Window { start, end });
        let total = covered(chosen);
        chosen.pop();
        if end - start < MIN_WINDOW_SECONDS || total > SCAN_BUDGET_SECONDS + 0.01 {
            return;
        }
        chosen.push(Window { start, end });
    };
    let words: Vec<String> = want
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(str::to_string)
        .collect();
    for chapter in probe["chapters"].as_array().into_iter().flatten() {
        let title = text_of(chapter.get("title")).to_lowercase();
        let (Some(start), Some(end)) = (number(chapter.get("start")), number(chapter.get("end")))
        else {
            continue;
        };
        if words.iter().any(|w| title.contains(w.as_str())) {
            add(&mut chosen, start, end);
        }
    }
    // Heatmap peaks: no lower than either neighbor and higher than one, the most replayed first.
    let parts: Vec<(f64, f64, f64)> = probe["heatmap"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            Some((
                number(p.get("start"))?,
                number(p.get("end"))?,
                number(p.get("value"))?,
            ))
        })
        .collect();
    let mut peaks: Vec<(f64, f64, f64)> = parts
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            let before = i
                .checked_sub(1)
                .and_then(|j| parts.get(j))
                .map_or(p.2, |b| b.2);
            let after = parts.get(i + 1).map_or(p.2, |a| a.2);
            p.2 >= before && p.2 >= after && (p.2 > before || p.2 > after)
        })
        .map(|(_, p)| *p)
        .collect();
    peaks.sort_by(|a, b| b.2.total_cmp(&a.2));
    for (start, end, _) in peaks {
        let middle = (start + end) / 2.0;
        add(
            &mut chosen,
            middle - PEAK_PAD_SECONDS,
            middle + PEAK_PAD_SECONDS,
        );
    }
    if chosen.is_empty() {
        for index in 0..EVEN_COUNT {
            let middle = duration * (index as f64 + 0.5) / EVEN_COUNT as f64;
            add(
                &mut chosen,
                middle - EVEN_SECONDS / 2.0,
                middle + EVEN_SECONDS / 2.0,
            );
        }
    }
    chosen.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut merged: Vec<Window> = Vec::new();
    for window in chosen {
        match merged.last_mut() {
            Some(last) if window.start <= last.end => last.end = last.end.max(window.end),
            _ => merged.push(window),
        }
    }
    Ok(merged
        .into_iter()
        .map(|w| Window {
            start: round1(w.start),
            end: round1(w.end),
        })
        .collect())
}

/// `parseProbe`: the facts a scan needs from yt-dlp's -j description.
fn parse_probe(printed: &str) -> Result<Value, String> {
    let last = printed.trim().lines().last().unwrap_or("");
    let entry: Value =
        serde_json::from_str(last).map_err(|_| "yt-dlp did not describe the video.".to_string())?;
    let heatmap: Vec<Value> = entry["heatmap"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let start = number(p.get("start_time"))?;
            let end = number(p.get("end_time")).filter(|e| *e > start)?;
            Some(json!({ "start": start, "end": end, "value": number(p.get("value"))? }))
        })
        .collect();
    let chapters: Vec<Value> = entry["chapters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let start = number(p.get("start_time"))?;
            let end = number(p.get("end_time")).filter(|e| *e > start)?;
            Some(json!({ "start": start, "end": end, "title": text_of(p.get("title")) }))
        })
        .collect();
    let live = matches!(
        entry.get("live_status").and_then(Value::as_str),
        Some("is_live" | "is_upcoming")
    ) || entry.get("is_live") == Some(&Value::Bool(true));
    let cannot = if live {
        Some("live")
    } else {
        match entry.get("availability").and_then(Value::as_str) {
            Some("subscriber_only") => Some("members only"),
            Some("premium_only") => Some("premium only"),
            Some("needs_auth") => Some("age"),
            Some("private") => Some("private"),
            _ => None,
        }
    };
    Ok(json!({
        "title": text_of(entry.get("title")),
        "duration": number(entry.get("duration")),
        "heatmap": heatmap,
        "chapters": chapters,
        "cannotPlay": cannot,
    }))
}

pub(crate) fn runtime_args(runtime: &(String, PathBuf)) -> Vec<OsString> {
    vec![
        "--js-runtimes".into(),
        format!("{}:{}", runtime.0, runtime.1.display()).into(),
    ]
}

/// `analysisArgs`: the 360p picture of each stretch, one file each, named by its start. A `whole`
/// video is one plain download: asked for as a stretch, yt-dlp reads it through ffmpeg, which
/// YouTube slows down to about the video's own speed. A stopped run goes on where it was.
fn analysis_args(
    video_id: &str,
    folder: &Path,
    windows: &[Window],
    whole: bool,
    runtime: &(String, PathBuf),
) -> Vec<OsString> {
    let mut args = runtime_args(runtime);
    args.extend(ytdlp_args(&[
        "--no-playlist",
        "--no-mtime",
        "--no-write-thumbnail",
        "--no-write-info-json",
        "-f",
        "bv*/b",
        "-S",
        &format!("res:{SCAN_HEIGHT}"),
    ]));
    for window in windows.iter().filter(|_| !whole) {
        args.push("--download-sections".into());
        args.push(format!("*{}-{}", round1(window.start), round1(window.end)).into());
    }
    let ffmpeg = kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path;
    if ffmpeg.is_absolute() {
        args.push("--ffmpeg-location".into());
        args.push(ffmpeg.into());
    }
    args.push("-o".into());
    let name = if whole {
        "scan.0.%(ext)s"
    } else {
        "scan.%(section_start)s.%(ext)s"
    };
    args.push(folder.join(name).into());
    args.push(format!("https://www.youtube.com/watch?v={video_id}").into());
    args
}

/// The scan's own temp folder, removed whatever happens.
pub(crate) struct TempFolder(pub(crate) PathBuf);

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `<data>/footage/work/<id>-<stretches>`: one scan's downloads and measures, deleted when it is
/// finished. The newest `WORK_FOLDERS_MOST` stay.
fn work_folder(data_dir: &Path, id: &str, windows: &[Window]) -> std::io::Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for window in windows {
        (window.start.to_bits(), window.end.to_bits()).hash(&mut hash);
    }
    let all = data_dir.join("footage").join("work");
    let folder = all.join(format!("{id}-{:016x}", hash.finish()));
    std::fs::create_dir_all(&folder)?;
    let mut others: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&all)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| *path != folder)
        .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
        .collect();
    others.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    for (_, old) in others.iter().skip(WORK_FOLDERS_MOST - 1) {
        let _ = std::fs::remove_dir_all(old);
    }
    Ok(folder)
}

/// The downloaded file of each stretch: (start, end, file). yt-dlp gives a file this name only
/// once it is all there.
fn downloaded(folder: &Path, windows: &[Window]) -> Vec<(f64, f64, PathBuf)> {
    let names: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let at = |name: &str| {
        let (at, ext) = name.strip_prefix("scan.")?.rsplit_once('.')?;
        let plain = !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_alphanumeric());
        let number = at.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        (plain && number).then(|| at.parse::<f64>().ok()).flatten()
    };
    windows
        .iter()
        .filter_map(|window| {
            let name = names
                .iter()
                .find(|name| at(name).is_some_and(|t| (t - window.start).abs() < 0.5))?;
            Some((window.start, window.end, folder.join(name)))
        })
        .collect()
}

/// What is known of one downloaded stretch, kept beside it (`measured.<start>.json`): its shots,
/// and the measures of its first `until` seconds. Times are the file's; `lead` is how far before
/// the stretch the file starts.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Film {
    width: f64,
    height: f64,
    duration: f64,
    lead: f64,
    shots: Vec<(f64, f64)>,
    until: f64,
    samples: Vec<Value>,
    vision: Value,
}

impl Film {
    fn is_done(&self) -> bool {
        self.until >= self.duration - 0.05
    }
}

/// Reads a stretch's facts and finds its shots; nothing is measured yet.
fn open_film(file: &Path, span: f64, whole: bool) -> Result<Film, String> {
    let config = kino_render_gpu::FfmpegPipeConfig::default();
    let facts = kino_render_gpu::ffmpeg_pipe::probe_media(&config, file)
        .map_err(|e| format!("The scan copy could not be read: {e}"))?;
    let duration = facts.duration_secs.filter(|d| *d > 0.0).unwrap_or(span);
    let options = kino_render_gpu::shot_detect::ShotDetectionOptions {
        duration: Some(duration),
        max_seconds: WHOLE_MAX_SECONDS,
        ..Default::default()
    };
    let shots = kino_render_gpu::shot_detect::find_shots_ffmpeg(&config, file, options)
        .map_err(|e| e.to_string())?
        .shots;
    Ok(Film {
        width: f64::from(facts.width.unwrap_or(0)),
        height: f64::from(facts.height.unwrap_or(0)),
        duration,
        lead: if whole {
            0.0
        } else {
            (duration - span).max(0.0)
        },
        shots: shots.iter().map(|s| (s.start, s.end)).collect(),
        until: 0.0,
        samples: Vec::new(),
        vision: json!({ "faces": false, "text": false, "flow": false, "people": false, "foreground": false }),
    })
}

fn blocking_failed(error: tokio::task::JoinError) -> Failure {
    Failure::Failed(error.to_string())
}

struct ScanAsk {
    config: crate::types::ServiceConfig,
    command: PathBuf,
    id: String,
    video_id: String,
    title: String,
    want: String,
    from: Option<Value>,
    to: Option<Value>,
    whole: bool,
    keep: Vec<String>,
    /// When the call has to answer with what it has.
    until: Option<Instant>,
}

impl ScanAsk {
    fn is_over(&self) -> bool {
        self.until.is_some_and(|until| Instant::now() >= until)
    }
}

/// A scan made before the image model was here, which could rank its shots by the words now.
fn can_rank_now(scan: &Value, data_dir: &Path) -> bool {
    scan["modelWhy"].is_string() && crate::film_words::here(data_dir)
}

fn say(job: &Job, progress: String) {
    *job.progress.lock().unwrap_or_else(|e| e.into_inner()) = progress;
}

/// Probes, picks the stretches, downloads them at 360p and measures and ranks the shots
/// (`finder.scan`, then `scanFootage`). Answers the saved scan.
async fn scan_video(ask: ScanAsk, job: Arc<Job>) -> Result<Value, Failure> {
    let _one = SCANNING.lock().await;
    if crate::ref_fetch::youtube_paused() {
        return Err(Failure::Failed(BOT_CHECK.into()));
    }
    let runtime = crate::ref_fetch::js_runtime(&crate::ref_fetch::tool_folders())
        .ok_or_else(|| Failure::Failed(NO_JS_RUNTIME.into()))?;
    let mut probe_args = runtime_args(&runtime);
    probe_args.extend(ytdlp_args(&[
        "--no-playlist",
        "--skip-download",
        "-j",
        &format!("https://www.youtube.com/watch?v={}", ask.video_id),
    ]));
    let command = ask.command.clone();
    let probed = tokio::task::spawn_blocking(move || {
        crate::ref_fetch::run_ytdlp(&command, &probe_args, Duration::from_secs(PROBE_SECONDS))
    })
    .await
    .map_err(blocking_failed)?;
    let printed = probed.map_err(|why| {
        if why == BOT_CHECK {
            crate::ref_fetch::note_bot_check();
        }
        Failure::Failed(why)
    })?;
    let probe = parse_probe(&printed).map_err(Failure::Failed)?;
    if let Some(reason) = probe["cannotPlay"].as_str() {
        return Err(Failure::Unplayable(reason.to_string()));
    }
    let windows = pick_windows(
        &probe,
        &ask.want,
        given_time(ask.from.as_ref()),
        given_time(ask.to.as_ref()),
        ask.whole,
    )
    .map_err(Failure::Failed)?;
    let title = if ask.title.is_empty() {
        text_of(probe.get("title"))
    } else {
        ask.title.clone()
    };
    let length = number(probe.get("duration")).unwrap_or(0.0);
    let whole = matches!(&windows[..], [one] if one.start <= 0.0 && one.end >= length - 1.0);
    say(
        &job,
        format!(
            "Downloading {} at 360p.",
            match windows.len() {
                _ if whole => "the video".to_string(),
                1 => "1 stretch".to_string(),
                n => format!("{n} stretches"),
            }
        ),
    );
    let work = work_folder(&ask.config.data_dir, &ask.id, &windows)
        .map_err(|e| Failure::Failed(e.to_string()))?;
    if downloaded(&work, &windows).len() < windows.len() {
        let _youtube = crate::ref_fetch::job_lock().lock().await;
        if crate::ref_fetch::youtube_paused() {
            return Err(Failure::Failed(BOT_CHECK.into()));
        }
        let args = analysis_args(&ask.video_id, &work, &windows, whole, &runtime);
        let most = Duration::from_secs_f64(DOWNLOAD_LEAST_SECONDS.max(covered(&windows)));
        let limit = ask.until.map_or(most, |until| {
            most.min(until.saturating_duration_since(Instant::now()))
        });
        let command = ask.command.clone();
        let started = Instant::now();
        let ran = tokio::task::spawn_blocking(move || {
            crate::ref_fetch::run_ytdlp(&command, &args, limit)
        })
        .await
        .map_err(blocking_failed)?;
        if let Err(why) = ran {
            if why == BOT_CHECK {
                crate::ref_fetch::note_bot_check();
            }
            if started.elapsed() >= limit {
                let bytes: u64 = std::fs::read_dir(&work)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| Some(e.metadata().ok()?.len()))
                    .sum();
                return Err(Failure::Later(format!(
                    "{:.1} MB of the 360p copy downloaded so far.",
                    bytes as f64 / 1e6
                )));
            }
            return Err(Failure::Failed(why));
        }
    }
    let files = downloaded(&work, &windows);
    if files.is_empty() {
        return Err(Failure::Failed("yt-dlp downloaded nothing to scan.".into()));
    }
    let measured = measure_films(&ask, &job, &title, &files, whole).await;
    // Kept only when a later call goes on with it.
    if !measured
        .as_ref()
        .is_ok_and(|scan| scan["partial"].is_object())
    {
        let _ = std::fs::remove_dir_all(&work);
    }
    measured
}

/// Measures the downloaded stretches a piece at a time, keeping each, until all are done or the
/// call's time is up; answers the saved scan of what was measured.
async fn measure_films(
    ask: &ScanAsk,
    job: &Job,
    title: &str,
    files: &[(f64, f64, PathBuf)],
    whole: bool,
) -> Result<Value, Failure> {
    let total: f64 = files.iter().map(|(start, end, _)| end - start).sum();
    let mut films: Vec<Film> = Vec::new();
    let mut saved = Instant::now();
    for (start, end, file) in files {
        let notes = file.with_file_name(format!("measured.{start}.json"));
        let kept = std::fs::read(&notes)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Film>(&bytes).ok());
        let film = match kept {
            Some(film) => film,
            None => {
                say(job, format!("Finding the shots of {}.", clock_of(total)));
                let (path, span) = (file.clone(), end - start);
                tokio::task::spawn_blocking(move || open_film(&path, span, whole))
                    .await
                    .map_err(blocking_failed)?
                    .map_err(Failure::Failed)?
            }
        };
        films.push(film);
        let last = films.len() == files.len();
        while let Some(film) = films.last_mut().filter(|film| !film.is_done()) {
            let left = film.duration - film.until;
            let length = if left < PIECE_SECONDS * 1.5 {
                left
            } else {
                PIECE_SECONDS
            };
            let measured = Box::pin(crate::footage_measure::scan_measure(
                file,
                (film.width, film.height, film.duration),
                (film.until, length),
                ask.config.repo_root.clone(),
            ))
            .await
            .map_err(Failure::Failed)?;
            for key in ["faces", "text", "flow", "people", "foreground"] {
                if measured.pointer(&format!("/vision/{key}")) == Some(&Value::Bool(true)) {
                    film.vision[key] = json!(true);
                }
            }
            let samples = measured["samples"].as_array().cloned();
            film.samples.extend(samples.unwrap_or_default());
            film.until += length;
            let done = film.is_done();
            if let Ok(bytes) = serde_json::to_vec(film) {
                let _ = std::fs::write(&notes, bytes);
            }
            let looked: f64 = films.iter().map(|f| (f.until - f.lead).max(0.0)).sum();
            say(
                job,
                format!(
                    "Measured {} of {} (motion, faces, text).",
                    clock_of(looked.min(total)),
                    clock_of(total)
                ),
            );
            if last && done {
                break;
            }
            if ask.is_over() {
                return save_films(ask, title, files, &films, Some((looked, total)), None).await;
            }
            if saved.elapsed() >= SAVE_EVERY {
                let part =
                    save_films(ask, title, files, &films, Some((looked, total)), None).await?;
                *job.part.lock().unwrap_or_else(|e| e.into_inner()) = Some(part);
                saved = Instant::now();
            }
        }
    }
    if ask.want.trim().is_empty() {
        return save_films(ask, title, files, &films, None, None).await;
    }
    say(
        job,
        format!("Comparing the pictures with \"{}\".", ask.want.trim()),
    );
    let shots: Vec<crate::film_words::FilmShots> = films
        .iter()
        .zip(files)
        .map(|(film, (_, _, file))| (file.clone(), film.duration, film.shots.clone()))
        .collect();
    let (data_dir, want) = (ask.config.data_dir.clone(), ask.want.trim().to_string());
    let until = ask
        .until
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(DOWNLOAD_LEAST_SECONDS as u64));
    let near = match image_model(ask, job).await {
        Err(why) => Err(why),
        Ok(()) => tokio::task::spawn_blocking(move || {
            crate::film_words::compare_films(&data_dir, &shots, &want, until)
        })
        .await
        .map_err(blocking_failed)?,
    };
    let partial = matches!(near, Ok(None)).then_some((total, total));
    let near = near.map(Option::unwrap_or_default);
    save_films(ask, title, files, &films, partial, Some(near)).await
}

/// Waits for the image model, which the first scan with words fetches.
async fn image_model(ask: &ScanAsk, job: &Job) -> Result<(), String> {
    use crate::film_words::{ready, why_not};
    let last = Instant::now() + MODEL_WAIT;
    loop {
        match ready(&ask.config).await {
            Err(NotYet::Fetching(mb)) if !ask.is_over() && Instant::now() < last => {
                say(job, format!("Fetching the image model ({mb} MB, once)."));
            }
            answer => return answer.map_err(why_not),
        }
    }
}

/// Ranks the measured shots and saves the scan. `partial`: the seconds measured, of how many.
/// `near`: how near each stretch's shots are to `want`, or why the image model did not say.
async fn save_films(
    ask: &ScanAsk,
    title: &str,
    files: &[(f64, f64, PathBuf)],
    films: &[Film],
    partial: Option<(f64, f64)>,
    near: Option<Result<Vec<Vec<Option<f64>>>, String>>,
) -> Result<Value, Failure> {
    let (near, model_why) = match near {
        Some(Ok(near)) => (near, None),
        Some(Err(why)) => (Vec::new(), Some(why)),
        None => (Vec::new(), None),
    };
    let mut vision = json!({ "faces": false, "text": false, "flow": false, "people": false, "foreground": false });
    let mut all: Vec<Value> = Vec::new();
    let mut stretches: Vec<Stretch> = Vec::new();
    for (film, (start, _, _)) in films.iter().zip(files) {
        for (key, value) in film.vision.as_object().into_iter().flatten() {
            if value == &Value::Bool(true) {
                vision[key.as_str()] = json!(true);
            }
        }
        let ranges = film
            .shots
            .iter()
            .filter(|(_, end)| film.is_done() || *end <= film.until)
            .copied()
            .collect();
        stretches.push((start - film.lead, ranges, film.samples.clone()));
    }
    // Marks are read across the whole scan: a logo on every shot is one fact, said once.
    let shot_lines: Vec<Option<Vec<[f64; 4]>>> = stretches
        .iter()
        .flat_map(|(_, ranges, samples)| {
            ranges.iter().map(move |(start, end)| {
                let read: Vec<&Value> = samples
                    .iter()
                    .filter(|s| {
                        number(s.get("t")).is_some_and(|t| t >= start - 0.01 && t < *end)
                            && s["text"].is_array()
                    })
                    .collect();
                (!read.is_empty()).then(|| {
                    read.iter()
                        .flat_map(|s| {
                            s["text"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(box_of)
                        })
                        .collect()
                })
            })
        })
        .collect();
    let marks = scan_marks(&shot_lines);
    let mark_boxes: Vec<[f64; 4]> = marks.iter().filter_map(|m| box_of(&m["box"])).collect();
    for (index, (at, ranges, samples)) in stretches.iter().enumerate() {
        for (shot, (start, end)) in ranges.iter().enumerate() {
            let mut row = shot_facts(*start, *end, samples, &mark_boxes);
            row["start"] = json!(round3((at + start).max(0.0)));
            row["end"] = json!(round3(at + end));
            // Where its still is: the stretch file and the shot's middle in it (not saved).
            row["_still"] = json!([index, (start + end) / 2.0]);
            if let Some(near) = near.get(index).and_then(|n| n.get(shot)).copied().flatten() {
                row["_near"] = json!(near);
            }
            all.push(row);
        }
    }
    let mut ranked = rank_shots(all);
    let matched = rank_by_match(&mut ranked);
    let before = crate::footage_scans::read_scan(&ask.config.data_dir, &ask.id);
    let known: Vec<Value> = before
        .as_ref()
        .and_then(|b| b["shots"].as_array().cloned())
        .unwrap_or_default();
    let numbered = number_shots(&known, &ranked);
    let mut rows: Vec<Value> = ranked
        .iter()
        .zip(&numbered)
        .map(|(shot, (n, start, end))| {
            let mut row = json!({
                "n": n, "start": start, "end": end, "motion": shot["motion"], "face": shot["face"],
                "match": shot["match"], "score": shot["score"], "base": shot["base"], "flags": shot["flags"],
            });
            if let Some(luma) = number(shot.get("luma")) {
                row["luma"] = json!(luma);
            }
            if shot["subject"].is_object() {
                row["subject"] = shot["subject"].clone();
            }
            // The figure (whole-body box): the framing filters. Null: figures were read and none
            // was found; left out: not read.
            match shot.get("figure") {
                Some(figure) if figure.is_object() => {
                    row["figure"] = json!({ "box": figure["box"], "share": figure["share"],
                        "seen": figure["seen"] });
                }
                Some(Value::Null) => row["figure"] = Value::Null,
                _ => {}
            }
            if shot["moving"].is_string() {
                row["moving"] = shot["moving"].clone();
            }
            row
        })
        .collect();
    // The shots of earlier scans stay under their numbers.
    let taken: Vec<u64> = rows.iter().filter_map(|r| r["n"].as_u64()).collect();
    for old in &known {
        if old["n"].as_u64().is_some_and(|n| !taken.contains(&n)) {
            let mut row = old.clone();
            if !row["flags"].is_array() {
                row["flags"] = json!([]);
            }
            let base = number(row.get("base"))
                .or_else(|| number(row.get("score")))
                .unwrap_or(0.0);
            row["base"] = json!(base);
            row["score"] = json!(round1(base));
            row["match"] = Value::Null;
            rows.push(row);
        }
    }
    // The stills file: one still a shot in time order, 4 across (look source ref pages through
    // it); none when FFmpeg cannot draw them.
    let here: HashMap<u64, (PathBuf, f64)> = ranked
        .iter()
        .zip(&numbered)
        .filter_map(|(shot, (n, _, _))| {
            let at = shot["_still"].as_array()?;
            let file = &files.get(usize::try_from(at.first()?.as_u64()?).ok()?)?.2;
            Some((*n, (file.clone(), at.get(1)?.as_f64()?)))
        })
        .collect();
    let kept: Vec<u64> = before.as_deref().map(still_numbers).unwrap_or_default();
    let mut by_time: Vec<(f64, u64)> = rows
        .iter()
        .filter_map(|r| Some((number(r.get("start"))?, r["n"].as_u64()?)))
        .collect();
    by_time.sort_by(|a, b| a.0.total_cmp(&b.0));
    let wanted: Vec<(u64, Option<(PathBuf, f64)>)> = by_time
        .iter()
        .map(|(_, n)| (*n, here.get(n).cloned()))
        .collect();
    let stills: Vec<u64> = match crate::footage_scans::sheet_path(&ask.config.data_dir, &ask.id) {
        Some(out) if !wanted.is_empty() => tokio::task::spawn_blocking(move || {
            draw_sheet(&wanted, &kept, &out).unwrap_or_default()
        })
        .await
        .unwrap_or_default(),
        _ => Vec::new(),
    };
    // The best shots that have a still: what look source ref shows when no page is asked.
    let sheet: Vec<u64> = numbered
        .iter()
        .map(|(n, _, _)| *n)
        .filter(|n| stills.contains(n))
        .take(SHEET_SHOTS)
        .collect();
    rows.sort_by(compare_shots);
    let mut skipped = json!({ "dark": 0, "text": 0, "subtitles": 0, "short": 0 });
    for row in &rows {
        for flag in row["flags"].as_array().into_iter().flatten() {
            let flag = text_of(Some(flag));
            if flag != "dark" && skipped.get(&flag).is_some() {
                skipped[&flag] = json!(skipped[&flag].as_u64().unwrap_or(0) + 1);
            }
        }
    }
    skipped["repeats"] = json!(
        before
            .as_ref()
            .and_then(|b| b.pointer("/skipped/repeats"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    );
    let mut windows_seen: Vec<Value> = before
        .as_ref()
        .and_then(|b| b["windows"].as_array().cloned())
        .unwrap_or_default();
    for (film, (start, end, _)) in films.iter().zip(files) {
        let end = if film.is_done() {
            *end
        } else {
            round1(start + film.until - film.lead)
        };
        // A stretch inside this one was looked at again, not more.
        windows_seen.retain(|w| {
            number(w.get("start")).is_none_or(|s| s < *start)
                || number(w.get("end")).is_none_or(|e| e > end)
        });
        windows_seen.push(json!({ "start": start, "end": end }));
    }
    if let Some(old) = before.as_ref().and_then(|b| b["vision"].as_object()) {
        for (key, value) in old {
            if value == &Value::Bool(true) {
                vision[key.as_str()] = json!(true);
            }
        }
    }
    let mut scan = json!({
        "version": crate::footage_scans::SCAN_VERSION,
        "id": ask.id,
        "title": title,
        "want": ask.want.trim(),
        "scannedAt": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "windows": windows_seen,
        "vision": vision,
        "model": matched.map(|_| kino_ml::embeddings::SIGLIP_MODEL),
        "modelWhy": model_why,
        "drawn": false,
        "marks": marks,
        "matchShown": matched.is_some_and(|m| m.0 >= m.1),
        "matchBest": matched.map(|m| m.0),
        "matchBar": matched.map(|m| m.1),
        "skipped": skipped,
        "sheet": sheet,
        "stills": stills,
        "shots": rows,
    });
    if let Some((looked, total)) = partial {
        scan["partial"] = json!({ "looked": round1(looked), "of": round1(total) });
    }
    crate::footage_scans::keep_scan(&ask.config.data_dir, &ask.id, &scan, &ask.keep)
        .map_err(|e| Failure::Failed(format!("the scan could not be saved: {e}")))?;
    Ok(scan)
}

/// Shots on one page of `look source`, and the grid they are drawn in.
pub(crate) const SHEET_SHOTS: usize = 12;
pub(crate) const SHEET_COLUMNS: usize = 4;
pub(crate) const SHEET_ROWS: usize = 3;
/// Most stills one scan keeps; later shots are listed without a picture.
const STILLS_MOST: usize = 400;
/// A still's width in the stills file (`STILL_WIDTH`); each is fitted into 320x180.
const STILL_WIDTH: u32 = 320;

/// The shot of each still in a scan's jpg, in order. Scans saved before every shot had a still
/// name only their best 12, as `sheet`.
pub(crate) fn still_numbers(scan: &Value) -> Vec<u64> {
    scan.get("stills")
        .unwrap_or(&scan["sheet"])
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .collect()
}

/// Still `index` of a stills jpg holding `count`: 4 across, at least 3 rows.
pub(crate) fn cut_still(
    picture: &image::RgbaImage,
    index: usize,
    count: usize,
) -> image::RgbaImage {
    let rows = count.div_ceil(SHEET_COLUMNS).max(SHEET_ROWS);
    let (w, h) = (
        picture.width() / SHEET_COLUMNS as u32,
        picture.height() / rows as u32,
    );
    let (x, y) = (
        (index % SHEET_COLUMNS) as u32 * w,
        (index / SHEET_COLUMNS) as u32 * h,
    );
    image::imageops::crop_imm(picture, x, y, w, h).to_image()
}

/// The stills file: one still a shot of `wanted` in its order, 4 across, into `out`. A shot the
/// old file already holds (`kept`, its shots in order) is cut from it; any other is the first
/// frame at or after its middle in its downloaded stretch. Answers the shots drawn. One FFmpeg
/// at a time; the stills are made in `<out>.parts`, deleted after.
fn draw_sheet(
    wanted: &[(u64, Option<(PathBuf, f64)>)],
    kept: &[u64],
    out: &Path,
) -> std::io::Result<Vec<u64>> {
    let parts = out.with_extension("jpg.parts");
    let _ = std::fs::remove_dir_all(&parts);
    std::fs::create_dir_all(&parts)?;
    let old = image::open(out).ok().map(|image| image.to_rgba8());
    let mut numbers = Vec::new();
    for (n, source) in wanted {
        if numbers.len() == STILLS_MOST {
            break;
        }
        let still = parts.join(format!("{:03}.jpg", numbers.len()));
        let cut = old.as_ref().zip(kept.iter().position(|k| k == n));
        let made = if let Some((picture, index)) = cut {
            image::DynamicImage::ImageRgba8(cut_still(picture, index, kept.len()))
                .to_rgb8()
                .save(&still)
                .is_ok()
        } else if let Some((file, t)) = source {
            crate::footage_take::ffmpeg_command()
                .args(["-y", "-threads", "2", "-ss"])
                .arg(format!("{:.3}", t.max(0.0)))
                .arg("-i")
                .arg(file)
                .args(["-an", "-sn", "-dn", "-frames:v", "1", "-vf"])
                .arg(format!(
                    "scale={STILL_WIDTH}:180:force_original_aspect_ratio=decrease,pad={STILL_WIDTH}:180:(ow-iw)/2:(oh-ih)/2"
                ))
                .args(["-q:v", "4"])
                .arg(&still)
                .status()
                .is_ok_and(|s| s.success())
        } else {
            false
        };
        if made && still.is_file() {
            numbers.push(*n);
        }
    }
    let rows = numbers.len().div_ceil(SHEET_COLUMNS).max(SHEET_ROWS);
    let tiled = !numbers.is_empty()
        && crate::footage_take::ffmpeg_command()
            .args(["-y", "-framerate", "1", "-start_number", "0", "-i"])
            .arg(parts.join("%03d.jpg"))
            .arg("-vf")
            .arg(format!("tile={SHEET_COLUMNS}x{rows}"))
            .args(["-frames:v", "1", "-q:v", "4"])
            .arg(out)
            .status()
            .is_ok_and(|s| s.success());
    let _ = std::fs::remove_dir_all(&parts);
    Ok(if tiled { numbers } else { Vec::new() })
}

fn mean(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

fn motion_score(speed: f64, scale: f64) -> f64 {
    (100.0 * (1.0 - (-speed / scale).exp())).round()
}

pub(crate) fn box_of(value: &Value) -> Option<[f64; 4]> {
    let list = value.as_array().or_else(|| value.get("box")?.as_array())?;
    if list.len() < 4 {
        return None;
    }
    let mut out = [0.0; 4];
    for (slot, v) in out.iter_mut().zip(list) {
        *slot = v.as_f64()?;
    }
    Some(out)
}

fn is_subtitle(b: [f64; 4]) -> bool {
    b[1] + b[3] / 2.0 >= 0.72 && (b[0] + b[2] / 2.0 - 0.5).abs() <= 0.12
}

/// `placeName`: where a box sits, in thirds.
pub(crate) fn place_name(b: &[f64]) -> String {
    let third = |v: f64| {
        if v < 1.0 / 3.0 {
            0
        } else if v < 2.0 / 3.0 {
            1
        } else {
            2
        }
    };
    let row = ["top", "", "bottom"][third(b[1] + b[3] / 2.0)];
    let col = ["left", "", "right"][third(b[0] + b[2] / 2.0)];
    let name = [row, col]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if name.is_empty() {
        "middle".into()
    } else {
        name
    }
}

/// `subjectOf`: the median-sized of each frame's largest box under `key`.
fn subject_of(samples: &[&Value], key: &str, kind: &str) -> Option<Value> {
    let mut largest: Vec<[f64; 4]> = samples
        .iter()
        .filter_map(|s| s.get(key)?.as_array())
        .filter_map(|boxes| {
            boxes.iter().filter_map(box_of).reduce(|best, b| {
                if b[2] * b[3] > best[2] * best[3] {
                    b
                } else {
                    best
                }
            })
        })
        .collect();
    if largest.is_empty() {
        return None;
    }
    largest.sort_by(|a, b| (a[2] * a[3]).total_cmp(&(b[2] * b[3])));
    let chosen = largest[(largest.len() - 1) / 2].map(|v| round3(v.clamp(0.0, 1.0)));
    Some(json!({ "kind": kind, "box": chosen, "share": round3(chosen[2] * chosen[3]) }))
}

/// A figure is the shot's when Vision found a whole body on at least this share of the frames it
/// read (`FIGURE_SEEN`): on drawn footage it finds one on 1 or 2 of 20 frames, a sighting the
/// shot's framing should not rest on.
const FIGURE_SEEN: f64 = 0.25;

/// `figureOf` over the body detector's `people` boxes: the shot's figure (subject_of) with `seen`,
/// its share of the frames read; Null when read and not seen often enough; None when no frame of
/// the shot read people.
fn figure_of(samples: &[&Value]) -> Option<Value> {
    let read: Vec<&Value> = samples
        .iter()
        .copied()
        .filter(|s| s["people"].is_array())
        .collect();
    if read.is_empty() {
        return None;
    }
    let found = read
        .iter()
        .filter(|s| s["people"].as_array().is_some_and(|p| !p.is_empty()))
        .count();
    let seen = found as f64 / read.len() as f64;
    let figure = (seen >= FIGURE_SEEN)
        .then(|| subject_of(&read, "people", "figure"))
        .flatten();
    Some(figure.map_or(Value::Null, |mut figure| {
        figure["seen"] = json!(round3(seen));
        figure
    }))
}

/// `shotFacts` without kino's fixed-element reading (no native port reads it yet): motion, face,
/// light, text and subtitle shares (a line on one of the scan's `marks` is no text), subject, the
/// figure (`figureOf`: left out when people were not read) and how the shot moves.
pub(crate) fn shot_facts(start: f64, end: f64, samples: &[Value], marks: &[[f64; 4]]) -> Value {
    let mut inside: Vec<&Value> = samples
        .iter()
        .filter(|s| number(s.get("t")).is_some_and(|t| t >= start - 0.01 && t < end))
        .collect();
    if inside.is_empty() && !samples.is_empty() {
        let middle = (start + end) / 2.0;
        let t = |s: &Value| number(s.get("t")).unwrap_or(f64::INFINITY);
        inside = vec![samples.iter().fold(&samples[0], |best, s| {
            if (t(s) - middle).abs() < (t(best) - middle).abs() {
                s
            } else {
                best
            }
        })];
    }
    let moving: &[&Value] = if inside.len() > 1 {
        &inside[1..]
    } else {
        &inside
    };
    let of = |list: &[&Value], key: &str| -> Vec<f64> {
        list.iter().filter_map(|s| number(s.get(key))).collect()
    };
    let speeds = of(moving, "motion");
    let changes = of(moving, "change");
    let motion = if let Some(speed) = mean(&speeds) {
        motion_score(speed, 0.15)
    } else if let Some(change) = mean(&changes) {
        motion_score(change, 0.04)
    } else {
        0.0
    };
    let face_frames: Vec<&&Value> = inside.iter().filter(|s| s["faces"].is_array()).collect();
    let face = (!face_frames.is_empty()).then(|| {
        let with = face_frames
            .iter()
            .filter(|s| s["faces"].as_array().is_some_and(|f| !f.is_empty()))
            .count();
        (100.0 * with as f64 / face_frames.len() as f64).round()
    });
    let text_frames: Vec<&&Value> = inside.iter().filter(|s| s["text"].is_array()).collect();
    let share = |test: &dyn Fn(&Value) -> bool| {
        if text_frames.is_empty() {
            0.0
        } else {
            round3(text_frames.iter().filter(|s| test(s)).count() as f64 / text_frames.len() as f64)
        }
    };
    // A subtitle-like line is never a mark, even when a mark's box takes its middle in.
    let is_mark = |b: [f64; 4]| !is_subtitle(b) && marks.iter().any(|m| center_in(b, *m));
    let lines = |s: &Value| -> Vec<[f64; 4]> {
        s["text"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(box_of)
            .filter(|b| !is_mark(*b))
            .collect()
    };
    let text = share(&|s| !lines(s).is_empty());
    let subs = share(&|s| lines(s).into_iter().any(is_subtitle));
    let luma = round3(mean(&of(&inside, "luma")).unwrap_or(0.0));
    let subject = subject_of(&inside, "faces", "face")
        .or_else(|| subject_of(&inside, "saliency", "saliency"));
    let moving_kind = {
        let flowing = of(moving, "motion");
        mean(&flowing).and_then(|speed| {
            if speed < STILL_SPEED {
                return Some("still");
            }
            let camera = mean(&of(moving, "camera"))?;
            Some(if camera >= CAMERA_SHARE * speed {
                "camera"
            } else {
                "subject"
            })
        })
    };
    let mut facts = json!({
        "start": start, "end": end, "motion": motion, "face": face, "luma": luma,
        "text": text, "subs": subs, "logo": 0.0,
        "subject": subject, "moving": moving_kind,
    });
    if let Some(figure) = figure_of(&inside) {
        facts["figure"] = figure;
    }
    facts
}

fn flags_of(shot: &Value) -> Vec<String> {
    shot["flags"]
        .as_array()
        .map(|f| f.iter().map(|v| text_of(Some(v))).collect())
        .unwrap_or_default()
}

pub(crate) fn clean_shot(shot: &Value) -> bool {
    flags_of(shot)
        .iter()
        .all(|f| TAG_ONLY.contains(&f.as_str()))
}

/// `compareShots`: clean shots first, then the best score, then the earliest.
fn compare_shots(a: &Value, b: &Value) -> std::cmp::Ordering {
    let score = |s: &Value| number(s.get("score")).unwrap_or(0.0);
    let start = |s: &Value| number(s.get("start")).unwrap_or(0.0);
    (!clean_shot(a))
        .cmp(&!clean_shot(b))
        .then(score(b).total_cmp(&score(a)))
        .then(start(a).total_cmp(&start(b)))
}

/// `rankShots` without an image model: flags, the base score, and the score as the base.
fn rank_shots(shots: Vec<Value>) -> Vec<Value> {
    let mut rows: Vec<Value> = shots
        .into_iter()
        .map(|mut shot| {
            let get = |key: &str| number(shot.get(key)).unwrap_or(0.0);
            let mut flags: Vec<&str> = Vec::new();
            if get("luma") < DARK_LUMA {
                flags.push("dark");
            }
            if get("text") >= TEXT_SHARE {
                flags.push("text");
            } else if get("subs") >= SUBTITLE_SHARE {
                flags.push("subtitles");
            }
            if get("end") - get("start") < SHORT_SECONDS {
                flags.push("short");
            }
            if get("logo") >= TEXT_SHARE {
                flags.push("logo");
            }
            let base = round3(
                0.5 * get("motion") + 0.3 * get("face") + 20.0 * (1.0 - get("text"))
                    - if flags.contains(&"logo") { 10.0 } else { 0.0 },
            );
            shot["flags"] = json!(flags);
            shot["base"] = json!(base);
            shot["score"] = json!(round1(base));
            shot
        })
        .collect();
    rows.sort_by(compare_shots);
    rows
}

/// Puts the shots that show the asked words first, when the best clean one clearly beats the rest
/// (each then carries its `match`). Answers the best and what it had to reach; None when the image
/// model did not compare them.
fn rank_by_match(rows: &mut [Value]) -> Option<(f64, f64)> {
    let near: Vec<(usize, f64)> = rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| Some((index, row["_near"].as_f64()?)))
        .collect();
    let values: Vec<f64> = near.iter().map(|(_, value)| *value).collect();
    let over = crate::film_words::over_mean(&values)?;
    let bar = round1(crate::film_words::match_bar(values.len()));
    let best = near
        .iter()
        .zip(&over)
        .filter(|((index, _), _)| clean_shot(&rows[*index]))
        .map(|(_, over)| round1(*over))
        .max_by(f64::total_cmp)?;
    if best >= bar {
        for ((index, _), over) in near.iter().zip(&over) {
            let row = &mut rows[*index];
            let base = number(row.get("base")).unwrap_or(0.0);
            row["match"] = json!(round1(*over));
            row["score"] = json!(round1(base + MATCH_WEIGHT * over));
        }
        rows.sort_by(compare_shots);
    }
    Some((best, bar))
}

fn overlap_of(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.1.min(b.1) - a.0.max(b.0)
}

/// `numberShots`: a shot that overlaps a saved shot keeps its number (and the joined range when
/// it overlaps nothing else); the new ones count on from the largest number, in time order.
fn number_shots(known: &[Value], shots: &[Value]) -> Vec<(u64, f64, f64)> {
    let range = |s: &Value| {
        (
            number(s.get("start")).unwrap_or(0.0),
            number(s.get("end")).unwrap_or(0.0),
        )
    };
    let shot_ranges: Vec<(f64, f64)> = shots.iter().map(range).collect();
    let known_ranges: Vec<(f64, f64)> = known.iter().map(range).collect();
    let mut pairs: Vec<(usize, usize, f64)> = Vec::new();
    for (index, shot) in shot_ranges.iter().enumerate() {
        for (at, old) in known_ranges.iter().enumerate() {
            let overlap = overlap_of(*shot, *old);
            let shorter = (shot.1 - shot.0).min(old.1 - old.0);
            if overlap > 0.0 && shorter > 0.0 && overlap / shorter >= SAME_RANGE {
                pairs.push((index, at, overlap));
            }
        }
    }
    pairs.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
    let mut out: Vec<Option<(u64, f64, f64)>> = vec![None; shots.len()];
    let mut used = std::collections::HashSet::new();
    for (index, at, _) in pairs {
        if out[index].is_some() || used.contains(&at) {
            continue;
        }
        let Some(n) = known[at]["n"].as_u64() else {
            continue;
        };
        let joined = (
            shot_ranges[index].0.min(known_ranges[at].0),
            shot_ranges[index].1.max(known_ranges[at].1),
        );
        let clear = shot_ranges
            .iter()
            .enumerate()
            .all(|(i, other)| i == index || overlap_of(joined, *other) <= TOUCH_SECONDS)
            && known_ranges
                .iter()
                .enumerate()
                .all(|(i, other)| i == at || overlap_of(joined, *other) <= TOUCH_SECONDS);
        let (start, end) = if clear { joined } else { shot_ranges[index] };
        out[index] = Some((n, start, end));
        used.insert(at);
    }
    let first = known
        .iter()
        .filter_map(|k| k["n"].as_u64())
        .max()
        .unwrap_or(0)
        + 1;
    let mut fresh: Vec<usize> = (0..shots.len()).filter(|i| out[*i].is_none()).collect();
    fresh.sort_by(|a, b| shot_ranges[*a].0.total_cmp(&shot_ranges[*b].0));
    for (n, index) in (first..).zip(fresh) {
        out[index] = Some((n, shot_ranges[index].0, shot_ranges[index].1));
    }
    out.into_iter()
        .map(|o| o.unwrap_or((0, 0.0, 0.0)))
        .collect()
}

// ---- the scan answer --------------------------------------------------------

/// `shotLine`: `F1.37 3:17.2-3:19.0 1.8s motion 82 light 140 face 40 (middle, 6% of frame)`.
pub(crate) fn shot_line(code: &str, shot: &Value) -> String {
    let start = number(shot.get("start")).unwrap_or(0.0);
    let end = number(shot.get("end")).unwrap_or(0.0);
    let moving = text_of(shot.get("moving"));
    let mut parts = vec![
        format!("{code}.{}", number(shot.get("n")).unwrap_or(0.0)),
        format!("{}-{}", stamp(start), stamp(end)),
        format!("{:.1}s", end - start),
        format!(
            "motion {}{}",
            number(shot.get("motion")).unwrap_or(0.0).round(),
            if moving.is_empty() {
                String::new()
            } else {
                format!(" {moving}")
            }
        ),
    ];
    if let Some(luma) = number(shot.get("luma")) {
        parts.push(format!("light {}", (luma * 255.0).round()));
    }
    let subject = shot.get("subject").filter(|s| s.is_object());
    let place = |s: &Value| {
        let b: Vec<f64> = s["box"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_f64)
            .collect();
        let share = number(s.get("share")).unwrap_or(0.0);
        if b.len() < 4 {
            return String::new();
        }
        format!(
            "({}, {}% of frame)",
            place_name(&b),
            (share * 100.0).round().max(1.0)
        )
    };
    let face_subject = subject.filter(|s| s["kind"] == "face");
    let face = number(shot.get("face"));
    if let Some(face) = face {
        parts.push(format!(
            "face {}{}",
            face.round(),
            face_subject
                .map(|s| format!(" {}", place(s)))
                .unwrap_or_default()
        ));
    }
    if let Some(subject) = subject
        && !(face_subject.is_some() && face.is_some())
    {
        let kind = if subject["kind"] == "face" {
            "face"
        } else {
            "salient"
        };
        parts.push(format!("{kind} {}", place(subject)));
    }
    // Its framing from the figure, else the face box (`framingOf`); drawn footage whose subject
    // mask was too large to be a figure says so, with its size.
    if let Some(framing) = crate::footage_shots::framing_of(shot) {
        parts.push(crate::footage_shots::framing_words(&framing));
    } else if shot.get("figure") == Some(&Value::Null)
        && let Some(cover) = number(shot.get("maskCover"))
    {
        parts.push(format!(
            "no figure read (mask covers {cover}% of the picture)"
        ));
    }
    if let Some(over) = number(shot.get("match")) {
        parts.push(format!("match {over:+.1}"));
    }
    let flags = flags_of(shot);
    if !flags.is_empty() {
        parts.push(flags.join(" "));
    }
    if shot["hasSubs"] == Value::Bool(true) {
        parts.push("has subtitles".to_string());
    }
    let says = text_of(shot.get("says"));
    if !says.is_empty() {
        parts.push(format!("says: \"{says}\""));
    }
    parts.join(" ")
}

/// What the captions (or listening here) told a scan: the answer, the words asked for, and how
/// many shots say them.
pub(crate) struct Heard {
    captions: crate::footage_words::Captions,
    said: String,
    hits: usize,
    no_captions_known: bool,
    /// Listening here was tried and could not be done: why.
    listen_why: Option<String>,
    /// The lines were heard here: seconds listened to, and seconds of the scan not listened to.
    local: Option<(u64, u64)>,
}

/// `heardLines`: the spoken lines with the shots each covers, or why there are none. A video
/// without captions is said so once; asked-for words say it every time.
fn heard_lines(code: &str, shots: &[Value], heard: Option<&Heard>) -> Vec<String> {
    use crate::footage_words::Captions;
    let Some(heard) = heard else {
        return Vec::new();
    };
    let said = if heard.said.is_empty() {
        String::new()
    } else {
        format!("\"{}\"", heard.said)
    };
    if let Some(why) = &heard.listen_why {
        return vec![format!(
            "{} listening here failed ({}), so {said} was not looked for: shots rank on the picture.",
            if matches!(heard.captions, Captions::Retry(_)) {
                "Captions could not be read now and"
            } else {
                "No captions, and"
            },
            short(&one_line(why), 140)
        )];
    }
    match &heard.captions {
        Captions::Retry(why) => {
            if said.is_empty() {
                Vec::new()
            } else {
                vec![format!(
                    "Captions could not be read now ({}), so {said} was not looked for.",
                    short(&one_line(why), 60)
                )]
            }
        }
        Captions::None => {
            if !said.is_empty() {
                vec![format!(
                    "No captions, so {said} was not looked for: shots rank on the picture."
                )]
            } else if heard.no_captions_known {
                Vec::new()
            } else {
                vec![format!(
                    "No captions on this video. {}",
                    crate::footage_spoken::LISTEN_HINT
                )]
            }
        }
        Captions::Lines { lang, auto, lines } => {
            let spoken = crate::footage_words::spoken_lines(lines, shots, &heard.said);
            let mut out = vec![crate::footage_words::lines_block(
                code,
                &spoken,
                lang,
                *auto,
                heard.local.is_some(),
            )];
            if !said.is_empty() && heard.hits == 0 {
                let here = heard.local.map_or(String::new(), |(listened, left)| {
                    let left = if left > 0 {
                        format!(", {left} s of the scan not listened to")
                    } else {
                        String::new()
                    };
                    format!(" (listened to {listened} s here{left})")
                });
                out.push(format!("Nobody says {said} in the scanned part{here}."));
            }
            out.into_iter().filter(|l| !l.is_empty()).collect()
        }
    }
}

/// `scanText`: what was looked at, the 12 best shots, the skips and the match word.
fn scan_text(candidate: &Value, scan: &Value, heard: Option<&Heard>, shown: &Shown) -> String {
    let code = text_of(candidate.get("code"));
    let looked: f64 = scan["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|w| number(w.get("end")).unwrap_or(0.0) - number(w.get("start")).unwrap_or(0.0))
        .sum();
    let shots = scan["shots"].as_array().map_or(&[][..], Vec::as_slice);
    let title = one_line(&text_of(candidate.get("title")));
    let seconds = number(candidate.get("seconds")).filter(|s| *s > 0.0);
    let mut lines = vec![format!(
        "{code} \"{}\" · scanned {}{} · {} shot{}{}:",
        short(
            if title.is_empty() {
                text_of(candidate.get("id"))
            } else {
                title
            }
            .as_str(),
            TITLE_SHOWN
        ),
        clock_of(looked),
        seconds
            .map(|s| format!(" of {}", clock_of(s)))
            .unwrap_or_default(),
        shots.len(),
        if shots.len() == 1 { "" } else { "s" },
        if shown.view.shots.len() > SHOTS_SHOWN {
            format!(", best {SHOTS_SHOWN}")
        } else {
            String::new()
        }
    )];
    if scan["partial"].is_object() {
        let time = |key: &str| clock_of(number(scan["partial"].get(key)).unwrap_or(0.0));
        lines.push(if scan["partial"]["looked"] == scan["partial"]["of"] {
            "Not finished: every shot is measured, not yet compared with the words. Send the same call again: it goes on from there.".to_string()
        } else {
            format!(
                "Not finished: {} of {} measured, and these shots are from that part. Send the same call again: it goes on from there.",
                time("looked"),
                time("of")
            )
        });
    }
    if !shown.view.line.is_empty() {
        lines.push(shown.view.line.clone());
    }
    lines.extend(
        shown
            .view
            .shots
            .iter()
            .take(SHOTS_SHOWN)
            .map(|s| shot_line(&code, s)),
    );
    let skipped = &scan["skipped"];
    let names = [
        ("text", "text"),
        ("subtitles", "subtitles"),
        ("dark", "dark"),
        ("repeats", "repeats"),
        ("short", "under 0.4 s"),
    ];
    let parts: Vec<String> = names
        .iter()
        .filter_map(|(key, name)| {
            let n = skipped[*key].as_u64().unwrap_or(0);
            (n > 0).then(|| format!("{n} {name}"))
        })
        .collect();
    if !parts.is_empty() {
        lines.push(format!("Skipped: {}.", parts.join(", ")));
    }
    let marks = marks_line(scan["marks"].as_array().map_or(&[][..], Vec::as_slice));
    if !marks.is_empty() {
        lines.push(marks);
    }
    let drawn = scan["drawn"] == Value::Bool(true);
    if drawn {
        lines.push("Faces: not read on drawn footage.".to_string());
    }
    let want = text_of(scan.get("want"));
    let best = number(scan.get("matchBest")).zip(number(scan.get("matchBar")));
    if !want.is_empty() && !scan["partial"].is_object() && scan["matchShown"] != Value::Bool(true) {
        let faces = if drawn { "" } else { ", faces" };
        lines.push(match best {
            Some((best, bar)) => format!(
                "No visual match for \"{want}\" (closest {best:+.1}, a match needs {bar:+.1}): shots rank on motion{faces} and clean frames."
            ),
            None => format!(
                "The image model did not run, so \"{want}\" was not looked for: shots rank on motion{faces} and clean frames. {}",
                text_of(scan.get("modelWhy"))
            ).trim_end().to_string(),
        });
    }
    if !shots.is_empty() {
        lines.push(format!("Stills: look {{mode:\"source\", ref:\"{code}\"}}"));
    }
    if let Some(need) = shown.need.as_ref().filter(|n| n.shots > 0) {
        lines.push(crate::footage_needs::need_line(need));
    }
    lines.extend(heard_lines(&code, shots, heard));
    lines.join("\n")
}

fn finished_answer(
    candidate: &Value,
    scan: &Value,
    reused: bool,
    listed: &[Value],
    heard: Option<&Heard>,
    shown: &Shown,
) -> ToolResponse {
    let code = text_of(candidate.get("code"));
    let shots = scan["shots"].as_array().map_or(&[][..], Vec::as_slice);
    let mut lines = Vec::new();
    if reused {
        lines.push(format!(
            "{code}: {REUSED_LINE} (its scan is saved here, nothing downloaded)."
        ));
    }
    lines.push(scan_text(candidate, scan, heard, shown));
    lines.push(scanned_line(listed));
    lines.push(shown.picture.clone());
    let data_shots: Vec<Value> = shown
        .view
        .shots
        .iter()
        .take(SHOTS_SHOWN)
        .map(|s| {
            let mut row = json!({
                "n": s["n"], "start": s["start"], "end": s["end"], "motion": s["motion"],
                "face": s["face"], "match": s["match"], "flags": s["flags"],
            });
            if let Some(luma) = number(s.get("luma")) {
                row["light"] = json!((luma * 255.0).round());
            }
            if s["subject"].is_object() {
                row["subject"] = s["subject"].clone();
            }
            if s["moving"].is_string() {
                row["moving"] = s["moving"].clone();
            }
            if s["figure"].is_object() {
                row["figure"] = json!({ "box": s["figure"]["box"],
                    "by": s["figure"].get("by").cloned().unwrap_or_else(|| json!("body")) });
            } else if s["figure"].is_null()
                && s.get("figure").is_some()
                && let Some(cover) = number(s.get("maskCover"))
            {
                row["maskCover"] = json!(cover);
            }
            if let Some(framing) = crate::footage_shots::framing_of(s) {
                row["scale"] = json!(framing.scale);
                row["height"] = json!((framing.height * 100.0).round());
                row["room"] = json!((framing.room * 100.0).round());
            }
            if s["says"].is_string() {
                row["says"] = s["says"].clone();
            }
            for key in ["said", "hasSubs"] {
                if s[key] == Value::Bool(true) {
                    row[key] = json!(true);
                }
            }
            row
        })
        .collect();
    let id = crate::footage_scans::scan_id_of(&text_of(candidate.get("id"))).to_string();
    // The import of the best clean shots (`importPicks`), else the next video to scan; a line
    // that says the asked words imports that line's stretch first.
    // With a song: every clean shot listed, up to 1.5 times what it needs (at most 12).
    let most = shown
        .need
        .as_ref()
        .map_or(crate::footage_take::IMPORT_PICKS, |need| {
            SHOTS_SHOWN.min(crate::footage_take::IMPORT_PICKS.max(need.import))
        });
    let picks: Vec<Value> = shown
        .view
        .shots
        .iter()
        .filter(|s| clean_shot(s))
        .take(most)
        .map(|s| s["n"].clone())
        .collect();
    let spoken = match heard.map(|h| (&h.captions, h)) {
        Some((crate::footage_words::Captions::Lines { lines, .. }, h)) => {
            crate::footage_words::spoken_lines(lines, shots, &h.said)
        }
        _ => Vec::new(),
    };
    let next = if let Some(hit) = spoken.iter().find(|line| line.hit) {
        crate::footage_words::import_line_call(&code, hit, number(candidate.get("seconds")))
    } else if picks.is_empty() {
        listed
            .iter()
            .find(|c| text_of(c.get("code")) != code && !is_scanned(c))
            .map_or_else(search_call, |n| scan_call(&text_of(n.get("code"))))
    } else {
        crate::footage_take::import_call(&code, &picks)
    };
    let mut data = json!({
        "code": code, "id": id, "shots": data_shots,
        "matchShown": scan["matchShown"] == Value::Bool(true),
    });
    if !shown.view.line.is_empty() {
        data["listed"] = json!(shown.view.shots.len());
    }
    if scan["drawn"] == Value::Bool(true) {
        data["drawn"] = json!(true);
    }
    if let Some(need) = &shown.need {
        data["song"] = crate::footage_needs::song_data(need, &shown.want);
    }
    let marks = scan["marks"].as_array().map_or(&[][..], Vec::as_slice);
    if !marks.is_empty() {
        data["logo"] = json!(mark_places(marks));
        data["marks"] = marks
            .iter()
            .map(|m| json!({ "where": m["where"], "box": m["box"] }))
            .collect();
    }
    if let Some((crate::footage_words::Captions::Lines { lang, auto, .. }, heard)) =
        heard.map(|h| (&h.captions, h))
    {
        let mut captions = json!({ "lang": lang, "auto": auto });
        if heard.local.is_some() {
            captions["local"] = json!(true);
        }
        if !heard.said.is_empty() {
            captions["said"] = json!(heard.said);
            captions["hits"] = json!(heard.hits);
        }
        data["captions"] = captions;
        data["lines"] = spoken
            .iter()
            .map(|line| {
                let mut row = json!({ "start": line.start, "end": line.end, "text": line.text,
                    "shots": line.shots });
                if let Some(gloss) = &line.gloss {
                    row["gloss"] = json!(gloss);
                }
                if line.hit {
                    row["said"] = json!(true);
                }
                row
            })
            .collect();
    }
    ToolResponse::ok(
        data,
        lines
            .into_iter()
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .with_next(next)
}

async fn scan(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let asked_text = one_line(&text_of(input.get("scan")));
    if asked_text.eq_ignore_ascii_case("all") {
        if input.get("like").is_some_and(|v| !v.is_null()) {
            return Ok(refuse(
                "unavailable",
                "like {ref, t} ranks shots by picture likeness with the image model's kept shot pictures, which this kino does not keep; filter and sort work.",
                Some(call_text(
                    "library",
                    &[
                        ("topic", json!("footage")),
                        ("scan", json!("all")),
                        ("sort", json!("size")),
                    ],
                )),
            ));
        }
        return crate::footage_shots::scan_all(svc, project_id, input).await;
    }
    let Some(asked) = parse_ref(&asked_text) else {
        let records = svc.media().read_all_records()?;
        let record =
            crate::look_frames::record_named_with_footage(&records, project_id, &asked_text, None);
        let Some(record) = record else {
            return Ok(refuse(
                "bad_input",
                format!(
                    "scan is \"top\", a code such as F1, yt:<id> or an imported file's name; \"{}\" is none of these.",
                    short(&asked_text, 40)
                ),
                Some(scan_call("top")),
            ));
        };
        let words = |want: String| {
            let fields = [
                ("topic", json!("footage")),
                ("scan", json!(asked_text)),
                ("want", json!(want)),
            ];
            call_text("library", &fields)
        };
        let want = short(&one_line(&text_of(input.get("want"))), 160);
        if want.is_empty() {
            return Ok(refuse(
                "bad_input",
                "An imported file is searched by words: say in want what the camera sees.",
                Some(words("<who or what is in the picture>".into())),
            ));
        }
        let repeat = words(want.clone());
        return crate::film_words::find(svc, record, &want, repeat).await;
    };
    let footage = footage_of(&svc.agent_state().read(project_id).await?);
    let mut candidate = find_candidate(&footage, &asked);
    // A YouTube id not in the list joins it (the agent or the person found it elsewhere).
    let mut joined = None;
    if candidate.is_none()
        && let Ref::Id(id) = &asked
    {
        let video_id = id.trim_start_matches("clip:yt-").to_string();
        let mut grown = footage.clone();
        let entry = json!({
            "id": id, "source": "youtube", "videoId": video_id, "title": "",
            "page": format!("https://www.youtube.com/watch?v={video_id}"), "license": "unknown",
        });
        add_candidates(&mut grown, std::slice::from_ref(&entry));
        grown["order"] = footage["order"].clone();
        candidate = find_candidate(&grown, &asked);
        joined = candidate.clone();
    }
    let Some(candidate) = candidate else {
        let list = candidates_of(&footage);
        if list.is_empty() {
            return Ok(refuse(
                "not_found",
                "No footage found yet: search first.",
                Some(search_call()),
            ));
        }
        let codes: Vec<String> = list.iter().map(|e| text_of(e.get("code"))).collect();
        return Ok(refuse(
            "not_found",
            format!(
                "{asked_text} is not one of this video's footage candidates ({}).",
                codes.join(", ")
            ),
            Some(list_call()),
        ));
    };
    let code = text_of(candidate.get("code"));
    let candidate_id = text_of(candidate.get("id"));
    let want = match input.get("want").filter(|v| !v.is_null()) {
        Some(w) => short(&one_line(&text_of(Some(w))), 160),
        None => text_of(footage.get("want")),
    };
    let from = given_time(input.get("from")).cloned();
    let to = given_time(input.get("to")).cloned();
    let whole = input.get("whole") == Some(&Value::Bool(true));
    let id = crate::footage_scans::scan_id_of(&candidate_id).to_string();
    let data_dir = svc.config().data_dir.clone();
    let plain = from.is_none() && to.is_none() && !whole;
    // The same call again (`repeat`): the words, the stretch, filter and sort as asked.
    let repeat = {
        let mut fields = vec![("topic", json!("footage")), ("scan", json!(code))];
        if input.get("want").is_some() {
            fields.push(("want", json!(want)));
        }
        if let Some(said) = input.get("said") {
            fields.push((
                "said",
                json!(short(&one_line(&text_of(Some(said))), SAID_SHOWN)),
            ));
        }
        if !plain {
            fields.push(("from", input.get("from").cloned().unwrap_or(Value::Null)));
            fields.push(("to", input.get("to").cloned().unwrap_or(Value::Null)));
            if whole {
                fields.push(("whole", json!(true)));
            }
        }
        for key in ["filter", "sort"] {
            if let Some(value) = input.get(key) {
                fields.push((key, value.clone()));
            }
        }
        call_text("library", &fields)
    };
    // A scan saved before with the same words answers at once.
    let saved = plain
        .then(|| crate::footage_scans::read_scan(&data_dir, &id))
        .flatten()
        .filter(|s| {
            s.get("version").and_then(Value::as_u64) == Some(crate::footage_scans::SCAN_VERSION)
                && text_of(s.get("want")) == want
                && s.get("partial").is_none()
                && !can_rank_now(s, &data_dir)
        });
    let (mut result, reused) = if let Some(saved) = saved {
        ((*saved).clone(), true)
    } else {
        if crate::inspire::is_offline(svc) {
            return Ok(refuse("offline", OFFLINE, None));
        }
        let key = format!(
            "{id}\n{}",
            json!({ "want": want, "from": from, "to": to, "whole": whole })
        );
        let job = {
            let mut scans = SCANS.lock().unwrap_or_else(|e| e.into_inner());
            scans.retain(|_, job| {
                let lately = (job.finished.lock())
                    .map_or(true, |f| f.is_none_or(|at| at.elapsed() < RESULT_KEEP));
                let old = |done: &Option<Result<Value, Failure>>| matches!(done, Some(Ok(scan)) if can_rank_now(scan, &data_dir));
                lately && !old(&job.done.borrow())
            });
            if let Some(job) = scans.get(&key) {
                Arc::clone(job)
            } else {
                let (done, _) = tokio::sync::watch::channel(None);
                let job = Arc::new(Job {
                    part: Mutex::new(None),
                    progress: Mutex::new(
                        "Starting: reading the video's length, chapters and most-replayed parts."
                            .into(),
                    ),
                    done,
                    finished: Mutex::new(None),
                });
                scans.insert(key.clone(), Arc::clone(&job));
                let keep: Vec<String> = candidates_of(&footage)
                    .iter()
                    .filter(|c| c.get("note").is_some() || c.get("imported").is_some())
                    .map(|c| crate::footage_scans::scan_id_of(&text_of(c.get("id"))).to_string())
                    .collect();
                let ask = ScanAsk {
                    config: svc.config().clone(),
                    command: crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref()),
                    id: id.clone(),
                    video_id: text_of(candidate.get("videoId")),
                    title: text_of(candidate.get("title")),
                    want: want.clone(),
                    from: from.clone(),
                    to: to.clone(),
                    whole,
                    keep,
                    until: crate::background::ends_with_call()
                        .then(|| Instant::now() + Duration::from_secs(COMMAND_SECONDS)),
                };
                let running = Arc::clone(&job);
                crate::background::spawn(async move {
                    let result = scan_video(ask, Arc::clone(&running)).await;
                    *running.finished.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Instant::now());
                    running.done.send_replace(Some(result));
                });
                job
            }
        };
        let mut done = job.done.subscribe();
        let waited = tokio::time::timeout(
            crate::background::patience(FOOTAGE_WAIT),
            done.wait_for(Option::is_some),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|r| r.clone())
        .or_else(|| {
            let part = job.part.lock().unwrap_or_else(|e| e.into_inner());
            part.clone().map(Ok)
        });
        // What stopped before the end is told once: the same call starts it again.
        let stopped = job.finished.lock().is_ok_and(|at| at.is_some());
        if stopped
            && waited.as_ref().is_some_and(|told| {
                told.as_ref()
                    .map_or(true, |scan| scan["partial"].is_object())
            })
        {
            SCANS.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        }
        let Some(waited) = waited else {
            let progress = job
                .progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(entry) = joined.clone() {
                save_joined(svc, project_id, entry).await?;
            }
            return Ok(ToolResponse::ok(
                json!({ "scanning": code }),
                format!(
                    "{code} is still scanning. {progress}\nSend the same call again: it joins this scan and waits for it."
                ),
            )
            .with_next(repeat));
        };
        match waited {
            Ok(scan) => (scan, false),
            Err(Failure::Later(done)) => {
                if let Some(entry) = joined.clone() {
                    save_joined(svc, project_id, entry).await?;
                }
                return Ok(ToolResponse::ok(
                    json!({ "scanning": code }),
                    format!(
                        "{code} is not scanned yet. {done}\nSend the same call again: it goes on from there."
                    ),
                )
                .with_next(repeat));
            }
            Err(failure) => {
                return scan_failed(svc, project_id, &footage, &code, failure).await;
            }
        }
    };
    // What is said (captions, kept once per video): each shot gets `says`, and shots that say the
    // asked words go first. A video without captions is no error.
    let said_given = input.get("said").is_some_and(|v| !v.is_null());
    let said = if said_given {
        short(&one_line(&text_of(input.get("said"))), SAID_SHOWN)
    } else {
        text_of(footage.get("said"))
    };
    let partial = result["partial"].is_object();
    let heard = if partial || text_of(candidate.get("source")) == "commons" {
        None
    } else {
        let mut captions = crate::footage_words::captions(svc, &candidate).await;
        let no_captions = matches!(captions, crate::footage_words::Captions::None);
        let mut listen_why = None;
        let mut local = None;
        // No captions (or none readable now) and words asked for: listen to the scanned stretch
        // here (footage_spoken.rs), bounded and kept per video. A long listen answers with a
        // repeat call.
        let no_lines = match &captions {
            crate::footage_words::Captions::Lines { lines, .. } => lines.is_empty(),
            _ => true,
        };
        if !said.is_empty() && no_lines {
            let windows: Vec<(f64, f64)> = result["windows"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|w| Some((number(w.get("start"))?, number(w.get("end"))?)))
                .collect();
            match crate::footage_spoken::spoken(
                svc,
                &candidate,
                &windows,
                crate::background::patience(FOOTAGE_WAIT),
            )
            .await
            {
                None => {
                    if let Some(entry) = joined.clone() {
                        save_joined(svc, project_id, entry).await?;
                    }
                    return Ok(ToolResponse::ok(
                        json!({ "listening": code }),
                        format!(
                            "{code} has no captions; listening to the scanned part for \"{said}\" on this computer, still going.\nSend the same call again: it joins the listening and waits for it."
                        ),
                    )
                    .with_next(repeat));
                }
                Some(crate::footage_spoken::Spoken::None(why)) => listen_why = Some(why),
                Some(crate::footage_spoken::Spoken::Heard {
                    lang,
                    lines,
                    listened,
                    left,
                }) => {
                    captions = crate::footage_words::Captions::Lines {
                        lang,
                        auto: true,
                        lines,
                    };
                    local = Some((listened, left));
                }
            }
        }
        let (shots, hits) = match &captions {
            crate::footage_words::Captions::Lines { lines, .. } => {
                crate::footage_words::apply_said(
                    result["shots"].as_array().map_or(&[][..], Vec::as_slice),
                    lines,
                    &said,
                )
            }
            _ => (Vec::new(), 0),
        };
        if !shots.is_empty() {
            result["shots"] = json!(shots);
        }
        Some((
            Heard {
                captions,
                said: said.clone(),
                hits,
                no_captions_known: candidate["noCaptions"] == Value::Bool(true),
                listen_why,
                local,
            },
            no_captions,
        ))
    };
    let no_captions = heard.as_ref().is_some_and(|h| h.1);
    let heard = heard.map(|h| h.0);
    let summary = scan_summary(&id, &result);
    let entry = joined.unwrap_or_else(|| candidate.clone());
    let want_given = input.get("want").is_some_and(|v| !v.is_null());
    let want_saved = want.clone();
    let said_saved = said.clone();
    let after = svc
        .agent_state()
        .update(project_id, move |state| {
            let mut footage = footage_of(state);
            let list = footage["candidates"].as_array_mut().expect("candidates");
            let at = list.iter().position(|e| e.get("id") == entry.get("id"));
            let at = at.unwrap_or_else(|| {
                list.push(entry.clone());
                list.len() - 1
            });
            list[at]["scan"] = summary;
            if no_captions {
                list[at]["noCaptions"] = json!(true);
            }
            if let Some(n) = text_of(entry.get("code"))
                .trim_start_matches('F')
                .parse::<u64>()
                .ok()
                .filter(|n| footage["next"].as_u64().unwrap_or(1) <= *n)
            {
                footage["next"] = json!(n + 1);
            }
            if want_given {
                footage["want"] = json!(want_saved);
            }
            if said_given {
                footage["said"] = json!(said_saved);
            }
            state.extra.insert("footage".into(), footage.clone());
            footage
        })
        .await?;
    let listed = listed_in_order(&after);
    // filter and sort narrow the listing (and so the import call) to the shots asked for; with no
    // line heard, speech is unknown, never "nobody speaks" (`unmeasuredOf`).
    let heard_any = matches!(
        heard.as_ref().map(|h| &h.captions),
        Some(crate::footage_words::Captions::Lines { lines, .. }) if !lines.is_empty()
    );
    let view = crate::footage_shots::narrow_shots(
        result["shots"].as_array().map_or(&[][..], Vec::as_slice),
        input.get("filter"),
        input.get("sort"),
        &crate::footage_shots::unmeasured_of(&result, heard_any),
    );
    // Before the board: whether any scanned shot so far shows a face and a figure together.
    let mut scans = vec![crate::footage_shots::SavedScan {
        candidate: candidate.clone(),
        scan: Arc::new(result.clone()),
    }];
    scans.extend(
        crate::footage_shots::saved_scans(svc, &after)
            .into_iter()
            .filter(|s| s.candidate.get("id") != candidate.get("id")),
    );
    let picture = crate::footage_shots::face_and_place_line(&scans, &want, true);
    // The video's song, when it has one: how many shots it needs, and an import of up to 1.5x.
    let need = crate::footage_needs::song_needs(svc, project_id).await;
    let answer = finished_answer(
        &candidate,
        &result,
        reused,
        &listed,
        heard.as_ref(),
        &Shown {
            view,
            need,
            picture,
            want,
        },
    );
    Ok(if partial {
        answer.with_next(repeat)
    } else {
        answer
    })
}

/// What the scan answer lists beyond the scan: the narrowed shots, the song's need and the
/// face-and-place line.
struct Shown {
    view: crate::footage_shots::View,
    need: Option<crate::footage_needs::Need>,
    picture: String,
    want: String,
}

async fn save_joined(svc: &AgentService, project_id: &str, entry: Value) -> Result<(), AgentError> {
    svc.agent_state()
        .update(project_id, move |state| {
            let mut footage = footage_of(state);
            let list = footage["candidates"].as_array_mut().expect("candidates");
            if !list.iter().any(|e| e.get("id") == entry.get("id")) {
                list.push(entry.clone());
                if let Ok(n) = text_of(entry.get("code"))
                    .trim_start_matches('F')
                    .parse::<u64>()
                {
                    footage["next"] = json!(footage["next"].as_u64().unwrap_or(1).max(n + 1));
                }
                state.extra.insert("footage".into(), footage);
            }
        })
        .await?;
    Ok(())
}

/// `scanFailure`, and an unplayable video dropped from the list.
async fn scan_failed(
    svc: &AgentService,
    project_id: &str,
    footage: &Value,
    code: &str,
    failure: Failure,
) -> Result<ToolResponse, AgentError> {
    match failure {
        Failure::Unplayable(reason) => {
            let next = next_candidate(footage, code);
            let dropped = code.to_string();
            svc.agent_state()
                .update(project_id, move |state| {
                    let mut footage = footage_of(state);
                    if let Some(list) = footage["candidates"].as_array_mut() {
                        list.retain(|e| text_of(e.get("code")) != dropped);
                    }
                    let order: Vec<String> = order_of(&footage)
                        .into_iter()
                        .filter(|c| *c != dropped)
                        .collect();
                    footage["order"] = json!(order);
                    state.extra.insert("footage".into(), footage);
                })
                .await?;
            let next_code = next.as_ref().map(|n| text_of(n.get("code")));
            Ok(ToolResponse::ok(
                json!({ "dropped": code, "reason": reason }),
                format!(
                    "{code} cannot play from here ({reason}). Dropped{}",
                    next_code
                        .as_ref()
                        .map_or_else(|| ".".to_string(), |n| format!("; {n} is next."))
                ),
            )
            .with_next(next_code.map_or_else(search_call, |n| scan_call(&n))))
        }
        Failure::Later(why) => Ok(refuse("failed", why, Some(scan_call(code)))),
        Failure::Failed(why) if why == BOT_CHECK => Ok(refuse(
            "bot_check",
            BOT_CHECK_ANSWER,
            Some(call_text(
                "library",
                &[
                    ("topic", json!("footage")),
                    ("search", json!("<subject> <scene words>")),
                    ("source", json!("commons")),
                ],
            )),
        )),
        Failure::Failed(why) if why == NO_YTDLP || why == NO_JS_RUNTIME => {
            Ok(refuse("failed", why, None))
        }
        Failure::Failed(why) => {
            // With no other clip listed, one YouTube turned down is worth asking for again.
            let alone = || match why == crate::ref_fetch::YOUTUBE_REFUSED {
                true => scan_call(code),
                false => search_call(),
            };
            let next = next_candidate(footage, code)
                .map_or_else(alone, |n| scan_call(&text_of(n.get("code"))));
            Ok(refuse(
                "failed",
                format!(
                    "{code} could not be scanned: {}",
                    short(&one_line(&why), 200)
                ),
                Some(next),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_scan_that_runs_out_of_time_answers_its_part_and_goes_on_from_there() {
        let dir = std::env::temp_dir().join(format!("kino-long-scan-{}", uuid::Uuid::new_v4()));
        let windows = [Window {
            start: 0.0,
            end: 100.0,
        }];
        let work = work_folder(&dir, "yt-long", &windows).expect("work folder");
        // 100 s: gray for 30 s, then white.
        let made = crate::footage_take::ffmpeg_command()
            .args(["-f", "lavfi", "-i", "color=c=gray:s=64x36:r=5:d=30"])
            .args(["-f", "lavfi", "-i", "color=c=white:s=64x36:r=5:d=70"])
            .args(["-filter_complex", "[0][1]concat=n=2:v=1:a=0"])
            .args(["-pix_fmt", "yuv420p"])
            .arg(work.join("scan.0.mp4"))
            .status();
        assert!(made.is_ok_and(|status| status.success()));
        let files = downloaded(&work, &windows);
        assert_eq!(files.len(), 1);
        let mut ask = ScanAsk {
            config: crate::types::ServiceConfig::new(dir.clone()),
            command: PathBuf::new(),
            id: "yt-long".into(),
            video_id: "long".into(),
            title: String::new(),
            want: String::new(),
            from: None,
            to: None,
            whole: true,
            keep: Vec::new(),
            until: Some(Instant::now()),
        };
        let job = Job {
            part: Mutex::new(None),
            progress: Mutex::new(String::new()),
            done: tokio::sync::watch::channel(None).0,
            finished: Mutex::new(None),
        };
        let ends = |scan: &Value| -> Vec<Value> {
            let mut shots = scan["shots"].as_array().cloned().unwrap_or_default();
            shots.sort_by_key(|s| s["n"].as_u64());
            shots.iter().map(|s| s["end"].clone()).collect()
        };
        // Three shots compared with the words: one is far nearer, and leads with its match.
        let shot = |start: f64, near: f64| json!({ "start": start, "end": start + 2.0, "motion": 50, "luma": 0.5, "_near": near });
        let mut rows = rank_shots(vec![shot(0.0, 0.1), shot(2.0, 0.1), shot(4.0, 0.3)]);
        assert_eq!(rank_by_match(&mut rows), Some((1.4, 1.3)));
        assert_eq!(
            (&rows[0]["start"], &rows[0]["match"]),
            (&json!(4.0), &json!(1.4))
        );
        let part = measure_films(&ask, &job, "Long", &files, true).await;
        let part = part.unwrap_or_else(|_| panic!("a part"));
        assert_eq!(part["partial"], json!({ "looked": 60.0, "of": 100.0 }));
        assert_eq!(part["windows"], json!([{ "start": 0.0, "end": 60.0 }]));
        assert_eq!(ends(&part), [json!(30.0)]);
        ask.until = None;
        let all = measure_films(&ask, &job, "Long", &files, true).await;
        let all = all.unwrap_or_else(|_| panic!("the whole"));
        assert_eq!(all.get("partial"), None);
        assert_eq!(all["windows"], json!([{ "start": 0.0, "end": 100.0 }]));
        assert_eq!(ends(&all), [json!(30.0), json!(100.0)]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
