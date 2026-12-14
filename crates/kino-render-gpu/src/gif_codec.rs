//! In-process GIF frame decoder (`gif 0.14` with bounded RGBA LRU ring) and linked
//! `gifski 1.34` crate encoder (zero temp PNG files, zero `gifski` CLI spawns).

use std::fs::{self, File};
use std::io::{BufWriter, Cursor, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use gif::{ColorOutput, DecodeOptions, DisposalMethod};
use gifski::collector::{ImgVec, RGBA8};
use gifski::progress::ProgressReporter;
use lru::LruCache;
use serde::{Deserialize, Serialize};

use crate::RenderError;
use crate::ffmpeg_pipe::{FrameRenderer, RgbaFrameBuffer};

/// Default maximum frames retained in a GIF decoder's RGBA LRU ring.
pub const DEFAULT_GIF_LRU_FRAMES: usize = 32;
/// Default maximum RGBA bytes retained in a GIF decoder's LRU ring (64 MiB).
pub const DEFAULT_GIF_LRU_BYTES: usize = 64 * 1024 * 1024;

/// Metadata about a decoded GIF animation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GifInfo {
    pub width: u32,
    pub height: u32,
    pub frame_count: usize,
    pub duration_secs: f64,
    pub frame_delays_secs: Vec<f64>,
    pub frame_starts_secs: Vec<f64>,
    pub infinite_loop: bool,
}

/// Bounded RGBA LRU ring cache for decoded GIF frames.
#[derive(Debug)]
pub struct GifFrameRing {
    cache: LruCache<usize, Arc<RgbaFrameBuffer>>,
    current_bytes: usize,
    max_bytes: usize,
}

impl GifFrameRing {
    pub fn new(max_frames: usize, max_bytes: usize) -> Self {
        let cap = NonZeroUsize::new(max_frames.max(1)).expect("non-zero capacity");
        Self {
            cache: LruCache::new(cap),
            current_bytes: 0,
            max_bytes: max_bytes.max(1024),
        }
    }

    pub fn get(&mut self, index: usize) -> Option<Arc<RgbaFrameBuffer>> {
        self.cache.get(&index).cloned()
    }

    pub fn put(&mut self, index: usize, frame: Arc<RgbaFrameBuffer>) {
        let bytes = frame.byte_len();
        if bytes > self.max_bytes {
            return;
        }
        if let Some(prev) = self.cache.pop(&index) {
            self.current_bytes = self.current_bytes.saturating_sub(prev.byte_len());
        }
        while self.current_bytes + bytes > self.max_bytes {
            if let Some((_, evicted)) = self.cache.pop_lru() {
                self.current_bytes = self.current_bytes.saturating_sub(evicted.byte_len());
            } else {
                break;
            }
        }
        if let Some((_, evicted)) = self.cache.push(index, frame) {
            self.current_bytes = self.current_bytes.saturating_sub(evicted.byte_len());
        }
        self.current_bytes += bytes;
    }

    pub fn len(&self) -> usize {
        self.cache.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }

    pub fn bytes_used(&self) -> usize {
        self.current_bytes
    }

    pub fn clear(&mut self) {
        self.cache.clear();
        self.current_bytes = 0;
    }
}

/// In-process GIF decoder using `gif 0.14` with proper disposal compositing and a bounded
/// RGBA LRU ring so playback and scrubbing reuse recent frames without unbounded RAM.
pub struct GifDecoder {
    bytes: Arc<[u8]>,
    info: GifInfo,
    ring: GifFrameRing,
}

impl GifDecoder {
    /// Load a GIF from disk and inspect its frame timing table.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, RenderError> {
        let data = fs::read(path)?;
        Self::from_bytes(data, DEFAULT_GIF_LRU_FRAMES, DEFAULT_GIF_LRU_BYTES)
    }

    /// Load a GIF from in-memory bytes with custom LRU ring bounds.
    pub fn from_bytes(
        bytes: impl Into<Arc<[u8]>>,
        max_lru_frames: usize,
        max_lru_bytes: usize,
    ) -> Result<Self, RenderError> {
        let bytes: Arc<[u8]> = bytes.into();
        let info = probe_gif_bytes(&bytes)?;
        Ok(Self {
            bytes,
            info,
            ring: GifFrameRing::new(max_lru_frames, max_lru_bytes),
        })
    }

    pub fn info(&self) -> &GifInfo {
        &self.info
    }

    pub fn cache_len(&self) -> usize {
        self.ring.len()
    }

    pub fn cache_bytes(&self) -> usize {
        self.ring.bytes_used()
    }

    /// Resolve a timestamp in seconds to a frame index (wrapping when `infinite_loop` is true).
    pub fn frame_index_at_time(&self, time_secs: f64) -> usize {
        if self.info.frame_count <= 1 || self.info.duration_secs <= 0.0 {
            return 0;
        }
        let t = if time_secs <= 0.0 {
            0.0
        } else if self.info.infinite_loop {
            time_secs % self.info.duration_secs
        } else {
            time_secs.min(self.info.duration_secs - 1e-6).max(0.0)
        };
        match self
            .info
            .frame_starts_secs
            .binary_search_by(|s| s.total_cmp(&t))
        {
            Ok(idx) => idx.min(self.info.frame_count - 1),
            Err(ins) => ins.saturating_sub(1).min(self.info.frame_count - 1),
        }
    }

    /// Decode and composite the RGBA frame at `target_index`, hitting the LRU ring when cached.
    pub fn decode_frame(&mut self, target_index: usize) -> Result<Arc<RgbaFrameBuffer>, RenderError> {
        if self.info.frame_count == 0 {
            return Err(RenderError::Render("GIF contains no frames".to_string()));
        }
        let target_index = target_index.min(self.info.frame_count - 1);
        if let Some(hit) = self.ring.get(target_index) {
            return Ok(hit);
        }

        // Decode from start up to target_index, populating the ring with recent frames near target.
        let mut opts = DecodeOptions::new();
        opts.set_color_output(ColorOutput::RGBA);
        let mut decoder = opts
            .read_info(Cursor::new(self.bytes.as_ref()))
            .map_err(|e| RenderError::Render(format!("GIF decode header error: {e}")))?;

        let canvas_w = decoder.width() as usize;
        let canvas_h = decoder.height() as usize;
        let mut canvas = vec![0u8; canvas_w * canvas_h * 4];
        let mut previous = Vec::new();
        let mut current_idx = 0usize;
        let cache_window_start = target_index.saturating_sub(4);

        while let Some(frame) = decoder
            .read_next_frame()
            .map_err(|e| RenderError::Render(format!("GIF decode frame error: {e}")))?
        {
            if frame.dispose == DisposalMethod::Previous {
                previous.clone_from(&canvas);
            }
            composite_gif_frame(&mut canvas, canvas_w, canvas_h, frame);

            if current_idx >= cache_window_start && current_idx <= target_index {
                let buf = Arc::new(RgbaFrameBuffer {
                    width: canvas_w as u32,
                    height: canvas_h as u32,
                    data: canvas.clone(),
                });
                self.ring.put(current_idx, Arc::clone(&buf));
                if current_idx == target_index {
                    return Ok(buf);
                }
            }

            apply_gif_disposal(&mut canvas, &previous, canvas_w, canvas_h, frame);
            current_idx += 1;
        }

        Err(RenderError::Render(format!(
            "GIF frame index {target_index} out of bounds"
        )))
    }

    /// Decode and composite the RGBA frame active at `time_secs`.
    pub fn decode_frame_at_time(
        &mut self,
        time_secs: f64,
    ) -> Result<Arc<RgbaFrameBuffer>, RenderError> {
        let idx = self.frame_index_at_time(time_secs);
        self.decode_frame(idx)
    }

    /// Decode every composited RGBA frame of the GIF in order.
    pub fn decode_all_frames(&self) -> Result<Vec<RgbaFrameBuffer>, RenderError> {
        let mut opts = DecodeOptions::new();
        opts.set_color_output(ColorOutput::RGBA);
        let mut decoder = opts
            .read_info(Cursor::new(self.bytes.as_ref()))
            .map_err(|e| RenderError::Render(format!("GIF decode header error: {e}")))?;

        let canvas_w = decoder.width() as usize;
        let canvas_h = decoder.height() as usize;
        let mut canvas = vec![0u8; canvas_w * canvas_h * 4];
        let mut previous = Vec::new();
        let mut out = Vec::with_capacity(self.info.frame_count);

        while let Some(frame) = decoder
            .read_next_frame()
            .map_err(|e| RenderError::Render(format!("GIF decode frame error: {e}")))?
        {
            if frame.dispose == DisposalMethod::Previous {
                previous.clone_from(&canvas);
            }
            composite_gif_frame(&mut canvas, canvas_w, canvas_h, frame);
            out.push(RgbaFrameBuffer {
                width: canvas_w as u32,
                height: canvas_h as u32,
                data: canvas.clone(),
            });
            apply_gif_disposal(&mut canvas, &previous, canvas_w, canvas_h, frame);
        }
        Ok(out)
    }
}

/// Probe GIF dimensions, frame count, and per-frame delays without storing pixels.
pub fn probe_gif_bytes(bytes: &[u8]) -> Result<GifInfo, RenderError> {
    let mut opts = DecodeOptions::new();
    opts.set_color_output(ColorOutput::Indexed);
    let mut decoder = opts
        .read_info(Cursor::new(bytes))
        .map_err(|e| RenderError::Render(format!("GIF probe error: {e}")))?;
    let width = decoder.width() as u32;
    let height = decoder.height() as u32;
    let infinite_loop = matches!(decoder.repeat(), gif::Repeat::Infinite);

    let mut delays = Vec::new();
    let mut starts = Vec::new();
    let mut elapsed = 0.0;
    while let Some(frame) = decoder
        .read_next_frame()
        .map_err(|e| RenderError::Render(format!("GIF probe frame error: {e}")))?
    {
        starts.push(elapsed);
        // GIF delay is in 1/100s; browsers clamp 0cs to 100ms (0.1s).
        let secs = if frame.delay == 0 {
            0.1
        } else {
            frame.delay as f64 / 100.0
        };
        delays.push(secs);
        elapsed += secs;
    }

    Ok(GifInfo {
        width,
        height,
        frame_count: delays.len(),
        duration_secs: elapsed,
        frame_delays_secs: delays,
        frame_starts_secs: starts,
        infinite_loop,
    })
}

fn composite_gif_frame(
    canvas: &mut [u8],
    canvas_w: usize,
    canvas_h: usize,
    frame: &gif::Frame<'_>,
) {
    let fw = frame.width as usize;
    let fh = frame.height as usize;
    let left = frame.left as usize;
    let top = frame.top as usize;
    let src = frame.buffer.as_ref();
    for y in 0..fh {
        let cy = top + y;
        if cy >= canvas_h {
            break;
        }
        for x in 0..fw {
            let cx = left + x;
            if cx >= canvas_w {
                break;
            }
            let si = (y * fw + x) * 4;
            if si + 4 > src.len() {
                continue;
            }
            let alpha = src[si + 3];
            if alpha == 0 {
                continue;
            }
            let di = (cy * canvas_w + cx) * 4;
            canvas[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
}

fn apply_gif_disposal(
    canvas: &mut [u8],
    previous: &[u8],
    canvas_w: usize,
    canvas_h: usize,
    frame: &gif::Frame<'_>,
) {
    match frame.dispose {
        DisposalMethod::Background => {
            let fw = frame.width as usize;
            let fh = frame.height as usize;
            let left = frame.left as usize;
            let top = frame.top as usize;
            for y in 0..fh {
                let cy = top + y;
                if cy >= canvas_h {
                    break;
                }
                for x in 0..fw {
                    let cx = left + x;
                    if cx >= canvas_w {
                        break;
                    }
                    let di = (cy * canvas_w + cx) * 4;
                    canvas[di..di + 4].fill(0);
                }
            }
        }
        DisposalMethod::Previous => {
            if previous.len() == canvas.len() {
                canvas.copy_from_slice(previous);
            }
        }
        DisposalMethod::Keep | DisposalMethod::Any => {}
    }
}

// ============================================================================
// In-Process Linked `gifski 1.34` Encoder (Zero Temp PNGs, Zero CLI Spawns)
// ============================================================================

/// Encoding configuration for in-process `gifski` GIF creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GifEncodeOptions {
    /// Quality from 1 to 100 (default 90).
    pub quality: u8,
    /// Faster quantization at slightly lower quality.
    pub fast: bool,
    /// Infinite loop when `true`, play once (`Finite(0)`) when `false`.
    pub loop_playback: bool,
}

impl Default for GifEncodeOptions {
    fn default() -> Self {
        Self {
            quality: 90,
            fast: false,
            loop_playback: true,
        }
    }
}

/// Summary returned after encoding a GIF with `gifski`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GifEncodeStats {
    pub output_path: Option<PathBuf>,
    pub frames_encoded: usize,
    pub size_bytes: u64,
}

struct AtomicProgressReporter<'a> {
    done_frames: usize,
    cancel: Option<&'a AtomicBool>,
    on_frame: Option<&'a mut (dyn FnMut(usize) + Send)>,
}

impl ProgressReporter for AtomicProgressReporter<'_> {
    fn increase(&mut self) -> bool {
        self.done_frames += 1;
        if let Some(cb) = self.on_frame.as_deref_mut() {
            cb(self.done_frames);
        }
        !self
            .cancel
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    fn done(&mut self, _msg: &str) {}
}

fn rgba_buffer_to_imgvec(frame: &RgbaFrameBuffer) -> ImgVec<RGBA8> {
    let pixels: Vec<RGBA8> = frame
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| RGBA8::new(c[0], c[1], c[2], c[3]))
        .collect();
    ImgVec::new(pixels, frame.width as usize, frame.height as usize)
}

/// Encode pre-rendered RGBA frames directly into any `Write` sink using linked `gifski 1.34`.
/// Writes zero temporary PNGs and spawns zero external processes.
pub fn encode_gif_to_writer<W: Write + Send>(
    width: u32,
    height: u32,
    fps: f64,
    frames: &[RgbaFrameBuffer],
    options: GifEncodeOptions,
    writer_sink: W,
    cancel: Option<&AtomicBool>,
) -> Result<GifEncodeStats, RenderError> {
    if frames.is_empty() {
        return Err(RenderError::Render(
            "cannot encode GIF with zero frames".to_string(),
        ));
    }
    if width == 0 || height == 0 || !(fps.is_finite() && fps > 0.0) {
        return Err(RenderError::Render(
            "GIF encode requires positive width, height, and fps".to_string(),
        ));
    }

    let settings = gifski::Settings {
        width: Some(width),
        height: Some(height),
        quality: options.quality.clamp(1, 100),
        fast: options.fast,
        repeat: if options.loop_playback {
            gifski::Repeat::Infinite
        } else {
            gifski::Repeat::Finite(0)
        },
    };
    let (collector, gif_writer) = gifski::new(settings)
        .map_err(|e| RenderError::Render(format!("gifski init error: {e}")))?;

    let mut counting = CountingWriter::new(writer_sink);
    let mut reporter = AtomicProgressReporter {
        done_frames: 0,
        cancel,
        on_frame: None,
    };

    let result: Result<(), RenderError> = thread::scope(|scope| {
        let feeder = scope.spawn(move || -> Result<(), RenderError> {
            for (idx, frame) in frames.iter().enumerate() {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return Err(RenderError::Render("GIF encode cancelled".to_string()));
                }
                if frame.width != width || frame.height != height {
                    return Err(RenderError::Render(format!(
                        "GIF frame {idx} dimension mismatch: expected {width}x{height}, got {}x{}",
                        frame.width, frame.height
                    )));
                }
                let pts = idx as f64 / fps;
                let img = rgba_buffer_to_imgvec(frame);
                collector
                    .add_frame_rgba(idx, img, pts)
                    .map_err(|e| RenderError::Render(format!("gifski add_frame error: {e}")))?;
            }
            drop(collector);
            Ok(())
        });

        let write_res = gif_writer
            .write(&mut counting, &mut reporter)
            .map_err(|e| RenderError::Render(format!("gifski write error: {e}")));
        let feed_res = feeder
            .join()
            .map_err(|_| RenderError::Render("gifski feeder thread panicked".to_string()))?;
        feed_res?;
        write_res
    });

    result?;
    Ok(GifEncodeStats {
        output_path: None,
        frames_encoded: frames.len(),
        size_bytes: counting.bytes_written,
    })
}

/// Stream frames directly from a `FrameRenderer` into linked `gifski 1.34` and write to `output_path`.
/// Uses bounded in-flight memory (frames are rendered and fed one at a time while `gifski` encodes).
#[allow(clippy::too_many_arguments)]
pub fn encode_gif_streaming<R, F>(
    width: u32,
    height: u32,
    fps: f64,
    frame_times: &[f64],
    options: GifEncodeOptions,
    output_path: impl AsRef<Path>,
    cancel: Option<&AtomicBool>,
    renderer: &mut R,
    mut on_progress: F,
) -> Result<GifEncodeStats, RenderError>
where
    R: FrameRenderer + Send,
    F: FnMut(usize, usize),
{
    if frame_times.is_empty() {
        return Err(RenderError::Render(
            "cannot encode GIF with zero frame times".to_string(),
        ));
    }
    if width == 0 || height == 0 || !(fps.is_finite() && fps > 0.0) {
        return Err(RenderError::Render(
            "GIF encode requires positive width, height, and fps".to_string(),
        ));
    }
    let output_path = output_path.as_ref();
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let settings = gifski::Settings {
        width: Some(width),
        height: Some(height),
        quality: options.quality.clamp(1, 100),
        fast: options.fast,
        repeat: if options.loop_playback {
            gifski::Repeat::Infinite
        } else {
            gifski::Repeat::Finite(0)
        },
    };
    let (collector, gif_writer) = gifski::new(settings)
        .map_err(|e| RenderError::Render(format!("gifski init error: {e}")))?;

    let tmp_path = output_path.with_extension("gif.part");
    let file = File::create(&tmp_path)?;
    let mut buffered = CountingWriter::new(BufWriter::new(file));
    let total = frame_times.len();

    let encode_result: Result<(), RenderError> = thread::scope(|scope| {
        // Run gifski writer on worker thread so renderer runs cleanly on caller thread.
        let writer_handle = scope.spawn(move || -> Result<u64, RenderError> {
            let mut reporter = AtomicProgressReporter {
                done_frames: 0,
                cancel,
                on_frame: None,
            };
            gif_writer
                .write(&mut buffered, &mut reporter)
                .map_err(|e| RenderError::Render(format!("gifski write error: {e}")))?;
            buffered.flush()?;
            Ok(buffered.bytes_written)
        });

        let mut render_err: Option<RenderError> = None;
        for (idx, &t) in frame_times.iter().enumerate() {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                render_err = Some(RenderError::Render("GIF encode cancelled".to_string()));
                break;
            }
            match renderer.render_frame(t, width, height) {
                Ok(frame) => {
                    let pts = idx as f64 / fps;
                    let img = rgba_buffer_to_imgvec(&frame);
                    if let Err(e) = collector.add_frame_rgba(idx, img, pts) {
                        render_err = Some(RenderError::Render(format!(
                            "gifski add_frame error: {e}"
                        )));
                        break;
                    }
                    on_progress(idx + 1, total);
                }
                Err(e) => {
                    render_err = Some(e);
                    break;
                }
            }
        }
        drop(collector);

        let writer_res = writer_handle
            .join()
            .map_err(|_| RenderError::Render("gifski writer thread panicked".to_string()))?;
        if let Some(err) = render_err {
            return Err(err);
        }
        writer_res.map(|_| ())
    });

    if let Err(err) = encode_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    fs::rename(&tmp_path, output_path)?;
    let size_bytes = fs::metadata(output_path).map(|m| m.len()).unwrap_or(0);
    Ok(GifEncodeStats {
        output_path: Some(output_path.to_path_buf()),
        frames_encoded: total,
        size_bytes,
    })
}

struct CountingWriter<W> {
    inner: W,
    bytes_written: u64,
}

impl<W> CountingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            bytes_written: 0,
        }
    }
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.bytes_written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    struct TempDirGuard(PathBuf);
    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "kino-gif-codec-{tag}-{}-{}",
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
    fn gifski_encode_and_gif_decode_round_trip_with_lru_ring() {
        let (w, h, fps) = (64u32, 48u32, 10.0);
        let colors = [
            [240, 40, 40, 255],
            [40, 220, 60, 255],
            [40, 80, 240, 255],
            [240, 220, 40, 255],
            [220, 40, 220, 255],
        ];
        let frames: Vec<RgbaFrameBuffer> = colors
            .iter()
            .map(|&c| RgbaFrameBuffer::solid(w, h, c).unwrap())
            .collect();

        let mut gif_bytes = Vec::new();
        let stats = encode_gif_to_writer(
            w,
            h,
            fps,
            &frames,
            GifEncodeOptions {
                quality: 90,
                fast: true,
                loop_playback: true,
            },
            &mut gif_bytes,
            None,
        )
        .unwrap();
        assert_eq!(stats.frames_encoded, colors.len());
        assert!(gif_bytes.starts_with(b"GIF89a"));

        // Bound LRU ring to 2 frames so eviction is exercised.
        let mut decoder = GifDecoder::from_bytes(gif_bytes, 2, 1024 * 1024).unwrap();
        assert_eq!(decoder.info().width, w);
        assert_eq!(decoder.info().height, h);
        assert_eq!(decoder.info().frame_count, colors.len());
        assert!(decoder.info().infinite_loop);

        let f0 = decoder.decode_frame(0).unwrap();
        assert!(f0.data[0] > 180 && f0.data[1] < 100);

        let f2 = decoder.decode_frame(2).unwrap();
        assert!(f2.data[2] > 180 && f2.data[0] < 100);
        assert!(decoder.cache_len() <= 2);

        // Seeking by time resolves cleanly.
        let ft = decoder.decode_frame_at_time(0.21).unwrap();
        assert_eq!((ft.width, ft.height), (w, h));
    }

    #[test]
    fn gifski_streaming_encoder_writes_file_without_temp_pngs() {
        let guard = TempDirGuard::new("stream");
        let out_gif = guard.0.join("anim.gif");
        let times = [0.0, 0.1, 0.2, 0.3];
        let mut progress_calls = 0usize;
        let mut renderer = |t: f64, w: u32, h: u32| {
            let v = ((t * 500.0) as u8).saturating_add(40);
            RgbaFrameBuffer::solid(w, h, [v, 100, 255 - v, 255])
        };
        let stats = encode_gif_streaming(
            48,
            32,
            10.0,
            &times,
            GifEncodeOptions {
                quality: 85,
                fast: true,
                loop_playback: false,
            },
            &out_gif,
            None,
            &mut renderer,
            |done, total| {
                assert!(done <= total);
                progress_calls += 1;
            },
        )
        .unwrap();
        assert_eq!(progress_calls, times.len());
        assert_eq!(stats.frames_encoded, times.len());
        assert!(stats.size_bytes > 0);
        assert!(out_gif.exists());
        // Verify no stray .png or .part files exist in output folder.
        let entries: Vec<_> = fs::read_dir(&guard.0)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["anim.gif".to_string()]);
    }
}
