//! `kino-platform`: macOS platform integration for hardware video decode (`AVAssetReader` /
//! `CVPixelBuffer` / `IOSurface`), Metal texture bridging, GPUI surface glue, and the isolated
//! WKWebView script host (`swift/kino-script-host.swift`).

use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("platform error: {0}")]
    Platform(String),
}
