//! Atomic `runtime.json` writer, strict reader, and graceful-shutdown cleanup guard.
//!
//! Writes `0o600` owner-only connection metadata (`version`, `port`, `pid`, `url`, `origin`,
//! `ownerToken`, `startedAt`) compatible with both `kino-server` clients and
//! `kino_store::read_runtime_file`.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use chrono::Utc;
use kino_store::{
    RUNTIME_FILE_MAX_BYTES, RUNTIME_VERSION, current_uid, ensure_private_dir, write_atomic,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::ServerError;
use crate::auth::constant_time_eq;

/// Persisted local server runtime discovery record (`<data_dir>/runtime.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeRecord {
    pub version: u32,
    pub port: u16,
    pub pid: u32,
    pub url: String,
    pub origin: String,
    pub owner_token: String,
    pub started_at: String,
}

impl RuntimeRecord {
    /// Construct a new `RuntimeRecord` for the current process bound to loopback `port`.
    pub fn for_current_process(port: u16, owner_token: impl Into<String>) -> Self {
        let url = format!("http://127.0.0.1:{port}");
        Self {
            version: RUNTIME_VERSION,
            port,
            pid: std::process::id(),
            url: url.clone(),
            origin: url,
            owner_token: owner_token.into(),
            started_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        }
    }
}

/// Generate a fresh 64-character lowercase hex owner token from OS CSPRNG UUIDs.
pub fn generate_owner_token() -> String {
    let mut hasher = Sha256::new();
    for _ in 0..4 {
        hasher.update(Uuid::new_v4().as_bytes());
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Default path for `runtime.json` inside `data_dir`.
pub fn runtime_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("runtime.json")
}

fn is_valid_loopback_url(url: &str, expected_port: u16) -> bool {
    url == format!("http://127.0.0.1:{expected_port}")
}

/// Atomically write `runtime.json` with `0o600` permissions.
pub fn write_runtime_record(path: &Path, record: &RuntimeRecord) -> Result<(), ServerError> {
    if record.version != RUNTIME_VERSION {
        return Err(ServerError::Other(
            "runtime.json version must be 1.".to_string(),
        ));
    }
    if record.port == 0 {
        return Err(ServerError::Other(
            "runtime.json port must be non-zero.".to_string(),
        ));
    }
    if !is_valid_loopback_url(&record.url, record.port)
        || !is_valid_loopback_url(&record.origin, record.port)
    {
        return Err(ServerError::Other(
            "runtime.json url and origin must be http://127.0.0.1:<port>.".to_string(),
        ));
    }
    if record.owner_token.is_empty() {
        return Err(ServerError::Other(
            "runtime.json ownerToken cannot be empty.".to_string(),
        ));
    }
    let bytes = serde_json::to_vec(record)
        .map_err(|err| ServerError::Other(format!("failed to serialize runtime.json: {err}")))?;
    if bytes.len() as u64 > RUNTIME_FILE_MAX_BYTES {
        return Err(ServerError::Other(
            "runtime.json cannot exceed 4096 bytes.".to_string(),
        ));
    }
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent).map_err(|err| ServerError::Other(err.to_string()))?;
    }
    write_atomic(path, &bytes).map_err(|err| ServerError::Other(err.to_string()))?;
    Ok(())
}

/// Strictly read and validate `runtime.json`:
/// - Regular file only (never a symlink)
/// - Size <= 4096 bytes
/// - Mode `(mode & 0o077) == 0` (owner-only permissions)
/// - Owned by current UID
/// - Valid version, non-zero port, loopback URL/origin, non-empty owner token.
pub fn read_runtime_record(path: &Path) -> Option<RuntimeRecord> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    if meta.len() > RUNTIME_FILE_MAX_BYTES {
        return None;
    }
    if (meta.mode() & 0o077) != 0 {
        return None;
    }
    if meta.uid() != current_uid() {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let record: RuntimeRecord = serde_json::from_str(&text).ok()?;
    if record.version != RUNTIME_VERSION
        || record.port == 0
        || !is_valid_loopback_url(&record.url, record.port)
        || !is_valid_loopback_url(&record.origin, record.port)
        || record.owner_token.is_empty()
    {
        return None;
    }
    Some(record)
}

/// RAII guard that removes `runtime.json` on graceful shutdown if and only if
/// the file still belongs to this server instance (matching PID and owner token).
#[derive(Debug)]
pub struct RuntimeFileGuard {
    path: PathBuf,
    pid: u32,
    owner_token: String,
    active: bool,
}

impl RuntimeFileGuard {
    /// Atomically create `runtime.json` and return a cleanup guard bound to it.
    pub fn write(path: PathBuf, record: &RuntimeRecord) -> Result<Self, ServerError> {
        write_runtime_record(&path, record)?;
        Ok(Self {
            path,
            pid: record.pid,
            owner_token: record.owner_token.clone(),
            active: true,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Explicitly clean up `runtime.json` if still owned by this instance.
    pub fn cleanup(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        if let Some(current) = read_runtime_record(&self.path)
            && current.pid == self.pid
            && constant_time_eq(&current.owner_token, &self.owner_token)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Drop for RuntimeFileGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}
