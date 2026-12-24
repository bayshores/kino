//! Streaming low-resolution grayscale frame shot detector
//! (version 6: `scdet`/MAD cut detection, dip-to-black detection, flash merging, seam flashes,
//! too-short shot merging, shot edge detection, residual montage picture-change detection,
//! held-frame / camera-drift pattern analysis, and where the clip flashes by itself).

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Instant;

use kino_quality::ClipFlicker;
use serde::{Deserialize, Serialize};

use crate::ffmpeg_pipe::{BACKGROUND_THREADS, lower_priority};
use crate::{FfmpegPipeConfig, RenderError};

/// `scdet` score (0..100) threshold that always starts a new shot.
pub const SCDET_THRESHOLD: f64 = 10.0;
/// Lower `scdet` score threshold when paired with a `SPIKE` MAD jump.
pub const LOW_SCORE: f64 = 3.0;
/// Jump-over-neighbor ratio for spike cuts and montage picture changes.
pub const SPIKE: f64 = 2.0;
/// Minimum MAD jump for dim drawn-footage cuts under `LOW_SCORE`.
pub const UNLIKE_JUMP: f64 = 5.0;
/// Mean gray (0..255) at or below which a frame is considered black.
pub const DARK: f64 = 4.0;
/// Width used for FFmpeg `scdet` analysis.
pub const ANALYSIS_WIDTH: u32 = 320;
/// Low-res grayscale thumbnail width.
pub const THUMBNAIL_WIDTH: usize = 32;
/// Low-res grayscale thumbnail height.
pub const THUMBNAIL_HEIGHT: usize = 18;
/// Bytes per 32x18 grayscale frame (`576`).
pub const THUMBNAIL_BYTES: usize = THUMBNAIL_WIDTH * THUMBNAIL_HEIGHT;
/// Maximum flash length in usual frames before returning to the prior picture.
pub const FLASH_FRAMES: f64 = 15.0;
const SAME_MOTION: f64 = 2.0;
const SAME_SLACK: f64 = 3.0;
/// Shortest kept shot in usual frames.
pub const MIN_SHOT_FRAMES: f64 = 6.0;
/// Standard deviation (0..255) at or below which a frame is considered flat.
pub const FLAT: f64 = 8.0;
/// Pearson correlation threshold for "same picture" (brighter or darker).
pub const ALIKE: f64 = 0.6;
/// Dim shot spread threshold for residual montage testing.
pub const DIM_SPREAD: f64 = 2.0 * FLAT;
const EPSILON: f64 = 0.01;
/// Maximum video duration analyzed by default (20 minutes).
pub const MAX_VIDEO_SECONDS: f64 = 20.0 * 60.0;
/// Maximum frame count analyzed by default (`72,000` frames).
pub const MAX_VIDEO_FRAMES: usize = 72_000;
/// What a scan finds: a clip scanned by an older version is scanned once more when needed.
pub const SHOTS_VERSION: u32 = 6;
/// Bytes per frame of the FFmpeg pipe: the gray thumbnail on black, over the color picture that
/// [`ClipFlicker`] reads.
const PIPE_ROW: usize = ClipFlicker::WIDTH * 3;
const PIPE_BYTES: usize = PIPE_ROW * (THUMBNAIL_HEIGHT + ClipFlicker::HEIGHT);
/// Mean difference below which consecutive frames count as one held drawing.
pub const HOLD_DIFF: f64 = 0.5;
const STEP_FRAMES: usize = 4;
/// Minimum duration (seconds) of a still pose.
pub const STILL_POSE: f64 = 0.3;
const MOST_STILLS: usize = 40;
/// Maximum drift MAD allowed for held drawings under a slow camera pan/zoom.
pub const DRIFT_MAX: f64 = 2.0;
/// Minimum ratio gap separating camera drift from new drawings.
pub const DRIFT_GAP: f64 = 4.0;

/// One detected shot span in file seconds, with optional edge trim and internal picture changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedShot {
    pub start: f64,
    pub end: f64,
    pub start_frame: usize,
    pub end_frame: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub head_edge_frames: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub tail_edge_frames: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub picture_changes: Vec<f64>,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

/// Time interval in file seconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TimeSpan {
    pub start: f64,
    pub end: f64,
}

/// Held-frame pattern (live footage vs drawn on 2s/3s/4s, still poses, camera drift).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HoldPattern {
    pub repeated: f64,
    pub frames: usize,
    pub stills: Vec<TimeSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<f64>,
}

/// Summary statistics matching `found: {version, frames, cuts, flashes, ms}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShotDetectionStats {
    pub version: u32,
    pub frames: usize,
    pub cuts: usize,
    pub flashes: usize,
    pub ms: u64,
}

/// Full result returned by shot detection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotDetectionResult {
    pub shots: Vec<DetectedShot>,
    pub flashes: Vec<TimeSpan>,
    pub found: ShotDetectionStats,
    pub holds: HoldPattern,
    pub fps: f64,
    /// The file seconds at which its light or red turns often ([`ClipFlicker`]); empty for frames
    /// that were not read from a file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flicker: Vec<f64>,
}

/// Raw per-frame observations collected during streaming decode or FFmpeg `scdet` pass.
#[derive(Debug, Clone, Default)]
pub struct ShotRunData {
    /// Presentation time (seconds) for each frame.
    pub times: Vec<f64>,
    /// `scdet` score (0..100) for each frame.
    pub scores: Vec<f64>,
    /// Packed 32x18 grayscale thumbnails (`frames * 576` bytes).
    pub thumbnails: Vec<u8>,
}

impl ShotRunData {
    pub fn frame_count(&self) -> usize {
        self.thumbnails.len() / THUMBNAIL_BYTES
    }
}

/// Options controlling shot detection.
#[derive(Debug, Clone, Copy)]
pub struct ShotDetectionOptions {
    pub duration: Option<f64>,
    pub max_frames: usize,
    pub max_seconds: f64,
    pub min_shot_frames: f64,
}

impl Default for ShotDetectionOptions {
    fn default() -> Self {
        Self {
            duration: None,
            max_frames: MAX_VIDEO_FRAMES,
            max_seconds: MAX_VIDEO_SECONDS,
            min_shot_frames: MIN_SHOT_FRAMES,
        }
    }
}

/// Downscale an RGBA frame directly into a 32x18 area-averaged grayscale thumbnail (`576` bytes).
pub fn rgba_to_gray_thumbnail(rgba: &[u8], width: u32, height: u32) -> [u8; THUMBNAIL_BYTES] {
    let mut out = [0u8; THUMBNAIL_BYTES];
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return out;
    }
    for ty in 0..THUMBNAIL_HEIGHT {
        let y0 = ty * h / THUMBNAIL_HEIGHT;
        let y1 = ((ty + 1) * h / THUMBNAIL_HEIGHT).max(y0 + 1).min(h);
        for tx in 0..THUMBNAIL_WIDTH {
            let x0 = tx * w / THUMBNAIL_WIDTH;
            let x1 = ((tx + 1) * w / THUMBNAIL_WIDTH).max(x0 + 1).min(w);
            let mut sum = 0.0;
            let mut count = 0usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * w + x) * 4;
                    let gray = 0.299 * rgba[i] as f64
                        + 0.587 * rgba[i + 1] as f64
                        + 0.114 * rgba[i + 2] as f64;
                    sum += gray;
                    count += 1;
                }
            }
            out[ty * THUMBNAIL_WIDTH + tx] =
                (sum / count.max(1) as f64).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// Downscale a grayscale buffer (`width * height`) into a 32x18 area-averaged thumbnail.
pub fn gray_to_thumbnail(gray: &[u8], width: u32, height: u32) -> [u8; THUMBNAIL_BYTES] {
    if width as usize == THUMBNAIL_WIDTH
        && height as usize == THUMBNAIL_HEIGHT
        && gray.len() >= THUMBNAIL_BYTES
    {
        let mut out = [0u8; THUMBNAIL_BYTES];
        out.copy_from_slice(&gray[..THUMBNAIL_BYTES]);
        return out;
    }
    let mut out = [0u8; THUMBNAIL_BYTES];
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || gray.len() < w * h {
        return out;
    }
    for ty in 0..THUMBNAIL_HEIGHT {
        let y0 = ty * h / THUMBNAIL_HEIGHT;
        let y1 = ((ty + 1) * h / THUMBNAIL_HEIGHT).max(y0 + 1).min(h);
        for tx in 0..THUMBNAIL_WIDTH {
            let x0 = tx * w / THUMBNAIL_WIDTH;
            let x1 = ((tx + 1) * w / THUMBNAIL_WIDTH).max(x0 + 1).min(w);
            let mut sum = 0u64;
            let mut count = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    sum += gray[y * w + x] as u64;
                    count += 1;
                }
            }
            out[ty * THUMBNAIL_WIDTH + tx] = (sum / count.max(1)) as u8;
        }
    }
    out
}

/// Pure-Rust streaming shot detector that accepts one low-res grayscale (or RGBA) frame at a time
/// and computes FFmpeg-compatible `scdet` (MAFD-based) scores plus 32x18 thumbnails.
#[derive(Debug, Clone)]
pub struct StreamingShotDetector {
    run: ShotRunData,
    max_frames: usize,
    prev_mafd: f64,
    started_at: Instant,
}

impl StreamingShotDetector {
    pub fn new(max_frames: usize) -> Self {
        Self {
            run: ShotRunData::default(),
            max_frames: max_frames.max(1),
            prev_mafd: 0.0,
            started_at: Instant::now(),
        }
    }

    /// Push one already-32x18 grayscale frame with optional external `scdet` score.
    pub fn push_gray_thumb(
        &mut self,
        time_secs: f64,
        thumb: &[u8; THUMBNAIL_BYTES],
        external_score: Option<f64>,
    ) -> Result<(), RenderError> {
        let idx = self.run.frame_count();
        if idx >= self.max_frames {
            return Err(RenderError::Render(format!(
                "video has more than {} frames",
                self.max_frames
            )));
        }
        let score = if let Some(s) = external_score {
            s
        } else if idx == 0 {
            self.prev_mafd = 0.0;
            0.0
        } else {
            let prev = &self.run.thumbnails[(idx - 1) * THUMBNAIL_BYTES..idx * THUMBNAIL_BYTES];
            let mad = slice_mad(prev, thumb);
            // FFmpeg `scdet` computes MAFD normalized to 0..100 and scores `min(mafd, |mafd - prev_mafd|)`
            // combined with direct MAFD jump so hard cuts score >= 10 while steady motion stays lower.
            let mafd = (mad / 255.0) * 100.0;
            let diff = (mafd - self.prev_mafd).abs();
            let s = mafd.min(diff).max(if mad >= 26.0 { mafd } else { 0.0 });
            self.prev_mafd = mafd;
            s
        };
        self.run.times.push(time_secs);
        self.run.scores.push(score);
        self.run.thumbnails.extend_from_slice(thumb);
        Ok(())
    }

    /// Push one arbitrary-resolution grayscale frame (downscaled to 32x18 on the fly).
    pub fn push_gray_frame(
        &mut self,
        time_secs: f64,
        gray: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(), RenderError> {
        let thumb = gray_to_thumbnail(gray, width, height);
        self.push_gray_thumb(time_secs, &thumb, None)
    }

    /// Push one arbitrary-resolution RGBA frame (downscaled to 32x18 grayscale on the fly).
    pub fn push_rgba_frame(
        &mut self,
        time_secs: f64,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(), RenderError> {
        let thumb = rgba_to_gray_thumbnail(rgba, width, height);
        self.push_gray_thumb(time_secs, &thumb, None)
    }

    pub fn frame_count(&self) -> usize {
        self.run.frame_count()
    }

    /// Finalize streaming detection and compute shots, flashes, edges, picture changes, and holds.
    pub fn finish(self, options: ShotDetectionOptions) -> Result<ShotDetectionResult, RenderError> {
        let ms = self.started_at.elapsed().as_millis() as u64;
        shots_from_run(&self.run, options, ms)
    }
}

/// Run single-pass FFmpeg `scdet` + 32x18 grayscale pipe shot detection on a video file.
pub fn find_shots_ffmpeg(
    config: &FfmpegPipeConfig,
    file_path: impl AsRef<Path>,
    options: ShotDetectionOptions,
) -> Result<ShotDetectionResult, RenderError> {
    find_shots_telling(config, file_path, options, |_| {})
}

/// [`find_shots_ffmpeg`], telling `looked` how many frames it has seen so far. FFmpeg runs at low
/// priority on [`BACKGROUND_THREADS`]: it decodes every frame of the file.
pub fn find_shots_telling(
    config: &FfmpegPipeConfig,
    file_path: impl AsRef<Path>,
    options: ShotDetectionOptions,
    mut looked: impl FnMut(usize),
) -> Result<ShotDetectionResult, RenderError> {
    let started = Instant::now();
    if let Some(dur) = options.duration
        && dur > options.max_seconds
    {
        return Err(RenderError::Render(format!(
            "too long to look for shots in: it is {} min",
            (dur / 60.0).round() as u64
        )));
    }
    let file_path = file_path.as_ref();
    let (wide, high) = (ClipFlicker::WIDTH, ClipFlicker::HEIGHT);
    let vf = format!(
        "scale={ANALYSIS_WIDTH}:-2,scdet=threshold={SCDET_THRESHOLD},metadata=mode=print:key=lavfi.scd.score,split[a][b];\
         [a]scale={THUMBNAIL_WIDTH}:{THUMBNAIL_HEIGHT}:flags=area,format=gray,format=rgb24,pad={wide}:{THUMBNAIL_HEIGHT}[gray];\
         [b]scale={wide}:{high}:flags=area,format=rgb24[color];[gray][color]vstack"
    );

    let mut command = Command::new(&config.ffmpeg_path);
    lower_priority(&mut command);
    let mut child = command
        .args(["-hide_banner", "-nostdin", "-nostats", "-v", "info"])
        .args(["-filter_threads", "1", "-threads", BACKGROUND_THREADS, "-i"])
        .arg(file_path)
        .args([
            "-map",
            "0:v:0",
            "-an",
            "-sn",
            "-dn",
            "-fps_mode",
            "passthrough",
            "-vf",
            &vf,
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            RenderError::Render(format!("failed to spawn ffmpeg for shot detection: {e}"))
        })?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| RenderError::Render("failed to open ffmpeg stdout".to_string()))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| RenderError::Render("failed to open ffmpeg stderr".to_string()))?;

    let stderr_handle = thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });

    let mut thumbnails = Vec::new();
    let mut flicker = ClipFlicker::default();
    let mut picture = Vec::with_capacity(PIPE_BYTES);
    let mut too_long = false;
    loop {
        picture.clear();
        (&mut stdout)
            .take(PIPE_BYTES as u64)
            .read_to_end(&mut picture)?;
        if picture.len() < PIPE_BYTES {
            break;
        }
        let seen = thumbnails.len() / THUMBNAIL_BYTES;
        if seen == options.max_frames {
            too_long = true;
            let _ = child.kill();
            break;
        }
        let (gray, color) = picture.split_at(PIPE_ROW * THUMBNAIL_HEIGHT);
        for row in gray.as_chunks::<PIPE_ROW>().0 {
            thumbnails.extend(row.iter().step_by(3).take(THUMBNAIL_WIDTH));
        }
        flicker.push(color);
        looked(seen + 1);
    }

    let status = child.wait()?;
    let stderr_text = stderr_handle.join().unwrap_or_default();
    if too_long {
        return Err(RenderError::Render(format!(
            "too long to look for shots in: it has more than {} frames",
            options.max_frames
        )));
    }
    if !status.success() {
        let last = stderr_text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("ffmpeg shot detection failed");
        return Err(RenderError::Render(last.to_string()));
    }

    let (times, scores) = parse_scdet_stderr(&stderr_text);
    let run = ShotRunData {
        times,
        scores,
        thumbnails,
    };
    if run.frame_count() == 0 {
        return Err(RenderError::Render(
            "FFmpeg decoded no frames from this file.".to_string(),
        ));
    }
    let mut found = shots_from_run(&run, options, started.elapsed().as_millis() as u64)?;
    found.flicker = flicker.finish(&run.times);
    Ok(found)
}

/// Parse `frame:N pts:... pts_time:T` and `lavfi.scd.score=S` lines from FFmpeg stderr.
pub fn parse_scdet_stderr(stderr: &str) -> (Vec<f64>, Vec<f64>) {
    let mut times = Vec::new();
    let mut scores = Vec::new();
    for line in stderr.lines() {
        if let Some(pts_idx) = line.find("pts_time:") {
            let rest = &line[pts_idx + "pts_time:".len()..];
            if let Some(tok) = rest.split_whitespace().next()
                && let Ok(t) = tok.parse::<f64>()
            {
                times.push(t);
                scores.push(0.0);
            }
        } else if let Some(sc_idx) = line.find("lavfi.scd.score=") {
            let rest = &line[sc_idx + "lavfi.scd.score=".len()..];
            if let Some(tok) = rest.split_whitespace().next()
                && let Ok(s) = tok.parse::<f64>()
                && let Some(last) = scores.last_mut()
            {
                *last = s;
            }
        }
    }
    (times, scores)
}

// ============================================================================
// Core Shot-Detection Algorithms
// ============================================================================

#[inline]
fn slice_mad(a: &[u8], b: &[u8]) -> f64 {
    let mut total = 0u64;
    for i in 0..THUMBNAIL_BYTES {
        total += a[i].abs_diff(b[i]) as u64;
    }
    total as f64 / THUMBNAIL_BYTES as f64
}

fn mean_difference(thumbnails: &[u8], first: usize, second: usize) -> f64 {
    let a = &thumbnails[first * THUMBNAIL_BYTES..(first + 1) * THUMBNAIL_BYTES];
    let b = &thumbnails[second * THUMBNAIL_BYTES..(second + 1) * THUMBNAIL_BYTES];
    slice_mad(a, b)
}

struct FrameStats {
    brightness: Vec<f64>,
    spread: Vec<f64>,
}

fn compute_frame_stats(thumbnails: &[u8], frames: usize) -> FrameStats {
    let mut brightness = vec![0.0; frames];
    let mut spread = vec![0.0; frames];
    for frame in 0..frames {
        let slice = &thumbnails[frame * THUMBNAIL_BYTES..(frame + 1) * THUMBNAIL_BYTES];
        let mut total = 0.0;
        let mut squares = 0.0;
        for &px in slice {
            let v = px as f64;
            total += v;
            squares += v * v;
        }
        let mean = total / THUMBNAIL_BYTES as f64;
        brightness[frame] = mean;
        spread[frame] = (squares / THUMBNAIL_BYTES as f64 - mean * mean)
            .max(0.0)
            .sqrt();
    }
    FrameStats { brightness, spread }
}

fn frame_correlation(thumbnails: &[u8], stats: &FrameStats, first: usize, second: usize) -> f64 {
    let denom = stats.spread[first] * stats.spread[second];
    if !denom.is_finite() || denom <= 0.0 {
        return 0.0;
    }
    let a = &thumbnails[first * THUMBNAIL_BYTES..(first + 1) * THUMBNAIL_BYTES];
    let b = &thumbnails[second * THUMBNAIL_BYTES..(second + 1) * THUMBNAIL_BYTES];
    let mut total = 0.0;
    for i in 0..THUMBNAIL_BYTES {
        total += a[i] as f64 * b[i] as f64;
    }
    (total / THUMBNAIL_BYTES as f64 - stats.brightness[first] * stats.brightness[second]) / denom
}

fn frame_clock(times: &[f64], frames: usize, duration: Option<f64>) -> (Vec<f64>, f64) {
    let mut steps = Vec::new();
    for i in 1..frames {
        if let (Some(&prev), Some(&cur)) = (times.get(i - 1), times.get(i)) {
            let step = cur - prev;
            if step > 0.0 && step.is_finite() {
                steps.push(step);
            }
        }
    }
    steps.sort_by(|a, b| a.total_cmp(b));
    let usual = if steps.is_empty() {
        1.0 / 30.0
    } else {
        steps[steps.len() / 2]
    };
    let mut clock = vec![0.0; frames + 1];
    for i in 1..frames {
        let step = match (times.get(i - 1), times.get(i)) {
            (Some(&prev), Some(&cur)) if cur > prev && cur.is_finite() && prev.is_finite() => {
                (cur - prev) / usual
            }
            _ => 1.0,
        };
        clock[i] = clock[i - 1] + step;
    }
    let end = match (duration, times.first()) {
        (Some(dur), Some(&t0)) if dur > 0.0 && usual > 0.0 && t0.is_finite() => (dur - t0) / usual,
        _ => 0.0,
    };
    clock[frames] = (clock[frames.saturating_sub(1)] + 1.0).max(end);
    (clock, usual)
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Find candidate cut frame indices from per-frame `scdet` scores, MAD jumps, and black dips.
#[allow(clippy::too_many_arguments)]
pub fn cuts_from_scores(
    scores: &[f64],
    frames: usize,
    mad: &dyn Fn(usize, usize) -> f64,
    brightness: &[f64],
    clock: &[f64],
    flat: &dyn Fn(usize) -> bool,
    alike: &dyn Fn(usize, usize) -> bool,
    drawn: bool,
) -> Vec<usize> {
    let mut cuts = Vec::new();
    let is_dark = |f: usize| brightness[f] <= DARK;

    let shown = |frame: usize, step: isize| -> Option<usize> {
        let mut near = frame as isize;
        while near >= 0
            && (near as usize) < frames
            && (clock[near as usize] - clock[frame]).abs() < FLASH_FRAMES
        {
            if !flat(near as usize) {
                return Some(near as usize);
            }
            near += step;
        }
        None
    };

    let differ = |before: usize, after: usize| -> bool {
        match (shown(before, -1), shown(after, 1)) {
            (Some(a), Some(b)) => !alike(a, b),
            _ => false,
        }
    };

    let mut black_from: Option<usize> = None;
    for frame in 1..frames {
        if !is_dark(frame - 1) {
            black_from = None;
        } else if black_from.is_none() {
            black_from = Some(frame - 1);
        }

        let score = scores.get(frame).copied().unwrap_or(0.0);
        let jump = mad(frame - 1, frame);
        let prev_step = if frame > 1 {
            mad(frame - 2, frame - 1)
        } else {
            0.0
        };
        let next_step = if frame + 1 < frames {
            mad(frame, frame + 1)
        } else {
            0.0
        };
        let around = prev_step.max(next_step).max(0.5);
        let spike = jump >= SPIKE * around;
        let unlike = drawn
            && jump >= UNLIKE_JUMP
            && !is_dark(frame - 1)
            && !is_dark(frame)
            && !alike(frame - 1, frame);

        if score >= SCDET_THRESHOLD || (spike && (score >= LOW_SCORE || unlike)) {
            cuts.push(frame);
        } else if !is_dark(frame)
            && let Some(bf) = black_from
            && bf > 0
            && (clock[frame] - clock[bf] >= 2.0 - EPSILON || differ(bf - 1, frame))
        {
            cuts.push(frame);
        }
    }
    cuts
}

fn flash_end(
    cut: usize,
    frames: usize,
    mad: &dyn Fn(usize, usize) -> f64,
    clock: &[f64],
    flash_like: &dyn Fn(usize, usize, usize) -> bool,
) -> Option<usize> {
    if cut < 1 {
        return None;
    }
    let before = cut - 1;
    let jump = mad(before, cut);
    let mut frame = cut + 1;
    while frame < frames && clock[frame] - clock[cut] < FLASH_FRAMES - EPSILON {
        let apart = mad(before, frame);
        if 2.0 * apart < jump {
            let span = frame - before;
            let motion = mad(before.saturating_sub(span), before)
                .min(mad(frame, (frame + span).min(frames - 1)));
            if apart <= SAME_MOTION * motion + SAME_SLACK {
                if clock[frame] - clock[cut] < MIN_SHOT_FRAMES - EPSILON {
                    return Some(frame);
                }
                if (cut..frame).all(|inside| flash_like(inside, before, frame)) {
                    return Some(frame);
                }
                return None;
            }
        }
        frame += 1;
    }
    None
}

/// Merge flash cuts and too-short shot slivers into final shot start frame indices.
pub fn shots_from_cuts(
    cuts: &[usize],
    frames: usize,
    mad: &dyn Fn(usize, usize) -> f64,
    clock: &[f64],
    flash_like: &dyn Fn(usize, usize, usize) -> bool,
    min_shot_frames: f64,
) -> (Vec<usize>, Vec<(usize, usize)>) {
    let mut kept = Vec::new();
    let mut flash_spans = Vec::new();

    let seam_end = |index: usize| -> Option<usize> {
        let cut = cuts[index];
        let mut end = None;
        let mut inside = cut;
        let mut next = index + 1;
        while next < cuts.len() && clock[cuts[next]] - clock[cut] < MIN_SHOT_FRAMES - EPSILON {
            while inside < cuts[next] {
                if !flash_like(inside, cut - 1, cuts[next]) {
                    return end;
                }
                inside += 1;
            }
            end = Some(next);
            next += 1;
        }
        end
    };

    let mut index = 0usize;
    while index < cuts.len() {
        let cut = cuts[index];
        if let Some(back) = flash_end(cut, frames, mad, clock, flash_like) {
            flash_spans.push((cut, back));
            while index + 1 < cuts.len() && cuts[index + 1] <= back {
                index += 1;
            }
        } else {
            kept.push(cut);
            if min_shot_frames < MIN_SHOT_FRAMES
                && cut > 0
                && let Some(seam) = seam_end(index)
            {
                flash_spans.push((cut, cuts[seam]));
                index = seam;
            }
        }
        index += 1;
    }

    let is_long = |from: usize, to: usize| clock[to] - clock[from] >= min_shot_frames - EPSILON;
    let mut starts = vec![0usize];
    for cut in kept {
        if let Some(&last) = starts.last()
            && is_long(last, cut)
        {
            starts.push(cut);
        }
    }
    if starts.len() > 1
        && let Some(&last) = starts.last()
        && !is_long(last, frames)
    {
        starts.pop();
    }
    (starts, flash_spans)
}

fn compute_shot_edges(
    cuts: &[usize],
    starts: &[usize],
    frames: usize,
    clock: &[f64],
    flashes: &[(usize, usize)],
    apart: &dyn Fn(usize, usize) -> bool,
) -> Vec<(usize, usize)> {
    let in_flash = |cut: usize| flashes.iter().any(|&(a, b)| cut >= a && cut <= b);
    let away = |from: usize, to: usize, body: usize| (from..to).all(|f| apart(f, body));
    starts
        .iter()
        .enumerate()
        .map(|(idx, &start)| {
            let next = starts.get(idx + 1).copied().unwrap_or(frames);
            let mut head = 0usize;
            let mut tail = 0usize;
            for &cut in cuts {
                if cut <= start || cut >= next || in_flash(cut) {
                    continue;
                }
                if clock[cut] - clock[start] < MIN_SHOT_FRAMES - EPSILON {
                    if away(start, cut, cut) {
                        head = cut - start;
                    }
                } else if clock[next] - clock[cut] < MIN_SHOT_FRAMES - EPSILON
                    && tail == 0
                    && away(cut, next, cut - 1)
                {
                    tail = next - cut;
                }
            }
            if next.saturating_sub(start).saturating_sub(head + tail) < MIN_SHOT_FRAMES as usize {
                (0, 0)
            } else {
                (head, tail)
            }
        })
        .collect()
}

fn shot_residual_alike(
    thumbnails: &[u8],
    start: usize,
    next: usize,
) -> impl Fn(usize, usize) -> bool + '_ {
    let mut average = [0.0f64; THUMBNAIL_BYTES];
    let count = next.saturating_sub(start).max(1) as f64;
    for frame in start..next {
        let slice = &thumbnails[frame * THUMBNAIL_BYTES..(frame + 1) * THUMBNAIL_BYTES];
        for i in 0..THUMBNAIL_BYTES {
            average[i] += slice[i] as f64 / count;
        }
    }
    move |first: usize, second: usize| {
        let residual = |frame: usize| -> ([f64; THUMBNAIL_BYTES], f64) {
            let slice = &thumbnails[frame * THUMBNAIL_BYTES..(frame + 1) * THUMBNAIL_BYTES];
            let mut vals = [0.0f64; THUMBNAIL_BYTES];
            let mut mean = 0.0;
            for i in 0..THUMBNAIL_BYTES {
                vals[i] = slice[i] as f64 - average[i];
                mean += vals[i] / THUMBNAIL_BYTES as f64;
            }
            let mut squares = 0.0;
            for v in &mut vals {
                *v -= mean;
                squares += *v * *v;
            }
            (vals, squares.sqrt())
        };
        let (a, sa) = residual(first);
        let (b, sb) = residual(second);
        if !(sa > 0.0 && sb > 0.0) {
            return true;
        }
        let mut total = 0.0;
        for i in 0..THUMBNAIL_BYTES {
            total += a[i] * b[i];
        }
        total / (sa * sb) >= ALIKE
    }
}

fn compute_picture_changes(
    starts: &[usize],
    frames: usize,
    thumbnails: &[u8],
    stats: &FrameStats,
    mad: &dyn Fn(usize, usize) -> f64,
    flat: &dyn Fn(usize) -> bool,
    alike: &dyn Fn(usize, usize) -> bool,
) -> Vec<Vec<usize>> {
    starts
        .iter()
        .enumerate()
        .map(|(idx, &start)| {
            let next = starts.get(idx + 1).copied().unwrap_or(frames);
            let mut spreads: Vec<f64> = (start..next).map(|f| stats.spread[f]).collect();
            spreads.sort_by(|a, b| a.total_cmp(b));
            let dim = spreads.get(spreads.len() / 2).copied().unwrap_or(0.0) < DIM_SPREAD;
            let residual_fn = dim.then(|| shot_residual_alike(thumbnails, start, next));

            let mut steps = Vec::new();
            for frame in (start + 1)..next {
                let s = mad(frame - 1, frame);
                if s > HOLD_DIFF {
                    steps.push(s);
                }
            }
            if steps.is_empty() {
                return Vec::new();
            }
            steps.sort_by(|a, b| a.total_cmp(b));
            let usual = steps[steps.len() / 3];
            let mut changes = Vec::new();
            let mut last = if flat(start) { None } else { Some(start) };
            for frame in (start + 1)..next {
                if flat(frame) {
                    continue;
                }
                if let Some(prev) = last {
                    let same_res = residual_fn.as_ref().is_none_or(|f| f(prev, frame));
                    if !(alike(prev, frame) && same_res) && mad(prev, frame) >= SPIKE * usual {
                        changes.push(frame);
                    }
                }
                last = Some(frame);
            }
            changes
        })
        .collect()
}

fn hold_limit(from: usize, to: usize, mad: &dyn Fn(usize, usize) -> f64) -> f64 {
    let mut moving = Vec::new();
    for frame in (from + 1)..to {
        let change = mad(frame - 1, frame);
        if change > HOLD_DIFF {
            moving.push(change);
        }
    }
    moving.sort_by(|a, b| a.total_cmp(b));
    let mut limit = HOLD_DIFF;
    let mut gap = 0.0;
    for i in 0..moving.len().saturating_sub(1) {
        if moving[i] > DRIFT_MAX {
            break;
        }
        let ratio = moving[i + 1] / moving[i];
        if ratio >= DRIFT_GAP && ratio > gap {
            limit = moving[i];
            gap = ratio;
        }
    }
    if (limit - HOLD_DIFF).abs() < 1e-12 {
        return limit;
    }
    let mut runs = Vec::new();
    let mut start = from;
    for frame in (from + 1)..=to {
        if frame < to && mad(frame - 1, frame) <= limit {
            continue;
        }
        runs.push(frame - start);
        start = frame;
    }
    runs.sort_unstable();
    let usual = runs.get(runs.len() / 2).copied().unwrap_or(1);
    if (2..=STEP_FRAMES).contains(&usual) {
        limit
    } else {
        HOLD_DIFF
    }
}

/// Analyze held frames, drawing cadence (1s/2s/3s/4s), camera drift, and still poses.
pub fn compute_hold_pattern(
    frames: usize,
    mad: &dyn Fn(usize, usize) -> f64,
    times: &[f64],
    length: f64,
    starts: &[usize],
) -> HoldPattern {
    let mut limits = vec![HOLD_DIFF; frames + 1];
    let mut drift = 0.0f64;
    for (idx, &from) in starts.iter().enumerate() {
        let to = starts.get(idx + 1).copied().unwrap_or(frames);
        let limit = hold_limit(from, to, mad);
        if limit > HOLD_DIFF {
            for entry in &mut limits[(from + 1).min(frames)..to.min(frames)] {
                *entry = limit;
            }
            drift = drift.max(limit);
        }
    }

    let mut runs = Vec::new();
    let mut start = 0usize;
    for (frame, &limit) in limits.iter().enumerate().take(frames).skip(1) {
        if mad(frame - 1, frame) <= limit {
            continue;
        }
        runs.push((start, frame));
        start = frame;
    }
    if frames > 0 {
        runs.push((start, frames));
    }
    let repeated = if frames > 1 {
        (frames - runs.len()) as f64 / (frames - 1) as f64
    } else {
        0.0
    };
    let mut steps: Vec<usize> = runs
        .iter()
        .map(|&(a, b)| b - a)
        .filter(|&c| c <= STEP_FRAMES)
        .collect();
    steps.sort_unstable();
    let usual_hold = steps.get(steps.len() / 2).copied().unwrap_or(1);
    let time_of = |f: usize| -> f64 {
        if f < frames {
            times.get(f).copied().unwrap_or(0.0)
        } else {
            length
        }
    };
    let stills: Vec<TimeSpan> = runs
        .iter()
        .filter(|&&(a, b)| time_of(b) - time_of(a) >= STILL_POSE - 1e-6)
        .take(MOST_STILLS)
        .map(|&(a, b)| TimeSpan {
            start: round3(if a == 0 { 0.0 } else { time_of(a) }),
            end: round3(time_of(b)),
        })
        .collect();

    HoldPattern {
        repeated: round2(repeated),
        frames: usual_hold,
        stills,
        drift: (drift > 0.0).then(|| round2(drift)),
    }
}

/// Complete shot segmentation from collected `ShotRunData`.
pub fn shots_from_run(
    run: &ShotRunData,
    options: ShotDetectionOptions,
    elapsed_ms: u64,
) -> Result<ShotDetectionResult, RenderError> {
    let frames = run.frame_count();
    if frames == 0 {
        return Err(RenderError::Render(
            "no frames for shot detection".to_string(),
        ));
    }

    let (clock, usual_step) = frame_clock(&run.times, frames, options.duration);
    let fps = if usual_step > 0.0 {
        round3(1.0 / usual_step)
    } else {
        30.0
    };
    let length = options.duration.filter(|&d| d > 0.0).unwrap_or_else(|| {
        run.times
            .last()
            .map(|&t| t + usual_step)
            .unwrap_or(frames as f64 / fps)
    });

    let stats = compute_frame_stats(&run.thumbnails, frames);
    let mad = |a: usize, b: usize| mean_difference(&run.thumbnails, a, b);
    let flat = |f: usize| stats.spread[f] <= FLAT;
    let alike = |a: usize, b: usize| frame_correlation(&run.thumbnails, &stats, a, b) >= ALIKE;
    let flash_like =
        |f: usize, before: usize, after: usize| flat(f) || alike(f, before) || alike(f, after);

    // Initial hold check to decide if footage is drawn (on 2s/3s/4s).
    let initial_holds = compute_hold_pattern(frames, &mad, &run.times, length, &[0]);
    let drawn = initial_holds.frames >= 2;

    let cuts = cuts_from_scores(
        &run.scores,
        frames,
        &mad,
        &stats.brightness,
        &clock,
        &flat,
        &alike,
        drawn,
    );
    let (starts, flash_frame_spans) = shots_from_cuts(
        &cuts,
        frames,
        &mad,
        &clock,
        &flash_like,
        options.min_shot_frames,
    );

    let apart = |f: usize, body: usize| !alike(f, body);
    let edges = compute_shot_edges(&cuts, &starts, frames, &clock, &flash_frame_spans, &apart);
    let changes = compute_picture_changes(
        &starts,
        frames,
        &run.thumbnails,
        &stats,
        &mad,
        &flat,
        &alike,
    );
    let holds = compute_hold_pattern(frames, &mad, &run.times, length, &starts);

    let time_of = |f: usize| -> f64 {
        if f == 0 {
            0.0
        } else if f < frames {
            run.times.get(f).copied().unwrap_or(f as f64 * usual_step)
        } else {
            length
        }
    };

    let shots: Vec<DetectedShot> = starts
        .iter()
        .enumerate()
        .map(|(idx, &start_frame)| {
            let end_frame = starts.get(idx + 1).copied().unwrap_or(frames);
            let (head, tail) = edges[idx];
            DetectedShot {
                start: round3(time_of(start_frame)),
                end: round3(time_of(end_frame)),
                start_frame,
                end_frame,
                head_edge_frames: head,
                tail_edge_frames: tail,
                picture_changes: changes[idx].iter().map(|&f| round3(time_of(f))).collect(),
            }
        })
        .collect();

    let flashes: Vec<TimeSpan> = flash_frame_spans
        .iter()
        .map(|&(a, b)| TimeSpan {
            start: round3(time_of(a)),
            end: round3(time_of(b)),
        })
        .collect();

    let found = ShotDetectionStats {
        version: SHOTS_VERSION,
        frames,
        cuts: shots.len().saturating_sub(1),
        flashes: flashes.len(),
        ms: elapsed_ms,
    };

    Ok(ShotDetectionResult {
        shots,
        flashes,
        found,
        holds,
        fps,
        flicker: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern_thumb(seed: u8, mode: u8) -> [u8; THUMBNAIL_BYTES] {
        let mut out = [0u8; THUMBNAIL_BYTES];
        for y in 0..THUMBNAIL_HEIGHT {
            for x in 0..THUMBNAIL_WIDTH {
                let v = match mode {
                    0 => ((x * 7 + y * 3 + seed as usize) % 200 + 30) as u8, // shot A diagonal stripes
                    1 => ((y * 13 + (THUMBNAIL_WIDTH - x) * 5 + seed as usize) % 220 + 20) as u8, // shot B
                    2 => 250u8,                                             // white flash
                    _ => (((x ^ y) * 11 + seed as usize) % 210 + 25) as u8, // shot C checkerboard
                };
                out[y * THUMBNAIL_WIDTH + x] = v;
            }
        }
        out
    }

    #[test]
    fn streaming_detector_finds_hard_cuts_and_merges_flashes_and_slivers() {
        let mut det = StreamingShotDetector::new(1000);
        let fps = 30.0;

        // 0..15: Shot A (with a 2-frame white flash at frames 6..8 that must be merged!)
        for f in 0..15 {
            let thumb = if f == 6 || f == 7 {
                pattern_thumb(0, 2)
            } else {
                pattern_thumb(0, 0)
            };
            det.push_gray_thumb(f as f64 / fps, &thumb, None).unwrap();
        }
        // 15..30: Shot B
        for f in 15..30 {
            det.push_gray_thumb(f as f64 / fps, &pattern_thumb(0, 1), None)
                .unwrap();
        }
        // 30..33: 3-frame sliver of Shot C at the end (must merge into Shot B because < MIN_SHOT_FRAMES)
        for f in 30..33 {
            det.push_gray_thumb(f as f64 / fps, &pattern_thumb(0, 3), None)
                .unwrap();
        }

        let res = det
            .finish(ShotDetectionOptions {
                duration: Some(33.0 / fps),
                ..Default::default()
            })
            .unwrap();

        assert_eq!(res.found.version, SHOTS_VERSION);
        assert_eq!(res.found.frames, 33);
        assert_eq!(res.shots.len(), 2, "expected 2 shots, got {:?}", res.shots);
        assert_eq!(res.shots[0].start_frame, 0);
        assert_eq!(res.shots[0].end_frame, 15);
        assert_eq!(res.shots[1].start_frame, 15);
        assert_eq!(res.shots[1].end_frame, 33);
        assert_eq!(res.flashes.len(), 1, "expected 1 merged flash");
    }

    #[test]
    fn parses_scdet_stderr_lines() {
        let log = "\
            [Parsed_metadata_2 @ 0x1] frame:0    pts:0      pts_time:0\n\
            [Parsed_metadata_2 @ 0x1] lavfi.scd.score=0.000\n\
            [Parsed_metadata_2 @ 0x1] frame:1    pts:1000   pts_time:0.033333\n\
            [Parsed_metadata_2 @ 0x1] lavfi.scd.score=24.512\n";
        let (times, scores) = parse_scdet_stderr(log);
        assert_eq!(times.len(), 2);
        assert!((times[1] - 0.033333).abs() < 1e-6);
        assert!((scores[1] - 24.512).abs() < 1e-6);
    }
}
