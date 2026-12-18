//! Crash logs. A panic anywhere in the app, on the window's thread or a background worker,
//! writes a log (message, place, backtrace, version, time) into `<data dir>/logs`. The next
//! launch finds a log newer than the launch before it and shows a notice with "Show log".
//! At most `KEEP_LOGS` logs of at most `MAX_LOG_BYTES` each are kept; the oldest go first.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// How many crash logs are kept; older ones are deleted.
const KEEP_LOGS: usize = 10;
/// The most bytes one crash log holds; a longer report is cut.
const MAX_LOG_BYTES: usize = 64 * 1024;
const LOG_PREFIX: &str = "crash-";
const LOG_SUFFIX: &str = ".log";
/// Holds the time (milliseconds since 1970) of the last launch.
const LAST_LAUNCH_FILE: &str = "last-launch";

/// The crash log the window shows at this launch, taken by the first window that opens.
static NOTICE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The folder the crash logs go in.
pub fn logs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

/// Writes a crash log for every panic from now on. The panic hook that was there before still
/// runs afterwards (it prints the panic), so the process ends as it did before; a panicking
/// background thread ends that thread only, and its log is kept the same way.
pub fn install(data_dir: &Path) {
    let dir = logs_dir(data_dir);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = write_log(&dir, &report(info), SystemTime::now());
        previous(info);
    }));
}

/// The text of one crash log.
fn report(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".to_string());
    let location = info
        .location()
        .map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column()))
        .unwrap_or_else(|| "(unknown)".to_string());
    let thread = std::thread::current();
    format!(
        "kino {version} crashed\ntime: {time}\nthread: {thread}\nmessage: {message}\nlocation: {location}\n\nbacktrace:\n{backtrace}\n",
        version = env!("CARGO_PKG_VERSION"),
        time = chrono::Local::now().to_rfc3339(),
        thread = thread.name().unwrap_or("unnamed"),
        backtrace = std::backtrace::Backtrace::force_capture(),
    )
}

fn millis(at: SystemTime) -> u128 {
    at.duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis())
        .unwrap_or(0)
}

/// Writes `report` (cut to `MAX_LOG_BYTES`) as a new crash log named by its time, then deletes
/// all but the newest `KEEP_LOGS` logs.
pub fn write_log(dir: &Path, report: &str, now: SystemTime) -> std::io::Result<PathBuf> {
    // Two threads that panic in the same millisecond each get their own file.
    static WRITTEN: AtomicUsize = AtomicUsize::new(0);
    fs::create_dir_all(dir)?;
    let count = WRITTEN.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!(
        "{LOG_PREFIX}{:015}-{}-{count}{LOG_SUFFIX}",
        millis(now),
        std::process::id()
    ));
    let mut end = report.len().min(MAX_LOG_BYTES);
    while !report.is_char_boundary(end) {
        end -= 1;
    }
    fs::write(&path, &report.as_bytes()[..end])?;
    let mut logs = crash_logs(dir);
    if logs.len() > KEEP_LOGS {
        let extra = logs.len() - KEEP_LOGS;
        for (_, old) in logs.drain(..extra) {
            let _ = fs::remove_file(old);
        }
    }
    Ok(path)
}

/// The crash logs in `dir` with their times, oldest first.
fn crash_logs(dir: &Path) -> Vec<(u128, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut logs: Vec<(u128, PathBuf)> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let name = path.file_name()?.to_str()?;
            let stem = name.strip_prefix(LOG_PREFIX)?.strip_suffix(LOG_SUFFIX)?;
            let at = stem.split('-').next()?.parse::<u128>().ok()?;
            Some((at, path))
        })
        .collect();
    logs.sort();
    logs
}

/// The newest crash log written since the last launch, if any. Changes nothing.
pub fn newest_since_last_launch(data_dir: &Path) -> Option<PathBuf> {
    let dir = logs_dir(data_dir);
    let last_launch = fs::read_to_string(dir.join(LAST_LAUNCH_FILE))
        .ok()
        .and_then(|text| text.trim().parse::<u128>().ok())
        .unwrap_or(0);
    crash_logs(&dir)
        .pop()
        .filter(|(at, _)| *at >= last_launch)
        .map(|(_, path)| path)
}

/// The crash log to tell the person about at this launch, and this launch's time recorded for
/// the next one.
pub fn check_at_launch(data_dir: &Path, now: SystemTime) -> Option<PathBuf> {
    let newest = newest_since_last_launch(data_dir);
    let dir = logs_dir(data_dir);
    if fs::create_dir_all(&dir).is_ok() {
        let _ = fs::write(dir.join(LAST_LAUNCH_FILE), millis(now).to_string());
    }
    newest
}

/// Keeps the crash log found at launch for the first window.
pub fn keep_notice(log: Option<PathBuf>) {
    if let Ok(mut slot) = NOTICE.lock() {
        *slot = log;
    }
}

/// The crash log to show, once: a window opened again later does not show it again.
pub fn take_notice() -> Option<PathBuf> {
    NOTICE.lock().ok().and_then(|mut slot| slot.take())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kino-crash-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn crash_logs_are_cut_and_only_the_newest_ten_kept() {
        let dir = temp_dir("prune");
        let start = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let long = "x".repeat(MAX_LOG_BYTES + 500);
        let mut written = Vec::new();
        for n in 0..12u64 {
            written.push(write_log(&dir, &long, start + Duration::from_secs(n)).unwrap());
        }
        let kept = crash_logs(&dir);
        assert_eq!(kept.len(), KEEP_LOGS);
        // The two oldest are gone; the newest is kept and holds at most the limit.
        assert!(!written[0].exists() && !written[1].exists());
        assert_eq!(kept.last().map(|(_, path)| path), written.last());
        assert_eq!(
            fs::metadata(&written[11]).unwrap().len(),
            MAX_LOG_BYTES as u64
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_crash_since_the_last_launch_is_told_at_the_next_launch_once() {
        let data = temp_dir("notice");
        let at = |secs: u64| UNIX_EPOCH + Duration::from_secs(1_700_000_000 + secs);
        // First launch: nothing to tell.
        assert_eq!(check_at_launch(&data, at(0)), None);
        // A crash during that session is told at the next launch, and not at the one after.
        let log = write_log(&logs_dir(&data), "boom", at(5)).unwrap();
        assert_eq!(check_at_launch(&data, at(10)), Some(log));
        assert_eq!(check_at_launch(&data, at(20)), None);
        let _ = fs::remove_dir_all(&data);
    }
}
