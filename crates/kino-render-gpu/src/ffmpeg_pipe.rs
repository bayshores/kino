//! Streaming raw-RGBA `ffmpeg` pipe encoder & decoder, `ffprobe` metadata,
//! post-export output audit, 2s draft MP4 segment cache,
//! `render preview=fast` (640px/15fps), learned render ETA,
//! and `.credits.json` / `.srt` / `.vtt` sidecar writers.
//!
//! All video encoding and decoding streams raw RGBA pixels over stdio pipes with zero
//! intermediate PNG files on disk.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use image::RgbaImage;
use kino_anim::{RenderTreeOptions, build_render_tree};
use kino_schema::{Document, FrameRate, LayerRole, LayerType, VideoEncoder, VideoQuality};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{FfmpegPipeConfig, RenderError};

/// The threads FFmpeg decodes and encodes with when nobody waits on each frame (an import, a
/// search for cuts): the other cores stay free for the preview and the person's own programs.
pub const BACKGROUND_THREADS: &str = "4";

/// FFmpeg runs at low priority, so the preview and an export keep the fast cores.
pub fn lower_priority(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setpriority is async-signal-safe and changes only the new child process.
        unsafe {
            command.pre_exec(|| {
                libc::setpriority(libc::PRIO_PROCESS as _, 0, 10);
                Ok(())
            });
        }
    }
}

/// Shared raw RGBA frame buffer used across export, look, GIF, ZIP, and shot-detection modules.
/// Decouples these modules from `GpuCompositor` with zero circular dependencies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaFrameBuffer {
    pub width: u32,
    pub height: u32,
    /// Tightly packed row-major RGBA8 bytes (`width * height * 4`).
    pub data: Vec<u8>,
}

impl RgbaFrameBuffer {
    /// Create a validated RGBA frame buffer.
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Result<Self, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::Render(format!(
                "frame dimensions must be positive, got {width}x{height}"
            )));
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| RenderError::Render("frame byte size overflow".to_string()))?;
        if data.len() != expected {
            return Err(RenderError::Render(format!(
                "RGBA buffer size mismatch: expected {expected} bytes for {width}x{height}, got {}",
                data.len()
            )));
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Create a solid-color RGBA frame buffer.
    pub fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Result<Self, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::Render(
                "frame dimensions must be positive".to_string(),
            ));
        }
        let px_count = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| RenderError::Render("frame dimensions overflow".to_string()))?;
        let mut data = Vec::with_capacity(px_count * 4);
        for _ in 0..px_count {
            data.extend_from_slice(&rgba);
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Expected byte length (`width * height * 4`).
    pub fn byte_len(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    /// Convert to an `image::RgbaImage`.
    pub fn to_rgba_image(&self) -> Result<RgbaImage, RenderError> {
        RgbaImage::from_raw(self.width, self.height, self.data.clone())
            .ok_or_else(|| RenderError::Render("invalid RGBA buffer dimensions".to_string()))
    }

    /// Construct from an `image::RgbaImage`.
    pub fn from_rgba_image(img: RgbaImage) -> Self {
        let (width, height) = img.dimensions();
        Self {
            width,
            height,
            data: img.into_raw(),
        }
    }

    /// Encode this RGBA buffer directly to PNG bytes in memory.
    pub fn encode_png(&self) -> Result<Vec<u8>, RenderError> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder
                .write_header()
                .map_err(|e| RenderError::Render(format!("PNG header error: {e}")))?;
            writer
                .write_image_data(&self.data)
                .map_err(|e| RenderError::Render(format!("PNG write error: {e}")))?;
        }
        Ok(out)
    }

    /// Decode PNG bytes in memory into an `RgbaFrameBuffer`.
    pub fn decode_png(bytes: &[u8]) -> Result<Self, RenderError> {
        let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            .map_err(|e| RenderError::Render(format!("PNG decode error: {e}")))?
            .to_rgba8();
        Ok(Self::from_rgba_image(img))
    }
}

/// Callback trait decoupling export/look/GIF/ZIP pipelines from `GpuCompositor`.
pub trait FrameRenderer {
    fn render_frame(
        &mut self,
        time_secs: f64,
        width: u32,
        height: u32,
    ) -> Result<RgbaFrameBuffer, RenderError>;
}

impl<F> FrameRenderer for F
where
    F: FnMut(f64, u32, u32) -> Result<RgbaFrameBuffer, RenderError>,
{
    fn render_frame(
        &mut self,
        time_secs: f64,
        width: u32,
        height: u32,
    ) -> Result<RgbaFrameBuffer, RenderError> {
        (self)(time_secs, width, height)
    }
}

/// Adapter wrapping a raw-bytes closure `FnMut(f64, u32, u32) -> Result<Vec<u8>, RenderError>`.
pub struct RawBytesFrameRenderer<F>(pub F);

impl<F> FrameRenderer for RawBytesFrameRenderer<F>
where
    F: FnMut(f64, u32, u32) -> Result<Vec<u8>, RenderError>,
{
    fn render_frame(
        &mut self,
        time_secs: f64,
        width: u32,
        height: u32,
    ) -> Result<RgbaFrameBuffer, RenderError> {
        let data = (self.0)(time_secs, width, height)?;
        RgbaFrameBuffer::new(width, height, data)
    }
}

// ============================================================================
// Video Pipe Encoding
// ============================================================================

/// Target video container/codec for `FfmpegPipeEncoder`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PipeVideoFormat {
    Mp4,
    Webm,
    Mov,
    Apng,
}

/// MP4 video codec selection (H.264 VideoToolbox, HEVC VideoToolbox, libx264, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mp4CodecChoice {
    Auto,
    H264Videotoolbox,
    HevcVideotoolbox,
    Libx264,
    H264Nvenc,
    H264Qsv,
    H264Amf,
    H264Vaapi,
}

impl Mp4CodecChoice {
    pub fn from_video_encoder(enc: VideoEncoder, prefer_videotoolbox: bool) -> Self {
        match enc {
            VideoEncoder::Auto => {
                if prefer_videotoolbox && cfg!(target_os = "macos") {
                    Self::H264Videotoolbox
                } else {
                    Self::Libx264
                }
            }
            VideoEncoder::Software => Self::Libx264,
            VideoEncoder::Videotoolbox => Self::H264Videotoolbox,
            VideoEncoder::Nvenc => Self::H264Nvenc,
            VideoEncoder::Qsv => Self::H264Qsv,
            VideoEncoder::Amf => Self::H264Amf,
            VideoEncoder::Vaapi => Self::H264Vaapi,
        }
    }

    pub fn ffmpeg_encoder_name(self, prefer_videotoolbox: bool) -> &'static str {
        match self {
            Self::Auto => {
                if prefer_videotoolbox && cfg!(target_os = "macos") {
                    "h264_videotoolbox"
                } else {
                    "libx264"
                }
            }
            Self::H264Videotoolbox => "h264_videotoolbox",
            Self::HevcVideotoolbox => "hevc_videotoolbox",
            Self::Libx264 => "libx264",
            Self::H264Nvenc => "h264_nvenc",
            Self::H264Qsv => "h264_qsv",
            Self::H264Amf => "h264_amf",
            Self::H264Vaapi => "h264_vaapi",
        }
    }
}

/// Quality tier for MP4 encoding (`QUALITY_SCALE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PipeQuality {
    Draft,
    Small,
    Standard,
    High,
}

impl From<VideoQuality> for PipeQuality {
    fn from(q: VideoQuality) -> Self {
        match q {
            VideoQuality::Small => Self::Small,
            VideoQuality::Standard => Self::Standard,
            VideoQuality::High => Self::High,
        }
    }
}

impl PipeQuality {
    pub fn bitrate_scale(self) -> f64 {
        match self {
            Self::Small => 0.25,
            Self::Draft | Self::Standard => 0.5,
            Self::High => 1.0,
        }
    }
}

/// The bitrate (bits per second) an MP4 aims at: 28 Mbit/s for a final ("high") at 1080p30, more
/// for a larger picture (79 at 4K) and for more frames a second (42 at 1080p60). Neither grows in
/// step with the pixels: grain gets finer and frames get more alike. Film grain takes all of it,
/// a flat picture less.
pub fn video_bitrate(width: u32, height: u32, fps: f64, quality: PipeQuality) -> u64 {
    let size = f64::from(width) * f64::from(height) / (1920.0 * 1080.0);
    let rate = (fps / 30.0).max(1.0);
    let high = (28_000_000.0 * size.powf(0.75) * rate.powf(0.585)).max(6_000_000.0);
    (high * quality.bitrate_scale()).round() as u64
}

/// Format an `f64` or `FrameRate` as an FFmpeg `-framerate` string (exact rational for NTSC).
pub fn ffmpeg_rate_string(fps: f64) -> String {
    if let Some(fr) = FrameRate::from_f64(fps) {
        if fr.den == 1 {
            return format!("{}", fr.num);
        }
        return format!("{}/{}", fr.num, fr.den);
    }
    if (fps - fps.round()).abs() < 1e-6 {
        format!("{}", fps.round() as u64)
    } else {
        format!("{fps:.6}")
    }
}

/// Optional pre-mixed audio file to mux alongside piped video frames.
#[derive(Debug, Clone)]
pub struct AudioMuxInput {
    pub path: PathBuf,
    pub bitrate_kbps: u32,
    /// Where in the file the output's first frame plays: the file holds the scene's sound from
    /// 0 s, and a stretch from 2 s starts its sound at 2 s (the original's audioStart). The export
    /// sets it from its first frame time.
    pub start_secs: f64,
}

impl AudioMuxInput {
    /// ffmpeg's input arguments for the file, seeking to `start_secs` (an input seek: nothing
    /// decoded before it, nothing encoded again).
    fn input_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if self.start_secs > 0.0 {
            args.push("-ss".to_string());
            args.push(format!("{:.6}", self.start_secs));
        }
        args.push("-i".to_string());
        args.push(self.path.to_string_lossy().into_owned());
        args
    }

    fn lossy_codec_args(&self, codec: &str) -> Vec<String> {
        let rate = format!("{}k", self.bitrate_kbps.max(64));
        ["-c:a", codec, "-ar", "48000", "-ac", "2", "-b:a", &rate]
            .map(str::to_string)
            .to_vec()
    }
}

/// Writes the sound of a finished mp4 or webm again, `gain_db` louder or quieter, from the file it
/// was encoded from. The video stream is copied, so no frame is encoded again.
pub fn encode_sound_again(
    config: &FfmpegPipeConfig,
    video: &Path,
    format: PipeVideoFormat,
    audio: &AudioMuxInput,
    duration_secs: f64,
    gain_db: f64,
) -> Result<(), RenderError> {
    let (codec, container) = match format {
        PipeVideoFormat::Mp4 => ("aac", "mp4"),
        PipeVideoFormat::Webm => ("libopus", "webm"),
        PipeVideoFormat::Mov | PipeVideoFormat::Apng => {
            return Err(RenderError::Render(
                "only an mp4 or a webm has its sound encoded again".to_string(),
            ));
        }
    };
    let beside = video.with_extension(format!("sound.{container}"));
    let mut command = Command::new(&config.ffmpeg_path);
    command
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(video)
        .args(audio.input_args())
        .args(["-t", &format!("{duration_secs:.6}")])
        .args(["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy"])
        .args(["-af", &format!("volume={gain_db:.3}dB")])
        .args(audio.lossy_codec_args(codec));
    if container == "mp4" {
        command.args(["-movflags", "+faststart"]);
    }
    let ran = command
        .args(["-f", container])
        .arg(&beside)
        .stdin(Stdio::null())
        .output();
    let why = match ran {
        Ok(out) if out.status.success() => match fs::rename(&beside, video) {
            Ok(()) => return Ok(()),
            Err(e) => e.to_string(),
        },
        Ok(out) => ffmpeg_reason(&String::from_utf8_lossy(&out.stderr), None).to_string(),
        Err(e) => e.to_string(),
    };
    let _ = fs::remove_file(&beside);
    Err(RenderError::Render(format!(
        "the sound could not be written again: {why}"
    )))
}

/// Full specification for a streaming raw-RGBA `ffmpeg` encode.
#[derive(Debug, Clone)]
pub struct PipeEncodeSpec {
    pub format: PipeVideoFormat,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub output_path: PathBuf,
    pub mp4_codec: Mp4CodecChoice,
    pub mp4_profile: String,
    pub quality: PipeQuality,
    /// The MP4 bitrate asked for, in bits per second: used instead of what `quality` gives.
    pub bitrate: Option<u64>,
    pub transparent: bool,
    pub loop_playback: bool,
    pub audio: Option<AudioMuxInput>,
    pub duration_secs: Option<f64>,
    pub frame_count: Option<usize>,
    /// Fast preset flag (used by `preview=fast` and draft segments).
    pub fast_preset: bool,
    /// Optional explicit keyframe interval (`-g`).
    pub gop_size: Option<u32>,
    /// Optional thread limit.
    pub threads: Option<u32>,
}

impl PipeEncodeSpec {
    pub fn mp4(width: u32, height: u32, fps: f64, output_path: impl Into<PathBuf>) -> Self {
        Self {
            format: PipeVideoFormat::Mp4,
            width,
            height,
            fps,
            output_path: output_path.into(),
            mp4_codec: Mp4CodecChoice::Auto,
            mp4_profile: "high".to_string(),
            quality: PipeQuality::Standard,
            bitrate: None,
            transparent: false,
            loop_playback: true,
            audio: None,
            duration_secs: None,
            frame_count: None,
            fast_preset: false,
            gop_size: None,
            threads: None,
        }
    }

    pub fn webm(
        width: u32,
        height: u32,
        fps: f64,
        transparent: bool,
        output_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            format: PipeVideoFormat::Webm,
            transparent,
            ..Self::mp4(width, height, fps, output_path)
        }
    }

    pub fn mov_prores4444(
        width: u32,
        height: u32,
        fps: f64,
        output_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            format: PipeVideoFormat::Mov,
            transparent: true,
            ..Self::mp4(width, height, fps, output_path)
        }
    }

    pub fn apng(
        width: u32,
        height: u32,
        fps: f64,
        transparent: bool,
        loop_playback: bool,
        output_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            format: PipeVideoFormat::Apng,
            transparent,
            loop_playback,
            ..Self::mp4(width, height, fps, output_path)
        }
    }
}

/// Preview-fast preset (`render preview=fast`: 640px max long edge, 15fps, fast MP4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewFastSpec {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

pub const PREVIEW_FAST_MAX_EDGE: u32 = 640;
pub const PREVIEW_FAST_FPS: f64 = 15.0;

impl PreviewFastSpec {
    /// Compute even 640px-bounded dimensions and 15fps for a scene of `scene_width x scene_height`.
    pub fn for_scene(scene_width: f64, scene_height: f64) -> Self {
        let sw = scene_width.max(2.0);
        let sh = scene_height.max(2.0);
        let long = sw.max(sh);
        let scale = (PREVIEW_FAST_MAX_EDGE as f64 / long).min(1.0);
        let mut w = ((sw * scale).round() as u32).max(2);
        let mut h = ((sh * scale).round() as u32).max(2);
        // Ensure even dimensions for H.264 / yuv420p compatibility.
        if !w.is_multiple_of(2) {
            w = (w + 1).min(PREVIEW_FAST_MAX_EDGE);
            if !w.is_multiple_of(2) {
                w = w.saturating_sub(1).max(2);
            }
        }
        if !h.is_multiple_of(2) {
            h = (h + 1).min(PREVIEW_FAST_MAX_EDGE);
            if !h.is_multiple_of(2) {
                h = h.saturating_sub(1).max(2);
            }
        }
        Self {
            width: w,
            height: h,
            fps: PREVIEW_FAST_FPS,
        }
    }

    pub fn into_pipe_spec(self, output_path: impl Into<PathBuf>) -> PipeEncodeSpec {
        let mut spec = PipeEncodeSpec::mp4(self.width, self.height, self.fps, output_path);
        spec.quality = PipeQuality::Draft;
        spec.fast_preset = true;
        spec
    }
}

/// Build the exact `ffmpeg` argument list for a raw-RGBA streaming pipe encode.
pub fn build_pipe_encode_args(
    config: &FfmpegPipeConfig,
    spec: &PipeEncodeSpec,
) -> Result<Vec<String>, RenderError> {
    if spec.width == 0 || spec.height == 0 {
        return Err(RenderError::Render(
            "encode dimensions must be positive".to_string(),
        ));
    }
    if !(spec.fps.is_finite() && spec.fps > 0.0) {
        return Err(RenderError::Render(
            "encode fps must be positive and finite".to_string(),
        ));
    }
    if spec.format == PipeVideoFormat::Mp4
        && (!spec.width.is_multiple_of(2) || !spec.height.is_multiple_of(2))
    {
        return Err(RenderError::Render(format!(
            "MP4 dimensions must be even numbers, got {}x{}",
            spec.width, spec.height
        )));
    }

    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-nostdin".to_string(),
        "-y".to_string(),
    ];

    if let Some(threads) = spec.threads {
        args.push("-threads".to_string());
        args.push(threads.max(1).to_string());
    }

    // Raw RGBA input from pipe:0 (zero temp PNG files).
    args.extend([
        "-f".to_string(),
        "rawvideo".to_string(),
        "-pixel_format".to_string(),
        "rgba".to_string(),
        "-video_size".to_string(),
        format!("{}x{}", spec.width, spec.height),
        "-framerate".to_string(),
        ffmpeg_rate_string(spec.fps),
        "-i".to_string(),
        "pipe:0".to_string(),
    ]);

    let has_audio = spec.audio.is_some() && spec.format != PipeVideoFormat::Apng;
    if let Some(audio) = &spec.audio
        && spec.format != PipeVideoFormat::Apng
    {
        args.extend(audio.input_args());
    }

    if let Some(frames) = spec.frame_count {
        args.push("-frames:v".to_string());
        args.push(frames.to_string());
    }
    if let Some(dur) = spec.duration_secs
        && dur.is_finite()
        && dur > 0.0
    {
        args.push("-t".to_string());
        args.push(format!("{dur:.6}"));
    }

    args.extend(["-map".to_string(), "0:v:0".to_string()]);
    if has_audio {
        args.extend(["-map".to_string(), "1:a:0".to_string()]);
    } else {
        args.push("-an".to_string());
    }

    match spec.format {
        PipeVideoFormat::Mp4 => {
            let encoder = spec
                .mp4_codec
                .ffmpeg_encoder_name(config.prefer_videotoolbox);
            let bitrate = (spec.bitrate)
                .unwrap_or_else(|| video_bitrate(spec.width, spec.height, spec.fps, spec.quality));
            args.extend(["-c:v".to_string(), encoder.to_string()]);
            match encoder {
                "h264_videotoolbox" => {
                    args.extend([
                        "-profile:v".to_string(),
                        spec.mp4_profile.clone(),
                        "-pix_fmt".to_string(),
                        "yuv420p".to_string(),
                        "-b:v".to_string(),
                        bitrate.to_string(),
                        "-allow_sw".to_string(),
                        "0".to_string(),
                    ]);
                }
                "hevc_videotoolbox" => {
                    args.extend([
                        "-tag:v".to_string(),
                        "hvc1".to_string(),
                        "-pix_fmt".to_string(),
                        "yuv420p".to_string(),
                        "-b:v".to_string(),
                        bitrate.to_string(),
                        "-allow_sw".to_string(),
                        "0".to_string(),
                    ]);
                }
                "h264_nvenc" => {
                    args.extend([
                        "-preset".to_string(),
                        if spec.fast_preset { "p2" } else { "p5" }.to_string(),
                        "-rc".to_string(),
                        "vbr".to_string(),
                        "-b:v".to_string(),
                        bitrate.to_string(),
                        "-maxrate".to_string(),
                        ((bitrate as f64 * 1.5).round() as u64).to_string(),
                        "-bufsize".to_string(),
                        (bitrate * 2).to_string(),
                        "-pix_fmt".to_string(),
                        "yuv420p".to_string(),
                        "-profile:v".to_string(),
                        spec.mp4_profile.clone(),
                    ]);
                }
                "h264_qsv" => {
                    args.extend([
                        "-pix_fmt".to_string(),
                        "nv12".to_string(),
                        "-profile:v".to_string(),
                        spec.mp4_profile.clone(),
                        "-b:v".to_string(),
                        bitrate.to_string(),
                    ]);
                }
                "h264_amf" => {
                    let profile = if spec.mp4_profile == "baseline" {
                        "constrained_baseline"
                    } else {
                        spec.mp4_profile.as_str()
                    };
                    args.extend([
                        "-usage".to_string(),
                        "transcoding".to_string(),
                        "-quality".to_string(),
                        if spec.fast_preset { "speed" } else { "quality" }.to_string(),
                        "-profile:v".to_string(),
                        profile.to_string(),
                        "-pix_fmt".to_string(),
                        "nv12".to_string(),
                        "-b:v".to_string(),
                        bitrate.to_string(),
                    ]);
                }
                "h264_vaapi" => {
                    let profile = if spec.mp4_profile == "baseline" {
                        "constrained_baseline"
                    } else {
                        spec.mp4_profile.as_str()
                    };
                    args.extend([
                        "-vf".to_string(),
                        "format=nv12,hwupload".to_string(),
                        "-profile:v".to_string(),
                        profile.to_string(),
                        "-b:v".to_string(),
                        bitrate.to_string(),
                    ]);
                }
                _ => {
                    // libx264 software
                    args.extend([
                        "-profile:v".to_string(),
                        spec.mp4_profile.clone(),
                        "-pix_fmt".to_string(),
                        "yuv420p".to_string(),
                        "-b:v".to_string(),
                        bitrate.to_string(),
                    ]);
                    if spec.fast_preset {
                        args.extend(["-preset".to_string(), "veryfast".to_string()]);
                    }
                }
            }
            if let Some(gop) = spec.gop_size {
                args.extend(["-g".to_string(), gop.max(1).to_string()]);
            }
            if let Some(audio) = &spec.audio {
                args.extend(audio.lossy_codec_args("aac"));
            }
            args.extend([
                "-movflags".to_string(),
                "+faststart".to_string(),
                "-f".to_string(),
                "mp4".to_string(),
            ]);
        }
        PipeVideoFormat::Webm => {
            let pix_fmt = if spec.transparent {
                "yuva420p"
            } else {
                "yuv420p"
            };
            args.extend([
                "-c:v".to_string(),
                "libvpx-vp9".to_string(),
                "-pix_fmt".to_string(),
                pix_fmt.to_string(),
                "-deadline".to_string(),
                if spec.fast_preset { "realtime" } else { "good" }.to_string(),
                "-cpu-used".to_string(),
                if spec.fast_preset { "6" } else { "4" }.to_string(),
            ]);
            if let Some(audio) = &spec.audio {
                args.extend(audio.lossy_codec_args("libopus"));
            }
            args.extend(["-f".to_string(), "webm".to_string()]);
        }
        PipeVideoFormat::Mov => {
            args.extend([
                "-c:v".to_string(),
                "prores_ks".to_string(),
                "-profile:v".to_string(),
                "4".to_string(),
                "-pix_fmt".to_string(),
                "yuva444p10le".to_string(),
            ]);
            if spec.audio.is_some() {
                args.extend([
                    "-c:a".to_string(),
                    "pcm_s16le".to_string(),
                    "-ar".to_string(),
                    "48000".to_string(),
                    "-ac".to_string(),
                    "2".to_string(),
                ]);
            }
            args.extend(["-f".to_string(), "mov".to_string()]);
        }
        PipeVideoFormat::Apng => {
            let pix_fmt = if spec.transparent { "rgba" } else { "rgb24" };
            args.extend([
                "-c:v".to_string(),
                "apng".to_string(),
                "-pix_fmt".to_string(),
                pix_fmt.to_string(),
                "-plays".to_string(),
                if spec.loop_playback { "0" } else { "1" }.to_string(),
                "-f".to_string(),
                "apng".to_string(),
            ]);
        }
    }

    args.push(spec.output_path.to_string_lossy().into_owned());
    Ok(args)
}

/// Summary returned when `FfmpegPipeEncoder::finish` succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeEncodeStats {
    pub output_path: PathBuf,
    pub frames_written: usize,
    pub size_bytes: u64,
    pub elapsed_ms: u64,
}

/// Streaming raw-RGBA `ffmpeg` pipe encoder. Writes RGBA frames directly to child `stdin`.
pub struct FfmpegPipeEncoder {
    child: Child,
    stdin: Option<BufWriter<ChildStdin>>,
    stderr_thread: Option<JoinHandle<String>>,
    frame_bytes: usize,
    frames_written: usize,
    output_path: PathBuf,
    started_at: Instant,
}

impl FfmpegPipeEncoder {
    /// Spawn `ffmpeg` ready to accept raw RGBA frames on `stdin`.
    /// For MP4 with `Auto` hardware selection, if `h264_videotoolbox` is unavailable at spawn
    /// or runtime, callers can retry with `Mp4CodecChoice::Libx264`.
    pub fn spawn(config: &FfmpegPipeConfig, spec: &PipeEncodeSpec) -> Result<Self, RenderError> {
        if let Some(parent) = spec.output_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let args = build_pipe_encode_args(config, spec)?;
        let mut child = Command::new(&config.ffmpeg_path)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                RenderError::Render(format!(
                    "failed to spawn ffmpeg at {}: {e}",
                    config.ffmpeg_path.display()
                ))
            })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| RenderError::Render("failed to open ffmpeg stdin pipe".to_string()))?;
        let stderr = child.stderr.take();
        let stderr_thread = stderr.map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = String::new();
                let _ = pipe.read_to_string(&mut buf);
                buf
            })
        });

        let frame_bytes = (spec.width as usize)
            .checked_mul(spec.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| RenderError::Render("frame byte size overflow".to_string()))?;

        Ok(Self {
            child,
            stdin: Some(BufWriter::with_capacity(
                frame_bytes.min(4 * 1024 * 1024),
                stdin,
            )),
            stderr_thread,
            frame_bytes,
            frames_written: 0,
            output_path: spec.output_path.clone(),
            started_at: Instant::now(),
        })
    }

    /// Write one raw RGBA8 frame directly to `ffmpeg`'s stdin pipe.
    pub fn write_frame(&mut self, rgba: &[u8]) -> Result<(), RenderError> {
        if rgba.len() != self.frame_bytes {
            return Err(RenderError::Render(format!(
                "pipe frame size mismatch: expected {} bytes, got {}",
                self.frame_bytes,
                rgba.len()
            )));
        }
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| RenderError::Render("encoder stdin is already closed".to_string()))?;
        stdin.write_all(rgba).map_err(|e| {
            RenderError::Render(format!(
                "failed writing frame {} to ffmpeg pipe: {e}",
                self.frames_written
            ))
        })?;
        self.frames_written += 1;
        Ok(())
    }

    /// Flush stdin, close the pipe, wait for `ffmpeg` to exit, and return stats.
    pub fn finish(mut self) -> Result<PipeEncodeStats, RenderError> {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.flush();
            drop(stdin);
        }
        let status = self.child.wait()?;
        let stderr = self
            .stderr_thread
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if !status.success() {
            let reason = ffmpeg_reason(&stderr, None);
            return Err(RenderError::Render(format!(
                "ffmpeg encode failed ({}): {}",
                status,
                if reason.is_empty() {
                    stderr.trim()
                } else {
                    reason.as_str()
                }
            )));
        }
        let size_bytes = fs::metadata(&self.output_path)
            .map(|m| m.len())
            .unwrap_or(0);
        Ok(PipeEncodeStats {
            output_path: self.output_path,
            frames_written: self.frames_written,
            size_bytes,
            elapsed_ms: self.started_at.elapsed().as_millis() as u64,
        })
    }

    /// Terminate the encoder immediately and remove any partial output file.
    pub fn abort(mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.output_path);
    }
}

/// Extract the concise first diagnostic line from FFmpeg stderr.
pub fn ffmpeg_reason(stderr: &str, encoder: Option<&str>) -> String {
    let mut telling = Vec::new();
    let mut all_lines = Vec::new();
    for raw in stderr.lines() {
        let cleaned = strip_pointer_addresses(raw.trim());
        if cleaned.is_empty() {
            continue;
        }
        all_lines.push(cleaned.clone());
        let lower = cleaned.to_lowercase();
        let is_follow_on = lower.contains("nothing was written into output file")
            || lower.contains("error while opening encoder")
            || lower.contains("error while filtering")
            || lower.contains("error sending frames to consumers")
            || lower.contains("could not open encoder before eof")
            || lower.contains("task finished with error code")
            || lower.contains("terminating thread with return code")
            || lower.contains("conversion failed")
            || lower.contains("error initializing output stream")
            || lower.contains("error parsing global options");
        if !is_follow_on {
            telling.push(cleaned);
        }
    }
    let chosen = if let Some(enc) = encoder {
        let prefix = format!("[{enc}]");
        telling
            .iter()
            .find(|l| l.starts_with(&prefix))
            .map(|l| l[prefix.len()..].trim().to_string())
            .or_else(|| telling.first().cloned())
            .or_else(|| all_lines.last().cloned())
            .unwrap_or_default()
    } else {
        telling
            .first()
            .cloned()
            .or_else(|| all_lines.last().cloned())
            .unwrap_or_default()
    };
    chosen
        .trim_end_matches('.')
        .chars()
        .take(200)
        .collect::<String>()
}

fn strip_pointer_addresses(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 5 <= bytes.len()
            && &bytes[i..i + 5] == b" @ 0x"
            && i + 5 < bytes.len()
            && bytes[i + 5].is_ascii_hexdigit()
        {
            i += 5;
            while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
        } else {
            let ch = line[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

// ============================================================================
// Video Pipe Decoding
// ============================================================================

/// Options for streaming raw-RGBA decoding from a media file via `ffmpeg`.
#[derive(Debug, Clone, Default)]
pub struct PipeDecodeOptions {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub start_secs: Option<f64>,
    pub max_frames: Option<usize>,
    pub fps: Option<f64>,
    /// With `fps`: picture k is the latest frame that starts at or before `start_secs + k / fps`
    /// (1 ms of tolerance), and the last picture repeats after the file ends.
    pub on_grid: bool,
    /// Decoder to use in place of FFmpeg's own pick (`libvpx-vp9` keeps a WebM's transparency).
    pub decoder: Option<String>,
}

/// The grid starts decoding this long before its first picture, so the frame already on screen
/// at that time is decoded too.
const GRID_SEEK_MARGIN: f64 = 1.0;
/// A grid picture may show a frame that starts up to this long after its own time.
const GRID_TOLERANCE: f64 = 0.001;

/// Streaming raw-RGBA video decoder reading frames directly from `ffmpeg` `stdout`.
pub struct FfmpegPipeDecoder {
    child: Child,
    stdout: BufReader<ChildStdout>,
    stderr_thread: Option<JoinHandle<String>>,
    width: u32,
    height: u32,
    frame_bytes: usize,
    frames_read: usize,
    max_frames: Option<usize>,
}

impl FfmpegPipeDecoder {
    /// Open `input_path` for streaming raw-RGBA decode. Probes dimensions if not provided.
    pub fn open(
        config: &FfmpegPipeConfig,
        input_path: impl AsRef<Path>,
        opts: &PipeDecodeOptions,
    ) -> Result<Self, RenderError> {
        let input_path = input_path.as_ref();
        let (width, height) = match (opts.width, opts.height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => (w, h),
            _ => {
                let probe = probe_media(config, input_path)?;
                let pw = probe.width.ok_or_else(|| {
                    RenderError::Render("media file has no video stream".to_string())
                })?;
                let ph = probe.height.ok_or_else(|| {
                    RenderError::Render("media file has no video stream".to_string())
                })?;
                match (opts.width, opts.height) {
                    (Some(w), None) if w > 0 => {
                        let h = ((w as f64 * ph as f64) / pw as f64).round().max(2.0) as u32;
                        (w, h + (h % 2))
                    }
                    (None, Some(h)) if h > 0 => {
                        let w = ((h as f64 * pw as f64) / ph as f64).round().max(2.0) as u32;
                        (w + (w % 2), h)
                    }
                    _ => (pw, ph),
                }
            }
        };

        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-nostdin".to_string(),
        ];
        let start = opts.start_secs.unwrap_or(0.0).max(0.0);
        let grid_fps = opts.fps.filter(|fps| opts.on_grid && *fps > 0.0);
        let seek = match grid_fps {
            Some(_) => (start - GRID_SEEK_MARGIN).max(0.0),
            None => start,
        };
        if seek > 0.0 {
            if grid_fps.is_some() {
                args.push("-noaccurate_seek".to_string());
            }
            args.push("-ss".to_string());
            args.push(format!("{seek:.6}"));
        }
        if let Some(decoder) = &opts.decoder {
            args.extend(["-c:v".to_string(), decoder.clone()]);
        }
        args.extend([
            "-i".to_string(),
            input_path.to_string_lossy().into_owned(),
            "-map".to_string(),
            "0:v:0".to_string(),
            "-an".to_string(),
            "-sn".to_string(),
            "-dn".to_string(),
        ]);

        let mut filters = Vec::new();
        if let Some(fps) = grid_fps {
            filters.push("tpad=stop=-1:stop_mode=clone".to_string());
            filters.push(format!(
                "fps=fps={}:start_time={:.6}:round=up",
                ffmpeg_rate_string(fps),
                start + GRID_TOLERANCE - seek
            ));
        } else if let Some(fps) = opts.fps
            && fps > 0.0
        {
            filters.push(format!("fps={}", ffmpeg_rate_string(fps)));
        }
        // Full chroma and exact rounding: a resized picture keeps the file's own brightness.
        filters.push(format!(
            "scale={width}:{height}:flags=bicubic+accurate_rnd+full_chroma_int"
        ));
        filters.push("format=rgba".to_string());
        args.extend(["-vf".to_string(), filters.join(",")]);

        if let Some(max_f) = opts.max_frames {
            args.extend(["-frames:v".to_string(), max_f.to_string()]);
        }
        args.extend([
            "-fps_mode".to_string(),
            "passthrough".to_string(),
            "-f".to_string(),
            "rawvideo".to_string(),
            "-pix_fmt".to_string(),
            "rgba".to_string(),
            "pipe:1".to_string(),
        ]);

        let mut child = Command::new(&config.ffmpeg_path)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                RenderError::Render(format!(
                    "failed to spawn ffmpeg decoder at {}: {e}",
                    config.ffmpeg_path.display()
                ))
            })?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| RenderError::Render("failed to open ffmpeg stdout pipe".to_string()))?;
        let stderr = child.stderr.take();
        let stderr_thread = stderr.map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = String::new();
                let _ = pipe.read_to_string(&mut buf);
                buf
            })
        });

        let frame_bytes = (width as usize) * (height as usize) * 4;
        Ok(Self {
            child,
            stdout: BufReader::with_capacity(frame_bytes.min(4 * 1024 * 1024), stdout),
            stderr_thread,
            width,
            height,
            frame_bytes,
            frames_read: 0,
            max_frames: opts.max_frames,
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Read the next decoded RGBA frame, or `Ok(None)` at EOF.
    pub fn read_next_frame(&mut self) -> Result<Option<RgbaFrameBuffer>, RenderError> {
        if let Some(limit) = self.max_frames
            && self.frames_read >= limit
        {
            return Ok(None);
        }
        let mut buf = vec![0u8; self.frame_bytes];
        let mut filled = 0usize;
        while filled < self.frame_bytes {
            let n = self.stdout.read(&mut buf[filled..])?;
            if n == 0 {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(RenderError::Render(format!(
                    "truncated raw RGBA frame from ffmpeg: read {filled} of {} bytes",
                    self.frame_bytes
                )));
            }
            filled += n;
        }
        self.frames_read += 1;
        Ok(Some(RgbaFrameBuffer {
            width: self.width,
            height: self.height,
            data: buf,
        }))
    }

    /// Finish reading and check `ffmpeg` exit status.
    pub fn finish(mut self) -> Result<usize, RenderError> {
        let status = self.child.wait()?;
        let stderr = self
            .stderr_thread
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if !status.success() && self.frames_read == 0 {
            return Err(RenderError::Render(format!(
                "ffmpeg decode failed ({}): {}",
                status,
                ffmpeg_reason(&stderr, None)
            )));
        }
        Ok(self.frames_read)
    }
}

impl Drop for FfmpegPipeDecoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ============================================================================
// ffprobe Metadata
// ============================================================================

/// Parsed media metadata returned by `probe_media`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaProbe {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub duration_secs: Option<f64>,
    pub video_codec: Option<String>,
    pub pix_fmt: Option<String>,
    pub time_base: Option<String>,
    pub color_space: Option<String>,
    pub color_transfer: Option<String>,
    pub color_primaries: Option<String>,
    pub color_range: Option<String>,
    pub frame_count: Option<u64>,
    /// The picture has an alpha channel (a see-through WebM or ProRes 4444).
    #[serde(default)]
    pub has_alpha: bool,
    pub has_audio: bool,
    pub audio_codec: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub format_name: Option<String>,
    pub size_bytes: Option<u64>,
    pub bit_rate: Option<u64>,
    /// The camera or phone that recorded the file, when it says so: "Apple iPhone 15".
    #[serde(default)]
    pub camera: Option<String>,
}

impl MediaProbe {
    /// The decoder to name before `-i` so a see-through picture stays see-through: FFmpeg's own
    /// VP8 and VP9 decoders drop the alpha channel.
    pub fn alpha_decoder(&self) -> Option<&'static str> {
        match self.video_codec.as_deref().filter(|_| self.has_alpha)? {
            "vp9" => Some("libvpx-vp9"),
            "vp8" => Some("libvpx"),
            _ => None,
        }
    }
}

/// Whether an HEVC picture is see-through. Its alpha is a second layer that the stream facts leave
/// out, so the first decoded frame tells.
pub fn hevc_has_alpha(config: &FfmpegPipeConfig, path: &Path) -> bool {
    Command::new(&config.ffprobe_path)
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(["-read_intervals", "%+#1", "-show_entries", "frame=pix_fmt"])
        .args(["-of", "csv=p=0"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).starts_with("yuva"))
}

/// Starts the comment of a file whose frames are sparse (a cut-out of a part of a long clip):
/// the frame rate it plays at follows.
pub const FRAME_RATE_TAG: &str = "kino-frame-rate=";

/// Probe media container and stream metadata with `ffprobe`.
pub fn probe_media(
    config: &FfmpegPipeConfig,
    path: impl AsRef<Path>,
) -> Result<MediaProbe, RenderError> {
    let path = path.as_ref();
    let output = Command::new(&config.ffprobe_path)
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            RenderError::Render(format!(
                "failed to run ffprobe at {}: {e}",
                config.ffprobe_path.display()
            ))
        })?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(RenderError::Render(format!(
            "ffprobe failed on {}: {}",
            path.display(),
            err.trim()
        )));
    }

    let json: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| RenderError::Render(format!("invalid ffprobe JSON: {e}")))?;

    let mut probe = MediaProbe::default();
    let mut own_rate = None;
    if let Some(fmt) = json.get("format") {
        probe.format_name = fmt
            .get("format_name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        probe.duration_secs = parse_json_f64(fmt.get("duration"));
        probe.size_bytes = parse_json_u64(fmt.get("size"));
        probe.bit_rate = parse_json_u64(fmt.get("bit_rate"));
        let tag = |key: &str| fmt["tags"][key].as_str().map(str::trim).unwrap_or_default();
        let camera = format!(
            "{} {}",
            tag("com.apple.quicktime.make"),
            tag("com.apple.quicktime.model")
        );
        let camera: String = camera.trim().chars().take(80).collect();
        probe.camera = (!camera.is_empty()).then_some(camera);
        own_rate = tag("comment")
            .strip_prefix(FRAME_RATE_TAG)
            .and_then(|rate| rate.parse::<f64>().ok())
            .filter(|rate| *rate > 0.0);
    }
    if probe.size_bytes.is_none() {
        probe.size_bytes = fs::metadata(path).ok().map(|m| m.len());
    }

    if let Some(streams) = json.get("streams").and_then(Value::as_array) {
        for stream in streams {
            match stream.get("codec_type").and_then(Value::as_str) {
                // A song's cover picture is not a video.
                Some("video")
                    if stream.pointer("/disposition/attached_pic") == Some(&Value::from(1)) => {}
                Some("video") if probe.video_codec.is_none() => {
                    probe.width = stream
                        .get("width")
                        .and_then(Value::as_u64)
                        .map(|v| v as u32);
                    probe.height = stream
                        .get("height")
                        .and_then(Value::as_u64)
                        .map(|v| v as u32);
                    probe.video_codec = stream
                        .get("codec_name")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    probe.pix_fmt = stream
                        .get("pix_fmt")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    probe.time_base = stream
                        .get("time_base")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    probe.color_space = stream
                        .get("color_space")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    probe.color_transfer = stream
                        .get("color_transfer")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    probe.color_primaries = stream
                        .get("color_primaries")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    probe.color_range = stream
                        .get("color_range")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    probe.frame_count = parse_json_u64(stream.get("nb_frames"));
                    // FFmpeg decodes a rotated phone clip upright: its sides swap.
                    let turned = stream
                        .get("side_data_list")
                        .and_then(Value::as_array)
                        .and_then(|list| {
                            list.iter().find_map(|d| parse_json_f64(d.get("rotation")))
                        })
                        .or_else(|| parse_json_f64(stream.pointer("/tags/rotate")))
                        .is_some_and(|degrees| (degrees.abs() % 180.0 - 90.0).abs() < 1.0);
                    if turned {
                        std::mem::swap(&mut probe.width, &mut probe.height);
                    }
                    probe.has_alpha = ["/tags/alpha_mode", "/tags/ALPHA_MODE"]
                        .iter()
                        .any(|key| stream.pointer(key).and_then(Value::as_str) == Some("1"))
                        || probe.pix_fmt.as_deref().is_some_and(|f| {
                            f.starts_with("yuva")
                                || f.contains("rgba")
                                || f.contains("argb")
                                || f.contains("bgra")
                                || f.contains("abgr")
                        });
                    probe.fps = own_rate
                        .or_else(|| {
                            stream
                                .get("avg_frame_rate")
                                .and_then(Value::as_str)
                                .and_then(parse_fraction)
                        })
                        .or_else(|| {
                            stream
                                .get("r_frame_rate")
                                .and_then(Value::as_str)
                                .and_then(parse_fraction)
                        });
                    if probe.duration_secs.is_none() {
                        probe.duration_secs = parse_json_f64(stream.get("duration"));
                    }
                }
                Some("audio") if !probe.has_audio => {
                    probe.has_audio = true;
                    probe.audio_codec = stream
                        .get("codec_name")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    probe.sample_rate = parse_json_u64(stream.get("sample_rate")).map(|v| v as u32);
                    probe.channels = stream
                        .get("channels")
                        .and_then(Value::as_u64)
                        .map(|v| v as u32);
                }
                _ => {}
            }
        }
    }

    Ok(probe)
}

fn parse_json_f64(v: Option<&Value>) -> Option<f64> {
    let v = v?;
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        .filter(|n| n.is_finite())
}

fn parse_json_u64(v: Option<&Value>) -> Option<u64> {
    let v = v?;
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
}

fn parse_fraction(s: &str) -> Option<f64> {
    if let Some((num, den)) = s.split_once('/') {
        let n: f64 = num.parse().ok()?;
        let d: f64 = den.parse().ok()?;
        if d > 0.0 && n > 0.0 {
            Some(n / d)
        } else {
            None
        }
    } else {
        let v: f64 = s.parse().ok()?;
        (v.is_finite() && v > 0.0).then_some(v)
    }
}

// ============================================================================
// Post-Export Output Audit
// ============================================================================

pub const AUDIT_THUMB_WIDTH: usize = 32;
pub const AUDIT_THUMB_HEIGHT: usize = 18;
pub const AUDIT_THUMB_BYTES: usize = AUDIT_THUMB_WIDTH * AUDIT_THUMB_HEIGHT * 3;

const AUDIT_COLOUR_FLAGS: &str = "neighbor+full_chroma_int";
const AUDIT_LOSSLESS_COLOUR_FLAGS: &str = "neighbor+full_chroma_int+full_chroma_inp+accurate_rnd";

/// Thresholds for rendered-output frame audit.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditLimits {
    pub mean_rgb: f64,
    pub pixel_channel: u8,
    pub bad_pixel_ratio: f64,
    pub temporal_rgb: f64,
    pub neighbour_ratio: f64,
    pub neighbour_margin: f64,
    pub shift_run_frames: usize,
}

pub const LOSSY_AUDIT_LIMITS: AuditLimits = AuditLimits {
    mean_rgb: 10.0,
    pixel_channel: 32,
    bad_pixel_ratio: 0.12,
    temporal_rgb: 10.0,
    neighbour_ratio: 0.75,
    neighbour_margin: 0.5,
    shift_run_frames: 8,
};

pub const LOSSLESS_AUDIT_LIMITS: AuditLimits = AuditLimits {
    mean_rgb: 0.5,
    pixel_channel: 2,
    bad_pixel_ratio: 0.0,
    temporal_rgb: 0.5,
    neighbour_ratio: 0.75,
    neighbour_margin: 0.5,
    shift_run_frames: 8,
};

/// Source pixel index sampled for thumbnail cell `index` of `count` across `size` pixels.
#[inline]
pub fn audit_source_position(index: usize, count: usize, size: usize) -> usize {
    let pos = (((index as f64) + 0.5) * (size as f64) / (count as f64)).floor() as usize;
    pos.min(size.saturating_sub(1))
}

/// Create a fixed-size 32x18 RGB reference thumbnail for one rendered RGBA frame.
pub fn frame_reference(
    pixels: &[u8],
    width: u32,
    height: u32,
    premultiplied: bool,
) -> Result<[u8; AUDIT_THUMB_BYTES], RenderError> {
    if width == 0 || height == 0 {
        return Err(RenderError::Render(
            "frame reference dimensions must be positive".to_string(),
        ));
    }
    let w = width as usize;
    let h = height as usize;
    let expected = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| RenderError::Render("frame reference size overflow".to_string()))?;
    if pixels.len() != expected {
        return Err(RenderError::Render(format!(
            "frame reference pixel count mismatch: expected {expected}, got {}",
            pixels.len()
        )));
    }
    let mut rgb = [0u8; AUDIT_THUMB_BYTES];
    for y in 0..AUDIT_THUMB_HEIGHT {
        let sy = audit_source_position(y, AUDIT_THUMB_HEIGHT, h);
        for x in 0..AUDIT_THUMB_WIDTH {
            let sx = audit_source_position(x, AUDIT_THUMB_WIDTH, w);
            let src = (sy * w + sx) * 4;
            let dst = (y * AUDIT_THUMB_WIDTH + x) * 3;
            let alpha = pixels[src + 3] as f64 / 255.0;
            for ch in 0..3 {
                let v = if premultiplied {
                    if alpha > 0.0 {
                        pixels[src + ch] as f64 / alpha
                    } else {
                        0.0
                    }
                } else {
                    pixels[src + ch] as f64
                };
                rgb[dst + ch] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(rgb)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditCheckStatus {
    Pass,
    Warn,
    Fail,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditCheckResult {
    pub status: AuditCheckStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StillSpan {
    pub from: f64,
    pub to: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrightnessJump {
    pub at: f64,
    pub until: f64,
    pub from: i32,
    pub to: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionFacts {
    pub luma: Vec<f64>,
    pub hue: Vec<Option<f64>>,
    pub diff: Vec<f64>,
    pub stills: Vec<StillSpan>,
    pub jumps: Vec<BrightnessJump>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShiftRun {
    pub direction: String,
    pub start: usize,
    pub end: usize,
    pub frames: usize,
    pub start_time: f64,
    pub end_time: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioAuditStats {
    pub has_integrated_lufs: bool,
    pub has_peak: bool,
    pub integrated_lufs: Option<f64>,
    pub true_peak_dbfs: Option<f64>,
    pub sample_peak_dbfs: Option<f64>,
    pub peak_dbfs: Option<f64>,
    pub silent: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputAuditReport {
    pub ok: bool,
    pub checks: BTreeMap<String, AuditCheckResult>,
    pub decoded_frame_count: usize,
    pub reference_frame_count: usize,
    pub mean_rgb_error: Option<f64>,
    pub mismatch_frames: Vec<usize>,
    pub unexpected_black_frames: Vec<usize>,
    pub frozen_frames: Vec<usize>,
    pub hold_flicker_frames: Vec<usize>,
    pub longest_shift_run: Option<ShiftRun>,
    pub motion: Option<MotionFacts>,
    pub audio: Option<AudioAuditStats>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AuditExpectation<'a> {
    pub format: PipeVideoFormat,
    pub fps: f64,
    pub references: &'a [[u8; AUDIT_THUMB_BYTES]],
    pub has_audio: Option<bool>,
    pub target_lufs: Option<f64>,
    pub planned_cuts: Option<&'a [f64]>,
}

fn frame_mean_diff(left: &[u8], right: &[u8], pixel_threshold: u8) -> (f64, f64, u8) {
    let mut sum = 0u64;
    let mut changed = 0usize;
    let mut max_ch = 0u8;
    for offset in (0..AUDIT_THUMB_BYTES).step_by(3) {
        let mut px_max = 0u8;
        for ch in 0..3 {
            let d = left[offset + ch].abs_diff(right[offset + ch]);
            sum += d as u64;
            if d > max_ch {
                max_ch = d;
            }
            if d > px_max {
                px_max = d;
            }
        }
        if px_max > pixel_threshold {
            changed += 1;
        }
    }
    (
        sum as f64 / AUDIT_THUMB_BYTES as f64,
        changed as f64 / (AUDIT_THUMB_BYTES / 3) as f64,
        max_ch,
    )
}

fn thumb_luma(bytes: &[u8]) -> f64 {
    let mut sum = 0.0;
    for offset in (0..AUDIT_THUMB_BYTES).step_by(3) {
        sum += 0.2126 * bytes[offset] as f64
            + 0.7152 * bytes[offset + 1] as f64
            + 0.0722 * bytes[offset + 2] as f64;
    }
    sum / (AUDIT_THUMB_BYTES / 3) as f64
}

fn thumb_hue(bytes: &[u8]) -> Option<f64> {
    let mut r = 0.0;
    let mut g = 0.0;
    let mut b = 0.0;
    for offset in (0..AUDIT_THUMB_BYTES).step_by(3) {
        r += bytes[offset] as f64;
        g += bytes[offset + 1] as f64;
        b += bytes[offset + 2] as f64;
    }
    let pixels = (AUDIT_THUMB_BYTES / 3) as f64;
    let (r, g, b) = (r / pixels / 255.0, g / pixels / 255.0, b / pixels / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if delta < 0.02 {
        return None;
    }
    let mut h = if (max - r).abs() < 1e-12 {
        ((g - b) / delta) % 6.0
    } else if (max - g).abs() < 1e-12 {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    } * 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    Some((h * 10.0).round() / 10.0)
}

fn round_places(v: f64, places: i32) -> f64 {
    let factor = 10f64.powi(places);
    (v * factor).round() / factor
}

fn frame_time_3(index: usize, fps: f64) -> f64 {
    round_places(index as f64 / fps, 3)
}

/// Compute brightness, inter-frame diff, stills, and brightness jumps from decoded 32x18 RGB thumbs.
pub fn motion_facts(
    thumbs: &[[u8; AUDIT_THUMB_BYTES]],
    fps: f64,
    planned: Option<&[f64]>,
) -> MotionFacts {
    const STILL_LEVELS: f64 = 0.3;
    const STILL_SECONDS: f64 = 0.5;
    const JUMP_LEVELS: f64 = 12.0;
    const JUMP_SECONDS: f64 = 0.2;
    const DARK_LEVELS: f64 = 16.0;
    const PLANNED_BEFORE: f64 = 0.6;
    const PLANNED_AFTER: f64 = 0.3;
    const PIXEL_LEVELS: f64 = 8.0;
    const ONE_WAY_SHARE: f64 = 0.1;
    const MOTION_LIST: usize = 6;

    let frames = thumbs.len();
    let levels: Vec<f64> = thumbs.iter().map(|t| thumb_luma(t)).collect();
    let diff: Vec<f64> = (0..frames)
        .map(|i| {
            if i == 0 {
                0.0
            } else {
                frame_mean_diff(&thumbs[i - 1], &thumbs[i], 0).0
            }
        })
        .collect();

    let one_way = |first: usize, last: usize| -> bool {
        let a = &thumbs[first];
        let b = &thumbs[last];
        let (mut up, mut down) = (0usize, 0usize);
        for offset in (0..AUDIT_THUMB_BYTES).step_by(3) {
            let change = 0.2126 * (b[offset] as f64 - a[offset] as f64)
                + 0.7152 * (b[offset + 1] as f64 - a[offset + 1] as f64)
                + 0.0722 * (b[offset + 2] as f64 - a[offset + 2] as f64);
            if change > PIXEL_LEVELS {
                up += 1;
            } else if change < -PIXEL_LEVELS {
                down += 1;
            }
        }
        (up.min(down) as f64) <= ONE_WAY_SHARE * ((up + down) as f64)
    };

    let mut stills = Vec::new();
    let mut start: Option<usize> = None;
    for (i, &d) in diff.iter().enumerate().skip(1) {
        if d < STILL_LEVELS {
            if start.is_none() {
                start = Some(i - 1);
            }
            continue;
        }
        if let Some(s) = start
            && ((i - 1 - s) as f64 / fps) >= STILL_SECONDS
        {
            stills.push(StillSpan {
                from: frame_time_3(s, fps),
                to: frame_time_3(i - 1, fps),
            });
        }
        start = None;
    }
    if let Some(s) = start
        && ((frames.saturating_sub(1) - s) as f64 / fps) >= STILL_SECONDS
    {
        stills.push(StillSpan {
            from: frame_time_3(s, fps),
            to: frame_time_3(frames.saturating_sub(1), fps),
        });
    }

    let mut jumps = Vec::new();
    let span = (JUMP_SECONDS * fps).round().max(1.0) as usize;
    let mut idx = 1usize;
    while idx < frames && jumps.len() < MOTION_LIST {
        let mut jumped = false;
        for back in 1..=span {
            if idx < back {
                break;
            }
            let first = idx - back;
            if (levels[idx] - levels[first]).abs() <= JUMP_LEVELS {
                continue;
            }
            let on_planned = if let Some(cuts) = planned {
                cuts.iter().any(|&t| {
                    frame_time_3(idx, fps) >= t - PLANNED_BEFORE
                        && frame_time_3(first, fps) <= t + PLANNED_AFTER
                })
            } else {
                levels[idx].min(levels[first]) < DARK_LEVELS
            };
            if on_planned || !one_way(first, idx) {
                break;
            }
            jumps.push(BrightnessJump {
                at: frame_time_3(first, fps),
                until: frame_time_3(idx, fps),
                from: levels[first].round() as i32,
                to: levels[idx].round() as i32,
            });
            idx = idx.saturating_add(span);
            jumped = true;
            break;
        }
        if !jumped {
            idx += 1;
        }
    }

    MotionFacts {
        luma: levels.into_iter().map(|v| round_places(v, 1)).collect(),
        hue: thumbs.iter().map(|t| thumb_hue(t)).collect(),
        diff: diff.into_iter().map(|v| round_places(v, 2)).collect(),
        stills: stills.into_iter().take(MOTION_LIST).collect(),
        jumps,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NeighbourKind {
    Previous,
    Next,
    Hold,
    Own,
}

fn frame_neighbour(
    decoded: &[u8; AUDIT_THUMB_BYTES],
    references: &[[u8; AUDIT_THUMB_BYTES]],
    index: usize,
    own_error: f64,
    limits: AuditLimits,
) -> NeighbourKind {
    let prev = if index > 0 {
        frame_mean_diff(decoded, &references[index - 1], 0).0
    } else {
        f64::INFINITY
    };
    let next = if index + 1 < references.len() {
        frame_mean_diff(decoded, &references[index + 1], 0).0
    } else {
        f64::INFINITY
    };
    let closest = prev.min(next);
    if closest + limits.neighbour_margin < own_error && closest < own_error * limits.neighbour_ratio
    {
        if next <= prev {
            NeighbourKind::Next
        } else {
            NeighbourKind::Previous
        }
    } else if (closest - own_error).abs() < 1e-12 {
        NeighbourKind::Hold
    } else {
        NeighbourKind::Own
    }
}

fn longest_shift_run(kinds: &[NeighbourKind], fps: f64) -> Option<ShiftRun> {
    let mut longest: Option<(NeighbourKind, usize, usize, usize)> = None;
    let mut current: Option<(NeighbourKind, usize, usize, usize)> = None;
    for (i, &k) in kinds.iter().enumerate() {
        match k {
            NeighbourKind::Hold => continue,
            NeighbourKind::Own => {
                current = None;
            }
            NeighbourKind::Previous | NeighbourKind::Next => {
                let next_cur = match current {
                    Some((dir, start, _, count)) if dir == k => (dir, start, i, count + 1),
                    _ => (k, i, i, 1),
                };
                if longest.is_none_or(|(_, _, _, best)| next_cur.3 > best) {
                    longest = Some(next_cur);
                }
                current = Some(next_cur);
            }
        }
    }
    longest.map(|(dir, start, end, frames)| ShiftRun {
        direction: if dir == NeighbourKind::Next {
            "next".to_string()
        } else {
            "previous".to_string()
        },
        start,
        end,
        frames,
        start_time: frame_time_3(start, fps),
        end_time: frame_time_3(end, fps),
    })
}

/// Compare decoded 32x18 RGB thumbnails directly against renderer references.
pub fn compare_video_frames(
    decoded: &[[u8; AUDIT_THUMB_BYTES]],
    trailing_bytes: usize,
    references: &[[u8; AUDIT_THUMB_BYTES]],
    fps: f64,
    format: PipeVideoFormat,
) -> OutputAuditReport {
    let lossless = format == PipeVideoFormat::Apng;
    let limits = if lossless {
        LOSSLESS_AUDIT_LIMITS
    } else {
        LOSSY_AUDIT_LIMITS
    };
    let compared = decoded.len().min(references.len());
    let mut mismatch_frames = Vec::new();
    let mut black_frames = Vec::new();
    let mut frozen_frames = Vec::new();
    let mut flicker_frames = Vec::new();
    let mut neighbour_kinds = Vec::with_capacity(compared);
    let mut mean_sum = 0.0;

    for i in 0..compared {
        let (mean, changed_ratio, _max) =
            frame_mean_diff(&decoded[i], &references[i], limits.pixel_channel);
        mean_sum += mean;
        if mean > limits.mean_rgb || changed_ratio > limits.bad_pixel_ratio {
            mismatch_frames.push(i);
        }
        neighbour_kinds.push(frame_neighbour(&decoded[i], references, i, mean, limits));
        if thumb_luma(&references[i]) > 16.0 && thumb_luma(&decoded[i]) < 2.5 {
            black_frames.push(i);
        }
        if i > 0 {
            let exp_change = frame_mean_diff(&references[i - 1], &references[i], 0).0;
            let act_change = frame_mean_diff(&decoded[i - 1], &decoded[i], 0).0;
            if exp_change > (limits.mean_rgb * 1.5).max(8.0)
                && act_change <= if lossless { 0.5 } else { 2.5 }
            {
                frozen_frames.push(i);
            }
            if exp_change <= if lossless { 0.0 } else { 0.5 } && act_change > limits.temporal_rgb {
                flicker_frames.push(i);
            }
        }
    }

    let count_ok = decoded.len() == references.len() && trailing_bytes == 0;
    let shift_run = longest_shift_run(&neighbour_kinds, fps);
    let shifted = shift_run
        .as_ref()
        .is_some_and(|r| r.frames >= limits.shift_run_frames);
    let renderer_ok = mismatch_frames.is_empty() && !shifted;

    let mut checks = BTreeMap::new();
    checks.insert(
        "decodedFrameCount".to_string(),
        AuditCheckResult {
            status: if count_ok {
                AuditCheckStatus::Pass
            } else {
                AuditCheckStatus::Fail
            },
            detail: (!count_ok).then(|| {
                format!(
                    "expected {} frames, decoded {} (trailing bytes: {trailing_bytes})",
                    references.len(),
                    decoded.len()
                )
            }),
        },
    );
    checks.insert(
        "rendererMatch".to_string(),
        AuditCheckResult {
            status: if renderer_ok {
                AuditCheckStatus::Pass
            } else {
                AuditCheckStatus::Fail
            },
            detail: (!renderer_ok).then(|| {
                format!(
                    "{} mismatched frame(s){}",
                    mismatch_frames.len(),
                    if shifted {
                        ", shifted frame sequence detected"
                    } else {
                        ""
                    }
                )
            }),
        },
    );
    checks.insert(
        "unexpectedBlackFrames".to_string(),
        AuditCheckResult {
            status: if black_frames.is_empty() {
                AuditCheckStatus::Pass
            } else {
                AuditCheckStatus::Fail
            },
            detail: (!black_frames.is_empty())
                .then(|| format!("{} unexpected black frame(s)", black_frames.len())),
        },
    );
    checks.insert(
        "frozenFrames".to_string(),
        AuditCheckResult {
            status: if frozen_frames.is_empty() {
                AuditCheckStatus::Pass
            } else {
                AuditCheckStatus::Fail
            },
            detail: (!frozen_frames.is_empty())
                .then(|| format!("{} frozen frame(s)", frozen_frames.len())),
        },
    );
    checks.insert(
        "holdFlicker".to_string(),
        AuditCheckResult {
            status: if flicker_frames.is_empty() {
                AuditCheckStatus::Pass
            } else {
                AuditCheckStatus::Fail
            },
            detail: (!flicker_frames.is_empty())
                .then(|| format!("{} flickering hold frame(s)", flicker_frames.len())),
        },
    );

    let ok = checks.values().all(|c| c.status != AuditCheckStatus::Fail);
    let mean_rgb_error = (compared > 0).then(|| round_places(mean_sum / compared as f64, 3));
    let motion = (!decoded.is_empty()).then(|| motion_facts(decoded, fps, None));

    OutputAuditReport {
        ok,
        checks,
        decoded_frame_count: decoded.len(),
        reference_frame_count: references.len(),
        mean_rgb_error,
        mismatch_frames: mismatch_frames.into_iter().take(20).collect(),
        unexpected_black_frames: black_frames.into_iter().take(20).collect(),
        frozen_frames: frozen_frames.into_iter().take(20).collect(),
        hold_flicker_frames: flicker_frames.into_iter().take(20).collect(),
        longest_shift_run: shift_run,
        motion,
        audio: None,
        warnings: Vec::new(),
    }
}

fn strip_filter_graph(colour_flags: &str) -> String {
    let mut graph =
        format!("[0:v:0]scale=flags={colour_flags},format=rgb24,split={AUDIT_THUMB_HEIGHT}");
    for y in 0..AUDIT_THUMB_HEIGHT {
        graph.push_str(&format!("[row{y}]"));
    }
    graph.push(';');
    for y in 0..AUDIT_THUMB_HEIGHT {
        graph.push_str(&format!(
            "[row{y}]crop=w=iw:h=1:x=0:y=floor({}*ih/{AUDIT_THUMB_HEIGHT})[kept{y}];",
            y as f64 + 0.5
        ));
    }
    for y in 0..AUDIT_THUMB_HEIGHT {
        graph.push_str(&format!("[kept{y}]"));
    }
    graph.push_str(&format!("vstack=inputs={AUDIT_THUMB_HEIGHT}[strip]"));
    graph
}

/// Parse PPM P6 thumbnail strips emitted by `ffmpeg` `strip_filter_graph` into 32x18 RGB frames.
fn decode_ppm_strips(
    mut reader: impl Read,
    max_frames: usize,
) -> Result<(Vec<[u8; AUDIT_THUMB_BYTES]>, usize), RenderError> {
    let mut all = Vec::new();
    reader.read_to_end(&mut all)?;
    let mut pos = 0usize;
    let mut thumbs = Vec::new();

    while pos < all.len() {
        // Read 3 newline-terminated header lines: "P6\n<w> <h>\n255\n"
        let header_start = pos;
        let mut lines = 0usize;
        while pos < all.len() && lines < 3 {
            if all[pos] == b'\n' {
                lines += 1;
            }
            pos += 1;
            if pos - header_start > 32 {
                return Err(RenderError::Render(
                    "invalid PPM strip header from ffmpeg".to_string(),
                ));
            }
        }
        if lines < 3 {
            return Ok((thumbs, all.len() - header_start));
        }
        let header = std::str::from_utf8(&all[header_start..pos])
            .map_err(|e| RenderError::Render(format!("non-UTF8 PPM header: {e}")))?;
        let mut parts = header.lines();
        let magic = parts.next().unwrap_or("");
        let dims = parts.next().unwrap_or("");
        let maxval = parts.next().unwrap_or("");
        if magic != "P6" || maxval != "255" {
            return Err(RenderError::Render(format!(
                "unexpected PPM header: {header:?}"
            )));
        }
        let mut dim_parts = dims.split_whitespace();
        let w: usize = dim_parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| RenderError::Render("missing PPM strip width".to_string()))?;
        let h: usize = dim_parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| RenderError::Render("missing PPM strip height".to_string()))?;
        if h != AUDIT_THUMB_HEIGHT {
            return Err(RenderError::Render(format!(
                "expected strip height {AUDIT_THUMB_HEIGHT}, got {h}"
            )));
        }
        let strip_len = w * AUDIT_THUMB_HEIGHT * 3;
        if pos + strip_len > all.len() {
            return Ok((thumbs, all.len() - header_start));
        }
        if thumbs.len() >= max_frames {
            break;
        }
        let strip = &all[pos..pos + strip_len];
        pos += strip_len;

        let mut thumb = [0u8; AUDIT_THUMB_BYTES];
        for x in 0..AUDIT_THUMB_WIDTH {
            let sx = audit_source_position(x, AUDIT_THUMB_WIDTH, w);
            for y in 0..AUDIT_THUMB_HEIGHT {
                let src = (y * w + sx) * 3;
                let dst = (y * AUDIT_THUMB_WIDTH + x) * 3;
                thumb[dst..dst + 3].copy_from_slice(&strip[src..src + 3]);
            }
        }
        thumbs.push(thumb);
    }

    Ok((thumbs, 0))
}

/// Parse FFmpeg `ebur128` + `astats` stderr output for integrated LUFS and peak dBFS.
pub fn parse_audio_audit_log(log: &str) -> AudioAuditStats {
    let mut integrated: Option<f64> = None;
    let mut true_peak: Option<f64> = None;
    let mut sample_peak: Option<f64> = None;

    for line in log.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("I:")
            && let Some(val_str) = rest.trim().strip_suffix("LUFS")
            && let Some(v) = parse_db_token(val_str.trim())
        {
            integrated = Some(v);
        } else if let Some(rest) = trimmed.strip_prefix("Peak:")
            && let Some(val_str) = rest.trim().strip_suffix("dBFS")
            && let Some(v) = parse_db_token(val_str.trim())
        {
            true_peak = Some(v);
        } else if let Some(idx) = trimmed.find("Peak level dB:") {
            let rest = trimmed[idx + "Peak level dB:".len()..].trim();
            if let Some(tok) = rest.split_whitespace().next()
                && let Some(v) = parse_db_token(tok)
            {
                sample_peak = Some(v);
            }
        }
    }

    let peak = true_peak.or(sample_peak);
    let silent = peak == Some(f64::NEG_INFINITY) && integrated == Some(f64::NEG_INFINITY);

    AudioAuditStats {
        has_integrated_lufs: integrated.is_some(),
        has_peak: peak.is_some(),
        integrated_lufs: integrated
            .filter(|v| v.is_finite())
            .map(|v| round_places(v, 2)),
        true_peak_dbfs: true_peak
            .filter(|v| v.is_finite())
            .map(|v| round_places(v, 2)),
        sample_peak_dbfs: sample_peak
            .filter(|v| v.is_finite())
            .map(|v| round_places(v, 2)),
        peak_dbfs: peak.filter(|v| v.is_finite()).map(|v| round_places(v, 2)),
        silent,
    }
}

fn parse_db_token(token: &str) -> Option<f64> {
    match token.to_ascii_lowercase().as_str() {
        "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
        "inf" | "+inf" | "infinity" => Some(f64::INFINITY),
        other => other.parse::<f64>().ok().filter(|v| v.is_finite()),
    }
}

/// Run the full post-export FFmpeg decoded-frame + optional audio audit.
pub fn inspect_rendered_output(
    config: &FfmpegPipeConfig,
    file_path: impl AsRef<Path>,
    expected: &AuditExpectation<'_>,
) -> Result<OutputAuditReport, RenderError> {
    let file_path = file_path.as_ref();
    let meta = fs::metadata(file_path)?;
    if !meta.is_file() || meta.len() == 0 {
        let mut checks = BTreeMap::new();
        checks.insert(
            "nonEmpty".to_string(),
            AuditCheckResult {
                status: AuditCheckStatus::Fail,
                detail: Some("rendered file is empty or missing".to_string()),
            },
        );
        return Ok(OutputAuditReport {
            ok: false,
            checks,
            decoded_frame_count: 0,
            reference_frame_count: expected.references.len(),
            mean_rgb_error: None,
            mismatch_frames: Vec::new(),
            unexpected_black_frames: Vec::new(),
            frozen_frames: Vec::new(),
            hold_flicker_frames: Vec::new(),
            longest_shift_run: None,
            motion: None,
            audio: None,
            warnings: vec!["rendered file is empty".to_string()],
        });
    }

    let colour_flags = if expected.format == PipeVideoFormat::Apng {
        AUDIT_LOSSLESS_COLOUR_FLAGS
    } else {
        AUDIT_COLOUR_FLAGS
    };
    let output_limit = expected.references.len() + 1;
    let output = Command::new(&config.ffmpeg_path)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-i"])
        .arg(file_path)
        .args([
            "-filter_complex",
            &strip_filter_graph(colour_flags),
            "-map",
            "[strip]",
            "-fps_mode",
            "passthrough",
            "-frames:v",
            &output_limit.to_string(),
            "-pix_fmt",
            "rgb24",
            "-c:v",
            "ppm",
            "-f",
            "image2pipe",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| RenderError::Render(format!("failed to run ffmpeg audit: {e}")))?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(RenderError::Render(format!(
            "ffmpeg output audit failed: {}",
            ffmpeg_reason(&err, None)
        )));
    }

    let (thumbs, trailing) = decode_ppm_strips(output.stdout.as_slice(), output_limit)?;
    let mut report = compare_video_frames(
        &thumbs,
        trailing,
        expected.references,
        expected.fps,
        expected.format,
    );
    report.checks.insert(
        "nonEmpty".to_string(),
        AuditCheckResult {
            status: AuditCheckStatus::Pass,
            detail: None,
        },
    );
    if !thumbs.is_empty() {
        report.motion = Some(motion_facts(&thumbs, expected.fps, expected.planned_cuts));
    }

    if expected.has_audio == Some(true) && expected.format != PipeVideoFormat::Apng {
        let audio_out = Command::new(&config.ffmpeg_path)
            .args(["-hide_banner", "-nostdin", "-loglevel", "info", "-i"])
            .arg(file_path)
            .args([
                "-map",
                "0:a:0",
                "-vn",
                "-sn",
                "-dn",
                "-af",
                "astats=metadata=0:reset=0,ebur128=peak=true:framelog=quiet",
                "-f",
                "null",
                "-",
            ])
            .stdin(Stdio::null())
            .output();
        if let Ok(aout) = audio_out
            && aout.status.success()
        {
            let log = String::from_utf8_lossy(&aout.stderr);
            let stats = parse_audio_audit_log(&log);
            let at_full_scale = stats.peak_dbfs.is_some_and(|p| p >= 0.0);
            report.checks.insert(
                "audioLoudness".to_string(),
                AuditCheckResult {
                    status: if stats.has_integrated_lufs {
                        AuditCheckStatus::Pass
                    } else {
                        AuditCheckStatus::Fail
                    },
                    detail: None,
                },
            );
            report.checks.insert(
                "audioClipping".to_string(),
                AuditCheckResult {
                    status: if !stats.has_peak {
                        AuditCheckStatus::Fail
                    } else if at_full_scale {
                        AuditCheckStatus::Warn
                    } else {
                        AuditCheckStatus::Pass
                    },
                    detail: at_full_scale
                        .then(|| "measured peak reaches full scale (0 dBFS)".to_string()),
                },
            );
            if let (Some(target), Some(actual)) = (expected.target_lufs, stats.integrated_lufs)
                && (actual - target).abs() > 0.5
            {
                report.warnings.push(format!(
                    "Integrated loudness {actual} LUFS is more than 0.5 LU from the {target} LUFS target."
                ));
            }
            report.audio = Some(stats);
        }
    }

    report.ok = report
        .checks
        .values()
        .all(|c| c.status != AuditCheckStatus::Fail);
    Ok(report)
}

/// Inspect motion facts of a draft MP4/WebM/MOV without frame references (`inspectMotion`).
pub fn inspect_motion(
    config: &FfmpegPipeConfig,
    file_path: impl AsRef<Path>,
    format: PipeVideoFormat,
    fps: f64,
    frame_count: usize,
    planned: Option<&[f64]>,
) -> Option<MotionFacts> {
    if format == PipeVideoFormat::Apng || !fps.is_finite() || fps <= 0.0 || frame_count == 0 {
        return None;
    }
    let limit = frame_count + 1;
    let out = Command::new(&config.ffmpeg_path)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-i"])
        .arg(file_path.as_ref())
        .args([
            "-filter_complex",
            &strip_filter_graph(AUDIT_COLOUR_FLAGS),
            "-map",
            "[strip]",
            "-fps_mode",
            "passthrough",
            "-frames:v",
            &limit.to_string(),
            "-pix_fmt",
            "rgb24",
            "-c:v",
            "ppm",
            "-f",
            "image2pipe",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let (thumbs, _) = decode_ppm_strips(out.stdout.as_slice(), limit).ok()?;
    (!thumbs.is_empty()).then(|| motion_facts(&thumbs, fps, planned))
}

// ============================================================================
// 2s Draft MP4 Segment Cache
// ============================================================================

pub const EXPORT_SEGMENT_SECONDS: f64 = 2.0;

/// One planned 2-second segment of an MP4 export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSegmentPlanItem {
    pub index: usize,
    pub first: usize,
    pub count: usize,
}

/// Whether segmented 2s MP4 caching applies.
pub fn segments_apply(
    format: PipeVideoFormat,
    is_final: bool,
    transparent: bool,
    has_frame_range: bool,
    is_still: bool,
    reverse_or_pingpong: bool,
) -> bool {
    format == PipeVideoFormat::Mp4
        && !is_still
        && !has_frame_range
        && !is_final
        && !transparent
        && !reverse_or_pingpong
}

/// Split `frame_count` frames at `fps` into 2-second segments on the frame grid.
pub fn export_segment_plan(frame_count: usize, fps: f64) -> Vec<ExportSegmentPlanItem> {
    let per = ((EXPORT_SEGMENT_SECONDS * fps).round() as usize).max(1);
    let mut plan = Vec::new();
    let mut first = 0usize;
    let mut index = 0usize;
    while first < frame_count {
        let count = per.min(frame_count - first);
        plan.push(ExportSegmentPlanItem {
            index,
            first,
            count,
        });
        first += per;
        index += 1;
    }
    plan
}

/// Slot status for a planned segment before rendering.
#[derive(Debug, Clone)]
pub struct SegmentSlot {
    pub item: ExportSegmentPlanItem,
    pub key: String,
    pub path: PathBuf,
    pub reused: bool,
}

/// Group consecutive non-reused segments into contiguous render runs (`missingRuns`).
pub fn missing_runs(pieces: &[SegmentSlot]) -> Vec<Vec<usize>> {
    let mut runs: Vec<Vec<usize>> = Vec::new();
    for (idx, piece) in pieces.iter().enumerate() {
        if piece.reused {
            if runs.last().is_some_and(|r| !r.is_empty()) {
                runs.push(Vec::new());
            }
            continue;
        }
        if runs.is_empty() {
            runs.push(Vec::new());
        }
        if let Some(last) = runs.last_mut() {
            last.push(idx);
        }
    }
    runs.retain(|r| !r.is_empty());
    runs
}

/// Build an FFmpeg `ffconcat version 1.0` playlist for absolute segment paths.
pub fn concat_list(paths: &[PathBuf]) -> String {
    let mut out = String::from("ffconcat version 1.0\n");
    for p in paths {
        let escaped = p.to_string_lossy().replace('\'', "'\\''");
        out.push_str(&format!("file '{escaped}'\n"));
    }
    out
}

/// Disk-backed bounded cache of 2-second silent MP4 draft segments.
#[derive(Debug, Clone)]
pub struct SegmentCache {
    dir: PathBuf,
    max_bytes: u64,
}

impl SegmentCache {
    pub fn new(dir: impl Into<PathBuf>, max_bytes: u64) -> Self {
        Self {
            dir: dir.into(),
            max_bytes: max_bytes.max(1024 * 1024),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn segment_path(&self, key: &str) -> PathBuf {
        let safe: String = key
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(64)
            .collect();
        self.dir.join(format!("seg-{safe}.mp4"))
    }

    /// Look up a cached segment by key. Returns `Some(path)` if the file exists and is non-empty.
    pub fn get(&self, key: &str) -> Option<PathBuf> {
        let path = self.segment_path(key);
        let meta = fs::metadata(&path).ok()?;
        if meta.is_file() && meta.len() > 0 {
            Some(path)
        } else {
            None
        }
    }

    /// Atomically commit a newly encoded temporary segment into the cache and trim oldest files.
    pub fn put_file(&self, key: &str, temp_file: &Path) -> Result<PathBuf, RenderError> {
        fs::create_dir_all(&self.dir)?;
        let target = self.segment_path(key);
        fs::rename(temp_file, &target)?;
        let _ = self.trim();
        Ok(target)
    }

    /// Evict oldest `.mp4` segment files until total cache size is within `max_bytes`.
    pub fn trim(&self) -> Result<u64, RenderError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(RenderError::Io(e)),
        };
        let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        let mut total = 0u64;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("mp4") {
                continue;
            }
            if let Ok(meta) = entry.metadata()
                && meta.is_file()
            {
                let len = meta.len();
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                total += len;
                files.push((path, len, mtime));
            }
        }
        if total <= self.max_bytes {
            return Ok(total);
        }
        files.sort_by_key(|(_, _, mtime)| *mtime);
        for (path, len, _) in files {
            if total <= self.max_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
            }
        }
        Ok(total)
    }
}

/// Stream-copy join cached MP4 segments into `output_path` with zero re-encoding.
pub fn concat_segments(
    config: &FfmpegPipeConfig,
    segment_paths: &[PathBuf],
    audio: Option<&AudioMuxInput>,
    output_path: impl AsRef<Path>,
) -> Result<u64, RenderError> {
    if segment_paths.is_empty() {
        return Err(RenderError::Render(
            "cannot concat empty segment list".to_string(),
        ));
    }
    let output_path = output_path.as_ref();
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let list_path = output_path.with_extension("ffconcat.tmp");
    let playlist = concat_list(segment_paths);
    fs::write(&list_path, playlist)?;

    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-nostdin".to_string(),
        "-y".to_string(),
        "-f".to_string(),
        "concat".to_string(),
        "-safe".to_string(),
        "0".to_string(),
        "-i".to_string(),
        list_path.to_string_lossy().into_owned(),
    ];
    if let Some(audio_in) = audio {
        args.extend(audio_in.input_args());
        args.extend([
            "-map".to_string(),
            "0:v:0".to_string(),
            "-map".to_string(),
            "1:a:0".to_string(),
            "-c:v".to_string(),
            "copy".to_string(),
            "-c:a".to_string(),
            "aac".to_string(),
            "-ar".to_string(),
            "48000".to_string(),
            "-ac".to_string(),
            "2".to_string(),
            "-b:a".to_string(),
            format!("{}k", audio_in.bitrate_kbps.max(64)),
            "-shortest".to_string(),
        ]);
    } else {
        args.extend(["-c:v".to_string(), "copy".to_string(), "-an".to_string()]);
    }
    args.extend([
        "-movflags".to_string(),
        "+faststart".to_string(),
        "-f".to_string(),
        "mp4".to_string(),
        output_path.to_string_lossy().into_owned(),
    ]);

    let out = Command::new(&config.ffmpeg_path)
        .args(&args)
        .stdin(Stdio::null())
        .output();
    let _ = fs::remove_file(&list_path);

    let out = out.map_err(|e| RenderError::Render(format!("ffmpeg concat failed: {e}")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(RenderError::Render(format!(
            "ffmpeg concat failed: {}",
            ffmpeg_reason(&err, None)
        )));
    }
    Ok(fs::metadata(output_path).map(|m| m.len()).unwrap_or(0))
}

// ============================================================================
// Learned Render ETA
// ============================================================================

pub const DEFAULT_DRAFT_RATE: f64 = 1.2;
pub const DEFAULT_FINAL_RATE: f64 = 4.0;
const ESTIMATE_RECENT: usize = 5;
const ESTIMATE_LEAST_SECONDS: f64 = 1.0;
const ESTIMATE_LEAST_DRAWING_SECONDS: f64 = 2.0;
const ESTIMATE_LEAST_FRAMES: usize = 2;

/// Recorded telemetry from a finished render job used to learn per-machine render speed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishedJobSample {
    pub project_id: String,
    pub quality: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub drawn_seconds: f64,
    pub started_at_ms: u64,
    pub finished_at_ms: u64,
    pub gpu_effects: bool,
    pub done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EstimateSource {
    Project,
    Drawing,
    Quality,
    Default,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderEstimate {
    pub seconds: u64,
    pub measured: bool,
    pub from: EstimateSource,
}

fn megapixels(width: u32, height: u32) -> Option<f64> {
    if width > 0 && height > 0 {
        Some((width as f64 * height as f64) / 1e6)
    } else {
        None
    }
}

/// Wall seconds per frame per megapixel of a finished job, or `None` if unmeasurable.
pub fn job_rate(job: &FinishedJobSample) -> Option<f64> {
    if !job.done || job.finished_at_ms <= job.started_at_ms {
        return None;
    }
    if !job.drawn_seconds.is_finite() || job.drawn_seconds < ESTIMATE_LEAST_SECONDS {
        return None;
    }
    let mp = megapixels(job.width, job.height)?;
    let elapsed = (job.finished_at_ms - job.started_at_ms) as f64 / 1000.0;
    let fps = if job.fps > 0.0 { job.fps } else { 30.0 };
    let denom = job.drawn_seconds * fps * mp;
    (elapsed > 0.0 && denom > 0.0).then_some(elapsed / denom)
}

/// Estimate total render seconds from recent measured jobs on this machine (`renderEstimate`).
#[allow(clippy::too_many_arguments)]
pub fn render_estimate(
    jobs: &[FinishedJobSample],
    project_id: &str,
    quality: &str,
    seconds: f64,
    fps: f64,
    width: u32,
    height: u32,
    gpu_effects: bool,
) -> RenderEstimate {
    let done: Vec<(&FinishedJobSample, f64)> = jobs
        .iter()
        .filter_map(|j| job_rate(j).map(|r| (j, r)))
        .collect();

    let mp = megapixels(width, height);
    let chosen: Option<(EstimateSource, Vec<f64>)> = mp.and_then(|_| {
        let project_pool: Vec<f64> = done
            .iter()
            .filter(|(j, _)| j.project_id == project_id && j.gpu_effects == gpu_effects)
            .map(|(_, r)| *r)
            .collect();
        if !project_pool.is_empty() {
            return Some((EstimateSource::Project, project_pool));
        }
        let drawing_pool: Vec<f64> = done
            .iter()
            .filter(|(j, _)| j.quality == quality && j.gpu_effects == gpu_effects)
            .map(|(_, r)| *r)
            .collect();
        if !drawing_pool.is_empty() {
            return Some((EstimateSource::Drawing, drawing_pool));
        }
        let quality_pool: Vec<f64> = done
            .iter()
            .filter(|(j, _)| j.quality == quality)
            .map(|(_, r)| *r)
            .collect();
        if !quality_pool.is_empty() {
            return Some((EstimateSource::Quality, quality_pool));
        }
        None
    });

    if let (Some(size), Some((from, pool))) = (mp, chosen) {
        let start = pool.len().saturating_sub(ESTIMATE_RECENT);
        let mut recent: Vec<f64> = pool[start..].to_vec();
        recent.sort_by(|a, b| a.total_cmp(b));
        let median = recent[recent.len() / 2];
        let est = (median * seconds * fps.max(1.0) * size).round().max(1.0) as u64;
        RenderEstimate {
            seconds: est,
            measured: true,
            from,
        }
    } else {
        let default_rate = if quality == "draft" {
            DEFAULT_DRAFT_RATE
        } else {
            DEFAULT_FINAL_RATE
        };
        RenderEstimate {
            seconds: (seconds * default_rate).round().max(1.0) as u64,
            measured: false,
            from: EstimateSource::Default,
        }
    }
}

/// Remaining seconds for an active render from its observed frame rate (`secondsLeft`).
pub fn seconds_left(
    elapsed: Duration,
    from_frame: usize,
    completed: usize,
    total: usize,
) -> Option<u64> {
    if total == 0 {
        return None;
    }
    if completed >= total {
        return Some(0);
    }
    let elapsed_secs = elapsed.as_secs_f64();
    let drawn = completed.saturating_sub(from_frame);
    if elapsed_secs < ESTIMATE_LEAST_DRAWING_SECONDS || drawn < ESTIMATE_LEAST_FRAMES {
        return None;
    }
    let rem = ((total - completed) as f64 * elapsed_secs / drawn as f64)
        .round()
        .max(1.0) as u64;
    Some(rem)
}

/// Human-friendly duration wording (`estimateWords`): `"about 40s"`, `"about 2 min"`, `"about 1 h 5 min"`.
pub fn estimate_words(seconds: u64) -> String {
    if seconds < 90 {
        format!("about {seconds}s")
    } else {
        let minutes = ((seconds as f64) / 60.0).round() as u64;
        if minutes < 60 {
            format!("about {minutes} min")
        } else {
            format!("about {} h {} min", minutes / 60, minutes % 60)
        }
    }
}

// ============================================================================
// Sidecar Writers: `.credits.json`, `.srt`, `.vtt`
// ============================================================================

pub const MAX_RENDER_CREDITS: usize = 60;
const THIRD_PARTY_KINDS: [&str; 6] = ["song", "studio", "fan", "ccby", "sfx", "other"];

/// Single third-party credit entry stored in `<render>.credits.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderCredit {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub title: String,
    #[serde(default)]
    pub creator: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub license_url: String,
    #[serde(default)]
    pub page: String,
    #[serde(default)]
    pub seconds: f64,
    #[serde(default)]
    pub audio: bool,
}

/// Full `.credits.json` sidecar schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderCreditsDocument {
    pub kino: String,
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render: Option<String>,
    /// The rendered file's size in bytes: an import reads the credits only for that very file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    pub credits: Vec<RenderCredit>,
}

fn clip_credit_text(text: &str, max_chars: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cleaned.trim().chars().take(max_chars).collect()
}

/// Sanitize and bound credits to at most 60 valid third-party entries (`cleanRenderCredits`).
pub fn clean_render_credits(credits: &[RenderCredit]) -> Vec<RenderCredit> {
    let mut out = Vec::new();
    for entry in credits {
        if !THIRD_PARTY_KINDS.contains(&entry.kind.as_str()) {
            continue;
        }
        let title = clip_credit_text(&entry.title, 200);
        if title.is_empty() {
            continue;
        }
        out.push(RenderCredit {
            kind: entry.kind.clone(),
            detail: entry
                .detail
                .as_deref()
                .map(|d| clip_credit_text(d, 80))
                .filter(|d| !d.is_empty()),
            title,
            creator: clip_credit_text(&entry.creator, 300),
            license: clip_credit_text(&entry.license, 300),
            license_url: clip_credit_text(&entry.license_url, 300),
            page: clip_credit_text(&entry.page, 300),
            seconds: if entry.seconds.is_finite() {
                (entry.seconds.max(0.0) * 10.0).round() / 10.0
            } else {
                0.0
            },
            audio: entry.audio,
        });
        if out.len() >= MAX_RENDER_CREDITS {
            break;
        }
    }
    out
}

/// Compute `<base>.<ext>` sidecar path from a rendered video path.
pub fn sidecar_path(video_path: impl AsRef<Path>, suffix: &str) -> PathBuf {
    let p = video_path.as_ref();
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "render".to_string());
    let file_name = format!("{stem}{suffix}");
    match p.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

/// Write `<video>.credits.json` sidecar (or remove any stale sidecar if `credits` is empty).
pub fn write_credits_sidecar(
    video_path: impl AsRef<Path>,
    project: Option<String>,
    rev: Option<u64>,
    render_id: Option<String>,
    size: Option<u64>,
    credits: &[RenderCredit],
) -> Result<Option<PathBuf>, RenderError> {
    let path = sidecar_path(&video_path, ".credits.json");
    let cleaned = clean_render_credits(credits);
    if cleaned.is_empty() {
        let _ = fs::remove_file(&path);
        return Ok(None);
    }
    let doc = RenderCreditsDocument {
        kino: "render-credits".to_string(),
        version: 1,
        project,
        rev,
        render: render_id,
        size,
        credits: cleaned,
    };
    let json = serde_json::to_string_pretty(&doc)
        .map_err(|e| RenderError::Render(format!("credits JSON serialize error: {e}")))?;
    fs::write(&path, format!("{json}\n"))?;
    Ok(Some(path))
}

/// Read a `<video>.credits.json` sidecar back from disk.
pub fn read_credits_sidecar(path: impl AsRef<Path>) -> Result<RenderCreditsDocument, RenderError> {
    let text = fs::read_to_string(path)?;
    serde_json::from_str(&text)
        .map_err(|e| RenderError::Render(format!("invalid credits.json: {e}")))
}

/// One timed caption/subtitle cue (`{start, end, text}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubtitleEvent {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

fn format_timestamp(seconds: f64, sep: char) -> String {
    let total_ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let s = (total_ms / 1000) % 60;
    let m = (total_ms / 60_000) % 60;
    let h = total_ms / 3_600_000;
    format!("{h:02}:{m:02}:{s:02}{sep}{ms:03}")
}

fn clean_cue_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Format events as SubRip (`.srt`).
pub fn format_srt(events: &[SubtitleEvent]) -> String {
    events
        .iter()
        .enumerate()
        .map(|(i, ev)| {
            let body = clean_cue_text(&ev.text).replace("-->", "->");
            format!(
                "{}\n{} --> {}\n{}\n",
                i + 1,
                format_timestamp(ev.start, ','),
                format_timestamp(ev.end, ','),
                body
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Format events as WebVTT (`.vtt`).
pub fn format_vtt(events: &[SubtitleEvent]) -> String {
    let mut out = String::from("WEBVTT\n");
    for ev in events {
        let body = clean_cue_text(&ev.text)
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        out.push_str(&format!(
            "\n{} --> {}\n{}\n",
            format_timestamp(ev.start, '.'),
            format_timestamp(ev.end, '.'),
            body
        ));
    }
    out
}

/// Parse an SRT or VTT timestamp (`HH:MM:SS,mmm`, `HH:MM:SS.mmm`, or `MM:SS.mmm`).
pub fn parse_subtitle_timestamp(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    let (hms, frac) = trimmed
        .rsplit_once(',')
        .or_else(|| trimmed.rsplit_once('.'))?;
    if frac.is_empty() || frac.len() > 3 || !frac.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut frac_padded = frac.to_string();
    while frac_padded.len() < 3 {
        frac_padded.push('0');
    }
    let ms: u64 = frac_padded.parse().ok()?;
    let parts: Vec<&str> = hms.split(':').collect();
    let (h, m, s) = match parts.as_slice() {
        [mm, ss] => (0u64, mm.parse::<u64>().ok()?, ss.parse::<u64>().ok()?),
        [hh, mm, ss] => (
            hh.parse::<u64>().ok()?,
            mm.parse::<u64>().ok()?,
            ss.parse::<u64>().ok()?,
        ),
        _ => return None,
    };
    if m >= 60 || s >= 60 {
        return None;
    }
    Some(h as f64 * 3600.0 + m as f64 * 60.0 + s as f64 + ms as f64 / 1000.0)
}

/// Parse SubRip (`.srt`) text into `SubtitleEvent`s.
pub fn parse_srt(text: &str) -> Vec<SubtitleEvent> {
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut events = Vec::new();
    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        if let Some(t_idx) = lines.iter().position(|l| l.contains("-->")) {
            let mut parts = lines[t_idx].split("-->");
            let start = parts
                .next()
                .and_then(|s| parse_subtitle_timestamp(s.trim()));
            let end = parts
                .next()
                .and_then(|s| s.split_whitespace().next())
                .and_then(parse_subtitle_timestamp);
            if let (Some(start), Some(end)) = (start, end)
                && end > start
            {
                let body = clean_cue_text(&lines[t_idx + 1..].join("\n"));
                if !body.is_empty() {
                    events.push(SubtitleEvent {
                        start,
                        end,
                        text: body,
                    });
                }
            }
        }
    }
    events.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)));
    events
}

/// Parse WebVTT (`.vtt`) text into `SubtitleEvent`s.
pub fn parse_vtt(text: &str) -> Result<Vec<SubtitleEvent>, RenderError> {
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let first_line = normalized.lines().next().unwrap_or("");
    if !first_line.starts_with("WEBVTT") {
        return Err(RenderError::Render(
            "WebVTT file must start with WEBVTT".to_string(),
        ));
    }
    let rest = normalized.split_once('\n').map(|(_, r)| r).unwrap_or("");
    let mut events = Vec::new();
    for block in rest.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        if lines.is_empty()
            || lines[0].starts_with("NOTE")
            || lines[0].starts_with("STYLE")
            || lines[0].starts_with("REGION")
        {
            continue;
        }
        if let Some(t_idx) = lines.iter().position(|l| l.contains("-->")) {
            let mut parts = lines[t_idx].split("-->");
            let start = parts
                .next()
                .and_then(|s| parse_subtitle_timestamp(s.trim()));
            let end = parts
                .next()
                .and_then(|s| s.split_whitespace().next())
                .and_then(parse_subtitle_timestamp);
            if let (Some(start), Some(end)) = (start, end)
                && end > start
            {
                let body = clean_cue_text(&lines[t_idx + 1..].join("\n"))
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&");
                if !body.is_empty() {
                    events.push(SubtitleEvent {
                        start,
                        end,
                        text: body,
                    });
                }
            }
        }
    }
    events.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)));
    Ok(events)
}

/// Write `<video>.srt` and `<video>.vtt` sidecar files. Returns `(srt_path, vtt_path)`.
pub fn write_caption_sidecars(
    video_path: impl AsRef<Path>,
    events: &[SubtitleEvent],
) -> Result<(PathBuf, PathBuf), RenderError> {
    let srt_path = sidecar_path(&video_path, ".srt");
    let vtt_path = sidecar_path(&video_path, ".vtt");
    fs::write(&srt_path, format_srt(events))?;
    fs::write(&vtt_path, format_vtt(events))?;
    Ok((srt_path, vtt_path))
}

/// Extract caption `SubtitleEvent`s from a scene's `role == Caption` text layers at `fps`.
pub fn extract_caption_events(
    doc: &Document,
    scene_id: &str,
    fps: f64,
    duration_override: Option<f64>,
) -> Result<Vec<SubtitleEvent>, RenderError> {
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| RenderError::Render(format!("scene not found: {scene_id}")))?;
    let fps = fps.clamp(1.0, 120.0);
    let duration = duration_override.unwrap_or(scene.duration).max(1.0 / fps);

    // Quick check for any caption text layers in the document.
    let has_any_caption = doc.scenes.iter().any(|s| {
        s.layers.iter().any(|l| {
            l.layer_type == LayerType::Text
                && l.role == Some(LayerRole::Caption)
                && !l.text.trim().is_empty()
        })
    });
    if !has_any_caption {
        return Ok(Vec::new());
    }

    let frame_count = ((duration * fps).ceil() as usize).max(1);
    let mut active: BTreeMap<String, (f64, String)> = BTreeMap::new();
    let mut events = Vec::new();
    let opts = RenderTreeOptions {
        design: false,
        include_finish: false,
        fonts: None,
        shape_text: false,
    };

    // Map layer ids with caption role across the document.
    let mut caption_ids = std::collections::HashSet::new();
    for s in &doc.scenes {
        for l in &s.layers {
            if l.layer_type == LayerType::Text && l.role == Some(LayerRole::Caption) {
                caption_ids.insert(l.id.clone());
            }
        }
    }

    for frame_idx in 0..=frame_count {
        let t = (frame_idx as f64 / fps).min(duration);
        let mut shown_now: BTreeMap<String, String> = BTreeMap::new();
        if frame_idx < frame_count
            && let Ok(tree) = build_render_tree(doc, scene_id, t, &opts)
        {
            collect_visible_captions(&tree.nodes, &caption_ids, 1.0, &mut shown_now);
        }

        // Close captions that are no longer visible.
        let ended_keys: Vec<String> = active
            .keys()
            .filter(|k| !shown_now.contains_key(*k))
            .cloned()
            .collect();
        for key in ended_keys {
            if let Some((start, text)) = active.remove(&key)
                && t > start
            {
                events.push(SubtitleEvent {
                    start,
                    end: t,
                    text,
                });
            }
        }
        // Open newly visible captions.
        for (key, text) in shown_now {
            active.entry(key).or_insert((t, text));
        }
    }

    events.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)));
    Ok(events)
}

fn collect_visible_captions(
    nodes: &[kino_anim::RenderNode],
    caption_ids: &std::collections::HashSet<String>,
    parent_opacity: f64,
    out: &mut BTreeMap<String, String>,
) {
    for node in nodes {
        let eff_opacity = parent_opacity * node.opacity.clamp(0.0, 1.0);
        if !node.visible || eff_opacity <= 0.01 {
            continue;
        }
        if let kino_anim::RenderNodeKind::Text(ref td) = node.kind {
            let trimmed = td.text.trim();
            let base_id = node.id.rsplit('/').next().unwrap_or(&node.id);
            if !trimmed.is_empty()
                && (caption_ids.contains(&node.id) || caption_ids.contains(base_id))
            {
                out.insert(node.id.clone(), trimmed.to_string());
            }
        }
        collect_visible_captions(&node.children, caption_ids, eff_opacity, out);
    }
}

/// Helper to create a shared `Arc<RgbaFrameBuffer>` from a raw frame.
pub fn shared_frame(frame: RgbaFrameBuffer) -> Arc<RgbaFrameBuffer> {
    Arc::new(frame)
}

/// Write a single raw RGBA frame to a PNG or JPEG file directly without temp files.
pub fn write_still_image(
    frame: &RgbaFrameBuffer,
    output_path: impl AsRef<Path>,
    jpeg_quality: Option<u8>,
) -> Result<u64, RenderError> {
    let output_path = output_path.as_ref();
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    if let Some(quality) = jpeg_quality {
        let img = frame.to_rgba_image()?;
        let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
        let file = File::create(output_path)?;
        let mut encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(BufWriter::new(file), quality);
        encoder
            .encode(
                rgb.as_raw(),
                frame.width,
                frame.height,
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|e| RenderError::Render(format!("JPEG encode error: {e}")))?;
    } else {
        let bytes = frame.encode_png()?;
        fs::write(output_path, &bytes)?;
    }
    Ok(fs::metadata(output_path).map(|m| m.len()).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(PathBuf);
    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "kino-ffmpeg-pipe-{tag}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn preview_fast_bounds_to_640_even_at_15fps() {
        let p16x9 = PreviewFastSpec::for_scene(1920.0, 1080.0);
        assert_eq!(p16x9.width, 640);
        assert_eq!(p16x9.height, 360);
        assert_eq!(p16x9.fps, 15.0);

        let p9x16 = PreviewFastSpec::for_scene(1080.0, 1920.0);
        assert_eq!(p9x16.width, 360);
        assert_eq!(p9x16.height, 640);

        let odd = PreviewFastSpec::for_scene(333.0, 211.0);
        assert_eq!(odd.width % 2, 0);
        assert_eq!(odd.height % 2, 0);
    }

    #[test]
    fn segment_plan_missing_runs_and_concat_list() {
        let plan = export_segment_plan(150, 30.0);
        assert_eq!(plan.len(), 3);
        assert_eq!((plan[0].first, plan[0].count), (0, 60));
        assert_eq!((plan[1].first, plan[1].count), (60, 60));
        assert_eq!((plan[2].first, plan[2].count), (120, 30));

        let slots = vec![
            SegmentSlot {
                item: plan[0],
                key: "a".into(),
                path: PathBuf::from("/tmp/a.mp4"),
                reused: false,
            },
            SegmentSlot {
                item: plan[1],
                key: "b".into(),
                path: PathBuf::from("/tmp/b.mp4"),
                reused: true,
            },
            SegmentSlot {
                item: plan[2],
                key: "c".into(),
                path: PathBuf::from("/tmp/c.mp4"),
                reused: false,
            },
        ];
        assert_eq!(missing_runs(&slots), vec![vec![0], vec![2]]);

        let list = concat_list(&[PathBuf::from("/tmp/a'b.mp4"), PathBuf::from("/tmp/c.mp4")]);
        assert!(list.starts_with("ffconcat version 1.0\n"));
        assert!(list.contains("file '/tmp/a'\\''b.mp4'\n"));
    }

    #[test]
    fn render_estimate_learns_from_project_and_formats_words() {
        let default_est = render_estimate(&[], "p1", "draft", 10.0, 30.0, 960, 540, false);
        assert!(!default_est.measured);
        assert_eq!(default_est.from, EstimateSource::Default);
        assert_eq!(default_est.seconds, 12);

        let jobs = vec![FinishedJobSample {
            project_id: "p1".into(),
            quality: "draft".into(),
            width: 960,
            height: 540,
            fps: 30.0,
            drawn_seconds: 10.0,
            started_at_ms: 1_000,
            finished_at_ms: 6_000,
            gpu_effects: false,
            done: true,
        }];
        // Scaling 10s draft (960x540 -> 5s) to 10s final (1920x1080 = 4x pixels) -> 20s.
        let est = render_estimate(&jobs, "p1", "final", 10.0, 30.0, 1920, 1080, false);
        assert!(est.measured);
        assert_eq!(est.from, EstimateSource::Project);
        assert_eq!(est.seconds, 20);

        assert_eq!(estimate_words(40), "about 40s");
        assert_eq!(estimate_words(120), "about 2 min");
        assert_eq!(estimate_words(3900), "about 1 h 5 min");
    }

    #[test]
    fn sidecar_srt_vtt_and_credits_round_trip() {
        let guard = TempDirGuard::new("sidecars");
        let video = guard.0.join("clip.mp4");
        let events = vec![
            SubtitleEvent {
                start: 0.5,
                end: 2.25,
                text: "Hello --> world".into(),
            },
            SubtitleEvent {
                start: 3.0,
                end: 4.5,
                text: "Line 1\n<Line 2>".into(),
            },
        ];
        let (srt, vtt) = write_caption_sidecars(&video, &events).unwrap();
        let parsed_srt = parse_srt(&fs::read_to_string(&srt).unwrap());
        let parsed_vtt = parse_vtt(&fs::read_to_string(&vtt).unwrap()).unwrap();
        assert_eq!(parsed_srt.len(), 2);
        assert_eq!(parsed_srt[0].text, "Hello -> world");
        assert_eq!(parsed_vtt.len(), 2);
        assert_eq!(parsed_vtt[1].text, "Line 1\n<Line 2>");

        let credits = vec![
            RenderCredit {
                kind: "ccby".into(),
                detail: None,
                title: "Track One".into(),
                creator: "Artist".into(),
                license: "CC BY 4.0".into(),
                license_url: "https://creativecommons.org/licenses/by/4.0/".into(),
                page: "https://example.com".into(),
                seconds: 12.34,
                audio: true,
            },
            RenderCredit {
                kind: "invalid".into(),
                detail: None,
                title: "Ignored".into(),
                creator: "".into(),
                license: "".into(),
                license_url: "".into(),
                page: "".into(),
                seconds: 1.0,
                audio: false,
            },
        ];
        let cpath = write_credits_sidecar(
            &video,
            Some("demo".into()),
            Some(3),
            Some("R1".into()),
            Some(2048),
            &credits,
        )
        .unwrap()
        .unwrap();
        let loaded = read_credits_sidecar(&cpath).unwrap();
        assert_eq!(loaded.kino, "render-credits");
        assert_eq!(loaded.version, 1);
        assert_eq!(loaded.size, Some(2048));
        assert_eq!(loaded.credits.len(), 1);
        assert_eq!(loaded.credits[0].seconds, 12.3);
    }

    #[test]
    fn streaming_mp4_pipe_encode_probe_decode_and_audit() {
        let config = FfmpegPipeConfig::default();
        if Command::new(&config.ffmpeg_path)
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let guard = TempDirGuard::new("mp4-roundtrip");
        let out_mp4 = guard.0.join("pipe-test.mp4");
        let (w, h, fps, n_frames) = (128u32, 72u32, 24.0, 12usize);

        let mut spec = PipeEncodeSpec::mp4(w, h, fps, &out_mp4);
        spec.mp4_codec = Mp4CodecChoice::Libx264;
        spec.fast_preset = true;

        let mut encoder = FfmpegPipeEncoder::spawn(&config, &spec).unwrap();
        let mut refs = Vec::with_capacity(n_frames);
        for i in 0..n_frames {
            let r = (30 + i * 16).min(255) as u8;
            let g = (220usize.saturating_sub(i * 12)) as u8;
            let b = (80 + i * 10).min(255) as u8;
            let frame = RgbaFrameBuffer::solid(w, h, [r, g, b, 255]).unwrap();
            refs.push(frame_reference(&frame.data, w, h, false).unwrap());
            encoder.write_frame(&frame.data).unwrap();
        }
        let stats = encoder.finish().unwrap();
        assert_eq!(stats.frames_written, n_frames);
        assert!(stats.size_bytes > 0);

        let probe = probe_media(&config, &out_mp4).unwrap();
        assert_eq!(probe.width, Some(w));
        assert_eq!(probe.height, Some(h));
        assert!(!probe.has_audio);

        let mut dec =
            FfmpegPipeDecoder::open(&config, &out_mp4, &PipeDecodeOptions::default()).unwrap();
        let mut decoded_count = 0usize;
        while let Some(frame) = dec.read_next_frame().unwrap() {
            assert_eq!((frame.width, frame.height), (w, h));
            decoded_count += 1;
        }
        assert_eq!(decoded_count, n_frames);

        let audit = inspect_rendered_output(
            &config,
            &out_mp4,
            &AuditExpectation {
                format: PipeVideoFormat::Mp4,
                fps,
                references: &refs,
                has_audio: Some(false),
                target_lufs: None,
                planned_cuts: None,
            },
        )
        .unwrap();
        assert!(audit.ok, "audit failed: {audit:?}");
        assert_eq!(audit.decoded_frame_count, n_frames);
    }

    #[test]
    fn a_final_aims_at_28_mbit_and_more_for_4k_and_60_frames() {
        let mbit = |w, h, fps, quality| video_bitrate(w, h, fps, quality) / 1_000_000;
        assert_eq!(mbit(1920, 1080, 30.0, PipeQuality::High), 28);
        assert_eq!(mbit(1080, 1920, 24.0, PipeQuality::High), 28);
        assert_eq!(mbit(1920, 1080, 60.0, PipeQuality::High), 42);
        assert_eq!(mbit(3840, 2160, 30.0, PipeQuality::High), 79);
        assert_eq!(mbit(1920, 1080, 30.0, PipeQuality::Standard), 14);

        // A bitrate the call named is used as it is.
        let mut spec = PipeEncodeSpec::mp4(1920, 1080, 30.0, "/tmp/out.mp4");
        spec.bitrate = Some(40_000_000);
        let args = build_pipe_encode_args(&FfmpegPipeConfig::default(), &spec).unwrap();
        let at = args.iter().position(|arg| arg == "-b:v").unwrap();
        assert_eq!(args[at + 1], "40000000");
    }

    #[test]
    fn parse_audio_audit_log_extracts_lufs_and_peak() {
        let sample = "\
            [Parsed_astats_0 @ 0x1] Peak level dB: -1.45\n\
            Summary:\n\
              Integrated loudness:\n\
                I:         -14.2 LUFS\n\
              True peak:\n\
                Peak:       -1.1 dBFS\n";
        let stats = parse_audio_audit_log(sample);
        assert_eq!(stats.integrated_lufs, Some(-14.2));
        assert_eq!(stats.true_peak_dbfs, Some(-1.1));
        assert_eq!(stats.sample_peak_dbfs, Some(-1.45));
        assert_eq!(stats.peak_dbfs, Some(-1.1));
        assert!(!stats.silent);
    }
}
