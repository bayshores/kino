//! Optional local monocular depth estimation (`<data_dir>/models/depth/`) with deterministic
//! pure-Rust foreground-saliency + edge-guided fallback and bounded `<data_dir>/cache/depth/`
//! binary sidecar caching.
//!
//! 100% local only: never makes network or cloud calls.
//! Convention: depth values are strictly normalized to `[0.0 = near, 1.0 = far]`.

use std::fs;
use std::path::{Path, PathBuf};

use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};
use ort::session::Session;
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};

use crate::MlError;
use crate::onnx::{OnnxRuntimeManager, OnnxSessionConfig};

/// Magic header for binary depth sidecar files under `<data_dir>/cache/depth/<key>.bin`.
const DEPTH_CACHE_MAGIC: [u8; 4] = *b"KDEP";
/// Current binary depth sidecar format version.
const DEPTH_CACHE_VERSION: u16 = 1;
/// Maximum working width for pure-Rust saliency/edge depth estimation before upsampling.
const MAX_FALLBACK_WIDTH: u32 = 256;
/// Default square input size for local ONNX monocular depth models (Depth Anything V2 Small).
const DEFAULT_ONNX_DEPTH_SIZE: u32 = 518;
/// Default ImageNet normalization constants used by Depth Anything / MiDaS ONNX models.
const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

/// Preferred ONNX filenames searched inside `<data_dir>/models/depth/`.
const PREFERRED_DEPTH_MODELS: &[&str] = &[
    "depth_anything_v2_small.onnx",
    "depth_anything_v2_vits.onnx",
    "depth_anything_v2.onnx",
    "depth_anything.onnx",
    "midas_v21_small.onnx",
    "midas.onnx",
    "depth.onnx",
];

/// Normalized monocular depth map where `0.0` is near (foreground) and `1.0` is far (background).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DepthMap {
    pub width: u32,
    pub height: u32,
    /// Row-major depth values in `[0.0, 1.0]` (`width * height` entries).
    pub values: Vec<f32>,
}

impl DepthMap {
    /// Creates a validated `DepthMap`, clamping values into `[0.0, 1.0]`.
    pub fn new(width: u32, height: u32, mut values: Vec<f32>) -> Result<Self, MlError> {
        let expected = (width as usize).saturating_mul(height as usize);
        if expected == 0 {
            return Err(MlError::InvalidInput(
                "depth map dimensions must be non-zero".to_string(),
            ));
        }
        if values.len() != expected {
            return Err(MlError::InvalidInput(format!(
                "depth map has {} values, expected {expected} ({width}x{height})",
                values.len()
            )));
        }
        for v in &mut values {
            *v = if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.5
            };
        }
        Ok(Self {
            width,
            height,
            values,
        })
    }

    /// Reads the depth value at integer pixel `(x, y)` clamped to bounds.
    #[inline]
    pub fn get(&self, x: u32, y: u32) -> f32 {
        let cx = x.min(self.width.saturating_sub(1)) as usize;
        let cy = y.min(self.height.saturating_sub(1)) as usize;
        self.values[cy * self.width as usize + cx]
    }

    /// Bilinearly samples depth at pixel coordinates `(x, y)`.
    #[inline]
    pub fn sample_bilinear(&self, x: f32, y: f32) -> f32 {
        let max_x = (self.width.saturating_sub(1)) as f32;
        let max_y = (self.height.saturating_sub(1)) as f32;
        let cx = x.clamp(0.0, max_x);
        let cy = y.clamp(0.0, max_y);
        let x0 = cx.floor() as u32;
        let y0 = cy.floor() as u32;
        let x1 = (x0 + 1).min(self.width.saturating_sub(1));
        let y1 = (y0 + 1).min(self.height.saturating_sub(1));
        let fx = cx - x0 as f32;
        let fy = cy - y0 as f32;

        let v00 = self.get(x0, y0);
        let v10 = self.get(x1, y0);
        let v01 = self.get(x0, y1);
        let v11 = self.get(x1, y1);
        let top = v00 + (v10 - v00) * fx;
        let bot = v01 + (v11 - v01) * fx;
        (top + (bot - top) * fy).clamp(0.0, 1.0)
    }

    /// Bilinearly resizes the depth map to `(new_width, new_height)`.
    pub fn resize(&self, new_width: u32, new_height: u32) -> Result<Self, MlError> {
        if new_width == self.width && new_height == self.height {
            return Ok(self.clone());
        }
        if new_width == 0 || new_height == 0 {
            return Err(MlError::InvalidInput(
                "target depth map dimensions must be non-zero".to_string(),
            ));
        }
        let inv_x = self.width as f32 / new_width as f32;
        let inv_y = self.height as f32 / new_height as f32;
        let mut out = vec![0.0_f32; (new_width as usize) * (new_height as usize)];
        for y in 0..new_height {
            let sy = (y as f32 + 0.5) * inv_y - 0.5;
            let row = (y * new_width) as usize;
            for x in 0..new_width {
                let sx = (x as f32 + 0.5) * inv_x - 0.5;
                out[row + x as usize] = self.sample_bilinear(sx, sy);
            }
        }
        Self::new(new_width, new_height, out)
    }

    /// Encodes the depth map into kino's compact binary sidecar format (`KDEP` v1).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(16 + self.values.len() * 4);
        buf.extend_from_slice(&DEPTH_CACHE_MAGIC);
        buf.extend_from_slice(&DEPTH_CACHE_VERSION.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&self.width.to_le_bytes());
        buf.extend_from_slice(&self.height.to_le_bytes());
        for &v in &self.values {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf
    }

    /// Decodes a binary sidecar buffer produced by [`DepthMap::to_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MlError> {
        if bytes.len() < 16 {
            return Err(MlError::InvalidInput(
                "depth cache file is truncated".to_string(),
            ));
        }
        if bytes[0..4] != DEPTH_CACHE_MAGIC {
            return Err(MlError::InvalidInput(
                "depth cache file has invalid magic header".to_string(),
            ));
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != DEPTH_CACHE_VERSION {
            return Err(MlError::InvalidInput(format!(
                "unsupported depth cache version {version}"
            )));
        }
        let width = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let height = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let count = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| MlError::InvalidInput("depth map dimensions overflow".to_string()))?;
        let expected_bytes = 16usize
            .checked_add(count.saturating_mul(4))
            .ok_or_else(|| MlError::InvalidInput("depth map byte length overflow".to_string()))?;
        if bytes.len() != expected_bytes {
            return Err(MlError::InvalidInput(format!(
                "depth cache size mismatch: got {} bytes, expected {expected_bytes}",
                bytes.len()
            )));
        }
        let mut values = Vec::with_capacity(count);
        for chunk in bytes[16..].as_chunks::<4>().0 {
            values.push(f32::from_le_bytes(*chunk));
        }
        Self::new(width, height, values)
    }
}

/// Which local engine produced a [`DepthMap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepthBackend {
    /// Local ONNX / CoreML monocular depth model loaded from `<data_dir>/models/depth/`.
    OnnxCoreMl,
    /// Deterministic pure-Rust foreground-saliency + edge-guided depth estimator.
    PureRustFallback,
    /// Loaded directly from `<data_dir>/cache/depth/<key>.bin`.
    DiskCache,
}

/// Depth estimation output along with backend provenance.
#[derive(Debug, Clone, PartialEq)]
pub struct DepthEstimateResult {
    pub depth: DepthMap,
    pub backend: DepthBackend,
    pub note: Option<String>,
}

/// Returns the model directory `<data_dir>/models/depth`.
pub fn depth_models_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join("depth")
}

/// Returns the cache directory `<data_dir>/cache/depth` (paired with `CachePruner::prune_depth`).
pub fn depth_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("cache").join("depth")
}

/// Discovers a local ONNX monocular depth model inside `<data_dir>/models/depth/`, if present.
pub fn discover_depth_model(data_dir: &Path) -> Option<PathBuf> {
    let dir = depth_models_dir(data_dir);
    if !dir.is_dir() {
        return None;
    }
    for name in PREFERRED_DEPTH_MODELS {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let mut onnx_files: Vec<PathBuf> = fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("onnx"))
        })
        .collect();
    onnx_files.sort();
    onnx_files.into_iter().next()
}

fn sanitize_cache_key(key: &str) -> Result<String, MlError> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err(MlError::InvalidInput(
            "cache key must not be empty".to_string(),
        ));
    }
    let sanitized: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() || sanitized.len() > 160 {
        return Err(MlError::InvalidInput(
            "cache key length must be between 1 and 160 characters".to_string(),
        ));
    }
    Ok(sanitized)
}

/// Resolves `<data_dir>/cache/depth/<key>.bin` safely without allowing path traversal.
pub fn depth_cache_path(data_dir: &Path, key: &str) -> Result<PathBuf, MlError> {
    let clean = sanitize_cache_key(key)?;
    Ok(depth_cache_dir(data_dir).join(format!("{clean}.bin")))
}

/// Atomically writes a [`DepthMap`] to `<data_dir>/cache/depth/<key>.bin`.
pub fn save_depth_cache(data_dir: &Path, key: &str, depth: &DepthMap) -> Result<PathBuf, MlError> {
    let path = depth_cache_path(data_dir, key)?;
    kino_store::atomic::write_atomic_fast(&path, &depth.to_bytes(), kino_store::atomic::FILE_MODE)?;
    Ok(path)
}

/// Loads a cached [`DepthMap`] from `<data_dir>/cache/depth/<key>.bin` if it exists.
pub fn load_depth_cache(data_dir: &Path, key: &str) -> Result<Option<DepthMap>, MlError> {
    let path = depth_cache_path(data_dir, key)?;
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&path)?;
    let depth = DepthMap::from_bytes(&bytes)?;
    Ok(Some(depth))
}

/// Local monocular depth estimator that uses an optional ONNX/CoreML model from
/// `<data_dir>/models/depth/` and gracefully falls back to deterministic pure-Rust estimation.
#[derive(Debug)]
pub struct DepthEstimator {
    onnx: OnnxRuntimeManager,
    config: OnnxSessionConfig,
    model_path: Option<PathBuf>,
    session: Option<Session>,
}

impl DepthEstimator {
    /// Creates a depth estimator pointed at `<data_dir>/models/depth/`.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            onnx: OnnxRuntimeManager::new(),
            config: OnnxSessionConfig::default(),
            model_path: discover_depth_model(data_dir),
            session: None,
        }
    }

    /// Creates a depth estimator with an explicit ONNX manager and optional model path.
    pub fn with_model_path(onnx: OnnxRuntimeManager, model_path: Option<PathBuf>) -> Self {
        Self {
            onnx,
            config: OnnxSessionConfig::default(),
            model_path,
            session: None,
        }
    }

    /// Overrides the ONNX session configuration.
    pub fn with_session_config(mut self, config: OnnxSessionConfig) -> Self {
        self.config = config;
        self
    }

    /// Returns true if a local ONNX depth model file was discovered on disk.
    pub fn has_local_model(&self) -> bool {
        self.model_path.as_ref().is_some_and(|p| p.is_file())
    }

    /// Estimates a normalized `[0.0 = near, 1.0 = far]` depth map from an `RGBA8` frame.
    ///
    /// Uses the local ONNX/CoreML model when available; otherwise deterministically runs the
    /// pure-Rust foreground-saliency + edge-guided depth estimator.
    pub fn estimate_rgba(
        &mut self,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<DepthEstimateResult, MlError> {
        validate_rgba(rgba, width, height)?;

        if let Some(model_path) = self.model_path.clone()
            && model_path.is_file()
        {
            match self.run_onnx_depth(&model_path, rgba, width, height) {
                Ok(depth) => {
                    return Ok(DepthEstimateResult {
                        depth,
                        backend: DepthBackend::OnnxCoreMl,
                        note: None,
                    });
                }
                Err(err) => {
                    let depth = estimate_depth_pure_rust(rgba, width, height)?;
                    return Ok(DepthEstimateResult {
                        depth,
                        backend: DepthBackend::PureRustFallback,
                        note: Some(format!(
                            "Local depth ONNX inference unavailable ({err}); used pure-Rust fallback."
                        )),
                    });
                }
            }
        }

        let depth = estimate_depth_pure_rust(rgba, width, height)?;
        Ok(DepthEstimateResult {
            depth,
            backend: DepthBackend::PureRustFallback,
            note: Some(
                "No local depth model in models/depth; used pure-Rust fallback.".to_string(),
            ),
        })
    }

    /// Loads `<data_dir>/cache/depth/<key>.bin` when present; otherwise computes depth and caches it.
    pub fn estimate_or_load_rgba(
        &mut self,
        data_dir: &Path,
        key: &str,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<DepthEstimateResult, MlError> {
        if let Ok(Some(cached)) = load_depth_cache(data_dir, key)
            && cached.width == width
            && cached.height == height
        {
            return Ok(DepthEstimateResult {
                depth: cached,
                backend: DepthBackend::DiskCache,
                note: None,
            });
        }
        let result = self.estimate_rgba(rgba, width, height)?;
        save_depth_cache(data_dir, key, &result.depth)?;
        Ok(result)
    }

    fn run_onnx_depth(
        &mut self,
        model_path: &Path,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<DepthMap, MlError> {
        if self.session.is_none() {
            let session = self.onnx.load_session(model_path, Some(&self.config))?;
            self.session = Some(session);
        }
        let session = self.session.as_mut().expect("depth session loaded");

        let input_name = session
            .inputs()
            .first()
            .map(|i| i.name().to_string())
            .unwrap_or_else(|| "pixel_values".to_string());

        let (in_h, in_w) = (DEFAULT_ONNX_DEPTH_SIZE, DEFAULT_ONNX_DEPTH_SIZE);
        let img = RgbaImage::from_raw(width, height, rgba.to_vec())
            .ok_or_else(|| MlError::InvalidInput("invalid RGBA buffer dimensions".to_string()))?;
        let resized = DynamicImage::ImageRgba8(img)
            .resize_exact(in_w, in_h, FilterType::Triangle)
            .to_rgb8();

        let plane = (in_w as usize) * (in_h as usize);
        let mut tensor = vec![0.0_f32; 3 * plane];
        let (r_plane, gb) = tensor.split_at_mut(plane);
        let (g_plane, b_plane) = gb.split_at_mut(plane);
        for (idx, px) in resized.pixels().enumerate() {
            r_plane[idx] = (px[0] as f32 / 255.0 - IMAGENET_MEAN[0]) / IMAGENET_STD[0];
            g_plane[idx] = (px[1] as f32 / 255.0 - IMAGENET_MEAN[1]) / IMAGENET_STD[1];
            b_plane[idx] = (px[2] as f32 / 255.0 - IMAGENET_MEAN[2]) / IMAGENET_STD[2];
        }

        let input_tensor = TensorRef::from_array_view((
            [1usize, 3, in_h as usize, in_w as usize],
            tensor.as_slice(),
        ))
        .map_err(|err| MlError::Ml(format!("Failed to create depth input tensor: {err}")))?;

        let outputs = session
            .run(ort::inputs![input_name.as_str() => input_tensor])
            .map_err(|err| MlError::Ml(format!("Depth ONNX inference failed: {err}")))?;

        let out_val = outputs.get("predicted_depth").unwrap_or(&outputs[0]);
        let (shape, data) = out_val
            .try_extract_tensor::<f32>()
            .map_err(|err| MlError::Ml(format!("Failed to extract depth output tensor: {err}")))?;

        let dims: Vec<usize> = shape.iter().map(|&d| d.max(0) as usize).collect();
        let (out_h, out_w) = match dims.as_slice() {
            [_, h, w] => (*h as u32, *w as u32),
            [_, _, h, w] => (*h as u32, *w as u32),
            [h, w] => (*h as u32, *w as u32),
            _ => {
                return Err(MlError::Ml(format!(
                    "Unexpected depth output tensor shape: {dims:?}"
                )));
            }
        };

        // Depth Anything / MiDaS predict inverse depth (higher = nearer). Invert into [0=near, 1=far].
        let normalized = normalize_inverse_depth(data);
        let raw_map = DepthMap::new(out_w, out_h, normalized)?;
        raw_map.resize(width, height)
    }
}

fn validate_rgba(rgba: &[u8], width: u32, height: u32) -> Result<(), MlError> {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if expected == 0 {
        return Err(MlError::InvalidInput(
            "image dimensions must be non-zero".to_string(),
        ));
    }
    if rgba.len() < expected {
        return Err(MlError::InvalidInput(format!(
            "RGBA buffer has {} bytes, expected at least {expected} ({width}x{height}x4)",
            rgba.len()
        )));
    }
    Ok(())
}

fn normalize_inverse_depth(values: &[f32]) -> Vec<f32> {
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for &v in values {
        if v.is_finite() {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    let span = max_v - min_v;
    if !span.is_finite() || span <= 1e-6 {
        return vec![0.5; values.len()];
    }
    values
        .iter()
        .map(|&v| {
            if v.is_finite() {
                ((max_v - v) / span).clamp(0.0, 1.0)
            } else {
                0.5
            }
        })
        .collect()
}

/// Deterministic pure-Rust monocular depth estimator combining border-contrast foreground
/// saliency, local Sobel edge sharpness, gentle geometric foreground prior, and edge-guided
/// joint bilateral smoothing.
///
/// Output values are strictly normalized in `[0.0 = near, 1.0 = far]`.
pub fn estimate_depth_pure_rust(rgba: &[u8], width: u32, height: u32) -> Result<DepthMap, MlError> {
    validate_rgba(rgba, width, height)?;

    // Work at a bounded resolution for speed, then upsample back to (width, height).
    let (work_w, work_h, work_rgb, work_luma) = build_working_rgb_luma(rgba, width, height);
    let len = (work_w as usize) * (work_h as usize);

    // 1. Estimate border background color palette (top, bottom, left, right strips).
    let border_palette = compute_border_palette(&work_rgb, work_w, work_h);

    let mut color_saliency = vec![0.0_f32; len];
    let mut max_color = 0.0_f32;
    for i in 0..len {
        let px = work_rgb[i];
        let mut min_dist = f32::INFINITY;
        for bg in &border_palette {
            let dr = px[0] - bg[0];
            let dg = px[1] - bg[1];
            let db = px[2] - bg[2];
            // Perceptually weighted RGB distance.
            let dist = (2.0 * dr * dr + 4.0 * dg * dg + 3.0 * db * db).sqrt();
            min_dist = min_dist.min(dist);
        }
        color_saliency[i] = min_dist;
        max_color = max_color.max(min_dist);
    }
    if max_color > 1e-5 {
        for v in &mut color_saliency {
            *v /= max_color;
        }
    }

    // 2. Local Sobel edge magnitude + smoothed focus sharpness energy.
    let mut edge_mag = vec![0.0_f32; len];
    let w_i = work_w as i32;
    let h_i = work_h as i32;
    let luma_at = |x: i32, y: i32| -> f32 {
        let cx = x.clamp(0, w_i - 1) as usize;
        let cy = y.clamp(0, h_i - 1) as usize;
        work_luma[cy * work_w as usize + cx]
    };
    for y in 0..h_i {
        let row = (y as u32 * work_w) as usize;
        for x in 0..w_i {
            let gx = -luma_at(x - 1, y - 1) + luma_at(x + 1, y - 1) - 2.0 * luma_at(x - 1, y)
                + 2.0 * luma_at(x + 1, y)
                - luma_at(x - 1, y + 1)
                + luma_at(x + 1, y + 1);
            let gy = -luma_at(x - 1, y - 1) - 2.0 * luma_at(x, y - 1) - luma_at(x + 1, y - 1)
                + luma_at(x - 1, y + 1)
                + 2.0 * luma_at(x, y + 1)
                + luma_at(x + 1, y + 1);
            edge_mag[row + x as usize] = gx.hypot(gy);
        }
    }
    let mut edge_energy = box_blur_2d(&edge_mag, work_w, work_h, 3);
    let max_edge = edge_energy.iter().copied().fold(0.0_f32, f32::max);
    if max_edge > 1e-5 {
        for v in &mut edge_energy {
            *v /= max_edge;
        }
    }

    // 3. Combine border color contrast + edge sharpness + subtle geometric foreground prior.
    let has_visual_signal = max_color > 1e-4 || max_edge > 1e-4;
    if !has_visual_signal {
        return DepthMap::new(
            width,
            height,
            vec![0.5; (width as usize) * (height as usize)],
        );
    }

    let mut fg_raw = vec![0.0_f32; len];
    let denom_x = (work_w.saturating_sub(1)).max(1) as f32;
    let denom_y = (work_h.saturating_sub(1)).max(1) as f32;
    for y in 0..work_h {
        let ny = (y as f32 / denom_y - 0.55) * 2.0;
        let row = (y * work_w) as usize;
        for x in 0..work_w {
            let nx = (x as f32 / denom_x - 0.5) * 2.0;
            let spatial = (-0.5 * (nx * nx + ny * ny)).exp();
            let idx = row + x as usize;
            fg_raw[idx] = 0.68 * color_saliency[idx] + 0.22 * edge_energy[idx] + 0.10 * spatial;
        }
    }

    // 4. Edge-guided joint bilateral filter preserves crisp subject silhouettes.
    let fg_smooth = joint_bilateral_filter(&fg_raw, &work_luma, work_w, work_h, 3, 2.0, 0.12);

    // 5. Invert foreground saliency to depth [0.0 = near, 1.0 = far] and normalize.
    let depth_values = normalize_inverse_depth(&fg_smooth);
    let work_map = DepthMap::new(work_w, work_h, depth_values)?;
    work_map.resize(width, height)
}

fn build_working_rgb_luma(
    rgba: &[u8],
    width: u32,
    height: u32,
) -> (u32, u32, Vec<[f32; 3]>, Vec<f32>) {
    let (work_w, work_h) = if width > MAX_FALLBACK_WIDTH {
        let scale = MAX_FALLBACK_WIDTH as f32 / width as f32;
        (
            MAX_FALLBACK_WIDTH,
            ((height as f32 * scale).round() as u32).max(1),
        )
    } else {
        (width, height)
    };

    let len = (work_w as usize) * (work_h as usize);
    let mut rgb = Vec::with_capacity(len);
    let mut luma = Vec::with_capacity(len);

    if work_w == width && work_h == height {
        for px in rgba.as_chunks::<4>().0.iter().take(len) {
            let r = px[0] as f32 / 255.0;
            let g = px[1] as f32 / 255.0;
            let b = px[2] as f32 / 255.0;
            rgb.push([r, g, b]);
            luma.push(0.299 * r + 0.587 * g + 0.114 * b);
        }
    } else {
        let inv_x = width as f32 / work_w as f32;
        let inv_y = height as f32 / work_h as f32;
        for y in 0..work_h {
            let sy = ((y as f32 + 0.5) * inv_y)
                .floor()
                .clamp(0.0, (height - 1) as f32) as u32;
            for x in 0..work_w {
                let sx = ((x as f32 + 0.5) * inv_x)
                    .floor()
                    .clamp(0.0, (width - 1) as f32) as u32;
                let idx = ((sy * width + sx) * 4) as usize;
                let r = rgba[idx] as f32 / 255.0;
                let g = rgba[idx + 1] as f32 / 255.0;
                let b = rgba[idx + 2] as f32 / 255.0;
                rgb.push([r, g, b]);
                luma.push(0.299 * r + 0.587 * g + 0.114 * b);
            }
        }
    }

    (work_w, work_h, rgb, luma)
}

fn compute_border_palette(rgb: &[[f32; 3]], width: u32, height: u32) -> [[f32; 3]; 4] {
    let strip = (width.min(height) / 16).clamp(1, 4);
    let mut sums = [[0.0_f64; 3]; 4];
    let mut counts = [0u64; 4];

    for y in 0..height {
        let row = (y * width) as usize;
        for x in 0..width {
            let px = rgb[row + x as usize];
            if y < strip {
                for c in 0..3 {
                    sums[0][c] += px[c] as f64;
                }
                counts[0] += 1;
            }
            if y >= height - strip {
                for c in 0..3 {
                    sums[1][c] += px[c] as f64;
                }
                counts[1] += 1;
            }
            if x < strip {
                for c in 0..3 {
                    sums[2][c] += px[c] as f64;
                }
                counts[2] += 1;
            }
            if x >= width - strip {
                for c in 0..3 {
                    sums[3][c] += px[c] as f64;
                }
                counts[3] += 1;
            }
        }
    }

    let mut palette = [[0.0_f32; 3]; 4];
    for side in 0..4 {
        let denom = counts[side].max(1) as f64;
        for c in 0..3 {
            palette[side][c] = (sums[side][c] / denom) as f32;
        }
    }
    palette
}

fn box_blur_2d(src: &[f32], width: u32, height: u32, radius: i32) -> Vec<f32> {
    let w = width as i32;
    let h = height as i32;
    let len = (width as usize) * (height as usize);
    let mut temp = vec![0.0_f32; len];
    let mut out = vec![0.0_f32; len];
    let norm = 1.0 / (2 * radius + 1) as f32;

    // Horizontal pass.
    for y in 0..h {
        let row = (y as u32 * width) as usize;
        for x in 0..w {
            let mut sum = 0.0_f32;
            for dx in -radius..=radius {
                let sx = (x + dx).clamp(0, w - 1) as usize;
                sum += src[row + sx];
            }
            temp[row + x as usize] = sum * norm;
        }
    }

    // Vertical pass.
    for y in 0..h {
        let row = (y as u32 * width) as usize;
        for x in 0..w {
            let mut sum = 0.0_f32;
            for dy in -radius..=radius {
                let sy = (y + dy).clamp(0, h - 1) as usize;
                sum += temp[sy * width as usize + x as usize];
            }
            out[row + x as usize] = sum * norm;
        }
    }

    out
}

fn joint_bilateral_filter(
    src: &[f32],
    guide: &[f32],
    width: u32,
    height: u32,
    radius: i32,
    sigma_spatial: f32,
    sigma_range: f32,
) -> Vec<f32> {
    let w = width as i32;
    let h = height as i32;
    let len = (width as usize) * (height as usize);
    let mut out = vec![0.0_f32; len];
    let inv_2s2 = 1.0 / (2.0 * sigma_spatial * sigma_spatial);
    let inv_2r2 = 1.0 / (2.0 * sigma_range * sigma_range);

    for y in 0..h {
        let row = (y as u32 * width) as usize;
        for x in 0..w {
            let center_idx = row + x as usize;
            let g0 = guide[center_idx];
            let mut num = 0.0_f32;
            let mut den = 0.0_f32;
            for dy in -radius..=radius {
                let sy = (y + dy).clamp(0, h - 1) as usize;
                let srow = sy * width as usize;
                for dx in -radius..=radius {
                    let sx = (x + dx).clamp(0, w - 1) as usize;
                    let idx = srow + sx;
                    let ds2 = (dx * dx + dy * dy) as f32;
                    let dg = guide[idx] - g0;
                    let weight = (-ds2 * inv_2s2 - dg * dg * inv_2r2).exp();
                    num += src[idx] * weight;
                    den += weight;
                }
            }
            out[center_idx] = if den > 1e-6 {
                num / den
            } else {
                src[center_idx]
            };
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_subject_frame(width: u32, height: u32) -> Vec<u8> {
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        let cx = width as f32 * 0.5;
        let cy = height as f32 * 0.55;
        let rx = width as f32 * 0.18;
        let ry = height as f32 * 0.28;

        for y in 0..height {
            for x in 0..width {
                let dx = (x as f32 - cx) / rx;
                let dy = (y as f32 - cy) / ry;
                let in_subject = dx * dx + dy * dy <= 1.0;
                let idx = ((y * width + x) * 4) as usize;
                if in_subject {
                    // Warm foreground subject with subtle shading.
                    rgba[idx] = 230;
                    rgba[idx + 1] = 175;
                    rgba[idx + 2] = 120;
                    rgba[idx + 3] = 255;
                } else {
                    // Cool dark background gradient.
                    let grad = (y as f32 / height.max(1) as f32 * 20.0) as u8;
                    rgba[idx] = 18;
                    rgba[idx + 1] = 24 + grad;
                    rgba[idx + 2] = 44 + grad;
                    rgba[idx + 3] = 255;
                }
            }
        }
        rgba
    }

    #[test]
    fn two_saves_of_one_key_at_once_both_land() {
        let dir = std::env::temp_dir().join(format!("kino-depth-race-{}", std::process::id()));
        let depth = DepthMap::new(64, 64, vec![0.5; 64 * 64]).unwrap();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..20 {
                        save_depth_cache(&dir, "same", &depth).unwrap();
                    }
                });
            }
        });
        assert!(load_depth_cache(&dir, "same").unwrap().is_some());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn depth_estimator_separates_foreground_and_roundtrips_disk_cache() {
        let tmp = std::env::temp_dir().join(format!("kino-ml-depth-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp data dir");

        let width = 96;
        let height = 64;
        let frame = synthetic_subject_frame(width, height);

        let mut estimator = DepthEstimator::new(&tmp);
        assert!(!estimator.has_local_model());

        let result = estimator
            .estimate_or_load_rgba(&tmp, "clip-frame-001", &frame, width, height)
            .expect("estimate depth");
        assert_eq!(result.backend, DepthBackend::PureRustFallback);
        assert_eq!(result.depth.width, width);
        assert_eq!(result.depth.height, height);
        assert_eq!(result.depth.values.len(), (width * height) as usize);

        // All values are strictly normalized in [0.0, 1.0].
        assert!(
            result
                .depth
                .values
                .iter()
                .all(|&v| v.is_finite() && (0.0..=1.0).contains(&v))
        );

        // Foreground subject center should be significantly nearer (lower value) than background corners.
        let fg_center = result.depth.get(width / 2, (height as f32 * 0.55) as u32);
        let bg_corner = 0.25
            * (result.depth.get(4, 4)
                + result.depth.get(width - 5, 4)
                + result.depth.get(4, height - 5)
                + result.depth.get(width - 5, height - 5));
        assert!(
            fg_center < 0.35 && bg_corner > 0.70 && (bg_corner - fg_center) > 0.45,
            "expected clear near/far separation: fg={fg_center:.3}, bg={bg_corner:.3}"
        );

        // Disk cache roundtrip: second call hits <data_dir>/cache/depth/<key>.bin bit-exactly.
        let cache_file = depth_cache_path(&tmp, "clip-frame-001").expect("cache path");
        assert!(cache_file.is_file());
        let cached = estimator
            .estimate_or_load_rgba(&tmp, "clip-frame-001", &frame, width, height)
            .expect("load cached depth");
        assert_eq!(cached.backend, DepthBackend::DiskCache);
        assert_eq!(cached.depth, result.depth);

        let _ = fs::remove_dir_all(&tmp);
    }
}
