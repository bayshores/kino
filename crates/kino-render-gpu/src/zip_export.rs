//! Streaming PNG sequence encoder and deterministic ZIP archive builder (`zip` crate),
//! matching `backend/zip.mjs` and `backend/png-sequence.mjs`.
//!
//! PNG frames are encoded in memory directly from `RgbaFrameBuffer` and streamed into the
//! ZIP archive with zero temporary PNG files on disk.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

use crate::RenderError;
use crate::ffmpeg_pipe::{FrameRenderer, RgbaFrameBuffer};

/// Maximum entries in a classic ZIP / PNG sequence archive (65,535).
pub const MAX_ZIP_ENTRIES: usize = 0xffff;
/// Classic ZIP 4 GiB upper bound.
pub const CLASSIC_ZIP_MAX_BYTES: u64 = 0x1_0000_0000;

/// Deterministic DOS timestamp (`1980-01-01 00:00:00`) matching `backend/zip.mjs`.
fn deterministic_zip_datetime() -> DateTime {
    DateTime::from_date_and_time(1980, 1, 1, 0, 0, 0).unwrap_or_default()
}

/// One file entry to archive into a ZIP file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipFileEntry {
    pub name: String,
    pub path: PathBuf,
}

/// Summary returned when creating a ZIP archive or PNG sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZipExportStats {
    pub output_path: PathBuf,
    pub entry_count: usize,
    pub size_bytes: u64,
    pub total_png_bytes: u64,
}

/// Format a PNG sequence entry name (`frame-000000.png` and onward).
pub fn png_frame_name(index: usize) -> String {
    format!("frame-{index:06}.png")
}

/// Validate a single ZIP entry name against path traversal, control chars, and length limits.
pub fn validate_zip_entry_name(name: &str) -> Result<(), RenderError> {
    if name.is_empty()
        || name.starts_with('/')
        || name.contains('\\')
        || name.contains(':')
        || name.chars().any(|c| c.is_control())
    {
        return Err(RenderError::Render(format!(
            "ZIP entry name must be a safe relative path: {name:?}"
        )));
    }
    if name.len() > MAX_ZIP_ENTRIES {
        return Err(RenderError::Render(
            "ZIP entry name exceeds 65535 UTF-8 bytes".to_string(),
        ));
    }
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(RenderError::Render(format!(
                "ZIP entry name must be a safe relative path: {name:?}"
            )));
        }
    }
    Ok(())
}

/// Tracks normalized entry names to prevent case-insensitive or file/directory prefix collisions.
#[derive(Debug, Default)]
struct EntryNameGuard {
    files: HashSet<String>,
    directories: HashSet<String>,
}

impl EntryNameGuard {
    fn register(&mut self, name: &str) -> Result<(), RenderError> {
        validate_zip_entry_name(name)?;
        if self.files.len() >= MAX_ZIP_ENTRIES {
            return Err(RenderError::Render(
                "ZIP archives support at most 65535 entries".to_string(),
            ));
        }
        let key_parts: Vec<String> = name.split('/').map(|p| p.to_lowercase()).collect();
        let key = key_parts.join("/");
        if self.files.contains(&key) || self.directories.contains(&key) {
            return Err(RenderError::Render(format!(
                "ZIP entry name collides with another path: {name}"
            )));
        }
        let mut parent = String::new();
        for part in &key_parts[..key_parts.len().saturating_sub(1)] {
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(part);
            if self.files.contains(&parent) {
                return Err(RenderError::Render(format!(
                    "ZIP entry name collides with another path: {name}"
                )));
            }
        }
        self.files.insert(key);
        parent.clear();
        for part in &key_parts[..key_parts.len().saturating_sub(1)] {
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(part);
            self.directories.insert(parent.clone());
        }
        Ok(())
    }
}

/// Encode raw RGBA8 pixels directly to PNG bytes in memory using `png 0.18`.
pub fn encode_rgba_png(
    width: u32,
    height: u32,
    rgba: &[u8],
    fast_compression: bool,
) -> Result<Vec<u8>, RenderError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| RenderError::Render("PNG dimensions overflow".to_string()))?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err(RenderError::Render(format!(
            "invalid RGBA buffer for {width}x{height} PNG (got {} bytes)",
            rgba.len()
        )));
    }
    let mut bytes = Vec::with_capacity(expected / 4 + 1024);
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(if fast_compression {
            png::Compression::Fast
        } else {
            png::Compression::Balanced
        });
        let mut writer = encoder
            .write_header()
            .map_err(|e| RenderError::Render(format!("PNG header error: {e}")))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| RenderError::Render(format!("PNG encode error: {e}")))?;
    }
    Ok(bytes)
}

/// Streaming PNG-sequence-to-ZIP writer. Encodes each RGBA frame in memory and appends it
/// directly into a deterministic `Stored` ZIP archive without creating temporary PNG files.
pub struct PngSequenceZipWriter {
    writer: Option<ZipWriter<BufWriter<File>>>,
    output_path: PathBuf,
    tmp_path: PathBuf,
    guard: EntryNameGuard,
    frame_index: usize,
    total_png_bytes: u64,
    estimated_zip_bytes: u64,
    fast_compression: bool,
}

impl PngSequenceZipWriter {
    /// Create a new streaming PNG sequence ZIP writer targeting `output_path`.
    pub fn create(
        output_path: impl AsRef<Path>,
        fast_compression: bool,
    ) -> Result<Self, RenderError> {
        let output_path = output_path.as_ref().to_path_buf();
        if let Some(parent) = output_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let tmp_path = output_path.with_extension("zip.part");
        let file = File::create(&tmp_path)?;
        let writer = ZipWriter::new(BufWriter::with_capacity(256 * 1024, file));
        Ok(Self {
            writer: Some(writer),
            output_path,
            tmp_path,
            guard: EntryNameGuard::default(),
            frame_index: 0,
            total_png_bytes: 0,
            estimated_zip_bytes: 22, // EOCD
            fast_compression,
        })
    }

    /// Encode one `RgbaFrameBuffer` to PNG in memory and stream it as the next `frame-NNNNNN.png`.
    pub fn write_rgba_frame(&mut self, frame: &RgbaFrameBuffer) -> Result<(), RenderError> {
        let png_bytes = encode_rgba_png(
            frame.width,
            frame.height,
            &frame.data,
            self.fast_compression,
        )?;
        let name = png_frame_name(self.frame_index);
        self.write_entry_bytes(&name, &png_bytes, CompressionMethod::Stored)?;
        self.frame_index += 1;
        self.total_png_bytes = self.total_png_bytes.saturating_add(png_bytes.len() as u64);
        Ok(())
    }

    /// Append arbitrary raw entry bytes into the archive.
    pub fn write_entry_bytes(
        &mut self,
        name: &str,
        bytes: &[u8],
        method: CompressionMethod,
    ) -> Result<(), RenderError> {
        self.guard.register(name)?;
        let entry_overhead = 30u64 + 46u64 + (name.len() as u64) * 2 + bytes.len() as u64;
        if self.estimated_zip_bytes.saturating_add(entry_overhead) > CLASSIC_ZIP_MAX_BYTES {
            return Err(RenderError::Render(
                "ZIP archive exceeds the classic ZIP 4 GiB limit".to_string(),
            ));
        }
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| RenderError::Render("ZIP writer already closed".to_string()))?;
        let opts = SimpleFileOptions::default()
            .compression_method(method)
            .last_modified_time(deterministic_zip_datetime());
        writer
            .start_file(name, opts)
            .map_err(|e| RenderError::Render(format!("ZIP start_file error: {e}")))?;
        writer.write_all(bytes)?;
        self.estimated_zip_bytes = self.estimated_zip_bytes.saturating_add(entry_overhead);
        Ok(())
    }

    /// Finalize the ZIP central directory and atomically rename into `output_path`.
    pub fn finish(mut self) -> Result<ZipExportStats, RenderError> {
        let writer = self
            .writer
            .take()
            .ok_or_else(|| RenderError::Render("ZIP writer already finished".to_string()))?;
        let mut buf_file = writer
            .finish()
            .map_err(|e| RenderError::Render(format!("ZIP finish error: {e}")))?;
        buf_file.flush()?;
        drop(buf_file);
        fs::rename(&self.tmp_path, &self.output_path)?;
        let size_bytes = fs::metadata(&self.output_path)
            .map(|m| m.len())
            .unwrap_or(0);
        Ok(ZipExportStats {
            output_path: self.output_path.clone(),
            entry_count: self.guard.files.len(),
            size_bytes,
            total_png_bytes: self.total_png_bytes,
        })
    }

    /// Abort and clean up the temporary `.part` archive file.
    pub fn abort(mut self) {
        self.writer.take();
        let _ = fs::remove_file(&self.tmp_path);
    }
}

impl Drop for PngSequenceZipWriter {
    fn drop(&mut self) {
        if self.writer.is_some() {
            self.writer.take();
            let _ = fs::remove_file(&self.tmp_path);
        }
    }
}

/// Stream frames directly from a `FrameRenderer` into a deterministic PNG-sequence `.zip` archive.
#[allow(clippy::too_many_arguments)]
pub fn export_png_sequence_zip<R, F>(
    width: u32,
    height: u32,
    frame_times: &[f64],
    output_path: impl AsRef<Path>,
    fast_compression: bool,
    cancel: Option<&AtomicBool>,
    renderer: &mut R,
    mut on_progress: F,
) -> Result<ZipExportStats, RenderError>
where
    R: FrameRenderer,
    F: FnMut(usize, usize),
{
    if frame_times.is_empty() || frame_times.len() > MAX_ZIP_ENTRIES {
        return Err(RenderError::Render(format!(
            "PNG sequence frame count must be between 1 and {MAX_ZIP_ENTRIES}"
        )));
    }
    let mut zip = PngSequenceZipWriter::create(output_path, fast_compression)?;
    let total = frame_times.len();
    for (idx, &t) in frame_times.iter().enumerate() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            zip.abort();
            return Err(RenderError::Render(
                "PNG sequence ZIP export cancelled".to_string(),
            ));
        }
        let frame = match renderer.render_frame(t, width, height) {
            Ok(f) => f,
            Err(e) => {
                zip.abort();
                return Err(e);
            }
        };
        if let Err(e) = zip.write_rgba_frame(&frame) {
            zip.abort();
            return Err(e);
        }
        on_progress(idx + 1, total);
    }
    zip.finish()
}

/// Render a PNG sequence directly into a folder (`frame-000000.png` and onward).
#[allow(clippy::too_many_arguments)]
pub fn export_png_sequence_dir<R, F>(
    width: u32,
    height: u32,
    frame_times: &[f64],
    output_dir: impl AsRef<Path>,
    fast_compression: bool,
    cancel: Option<&AtomicBool>,
    renderer: &mut R,
    mut on_progress: F,
) -> Result<ZipExportStats, RenderError>
where
    R: FrameRenderer,
    F: FnMut(usize, usize),
{
    if frame_times.is_empty() || frame_times.len() > MAX_ZIP_ENTRIES {
        return Err(RenderError::Render(format!(
            "PNG sequence frame count must be between 1 and {MAX_ZIP_ENTRIES}"
        )));
    }
    let dir = output_dir.as_ref();
    fs::create_dir_all(dir)?;
    let total = frame_times.len();
    let mut total_bytes = 0u64;
    for (idx, &t) in frame_times.iter().enumerate() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(RenderError::Render(
                "PNG sequence folder export cancelled".to_string(),
            ));
        }
        let frame = renderer.render_frame(t, width, height)?;
        let png = encode_rgba_png(frame.width, frame.height, &frame.data, fast_compression)?;
        total_bytes = total_bytes.saturating_add(png.len() as u64);
        fs::write(dir.join(png_frame_name(idx)), &png)?;
        on_progress(idx + 1, total);
    }
    Ok(ZipExportStats {
        output_path: dir.to_path_buf(),
        entry_count: total,
        size_bytes: total_bytes,
        total_png_bytes: total_bytes,
    })
}

/// Stream existing files on disk into a deterministic uncompressed classic ZIP archive (`backend/zip.mjs`).
pub fn archive_files(
    entries: &[ZipFileEntry],
    output_path: impl AsRef<Path>,
    cancel: Option<&AtomicBool>,
) -> Result<ZipExportStats, RenderError> {
    if entries.len() > MAX_ZIP_ENTRIES {
        return Err(RenderError::Render(format!(
            "ZIP archives support between 0 and {MAX_ZIP_ENTRIES} entries"
        )));
    }
    let output_path = output_path.as_ref().to_path_buf();
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut guard = EntryNameGuard::default();
    for entry in entries {
        guard.register(&entry.name)?;
    }

    let tmp_path = output_path.with_extension("zip.part");
    let file = File::create(&tmp_path)?;
    let mut writer = ZipWriter::new(BufWriter::with_capacity(256 * 1024, file));
    let mut total_payload = 0u64;
    let mut estimated = 22u64;
    let mut copy_buf = vec![0u8; 64 * 1024];

    let res: Result<(), RenderError> = (|| {
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(deterministic_zip_datetime());
        for entry in entries {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err(RenderError::Render(
                    "ZIP archive export cancelled".to_string(),
                ));
            }
            let meta = fs::symlink_metadata(&entry.path)?;
            if !meta.is_file() {
                return Err(RenderError::Render(format!(
                    "ZIP source is not a regular file: {}",
                    entry.path.display()
                )));
            }
            let len = meta.len();
            let overhead = 30u64 + 46u64 + (entry.name.len() as u64) * 2 + len;
            if estimated.saturating_add(overhead) > CLASSIC_ZIP_MAX_BYTES {
                return Err(RenderError::Render(
                    "ZIP archive exceeds the classic ZIP 4 GiB limit".to_string(),
                ));
            }
            writer
                .start_file(&entry.name, opts)
                .map_err(|e| RenderError::Render(format!("ZIP start_file error: {e}")))?;
            let mut src = File::open(&entry.path)?;
            let mut copied = 0u64;
            loop {
                let n = src.read(&mut copy_buf)?;
                if n == 0 {
                    break;
                }
                writer.write_all(&copy_buf[..n])?;
                copied += n as u64;
            }
            if copied != len {
                return Err(RenderError::Render(
                    "ZIP source changed while it was being archived".to_string(),
                ));
            }
            total_payload = total_payload.saturating_add(len);
            estimated = estimated.saturating_add(overhead);
        }
        let mut buf_file = writer
            .finish()
            .map_err(|e| RenderError::Render(format!("ZIP finish error: {e}")))?;
        buf_file.flush()?;
        Ok(())
    })();

    if let Err(e) = res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    fs::rename(&tmp_path, &output_path)?;
    let size_bytes = fs::metadata(&output_path).map(|m| m.len()).unwrap_or(0);
    Ok(ZipExportStats {
        output_path,
        entry_count: entries.len(),
        size_bytes,
        total_png_bytes: total_payload,
    })
}

/// Archive rendered PNG frames `frame-000000.png..` from `directory` into `output_path` (`png-sequence.mjs`).
pub fn archive_png_sequence(
    directory: impl AsRef<Path>,
    frame_count: usize,
    output_path: impl AsRef<Path>,
    cancel: Option<&AtomicBool>,
) -> Result<ZipExportStats, RenderError> {
    if frame_count == 0 || frame_count > MAX_ZIP_ENTRIES {
        return Err(RenderError::Render(format!(
            "PNG sequence frame count must be between 1 and {MAX_ZIP_ENTRIES}"
        )));
    }
    let dir = directory.as_ref();
    let entries: Vec<ZipFileEntry> = (0..frame_count)
        .map(|i| {
            let name = png_frame_name(i);
            ZipFileEntry {
                path: dir.join(&name),
                name,
            }
        })
        .collect();
    archive_files(&entries, output_path, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;
    use zip::ZipArchive;

    struct TempDirGuard(PathBuf);
    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "kino-zip-export-{tag}-{}-{}",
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
    fn validates_safe_zip_entry_names_and_rejects_collisions() {
        assert!(validate_zip_entry_name("frame-000000.png").is_ok());
        assert!(validate_zip_entry_name("sub/frame.png").is_ok());
        assert!(validate_zip_entry_name("/abs.png").is_err());
        assert!(validate_zip_entry_name("../escape.png").is_err());
        assert!(validate_zip_entry_name("a\\b.png").is_err());
        assert!(validate_zip_entry_name("C:drive.png").is_err());

        let mut g = EntryNameGuard::default();
        assert!(g.register("Scene/Frame.png").is_ok());
        assert!(g.register("scene/frame.png").is_err());
        assert!(g.register("scene").is_err());
    }

    #[test]
    fn streams_rgba_frames_to_valid_png_sequence_zip() {
        let guard = TempDirGuard::new("stream-png-zip");
        let out_zip = guard.0.join("sequence.zip");
        let times = [0.0, 0.1, 0.2, 0.3];
        let mut renderer = |t: f64, w: u32, h: u32| {
            let c = (t * 255.0) as u8;
            RgbaFrameBuffer::solid(w, h, [c, 128, 255 - c, 255])
        };

        let stats = export_png_sequence_zip(
            32,
            24,
            &times,
            &out_zip,
            true,
            None,
            &mut renderer,
            |_, _| {},
        )
        .unwrap();
        assert_eq!(stats.entry_count, 4);
        assert!(stats.size_bytes > stats.total_png_bytes);

        let file = File::open(&out_zip).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        assert_eq!(archive.len(), 4);
        for i in 0..4 {
            let mut entry = archive.by_name(&png_frame_name(i)).unwrap();
            let mut png_bytes = Vec::new();
            entry.read_to_end(&mut png_bytes).unwrap();
            let decoded = RgbaFrameBuffer::decode_png(&png_bytes).unwrap();
            assert_eq!((decoded.width, decoded.height), (32, 24));
        }
    }

    #[test]
    fn archive_png_sequence_from_directory() {
        let guard = TempDirGuard::new("dir-zip");
        let seq_dir = guard.0.join("frames");
        let mut renderer = |t: f64, w: u32, h: u32| {
            RgbaFrameBuffer::solid(w, h, [(t * 100.0) as u8, 50, 200, 255])
        };
        export_png_sequence_dir(
            16,
            16,
            &[0.0, 0.5],
            &seq_dir,
            true,
            None,
            &mut renderer,
            |_, _| {},
        )
        .unwrap();

        let out_zip = guard.0.join("bundled.zip");
        let stats = archive_png_sequence(&seq_dir, 2, &out_zip, None).unwrap();
        assert_eq!(stats.entry_count, 2);
        let archive = ZipArchive::new(File::open(&out_zip).unwrap()).unwrap();
        assert_eq!(archive.len(), 2);
    }
}
