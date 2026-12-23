//! High-level `ExportJob` and `ExportBatch` queue:
//! - Immutable `Arc<Document>` scene snapshots
//! - Cooperative cancellation tokens (`ExportCancellation`)
//! - Throttled 4x/sec (250ms) progress snapshots (`ExportProgressTracker` & `ExportProgressRegistry`)
//! - Format dispatch across MP4, WebM, MOV, GIF, APNG, PNG still, JPEG still, PNG-ZIP, PNG-Dir, and Lottie
//! - `preview=fast` (640px/15fps), 2s draft MP4 segment caching, post-export output audit, and
//!   `.credits.json` / `.srt` / `.vtt` sidecars.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kino_schema::{Document, VideoEncoder, VideoQuality};
use kino_text::FontRegistry;
use serde::{Deserialize, Serialize};

use crate::ffmpeg_pipe::{
    AUDIT_THUMB_BYTES, AudioMuxInput, AuditExpectation, FfmpegPipeEncoder, FrameRenderer,
    Mp4CodecChoice, OutputAuditReport, PipeEncodeSpec, PipeQuality, PipeVideoFormat,
    PreviewFastSpec, RenderCredit, RgbaFrameBuffer, SegmentCache, concat_segments,
    export_segment_plan, extract_caption_events, frame_reference, inspect_rendered_output,
    seconds_left, segments_apply, write_caption_sidecars, write_credits_sidecar, write_still_image,
};
use crate::gif_codec::{GifEncodeOptions, encode_gif_streaming};
use crate::lottie::{LottieExportOptions, LottieImageDpi, write_lottie_file};
use crate::zip_export::{
    ZipFileEntry, archive_files, export_png_sequence_dir, export_png_sequence_zip,
};
use crate::{FfmpegPipeConfig, RenderError};

/// Active render progress snapshots are emitted at most 4x/sec (every 250ms).
pub const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(250);
/// Default registry capacity.
pub const EXPORT_PROGRESS_LIMIT: usize = 128;
/// Default terminal progress retention TTL (5 minutes).
pub const EXPORT_PROGRESS_TTL: Duration = Duration::from_secs(5 * 60);

/// All supported kino export output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExportOutputFormat {
    Mp4,
    Webm,
    Mov,
    Gif,
    Apng,
    Png,
    Jpeg,
    PngSequenceZip,
    PngSequenceDir,
    Lottie,
}

impl ExportOutputFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Webm => "webm",
            Self::Mov => "mov",
            Self::Gif => "gif",
            Self::Apng => "apng",
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::PngSequenceZip => "zip",
            Self::PngSequenceDir => "dir",
            Self::Lottie => "json",
        }
    }

    pub fn is_still(self) -> bool {
        matches!(self, Self::Png | Self::Jpeg)
    }

    pub fn is_video(self) -> bool {
        matches!(self, Self::Mp4 | Self::Webm | Self::Mov)
    }
}

/// Playback direction for multi-frame exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaybackDirection {
    #[default]
    Normal,
    Reverse,
    PingPong,
}

/// Render quality tier (`draft` vs `final`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderQualityTier {
    #[default]
    Draft,
    Final,
}

/// Cooperative cancellation handle shared between caller, job runner, and encoders.
#[derive(Debug, Clone, Default)]
pub struct ExportCancellation {
    cancelled: Arc<AtomicBool>,
}

impl ExportCancellation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn as_atomic(&self) -> &AtomicBool {
        &self.cancelled
    }

    pub fn check(&self) -> Result<(), RenderError> {
        if self.is_cancelled() {
            Err(RenderError::Render("export was cancelled".to_string()))
        } else {
            Ok(())
        }
    }
}

/// Lifecycle state of an export job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportJobStatus {
    Queued,
    Preparing,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl ExportJobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// Active phase of a running export job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportStage {
    Render,
    Encode,
    Audit,
    Sidecars,
}

/// Point-in-time progress snapshot for UI / MCP polling (updated 4x/sec while rendering).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportProgressSnapshot {
    pub id: String,
    pub status: ExportJobStatus,
    pub stage: Option<ExportStage>,
    pub completed: usize,
    pub total: usize,
    pub percent: f64,
    pub elapsed_ms: u64,
    pub eta_seconds: Option<u64>,
}

/// Thread-safe progress tracker enforcing 4x/sec throttling during active frame rendering.
#[derive(Debug, Clone)]
pub struct ExportProgressTracker {
    inner: Arc<Mutex<TrackerState>>,
}

#[derive(Debug)]
struct TrackerState {
    snapshot: ExportProgressSnapshot,
    started_at: Instant,
    drawing_started_at: Option<Instant>,
    drawing_from_frame: usize,
    last_emit: Option<Instant>,
    terminal_at: Option<Instant>,
    emit_count: usize,
}

impl ExportProgressTracker {
    pub fn new(id: impl Into<String>, total: usize) -> Self {
        let now = Instant::now();
        Self {
            inner: Arc::new(Mutex::new(TrackerState {
                snapshot: ExportProgressSnapshot {
                    id: id.into(),
                    status: ExportJobStatus::Preparing,
                    stage: None,
                    completed: 0,
                    total,
                    percent: 0.0,
                    elapsed_ms: 0,
                    eta_seconds: None,
                },
                started_at: now,
                drawing_started_at: None,
                drawing_from_frame: 0,
                last_emit: None,
                terminal_at: None,
                emit_count: 0,
            })),
        }
    }

    pub fn set_status(&self, status: ExportJobStatus) {
        if let Ok(mut st) = self.inner.lock() {
            if st.snapshot.status.is_terminal() {
                return;
            }
            st.snapshot.status = status;
            st.snapshot.elapsed_ms = st.started_at.elapsed().as_millis() as u64;
            if status.is_terminal() {
                st.terminal_at = Some(Instant::now());
                if status == ExportJobStatus::Completed {
                    st.snapshot.completed = st.snapshot.total;
                    st.snapshot.percent = 100.0;
                    st.snapshot.eta_seconds = Some(0);
                }
            }
        }
    }

    /// Record frame progress. Updates are emitted immediately on stage transitions or final frame,
    /// and throttled to 4x/sec (every 250ms) during active rendering. Returns `true` when emitted.
    pub fn update_progress(
        &self,
        stage: ExportStage,
        completed: usize,
        total: usize,
        force: bool,
    ) -> bool {
        let Ok(mut st) = self.inner.lock() else {
            return false;
        };
        if st.snapshot.status.is_terminal() {
            return false;
        }
        let now = Instant::now();
        let stage_changed = st.snapshot.stage != Some(stage);
        let at_end = total > 0 && completed >= total;
        let interval_ok = st
            .last_emit
            .is_none_or(|prev| now.duration_since(prev) >= PROGRESS_EMIT_INTERVAL);
        if !force && !stage_changed && !at_end && !interval_ok {
            return false;
        }
        if st.drawing_started_at.is_none() && stage == ExportStage::Render {
            st.drawing_started_at = Some(now);
            st.drawing_from_frame = completed;
        }
        st.snapshot.status = ExportJobStatus::Running;
        st.snapshot.stage = Some(stage);
        st.snapshot.completed = completed.min(total);
        st.snapshot.total = total;
        st.snapshot.percent = if total > 0 {
            ((completed.min(total) as f64 / total as f64) * 1000.0).round() / 10.0
        } else {
            0.0
        };
        st.snapshot.elapsed_ms = st.started_at.elapsed().as_millis() as u64;
        st.snapshot.eta_seconds = st.drawing_started_at.and_then(|ds| {
            seconds_left(
                now.duration_since(ds),
                st.drawing_from_frame,
                completed,
                total,
            )
        });
        st.last_emit = Some(now);
        st.emit_count += 1;
        true
    }

    pub fn snapshot(&self) -> ExportProgressSnapshot {
        self.inner
            .lock()
            .map(|st| st.snapshot.clone())
            .unwrap_or_else(|_| ExportProgressSnapshot {
                id: String::new(),
                status: ExportJobStatus::Failed,
                stage: None,
                completed: 0,
                total: 0,
                percent: 0.0,
                elapsed_ms: 0,
                eta_seconds: None,
            })
    }

    pub fn emit_count(&self) -> usize {
        self.inner.lock().map(|st| st.emit_count).unwrap_or(0)
    }

    fn terminal_age(&self) -> Option<Duration> {
        self.inner
            .lock()
            .ok()
            .and_then(|st| st.terminal_at.map(|t| t.elapsed()))
    }
}

/// Bounded registry of active and recently finished export progress trackers.
#[derive(Debug, Clone)]
pub struct ExportProgressRegistry {
    limit: usize,
    ttl: Duration,
    entries: Arc<Mutex<HashMap<String, ExportProgressTracker>>>,
}

impl Default for ExportProgressRegistry {
    fn default() -> Self {
        Self::new(EXPORT_PROGRESS_LIMIT, EXPORT_PROGRESS_TTL)
    }
}

impl ExportProgressRegistry {
    pub fn new(limit: usize, ttl: Duration) -> Self {
        Self {
            limit: limit.max(1),
            ttl,
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn register(
        &self,
        id: impl Into<String>,
        total: usize,
    ) -> Result<ExportProgressTracker, RenderError> {
        let id = id.into();
        let mut map = self
            .entries
            .lock()
            .map_err(|_| RenderError::Render("progress registry poisoned".to_string()))?;
        map.retain(|_, t| t.terminal_age().is_none_or(|age| age < self.ttl));
        if map.contains_key(&id) {
            return Err(RenderError::Render(format!(
                "export ID \"{id}\" is already in use"
            )));
        }
        while map.len() >= self.limit {
            let oldest_terminal = map
                .iter()
                .filter_map(|(k, t)| t.terminal_age().map(|age| (k.clone(), age)))
                .max_by_key(|(_, age)| *age)
                .map(|(k, _)| k);
            if let Some(key) = oldest_terminal {
                map.remove(&key);
            } else {
                return Err(RenderError::Render(
                    "too many exports are active".to_string(),
                ));
            }
        }
        let tracker = ExportProgressTracker::new(id.clone(), total);
        map.insert(id, tracker.clone());
        Ok(tracker)
    }

    pub fn get(&self, id: &str) -> Option<ExportProgressSnapshot> {
        let mut map = self.entries.lock().ok()?;
        map.retain(|_, t| t.terminal_age().is_none_or(|age| age < self.ttl));
        map.get(id).map(ExportProgressTracker::snapshot)
    }
}

// ============================================================================
// Export Options, Frame Scheduling, Job & Batch Execution
// ============================================================================

/// Options configuring one scene export job.
#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub format: ExportOutputFormat,
    pub output_path: PathBuf,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub duration: Option<f64>,
    pub from_secs: Option<f64>,
    pub to_secs: Option<f64>,
    pub still_time: Option<f64>,
    pub playback_direction: PlaybackDirection,
    pub render_quality: RenderQualityTier,
    /// `render preview=fast` (640px max edge, 15fps, fast MP4 draft).
    pub preview_fast: bool,
    pub video_encoder: VideoEncoder,
    pub video_quality: VideoQuality,
    /// The bitrate asked for in Mbit/s (`videoQuality: 40`), instead of what the quality gives.
    pub video_mbps: Option<f64>,
    pub transparent: bool,
    pub loop_playback: bool,
    pub gif_options: GifEncodeOptions,
    pub jpeg_quality: u8,
    pub lottie_image_dpi: LottieImageDpi,
    pub audio: Option<AudioMuxInput>,
    pub write_captions: bool,
    pub credits: Vec<RenderCredit>,
    pub project_name: Option<String>,
    pub revision: Option<u64>,
    pub audit_final_output: bool,
    pub segment_cache_dir: Option<PathBuf>,
    pub segment_cache_max_bytes: u64,
    /// How long the shutter is open, as a part of one frame (render `motionBlur`; 0.5 = 180
    /// degrees). `None` keeps the scene's own shutter angle; `Some(0.0)` is no motion blur.
    pub motion_blur: Option<f64>,
    /// Shutter samples per moving frame (`options.motionSamples`); `None` is as many as the
    /// fastest move needs.
    pub motion_samples: Option<u32>,
    /// Ordered (Bayer 8x8) dither in the finish pass (render `dither`).
    pub dither: bool,
}

impl ExportOptions {
    pub fn mp4(output_path: impl Into<PathBuf>) -> Self {
        Self {
            format: ExportOutputFormat::Mp4,
            output_path: output_path.into(),
            width: None,
            height: None,
            fps: None,
            duration: None,
            from_secs: None,
            to_secs: None,
            still_time: None,
            playback_direction: PlaybackDirection::Normal,
            render_quality: RenderQualityTier::Draft,
            preview_fast: false,
            video_encoder: VideoEncoder::Auto,
            video_quality: VideoQuality::Standard,
            video_mbps: None,
            transparent: false,
            loop_playback: true,
            gif_options: GifEncodeOptions::default(),
            jpeg_quality: 90,
            lottie_image_dpi: LottieImageDpi::X3,
            audio: None,
            write_captions: false,
            credits: Vec::new(),
            project_name: None,
            revision: None,
            audit_final_output: false,
            segment_cache_dir: None,
            segment_cache_max_bytes: 512 * 1024 * 1024,
            motion_blur: None,
            motion_samples: None,
            dither: false,
        }
    }

    /// The bitrate asked for, in bits per second.
    fn asked_bitrate(&self) -> Option<u64> {
        self.video_mbps.map(|mbps| (mbps * 1e6).round() as u64)
    }

    /// What the frame-quality options add to a cached segment's key ("" when off, so segments
    /// drawn without them keep their keys).
    fn quality_key(&self) -> String {
        let mut key = String::new();
        if self.video_quality != VideoQuality::Standard {
            key.push_str(&format!("-q{:?}", self.video_quality));
        }
        if let Some(mbps) = self.video_mbps {
            key.push_str(&format!("-mbps{mbps}"));
        }
        if let Some(blur) = self.motion_blur {
            key.push_str(&format!("-mb{blur}"));
        }
        if let Some(samples) = self.motion_samples {
            key.push_str(&format!("-ms{samples}"));
        }
        if self.dither {
            key.push_str("-d");
        }
        key
    }
}

/// Immutable job specification capturing a frozen `Arc<Document>` snapshot.
#[derive(Debug, Clone)]
pub struct ExportJob {
    pub id: String,
    pub document: Arc<Document>,
    pub scene_id: String,
    pub options: ExportOptions,
    pub cancellation: ExportCancellation,
    pub progress: ExportProgressTracker,
}

impl ExportJob {
    pub fn new(
        id: impl Into<String>,
        document: Arc<Document>,
        scene_id: impl Into<String>,
        options: ExportOptions,
    ) -> Self {
        let id_str = id.into();
        Self {
            progress: ExportProgressTracker::new(id_str.clone(), 0),
            id: id_str,
            document,
            scene_id: scene_id.into(),
            options,
            cancellation: ExportCancellation::new(),
        }
    }
}

/// Artifact metadata produced by a completed `ExportJob`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportArtifact {
    pub job_id: String,
    pub output_path: PathBuf,
    pub format: ExportOutputFormat,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub frame_count: usize,
    pub duration_secs: f64,
    pub size_bytes: u64,
    pub reused_segments: usize,
    pub total_segments: usize,
    pub sidecars: Vec<PathBuf>,
    pub warnings: Vec<String>,
    pub audit: Option<OutputAuditReport>,
}

/// Resolve output dimensions and FPS for a scene + options (handling `preview_fast` and even MP4 dims).
pub fn resolve_export_geometry(
    scene_width: f64,
    scene_height: f64,
    options: &ExportOptions,
) -> Result<(u32, u32, f64), RenderError> {
    if options.format == ExportOutputFormat::Jpeg && options.transparent {
        return Err(RenderError::Render(
            "A JPEG cannot be transparent. Leave transparent false or export a PNG.".to_string(),
        ));
    }
    if options.preview_fast {
        let pf = PreviewFastSpec::for_scene(scene_width, scene_height);
        return Ok((pf.width, pf.height, pf.fps));
    }
    let default_fps = match options.format {
        ExportOutputFormat::Lottie => 60.0,
        _ => 30.0,
    };
    let fps = options.fps.unwrap_or(default_fps).clamp(1.0, 120.0);
    let sw = scene_width.max(2.0);
    let sh = scene_height.max(2.0);
    let (mut w, mut h) = match (options.width, options.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w, h),
        (Some(w), None) if w > 0 => {
            let h = ((w as f64 * sh) / sw).round().max(2.0) as u32;
            (w, h)
        }
        (None, Some(h)) if h > 0 => {
            let w = ((h as f64 * sw) / sh).round().max(2.0) as u32;
            (w, h)
        }
        _ => (sw.round() as u32, sh.round() as u32),
    };
    if options.format == ExportOutputFormat::Mp4 {
        if !w.is_multiple_of(2) {
            w = w.saturating_add(1);
        }
        if !h.is_multiple_of(2) {
            h = h.saturating_add(1);
        }
    }
    Ok((w.max(2), h.max(2), fps))
}

/// Compute exact frame timestamps for a scene export (`exportFrameTimes`).
pub fn compute_frame_times(scene_duration: f64, fps: f64, options: &ExportOptions) -> Vec<f64> {
    if options.format.is_still() {
        let t = options
            .still_time
            .unwrap_or(0.0)
            .clamp(0.0, scene_duration.max(0.0));
        return vec![t];
    }
    let start = options.from_secs.unwrap_or(0.0).max(0.0);
    let full_end = options.duration.unwrap_or(scene_duration).max(1.0 / fps);
    let end = options
        .to_secs
        .map(|to| to.min(scene_duration.max(full_end)))
        .unwrap_or(full_end)
        .max(start + 1.0 / fps);
    let span = (end - start).max(1.0 / fps);
    let count = ((span * fps).round() as usize).max(1);

    let mut times: Vec<f64> = (0..count)
        .map(|i| (start + i as f64 / fps).min(end))
        .collect();

    match options.playback_direction {
        PlaybackDirection::Normal => times,
        PlaybackDirection::Reverse => {
            times.reverse();
            times
        }
        PlaybackDirection::PingPong => {
            if times.len() > 2 {
                let mut back: Vec<f64> = times[1..times.len() - 1].to_vec();
                back.reverse();
                times.extend(back);
            }
            times
        }
    }
}

/// Context passed into `run_export_job` for FFmpeg binaries, optional font registry, and embedded images.
#[derive(Default)]
pub struct ExportRuntime<'a> {
    pub ffmpeg: FfmpegPipeConfig,
    pub fonts: Option<&'a FontRegistry>,
    pub lottie_images: HashMap<String, RgbaFrameBuffer>,
}

/// Where a file is made before it gets its own name: `film.part.mp4` for `film.mp4`.
fn part_path(path: &Path) -> PathBuf {
    let ending = path.extension().unwrap_or_default().to_string_lossy();
    path.with_extension(format!("part.{ending}"))
}

/// Execute a single `ExportJob` across any of the 10 supported formats using a decoupled `FrameRenderer`.
///
/// The file has its own name only once it is whole: until then it is `<name>.part.<ending>` beside
/// it, so a half-made video is never taken for the finished one.
pub fn run_export_job<R>(
    asked: &ExportJob,
    runtime: &ExportRuntime<'_>,
    renderer: &mut R,
) -> Result<ExportArtifact, RenderError>
where
    R: FrameRenderer + Send,
{
    let mut making = asked.clone();
    if asked.options.format != ExportOutputFormat::PngSequenceDir {
        making.options.output_path = part_path(&asked.options.output_path);
    }
    let job = &making;
    job.cancellation.check()?;
    let scene = job
        .document
        .scenes
        .iter()
        .find(|s| s.id == job.scene_id)
        .ok_or_else(|| RenderError::Render(format!("scene not found: {}", job.scene_id)))?;

    let (width, height, fps) = resolve_export_geometry(scene.width, scene.height, &job.options)?;
    let frame_times = compute_frame_times(scene.duration, fps, &job.options);
    let total_frames = frame_times.len();
    let duration_secs = if job.options.format.is_still() {
        0.0
    } else {
        total_frames as f64 / fps
    };
    job.progress
        .update_progress(ExportStage::Render, 0, total_frames, true);

    let mut warnings = Vec::new();
    let mut audit_report: Option<OutputAuditReport> = None;
    let mut reused_segments = 0usize;
    let mut total_segments = 0usize;

    let run_result: Result<u64, RenderError> = match job.options.format {
        ExportOutputFormat::Png | ExportOutputFormat::Jpeg => {
            let t = frame_times[0];
            let frame = renderer.render_frame(t, width, height)?;
            job.cancellation.check()?;
            job.progress
                .update_progress(ExportStage::Encode, 1, 1, true);
            let jpeg_q = (job.options.format == ExportOutputFormat::Jpeg)
                .then_some(job.options.jpeg_quality);
            write_still_image(&frame, &job.options.output_path, jpeg_q)
        }
        ExportOutputFormat::Lottie => {
            job.progress
                .update_progress(ExportStage::Encode, 0, total_frames, true);
            let lottie_opts = LottieExportOptions {
                fps,
                duration: Some(duration_secs),
                image_dpi: job.options.lottie_image_dpi,
                fonts: runtime.fonts,
                embedded_images: runtime.lottie_images.clone(),
                omit_unsupported_media: true,
            };
            let res = write_lottie_file(
                &job.document,
                &job.scene_id,
                &lottie_opts,
                &job.options.output_path,
            )?;
            for w in res.warnings {
                warnings.push(format!("{}: {}", w.code, w.message));
            }
            job.progress
                .update_progress(ExportStage::Encode, total_frames, total_frames, true);
            Ok(res.json.len() as u64)
        }
        ExportOutputFormat::Gif => {
            let tracker = job.progress.clone();
            let stats = encode_gif_streaming(
                width,
                height,
                fps,
                &frame_times,
                job.options.gif_options,
                &job.options.output_path,
                Some(job.cancellation.as_atomic()),
                renderer,
                |done, total| {
                    tracker.update_progress(ExportStage::Render, done, total, false);
                },
            )?;
            Ok(stats.size_bytes)
        }
        ExportOutputFormat::PngSequenceZip => {
            let tracker = job.progress.clone();
            let stats = export_png_sequence_zip(
                width,
                height,
                &frame_times,
                &job.options.output_path,
                job.options.render_quality == RenderQualityTier::Draft,
                Some(job.cancellation.as_atomic()),
                renderer,
                |done, total| {
                    tracker.update_progress(ExportStage::Render, done, total, false);
                },
            )?;
            Ok(stats.size_bytes)
        }
        ExportOutputFormat::PngSequenceDir => {
            let tracker = job.progress.clone();
            let stats = export_png_sequence_dir(
                width,
                height,
                &frame_times,
                &job.options.output_path,
                job.options.render_quality == RenderQualityTier::Draft,
                Some(job.cancellation.as_atomic()),
                renderer,
                |done, total| {
                    tracker.update_progress(ExportStage::Render, done, total, false);
                },
            )?;
            Ok(stats.size_bytes)
        }
        ExportOutputFormat::Mp4
        | ExportOutputFormat::Webm
        | ExportOutputFormat::Mov
        | ExportOutputFormat::Apng => {
            let pipe_fmt = match job.options.format {
                ExportOutputFormat::Mp4 => PipeVideoFormat::Mp4,
                ExportOutputFormat::Webm => PipeVideoFormat::Webm,
                ExportOutputFormat::Mov => PipeVideoFormat::Mov,
                ExportOutputFormat::Apng => PipeVideoFormat::Apng,
                _ => unreachable!(),
            };
            let use_segments = job.options.segment_cache_dir.is_some()
                && segments_apply(
                    pipe_fmt,
                    job.options.render_quality == RenderQualityTier::Final,
                    job.options.transparent,
                    job.options.from_secs.is_some() || job.options.to_secs.is_some(),
                    false,
                    job.options.playback_direction != PlaybackDirection::Normal,
                );

            if use_segments && let Some(cache_dir) = &job.options.segment_cache_dir {
                let cache = SegmentCache::new(cache_dir, job.options.segment_cache_max_bytes);
                let plan = export_segment_plan(total_frames, fps);
                total_segments = plan.len();
                let scene_hash = format!(
                    "{}{}",
                    stable_scene_fingerprint(&job.document, scene, width, height, fps),
                    job.options.quality_key()
                );
                let mut seg_paths = Vec::with_capacity(plan.len());
                let mut completed = 0usize;

                for seg in &plan {
                    job.cancellation.check()?;
                    let key = format!("{scene_hash}-s{}-{}-{}", seg.index, seg.first, seg.count);
                    if let Some(cached_path) = cache.get(&key) {
                        reused_segments += 1;
                        completed += seg.count;
                        job.progress.update_progress(
                            ExportStage::Render,
                            completed,
                            total_frames,
                            false,
                        );
                        seg_paths.push(cached_path);
                        continue;
                    }
                    let tmp_seg = cache_dir.join(format!("seg-{key}.part.mp4"));
                    let mut spec = PipeEncodeSpec::mp4(width, height, fps, &tmp_seg);
                    spec.mp4_codec = Mp4CodecChoice::from_video_encoder(
                        job.options.video_encoder,
                        runtime.ffmpeg.prefer_videotoolbox,
                    );
                    spec.quality = if job.options.preview_fast {
                        PipeQuality::Draft
                    } else {
                        PipeQuality::from(job.options.video_quality)
                    };
                    spec.bitrate = job.options.asked_bitrate();
                    spec.fast_preset = true;
                    spec.frame_count = Some(seg.count);

                    let mut enc = spawn_pipe_with_fallback(&runtime.ffmpeg, &spec)?;
                    for &ft in &frame_times[seg.first..(seg.first + seg.count)] {
                        if job.cancellation.is_cancelled() {
                            enc.abort();
                            return Err(RenderError::Render("export was cancelled".to_string()));
                        }
                        let frame = match renderer.render_frame(ft, width, height) {
                            Ok(f) => f,
                            Err(e) => {
                                enc.abort();
                                return Err(e);
                            }
                        };
                        if let Err(e) = enc.write_frame(&frame.data) {
                            enc.abort();
                            return Err(e);
                        }
                        completed += 1;
                        job.progress.update_progress(
                            ExportStage::Render,
                            completed,
                            total_frames,
                            false,
                        );
                    }
                    enc.finish()?;
                    let committed = cache.put_file(&key, &tmp_seg)?;
                    seg_paths.push(committed);
                }

                job.progress
                    .update_progress(ExportStage::Encode, total_frames, total_frames, true);
                concat_segments(
                    &runtime.ffmpeg,
                    &seg_paths,
                    job.options.audio.as_ref(),
                    &job.options.output_path,
                )
            } else {
                let mut spec = match pipe_fmt {
                    PipeVideoFormat::Mp4 => {
                        let mut s =
                            PipeEncodeSpec::mp4(width, height, fps, &job.options.output_path);
                        s.mp4_codec = Mp4CodecChoice::from_video_encoder(
                            job.options.video_encoder,
                            runtime.ffmpeg.prefer_videotoolbox,
                        );
                        s.quality = if job.options.preview_fast {
                            PipeQuality::Draft
                        } else {
                            PipeQuality::from(job.options.video_quality)
                        };
                        s.bitrate = job.options.asked_bitrate();
                        s.fast_preset = job.options.preview_fast
                            || job.options.render_quality == RenderQualityTier::Draft;
                        s
                    }
                    PipeVideoFormat::Webm => PipeEncodeSpec::webm(
                        width,
                        height,
                        fps,
                        job.options.transparent,
                        &job.options.output_path,
                    ),
                    PipeVideoFormat::Mov => {
                        PipeEncodeSpec::mov_prores4444(width, height, fps, &job.options.output_path)
                    }
                    PipeVideoFormat::Apng => PipeEncodeSpec::apng(
                        width,
                        height,
                        fps,
                        job.options.transparent,
                        job.options.loop_playback,
                        &job.options.output_path,
                    ),
                };
                // The sound starts where the first frame does (a stretch from 2 s plays the
                // scene's sound from 2 s).
                spec.audio = job.options.audio.clone().map(|audio| AudioMuxInput {
                    start_secs: job.options.from_secs.unwrap_or(0.0).max(0.0),
                    ..audio
                });
                spec.frame_count = Some(total_frames);
                spec.duration_secs = Some(duration_secs);

                let want_audit = job.options.audit_final_output
                    && job.options.render_quality == RenderQualityTier::Final;
                let mut refs: Vec<[u8; AUDIT_THUMB_BYTES]> = if want_audit {
                    Vec::with_capacity(total_frames)
                } else {
                    Vec::new()
                };

                let mut enc = spawn_pipe_with_fallback(&runtime.ffmpeg, &spec)?;
                for (i, &t) in frame_times.iter().enumerate() {
                    if job.cancellation.is_cancelled() {
                        enc.abort();
                        return Err(RenderError::Render("export was cancelled".to_string()));
                    }
                    let frame = match renderer.render_frame(t, width, height) {
                        Ok(f) => f,
                        Err(e) => {
                            enc.abort();
                            return Err(e);
                        }
                    };
                    if want_audit {
                        refs.push(frame_reference(&frame.data, width, height, false)?);
                    }
                    if let Err(e) = enc.write_frame(&frame.data) {
                        enc.abort();
                        return Err(e);
                    }
                    job.progress
                        .update_progress(ExportStage::Render, i + 1, total_frames, false);
                }
                job.progress
                    .update_progress(ExportStage::Encode, total_frames, total_frames, true);
                let stats = enc.finish()?;

                if want_audit {
                    job.progress.update_progress(
                        ExportStage::Audit,
                        total_frames,
                        total_frames,
                        true,
                    );
                    let report = inspect_rendered_output(
                        &runtime.ffmpeg,
                        &job.options.output_path,
                        &AuditExpectation {
                            format: pipe_fmt,
                            fps,
                            references: &refs,
                            has_audio: Some(job.options.audio.is_some()),
                            target_lufs: None,
                            planned_cuts: None,
                        },
                    )?;
                    if !report.ok {
                        warnings.push(
                            "post-export output audit reported one or more failed checks"
                                .to_string(),
                        );
                    }
                    audit_report = Some(report);
                }
                Ok(stats.size_bytes)
            }
        }
    };

    let run_result = run_result.and_then(|size| {
        if job.options.output_path != asked.options.output_path {
            std::fs::rename(&job.options.output_path, &asked.options.output_path)?;
        }
        Ok(size)
    });
    let part = &job.options.output_path;
    let job = asked;
    let size_bytes = match run_result {
        Ok(sz) => sz,
        Err(e) => {
            if *part != job.options.output_path {
                let _ = std::fs::remove_file(part);
            }
            if job.cancellation.is_cancelled() {
                job.progress.set_status(ExportJobStatus::Cancelled);
            } else {
                job.progress.set_status(ExportJobStatus::Failed);
            }
            return Err(e);
        }
    };

    // Write optional `.credits.json` and `.srt` / `.vtt` sidecars.
    let mut sidecars = Vec::new();
    if !job.options.credits.is_empty() || job.options.write_captions {
        job.progress
            .update_progress(ExportStage::Sidecars, total_frames, total_frames, true);
    }
    if !job.options.credits.is_empty()
        && let Some(cpath) = write_credits_sidecar(
            &job.options.output_path,
            job.options.project_name.clone(),
            job.options.revision,
            Some(job.id.clone()),
            Some(size_bytes),
            &job.options.credits,
        )?
    {
        sidecars.push(cpath);
    }
    // A reversed or ping-pong file does not follow the scene's clock, so it gets no captions. A
    // from/to stretch gets the captions inside it, timed from its start.
    if job.options.write_captions
        && job.options.format.is_video()
        && job.options.playback_direction == PlaybackDirection::Normal
    {
        let from = job.options.from_secs.unwrap_or(0.0).max(0.0);
        let events: Vec<_> = extract_caption_events(
            &job.document,
            &job.scene_id,
            fps,
            Some(from + duration_secs),
        )?
        .into_iter()
        .map(|mut event| {
            event.start = (event.start - from).max(0.0);
            event.end = (event.end - from).min(duration_secs);
            event
        })
        .filter(|event| event.end > event.start)
        .collect();
        if !events.is_empty() {
            let (srt, vtt) = write_caption_sidecars(&job.options.output_path, &events)?;
            sidecars.push(srt);
            sidecars.push(vtt);
        }
    }

    job.progress.set_status(ExportJobStatus::Completed);
    Ok(ExportArtifact {
        job_id: job.id.clone(),
        output_path: job.options.output_path.clone(),
        format: job.options.format,
        width,
        height,
        fps,
        frame_count: total_frames,
        duration_secs,
        size_bytes,
        reused_segments,
        total_segments,
        sidecars,
        warnings,
        audit: audit_report,
    })
}

fn spawn_pipe_with_fallback(
    config: &FfmpegPipeConfig,
    spec: &PipeEncodeSpec,
) -> Result<FfmpegPipeEncoder, RenderError> {
    match FfmpegPipeEncoder::spawn(config, spec) {
        Ok(enc) => Ok(enc),
        Err(err)
            if spec.format == PipeVideoFormat::Mp4 && spec.mp4_codec != Mp4CodecChoice::Libx264 =>
        {
            let mut sw = spec.clone();
            sw.mp4_codec = Mp4CodecChoice::Libx264;
            FfmpegPipeEncoder::spawn(config, &sw).map_err(|_| err)
        }
        Err(err) => Err(err),
    }
}

/// Raise it when the same scene is drawn differently, so that no kept piece of a draft shows the old
/// drawing.
const DRAWING: u32 = 2;

fn stable_scene_fingerprint(
    doc: &kino_schema::Document,
    scene: &kino_schema::Scene,
    width: u32,
    height: u32,
    fps: f64,
) -> String {
    let mut serialized = serde_json::to_string(scene).unwrap_or_default();
    // So are the scenes it shows, and the scenes those show.
    let mut shown = vec![scene.id.as_str()];
    let mut next = 0;
    while let Some(&id) = shown.get(next) {
        next += 1;
        let Some(one) = doc.scenes.iter().find(|s| s.id == id) else {
            continue;
        };
        if next > 1 {
            serialized += &serde_json::to_string(one).unwrap_or_default();
        }
        for id in (one.layers.iter()).filter_map(|l| l.component_scene_id.as_deref()) {
            if !shown.contains(&id) {
                shown.push(id);
            }
        }
    }
    // What its programs read is part of the picture.
    if let Some(lists) = &doc.data_lists {
        serialized += &serde_json::to_string(lists).unwrap_or_default();
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in serialized.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    for b in format!("{width}x{height}@{fps:.4}#{DRAWING}").as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

// ============================================================================
// ExportBatch Queue & Multi-Scene Orchestrator
// ============================================================================

/// Outcome for one job inside an `ExportBatch`.
#[derive(Debug, Clone)]
pub enum BatchJobOutcome {
    Completed(Box<ExportArtifact>),
    Cancelled,
    Failed(String),
}

/// Summary of a completed `ExportBatch`.
#[derive(Debug, Clone)]
pub struct ExportBatchResult {
    pub batch_id: String,
    pub outcomes: BTreeMap<String, BatchJobOutcome>,
    pub bundle_zip: Option<PathBuf>,
}

/// Queue of immutable `ExportJob` snapshots with batch-level cancellation, FIFO execution,
/// and optional multi-output ZIP bundling.
pub struct ExportBatch {
    pub id: String,
    jobs: Vec<ExportJob>,
    cancellation: ExportCancellation,
    bundle_zip_path: Option<PathBuf>,
}

impl ExportBatch {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            jobs: Vec::new(),
            cancellation: ExportCancellation::new(),
            bundle_zip_path: None,
        }
    }

    /// Add an immutable job snapshot to the batch.
    pub fn push_job(&mut self, job: ExportJob) {
        job.progress.set_status(ExportJobStatus::Queued);
        self.jobs.push(job);
    }

    /// Optional destination `.zip` bundling all completed file outputs of the batch.
    pub fn with_bundle_zip(mut self, zip_path: impl Into<PathBuf>) -> Self {
        self.bundle_zip_path = Some(zip_path.into());
        self
    }

    /// Cancel the entire batch and every queued/running job inside it.
    pub fn cancel_all(&self) {
        self.cancellation.cancel();
        for job in &self.jobs {
            job.cancellation.cancel();
        }
    }

    /// Current progress snapshots for every job in the batch.
    pub fn progress_snapshots(&self) -> Vec<ExportProgressSnapshot> {
        self.jobs.iter().map(|j| j.progress.snapshot()).collect()
    }

    pub fn jobs(&self) -> &[ExportJob] {
        &self.jobs
    }

    /// Run all jobs in the batch in order, calling `make_renderer(job)` per job so each job
    /// operates on its own immutable scene snapshot.
    pub fn run_all<R, M>(
        &self,
        runtime: &ExportRuntime<'_>,
        mut make_renderer: M,
    ) -> Result<ExportBatchResult, RenderError>
    where
        R: FrameRenderer + Send,
        M: FnMut(&ExportJob) -> Result<R, RenderError>,
    {
        let mut outcomes = BTreeMap::new();
        let mut bundle_entries = Vec::new();

        for job in &self.jobs {
            if self.cancellation.is_cancelled() || job.cancellation.is_cancelled() {
                job.cancellation.cancel();
                job.progress.set_status(ExportJobStatus::Cancelled);
                outcomes.insert(job.id.clone(), BatchJobOutcome::Cancelled);
                continue;
            }
            let mut renderer = match make_renderer(job) {
                Ok(r) => r,
                Err(e) => {
                    job.progress.set_status(ExportJobStatus::Failed);
                    outcomes.insert(job.id.clone(), BatchJobOutcome::Failed(e.to_string()));
                    continue;
                }
            };
            match run_export_job(job, runtime, &mut renderer) {
                Ok(artifact) => {
                    if artifact.output_path.is_file() {
                        let name = artifact
                            .output_path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| {
                                format!("{}.{}", job.id, artifact.format.extension())
                            });
                        bundle_entries.push(ZipFileEntry {
                            name,
                            path: artifact.output_path.clone(),
                        });
                    }
                    outcomes.insert(
                        job.id.clone(),
                        BatchJobOutcome::Completed(Box::new(artifact)),
                    );
                }
                Err(e) => {
                    if job.cancellation.is_cancelled() || self.cancellation.is_cancelled() {
                        outcomes.insert(job.id.clone(), BatchJobOutcome::Cancelled);
                    } else {
                        outcomes.insert(job.id.clone(), BatchJobOutcome::Failed(e.to_string()));
                    }
                }
            }
        }

        let bundle_zip = if let Some(zip_path) = &self.bundle_zip_path
            && !bundle_entries.is_empty()
            && !self.cancellation.is_cancelled()
        {
            let stats = archive_files(
                &bundle_entries,
                zip_path,
                Some(self.cancellation.as_atomic()),
            )?;
            Some(stats.output_path)
        } else {
            None
        };

        Ok(ExportBatchResult {
            batch_id: self.id.clone(),
            outcomes,
            bundle_zip,
        })
    }
}

/// Sanitize a scene name into a safe export file name (`exportFileName`).
pub fn safe_export_file_name(name: &str, extension: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_start_matches('.').trim();
    let base: String = if trimmed.is_empty() {
        "Scene".to_string()
    } else {
        trimmed.chars().take(160).collect()
    };
    format!("{base}.{extension}")
}

/// Remove a temporary file if it exists (disk hygiene helper).
pub fn cleanup_path(path: impl AsRef<Path>) {
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::{LayerType, create_document, create_layer};
    use std::time::SystemTime;

    struct TempDirGuard(PathBuf);
    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "kino-export-{tag}-{}-{}",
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

    fn sample_doc() -> (Arc<Document>, String) {
        let mut doc = create_document();
        doc.name = "Export Demo".into();
        doc.scenes[0].width = 160.0;
        doc.scenes[0].height = 90.0;
        doc.scenes[0].duration = 0.25;
        let mut rect = create_layer(LayerType::Rectangle);
        rect.width = 80.0;
        rect.height = 40.0;
        doc.scenes[0].layers.push(rect);
        let sid = doc.scenes[0].id.clone();
        (Arc::new(doc), sid)
    }

    #[test]
    fn progress_tracker_throttles_to_4hz_and_registry_tracks_jobs() {
        let reg = ExportProgressRegistry::default();
        let tracker = reg.register("job-1", 100).unwrap();
        assert!(tracker.update_progress(ExportStage::Render, 1, 100, false));
        // Rapid consecutive updates within 250ms are throttled.
        assert!(!tracker.update_progress(ExportStage::Render, 2, 100, false));
        assert!(!tracker.update_progress(ExportStage::Render, 3, 100, false));
        // Stage transition or final frame bypasses throttle immediately.
        assert!(tracker.update_progress(ExportStage::Encode, 100, 100, false));
        tracker.set_status(ExportJobStatus::Completed);
        let snap = reg.get("job-1").unwrap();
        assert_eq!(snap.status, ExportJobStatus::Completed);
        assert_eq!(snap.percent, 100.0);
    }

    #[test]
    fn dispatches_still_png_jpeg_gif_png_zip_lottie_and_batch_bundle() {
        let guard = TempDirGuard::new("dispatch");
        let (doc, sid) = sample_doc();
        let runtime = ExportRuntime::default();

        let mut batch = ExportBatch::new("batch-1").with_bundle_zip(guard.0.join("bundle.zip"));

        let mut png_opts = ExportOptions::mp4(guard.0.join("still.png"));
        png_opts.format = ExportOutputFormat::Png;
        batch.push_job(ExportJob::new("j-png", Arc::clone(&doc), &sid, png_opts));

        let mut jpg_opts = ExportOptions::mp4(guard.0.join("still.jpg"));
        jpg_opts.format = ExportOutputFormat::Jpeg;
        batch.push_job(ExportJob::new("j-jpg", Arc::clone(&doc), &sid, jpg_opts));

        let mut gif_opts = ExportOptions::mp4(guard.0.join("anim.gif"));
        gif_opts.format = ExportOutputFormat::Gif;
        gif_opts.fps = Some(12.0);
        gif_opts.gif_options.fast = true;
        batch.push_job(ExportJob::new("j-gif", Arc::clone(&doc), &sid, gif_opts));

        let mut zip_opts = ExportOptions::mp4(guard.0.join("seq.zip"));
        zip_opts.format = ExportOutputFormat::PngSequenceZip;
        zip_opts.fps = Some(12.0);
        batch.push_job(ExportJob::new("j-zip", Arc::clone(&doc), &sid, zip_opts));

        let mut lottie_opts = ExportOptions::mp4(guard.0.join("scene.json"));
        lottie_opts.format = ExportOutputFormat::Lottie;
        lottie_opts.fps = Some(12.0);
        batch.push_job(ExportJob::new(
            "j-lottie",
            Arc::clone(&doc),
            &sid,
            lottie_opts,
        ));

        let res = batch
            .run_all(&runtime, |_job| {
                Ok(|t: f64, w: u32, h: u32| {
                    let v = ((t * 400.0) as u8).saturating_add(50);
                    RgbaFrameBuffer::solid(w, h, [v, 100, 255 - v, 255])
                })
            })
            .unwrap();

        assert_eq!(res.outcomes.len(), 5);
        for (id, outcome) in &res.outcomes {
            match outcome {
                BatchJobOutcome::Completed(art) => {
                    assert!(art.output_path.exists(), "missing output for {id}");
                    assert!(art.size_bytes > 0, "empty output for {id}");
                }
                other => panic!("unexpected outcome for {id}: {other:?}"),
            }
        }
        assert!(res.bundle_zip.as_ref().is_some_and(|p| p.exists()));
    }

    #[test]
    fn cancellation_stops_job_cleanly() {
        let guard = TempDirGuard::new("cancel");
        let (doc, sid) = sample_doc();
        let mut opts = ExportOptions::mp4(guard.0.join("cancelled.zip"));
        opts.format = ExportOutputFormat::PngSequenceZip;
        opts.fps = Some(30.0);
        let job = ExportJob::new("j-cancel", doc, &sid, opts);
        job.cancellation.cancel();
        let runtime = ExportRuntime::default();
        let mut renderer = |_t: f64, w: u32, h: u32| RgbaFrameBuffer::solid(w, h, [0, 0, 0, 255]);
        assert!(run_export_job(&job, &runtime, &mut renderer).is_err());
        assert!(!guard.0.join("cancelled.zip").exists());
    }

    #[test]
    fn a_half_made_file_never_has_the_finished_name() {
        let guard = TempDirGuard::new("half-made");
        let (doc, sid) = sample_doc();
        let film = guard.0.join("film.zip");
        fs::write(&film, "the last one").unwrap();
        let mut opts = ExportOptions::mp4(film.clone());
        opts.format = ExportOutputFormat::PngSequenceZip;
        opts.fps = Some(10.0);
        let job = ExportJob::new("j-half", doc, &sid, opts);
        let runtime = ExportRuntime::default();
        let files = || fs::read_dir(&guard.0).unwrap().count();
        let mut stops = |t: f64, w: u32, h: u32| {
            assert_eq!(fs::read(&film).unwrap(), b"the last one");
            match t > 0.0 {
                true => Err(RenderError::Render("no frame".into())),
                false => RgbaFrameBuffer::solid(w, h, [0, 0, 0, 255]),
            }
        };
        assert!(run_export_job(&job, &runtime, &mut stops).is_err());
        assert_eq!(files(), 1);
        let mut draws = |_t: f64, w: u32, h: u32| RgbaFrameBuffer::solid(w, h, [0, 0, 0, 255]);
        let made = run_export_job(&job, &runtime, &mut draws).unwrap();
        assert_eq!(made.output_path, film);
        assert!(fs::read(&film).unwrap().len() > 20 && files() == 1);
    }

    #[test]
    fn mp4_export_with_2s_segment_cache_reuses_segments_on_second_run() {
        let runtime = ExportRuntime::default();
        if std::process::Command::new(&runtime.ffmpeg.ffmpeg_path)
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let guard = TempDirGuard::new("mp4-seg-cache");
        let (doc, sid) = sample_doc();
        let cache_dir = guard.0.join("seg-cache");

        let mut opts1 = ExportOptions::mp4(guard.0.join("draft1.mp4"));
        opts1.fps = Some(12.0);
        opts1.video_encoder = VideoEncoder::Software;
        opts1.segment_cache_dir = Some(cache_dir.clone());
        let job1 = ExportJob::new("j-seg-1", Arc::clone(&doc), &sid, opts1);
        let mut r1 = |t: f64, w: u32, h: u32| {
            let v = ((t * 400.0) as u8).saturating_add(40);
            RgbaFrameBuffer::solid(w, h, [v, 140, 200, 255])
        };
        let art1 = run_export_job(&job1, &runtime, &mut r1).unwrap();
        assert_eq!(art1.reused_segments, 0);
        assert!(art1.total_segments >= 1);
        assert!(art1.output_path.exists());

        let mut opts2 = ExportOptions::mp4(guard.0.join("draft2.mp4"));
        opts2.fps = Some(12.0);
        opts2.video_encoder = VideoEncoder::Software;
        opts2.segment_cache_dir = Some(cache_dir);
        let job2 = ExportJob::new("j-seg-2", doc, &sid, opts2);
        let mut r2 = |_t: f64, _w: u32, _h: u32| -> Result<RgbaFrameBuffer, RenderError> {
            panic!("renderer should not be called when all draft segments hit cache");
        };
        let art2 = run_export_job(&job2, &runtime, &mut r2).unwrap();
        assert_eq!(art2.reused_segments, art2.total_segments);
        assert!(art2.output_path.exists());
    }

    #[test]
    fn a_change_in_a_scene_shown_inside_another_is_drawn_again() {
        let (doc, _) = sample_doc();
        let mut doc = (*doc).clone();
        let mut outer = doc.scenes[0].clone();
        outer.id = "outer".into();
        outer.layers[0].component_scene_id = Some(doc.scenes[0].id.clone());
        doc.scenes.push(outer);
        let key = |doc: &Document| stable_scene_fingerprint(doc, &doc.scenes[1], 160, 90, 30.0);
        let before = key(&doc);
        assert_eq!(key(&doc), before);
        doc.scenes[0].layers[0].width = 20.0;
        assert_ne!(key(&doc), before);
    }
}
