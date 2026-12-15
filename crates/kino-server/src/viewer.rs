//! Embedded slim Share-Link Web Viewer served via `rust-embed` with zero external CDNs.

use axum::body::Body;
use axum::extract::Path as AxumPath;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use rust_embed::RustEmbed;

use crate::auth::ApiError;

#[derive(RustEmbed)]
#[folder = "assets/share-viewer/"]
struct ShareViewerAssets;

const VIEWER_CSP: &str = "default-src 'self'; img-src 'self' blob: data:; media-src 'self' blob:; connect-src 'self' ws: wss:; style-src 'self'; script-src 'self'; base-uri 'none'; frame-ancestors 'none'";

fn build_asset_response(path: &str, cache_control: &'static str) -> Result<Response, ApiError> {
    let file = ShareViewerAssets::get(path)
        .ok_or_else(|| ApiError::not_found("Share viewer asset not found."))?;
    let mime = match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "application/javascript; charset=utf-8",
        _ => mime_guess::from_path(path)
            .first_raw()
            .unwrap_or("application/octet-stream"),
    };

    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(VIEWER_CSP),
    );

    let mut resp = Response::new(Body::from(file.data.into_owned()));
    *resp.status_mut() = StatusCode::OK;
    *resp.headers_mut() = headers;
    Ok(resp)
}

/// `GET /s/{token}`: serve the embedded Share-Link Viewer HTML shell.
pub async fn share_viewer_page(AxumPath(_token): AxumPath<String>) -> Result<Response, ApiError> {
    build_asset_response("index.html", "no-store")
}

/// `GET /s-assets/{file}`: serve embedded static CSS/JS assets for the Share Viewer.
pub async fn share_viewer_asset(AxumPath(file): AxumPath<String>) -> Result<Response, ApiError> {
    if file.contains("..") || file.contains('/') || file.contains('\\') || file.starts_with('.') {
        return Err(ApiError::bad_request("Invalid viewer asset path."));
    }
    build_asset_response(&file, "public, max-age=300")
}
