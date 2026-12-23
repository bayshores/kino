//! Checks of ids, names and operation requests.

use super::*;

/// Input validation helpers.
pub fn validate_id(id: &str, label: &str) -> StoreResult<String> {
    let valid = (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !valid {
        return Err(StoreError::invalid_id(label));
    }
    Ok(id.to_string())
}

pub fn validate_name(value: &str, label: &str, max_len: usize) -> StoreResult<String> {
    let trimmed = value.trim();
    let has_forbidden = trimmed
        .chars()
        .any(|c| c == '/' || c == '\\' || (c as u32) <= 0x1F || (c as u32) == 0x7F);
    if trimmed.is_empty() || trimmed.len() > max_len || has_forbidden {
        return Err(StoreError::invalid_name(label, max_len));
    }
    Ok(trimmed.to_string())
}

pub(super) fn validate_trimmed_name(
    value: &str,
    label: &str,
    max_len: usize,
    code: &'static str,
) -> StoreResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err(StoreError::coded(
            code,
            400,
            format!("{label} must be 1 to {max_len} characters."),
        ));
    }
    Ok(trimmed.to_string())
}

pub(super) fn validate_request_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

pub(super) fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn valid_operation_request(req: &OperationRequest) -> bool {
    validate_request_id(&req.id)
        && (req.scope == "owner" || validate_history_id(&req.scope).is_ok())
        && is_sha256_hex(&req.fingerprint)
}

pub(super) fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json).collect()),
        Value::Object(map) => {
            let mut sorted = serde_json::Map::new();
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for k in keys {
                sorted.insert(k.clone(), canonicalize_json(&map[k]));
            }
            Value::Object(sorted)
        }
        other => other.clone(),
    }
}

/// Build the stable, authorization-scoped identity for one operations request.
pub fn create_operation_request(
    request_id: Option<&str>,
    scope: &str,
    revision: u64,
    operations: &Value,
) -> StoreResult<Option<OperationRequest>> {
    let Some(id) = request_id else {
        return Ok(None);
    };
    if !validate_request_id(id) {
        return Err(StoreError::invalid_request(
            "requestId must be 1 to 128 letters, digits, underscores, periods, colons, or hyphens.",
        ));
    }
    let normalized_scope = if scope == "owner" {
        "owner".to_string()
    } else {
        validate_history_id(scope).map_err(|_| {
            StoreError::invalid_request("Operation request scope must be owner or a grant UUID.")
        })?
    };

    let payload = canonicalize_json(&serde_json::json!({
        "revision": revision,
        "operations": operations,
    }));
    let text = serde_json::to_string(&payload)?;
    let digest = Sha256::digest(text.as_bytes());
    let mut fingerprint = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(fingerprint, "{b:02x}");
    }
    Ok(Some(OperationRequest {
        id: id.to_string(),
        scope: normalized_scope,
        fingerprint,
    }))
}
