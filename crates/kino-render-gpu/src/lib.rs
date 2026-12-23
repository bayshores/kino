//! `kino-render-gpu`: Metal/wgpu GPU frame compositor, shader effects, vector/text rasterization,
//! and streaming video/GIF/PNG/Lottie export.
//!
//! Video encoding and probing drive pinned `ffmpeg`/`ffprobe` binaries over in-memory raw
//! RGBA/NV12 pipes (eliminating temp PNG sequences on disk) alongside macOS VideoToolbox and
//! AVFoundation decode/encode paths, avoiding `pkg-config`/`libavcodec` C-header fragility.

use std::path::PathBuf;
use thiserror::Error;

pub mod compositor;
pub mod effects_gpu;
pub mod export;
pub mod ffmpeg_pipe;
pub mod fit;
mod flow_gpu;
mod fluid_gpu;
pub mod gif_codec;
pub mod gpu_context;
mod ground_gpu;
pub mod key_frames;
pub mod look;
pub mod lottie;
pub mod lut;
pub mod model_bake;
mod program_gpu;
pub mod quality_bridge;
pub mod raster_cache;
pub mod shot_detect;
pub mod surface_bridge;
mod text_hash;
pub mod zip_export;

#[cfg(test)]
mod tests_gpu;
#[cfg(test)]
mod tests_ground;
#[cfg(test)]
mod tests_program_checks;
#[cfg(test)]
mod tests_program_dots;
#[cfg(test)]
mod tests_program_ink;
#[cfg(test)]
mod tests_program_light;
#[cfg(test)]
mod tests_programs;
#[cfg(test)]
mod tests_times;
#[cfg(test)]
mod tests_worlds;

pub use compositor::{CompositorFrameRenderer, DitherMode, GpuCompositor, RenderFrameOptions};
pub use lut::{CubeLut, LutCache};
pub use program_gpu::ProgramTime;
pub use quality_bridge::GpuFrameProvider;
pub use raster_cache::{
    ExternalDepthFrame, ExternalLayerSource, ExternalRgbaFrame, LineArtDrawing, MemoryLayerSource,
    MusicFrame, ScriptFrameAsk,
};
pub use surface_bridge::{ZeroCopyNv12Surface, supports_zero_copy_nv12};

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("render error: {0}")]
    Render(String),

    /// A GPU program that did not run: which layer and which of its effects, so a check can name
    /// it and draw the rest without it.
    #[error("render error: the program on \"{name}\": {message}")]
    Program {
        layer: String,
        name: String,
        effect: String,
        message: String,
    },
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
            ffmpeg_path: kino_schema::tools::media_tool("ffmpeg"),
            ffprobe_path: kino_schema::tools::media_tool("ffprobe"),
            prefer_videotoolbox: cfg!(target_os = "macos"),
        }
    }
}
