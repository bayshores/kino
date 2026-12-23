//! The connection file (`runtime.json`) the desktop app writes and agents' tools read.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{RUNTIME_FILE_MAX_BYTES, RUNTIME_VERSION};
use crate::atomic::{current_uid, write_atomic};
use crate::error::{StoreError, StoreResult};

/// Connection file written by the desktop app (`runtime.json`, `0o600`, `<= 4096 B`, uid-owned,
/// loopback `http://127.0.0.1:<port>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    pub version: u32,
    pub origin: String,
    pub owner_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

fn is_valid_loopback_origin(origin: &str) -> bool {
    let Some(rest) = origin.strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    rest.parse::<u16>().is_ok_and(|port| port > 0)
}

fn is_valid_owner_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Atomically write `runtime.json` with `0o600` permissions after verifying version, loopback
/// origin, 64-char hex owner token, and `<= 4096 B` size cap.
pub fn write_runtime_file(path: &Path, info: &RuntimeInfo) -> StoreResult<()> {
    if info.version != RUNTIME_VERSION {
        return Err(StoreError::coded(
            "ERR_RUNTIME",
            400,
            "runtime.json version must be 1.",
        ));
    }
    if !is_valid_loopback_origin(&info.origin) {
        return Err(StoreError::coded(
            "ERR_RUNTIME",
            400,
            "runtime.json origin must be http://127.0.0.1:<port>.",
        ));
    }
    if !is_valid_owner_token(&info.owner_token) {
        return Err(StoreError::coded(
            "ERR_RUNTIME",
            400,
            "runtime.json ownerToken must be a 64-character lowercase hex digest.",
        ));
    }
    let bytes = serde_json::to_vec(info)?;
    if bytes.len() as u64 > RUNTIME_FILE_MAX_BYTES {
        return Err(StoreError::coded(
            "ERR_RUNTIME",
            400,
            "runtime.json cannot exceed 4096 bytes.",
        ));
    }
    write_atomic(path, &bytes)?;
    Ok(())
}

/// Strictly read and validate `runtime.json`:
/// - Must be a regular file (never a symlink)
/// - Size `<= 4096` bytes
/// - Mode `(mode & 0o077) == 0` (owner-only permissions)
/// - Owned by current user (`meta.uid() == getuid()`)
/// - Valid JSON with `version == 1`, loopback `http://127.0.0.1:<port>`, 64-hex `ownerToken`.
///
/// Returns `None` if any security or format check fails.
pub fn read_runtime_file(path: &Path) -> Option<RuntimeInfo> {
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
    let info: RuntimeInfo = serde_json::from_str(&text).ok()?;
    if info.version != RUNTIME_VERSION
        || !is_valid_loopback_origin(&info.origin)
        || !is_valid_owner_token(&info.owner_token)
    {
        return None;
    }
    Some(info)
}
