//! The footage finder's import (`backend/footage-finder/take.mjs` and service-footage.mjs
//! `footageImport`): `project {action:"import", file:"F1", options:{shots}}` (or F1.37, a stretch
//! from/to, or clip:yt-<id>) makes chosen shots of a scanned found video clips in the media
//! library, each with its credit and its F code.
//!
//! 1. `plan_take`: only a scanned video imports; shots by their scan numbers, or one stretch (60 s
//!    at most); 5 min a call and 15 min a project at most.
//! 2. `join_stretches`: shots under 20 s apart share one stretch, padded 0.5 s, so one yt-dlp call
//!    downloads every stretch once (1080p at most, never 4K, picture and sound).
//! 3. `take_footage`: the download into its own temp folder (removed whatever happens), then each
//!    shot cut one at a time at the exact cut FFmpeg's scene score finds within 0.5 s, encoded to
//!    H.264. A shot a clip in the library already holds (cut from the same video by any project) is
//!    reused, not downloaded again.
//!
//! Imports run one at a time (yt-dlp and FFmpeg at low priority, YouTube downloads behind
//! `ref_fetch::job_lock`); the call waits up to 60 s, a repeated call joins the running import or
//! collects its finished answer (kept 10 minutes). Offline, a download is refused.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use kino_store::MediaRecord;
use serde_json::{Map, Value, json};

use crate::footage_finder::{
    BOT_CHECK_ANSWER, OFFLINE, RESULT_KEEP, REUSED_LINE, Ref, TempFolder, add_candidates,
    call_text, candidates_of, clock_of, footage_of, is_video_id, number, one_line, parse_ref,
    read_time, refuse, round_to, runtime_args, scan_call, scan_summary, short, stamp, text_of,
    ytdlp_args,
};
use crate::footage_words::SAYS_MIN_SECONDS;
use crate::ref_fetch::{BOT_CHECK, NO_JS_RUNTIME};
use crate::{AgentError, AgentService, CallerContext, ToolResponse};

/// Seconds kept before and after each shot in its download.
const TAKE_PAD_SECONDS: f64 = 0.5;
/// Shots closer than this (end to start) share one downloaded stretch.
const TAKE_JOIN_SECONDS: f64 = 20.0;
/// The tallest picture an import downloads.
const TAKE_HEIGHT: u32 = 1080;
/// The longest stretch (from, to) one import takes.
const STRETCH_MOST_SECONDS: f64 = 60.0;
/// The most footage one import call takes, and one project in all.
const CALL_MOST_SECONDS: f64 = 5.0 * 60.0;
const PROJECT_MOST_SECONDS: f64 = 15.0 * 60.0;
/// How far from a shot's scanned start or end the exact cut is looked for.
const EXACT_SECONDS: f64 = 0.5;
/// A frame whose scene score is at least this starts a new shot.
const CUT_SCORE: f64 = 0.3;
/// Shots the scan answer's import call names (actions.mjs `FOOTAGE_IMPORT_PICKS`).
pub(crate) const IMPORT_PICKS: usize = 6;
/// How long an import call waits (queue time and its own run) before it answers.
const IMPORT_WAIT: Duration = Duration::from_secs(60);
/// The least time a download may take before it is stopped, and the time per second of footage.
const DOWNLOAD_LEAST_SECONDS: f64 = 600.0;
const DOWNLOAD_PER_SECOND: f64 = 4.0;

fn round2(value: f64) -> f64 {
    round_to(value, 2)
}

/// `importCall`: the import call for chosen shots of one candidate.
pub(crate) fn import_call(code: &str, shots: &[Value]) -> String {
    call_text(
        "project",
        &[
            ("action", json!("import")),
            ("file", json!(code)),
            ("options", json!({ "shots": shots })),
        ],
    )
}

/// True when a `project import` file names found footage: F1, F1.37 or clip:<id>.
pub(crate) fn is_footage_file(file: &str) -> bool {
    let file = file.trim();
    if file.len() >= 5 && file[..5].eq_ignore_ascii_case("clip:") {
        return true;
    }
    let Some(rest) = file.strip_prefix(['F', 'f']) else {
        return false;
    };
    let (code, shot) = rest.split_once('.').unwrap_or((rest, "1"));
    (1..=3).contains(&code.len())
        && code.bytes().all(|b| b.is_ascii_digit())
        && !shot.is_empty()
        && shot.bytes().all(|b| b.is_ascii_digit())
}

/// One piece of a take: a shot (`n`) or a stretch, in the video's seconds.
#[derive(Clone, Debug)]
struct Piece {
    n: Option<u64>,
    start: f64,
    end: f64,
    /// Snapped to the real cut.
    exact: bool,
    /// Edge frames left out at the start and end (the scan's shot.edge).
    edges: Option<(f64, f64)>,
}

fn given(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null() && v.as_str() != Some(""))
}

/// `refShot`: the shot number a file ref names ("F1.37" is 37).
fn ref_shot(file: &str) -> Option<u64> {
    let text = one_line(file);
    let (code, shot) = text.split_once('.')?;
    let digits = code.strip_prefix(['F', 'f'])?;
    ((1..=3).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !shot.is_empty()
        && shot.bytes().all(|b| b.is_ascii_digit()))
    .then(|| shot.parse().ok())
    .flatten()
}

/// `shotNumbers`: 37, "37" and "F1.37" all name shot 37; anything else is no number (None).
fn shot_numbers(list: &Value) -> Vec<Option<u64>> {
    let entries = match list {
        Value::Array(items) => items.clone(),
        other => vec![other.clone()],
    };
    entries
        .iter()
        .map(|entry| {
            let text = match entry {
                Value::String(_) | Value::Number(_) => one_line(&text_of(Some(entry))),
                other => other.to_string(),
            };
            let digits = match text.split_once('.') {
                Some((code, shot)) => {
                    let code = code.strip_prefix(['F', 'f'])?;
                    ((1..=3).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_digit()))
                        .then_some(shot)?
                }
                None => text.as_str(),
            };
            (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| digits.parse().ok())
                .flatten()
        })
        .collect()
}

/// `importedSeconds`: footage seconds a project has imported so far.
fn imported_seconds(footage: &Value) -> f64 {
    candidates_of(footage)
        .iter()
        .map(|c| number(c.pointer("/imported/seconds")).unwrap_or(0.0))
        .sum()
}

fn refused(code: &str, message: impl Into<String>, next: Option<String>) -> Box<ToolResponse> {
    Box::new(refuse(code, message, next))
}

/// `planTake`: what one import takes, checked; a refusal is the answer the agent reads.
fn plan_take(
    candidate: &Value,
    scan: Option<&Value>,
    file: &str,
    options: &Value,
    used: f64,
) -> Result<Vec<Piece>, Box<ToolResponse>> {
    let code = text_of(candidate.get("code"));
    let duration = number(candidate.get("seconds")).filter(|d| *d > 0.0);
    let scanned = scan.is_some();
    let mut numbers: Vec<Option<u64>> = ref_shot(file).map(Some).into_iter().collect();
    if let Some(shots) = given(options.get("shots")) {
        numbers.extend(shot_numbers(shots));
    }
    let from = given(options.get("from"));
    let to = given(options.get("to"));
    let stretch = from.is_some() || to.is_some();
    if numbers.is_empty() && !stretch {
        // A whole clip only when it is short and scanned; else shots or a stretch.
        if let Some(duration) = duration.filter(|d| scanned && *d <= STRETCH_MOST_SECONDS) {
            return Ok(vec![Piece {
                n: None,
                start: 0.0,
                end: duration,
                exact: false,
                edges: None,
            }]);
        }
        let first = scan
            .and_then(|s| s.pointer("/shots/0/n"))
            .and_then(Value::as_u64)
            .unwrap_or(37);
        return Err(refused(
            "bad_input",
            format!(
                "{code} is {}: import shots ({code}.{first}) or a stretch (from, to, {STRETCH_MOST_SECONDS} s at most).{}",
                duration.map_or_else(
                    || "a whole video".to_string(),
                    |d| format!("{} long", clock_of(d))
                ),
                if scanned { "" } else { " Scan it first." }
            ),
            Some(scan_call(&code)),
        ));
    }
    let Some(scan) = scan else {
        return Err(refused(
            "not_ready",
            format!(
                "{code} is not scanned yet: only scanned footage imports. The scan names its shots."
            ),
            Some(scan_call(&code)),
        ));
    };
    let mut pieces: Vec<Piece>;
    if !numbers.is_empty() {
        if stretch {
            return Err(refused(
                "bad_input",
                "Import shots or a stretch (from, to), not both.",
                Some(scan_call(&code)),
            ));
        }
        let shots: Vec<&Value> = scan["shots"].as_array().into_iter().flatten().collect();
        let by_number = |n: u64| shots.iter().find(|s| s["n"].as_u64() == Some(n));
        let mut unique: Vec<Option<u64>> = Vec::new();
        for n in numbers {
            if !unique.contains(&n) {
                unique.push(n);
            }
        }
        let missing: Vec<Option<u64>> = unique
            .iter()
            .copied()
            .filter(|n| n.is_none_or(|n| by_number(n).is_none()))
            .collect();
        if !missing.is_empty() {
            let named: Vec<String> = missing
                .iter()
                .take(5)
                .map(|n| {
                    n.map_or_else(
                        || "a shot that is no number".to_string(),
                        |n| format!("{code}.{n}"),
                    )
                })
                .collect();
            let most = shots
                .iter()
                .filter_map(|s| s["n"].as_u64())
                .max()
                .unwrap_or(0);
            return Err(refused(
                "not_found",
                format!(
                    "{} {} not in {code}'s scan: its shots are numbered 1 to {most}.",
                    named.join(", "),
                    if missing.len() == 1 { "is" } else { "are" }
                ),
                Some(call_text(
                    "look",
                    &[("mode", json!("source")), ("ref", json!(code))],
                )),
            ));
        }
        pieces = unique
            .into_iter()
            .flatten()
            .filter_map(by_number)
            .map(|shot| {
                let start = number(shot.get("start")).unwrap_or(0.0);
                let end = number(shot.get("end")).unwrap_or(0.0);
                // A shot's edge frames (a whip, flash, black frame or card) are left out: that end
                // keeps to the body and is not snapped to the cut.
                let edge = shot.get("edge").filter(|e| {
                    number(e.get("end")).unwrap_or(0.0) > number(e.get("start")).unwrap_or(0.0)
                });
                let count = |key: &str| {
                    edge.and_then(|e| number(e.get(key)))
                        .filter(|v| *v > 0.0)
                        .unwrap_or(0.0)
                };
                let (head, tail) = (count("head"), count("tail"));
                let edge_at = |key: &str| edge.and_then(|e| number(e.get(key))).unwrap_or(0.0);
                Piece {
                    n: shot["n"].as_u64(),
                    start: if head > 0.0 { edge_at("start") } else { start },
                    end: if tail > 0.0 { edge_at("end") } else { end },
                    exact: true,
                    edges: (head > 0.0 || tail > 0.0).then_some((head, tail)),
                }
            })
            .collect();
        pieces.sort_by(|a, b| a.start.total_cmp(&b.start));
    } else {
        let read = |name: &str, value: Option<&Value>| -> Result<Option<f64>, Box<ToolResponse>> {
            let Some(value) = value else { return Ok(None) };
            match read_time(value).filter(|t| *t >= 0.0) {
                Some(time) => Ok(Some(time)),
                None => Err(refused(
                    "bad_input",
                    format!(
                        "\"{name}\" ({}) is not a time: use seconds (197) or minutes and seconds (\"3:17\").",
                        short(&one_line(&text_of(Some(value))), 20)
                    ),
                    Some(scan_call(&code)),
                )),
            }
        };
        let asked_to = read("to", to)?;
        let start = match read("from", from)? {
            Some(start) => start,
            None => (asked_to.unwrap_or(0.0) - STRETCH_MOST_SECONDS).max(0.0),
        };
        let mut end = asked_to.unwrap_or(start + STRETCH_MOST_SECONDS);
        if let Some(duration) = duration {
            end = end.min(duration);
        }
        if end <= start {
            return Err(refused(
                "bad_input",
                format!(
                    "\"to\" must come after \"from\"{}.",
                    duration
                        .map(|d| format!(" and before the end ({})", clock_of(d)))
                        .unwrap_or_default()
                ),
                Some(scan_call(&code)),
            ));
        }
        if end - start > STRETCH_MOST_SECONDS + 0.05 {
            return Err(refused(
                "bad_input",
                format!(
                    "A stretch is {STRETCH_MOST_SECONDS} s at most; {} to {} is {} s. Import its best shots instead.",
                    stamp(start),
                    stamp(end),
                    (end - start).round()
                ),
                Some(scan_call(&code)),
            ));
        }
        pieces = vec![Piece {
            n: None,
            start: round2(start),
            end: round2(end),
            exact: false,
            edges: None,
        }];
    }
    let seconds: f64 = pieces.iter().map(|p| p.end - p.start).sum();
    if seconds > CALL_MOST_SECONDS {
        return Err(refused(
            "bad_input",
            format!(
                "That is {} of footage; one import takes {} min at most. Import fewer shots.",
                clock_of(seconds),
                CALL_MOST_SECONDS / 60.0
            ),
            Some(scan_call(&code)),
        ));
    }
    if used + seconds > PROJECT_MOST_SECONDS {
        return Err(refused(
            "limit",
            format!(
                "This video has {} of found footage; {} min is the most a project takes. Import {}.",
                clock_of(used),
                PROJECT_MOST_SECONDS / 60.0,
                if used >= PROJECT_MOST_SECONDS {
                    "no more".to_string()
                } else {
                    format!("at most {} more", clock_of(PROJECT_MOST_SECONDS - used))
                }
            ),
            None,
        ));
    }
    Ok(pieces)
}

/// `findCutClips`: pieces a clip in the library already holds (cut from the same video over the
/// same start and end, its file still there) and the rest.
fn find_cut_clips(
    library: &[MediaRecord],
    candidate_id: &str,
    pieces: &[Piece],
    usable: impl Fn(&MediaRecord) -> bool,
) -> (Vec<MediaRecord>, Vec<Piece>) {
    let same = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 0.05);
    let mut have = Vec::new();
    let mut missing = Vec::new();
    for piece in pieces {
        let found = library.iter().find(|item| {
            let footage = item.extra.get("footage");
            footage
                .and_then(|f| f.get("candidate"))
                .and_then(Value::as_str)
                == Some(candidate_id)
                && same(number(footage.and_then(|f| f.get("start"))), piece.start)
                && same(number(footage.and_then(|f| f.get("end"))), piece.end)
                && item
                    .mime
                    .as_deref()
                    .unwrap_or("video/mp4")
                    .starts_with("video/")
                && usable(item)
        });
        match found {
            Some(item) => have.push(item.clone()),
            None => missing.push(piece.clone()),
        }
    }
    (have, missing)
}

/// A downloaded stretch and the pieces cut from it.
struct Stretch {
    start: f64,
    end: f64,
    pieces: Vec<Piece>,
    file: Option<PathBuf>,
}

/// `joinStretches`: a piece joins the stretch before it when it starts less than 20 s after that
/// stretch's last piece ends; each stretch is padded 0.5 s, within 0 and the video's length.
fn join_stretches(pieces: &[Piece], duration: Option<f64>) -> Vec<Stretch> {
    let mut sorted = pieces.to_vec();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut groups: Vec<(f64, f64, Vec<Piece>)> = Vec::new();
    for piece in sorted {
        match groups.last_mut() {
            Some(last) if piece.start - last.1 < TAKE_JOIN_SECONDS => {
                last.1 = last.1.max(piece.end);
                last.2.push(piece);
            }
            _ => groups.push((piece.start, piece.end, vec![piece])),
        }
    }
    groups
        .into_iter()
        .map(|(from, reach, pieces)| Stretch {
            start: round2((from - TAKE_PAD_SECONDS).max(0.0)),
            end: round2(duration.map_or(reach + TAKE_PAD_SECONDS, |d| {
                d.min(reach + TAKE_PAD_SECONDS)
            })),
            pieces,
            file: None,
        })
        .collect()
}

/// `takeArgs`: the stretches of one video at 1080p at most (picture and sound), one file each,
/// named take.<its start>.<ext>. `run_ytdlp` adds the private arguments.
fn take_args(
    video_id: &str,
    folder: &Path,
    stretches: &[Stretch],
    runtime: &(String, PathBuf),
) -> Vec<OsString> {
    let mut args = runtime_args(runtime);
    let capped = format!("[height<={TAKE_HEIGHT}]");
    args.extend(ytdlp_args(&[
        "--no-playlist",
        "--no-part",
        "--no-mtime",
        "--no-write-thumbnail",
        "--no-write-info-json",
        "-f",
        &format!("bv*{capped}+ba/b{capped}"),
        "-S",
        &format!("res:{TAKE_HEIGHT}"),
    ]));
    for stretch in stretches {
        args.push("--download-sections".into());
        args.push(format!("*{}-{}", stretch.start, stretch.end).into());
    }
    let ffmpeg = kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path;
    if ffmpeg.is_absolute() {
        args.push("--ffmpeg-location".into());
        args.push(ffmpeg.into());
    }
    args.push("-o".into());
    args.push(folder.join("take.%(section_start)s.%(ext)s").into());
    args.push(format!("https://www.youtube.com/watch?v={video_id}").into());
    args
}

/// `takeCredit`: the credit a found YouTube clip keeps as metadata.
fn take_credit(candidate: &Value) -> Value {
    let id = text_of(candidate.get("id"));
    let title = Some(one_line(&text_of(candidate.get("title"))))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| id.clone());
    let creator = Some(one_line(&text_of(candidate.get("creator"))))
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let page = candidate
        .get("page")
        .filter(|p| p.is_string())
        .cloned()
        .unwrap_or(Value::Null);
    let shown_page = page.as_str().unwrap_or("YouTube").to_string();
    let mut credit = json!({
        "source": "youtube", "id": id, "title": title, "creator": creator, "page": page,
        "license": "unknown",
    });
    if candidate.get("verified") == Some(&Value::Bool(true)) {
        credit["verified"] = json!(true);
    }
    credit["line"] = json!(format!("\"{title}\" by {creator} ({shown_page})"));
    credit["file"] = json!("H.264 cut from YouTube");
    credit
}

// ---- FFmpeg ---------------------------------------------------------------------------------

pub(crate) fn ffmpeg_command() -> Command {
    let mut command = Command::new(kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path);
    command
        .args(["-hide_banner", "-nostdin", "-v", "error"])
        .stdin(Stdio::null());
    crate::audio_peaks::lower_priority(&mut command);
    command
}

/// Scene scores of the frames in [from, from + seconds) of a file: (t, score), t in file seconds.
fn scene_scores(file: &Path, from: f64, seconds: f64) -> Vec<(f64, f64)> {
    let out = ffmpeg_command()
        .args([
            "-ss",
            &round2(from).to_string(),
            "-t",
            &round2(seconds).to_string(),
            "-i",
        ])
        .arg(file)
        .args([
            "-an",
            "-sn",
            "-dn",
            "-vf",
            "select='gte(scene,0)',metadata=print:file=-",
        ])
        .args(["-f", "null", "-"])
        .stderr(Stdio::null())
        .output();
    let Ok(out) = out else { return Vec::new() };
    let mut frames = Vec::new();
    let mut time = None;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(at) = line.split("pts_time:").nth(1) {
            time = at
                .split_whitespace()
                .next()
                .and_then(|t| t.parse::<f64>().ok());
            continue;
        }
        if let (Some(score), Some(t)) = (line.split("lavfi.scene_score=").nth(1), time)
            && let Ok(score) = score.trim().parse::<f64>()
        {
            frames.push((round2(from + t), score));
        }
    }
    frames
}

/// `exactCut`: the frame nearest `time` that scores as a cut within `reach`, else `time`.
fn exact_cut(file: &Path, time: f64, reach: f64) -> f64 {
    let from = (time - reach).max(0.0);
    scene_scores(file, from, time + reach - from)
        .into_iter()
        .filter(|(t, score)| *t > from + 0.01 && *t <= time + reach && *score >= CUT_SCORE)
        .min_by(|a, b| (a.0 - time).abs().total_cmp(&(b.0 - time).abs()))
        .map_or(time, |(t, _)| t)
}

/// `encodeClip`: [start, start + seconds) of a file as H.264 (sound as AAC), 1080 tall at most.
fn encode_clip(file: &Path, out: &Path, start: f64, seconds: f64) -> Result<(), String> {
    let ran = ffmpeg_command()
        .args(["-y", "-ss", &round2(start).to_string(), "-i"])
        .arg(file)
        .args(["-t", &round2(seconds).to_string()])
        .args(["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-dn", "-vf"])
        .arg(format!("scale=-2:'min(ih,{TAKE_HEIGHT})'"))
        .args([
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-pix_fmt", "yuv420p",
        ])
        .args(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"])
        .args(["-avoid_negative_ts", "make_zero"])
        .arg(out)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("FFmpeg could not start: {e}"))?;
    if ran.status.success() {
        Ok(())
    } else {
        Err(one_line(&String::from_utf8_lossy(&ran.stderr)))
    }
}

// ---- the take -------------------------------------------------------------------------------

struct Failed {
    n: Option<u64>,
    label: Option<String>,
    why: String,
}

struct Taken {
    media: Vec<MediaRecord>,
    failed: Vec<Failed>,
    reused: usize,
}

/// `takeFootage`: downloads and cuts `pieces` of a YouTube candidate, adding each clip to the
/// media library with its credit and footage record.
async fn take_footage(
    svc: &AgentService,
    candidate: &Value,
    pieces: Vec<Piece>,
    project_id: &str,
    marks: &Value,
) -> Result<Taken, String> {
    let video_id = text_of(candidate.get("videoId"));
    if !is_video_id(&video_id) {
        return Err(format!("\"{video_id}\" is not a YouTube video id."));
    }
    if crate::ref_fetch::youtube_paused() {
        return Err(BOT_CHECK.into());
    }
    let runtime = crate::ref_fetch::js_runtime(&crate::ref_fetch::tool_folders())
        .ok_or_else(|| NO_JS_RUNTIME.to_string())?;
    let stamp_now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let folder = TempFolder(
        std::env::temp_dir().join(format!("kino-footage-{}-{stamp_now}", std::process::id())),
    );
    std::fs::create_dir_all(&folder.0).map_err(|e| e.to_string())?;
    let mut stretches = join_stretches(
        &pieces,
        number(candidate.get("seconds")).filter(|d| *d > 0.0),
    );
    {
        let _youtube = crate::ref_fetch::job_lock().lock().await;
        if crate::ref_fetch::youtube_paused() {
            return Err(BOT_CHECK.into());
        }
        let args = take_args(&video_id, &folder.0, &stretches, &runtime);
        let total: f64 = stretches.iter().map(|s| s.end - s.start).sum();
        let limit =
            Duration::from_secs_f64(DOWNLOAD_LEAST_SECONDS.max(total * DOWNLOAD_PER_SECOND));
        let command = crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref());
        let ran = tokio::task::spawn_blocking(move || {
            crate::ref_fetch::run_ytdlp(&command, &args, limit)
        })
        .await
        .map_err(|e| e.to_string())?;
        if let Err(why) = ran {
            if why == BOT_CHECK {
                crate::ref_fetch::note_bot_check();
            }
            return Err(why);
        }
    }
    let names: Vec<String> = std::fs::read_dir(&folder.0)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("take."))
        .collect();
    for stretch in &mut stretches {
        // yt-dlp writes the section start as it was asked ("95" or "95.0").
        let name = names.iter().find(|name| {
            let rest = name.strip_prefix("take.").unwrap_or("");
            let Some((at, ext)) = rest.rsplit_once('.') else {
                return false;
            };
            !ext.is_empty()
                && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                && at.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && at
                    .parse::<f64>()
                    .is_ok_and(|t| (t - stretch.start).abs() < 0.5)
        });
        stretch.file = name.map(|n| folder.0.join(n));
    }
    let code = text_of(candidate.get("code"));
    let candidate_id = text_of(candidate.get("id"));
    let title_text = one_line(&text_of(candidate.get("title")));
    let title = short(
        if title_text.is_empty() {
            &candidate_id
        } else {
            &title_text
        },
        60,
    );
    let credit = take_credit(candidate);
    let mut media = Vec::new();
    let mut failed = Vec::new();
    for stretch in &stretches {
        let Some(file) = stretch.file.clone() else {
            for piece in &stretch.pieces {
                failed.push(Failed {
                    n: piece.n,
                    label: None,
                    why: "yt-dlp downloaded nothing for it".into(),
                });
            }
            continue;
        };
        // The file starts at the keyframe before the stretch: its lead-in comes first.
        let probed = file.clone();
        let facts = tokio::task::spawn_blocking(move || {
            kino_render_gpu::ffmpeg_pipe::probe_media(
                &kino_render_gpu::FfmpegPipeConfig::default(),
                &probed,
            )
            .ok()
        })
        .await
        .ok()
        .flatten();
        let span = stretch.end - stretch.start;
        let lead = facts
            .and_then(|f| f.duration_secs)
            .filter(|d| *d > span)
            .map_or(0.0, |d| d - span);
        let local = |time: f64| (time - stretch.start + lead).max(0.0);
        for (index, piece) in stretch.pieces.iter().enumerate() {
            let label = match piece.n {
                None => format!("{code} {}-{}", stamp(piece.start), stamp(piece.end)),
                Some(n) => format!("{code}.{n}"),
            };
            let reach = EXACT_SECONDS.min((piece.end - piece.start) / 3.0);
            let (head, tail) = piece.edges.unwrap_or((0.0, 0.0));
            let (at_start, at_end) = (local(piece.start), local(piece.end));
            let snap_start = piece.exact && head <= 0.0;
            let snap_end = piece.exact && tail <= 0.0;
            let out = folder
                .0
                .join(format!("clip-{}-{index}.mp4", media.len() + failed.len()));
            let (source, made) = (file.clone(), out.clone());
            let cut = tokio::task::spawn_blocking(move || {
                let start = if snap_start {
                    exact_cut(&source, at_start, reach)
                } else {
                    at_start
                };
                let end = if snap_end {
                    exact_cut(&source, at_end, reach)
                } else {
                    at_end
                };
                let seconds = if end - start > 0.2 {
                    end - start
                } else {
                    at_end - at_start
                };
                encode_clip(&source, &made, start, seconds).map(|()| start)
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let start = match cut {
                Ok(start) => start,
                Err(why) => {
                    failed.push(Failed {
                        n: piece.n,
                        label: Some(label),
                        why: short(&one_line(&why), 160),
                    });
                    continue;
                }
            };
            let mut footage = json!({
                "candidate": candidate_id, "code": code, "shot": piece.n,
                "start": piece.start, "end": piece.end,
                // Where the cut really starts in the video (an exact cut moves a little).
                "cutAt": round2(piece.start + start - at_start),
            });
            if let Some((head, tail)) = piece.edges {
                footage["edges"] = json!({ "head": head, "tail": tail });
            }
            if let Some(marks) = marks.as_array().filter(|m| !m.is_empty()) {
                footage["marks"] = json!(
                    marks
                        .iter()
                        .map(|m| json!({ "where": m["where"], "box": m["box"] }))
                        .collect::<Vec<_>>()
                );
            }
            let mut fields = Map::new();
            fields.insert("credit".into(), credit.clone());
            fields.insert("footage".into(), footage);
            let name: String = format!("{label} {title}.mp4").chars().take(200).collect();
            match crate::media_import::import_media_file_with(
                svc.media(),
                &out,
                Some(&name),
                Some(project_id.to_string()),
                fields,
            )
            .await
            {
                Ok(made) => {
                    svc.emit_event(json!({
                        "type": "media_imported", "projectId": project_id, "media": &made.record,
                    }));
                    media.push(made.record);
                }
                Err(error) => failed.push(Failed {
                    n: piece.n,
                    label: Some(label),
                    why: short(&one_line(&error.to_string()), 160),
                }),
            }
        }
    }
    Ok(Taken {
        media,
        failed,
        reused: 0,
    })
}

fn field(item: &MediaRecord, key: &str) -> Option<f64> {
    number(item.extra.get(key))
}

/// `markLine`: when the scan found a mark burned into the clip, where it is and the two ways out
/// (a clean clip, or the layer box that crops every mark out of `frame`, else a frame shaped like
/// the clip).
fn mark_line(item: &MediaRecord, frame: Option<(f64, f64)>) -> String {
    use kino_blocks::footage_plan::burned::{MARK_PAD, SIDES, crop_past, mark_box, mark_span};
    use kino_blocks::footage_plan::js_num;
    let Some(marks) = item
        .extra
        .get("footage")
        .and_then(|f| f["marks"].as_array())
        .filter(|m| !m.is_empty())
    else {
        return String::new();
    };
    let places = crate::footage_finder::mark_places(marks);
    let spans: Vec<String> = marks.iter().filter_map(mark_box).map(mark_span).collect();
    let file = (
        field(item, "width").unwrap_or(0.0),
        field(item, "height").unwrap_or(0.0),
    );
    let size = frame.filter(|(w, h)| *w > 0.0 && *h > 0.0).unwrap_or(file);
    let crop = match crop_past(marks, size, file, [0.5, 0.5], 0.0, &SIDES, MARK_PAD) {
        Some(fit) => format!(
            "crop it out: edit {{ops:[{{op:\"update_layer\", layer:<name>, properties:{{x:{}, y:{}, width:{}, height:{}}}}}]}} on a {}×{} frame ({}x zoom; another frame shape: the burned_in_mark check gives the numbers)",
            js_num(fit.x),
            js_num(fit.y),
            js_num(fit.width),
            js_num(fit.height),
            js_num(size.0),
            js_num(size.1),
            js_num(fit.zoom)
        ),
        None => "crop it out: zoom the layer until it leaves the frame (the mark is too far from the edges to cut off in one move)".to_string(),
    };
    format!(
        "Note: {} ({}). Pick a clean clip (library {{topic:\"footage\"}} lists marked ones last), or {crop}.",
        crate::footage_finder::burned_into(&places),
        spans.join("; ")
    )
}

/// One clip's own sound as heard here (a `hearClips` entry): whisper's lines (the 3 shortest) and
/// unread voice, its integrated loudness, and the sounds besides words.
#[derive(Default)]
struct ClipHeard {
    summary: kino_audio_plan::speech::ClipSoundSummary,
    lufs: Option<f64>,
    sounds: Option<kino_audio_plan::speech::SoundEventsResult>,
}

/// `hearClips`: what each clip says in its own sound, by media id, and why none could be read.
#[derive(Default)]
struct HeardClips {
    by_id: HashMap<String, ClipHeard>,
    missing: Option<String>,
    fetching: bool,
}

/// `hearClips`: for a clip of SAYS_MIN_SECONDS or more that has sound (over -55 LUFS) and that
/// the video's captions say nothing about, whisper reads it once and keeps the transcript beside
/// the file (compose, checks and keep_line reuse it); a voice in another language is heard once
/// more in it (offline, never fetching the model). Every clip with sound gets its level and its
/// sounds besides words. None when there is nothing to say.
async fn hear_clips(
    svc: &AgentService,
    project_id: &str,
    media: &[MediaRecord],
    captions: &[crate::footage_words::Line],
) -> Option<HeardClips> {
    let mut heard = HeardClips::default();
    let mut project: Option<(kino_schema::Document, Option<Value>)> = None;
    let offline = crate::inspire::is_offline(svc);
    for item in media {
        if item.extra.get("hasAudio") == Some(&Value::Bool(false)) {
            continue;
        }
        let file = svc.media().media_path(&item.id);
        if !file.is_file() {
            continue;
        }
        let seconds = field(item, "duration").unwrap_or(0.0);
        let level = file.clone();
        let lufs = tokio::task::spawn_blocking(move || crate::ref_heard::file_lufs(&level))
            .await
            .ok()
            .flatten();
        if lufs.is_some() {
            heard.by_id.insert(
                item.id.clone(),
                ClipHeard {
                    lufs,
                    ..ClipHeard::default()
                },
            );
        }
        if seconds.is_nan() || seconds < SAYS_MIN_SECONDS {
            continue;
        }
        let footage = item.extra.get("footage");
        let at = number(footage.and_then(|f| f.get("cutAt")))
            .or_else(|| number(footage.and_then(|f| f.get("start"))))
            .unwrap_or(0.0);
        if !crate::footage_words::says_text(captions, at, seconds).is_empty() {
            continue;
        }
        let loud = crate::footage_measure::loudness(&file)
            .await
            .ok()
            .and_then(|l| l["loud"].as_f64());
        if !loud.is_some_and(|l| l > -55.0) {
            continue;
        }
        if project.is_none() {
            let Some(entry) = svc.store().get_project(project_id).await.ok().flatten() else {
                continue;
            };
            let brief = svc
                .agent_state()
                .read(project_id)
                .await
                .ok()
                .and_then(|s| s.brief);
            project = Some((entry.document, brief));
        }
        let Some((doc, brief)) = project.as_ref() else {
            continue;
        };
        let src = item.src.as_deref().unwrap_or_default();
        let english = match crate::transcripts::get(&file, doc, brief.as_ref(), src).await {
            Ok(english) => english,
            Err(why) => {
                if why.to_lowercase().contains("install") {
                    heard.missing = Some("no speech model".to_string());
                }
                continue;
            }
        };
        let said = if offline {
            crate::transcripts::hear_in_own_language(&file, &[], english).await
        } else {
            Box::pin(crate::transcripts::heard(
                &file,
                doc,
                brief.as_ref(),
                src,
                english,
            ))
            .await
        };
        if crate::transcripts::language_model_fetching() {
            heard.fetching = true;
        }
        let mut summary = kino_audio_plan::speech::read_clip_sound(&said);
        summary.lines.sort_by(|a, b| {
            (a.end - a.start)
                .total_cmp(&(b.end - b.start))
                .then(a.start.total_cmp(&b.start))
        });
        summary.lines.truncate(3);
        if !summary.lines.is_empty() || !summary.voice.is_empty() || lufs.is_some() {
            heard.by_id.insert(
                item.id.clone(),
                ClipHeard {
                    summary,
                    lufs,
                    sounds: None,
                },
            );
        }
    }
    // Sounds besides words for every clip with sound, short ones too.
    for item in media {
        if let Some(entry) = heard.by_id.get_mut(&item.id) {
            entry.sounds = crate::clip_sounds::clip_sounds(
                &svc.media().media_path(&item.id),
                svc.config().repo_root.clone(),
                kino_audio_plan::speech::SOUND_SURE,
            )
            .await
            .ok();
        }
    }
    (!heard.by_id.is_empty() || heard.missing.is_some()).then_some(heard)
}

/// `takeText`: each clip by its code and file and what it says (the video's captions, else what
/// whisper read from its own sound), then the burned-in mark line, the heard and sounds lines and
/// the credit kept as metadata.
fn take_text(
    candidate: &Value,
    taken: &Taken,
    captions: &[crate::footage_words::Line],
    heard: Option<&HeardClips>,
    frame: Option<(f64, f64)>,
) -> String {
    let code = text_of(candidate.get("code"));
    let title = one_line(&text_of(candidate.get("title")));
    let title = if title.is_empty() {
        text_of(candidate.get("id"))
    } else {
        title
    };
    let total: f64 = taken
        .media
        .iter()
        .map(|i| field(i, "duration").unwrap_or(0.0))
        .sum();
    let count = taken.media.len();
    let reused = if taken.reused > 0 {
        format!(
            "; {} {REUSED_LINE}, nothing downloaded",
            if taken.reused == count {
                "all".to_string()
            } else {
                taken.reused.to_string()
            }
        )
    } else {
        String::new()
    };
    let mut lines = vec![format!(
        "Imported {count} clip{} of {code} \"{}\" ({} s in all, H.264) for this video{reused}:",
        if count == 1 { "" } else { "s" },
        short(&title, 60),
        round2(total)
    )];
    let (mut heard_any, mut sound_any) = (false, false);
    for item in &taken.media {
        let footage = item.extra.get("footage");
        let label = match footage.and_then(|f| f["shot"].as_u64()) {
            Some(n) => format!("{code}.{n}"),
            None => format!(
                "{code} {}",
                stamp(number(footage.and_then(|f| f.get("start"))).unwrap_or(0.0))
            ),
        };
        let duration = field(item, "duration").unwrap_or(0.0);
        let at = number(footage.and_then(|f| f.get("cutAt")))
            .or_else(|| number(footage.and_then(|f| f.get("start"))))
            .unwrap_or(0.0);
        let captioned = crate::footage_words::says_text(captions, at, duration);
        // Else what whisper read from the clip's own sound (`hear_clips`).
        let sound = heard.and_then(|h| h.by_id.get(&item.id));
        let aloud = match sound {
            Some(s)
                if captioned.is_empty()
                    && (!s.summary.lines.is_empty() || !s.summary.voice.is_empty()) =>
            {
                kino_audio_plan::speech::clip_sound_text(s.lufs, &s.summary, s.sounds.as_ref(), 2)
            }
            _ => String::new(),
        };
        if !aloud.is_empty() {
            heard_any = true;
        }
        // Sounds besides words; clip_sound_text already lists them when the clip says something.
        let noises = match sound.and_then(|s| s.sounds.as_ref()) {
            Some(sounds) if aloud.is_empty() && captioned.is_empty() => {
                kino_audio_plan::speech::clip_sounds_text(sounds, 3)
            }
            _ => String::new(),
        };
        if sound
            .and_then(|s| s.sounds.as_ref())
            .is_some_and(|s| s.events.iter().any(|e| !s.bed.contains(&e.label)))
        {
            sound_any = true;
        }
        let level = sound
            .and_then(|s| s.lufs)
            .map_or(String::new(), |l| format!("{l:.1} LUFS · "));
        let quiet = if duration < SAYS_MIN_SECONDS {
            format!("no line (under {SAYS_MIN_SECONDS} s)")
        } else if item.extra.get("hasAudio") == Some(&Value::Bool(false)) {
            "no sound".to_string()
        } else if heard.is_none_or(|h| h.missing.is_none())
            && (!captions.is_empty() || heard.is_some())
        {
            "no voice heard".to_string()
        } else {
            "speech not read".to_string()
        };
        let quiet = if !captioned.is_empty() {
            format!("{level}{captioned}")
        } else if !aloud.is_empty() {
            aloud
        } else {
            format!("{level}{quiet}")
        };
        let quiet = if noises.is_empty() {
            quiet
        } else {
            format!("{quiet} · {noises}")
        };
        let left_out = footage
            .and_then(|f| f.get("edges"))
            .map(|edges| {
                let frames = |key: &str, place: &str| {
                    let n = number(edges.get(key)).unwrap_or(0.0);
                    (n > 0.0).then(|| {
                        format!(
                            "{n} edge frame{} at its {place}",
                            if n == 1.0 { "" } else { "s" }
                        )
                    })
                };
                let said: Vec<String> = [frames("head", "start"), frames("tail", "end")]
                    .into_iter()
                    .flatten()
                    .collect();
                format!(
                    " · left out {} (whip, flash, black or card frames the scan measured)",
                    said.join(" and ")
                )
            })
            .unwrap_or_default();
        lines.push(format!(
            "{label} {}s {}×{} {} {quiet}{left_out}",
            round2(duration),
            field(item, "width").unwrap_or(0.0),
            field(item, "height").unwrap_or(0.0),
            item.src.as_deref().unwrap_or_default()
        ));
    }
    if !taken.failed.is_empty() {
        let named: Vec<String> = taken
            .failed
            .iter()
            .take(5)
            .map(|f| {
                let label = f
                    .label
                    .clone()
                    .unwrap_or_else(|| f.n.map_or_else(|| "null".to_string(), |n| n.to_string()));
                format!("{label} ({})", f.why)
            })
            .collect();
        lines.push(format!("Not imported: {}.", named.join("; ")));
    }
    if let Some(first) = taken.media.first() {
        lines.push(format!(
            "Add one: edit {{ops:[{{op:\"add_layer\", layerType:\"video\", name, properties:{{src:\"{}\", x:0, y:0, width:{}, height:{}, mediaSourceDuration:{}}}}}]}}, or compose {{footage}} cuts them all by name.",
            first.src.as_deref().unwrap_or_default(),
            field(first, "width").unwrap_or(0.0),
            field(first, "height").unwrap_or(0.0),
            round2(field(first, "duration").unwrap_or(0.0))
        ));
    }
    if let Some(marked) = taken.media.iter().find(|item| {
        item.extra
            .get("footage")
            .and_then(|f| f["marks"].as_array())
            .is_some_and(|m| !m.is_empty())
    }) {
        lines.push(mark_line(marked, frame));
    }
    if heard_any {
        lines.push("heard: lines whisper read from each clip's own sound; \"voice heard ..., words not read\" is voice it could not read (another language, a laugh), file seconds. Keep one: edit {ops:[{op:\"keep_line\", layer, line, duck:\"<song layer>\"}]}, or by time: keep_line {layer, from, to} (scene seconds).".to_string());
    }
    // Another language: the gloss is whisper's English, a machine guess; with no multilingual
    // model yet, its one fetch.
    if taken.media.iter().any(|item| {
        heard
            .and_then(|h| h.by_id.get(&item.id))
            .is_some_and(|s| s.summary.language.is_some())
    }) {
        lines.push(format!(
            "[{}: \"...\"] is whisper's English for a line in another language and can reverse its meaning; keep_line {{layer, line}} keeps it as said, or {{from, to, text}} with the words to show.",
            kino_audio_plan::speech::GLOSS_LABEL
        ));
    }
    if heard.is_some_and(|h| h.fetching) {
        lines.push("Voice in another language: kino is fetching ggml-small.bin (488 MB, once); look source {layer} reads its lines after.".to_string());
    } else if let Some(missing) = heard
        .and_then(|h| h.missing.as_deref())
        .filter(|_| !heard_any)
    {
        lines.push(format!(
            "heard: not read ({missing}; inspect {{targets:[\"speech:<layer>\"]}} says how to install)."
        ));
    }
    if sound_any {
        lines.push("sounds: what the macOS sound classifier heard besides words (file seconds, loudest first). Keep one with no subtitle: edit {ops:[{op:\"keep_line\", layer, sound:\"<label>\"}]}.".to_string());
    }
    let credit = taken
        .media
        .first()
        .and_then(|m| m.extra.get("credit").cloned())
        .unwrap_or_else(|| take_credit(candidate));
    lines.push(format!(
        "credit kept with each file: {}",
        text_of(credit.get("line"))
    ));
    lines.join("\n")
}

// ---- the call (service-footage.mjs footageImport) -------------------------------------------

struct TakeJob {
    project: String,
    pieces: usize,
    seconds: f64,
    running: AtomicBool,
    done: tokio::sync::watch::Sender<Option<Arc<Result<Taken, String>>>>,
    finished: Mutex<Option<Instant>>,
}

/// Imports running, queued or finished in the last 10 minutes, by project, video and ask.
static TAKES: LazyLock<Mutex<HashMap<String, Arc<TakeJob>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// Imports queued or running, in order (each project's run one after another).
static QUEUE: LazyLock<Mutex<Vec<Arc<TakeJob>>>> = LazyLock::new(|| Mutex::new(Vec::new()));
/// One import at a time: a download, then FFmpeg cuts one after another.
static TAKING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

fn import_refused(code: &str, message: impl Into<String>) -> ToolResponse {
    ToolResponse::error(code, message)
}

/// `project {action:"import", file:"F1"|"F1.37"|"clip:yt-<id>", options:{shots}|{from, to}}`.
pub(crate) async fn import(
    svc: &AgentService,
    input: &Value,
    file: &str,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = crate::look::resolve_project_id(svc, input, caller)?;
    let file = file.trim().to_string();
    let mut footage = footage_of(&svc.agent_state().read(&project_id).await?);
    let mut asked = parse_ref(&file).filter(|r| !matches!(r, Ref::Top));
    let listed = |footage: &Value, asked: &Option<Ref>| -> Option<Value> {
        candidates_of(footage)
            .iter()
            .find(|e| match asked {
                Some(Ref::Code(code)) => text_of(e.get("code")) == *code,
                Some(Ref::Id(id)) => text_of(e.get("id")) == *id,
                _ => false,
            })
            .cloned()
    };
    let mut candidate = listed(&footage, &asked);
    // An F code this project does not have is most likely another project's: the found clips in
    // the media library remember which video each code named.
    let mut other_code = None;
    let mut other_ids: Vec<String> = Vec::new();
    if candidate.is_none()
        && let Some(Ref::Code(code)) = &asked
    {
        let library = svc.media().read_all_records().unwrap_or_default();
        for item in &library {
            let Some(found) = item.extra.get("footage") else {
                continue;
            };
            let id = text_of(found.get("candidate"));
            if text_of(found.get("code")) == *code
                && item.project_id.as_deref() != Some(project_id.as_str())
                && id.starts_with("clip:yt-")
                && !other_ids.contains(&id)
            {
                other_ids.push(id);
            }
        }
        if other_ids.len() == 1 {
            other_code = Some(code.clone());
            asked = Some(Ref::Id(other_ids[0].clone()));
        }
    }
    // A video another project scanned joins this project's list under a new code of its own.
    if candidate.is_none()
        && let Some(Ref::Id(id)) = &asked
        && id.starts_with("clip:yt-")
    {
        let scan_id = crate::footage_scans::scan_id_of(id).to_string();
        let data_dir = svc.config().data_dir.clone();
        if let Some(have) = crate::footage_scans::read_scan(&data_dir, &scan_id)
            .filter(|h| h["shots"].as_array().is_some_and(|s| !s.is_empty()))
        {
            let video_id = scan_id.trim_start_matches("yt-").to_string();
            let entry = json!({
                "id": id, "source": "youtube", "videoId": video_id,
                "title": text_of(have.get("title")),
                "page": format!("https://www.youtube.com/watch?v={video_id}"),
                "license": "unknown", "scan": scan_summary(&scan_id, &have),
            });
            footage = svc
                .agent_state()
                .update(&project_id, move |state| {
                    let mut footage = footage_of(state);
                    let order = footage["order"].clone();
                    add_candidates(&mut footage, std::slice::from_ref(&entry));
                    footage["order"] = order;
                    state.extra.insert("footage".into(), footage.clone());
                    footage
                })
                .await?;
            candidate = listed(&footage, &asked);
        }
    }
    let Some(candidate) = candidate else {
        let code_hint = if let Some(Ref::Code(code)) = &asked {
            let others = if other_ids.len() > 1 {
                format!(
                    " Other projects used {code} for {}: import one of them by that id (file:\"clip:yt-<id>\").",
                    other_ids
                        .iter()
                        .take(4)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            } else {
                String::new()
            };
            format!(
                " F codes belong to one project; a video scanned on this computer imports here by its id (file:\"clip:yt-<id>\"), at once.{others}"
            )
        } else {
            String::new()
        };
        let next = if matches!(asked, Some(Ref::Id(_))) {
            call_text(
                "library",
                &[("topic", json!("footage")), ("scan", json!(file))],
            )
        } else {
            call_text("library", &[("topic", json!("footage"))])
        };
        return Ok(import_refused(
            "not_found",
            format!(
                "{file} is not one of this video's found videos: search and scan first, then import the scan's shots.{code_hint}"
            ),
        )
        .with_next(next));
    };
    let code = text_of(candidate.get("code"));
    let candidate_id = text_of(candidate.get("id"));
    let joined_line = other_code
        .map(|other| {
            format!("{other} is another project's code: its video joined this one as {code}.")
        })
        .unwrap_or_default();
    let options = input
        .get("options")
        .filter(|o| o.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut asked_options = options.clone();
    for key in ["from", "to"] {
        if let Some(value) = input.get(key) {
            asked_options[key] = value.clone();
        }
    }
    // A repeated call joins the import still running, or collects its finished result.
    let mut shots_asked: Vec<String> = match options.get("shots") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => list.iter().map(|v| text_of(Some(v))).collect(),
        Some(one) => vec![text_of(Some(one))],
    };
    shots_asked.sort();
    let key = format!(
        "{project_id}\n{candidate_id}\n{}",
        json!({ "file": file, "shots": shots_asked, "from": asked_options.get("from"),
            "to": asked_options.get("to") })
    );
    let job = {
        let mut takes = TAKES.lock().unwrap_or_else(|e| e.into_inner());
        takes.retain(|_, job| {
            job.finished
                .lock()
                .map(|f| f.is_none_or(|at| at.elapsed() < RESULT_KEEP))
                .unwrap_or(true)
        });
        takes.get(&key).cloned()
    };
    let job = match job {
        Some(job) => job,
        None => {
            let data_dir = svc.config().data_dir.clone();
            let scan = candidate
                .get("scan")
                .filter(|s| s.is_object())
                .and_then(|_| {
                    crate::footage_scans::read_scan(
                        &data_dir,
                        crate::footage_scans::scan_id_of(&candidate_id),
                    )
                });
            let queued: f64 = QUEUE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|j| j.project == project_id)
                .map(|j| j.seconds)
                .sum();
            let used = imported_seconds(&footage) + queued;
            let pieces = match plan_take(&candidate, scan.as_deref(), &file, &asked_options, used) {
                Ok(pieces) => pieces,
                Err(refusal) => return Ok(*refusal),
            };
            // Offline, nothing is downloaded: only pieces a library clip already holds import.
            if crate::inspire::is_offline(svc) {
                let library = svc.media().read_all_records().unwrap_or_default();
                let (_, missing) = find_cut_clips(&library, &candidate_id, &pieces, |item| {
                    svc.media().media_path(&item.id).is_file()
                });
                if !missing.is_empty() {
                    return Ok(refuse("offline", OFFLINE, None));
                }
            }
            let marks = scan.as_ref().map_or(Value::Null, |s| s["marks"].clone());
            let (done, _) = tokio::sync::watch::channel(None);
            let job = Arc::new(TakeJob {
                project: project_id.clone(),
                pieces: pieces.len(),
                seconds: pieces.iter().map(|p| p.end - p.start).sum(),
                running: AtomicBool::new(false),
                done,
                finished: Mutex::new(None),
            });
            TAKES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key.clone(), Arc::clone(&job));
            QUEUE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(Arc::clone(&job));
            let running = Arc::clone(&job);
            let svc = svc.clone();
            let candidate = candidate.clone();
            let project = project_id.clone();
            tokio::spawn(async move {
                let result = {
                    let _one = TAKING.lock().await;
                    running.running.store(true, Ordering::Relaxed);
                    run_take(&svc, &candidate, pieces, &project, &marks).await
                };
                QUEUE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|j| !Arc::ptr_eq(j, &running));
                *running.finished.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                running.done.send_replace(Some(Arc::new(result)));
            });
            job
        }
    };
    let mut done = job.done.subscribe();
    let waited = tokio::time::timeout(IMPORT_WAIT, done.wait_for(Option::is_some))
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|r| r.clone());
    let Some(waited) = waited else {
        // Not a refusal: the import keeps going by itself, and this same call reads its result.
        let mut repeat: Vec<(&str, Value)> =
            vec![("action", json!("import")), ("file", json!(file))];
        for key in ["options", "from", "to"] {
            if let Some(value) = input.get(key) {
                repeat.push((key, value.clone()));
            }
        }
        let ahead = QUEUE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|j| j.project == project_id)
            .position(|j| Arc::ptr_eq(j, &job))
            .unwrap_or(0);
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        let running = job.running.load(Ordering::Relaxed);
        let place = if running {
            format!(
                "running now ({}: download, then an exact cut and encode each)",
                plural(job.pieces, "piece")
            )
        } else {
            format!(
                "queued, {} of this project ahead of it ({})",
                plural(ahead, "import"),
                plural(job.pieces, "piece")
            )
        };
        return Ok(ToolResponse::ok(
            json!({ "importing": code, "queued": !running, "ahead": ahead }),
            format!(
                "{code} import {place}. It keeps going by itself and the clips join the media list when it ends. Read its result with this same call: it returns the finished answer at once and downloads nothing twice; look {{mode:\"source\"}} shows the clips."
            ),
        )
        .with_next(call_text("project", &repeat)));
    };
    // The answer is told once: the next same call imports again.
    {
        let mut takes = TAKES.lock().unwrap_or_else(|e| e.into_inner());
        if takes.get(&key).is_some_and(|j| Arc::ptr_eq(j, &job)) {
            takes.remove(&key);
        }
    }
    let taken = match waited.as_ref() {
        Ok(taken) => taken,
        Err(why) if why == BOT_CHECK => return Ok(import_refused("bot_check", BOT_CHECK_ANSWER)),
        Err(why) => {
            let first: String = why.lines().next().unwrap_or("").chars().take(240).collect();
            return Ok(import_refused(
                "failed",
                format!("{code} could not be imported: {first}"),
            ));
        }
    };
    if taken.media.is_empty() {
        return Ok(import_refused(
            "failed",
            take_text(&candidate, taken, &[], None, None),
        ));
    }
    // What the clips say: the video's captions (kept since the scan, so usually no new request),
    // only for a clip long enough to carry a line.
    let captions = if taken
        .media
        .iter()
        .any(|item| field(item, "duration").unwrap_or(0.0) >= SAYS_MIN_SECONDS)
    {
        crate::footage_words::captions(svc, &candidate).await
    } else {
        crate::footage_words::Captions::None
    };
    // The video's frame, so a burned-in mark's crop numbers fit the scene they go into.
    let marked = taken.media.iter().any(|item| {
        item.extra
            .get("footage")
            .and_then(|f| f["marks"].as_array())
            .is_some_and(|m| !m.is_empty())
    });
    let frame = if marked {
        svc.store()
            .get_project(&project_id)
            .await
            .ok()
            .flatten()
            .and_then(|entry| {
                crate::check_facts::video_scene(&entry.document)
                    .map(|scene| (scene.width, scene.height))
            })
    } else {
        None
    };
    // What the clips say in their own sound where the captions say nothing (whisper, kept).
    let heard = hear_clips(svc, &project_id, &taken.media, captions.lines()).await;
    let text = [
        joined_line,
        take_text(&candidate, taken, captions.lines(), heard.as_ref(), frame),
    ]
    .into_iter()
    .filter(|l| !l.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    let media: Vec<Value> = taken
        .media
        .iter()
        .map(|item| {
            json!({
                "id": item.id, "src": item.src, "name": item.name,
                "duration": item.extra.get("duration"), "width": item.extra.get("width"),
                "height": item.extra.get("height"),
                "shot": item.extra.get("footage").and_then(|f| f.get("shot")).cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    let failed: Vec<Value> = taken
        .failed
        .iter()
        .map(|f| {
            let mut entry = json!({ "n": f.n, "why": f.why });
            if let Some(label) = &f.label {
                entry["label"] = json!(label);
            }
            entry
        })
        .collect();
    let mut data = json!({ "code": code, "media": media, "failed": failed });
    if let Some(marks) = taken
        .media
        .iter()
        .find_map(|item| item.extra.get("footage").map(|f| &f["marks"]))
        .filter(|m| m.as_array().is_some_and(|m| !m.is_empty()))
    {
        data["marks"] = marks.clone();
    }
    Ok(ToolResponse::ok(data, text).with_next(call_text("look", &[("mode", json!("source"))])))
}

/// One queued import: reuses clips already cut, downloads and cuts the rest, and saves what the
/// project imported (for the 15 min cap) even when no call collects the answer.
async fn run_take(
    svc: &AgentService,
    candidate: &Value,
    pieces: Vec<Piece>,
    project_id: &str,
    marks: &Value,
) -> Result<Taken, String> {
    let candidate_id = text_of(candidate.get("id"));
    let library = svc.media().read_all_records().unwrap_or_default();
    let (have, missing) = find_cut_clips(&library, &candidate_id, &pieces, |item| {
        svc.media().media_path(&item.id).is_file()
    });
    // A reused clip another project cut is noted as used here too.
    let foreign: BTreeSet<String> = have
        .iter()
        .filter(|item| !kino_store::media_allowed_in(item, project_id))
        .map(|item| item.id.clone())
        .collect();
    if !foreign.is_empty() {
        let _ = svc.media().note_media_use(project_id, &foreign).await;
    }
    let taken = if missing.is_empty() {
        Taken {
            media: Vec::new(),
            failed: Vec::new(),
            reused: 0,
        }
    } else {
        take_footage(svc, candidate, missing, project_id, marks).await?
    };
    let reused = have.len();
    let mut media: Vec<MediaRecord> = have.into_iter().chain(taken.media).collect();
    let start_of = |m: &MediaRecord| number(m.extra.get("footage").and_then(|f| f.get("start")));
    media.sort_by(|a, b| {
        start_of(a)
            .unwrap_or(0.0)
            .total_cmp(&start_of(b).unwrap_or(0.0))
    });
    if !media.is_empty() {
        let rows: Vec<(Option<u64>, f64)> = media
            .iter()
            .map(|m| {
                (
                    m.extra.get("footage").and_then(|f| f["shot"].as_u64()),
                    field(m, "duration").unwrap_or(0.0),
                )
            })
            .collect();
        let id = candidate_id.clone();
        let _ = svc
            .agent_state()
            .update(project_id, move |state| {
                let mut footage = footage_of(state);
                let Some(entry) = footage["candidates"]
                    .as_array_mut()
                    .and_then(|l| l.iter_mut().find(|e| text_of(e.get("id")) == id))
                else {
                    return;
                };
                // A shot this project already counted is not counted again.
                let mut shots: Vec<u64> = entry
                    .pointer("/imported/shots")
                    .and_then(Value::as_array)
                    .map(|l| l.iter().filter_map(Value::as_u64).collect())
                    .unwrap_or_default();
                let counted = shots.clone();
                let added: f64 = rows
                    .iter()
                    .filter(|(shot, _)| shot.is_none_or(|n| !counted.contains(&n)))
                    .map(|(_, seconds)| seconds)
                    .sum();
                for n in rows.iter().filter_map(|(shot, _)| *shot) {
                    if !shots.contains(&n) {
                        shots.push(n);
                    }
                }
                let before = number(entry.pointer("/imported/seconds")).unwrap_or(0.0);
                entry["imported"] = json!({ "shots": shots, "seconds": round2(before + added) });
                state.extra.insert("footage".into(), footage);
            })
            .await;
    }
    Ok(Taken {
        media,
        failed: taken.failed,
        reused,
    })
}
