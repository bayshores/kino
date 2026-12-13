//! `kino-render-gpu`: Metal/wgpu GPU frame compositor, shader effects, vector/text rasterization,
//! and streaming video/GIF/PNG/Lottie export.
//!
//! Video encoding and probing drive pinned `ffmpeg`/`ffprobe` binaries over in-memory raw
//! RGBA/NV12 pipes (eliminating temp PNG sequences on disk) alongside macOS VideoToolbox and
//! AVFoundation decode/encode paths, avoiding `pkg-config`/`libavcodec` C-header fragility.

use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("render error: {0}")]
    Render(String),
}

/// Configuration for streaming raw frames to/from pinned `ffmpeg` and `ffprobe` binaries
/// without writing intermediate PNG files to disk.
#[derive(Debug, Clone)]
pub struct FfmpegPipeConfig {
    pub ffmpeg_path: PathBuf,
    pub ffprobe_path: PathBuf,
    pub prefer_videotoolbox: bool,
}

impl Default for FfmpegPipeConfig {
    fn default() -> Self {
        Self {
            ffmpeg_path: PathBuf::from("ffmpeg"),
            ffprobe_path: PathBuf::from("ffprobe"),
            prefer_videotoolbox: cfg!(target_os = "macos"),
        }
    }
}
