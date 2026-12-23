//! What every cache of worked-out files shares: a file's stamp, the key of its settings, and the
//! oldest entries going first.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// A cache key part for a file: its size and modified time.
pub(crate) fn file_stamp(path: &Path) -> (u64, u128) {
    std::fs::metadata(path)
        .map(|m| {
            let modified = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis());
            (m.len(), modified)
        })
        .unwrap_or((0, 0))
}

/// The hex key for `parts`.
pub(crate) fn cache_key(parts: &Value) -> String {
    let digest = Sha256::digest(parts.to_string().as_bytes());
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// Deletes the oldest entries of `dir` past `keep`.
pub(crate) fn prune(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| {
            let time = e
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            (time, e.path())
        })
        .collect();
    if found.len() <= keep {
        return;
    }
    found.sort();
    for (_, path) in found.iter().take(found.len() - keep) {
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(path);
        } else {
            let _ = std::fs::remove_file(path);
        }
    }
}
