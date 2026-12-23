//! Share link store (`shares.json`), constant-time token verification, secret redaction,
//! and single-consumption in-memory share link handoff.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::atomic::{FileStamp, ensure_private_dir, file_stamp, write_atomic};
use crate::error::{StoreError, StoreResult};
use crate::lock::KeyedSerialQueue;
use crate::perf::{OwnCounters, PerfCounters};

pub const MAX_ACTIVE_SHARES_PER_PROJECT: usize = 100;
pub const SHARE_STORE_VERSION: u32 = 1;
pub const SHARE_LINK_RESULT: &str = "Created sharing link (secret omitted)";

/// Access role granted either to the local owner or through a share link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessRole {
    Owner,
    Edit,
    Comment,
    View,
}

impl AccessRole {
    pub fn is_share_role(self) -> bool {
        matches!(self, Self::View | Self::Comment | Self::Edit)
    }
}

/// Capabilities derived from an [`AccessRole`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Access {
    pub role: AccessRole,
    pub can_edit: bool,
    pub can_comment: bool,
    pub can_export: bool,
    pub manage_shares: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
}

impl Access {
    pub fn owner() -> Self {
        Self::for_role(AccessRole::Owner, None, None)
    }

    pub fn for_role(
        role: AccessRole,
        project_id: Option<String>,
        grant_id: Option<String>,
    ) -> Self {
        Self {
            role,
            can_edit: matches!(role, AccessRole::Owner | AccessRole::Edit),
            can_comment: matches!(
                role,
                AccessRole::Owner | AccessRole::Edit | AccessRole::Comment
            ),
            can_export: true,
            manage_shares: role == AccessRole::Owner,
            project_id,
            grant_id,
        }
    }
}

/// Persisted share grant in `shares.json` (contains SHA-256 `tokenHash`, never the raw token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredGrant {
    id: String,
    project_id: String,
    role: AccessRole,
    label: String,
    token_hash: String,
    created_at: String,
    revoked_at: Option<String>,
}

/// Public share grant returned to callers (`tokenHash` omitted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareGrant {
    pub id: String,
    pub project_id: String,
    pub role: AccessRole,
    pub label: String,
    pub created_at: String,
    pub revoked_at: Option<String>,
}

impl From<&StoredGrant> for ShareGrant {
    fn from(g: &StoredGrant) -> Self {
        Self {
            id: g.id.clone(),
            project_id: g.project_id.clone(),
            role: g.role,
            label: g.label.clone(),
            created_at: g.created_at.clone(),
            revoked_at: g.revoked_at.clone(),
        }
    }
}

/// Returned once when a new share link is created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedShare {
    pub grant: ShareGrant,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ShareStoreFile {
    version: u32,
    grants: Vec<StoredGrant>,
}

impl Default for ShareStoreFile {
    fn default() -> Self {
        Self {
            version: SHARE_STORE_VERSION,
            grants: Vec::new(),
        }
    }
}

/// Constant-time comparison of two secrets via their SHA-256 digests.
pub fn same_secret(left: &str, right: &str) -> bool {
    let left_digest = Sha256::digest(left.as_bytes());
    let right_digest = Sha256::digest(right.as_bytes());
    bool::from(left_digest.as_slice().ct_eq(right_digest.as_slice()))
}

fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn is_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_base64url_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_lower_hex(b: u8) -> bool {
    matches!(b, b'0'..=b'9' | b'a'..=b'f')
}

fn is_uuid_lower_at(bytes: &[u8], start: usize) -> bool {
    if start + 36 > bytes.len() {
        return false;
    }
    let s = &bytes[start..start + 36];
    for (idx, &b) in s.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !is_lower_hex(b) {
            return false;
        }
    }
    true
}

fn is_valid_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    // 36-char lowercase UUID + '.' + 43 base64url chars = 80 bytes.
    if bytes.len() != 80 || bytes[36] != b'.' {
        return false;
    }
    // Note: JS tokenPattern is /^[a-f0-9-]{36}\.[A-Za-z0-9_-]{43}$/
    bytes[..36].iter().all(|&b| is_lower_hex(b) || b == b'-')
        && bytes[37..].iter().all(|&b| is_base64url_char(b))
}

/// Encode 32 bytes as 43 unpadded base64url characters (RFC 4648 Section 5).
fn base64url_32(bytes: &[u8; 32]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(43);
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    // 32 % 3 == 2 remaining bytes -> 3 base64url chars
    let n = ((bytes[30] as u32) << 16) | ((bytes[31] as u32) << 8);
    out.push(TABLE[((n >> 18) & 63) as usize] as char);
    out.push(TABLE[((n >> 12) & 63) as usize] as char);
    out.push(TABLE[((n >> 6) & 63) as usize] as char);
    debug_assert_eq!(out.len(), 43);
    out
}

/// Generate 32 uniform random bytes condensed from 4 fresh OS-CSPRNG v4 UUIDs via SHA-256.
pub fn random_token_secret_43() -> String {
    let mut hasher = Sha256::new();
    for _ in 0..4 {
        hasher.update(Uuid::new_v4().as_bytes());
    }
    let digest: [u8; 32] = hasher.finalize().into();
    base64url_32(&digest)
}

/// Redact share link secrets from logs and UI text.
///
/// Replaces `#share=[\w.%-]*` with `#share=(secret omitted)`, and replaces bare share tokens
/// (`<uuid>.<43 base64url chars>` or truncated `<uuid>.<8..42 base64url chars>` at end of string
/// or before `…`) with `(secret omitted)`. Ordinary paths like `<uuid>.json` or
/// `<uuid>.thumbnail.png` remain untouched.
pub fn hide_share_secrets(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;

    while i < bytes.len() {
        // 1. Check `#share=[\w.%-]*`
        if bytes[i..].starts_with(b"#share=") {
            out.push_str("#share=(secret omitted)");
            i += b"#share=".len();
            while i < bytes.len() {
                let b = bytes[i];
                if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'%' | b'-') {
                    i += 1;
                } else {
                    break;
                }
            }
            continue;
        }

        // 2. Check bare `<uuid>.<tail>`
        if is_uuid_lower_at(bytes, i) && i + 36 < bytes.len() && bytes[i + 36] == b'.' {
            let tail_start = i + 37;
            let mut tail_end = tail_start;
            while tail_end < bytes.len() && is_base64url_char(bytes[tail_end]) {
                tail_end += 1;
            }
            let tail_len = tail_end - tail_start;
            let exact_43 = tail_len == 43;
            let truncated_tail = (8..=42).contains(&tail_len)
                && (tail_end == bytes.len() || text[tail_end..].starts_with('\u{2026}'));
            if exact_43 || truncated_tail {
                out.push_str("(secret omitted)");
                i = tail_end;
                continue;
            }
        }

        // Copy next UTF-8 char verbatim.
        let ch = text[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Share link payload held briefly in memory until consumed once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareLinkPayload {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_url: Option<String>,
}

/// Single-consumption in-memory map of approval/grant IDs to secret share link URLs.
/// Never persisted to disk; bounded to `capacity` entries (oldest evicted first).
#[derive(Debug)]
pub struct SingleUseShareLinks {
    capacity: usize,
    inner: StdMutex<SingleUseInner>,
}

#[derive(Debug, Default)]
struct SingleUseInner {
    map: HashMap<String, ShareLinkPayload>,
    order: VecDeque<String>,
}

impl SingleUseShareLinks {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            inner: StdMutex::new(SingleUseInner::default()),
        }
    }

    /// Store a share link URL for `id`. Evicts the oldest entry if over capacity.
    pub fn insert(&self, id: impl Into<String>, payload: ShareLinkPayload) {
        let id = id.into();
        let mut guard = self.inner.lock().expect("share links lock poisoned");
        if let std::collections::hash_map::Entry::Occupied(mut e) = guard.map.entry(id.clone()) {
            e.insert(payload);
            return;
        }
        guard.map.insert(id.clone(), payload);
        guard.order.push_back(id);
        while guard.map.len() > self.capacity {
            if let Some(oldest) = guard.order.pop_front() {
                guard.map.remove(&oldest);
            }
        }
    }

    /// Consume and return the share link for `id` once; subsequent calls return `None`.
    pub fn take(&self, id: &str) -> Option<ShareLinkPayload> {
        let mut guard = self.inner.lock().expect("share links lock poisoned");
        let removed = guard.map.remove(id);
        if removed.is_some()
            && let Some(pos) = guard.order.iter().position(|k| k == id)
        {
            guard.order.remove(pos);
        }
        removed
    }

    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .expect("share links lock poisoned")
            .map
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone)]
struct LoadedShares {
    stamp: FileStamp,
    state: ShareStoreFile,
}

/// Persistent share link store backed by `<root>/shares.json` with `FileStamp` caching.
#[derive(Debug, Clone)]
pub struct ShareStore {
    filename: PathBuf,
    loaded: Arc<StdMutex<Option<LoadedShares>>>,
    queue: Arc<KeyedSerialQueue>,
    links: Arc<SingleUseShareLinks>,
    counters: OwnCounters,
}

impl ShareStore {
    pub fn open(directory: impl AsRef<Path>) -> StoreResult<Self> {
        let dir = directory.as_ref();
        ensure_private_dir(dir)?;
        Ok(Self {
            filename: dir.join("shares.json"),
            loaded: Arc::new(StdMutex::new(None)),
            queue: Arc::new(KeyedSerialQueue::new()),
            links: Arc::new(SingleUseShareLinks::new(200)),
            counters: OwnCounters::default(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.filename
    }

    /// What this store alone has read.
    pub fn counters(&self) -> &OwnCounters {
        &self.counters
    }

    /// Access the single-consumption in-memory share link handoff map.
    pub fn pending_links(&self) -> &SingleUseShareLinks {
        &self.links
    }

    fn read_sync(&self) -> StoreResult<ShareStoreFile> {
        let stamp = match file_stamp(&self.filename) {
            Ok(Some(s)) => s,
            Ok(None) => {
                *self.loaded.lock().expect("shares cache poisoned") = None;
                return Ok(ShareStoreFile::default());
            }
            Err(_) => return Err(StoreError::share("The sharing store could not be read.")),
        };

        {
            let guard = self.loaded.lock().expect("shares cache poisoned");
            if let Some(ref cached) = *guard
                && cached.stamp == stamp
            {
                return Ok(cached.state.clone());
            }
        }

        self.counters.count(PerfCounters::inc_share_parses);
        let text = match fs::read_to_string(&self.filename) {
            Ok(t) => t,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                *self.loaded.lock().expect("shares cache poisoned") = None;
                return Ok(ShareStoreFile::default());
            }
            Err(_) => return Err(StoreError::share("The sharing store could not be read.")),
        };
        let state: ShareStoreFile = serde_json::from_str(&text)
            .map_err(|_| StoreError::share("The sharing store could not be read."))?;
        if state.version != SHARE_STORE_VERSION {
            return Err(StoreError::share("Invalid sharing store format."));
        }

        let mut ids = HashSet::with_capacity(state.grants.len());
        for grant in &state.grants {
            if !is_id(&grant.id)
                || !ids.insert(grant.id.clone())
                || !is_id(&grant.project_id)
                || !grant.role.is_share_role()
                || grant.label.len() > 100
                || !is_sha256_hex(&grant.token_hash)
            {
                return Err(StoreError::share(
                    "The sharing store contains an invalid grant.",
                ));
            }
        }

        *self.loaded.lock().expect("shares cache poisoned") = Some(LoadedShares {
            stamp,
            state: state.clone(),
        });
        Ok(state)
    }

    fn write_sync(&self, state: &ShareStoreFile) -> StoreResult<()> {
        let bytes = serde_json::to_vec(state)?;
        let stamp = write_atomic(&self.filename, &bytes)?;
        *self.loaded.lock().expect("shares cache poisoned") = Some(LoadedShares {
            stamp,
            state: state.clone(),
        });
        Ok(())
    }

    /// List all share grants (active and revoked) for `project_id`, without token hashes.
    pub async fn list(&self, project_id: &str) -> StoreResult<Vec<ShareGrant>> {
        let key = self.filename.to_string_lossy().into_owned();
        self.queue
            .run(&key, || async {
                let state = self.read_sync()?;
                Ok(state
                    .grants
                    .iter()
                    .filter(|g| g.project_id == project_id)
                    .map(ShareGrant::from)
                    .collect())
            })
            .await
    }

    /// Create a new share grant for `project_id`. Returns the public grant and the one-time raw token.
    pub async fn create(
        &self,
        project_id: &str,
        role: AccessRole,
        label: &str,
    ) -> StoreResult<CreatedShare> {
        let has_control = label.chars().any(|c| (c as u32) <= 0x1F);
        if !is_id(project_id) || !role.is_share_role() || label.len() > 100 || has_control {
            return Err(StoreError::share(
                "Choose view, comment, or edit access and a label of at most 100 characters.",
            ));
        }

        let key = self.filename.to_string_lossy().into_owned();
        self.queue
            .run(&key, || async {
                let mut state = self.read_sync()?;
                let active_count = state
                    .grants
                    .iter()
                    .filter(|g| g.project_id == project_id && g.revoked_at.is_none())
                    .count();
                if active_count >= MAX_ACTIVE_SHARES_PER_PROJECT {
                    return Err(StoreError::share(
                        "Revoke an existing link before creating more than 100 active links for a project.",
                    ));
                }

                let id = Uuid::new_v4().to_string();
                let token = format!("{id}.{}", random_token_secret_43());
                let grant = StoredGrant {
                    id,
                    project_id: project_id.to_string(),
                    role,
                    label: label.trim().to_string(),
                    token_hash: sha256_hex(&token),
                    created_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    revoked_at: None,
                };
                let public = ShareGrant::from(&grant);
                state.grants.push(grant);
                self.write_sync(&state)?;
                Ok(CreatedShare {
                    grant: public,
                    token,
                })
            })
            .await
    }

    /// Validate a bearer share token in constant time. Returns `Ok(None)` if invalid or revoked.
    pub async fn authorize(&self, token: &str) -> StoreResult<Option<ShareGrant>> {
        if !is_valid_token(token) {
            return Ok(None);
        }
        let key = self.filename.to_string_lossy().into_owned();
        self.queue
            .run(&key, || async {
                let id = token.split('.').next().unwrap_or("");
                let state = self.read_sync()?;
                let Some(grant) = state
                    .grants
                    .iter()
                    .find(|entry| entry.id == id && entry.revoked_at.is_none())
                else {
                    return Ok(None);
                };
                let candidate_hash = sha256_hex(token);
                if !same_secret(&grant.token_hash, &candidate_hash) {
                    return Ok(None);
                }
                Ok(Some(ShareGrant::from(grant)))
            })
            .await
    }

    /// Revoke an existing share grant (idempotent if already revoked).
    pub async fn revoke(&self, project_id: &str, grant_id: &str) -> StoreResult<ShareGrant> {
        let key = self.filename.to_string_lossy().into_owned();
        self.queue
            .run(&key, || async {
                let mut state = self.read_sync()?;
                let Some(grant) = state
                    .grants
                    .iter_mut()
                    .find(|entry| entry.id == grant_id && entry.project_id == project_id)
                else {
                    return Err(StoreError::coded(
                        "ERR_SHARE_NOT_FOUND",
                        404,
                        "This sharing link could not be found.",
                    ));
                };
                if grant.revoked_at.is_none() {
                    grant.revoked_at =
                        Some(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
                }
                let public = ShareGrant::from(&*grant);
                self.write_sync(&state)?;
                Ok(public)
            })
            .await
    }
}
