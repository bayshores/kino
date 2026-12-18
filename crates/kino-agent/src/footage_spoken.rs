//! The footage finder's local ears (`backend/footage-finder/spoken.mjs`, index.mjs `spoken`): what
//! is SAID in the scanned stretches of a found video that has no captions. footage_words.rs reads
//! YouTube's captions; when there are none and the agent asked for words (library footage
//! said:"..."), this listens to the scanned stretches on this computer with kino's own whisper path
//! (transcripts.rs) and answers lines shaped as captions are, so `apply_said` ranks the shots that
//! say them first.
//!
//! Bounded: only the stretches the scan already looked at, at most `SPOKEN_MAX_SECONDS` of them in
//! one call, one audio-only download of those stretches (behind the YouTube job lock, at low
//! priority, into a temp folder removed after), one listening at a time, and every listened stretch
//! is kept in `<data>/footage/spoken/<video id>.json` so a second ask for it costs nothing. The
//! folder keeps at most 500 files and 20 MB, the oldest first (the original keeps every file).
//! Offline, only kept stretches answer.
//!
//! The English model reads other languages as sound-alike words, so each stretch is heard once more
//! in its own language when the multilingual model file is already on this computer
//! (`transcripts::hear_in_own_language`, never fetched here); its lines then carry whisper's English
//! as `gloss`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::AgentService;
use crate::footage_finder::{TempFolder, is_video_id, number, round_to, runtime_args, text_of};
use crate::footage_words::Line;
use crate::ref_fetch::{BOT_CHECK, NO_JS_RUNTIME};

/// The most seconds of a video one call listens to (`SPOKEN_MAX_SECONDS`).
pub(crate) const SPOKEN_MAX_SECONDS: f64 = 120.0;
/// The most one audio download may take (the original's 300 s).
const DOWNLOAD_SECONDS: u64 = 300;
/// Most files and bytes the spoken folder keeps; the oldest go first.
const FILES_MOST: usize = 500;
const BYTES_MOST: u64 = 20 * 1024 * 1024;

/// Said after "No captions on this video." once: the way to find a shot by its words anyway
/// (`LISTEN_HINT`). The speed is what two proofs measured for 60 s of speech, audio cut included,
/// the YouTube download not: a rough rule, not a promise.
pub(crate) const LISTEN_HINT: &str = "said:\"<words>\" listens to the scanned part on this computer (English only, about 6 to 13 s per minute of video, plus the download) and puts the shots that say them first.";

/// What listening gave: the lines (captions-shaped, `local`), or why it could not be done.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Spoken {
    Heard {
        /// "en", or the first other language a stretch was heard in.
        lang: String,
        lines: Vec<Line>,
        /// Seconds listened to, and seconds of the scan not listened to.
        listened: u64,
        left: u64,
    },
    None(String),
}

fn round1(value: f64) -> f64 {
    round_to(value, 1)
}

/// Whitespace runs as one space, cut to `most` characters (the original's error wording).
fn plain(text: &str, most: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(most)
        .collect()
}

/// `spokenBudget`: the windows to listen to, in order, whole ones only, up to `most` seconds in
/// all (the first always), and the seconds not listened to.
pub(crate) fn spoken_budget(windows: &[(f64, f64)], most: f64) -> (Vec<(f64, f64)>, u64) {
    let mut listen = Vec::new();
    let mut used = 0.0;
    let mut left = 0.0;
    for &(start, end) in windows {
        let length = (end - start).max(0.0);
        if used + length <= most || listen.is_empty() {
            listen.push((start, end));
            used += length;
        } else {
            left += length;
        }
    }
    (listen, left.round() as u64)
}

/// `spokenArgs`: the sound alone of `windows`, one file each, `said.<start>.<ext>` in `folder`.
pub(crate) fn spoken_args(
    video_id: &str,
    folder: &Path,
    windows: &[(f64, f64)],
    runtime: &(String, PathBuf),
) -> Vec<OsString> {
    let mut args = runtime_args(runtime);
    args.extend(crate::footage_finder::ytdlp_args(&[
        "--no-playlist",
        "--no-part",
        "--no-mtime",
        "--no-write-thumbnail",
        "--no-write-info-json",
        "-f",
        "wa/ba/b",
    ]));
    for (start, end) in windows {
        args.push("--download-sections".into());
        args.push(format!("*{}-{}", round1(*start), round1(*end)).into());
    }
    let ffmpeg = kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path;
    if ffmpeg.is_absolute() {
        args.push("--ffmpeg-location".into());
        args.push(ffmpeg.into());
    }
    args.push("-o".into());
    args.push(folder.join("said.%(section_start)s.%(ext)s").into());
    args.push(format!("https://www.youtube.com/watch?v={video_id}").into());
    args
}

/// `spokenLines`: a transcript's lines as captions give them, in the video's seconds (`offset`:
/// where the stretch starts), in time order. A stretch heard in another language gives the words
/// as said and `gloss`, whisper's English for the line.
pub(crate) fn spoken_lines(
    transcript: &kino_audio_plan::speech::Transcript,
    offset: f64,
) -> Vec<Line> {
    let mut lines: Vec<Line> = kino_audio_plan::speech::clip_lines(transcript, usize::MAX)
        .into_iter()
        .map(|line| Line {
            start: round1(line.start + offset),
            end: round1(line.end + offset),
            text: line.text,
            gloss: line.english.filter(|e| !e.is_empty()),
        })
        .collect();
    lines.sort_by(|a, b| a.start.total_cmp(&b.start));
    lines
}

/// One listened stretch as kept: its window, its lines and the language it was heard in.
#[derive(Debug, Clone)]
struct Stretch {
    start: f64,
    end: f64,
    lines: Vec<Line>,
    language: Option<String>,
}

fn spoken_folder(data_dir: &Path) -> PathBuf {
    data_dir.join("footage").join("spoken")
}

fn read_kept(file: &Path) -> Vec<Stretch> {
    let Some(saved) = std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Vec::new();
    };
    saved["stretches"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|stretch| {
            Some(Stretch {
                start: number(stretch.get("start"))?,
                end: number(stretch.get("end"))?,
                lines: crate::footage_words::lines_of(&stretch["lines"]),
                language: stretch["language"].as_str().map(str::to_string),
            })
        })
        .collect()
}

fn keep(file: &Path, stretches: &[Stretch]) -> std::io::Result<()> {
    let folder = file.parent().unwrap_or(file);
    std::fs::create_dir_all(folder)?;
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let stretches: Vec<Value> = stretches
        .iter()
        .map(|s| {
            let mut out = json!({ "start": s.start, "end": s.end,
                "lines": crate::footage_words::lines_json(&s.lines) });
            if let Some(language) = &s.language {
                out["language"] = json!(language);
            }
            out
        })
        .collect();
    let part = file.with_extension("json.part");
    std::fs::write(
        &part,
        serde_json::to_vec(&json!({ "at": at, "stretches": stretches }))?,
    )?;
    std::fs::rename(&part, file)?;
    crate::footage_words::prune(folder, FILES_MOST, BYTES_MOST);
    Ok(())
}

/// Hears one downloaded stretch: the English model, then (when the multilingual model is already
/// here and whisper is sure of another language) once more in that language.
async fn transcribe(file: &Path) -> Result<kino_audio_plan::speech::Transcript, String> {
    let english = crate::transcripts::hear_file(file).await?;
    Ok(crate::transcripts::hear_in_own_language(file, &[], english).await)
}

struct Ask {
    data_dir: PathBuf,
    command: PathBuf,
    offline: bool,
    video_id: String,
    windows: Vec<(f64, f64)>,
}

/// `listenToVideo`: listens to the windows of one YouTube video. Never fails: a reason instead.
async fn listen_to_video(ask: Ask) -> Spoken {
    let _one = LISTENING.lock().await;
    let (listen, left) = spoken_budget(&ask.windows, SPOKEN_MAX_SECONDS);
    let file = spoken_folder(&ask.data_dir).join(format!("{}.json", ask.video_id));
    let mut kept = read_kept(&file);
    let have = |kept: &[Stretch], (start, end): (f64, f64)| {
        kept.iter()
            .find(|s| (s.start - start).abs() < 0.5 && (s.end - end).abs() < 0.5)
            .cloned()
    };
    let missing: Vec<(f64, f64)> = listen
        .iter()
        .copied()
        .filter(|w| have(&kept, *w).is_none())
        .collect();
    let mut done: Vec<Stretch> = listen.iter().filter_map(|w| have(&kept, *w)).collect();
    let listened = listen.iter().map(|(s, e)| e - s).sum::<f64>().round() as u64;
    if !missing.is_empty() {
        if ask.offline {
            return Spoken::None("kino is offline".to_string());
        }
        let Some(runtime) = crate::ref_fetch::js_runtime(&crate::ref_fetch::tool_folders()) else {
            return Spoken::None(NO_JS_RUNTIME.to_string());
        };
        if crate::ref_fetch::youtube_paused() {
            return Spoken::None("YouTube is paused after a bot check".to_string());
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let folder = TempFolder(
            std::env::temp_dir().join(format!("kino-footage-{}-{stamp}", std::process::id())),
        );
        if let Err(error) = std::fs::create_dir_all(&folder.0) {
            return Spoken::None(plain(&error.to_string(), 120));
        }
        {
            let _youtube = crate::ref_fetch::job_lock().lock().await;
            if crate::ref_fetch::youtube_paused() {
                return Spoken::None("YouTube is paused after a bot check".to_string());
            }
            let args = spoken_args(&ask.video_id, &folder.0, &missing, &runtime);
            let command = ask.command.clone();
            let ran = tokio::task::spawn_blocking(move || {
                crate::ref_fetch::run_ytdlp(&command, &args, Duration::from_secs(DOWNLOAD_SECONDS))
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            if let Err(why) = ran {
                if why == BOT_CHECK {
                    crate::ref_fetch::note_bot_check();
                }
                return Spoken::None(plain(&why, 120));
            }
        }
        let names: Vec<String> = std::fs::read_dir(&folder.0)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        for (start, end) in missing {
            let name = names.iter().find(|name| {
                let rest = name.strip_prefix("said.").unwrap_or("");
                let (at, ext) = rest.rsplit_once('.').unwrap_or(("", ""));
                !ext.is_empty()
                    && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                    && at.parse::<f64>().is_ok_and(|at| (at - start).abs() < 0.5)
            });
            let Some(name) = name else {
                continue;
            };
            // No speech model or no whisper: said once, with how to fix it (the error's own words).
            let transcript = match transcribe(&folder.0.join(name)).await {
                Ok(transcript) => transcript,
                Err(why) => return Spoken::None(plain(&why, 160)),
            };
            let stretch = Stretch {
                start,
                end,
                lines: spoken_lines(&transcript, start),
                language: transcript
                    .language
                    .clone()
                    .filter(|l| !l.is_empty() && l != "en"),
            };
            kept.push(stretch.clone());
            done.push(stretch);
            let _ = keep(&file, &kept);
        }
    }
    let mut lines: Vec<Line> = done.iter().flat_map(|s| s.lines.clone()).collect();
    lines.sort_by(|a, b| a.start.total_cmp(&b.start));
    let lang = done
        .iter()
        .find_map(|s| s.language.clone())
        .unwrap_or_else(|| "en".to_string());
    Spoken::Heard {
        lang,
        lines,
        listened,
        left,
    }
}

struct Job {
    done: tokio::sync::watch::Sender<Option<Spoken>>,
    finished: Mutex<Option<Instant>>,
}

/// Listenings running or finished in the last 10 minutes, by video and windows.
static LISTENS: LazyLock<Mutex<HashMap<String, Arc<Job>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// One listening at a time.
static LISTENING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The lines said in `windows` of a found video, or why there are none; `None` while it still
/// listens after `wait` (the same call again joins it). Commons clips are never listened to.
pub(crate) async fn spoken(
    svc: &AgentService,
    candidate: &Value,
    windows: &[(f64, f64)],
    wait: Duration,
) -> Option<Spoken> {
    let video_id = text_of(candidate.get("videoId"));
    if text_of(candidate.get("source")) == "commons" || !is_video_id(&video_id) {
        return Some(Spoken::None("not a YouTube video".to_string()));
    }
    let key = format!("{video_id}\n{}", json!(windows));
    let job = {
        let mut listens = LISTENS.lock().unwrap_or_else(|e| e.into_inner());
        listens.retain(|_, job| {
            job.finished
                .lock()
                .map(|f| f.is_none_or(|at| at.elapsed() < crate::footage_finder::RESULT_KEEP))
                .unwrap_or(true)
        });
        if let Some(job) = listens.get(&key) {
            Arc::clone(job)
        } else {
            let (done, _) = tokio::sync::watch::channel(None);
            let job = Arc::new(Job {
                done,
                finished: Mutex::new(None),
            });
            listens.insert(key.clone(), Arc::clone(&job));
            let ask = Ask {
                data_dir: svc.config().data_dir.clone(),
                command: crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref()),
                offline: crate::inspire::is_offline(svc),
                video_id,
                windows: windows.to_vec(),
            };
            let running = Arc::clone(&job);
            tokio::spawn(async move {
                let heard = listen_to_video(ask).await;
                *running.finished.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                running.done.send_replace(Some(heard));
            });
            job
        }
    };
    let mut done = job.done.subscribe();
    let heard = tokio::time::timeout(wait, done.wait_for(Option::is_some))
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|r| r.clone());
    // A failure is told once: the next same call tries again.
    if matches!(heard, Some(Spoken::None(_))) {
        let mut listens = LISTENS.lock().unwrap_or_else(|e| e.into_inner());
        if listens.get(&key).is_some_and(|j| Arc::ptr_eq(j, &job)) {
            listens.remove(&key);
        }
    }
    heard
}
