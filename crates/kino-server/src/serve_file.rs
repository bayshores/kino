//! Serves one file from disk with byte ranges, ETag and `HEAD`.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;

use crate::auth::ApiError;

fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Parse a single HTTP `Range: bytes=start-end` header against `file_size`.
fn parse_byte_range(range_header: &str, file_size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = range_header.trim().strip_prefix("bytes=") else {
        return Ok(None);
    };
    // Only single ranges supported; ignore multi-range lists by falling back to 200 or 416.
    if spec.contains(',') {
        return Ok(None);
    }
    let Some((start_s, end_s)) = spec.split_once('-') else {
        return Err(());
    };
    if start_s.is_empty() && end_s.is_empty() {
        return Err(());
    }
    if file_size == 0 {
        return Err(());
    }
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let start = file_size.saturating_sub(suffix);
        return Ok(Some((start, file_size - 1)));
    }
    let start: u64 = start_s.parse().map_err(|_| ())?;
    let end: u64 = if end_s.is_empty() {
        file_size - 1
    } else {
        end_s.parse::<u64>().map_err(|_| ())?.min(file_size - 1)
    };
    if start > end || start >= file_size {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// Serve a verified regular file with full `200` / `206` / `304` / `416` / `HEAD` support.
pub(crate) fn serve_regular_file(
    headers: &HeaderMap,
    is_head: bool,
    path: &Path,
    mime: &str,
    cache_control: &str,
) -> Result<Response, ApiError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| ApiError::not_found("Requested file was not found."))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ApiError::not_found("Requested file was not found."));
    }
    let size = meta.len();
    let etag = format!("W/\"{size}-{}-{}\"", mtime_ms(&meta), meta.ino());

    let mut base_headers = HeaderMap::new();
    base_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    base_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    base_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_str(cache_control)
            .unwrap_or_else(|_| HeaderValue::from_static("no-store")),
    );
    if let Ok(v) = HeaderValue::from_str(&etag) {
        base_headers.insert(header::ETAG, v);
    }
    base_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    base_headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );

    if let Some(inm) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        && inm == etag
    {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        *resp.headers_mut() = base_headers;
        return Ok(resp);
    }

    if let Some(range_raw) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        match parse_byte_range(range_raw, size) {
            Ok(Some((start, end))) => {
                let len = end - start + 1;
                let mut file = fs::File::open(path)
                    .map_err(|_| ApiError::not_found("Requested file was not found."))?;
                let bytes = if is_head {
                    Vec::new()
                } else {
                    file.seek(SeekFrom::Start(start))
                        .map_err(|e| ApiError::internal(e.to_string()))?;
                    let mut buf = vec![0u8; len as usize];
                    file.read_exact(&mut buf)
                        .map_err(|e| ApiError::internal(e.to_string()))?;
                    buf
                };
                base_headers.insert(
                    header::CONTENT_LENGTH,
                    HeaderValue::from_str(&len.to_string()).unwrap(),
                );
                base_headers.insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")).unwrap(),
                );
                let mut resp = Response::new(Body::from(bytes));
                *resp.status_mut() = StatusCode::PARTIAL_CONTENT;
                *resp.headers_mut() = base_headers;
                return Ok(resp);
            }
            Ok(None) => {}
            Err(()) => {
                let mut resp = Response::new(Body::empty());
                *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
                resp.headers_mut().insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes */{size}")).unwrap(),
                );
                return Ok(resp);
            }
        }
    }

    let bytes = if is_head {
        Vec::new()
    } else {
        fs::read(path).map_err(|_| ApiError::not_found("Requested file was not found."))?
    };
    base_headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&size.to_string()).unwrap(),
    );
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    *resp.headers_mut() = base_headers;
    Ok(resp)
}
