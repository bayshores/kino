//! Voice stem disk cache: `isolate_voice` stores
//! stems it made in `<data>/voice/<key>/` (stem.json, voice.flac, background.flac), so the same
//! file, engine and amount reuse them. The key is the first 32 hex of the sha256 of
//! `{"format":1,"source":<file sha256>,"engine":..,"engineId":..,"amount":..}`. A folder is
//! built as `.work-<id>` and renamed into place last, so a half-written result is never found;
//! media.json in it names the library file made from each stem in each form, reused while it is
//! still in the library. engine-lags.json keeps the delay last measured for each engine, used
//! when an engine's output is silent.
//!
//! Bounded LRU cache keeping at most [`STEM_CACHE_ENTRIES`] folders and [`STEM_CACHE_BYTES`]
//! total (`stem.json` is touched on reuse). Abandoned work folders (`.work-`, `.media-`) are
//! pruned after one hour.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Bump when the stems a given input makes would change.
pub const STEM_FORMAT: u32 = 1;
/// The most stem folders kept; the least recently used go first.
pub const STEM_CACHE_ENTRIES: usize = 100;
/// The most bytes all stem folders keep (a 10 minute stereo clip's stems are about 150 MB).
pub const STEM_CACHE_BYTES: u64 = 2 << 30;
/// Work folders untouched this long are leftovers of a stopped call.
const LEFTOVER_AGE: Duration = Duration::from_secs(60 * 60);

/// The stems found in one cache folder.
pub struct CachedStems {
    pub voice: PathBuf,
    pub background: PathBuf,
}

/// Formats a finite float cleanly (`1` for `1.0`, `0.75` for `0.75`).
fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// The cache key of one engine run.
pub fn stem_key(source_sha256: &str, engine: &str, engine_id: &str, amount: f64) -> String {
    let text = format!(
        "{{\"format\":{STEM_FORMAT},\"source\":{},\"engine\":{},\"engineId\":{},\"amount\":{}}}",
        json!(source_sha256),
        json!(engine),
        json!(engine_id),
        js_number(amount)
    );
    let digest = Sha256::digest(text.as_bytes());
    digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..32]
        .to_string()
}

/// The sha256 of a file's bytes, read in 1 MB pieces.
pub fn file_sha256(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("The sound could not be read: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("The sound could not be read: {e}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// A finished folder's stems, marked as used now.
pub fn cached(folder: &Path) -> Option<CachedStems> {
    let stem_json = folder.join("stem.json");
    let stem: Value = serde_json::from_slice(&fs::read(&stem_json).ok()?).ok()?;
    stem.as_object()?;
    let (voice, background) = (folder.join("voice.flac"), folder.join("background.flac"));
    if !voice.is_file() || !background.is_file() {
        return None;
    }
    if let Ok(file) = fs::File::options().append(true).open(&stem_json) {
        let _ = file.set_modified(SystemTime::now());
    }
    Some(CachedStems { voice, background })
}

/// The delays remembered per engine and variant (`engine-lags.json`).
pub fn remembered_lags(cache: &Path) -> Map<String, Value> {
    fs::read(cache.join("engine-lags.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// Remembers a measured delay when it changed.
pub fn remember_lag(cache: &Path, key: &str, lag: usize) {
    let mut lags = remembered_lags(cache);
    if lags.get(key).and_then(Value::as_u64) == Some(lag as u64) {
        return;
    }
    lags.insert(key.to_string(), json!(lag));
    keep_beside(cache, "engine-lags.json", lags);
}

/// Saves `list` as `folder/name`. The atomic save makes a missing folder, and one that is gone was
/// pruned or deleted with its stems, so then nothing is written.
fn keep_beside(folder: &Path, name: &str, list: Map<String, Value>) {
    if !folder.is_dir() {
        return;
    }
    if let Ok(text) = serde_json::to_string_pretty(&Value::Object(list)) {
        let _ = kino_store::atomic::write_atomic_fast(
            &folder.join(name),
            format!("{text}\n").as_bytes(),
            kino_store::atomic::FILE_MODE,
        );
    }
}

/// Writes stem.json and renames the work folder into place. Another call that finished the same
/// stems first wins; theirs are the same.
pub fn finish(work: &Path, folder: &Path, stem: &Value) -> Result<CachedStems, String> {
    let text = serde_json::to_string_pretty(stem).map_err(|e| e.to_string())?;
    fs::write(work.join("stem.json"), format!("{text}\n"))
        .map_err(|e| format!("The voice stems could not be kept: {e}"))?;
    if let Err(error) = fs::rename(work, folder) {
        let _ = fs::remove_dir_all(work);
        return cached(folder).ok_or(format!("The voice stems could not be kept: {error}"));
    }
    Ok(CachedStems {
        voice: folder.join("voice.flac"),
        background: folder.join("background.flac"),
    })
}

/// The library file made from each stem in each form ("voice.mp4": media id).
pub fn media_slots(folder: &Path) -> Map<String, Value> {
    fs::read(folder.join("media.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// Names `id` as the library file of `slot`, read again just before writing (another stem of
/// the folder may have been added meanwhile).
pub fn remember_media(folder: &Path, slot: &str, id: &str) {
    let mut list = media_slots(folder);
    list.insert(slot.to_string(), json!(id));
    keep_beside(folder, "media.json", list);
}

fn folder_bytes(folder: &Path) -> u64 {
    fs::read_dir(folder).map_or(0, |entries| {
        entries
            .flatten()
            .filter_map(|e| e.metadata().ok())
            .map(|m| m.len())
            .sum()
    })
}

/// Deletes work folders older than an hour, then keeps at most `entries` stem folders and
/// `bytes` in all, the least recently used first; `keep` (the folder just used) stays.
pub fn prune(cache: &Path, keep: &Path, entries: usize, bytes: u64) {
    let Ok(list) = fs::read_dir(cache) else {
        return;
    };
    let now = SystemTime::now();
    let mut dated: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for entry in list.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if !path.is_dir() {
            continue;
        }
        if name.starts_with(".work-") || name.starts_with(".media-") {
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age > LEFTOVER_AGE);
            if old {
                let _ = fs::remove_dir_all(&path);
            }
            continue;
        }
        if name.starts_with('.') || path == keep {
            continue;
        }
        let used = fs::metadata(path.join("stem.json"))
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        dated.push((used, folder_bytes(&path), path));
    }
    dated.sort_by_key(|(used, _, _)| *used);
    let mut count = dated.len() + 1;
    let mut total = dated.iter().map(|(_, size, _)| size).sum::<u64>() + folder_bytes(keep);
    for (_, size, path) in dated {
        if count <= entries && total <= bytes {
            break;
        }
        let _ = fs::remove_dir_all(path);
        count -= 1;
        total = total.saturating_sub(size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another call can prune a folder while the stems are still being imported.
    #[test]
    fn a_deleted_folder_is_not_made_again_by_what_kino_remembers_of_it() {
        let cache = std::env::temp_dir().join(format!("kino-voice-gone-{}", uuid::Uuid::new_v4()));
        remember_media(&cache.join("a"), "voice.mp4", "id-1.mp4");
        remember_lag(&cache, "rnnoise", 3);
        let made = cache.exists();
        let _ = fs::remove_dir_all(&cache);
        assert!(!made);
    }
}
