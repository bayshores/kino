//! YouTube reference clip downloads for study: runs yt-dlp with
//! its own user agent, no config, cookies or cache, a copy of the first 90 s at 360p when it can
//! (never over 1080p), kept as `<data_dir>/inspire/clips/<video id>.<ext>` (512 MiB in all, the
//! oldest deleted first) and studied like a video on this Mac (`references::measure_file`).
//! One reference job (a download, then its ffmpeg study) runs at a time, at low priority, on a
//! blocking thread, and a download that takes over 180 s is stopped.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use kino_render_gpu::FfmpegPipeConfig;

use crate::references::{RefRecord, measure_file};

/// Error message returned when yt-dlp is not installed.
#[cfg(target_os = "macos")]
pub(crate) const NO_YTDLP: &str = "yt-dlp is not installed, so kino cannot search YouTube. Install it (brew install yt-dlp) or set KINO_YTDLP to its path.";
/// Error message returned when yt-dlp is not installed.
#[cfg(not(target_os = "macos"))]
pub(crate) const NO_YTDLP: &str = "yt-dlp is not installed, so kino cannot search YouTube. Install it (with your package manager or from github.com/yt-dlp/yt-dlp) or set KINO_YTDLP to its path.";
/// Added to a failed download when kino found no JavaScript runtime for yt-dlp.
#[cfg(target_os = "macos")]
pub(crate) const NO_JS_RUNTIME: &str = "yt-dlp needs a JavaScript runtime (deno, node or bun) to download from YouTube, and kino found none. Install deno (brew install deno) or set KINO_YTDLP_JS to one.";
/// Added to a failed download when kino found no JavaScript runtime for yt-dlp.
#[cfg(not(target_os = "macos"))]
pub(crate) const NO_JS_RUNTIME: &str = "yt-dlp needs a JavaScript runtime (deno, node or bun) to download from YouTube, and kino found none. Install deno (from deno.com) or set KINO_YTDLP_JS to one.";
pub(crate) const BOT_CHECK: &str = "YouTube asked to sign in to prove this is not a bot. kino never signs in or sends cookies, so it cannot read this video's cuts from this network now.";
/// The part of each video kino measures, the picture height it asks for first, and the most it
/// ever takes.
const MEASURE_SECONDS: u32 = 90;
const WANTED_HEIGHT: u32 = 360;
const MAX_HEIGHT: u32 = 1080;
/// Downloaded copies kept on disk; the oldest are deleted first.
pub(crate) const CLIPS_KEPT_BYTES: u64 = 512 * 1024 * 1024;
const DOWNLOAD_SECONDS: u64 = 180;
/// A page read (`--dump-json`) is stopped after 60 s, or past 4,000,000 bytes printed
/// (`runYtDlp` timeoutMs and its stdout cap).
const LOOKUP_SECONDS: u64 = 60;
const STDOUT_MOST: u64 = 4_000_000;
pub(crate) const PRIVATE_ARGS: [&str; 5] = [
    "--ignore-config",
    "--no-cookies",
    "--no-cache-dir",
    "--no-warnings",
    "--no-color",
];
const TOOL_FOLDERS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];
const HOME_TOOL_FOLDERS: [&str; 3] = [".deno/bin", ".bun/bin", ".local/bin"];
const JS_RUNTIMES: [&str; 3] = ["deno", "node", "bun"];

/// Cooldown after YouTube's bot check during which automatic downloads pause.
const BOT_CHECK_PAUSE: Duration = Duration::from_secs(15 * 60);

/// The one reference job at a time: a download and its study, or a local file's study.
pub(crate) fn job_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Until when YouTube downloads wait after its bot check (`createYouTubeGate` pausedUntil).
fn paused_until() -> &'static Mutex<Option<Instant>> {
    static UNTIL: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    UNTIL.get_or_init(Mutex::default)
}

/// Whether YouTube downloads wait now, after its bot check (`youtube.paused()`).
pub(crate) fn youtube_paused() -> bool {
    is_paused(
        *paused_until().lock().unwrap_or_else(|e| e.into_inner()),
        Instant::now(),
    )
}

/// Holds YouTube downloads back after its bot check met now (`noteBotCheck`).
pub(crate) fn note_bot_check() {
    let mut until = paused_until().lock().unwrap_or_else(|e| e.into_inner());
    *until = pause_after_check(*until, Instant::now());
}

/// Whether `until` still holds downloads back at `now`.
fn is_paused(until: Option<Instant>, now: Instant) -> bool {
    until.is_some_and(|until| now < until)
}

/// The pause after a bot check met at `now`: a check met while paused (a forced try) does not
/// stretch it (`noteBotCheck`).
fn pause_after_check(until: Option<Instant>, now: Instant) -> Option<Instant> {
    if is_paused(until, now) {
        until
    } else {
        Some(now + BOT_CHECK_PAUSE)
    }
}

/// The yt-dlp kino runs: the configured one, else KINO_YTDLP, else Homebrew's, else the PATH's.
pub(crate) fn ytdlp_command(configured: Option<&Path>) -> PathBuf {
    if let Some(path) = configured {
        return path.to_path_buf();
    }
    if let Some(path) = std::env::var_os("KINO_YTDLP").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    TOOL_FOLDERS
        .iter()
        .map(|folder| Path::new(folder).join("yt-dlp"))
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("yt-dlp"))
}

/// The folders yt-dlp looks in for ffmpeg and a JavaScript runtime: kino's PATH, then the usual
/// install folders.
pub(crate) fn tool_folders() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let extra = TOOL_FOLDERS.iter().map(PathBuf::from).chain(
        home.iter()
            .flat_map(|home| HOME_TOOL_FOLDERS.iter().map(move |f| home.join(f))),
    );
    for folder in extra {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// yt-dlp's JavaScript runtime for YouTube's challenge: KINO_YTDLP_JS (`name:path` or a path),
/// else deno, node or bun from the tool folders.
pub(crate) fn js_runtime(folders: &[PathBuf]) -> Option<(String, PathBuf)> {
    if let Some(wanted) = std::env::var("KINO_YTDLP_JS")
        .ok()
        .filter(|w| !w.is_empty())
    {
        if let Some((name, path)) = wanted.split_once(':')
            && ["deno", "node", "bun", "quickjs"].contains(&name)
        {
            return Some((name.to_string(), PathBuf::from(path)));
        }
        let path = PathBuf::from(&wanted);
        let base = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let name = JS_RUNTIMES
            .iter()
            .find(|name| base.as_deref().is_some_and(|b| b.starts_with(*name)))
            .unwrap_or(&"node");
        return Some((name.to_string(), path));
    }
    JS_RUNTIMES.iter().find_map(|name| {
        folders
            .iter()
            .map(|folder| folder.join(name))
            .find(|path| path.is_file())
            .map(|path| (name.to_string(), path))
    })
}

/// The yt-dlp arguments that download the copy kino measures into `folder` (after PRIVATE_ARGS).
pub(crate) fn download_args(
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
    let capped = format!("[height<={MAX_HEIGHT}]");
    for arg in [
        "--no-playlist",
        "--no-part",
        "--no-mtime",
        "--no-write-thumbnail",
        "--no-write-info-json",
        // The download's one read of the page also says what the page says.
        "--dump-json",
        "--no-simulate",
        "-f",
        &format!("b{capped}/bv*{capped}+ba/w{capped}"),
        "-S",
        &format!("res:{WANTED_HEIGHT}"),
        "--download-sections",
        &format!("*0-{MEASURE_SECONDS}"),
    ] {
        args.push(arg.into());
    }
    if let Some(ffmpeg) = ffmpeg {
        args.push("--ffmpeg-location".into());
        args.push(ffmpeg.into());
    }
    args.push("--merge-output-format".into());
    args.push("mp4".into());
    args.push("-o".into());
    args.push(folder.join("clip.%(ext)s").into());
    args.push(format!("https://www.youtube.com/watch?v={video_id}").into());
    args
}

fn clips_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("inspire").join("clips")
}

/// The kept copy of a video, if one is on disk.
fn kept_clip(data_dir: &Path, video_id: &str) -> Option<PathBuf> {
    ["mp4", "webm"]
        .iter()
        .map(|ext| clips_dir(data_dir).join(format!("{video_id}.{ext}")))
        .find(|path| fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0))
}

/// Why yt-dlp can never play a video from here, or None.
fn cannot_play(line: &str) -> Option<&'static str> {
    let lower = line.to_ascii_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if any(&[
        "in your country",
        "from your location",
        "geo restrict",
        "geo-restrict",
        "georestrict",
    ]) {
        Some("region")
    } else if any(&[
        "members only",
        "members-only",
        "channel's members",
        "join this channel",
    ]) {
        Some("members only")
    } else if any(&[
        "confirm your age",
        "age restrict",
        "age-restrict",
        "inappropriate for some users",
    ]) {
        Some("age")
    } else if lower.contains("private video") {
        Some("private")
    } else {
        None
    }
}

/// A download YouTube turned down, twice.
pub(crate) const YOUTUBE_REFUSED: &str = "YouTube answered with an error when kino asked for the \
     video's picture, twice. That usually passes: try it again in a few minutes.";

/// Why the ffmpeg yt-dlp ran for a part of a video stopped, from all they wrote; `None` when
/// yt-dlp gave another reason. ffmpeg stops with code 8 when the server answers with an error.
fn ffmpeg_reason(line: &str, lines: &[&str]) -> Option<String> {
    let (_, code) = line.split_once("ffmpeg exited with code ")?;
    let said = lines
        .iter()
        .rev()
        .find(|l| !l.starts_with("ERROR") && l.contains("Error"));
    let server = said.is_none_or(|l| l.contains("Server returned") || l.contains("HTTP error"));
    if code.trim() == "8" && server {
        return Some(YOUTUBE_REFUSED.to_string());
    }
    let said: String = said?.chars().take(200).collect();
    Some(format!("ffmpeg could not read the video: {said}"))
}

/// Runs yt-dlp, and once more when YouTube turned a link of its down: a new run gets new links.
pub(crate) fn run_ytdlp(
    command: &Path,
    args: &[OsString],
    limit: Duration,
) -> Result<String, String> {
    let ran = run_once(command, args, limit);
    if ran.as_ref().is_err_and(|why| why == YOUTUBE_REFUSED) {
        // The stopped run may have left half a file, which yt-dlp would take as downloaded.
        let mut again: Vec<OsString> = vec!["--force-overwrites".into()];
        again.extend_from_slice(args);
        return run_once(command, &again, limit);
    }
    ran
}

/// Runs yt-dlp, and ends its whole process group (the ffmpeg it started too) once standard input
/// closes: kino holds the other end, so it closes when kino ends, however it ended (killed by an
/// agent's own time limit, say).
const ENDS_WITH_KINO: &str = "exec 3<&0 </dev/null
(read -r _ <&3; kill -9 0) >/dev/null 2>&1 &
watch=$!
\"$@\" 3<&-
code=$?
kill $watch 2>/dev/null
exit $code";
/// The shell's exit code for a program that is not there.
const NOT_FOUND: i32 = 127;

/// Runs yt-dlp at low priority in its own process group, stopped after `limit`; its standard
/// output (at most `STDOUT_MOST` bytes, past that it is stopped). The error is the original's
/// plain reason.
fn run_once(command: &Path, args: &[OsString], limit: Duration) -> Result<String, String> {
    let folders = tool_folders();
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", ENDS_WITH_KINO, "yt-dlp"])
        .arg(command)
        .args(PRIVATE_ARGS)
        .args(args)
        .env(
            "PATH",
            std::env::join_paths(&folders).unwrap_or_else(|_| OsString::from("/usr/bin:/bin")),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::audio_peaks::lower_priority(&mut cmd);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("yt-dlp could not start: {e}"))?;
    // Held until this call is over: `ENDS_WITH_KINO` reads its end as kino's.
    let _alive = child.stdin.take();
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut said = Vec::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_end(&mut said);
        }
        let said = String::from_utf8_lossy(&said).into_owned();
        let from = said.len().saturating_sub(4000);
        let from = (from..said.len())
            .find(|i| said.is_char_boundary(*i))
            .unwrap_or(said.len());
        said[from..].to_string()
    });
    let stdout = child.stdout.take();
    let over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let printed = std::thread::spawn({
        let over = over.clone();
        move || {
            let mut out = Vec::new();
            if let Some(stdout) = stdout {
                let _ = stdout.take(STDOUT_MOST + 1).read_to_end(&mut out);
            }
            if out.len() as u64 > STDOUT_MOST {
                over.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            out
        }
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            // It printed past the limit: stopped, as the original stops one over 4 MB.
            Ok(None) if over.load(std::sync::atomic::Ordering::Relaxed) => {
                stop_group(&mut child);
                break child.try_wait().ok().flatten();
            }
            Ok(None) if Instant::now() >= deadline => {
                stop_group(&mut child);
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                stop_group(&mut child);
                return Err(format!("yt-dlp could not be watched: {e}"));
            }
        }
    };
    let said = reader.join().unwrap_or_default();
    let printed = printed.join().unwrap_or_default();
    let Some(status) = status else {
        return Err(format!("yt-dlp took longer than {} s.", limit.as_secs()));
    };
    if status.success() && !over.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(String::from_utf8_lossy(&printed).into_owned());
    }
    if status.code() == Some(NOT_FOUND) {
        return Err(NO_YTDLP.to_string());
    }
    let lines: Vec<&str> = said
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let line = lines
        .iter()
        .find(|l| l.starts_with("ERROR"))
        .or(lines.last())
        .copied()
        .unwrap_or("");
    if let Some(reason) = cannot_play(line) {
        return Err(format!(
            "yt-dlp cannot play this video from here ({reason})."
        ));
    }
    if line.to_ascii_lowercase().contains("sign in to confirm") {
        return Err(BOT_CHECK.to_string());
    }
    if let Some(reason) = ffmpeg_reason(line, &lines) {
        return Err(reason);
    }
    let line: String = line
        .trim_start_matches("ERROR:")
        .trim()
        .chars()
        .take(200)
        .collect();
    if line.is_empty() {
        Err(format!(
            "yt-dlp failed: exit code {}",
            status.code().unwrap_or(-1)
        ))
    } else {
        Err(format!("yt-dlp failed: {line}"))
    }
}

/// Stops yt-dlp and the ffmpeg it started.
fn stop_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: kill only sends a signal to the process group this call started.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Keeps the newest copies within `max_bytes`, deleting the oldest (by modified time) first;
/// `keep` stays whatever its age.
pub(crate) fn prune_clips(dir: &Path, max_bytes: u64, keep: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut found: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = found.iter().map(|(_, size, _)| size).sum();
    found.sort();
    for (_, size, path) in found {
        if total <= max_bytes {
            break;
        }
        if path != keep && fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}

/// The copy of a YouTube video kino studies: the kept one (marked as just used), else downloaded
/// once into the clip cache. For 15 minutes after YouTube's bot check nothing is downloaded,
/// unless `force` (the agent asked to measure it again). Blocking; the caller holds `job_lock`.
pub(crate) fn fetch_clip(
    data_dir: &Path,
    video_id: &str,
    command: &Path,
    force: bool,
) -> Result<(PathBuf, serde_json::Value), String> {
    if let Some(kept) = kept_clip(data_dir, video_id) {
        if let Ok(file) = fs::File::options().write(true).open(&kept) {
            let _ = file.set_modified(SystemTime::now());
        }
        return Ok((kept, serde_json::Value::Null));
    }
    let pause = paused_until();
    if !force
        && is_paused(
            *pause.lock().unwrap_or_else(|e| e.into_inner()),
            Instant::now(),
        )
    {
        return Err(BOT_CHECK.to_string());
    }
    let dir = clips_dir(data_dir);
    let work = dir.join(format!(".{video_id}.partial"));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|e| format!("its download folder could not be made: {e}"))?;
    let folders = tool_folders();
    let runtime = js_runtime(&folders);
    let ffmpeg = FfmpegPipeConfig::default().ffmpeg_path;
    let ffmpeg = ffmpeg.is_absolute().then_some(ffmpeg.as_path());
    let args = download_args(video_id, &work, ffmpeg, runtime.as_ref());
    let ran = run_ytdlp(command, &args, Duration::from_secs(DOWNLOAD_SECONDS));
    if ran.as_ref().is_err_and(|why| why == BOT_CHECK) {
        let mut until = pause.lock().unwrap_or_else(|e| e.into_inner());
        *until = pause_after_check(*until, Instant::now());
    }
    let made = ran.and_then(|printed| {
        let file = fs::read_dir(&work)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.file_stem().is_some_and(|s| s == "clip")
                    && path
                        .extension()
                        .is_some_and(|ext| ext == "mp4" || ext == "webm")
            })
            .ok_or("yt-dlp downloaded nothing.")?;
        let ext = file.extension().map(|e| e.to_string_lossy().into_owned());
        let kept = dir.join(format!("{video_id}.{}", ext.unwrap_or_default()));
        kino_store::atomic::move_into_place(&file, &kept)
            .map_err(|e| format!("its copy could not be kept: {e}"))?;
        Ok((kept, page_in(&printed, video_id)))
    });
    let _ = fs::remove_dir_all(&work);
    match made {
        Ok((kept, page)) => {
            prune_clips(&dir, CLIPS_KEPT_BYTES, &kept);
            Ok((kept, page))
        }
        Err(why) if runtime.is_none() && why.starts_with("yt-dlp failed") => {
            Err(format!("{why} {NO_JS_RUNTIME}"))
        }
        Err(why) => Err(why),
    }
}

/// The page's description of this video among the lines yt-dlp printed, or null.
fn page_in(printed: &str, video_id: &str) -> serde_json::Value {
    printed
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|entry| entry["id"].as_str() == Some(video_id))
        .unwrap_or_default()
}

/// The yt-dlp arguments that read one video's page, downloading nothing (`lookupYouTube`).
fn lookup_args(video_id: &str) -> Vec<OsString> {
    [
        "--no-playlist",
        "--skip-download",
        "--dump-json",
        "--ignore-no-formats-error",
    ]
    .into_iter()
    .map(OsString::from)
    .chain([format!("https://www.youtube.com/watch?v={video_id}").into()])
    .collect()
}

/// One video's metadata from its page (`lookupYouTube`, `parseVideoInfo`): the last line yt-dlp
/// prints, which must describe this video. Blocking, stopped after 60 s.
pub(crate) fn lookup_video(command: &Path, video_id: &str) -> Result<serde_json::Value, String> {
    let printed = run_ytdlp(
        command,
        &lookup_args(video_id),
        Duration::from_secs(LOOKUP_SECONDS),
    )?;
    let last = printed.trim().lines().last().unwrap_or("");
    let entry: serde_json::Value = serde_json::from_str(last)
        .map_err(|_| format!("yt-dlp did not describe yt:{video_id}."))?;
    if entry.get("id").and_then(serde_json::Value::as_str) != Some(video_id) {
        return Err(format!(
            "yt:{video_id} has no length yet (a live stream or premiere), so kino cannot measure it."
        ));
    }
    Ok(entry)
}

/// Downloads (once) and studies a YouTube reference: its cuts, picture changes, frame strips,
/// look and measured length, under its search title and maker. `force` downloads even in the
/// pause after a bot check. Blocking; the caller holds `job_lock`.
pub(crate) fn study_youtube(
    data_dir: &Path,
    id: &str,
    command: &Path,
    (title, maker): (Option<String>, Option<String>),
    force: bool,
    helper: Result<PathBuf, String>,
) -> Result<RefRecord, String> {
    let video_id = id
        .strip_prefix("yt:")
        .ok_or_else(|| format!("{id} is not a YouTube reference"))?;
    let (clip, read) = fetch_clip(data_dir, video_id, command, force)?;
    // A video no search found (saved by its link) has no name yet: its page says it. The
    // download read the page; it is asked again only when a kept copy was used.
    let known = title.as_ref().is_some_and(|title| title != id);
    let page = match (known, read.is_null()) {
        (false, true) => lookup_video(command, video_id).unwrap_or_default(),
        _ => read,
    };
    if !page.is_null() {
        crate::ref_replay::keep_replay(data_dir, id, page.get("heatmap"));
    }
    let said = |key: &str| page[key].as_str().map(str::to_string);
    let mut record = measure_file(data_dir, id, &clip, helper);
    record.title = said("title").or(title).unwrap_or_else(|| id.to_string());
    record.channel = said("channel")
        .or(maker)
        .unwrap_or_else(|| "YouTube".to_string());
    Ok(record)
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clip_cache_deletes_the_oldest_past_its_limit() {
        let dir = std::env::temp_dir().join(format!("kino-ref-clips-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let now = SystemTime::now();
        let names = ["old.mp4", "middle.mp4", "new.mp4", "kept.mp4"];
        for (age, name) in [40u64, 30, 20, 50].iter().zip(names) {
            let path = dir.join(name);
            fs::write(&path, [0u8; 100]).expect("clip");
            let file = fs::File::options().write(true).open(&path).expect("open");
            file.set_modified(now - Duration::from_secs(*age))
                .expect("age");
        }
        // 400 bytes in 4 copies, 250 allowed: the two oldest go, but never the one just kept.
        prune_clips(&dir, 250, &dir.join("kept.mp4"));
        let left: Vec<bool> = names.iter().map(|n| dir.join(n).is_file()).collect();
        assert_eq!(left, vec![false, false, true, true]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bot_check_holds_downloads_back_15_minutes_without_stretching() {
        let now = Instant::now();
        let until = pause_after_check(None, now);
        assert_eq!(until, Some(now + BOT_CHECK_PAUSE));
        assert!(is_paused(until, now + Duration::from_secs(14 * 60)));
        assert!(!is_paused(until, now + BOT_CHECK_PAUSE));
        // A forced try that meets the check again while paused keeps the first pause.
        let later = now + Duration::from_secs(60);
        assert_eq!(pause_after_check(until, later), until);
        let after = now + Duration::from_secs(16 * 60);
        assert_eq!(
            pause_after_check(until, after),
            Some(after + BOT_CHECK_PAUSE)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_youtube_turns_down_is_asked_for_again_and_said_in_words() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("kino-ytdlp-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("dir");
        let run = |name: &str, script: &str| {
            let tool = dir.join(name);
            fs::write(&tool, format!("#!/bin/sh\n{script}\n")).expect("script");
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).expect("mode");
            run_ytdlp(&tool, &["-x".into()], Duration::from_secs(20))
        };
        let refuse = "echo 'ERROR: ffmpeg exited with code 8' >&2; exit 1";
        let once =
            format!("case \"$*\" in *--force-overwrites*) echo got it; exit 0;; esac\n{refuse}");
        assert_eq!(run("once", &once), Ok("got it\n".to_string()));
        assert_eq!(run("always", refuse), Err(YOUTUBE_REFUSED.to_string()));
        let other = "echo 'Error opening output files: No space left on device' >&2\n\
                     echo 'ERROR: ffmpeg exited with code 228' >&2; exit 1";
        assert_eq!(
            run("full", other).unwrap_err(),
            "ffmpeg could not read the video: Error opening output files: No space left on device"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn what_yt_dlp_started_ends_when_kino_does() {
        use std::io::BufRead;
        use std::os::unix::process::CommandExt;
        // The stub starts a helper of its own, as yt-dlp starts ffmpeg, and says its id.
        let mut child = Command::new("/bin/sh")
            .args(["-c", ENDS_WITH_KINO, "yt-dlp", "/bin/sh", "-c"])
            .arg("sleep 30 & echo $!; wait")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .expect("shell");
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().expect("stdout"))
            .read_line(&mut line)
            .expect("id");
        let helper: i32 = line.trim().parse().expect("a process id");
        // SAFETY: signal 0 only asks whether the process is there.
        let runs = || unsafe { libc::kill(helper, 0) } == 0;
        assert!(runs());
        // A kino that is killed closes its end of the pipe, as this does.
        drop(child.stdin.take());
        let _ = child.wait();
        let since = Instant::now();
        while runs() && since.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!runs(), "the helper outlived kino");
    }

    #[test]
    fn a_download_asks_for_a_small_copy_and_sends_nothing_personal() {
        let args = download_args("dQw4w9WgXcQ", Path::new("/tmp/x"), None, None);
        let text: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let joined = text.join(" ");
        assert!(
            joined.contains("-f b[height<=1080]/bv*[height<=1080]+ba/w[height<=1080] -S res:360")
        );
        assert!(joined.contains("--download-sections *0-90"));
        assert!(
            joined.ends_with("-o /tmp/x/clip.%(ext)s https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert!(!joined.contains("cookies-from") && !joined.contains("user-agent"));
        assert!(PRIVATE_ARGS.contains(&"--no-cookies"));
        // The page read for the most replayed graph downloads nothing (`lookupYouTube`).
        let read: Vec<String> = lookup_args("dQw4w9WgXcQ")
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            read.join(" "),
            "--no-playlist --skip-download --dump-json --ignore-no-formats-error https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
    }
}
