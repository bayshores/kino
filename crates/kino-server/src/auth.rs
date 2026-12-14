//! Owner, share-link, and review-key authentication, origin/same-origin checks,
//! and share-secret redaction for `kino-server`.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex as StdMutex};

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kino_agent::AgentError;
use kino_store::{hide_share_secrets, Access, StoreError};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;

pub const HEADER_OWNER: &str = "x-kino-owner";
pub const HEADER_SHARE: &str = "x-kino-share";
pub const HEADER_REVIEW: &str = "x-kino-review";
pub const HEADER_COMMENT_KEY: &str = "x-kino-comment-key";
pub const HEADER_SESSION: &str = "x-kino-session";
pub const HEADER_CLIENT: &str = "x-kino-client";
pub const HEADER_AGENT: &str = "x-kino-agent";
pub const OWNER_COOKIE_NAME: &str = "kino_owner";
pub const OWNER_SESSIONS_KEPT: usize = 64;

/// Structured JSON HTTP error returned by server routes and auth guards.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    pub extra: Option<Box<Value>>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: hide_share_secrets(&message.into()),
            extra: None,
        }
    }

    pub fn with_extra(mut self, extra: Value) -> Self {
        self.extra = Some(Box::new(sanitize_json_secrets(extra)));
        self
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }

    pub fn gone(message: impl Into<String>) -> Self {
        Self::new(StatusCode::GONE, "gone", message)
    }

    pub fn locked(message: impl Into<String>) -> Self {
        Self::new(StatusCode::LOCKED, "locked", message)
    }

    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({
            "error": hide_share_secrets(&self.message),
            "code": self.code,
        });
        if let Some(extra) = self.extra
            && let (Some(dst), Some(src)) = (body.as_object_mut(), extra.as_object())
        {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        (self.status, Json(body)).into_response()
    }
}

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::Conflict { current } => ApiError::new(
                StatusCode::CONFLICT,
                "ERR_REVISION_CONFLICT",
                "This project changed in another session.",
            )
            .with_extra(json!({ "current": *current })),
            other => {
                let status =
                    StatusCode::from_u16(other.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                ApiError::new(status, other.code(), other.to_string())
            }
        }
    }
}

impl From<AgentError> for ApiError {
    fn from(err: AgentError) -> Self {
        let status = match &err {
            AgentError::InvalidInput(_) | AgentError::Schema(_) => StatusCode::BAD_REQUEST,
            AgentError::NotFound(_) => StatusCode::NOT_FOUND,
            AgentError::Held(_) | AgentError::Stopped(_) | AgentError::Locked(_) => {
                StatusCode::LOCKED
            }
            AgentError::Store(store_err) => {
                return ApiError::from(StoreError::coded(
                    store_err.code(),
                    store_err.status(),
                    store_err.to_string(),
                ));
            }
            AgentError::Render(_) | AgentError::Io(_) | AgentError::Internal(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        ApiError::new(status, err.code(), err.to_string())
    }
}

/// Constant-time comparison of two secret strings via their SHA-256 digests so
/// neither contents nor lengths leak through timing.
pub fn constant_time_eq(left: &str, right: &str) -> bool {
    let left_digest = Sha256::digest(left.as_bytes());
    let right_digest = Sha256::digest(right.as_bytes());
    bool::from(left_digest.as_slice().ct_eq(right_digest.as_slice()))
}

/// Bounded in-memory registry of active `kino_owner` browser session cookies.
#[derive(Debug, Clone, Default)]
pub struct OwnerSessions {
    inner: Arc<StdMutex<VecDeque<String>>>,
}

impl OwnerSessions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint a new session cookie UUID, evicting the oldest if over `OWNER_SESSIONS_KEPT`.
    pub fn mint(&self) -> String {
        let id = Uuid::new_v4().to_string();
        let mut guard = self.inner.lock().expect("owner sessions lock poisoned");
        guard.push_back(id.clone());
        while guard.len() > OWNER_SESSIONS_KEPT {
            guard.pop_front();
        }
        id
    }

    /// Validate a cookie session ID in constant time and refresh its recency on hit.
    pub fn validate_and_touch(&self, candidate: &str) -> bool {
        if !is_lower_uuid(candidate) {
            return false;
        }
        let mut guard = self.inner.lock().expect("owner sessions lock poisoned");
        let mut found_idx = None;
        for (idx, existing) in guard.iter().enumerate() {
            if constant_time_eq(existing, candidate) {
                found_idx = Some(idx);
            }
        }
        if let Some(idx) = found_idx {
            if let Some(entry) = guard.remove(idx) {
                guard.push_back(entry);
            }
            true
        } else {
            false
        }
    }
}

fn is_lower_uuid(value: &str) -> bool {
    value.len() == 36
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
        && Uuid::parse_str(value).is_ok()
}

/// Return true when a `Host` header or hostname refers to the local loopback interface.
pub fn is_loopback_host(host_header: &str) -> bool {
    let trimmed = host_header.trim();
    if trimmed.is_empty() {
        return false;
    }
    let host_only = if let Some(rest) = trimmed.strip_prefix('[') {
        match rest.split_once(']') {
            Some((ipv6, suffix)) if suffix.is_empty() || suffix.starts_with(':') => {
                format!("[{ipv6}]")
            }
            _ => return false,
        }
    } else {
        match trimmed.rsplit_once(':') {
            Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => h.to_string(),
            _ => trimmed.to_string(),
        }
    };
    matches!(
        host_only.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "[::1]" | "::1"
    )
}

/// Return true when the server runs in local loopback-only mode (no public origin).
pub fn is_local_mode(bind_addr: SocketAddr, cors_origin: Option<&str>) -> bool {
    bind_addr.ip().is_loopback() && cors_origin.is_none()
}

/// Verify the `Origin` header matches either the configured `cors_origin` or loopback.
/// Non-browser clients omitting `Origin` are permitted.
pub fn acceptable_origin(
    origin: Option<&str>,
    bind_addr: SocketAddr,
    cors_origin: Option<&str>,
) -> bool {
    let Some(raw) = origin else {
        return true;
    };
    if raw.is_empty() {
        return true;
    }
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    if let Some(expected) = cors_origin
        && let Ok(expected_url) = Url::parse(expected)
        && parsed.origin() == expected_url.origin()
    {
        return true;
    }
    if parsed.scheme() != "http" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let bind_host = bind_addr.ip().to_string();
    let bind_bracketed = format!("[{bind_host}]");
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
        || host == bind_host
        || host == bind_bracketed
}

/// Check the `Origin` header on an incoming request, returning 403 if disallowed.
pub fn check_origin(
    headers: &HeaderMap,
    bind_addr: SocketAddr,
    cors_origin: Option<&str>,
) -> Result<(), ApiError> {
    let origin = headers.get("origin").and_then(|v| v.to_str().ok());
    if !acceptable_origin(origin, bind_addr, cors_origin) {
        return Err(ApiError::forbidden(
            "This server accepts requests only from its own editor.",
        ));
    }
    Ok(())
}

/// Extract a named cookie value from the `Cookie` header.
pub fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get("cookie")?.to_str().ok()?;
    for part in raw.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == name
        {
            return Some(v.trim().to_string());
        }
    }
    None
}

/// True for a same-origin browser request from the app window (`Sec-Fetch-Site: same-origin`).
pub fn from_app_window(headers: &HeaderMap) -> bool {
    headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        == Some("same-origin")
}

/// True when the request is a same-origin browser request that also sends an `Origin` header.
pub fn is_same_origin_browser(headers: &HeaderMap) -> bool {
    from_app_window(headers)
        && headers
            .get("origin")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| !v.is_empty())
}

/// Recursively scrub share secrets (`#share=...` and bare `<uuid>.<43-base64url>` tokens)
/// from every string inside a JSON value.
pub fn sanitize_json_secrets(value: Value) -> Value {
    match value {
        Value::String(s) => Value::String(hide_share_secrets(&s)),
        Value::Array(items) => {
            Value::Array(items.into_iter().map(sanitize_json_secrets).collect())
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, sanitize_json_secrets(v)))
                .collect(),
        ),
        other => other,
    }
}

/// Authenticate a request using `x-kino-share` / `?share=`, `kino_owner` cookie,
/// `x-kino-owner` token, or local loopback mode (when no owner token is configured).
pub async fn authorize_request(
    headers: &HeaderMap,
    query_share: Option<&str>,
    state: &crate::ServerState,
) -> Result<Access, ApiError> {
    // 1. Share token (header takes precedence over query parameter).
    let share_token = headers
        .get(HEADER_SHARE)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .or_else(|| query_share.filter(|s| !s.is_empty()));

    if let Some(token) = share_token {
        return authorize_share_token(token, state).await;
    }

    // 2. Owner session cookie (`kino_owner`).
    let owner_token = state.owner_token();
    if let Some(cookie) = extract_cookie(headers, OWNER_COOKIE_NAME)
        && owner_token.is_some()
        && state.owner_sessions.validate_and_touch(&cookie)
    {
        return Ok(Access::owner());
    }

    // 3. Explicit owner header (`x-kino-owner`) verified in constant time.
    if let Some(expected) = owner_token
        && let Some(provided) = headers.get(HEADER_OWNER).and_then(|v| v.to_str().ok())
        && constant_time_eq(provided, expected)
    {
        return Ok(Access::owner());
    }

    // 4. Local loopback fallback when no owner token is configured and no proxy headers exist.
    if owner_token.is_none() && is_local_mode(state.config.bind_addr, state.config.cors_origin.as_deref()) {
        let has_proxy_header =
            headers.contains_key("x-forwarded-for") || headers.contains_key("forwarded");
        let host_ok = match headers.get("host").and_then(|v| v.to_str().ok()) {
            Some(host) => is_loopback_host(host),
            None => true,
        };
        if !has_proxy_header && host_ok {
            return Ok(Access::owner());
        }
    }

    Err(ApiError::forbidden(
        "Open a sharing link or use the host's workspace key.",
    ))
}

/// Authorize a specific share token string against `ShareStore` and confirm the project
/// exists and is not trashed.
pub async fn authorize_share_token(
    token: &str,
    state: &crate::ServerState,
) -> Result<Access, ApiError> {
    let grant = state
        .service
        .shares()
        .authorize(token)
        .await?
        .ok_or_else(|| ApiError::forbidden("This sharing link was revoked or is invalid."))?;

    let project = state
        .service
        .store()
        .get_project_readonly(&grant.project_id)
        .await?;
    match project {
        Some(entry) if entry.trashed_at.is_none() => Ok(Access::for_role(
            grant.role,
            Some(grant.project_id),
            Some(grant.id),
        )),
        _ => Err(ApiError::forbidden("This shared file is unavailable.")),
    }
}

pub fn require_owner(access: &Access) -> Result<(), ApiError> {
    if !access.manage_shares {
        return Err(ApiError::forbidden(
            "Only the local workspace owner can access this endpoint.",
        ));
    }
    Ok(())
}

pub fn require_project(access: &Access, project_id: &str) -> Result<(), ApiError> {
    if let Some(ref scoped) = access.project_id
        && scoped != project_id
    {
        return Err(ApiError::forbidden(
            "This sharing link does not grant access to that project.",
        ));
    }
    Ok(())
}

pub fn require_edit(access: &Access) -> Result<(), ApiError> {
    if !access.can_edit {
        return Err(ApiError::forbidden("This file is read-only for this link."));
    }
    Ok(())
}

pub fn require_comment(access: &Access) -> Result<(), ApiError> {
    if !access.can_comment {
        return Err(ApiError::forbidden(
            "This link permits viewing. A comment or edit link is needed to comment.",
        ));
    }
    Ok(())
}

/// Verify the `x-kino-review` header held by an open dashboard window.
pub fn require_review_key(headers: &HeaderMap, state: &crate::ServerState) -> Result<(), ApiError> {
    let provided = headers
        .get(HEADER_REVIEW)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if provided.is_empty() || !state.service.dashboard_state().valid_review_key(provided) {
        return Err(ApiError::forbidden(
            "Only an open dashboard window can do this (it needs the window's review key).",
        ));
    }
    Ok(())
}
