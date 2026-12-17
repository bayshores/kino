//! What is said in a found video (`backend/footage-finder/words.mjs`, and index.mjs `captions`),
//! so an agent can pick a shot or a line by its words and not only by its picture.
//!
//! 1. `captions`: one video's caption file through yt-dlp (subtitles only, no video), behind the
//!    YouTube job lock, one fetch at a time. Uploaded captions first (the computer's language, then
//!    English); a video without them asks for the auto captions of its own spoken language
//!    ("<lang>-orig", never a machine translation). Kept per video in
//!    `<data>/footage/captions/<video id>.json` for 30 days (lines, or that the video has none); an
//!    answer that says YouTube could not be asked now is remembered 15 minutes in memory instead,
//!    so a rate limit is not pushed on. The folder keeps at most 500 files and 20 MB: the oldest go
//!    first (the original keeps every file 30 days).
//! 2. `parse_captions`: a WebVTT file as lines in seconds; the rolling repeats of auto captions
//!    are dropped.
//! 3. The pure half the scan and import answers use: which lines a shot or a clip holds, whether
//!    words are said, and the list of spoken lines with the shots each covers.
//!
//! Words are matched lowercased by letters and digits, accents folded as the original does (NFKD,
//! then the combining marks U+0300 to U+036F dropped), so "cafe" finds "Café". Lines heard on this
//! computer (footage_spoken.rs) in another language also match by their machine gloss.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{Value, json};

use crate::AgentService;
use crate::footage_finder::{
    TempFolder, is_video_id, number, one_line, round_to, runtime_args, short, text_of, ytdlp_args,
};
use crate::ref_fetch::{BOT_CHECK, NO_JS_RUNTIME};

/// A shot or a clip shares at least this many seconds with a line to hold it (`MIN_OVERLAP_SECONDS`).
const MIN_OVERLAP_SECONDS: f64 = 0.1;
/// A line is cut to this many characters in an answer (`SAYS_SHOWN`).
const SAYS_SHOWN: usize = 60;
/// An import answer says what a clip says only when the clip runs this long (`SAYS_MIN_SECONDS`).
pub(crate) const SAYS_MIN_SECONDS: f64 = 1.5;
/// Lines listed at the end of a scan answer (`LINES_SHOWN`).
const LINES_SHOWN: usize = 8;
/// How long a video's kept captions answer (`CAPTIONS_KEEP_MS`).
const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How long an answer that YouTube could not be asked is remembered (`CAPTIONS_RETRY_MS`).
const RETRY: Duration = Duration::from_secs(15 * 60);
/// The most one caption request may take.
const FETCH_SECONDS: u64 = 90;
/// Most files and bytes the captions folder keeps; the oldest go first.
const FILES_MOST: usize = 500;
const BYTES_MOST: u64 = 20 * 1024 * 1024;

/// One caption line, in seconds of the video.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// Whisper's English for a line heard here in another language (never on YouTube captions).
    pub gloss: Option<String>,
}

/// A video's captions: its lines, none, or none readable now (`retry`, with why).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Captions {
    Lines {
        lang: String,
        auto: bool,
        lines: Vec<Line>,
    },
    None,
    Retry(String),
}

impl Captions {
    pub(crate) fn lines(&self) -> &[Line] {
        match self {
            Captions::Lines { lines, .. } => lines,
            _ => &[],
        }
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("footage_words pattern")
}

static CUE_TIME: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^\s*(?:(\d+):)?(\d{1,2}):(\d{2})[.,](\d{1,3})\s+-->\s+(?:(\d+):)?(\d{1,2}):(\d{2})[.,](\d{1,3})",
    )
});
static BLOCKS: LazyLock<Regex> = LazyLock::new(|| re(r"\n{2,}"));
static TAG: LazyLock<Regex> = LazyLock::new(|| re(r"<[^>]*>"));
static ENTITY: LazyLock<Regex> =
    LazyLock::new(|| re(r"&(?:amp|lt|gt|quot|apos|nbsp|lrm|rlm|#39);"));
static CAPTION_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"^cap\.[^.]+\.(.+)\.vtt$"));
static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| re(r"[^\p{L}\p{N}]+"));
static UNSPACED: LazyLock<Regex> =
    LazyLock::new(|| re(r"[\p{Han}\p{Hiragana}\p{Katakana}\p{Thai}\p{Lao}\p{Khmer}\p{Myanmar}]"));

fn round1(value: f64) -> f64 {
    round_to(value, 1)
}

/// `clockOf` (words.mjs): whole seconds, "0:41".
fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

/// A JSON number as the original prints it: 3 for 3.0.
pub(crate) fn js_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// `defaultLanguages`: the computer's own language, then English.
pub(crate) fn default_languages() -> Vec<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|key| std::env::var(key).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default();
    let own = locale.split(['-', '_']).next().unwrap_or("").to_lowercase();
    let mut out = Vec::new();
    if (2..=3).contains(&own.len()) && own.bytes().all(|b| b.is_ascii_lowercase()) {
        out.push(own);
    }
    if !out.iter().any(|l| l == "en") {
        out.push("en".to_string());
    }
    out
}

// ---- parsing -----------------------------------------------------------------------------

fn clean_row(row: &str) -> String {
    let plain = TAG.replace_all(row, "");
    let plain = ENTITY.replace_all(&plain, |caps: &regex::Captures| {
        match &caps[0] {
            "&amp;" => "&",
            "&lt;" => "<",
            "&gt;" => ">",
            "&quot;" => "\"",
            "&#39;" | "&apos;" => "'",
            "&nbsp;" => " ",
            _ => "",
        }
        .to_string()
    });
    one_line(&plain)
}

fn cue_seconds(caps: &regex::Captures, at: usize) -> f64 {
    let part = |i: usize| caps.get(i).map_or("", |m| m.as_str());
    let hours: f64 = part(at).parse().unwrap_or(0.0);
    let minutes: f64 = part(at + 1).parse().unwrap_or(0.0);
    let whole: f64 = part(at + 2).parse().unwrap_or(0.0);
    let fraction: f64 = format!("{:0<3}", part(at + 3)).parse().unwrap_or(0.0);
    hours * 3600.0 + minutes * 60.0 + whole + fraction / 1000.0
}

/// `parseCaptions`: a WebVTT file as lines in time order. A cue's first row that repeats the last
/// row of the cue before it is dropped, and so is a cue under 0.05 s; a line the same as the one
/// before it that starts within 0.5 s of its end is joined to it.
pub(crate) fn parse_captions(text: &str) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut previous_last: Option<String> = None;
    let text = text.replace('\r', "");
    for block in BLOCKS.split(&text) {
        let rows: Vec<&str> = block.split('\n').collect();
        let Some(at) = rows.iter().position(|row| row.contains("-->")) else {
            continue;
        };
        let Some(time) = CUE_TIME.captures(rows[at]) else {
            continue;
        };
        let start = cue_seconds(&time, 1);
        let end = cue_seconds(&time, 5);
        let body: Vec<String> = rows[at + 1..]
            .iter()
            .map(|row| clean_row(row))
            .filter(|row| !row.is_empty())
            .collect();
        let carried: &[String] = if body.len() > 1 && Some(&body[0]) == previous_last.as_ref() {
            &body[1..]
        } else {
            &body
        };
        let words = carried.join(" ");
        if let Some(last) = body.last() {
            previous_last = Some(last.clone());
        }
        if words.is_empty() || end - start < 0.05 || end <= start {
            continue;
        }
        match lines.last_mut() {
            Some(last) if last.text == words && start - last.end <= 0.5 => {
                last.end = last.end.max(end);
            }
            _ => lines.push(Line {
                start: round_to(start, 3),
                end: round_to(end, 3),
                text: words,
                gloss: None,
            }),
        }
    }
    lines
}

// ---- fetching ----------------------------------------------------------------------------

/// `captionArgs`: the yt-dlp arguments that write one video's captions (no video) into `folder`.
fn caption_args(
    video_id: &str,
    folder: &Path,
    languages: &[String],
    auto: bool,
    runtime: &(String, PathBuf),
) -> Vec<OsString> {
    let wanted: Vec<String> = languages
        .iter()
        .filter(|l| (2..=3).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_lowercase()))
        .map(|l| {
            if auto {
                format!("{l}-orig")
            } else {
                format!("{l}(-.+)?")
            }
        })
        .collect();
    let mut args = runtime_args(runtime);
    args.extend(ytdlp_args(&[
        "--no-playlist",
        "--skip-download",
        "--no-write-thumbnail",
        "--no-write-info-json",
        if auto {
            "--write-auto-subs"
        } else {
            "--write-subs"
        },
        "--sub-langs",
        &wanted.join(","),
        "--sub-format",
        "vtt",
        "-o",
    ]));
    args.push(folder.join("cap.%(id)s.%(ext)s").into());
    args.push(format!("https://www.youtube.com/watch?v={video_id}").into());
    args
}

/// `pickCaptionFile`: the first language in `languages` that has a file, its shortest track.
fn pick_caption_file(
    names: &[String],
    languages: &[String],
    auto: bool,
) -> Option<(String, String)> {
    let tracks: Vec<(String, String)> = names
        .iter()
        .filter_map(|name| {
            let lang = CAPTION_FILE.captures(name)?.get(1)?.as_str().to_string();
            let lang = if auto {
                lang.strip_suffix("-orig")
                    .map_or(lang.clone(), str::to_string)
            } else {
                lang
            };
            Some((name.clone(), lang))
        })
        .collect();
    languages.iter().find_map(|language| {
        tracks
            .iter()
            .filter(|(_, lang)| lang == language || lang.starts_with(&format!("{language}-")))
            .min_by_key(|(_, lang)| lang.len())
            .cloned()
    })
}

/// `fetchCaptions`: uploaded captions first; only a video without them asks for its auto ones.
async fn fetch_captions(command: PathBuf, video_id: &str, languages: &[String]) -> Captions {
    let Some(runtime) = crate::ref_fetch::js_runtime(&crate::ref_fetch::tool_folders()) else {
        return Captions::Retry(NO_JS_RUNTIME.to_string());
    };
    for auto in [false, true] {
        if crate::ref_fetch::youtube_paused() {
            return Captions::Retry("YouTube is paused after a bot check".to_string());
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let folder = TempFolder(std::env::temp_dir().join(format!(
            "kino-footage-captions-{}-{stamp}",
            std::process::id()
        )));
        if let Err(error) = std::fs::create_dir_all(&folder.0) {
            return Captions::Retry(short(&one_line(&error.to_string()), 120));
        }
        let args = caption_args(video_id, &folder.0, languages, auto, &runtime);
        let ran = {
            let _youtube = crate::ref_fetch::job_lock().lock().await;
            let command = command.clone();
            tokio::task::spawn_blocking(move || {
                crate::ref_fetch::run_ytdlp(&command, &args, Duration::from_secs(FETCH_SECONDS))
            })
            .await
        };
        match ran {
            Err(error) => return Captions::Retry(short(&one_line(&error.to_string()), 120)),
            Ok(Err(why)) => {
                if why == BOT_CHECK {
                    crate::ref_fetch::note_bot_check();
                }
                return Captions::Retry(short(&one_line(&why), 120));
            }
            Ok(Ok(_)) => {}
        }
        let names: Vec<String> = std::fs::read_dir(&folder.0)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        if let Some((name, lang)) = pick_caption_file(&names, languages, auto) {
            let text = std::fs::read_to_string(folder.0.join(name)).unwrap_or_default();
            let lines = parse_captions(&text);
            if !lines.is_empty() {
                return Captions::Lines { lang, auto, lines };
            }
        }
    }
    Captions::None
}

/// Answers that YouTube could not be asked now, by video, until when they hold.
static FAILED: LazyLock<Mutex<HashMap<String, (Instant, Captions)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// One caption fetch at a time; a caller that waited reads the file the fetch before it kept.
static FETCHING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

fn captions_folder(data_dir: &Path) -> PathBuf {
    data_dir.join("footage").join("captions")
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

pub(crate) fn lines_of(value: &Value) -> Vec<Line> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|line| {
            Some(Line {
                start: number(line.get("start"))?,
                end: number(line.get("end"))?,
                text: text_of(line.get("text")),
                gloss: line["gloss"]
                    .as_str()
                    .filter(|g| !g.is_empty())
                    .map(str::to_string),
            })
        })
        .collect()
}

/// Lines as kept on disk: `{start, end, text}`, and `gloss` when there is one.
pub(crate) fn lines_json(lines: &[Line]) -> Vec<Value> {
    lines
        .iter()
        .map(|l| {
            let mut out = json!({ "start": l.start, "end": l.end, "text": l.text });
            if let Some(gloss) = &l.gloss {
                out["gloss"] = json!(gloss);
            }
            out
        })
        .collect()
}

/// A kept answer still good for `languages`, or `None`.
fn read_kept(file: &Path, languages: &[String]) -> Option<Captions> {
    let saved: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let at = number(saved.get("at"))?;
    if (now_ms() as f64 - at) >= KEEP.as_millis() as f64 {
        return None;
    }
    if saved["lines"].is_array() {
        return Some(Captions::Lines {
            lang: text_of(saved.get("lang")),
            auto: saved["auto"] == Value::Bool(true),
            lines: lines_of(&saved["lines"]),
        });
    }
    let kept: Vec<String> = saved["languages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| text_of(Some(l)))
        .collect();
    (kept == languages).then_some(Captions::None)
}

fn keep(file: &Path, languages: &[String], answer: &Captions) -> std::io::Result<()> {
    let folder = file.parent().unwrap_or(file);
    std::fs::create_dir_all(folder)?;
    let mut saved = json!({ "at": now_ms() as u64, "languages": languages });
    if let Captions::Lines { lang, auto, lines } = answer {
        saved["lang"] = json!(lang);
        saved["auto"] = json!(auto);
        saved["lines"] = json!(lines_json(lines));
    }
    let part = file.with_extension("json.part");
    std::fs::write(&part, serde_json::to_vec(&saved)?)?;
    std::fs::rename(&part, file)?;
    prune(folder, FILES_MOST, BYTES_MOST);
    Ok(())
}

/// Keeps the captions folder within `max_files` and `max_bytes`, the oldest files first.
pub(crate) fn prune(folder: &Path, max_files: usize, max_bytes: u64) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_file()
                .then(|| (meta.modified().unwrap_or(UNIX_EPOCH), meta.len(), e.path()))
        })
        .collect();
    let mut bytes: u64 = files.iter().map(|f| f.1).sum();
    if files.len() <= max_files && bytes <= max_bytes {
        return;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)));
    let mut count = files.len();
    for (_, size, path) in files {
        if count <= max_files && bytes <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            count -= 1;
            bytes = bytes.saturating_sub(size);
        }
    }
}

/// `captions(candidate)`: a found video's captions, kept once per video. Commons clips have none.
/// Offline, only kept captions answer.
pub(crate) async fn captions(svc: &AgentService, candidate: &Value) -> Captions {
    let video_id = text_of(candidate.get("videoId"));
    if text_of(candidate.get("source")) == "commons" || !is_video_id(&video_id) {
        return Captions::None;
    }
    let languages = default_languages();
    let file = captions_folder(&svc.config().data_dir).join(format!("{video_id}.json"));
    if let Some(kept) = read_kept(&file, &languages) {
        return kept;
    }
    let failed = |video_id: &str| {
        FAILED.lock().ok().and_then(|f| {
            f.get(video_id)
                .filter(|(until, _)| *until > Instant::now())
                .map(|f| f.1.clone())
        })
    };
    if let Some(answer) = failed(&video_id) {
        return answer;
    }
    if crate::inspire::is_offline(svc) {
        return Captions::Retry("kino is offline".to_string());
    }
    let _one = FETCHING.lock().await;
    if let Some(kept) = read_kept(&file, &languages) {
        return kept;
    }
    if let Some(answer) = failed(&video_id) {
        return answer;
    }
    let command = crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref());
    let answer = fetch_captions(command, &video_id, &languages).await;
    if let Ok(mut failed) = FAILED.lock() {
        failed.retain(|_, (until, _)| *until > Instant::now());
        if matches!(answer, Captions::Retry(_)) {
            failed.insert(video_id, (Instant::now() + RETRY, answer.clone()));
            return answer;
        }
        failed.remove(&video_id);
    }
    let _ = keep(&file, &languages, &answer);
    answer
}

// ---- which lines a shot holds ------------------------------------------------------------

/// `linesOverlapping`: the lines that share at least 0.1 s (less for a very short stretch).
fn lines_overlapping(lines: &[Line], start: f64, end: f64) -> Vec<&Line> {
    let need = MIN_OVERLAP_SECONDS.min((end - start) / 2.0).max(1e-6);
    lines
        .iter()
        .filter(|line| line.end.min(end) - line.start.max(start) >= need)
        .collect()
}

/// Quotes inside a line would break the answer's own quotes.
fn quoted(text: &str) -> String {
    short(&one_line(text).replace('"', "'"), SAYS_SHOWN)
}

/// Lowercased, NFKD, the combining marks U+0300 to U+036F dropped (the original's fold).
fn folded(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    text.to_lowercase()
        .nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect()
}

fn compact(text: &str) -> String {
    NOT_WORD.replace_all(&folded(text), "").into_owned()
}

fn words_of(text: &str) -> Vec<String> {
    NOT_WORD
        .split(&folded(text))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// `saidMatches`: the same words in a row (an unspaced script by its letters in a row), or every
/// word of it (three quarters when there are more than 3), in any order.
pub(crate) fn said_matches(text: &str, said: &str) -> bool {
    let wanted = words_of(said);
    if wanted.is_empty() {
        return false;
    }
    let in_a_row = if UNSPACED.is_match(said) {
        compact(text).contains(&compact(said))
    } else {
        let have = words_of(text);
        have.windows(wanted.len()).any(|w| w == wanted.as_slice())
    };
    if in_a_row {
        return true;
    }
    let have: std::collections::HashSet<String> = words_of(text).into_iter().collect();
    let found = wanted.iter().filter(|w| have.contains(*w)).count();
    found
        >= if wanted.len() <= 3 {
            wanted.len()
        } else {
            (wanted.len() as f64 * 0.75).ceil() as usize
        }
}

fn range(shot: &Value) -> (f64, f64) {
    (
        number(shot.get("start")).unwrap_or(0.0),
        number(shot.get("end")).unwrap_or(0.0),
    )
}

/// `applySaid`: every shot with a caption line gets `says`; with `said`, a shot whose lines say it
/// gets `said: true` (no longer a subtitles shot, `hasSubs` instead), and a clean one goes first.
/// Answers the shots and how many say it.
pub(crate) fn apply_said(shots: &[Value], lines: &[Line], said: &str) -> (Vec<Value>, usize) {
    let marked: Vec<Value> = shots
        .iter()
        .map(|shot| {
            let (start, end) = range(shot);
            let near = lines_overlapping(lines, start, end);
            let mut out = shot.clone();
            if near.is_empty() {
                return out;
            }
            let joined: Vec<&str> = near.iter().map(|l| l.text.as_str()).collect();
            out["says"] = json!(quoted(&joined.join(" / ")));
            // A line heard in another language also matches by its machine gloss.
            if said.is_empty()
                || !(said_matches(&joined.join(" "), said)
                    || near
                        .iter()
                        .any(|l| l.gloss.as_deref().is_some_and(|g| said_matches(g, said))))
            {
                return out;
            }
            let flags: Vec<Value> = shot["flags"].as_array().cloned().unwrap_or_default();
            let subtitled = flags.iter().any(|f| f == "subtitles");
            out["said"] = json!(true);
            out["flags"] = json!(
                flags
                    .into_iter()
                    .filter(|f| f != "subtitles")
                    .collect::<Vec<_>>()
            );
            if subtitled {
                out["hasSubs"] = json!(true);
            }
            out
        })
        .collect();
    let front =
        |shot: &Value| shot["said"] == Value::Bool(true) && crate::footage_finder::clean_shot(shot);
    let hits = marked
        .iter()
        .filter(|s| s["said"] == Value::Bool(true))
        .count();
    let (mut first, rest): (Vec<Value>, Vec<Value>) = marked.into_iter().partition(front);
    first.extend(rest);
    (first, hits)
}

/// One spoken line with the shots it covers (`spokenLines`).
#[derive(Debug, Clone)]
pub(crate) struct Spoken {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub gloss: Option<String>,
    pub hit: bool,
    pub shots: Vec<u64>,
}

/// `spokenLines`: the lines that share time with a shot, with the shots each covers, in time
/// order; past 8, the ones that say `said` stay first, then the earliest.
pub(crate) fn spoken_lines(lines: &[Line], shots: &[Value], said: &str) -> Vec<Spoken> {
    let mut by_time: Vec<&Value> = shots.iter().collect();
    by_time.sort_by(|a, b| range(a).0.total_cmp(&range(b).0));
    let all: Vec<Spoken> = lines
        .iter()
        .map(|line| Spoken {
            start: line.start,
            end: line.end,
            text: quoted(&line.text),
            gloss: line.gloss.as_deref().map(quoted),
            hit: !said.is_empty()
                && (said_matches(&line.text, said)
                    || line.gloss.as_deref().is_some_and(|g| said_matches(g, said))),
            shots: by_time
                .iter()
                .filter(|shot| {
                    let (start, end) = range(shot);
                    !lines_overlapping(std::slice::from_ref(line), start, end).is_empty()
                })
                .filter_map(|shot| shot["n"].as_u64())
                .collect(),
        })
        .filter(|line| !line.shots.is_empty())
        .collect();
    if all.len() <= LINES_SHOWN {
        return all;
    }
    let mut order: Vec<usize> = (0..all.len()).filter(|i| all[*i].hit).collect();
    order.extend((0..all.len()).filter(|i| !all[*i].hit));
    order.truncate(LINES_SHOWN);
    order.sort_unstable();
    order.into_iter().map(|i| all[i].clone()).collect()
}

/// `linesBlock`: `Lines (en, auto captions):` and one `0:41 "..." (F1.12-F1.13)` a line; lines
/// heard on this computer (`local`) say so in the head, and a gloss follows its line.
pub(crate) fn lines_block(
    code: &str,
    spoken: &[Spoken],
    lang: &str,
    auto: bool,
    local: bool,
) -> String {
    if spoken.is_empty() {
        return String::new();
    }
    let kind = if local {
        "heard on this computer"
    } else if auto {
        "auto captions"
    } else {
        "captions"
    };
    let head = if lang.is_empty() {
        format!("Lines ({kind}):")
    } else {
        format!("Lines ({lang}, {kind}):")
    };
    let mut out = vec![head];
    for line in spoken {
        let first = line.shots[0];
        let last = line.shots[line.shots.len() - 1];
        let covered = if first == last {
            format!("{code}.{first}")
        } else {
            format!("{code}.{first}-{code}.{last}")
        };
        let gloss = line.gloss.as_deref().map_or(String::new(), |g| {
            format!(" [{}: \"{g}\"]", kino_audio_plan::speech::GLOSS_LABEL)
        });
        out.push(format!(
            "{} \"{}\"{gloss} ({covered}){}",
            clock(line.start),
            line.text,
            if line.hit { " says it" } else { "" }
        ));
    }
    out.join("\n")
}

/// `importLineCall`: the import call for one spoken line, its stretch (`lineStretch`: 0.3 s wider
/// each side, 60 s at most, within the video) as from/to.
pub(crate) fn import_line_call(code: &str, line: &Spoken, duration: Option<f64>) -> String {
    let from = round1(line.start - 0.3).max(0.0);
    let mut to = round1(line.end + 0.3).min(from + 60.0);
    if let Some(duration) = duration.filter(|d| *d > 0.0) {
        to = to.min(round1(duration));
    }
    crate::footage_finder::call_text(
        "project",
        &[
            ("action", json!("import")),
            ("file", json!(code)),
            (
                "options",
                json!({ "from": js_value(from), "to": js_value(to) }),
            ),
        ],
    )
}

/// `saysText(saysOf(lines, at, length))`: what a clip says, in its own seconds, for the import
/// answer (`says "I'll go." 0.3-2.1 s, "Now." 2.4-3.0 s`), or "".
pub(crate) fn says_text(lines: &[Line], at: f64, length: f64) -> String {
    if length.is_nan() || length < SAYS_MIN_SECONDS {
        return String::new();
    }
    let says: Vec<String> = lines_overlapping(lines, at, at + length)
        .into_iter()
        .map(|line| {
            format!(
                "\"{}\" {:.1}-{:.1} s",
                quoted(&line.text),
                round1((line.start - at).max(0.0)),
                round1((line.end - at).min(length))
            )
        })
        .collect();
    if says.is_empty() {
        return String::new();
    }
    format!(
        "says {}{}",
        says[..says.len().min(2)].join(", "),
        if says.len() > 2 { ", \u{2026}" } else { "" }
    )
}
