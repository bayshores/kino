//! Local optical flow frame interpolation for slow-motion and speed-ramp synthesis.
//!
//! Dense optical flow estimation and bidirectional frame interpolation are ported from ArtCraft
//! FilmCraft (`filmcraft/crates/render/src/flow.rs` and `filmcraft/crates/render/src/track.rs`),
//! <https://github.com/storytold>, MIT OR Apache-2.0, Copyright (c) the ArtCraft authors
//! (`assets/licenses/artcraft-LICENSE-MIT.txt`).
//!
//! Provides:
//! - [`interpolate_rgba_frame`]: dispatches [`MediaInterpolation::Nearest`],
//!   [`MediaInterpolation::Blend`], and [`MediaInterpolation::Flow`].
//! - Multi-scale coarse-to-fine dense block optical-flow estimator with forward + backward
//!   consistency checking, importance-weighted intermediate flow splatting, and occlusion-aware
//!   bidirectional RGBA warping.
//! - Optional [`VisionOpticalFlowAccelerator`] hook for macOS Vision acceleration when available,
//!   always falling back cleanly to the deterministic pure-Rust implementation in headless/CI
//!   environments.

use kino_schema::MediaInterpolation;

/// Maximum horizontal working resolution used for dense block matching before upsampling the
/// flow field to full output resolution.
const MAX_FLOW_WIDTH: u32 = 384;
/// Maximum number of coarse-to-fine pyramid levels.
const MAX_PYRAMID_LEVELS: usize = 5;

/// Dense 2D optical flow vector field `(vx, vy)` in pixels from source frame to target frame.
#[derive(Debug, Clone, PartialEq)]
pub struct OpticalFlowField {
    pub width: u32,
    pub height: u32,
    pub vx: Vec<f32>,
    pub vy: Vec<f32>,
}

impl OpticalFlowField {
    /// Allocates a zero-initialized flow field of `(width, height)`.
    pub fn zeros(width: u32, height: u32) -> Self {
        let len = (width as usize).saturating_mul(height as usize);
        Self {
            width,
            height,
            vx: vec![0.0; len],
            vy: vec![0.0; len],
        }
    }

    /// Returns `(vx, vy)` at integer pixel coordinates, clamped to field bounds.
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> (f32, f32) {
        if self.width == 0 || self.height == 0 {
            return (0.0, 0.0);
        }
        let cx = x.clamp(0, self.width as i32 - 1) as usize;
        let cy = y.clamp(0, self.height as i32 - 1) as usize;
        let idx = cy * self.width as usize + cx;
        (self.vx[idx], self.vy[idx])
    }

    /// Bilinearly samples `(vx, vy)` at continuous coordinates `(x, y)`.
    #[inline]
    pub fn sample_bilinear(&self, x: f32, y: f32) -> (f32, f32) {
        if self.width == 0 || self.height == 0 {
            return (0.0, 0.0);
        }
        let max_x = (self.width - 1) as f32;
        let max_y = (self.height - 1) as f32;
        let cx = x.clamp(0.0, max_x);
        let cy = y.clamp(0.0, max_y);
        let x0 = cx.floor() as i32;
        let y0 = cy.floor() as i32;
        let x1 = (x0 + 1).min(self.width as i32 - 1);
        let y1 = (y0 + 1).min(self.height as i32 - 1);
        let fx = cx - x0 as f32;
        let fy = cy - y0 as f32;

        let (u00, v00) = self.get(x0, y0);
        let (u10, v10) = self.get(x1, y0);
        let (u01, v01) = self.get(x0, y1);
        let (u11, v11) = self.get(x1, y1);

        let w00 = (1.0 - fx) * (1.0 - fy);
        let w10 = fx * (1.0 - fy);
        let w01 = (1.0 - fx) * fy;
        let w11 = fx * fy;

        (
            u00 * w00 + u10 * w10 + u01 * w01 + u11 * w11,
            v00 * w00 + v10 * w10 + v01 * w01 + v11 * w11,
        )
    }

    /// Bilinearly resizes the flow field to `(new_width, new_height)` and scales motion vectors
    /// proportionally to the dimension ratio.
    pub fn resize_scaled(&self, new_width: u32, new_height: u32) -> Self {
        if new_width == self.width && new_height == self.height {
            return self.clone();
        }
        if new_width == 0 || new_height == 0 || self.width == 0 || self.height == 0 {
            return Self::zeros(new_width, new_height);
        }
        let scale_x = new_width as f32 / self.width as f32;
        let scale_y = new_height as f32 / self.height as f32;
        let inv_scale_x = self.width as f32 / new_width as f32;
        let inv_scale_y = self.height as f32 / new_height as f32;

        let mut out = Self::zeros(new_width, new_height);
        for y in 0..new_height {
            let sy = (y as f32 + 0.5) * inv_scale_y - 0.5;
            let row_offset = (y * new_width) as usize;
            for x in 0..new_width {
                let sx = (x as f32 + 0.5) * inv_scale_x - 0.5;
                let (u, v) = self.sample_bilinear(sx, sy);
                out.vx[row_offset + x as usize] = u * scale_x;
                out.vy[row_offset + x as usize] = v * scale_y;
            }
        }
        out
    }
}

/// Backend used to compute an optical flow field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpticalFlowBackend {
    /// Deterministic pure-Rust coarse-to-fine multi-scale dense block matcher.
    PureRust,
    /// Optional macOS Apple Vision optical flow accelerator.
    Vision,
}

/// Optional accelerator hook allowing macOS Vision optical flow to supply dense flow vectors
/// while keeping a guaranteed deterministic pure-Rust fallback for headless/CI environments.
pub trait VisionOpticalFlowAccelerator: Send + Sync {
    /// Returns true if the accelerator can execute on the current system.
    fn is_available(&self) -> bool;

    /// Estimates forward flow from `frame_a` to `frame_b` (`RGBA8`). Returns `None` to fall back
    /// cleanly to pure-Rust optical flow.
    fn estimate_flow_ab(
        &self,
        frame_a: &[u8],
        frame_b: &[u8],
        width: u32,
        height: u32,
    ) -> Option<OpticalFlowField>;
}

/// Returns true when macOS Vision optical flow classes are loadable in the current runtime.
pub fn is_vision_optical_flow_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        // Check dynamically without requiring Vision to be hard-linked in headless test binaries.
        objc2::runtime::AnyClass::get(c"VNGenerateOpticalFlowRequest").is_some()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Interpolates an `RGBA8` frame at fractional time `t` in `[0.0, 1.0]` between `frame_a` and
/// `frame_b` using the requested [`MediaInterpolation`] mode.
///
/// - `MediaInterpolation::Nearest`: picks `frame_a` for `t < 0.5`, else `frame_b`.
/// - `MediaInterpolation::Blend`: linear RGBA cross-blend `(1 - t) * A + t * B`.
/// - `MediaInterpolation::Flow`: multi-scale coarse-to-fine dense block optical-flow
///   bidirectional warper with forward/backward consistency and occlusion weighting.
pub fn interpolate_rgba_frame(
    frame_a: &[u8],
    frame_b: &[u8],
    width: u32,
    height: u32,
    t: f32,
    mode: MediaInterpolation,
) -> Vec<u8> {
    interpolate_rgba_frame_with_accelerator(frame_a, frame_b, width, height, t, mode, None)
}

/// Same as [`interpolate_rgba_frame`], with an optional macOS Vision accelerator hook that falls
/// back transparently to the pure-Rust multi-scale warper when unavailable or returning `None`.
pub fn interpolate_rgba_frame_with_accelerator(
    frame_a: &[u8],
    frame_b: &[u8],
    width: u32,
    height: u32,
    t: f32,
    mode: MediaInterpolation,
    accelerator: Option<&dyn VisionOpticalFlowAccelerator>,
) -> Vec<u8> {
    let expected_len = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if expected_len == 0 {
        return Vec::new();
    }
    if frame_a.len() < expected_len || frame_b.len() < expected_len {
        let mut out = vec![0u8; expected_len];
        let src = if t < 0.5 { frame_a } else { frame_b };
        let copy_len = src.len().min(expected_len);
        out[..copy_len].copy_from_slice(&src[..copy_len]);
        return out;
    }

    let a = &frame_a[..expected_len];
    let b = &frame_b[..expected_len];
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };

    match mode {
        MediaInterpolation::Nearest => {
            if t < 0.5 {
                a.to_vec()
            } else {
                b.to_vec()
            }
        }
        MediaInterpolation::Blend => blend_rgba(a, b, t),
        MediaInterpolation::Flow => {
            if t <= 1e-4 {
                return a.to_vec();
            }
            if t >= 1.0 - 1e-4 {
                return b.to_vec();
            }
            if width < 8 || height < 8 {
                return blend_rgba(a, b, t);
            }
            interpolate_flow_bidirectional(a, b, width, height, t, accelerator)
        }
    }
}

/// Estimates a dense forward optical flow field (`frame_a -> frame_b`) using the pure-Rust
/// multi-scale coarse-to-fine block matcher.
pub fn estimate_optical_flow(
    frame_a: &[u8],
    frame_b: &[u8],
    width: u32,
    height: u32,
) -> OpticalFlowField {
    let expected_len = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if expected_len == 0 || frame_a.len() < expected_len || frame_b.len() < expected_len {
        return OpticalFlowField::zeros(width, height);
    }
    let luma_a = rgba_to_luma(&frame_a[..expected_len], width, height);
    let luma_b = rgba_to_luma(&frame_b[..expected_len], width, height);
    estimate_flow_on_luma(&luma_a, &luma_b, width, height)
}

fn blend_rgba(a: &[u8], b: &[u8], t: f32) -> Vec<u8> {
    let inv = 1.0 - t;
    let mut out = vec![0u8; a.len()];
    for i in 0..a.len() {
        out[i] = (a[i] as f32 * inv + b[i] as f32 * t)
            .round()
            .clamp(0.0, 255.0) as u8;
    }
    out
}

#[derive(Clone)]
struct LumaImage {
    width: u32,
    height: u32,
    data: Vec<f32>,
}

impl LumaImage {
    #[inline]
    fn get(&self, x: i32, y: i32) -> f32 {
        let cx = x.clamp(0, self.width as i32 - 1) as usize;
        let cy = y.clamp(0, self.height as i32 - 1) as usize;
        self.data[cy * self.width as usize + cx]
    }

    #[inline]
    fn sample_bilinear(&self, x: f32, y: f32) -> f32 {
        let max_x = (self.width - 1) as f32;
        let max_y = (self.height - 1) as f32;
        let cx = x.clamp(0.0, max_x);
        let cy = y.clamp(0.0, max_y);
        let x0 = cx.floor() as i32;
        let y0 = cy.floor() as i32;
        let x1 = (x0 + 1).min(self.width as i32 - 1);
        let y1 = (y0 + 1).min(self.height as i32 - 1);
        let fx = cx - x0 as f32;
        let fy = cy - y0 as f32;

        let v00 = self.get(x0, y0);
        let v10 = self.get(x1, y0);
        let v01 = self.get(x0, y1);
        let v11 = self.get(x1, y1);
        let top = v00 + (v10 - v00) * fx;
        let bot = v01 + (v11 - v01) * fx;
        top + (bot - top) * fy
    }
}

fn rgba_to_luma(rgba: &[u8], width: u32, height: u32) -> LumaImage {
    let pixels = (width as usize) * (height as usize);
    let mut data = Vec::with_capacity(pixels);
    for px in rgba.as_chunks::<4>().0.iter().take(pixels) {
        let luma = 0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32;
        data.push(luma);
    }
    LumaImage {
        width,
        height,
        data,
    }
}

fn downsample_luma_half(img: &LumaImage) -> LumaImage {
    let nw = img.width.div_ceil(2).max(1);
    let nh = img.height.div_ceil(2).max(1);
    let mut data = vec![0.0_f32; (nw as usize) * (nh as usize)];
    for y in 0..nh {
        let sy0 = (y * 2) as i32;
        let sy1 = (sy0 + 1).min(img.height as i32 - 1);
        let row_out = (y * nw) as usize;
        for x in 0..nw {
            let sx0 = (x * 2) as i32;
            let sx1 = (sx0 + 1).min(img.width as i32 - 1);
            let sum = img.get(sx0, sy0) + img.get(sx1, sy0) + img.get(sx0, sy1) + img.get(sx1, sy1);
            data[row_out + x as usize] = sum * 0.25;
        }
    }
    LumaImage {
        width: nw,
        height: nh,
        data,
    }
}

fn resize_luma_bilinear(img: &LumaImage, new_width: u32, new_height: u32) -> LumaImage {
    if img.width == new_width && img.height == new_height {
        return img.clone();
    }
    let inv_x = img.width as f32 / new_width as f32;
    let inv_y = img.height as f32 / new_height as f32;
    let mut data = vec![0.0_f32; (new_width as usize) * (new_height as usize)];
    for y in 0..new_height {
        let sy = (y as f32 + 0.5) * inv_y - 0.5;
        let row = (y * new_width) as usize;
        for x in 0..new_width {
            let sx = (x as f32 + 0.5) * inv_x - 0.5;
            data[row + x as usize] = img.sample_bilinear(sx, sy);
        }
    }
    LumaImage {
        width: new_width,
        height: new_height,
        data,
    }
}

fn build_pyramid(base: &LumaImage) -> Vec<LumaImage> {
    let mut levels = vec![base.clone()];
    while levels.len() < MAX_PYRAMID_LEVELS {
        let last = levels.last().expect("pyramid has base");
        if last.width.min(last.height) < 16 {
            break;
        }
        levels.push(downsample_luma_half(last));
    }
    levels
}

/// Computes block SAD cost between `src` at `(x, y)` and `dst` at `(x + dx, y + dy)` using a
/// `(2*patch_r + 1)^2` patch plus a tiny quadratic tie-breaker so flat regions stay at `(0, 0)`.
#[inline]
fn block_match_cost(
    src: &LumaImage,
    dst: &LumaImage,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    patch_r: i32,
) -> f32 {
    let mut sad = 0.0_f32;
    for py in -patch_r..=patch_r {
        let sy = y + py;
        let ty = sy + dy;
        for px in -patch_r..=patch_r {
            let sx = x + px;
            let tx = sx + dx;
            sad += (src.get(sx, sy) - dst.get(tx, ty)).abs();
        }
    }
    // Tiny regularization breaks exact zero-SAD ties in uniform flat regions toward zero motion.
    sad + 0.02 * ((dx * dx + dy * dy) as f32)
}

fn median_3x3_flow(field: &OpticalFlowField) -> OpticalFlowField {
    let w = field.width;
    let h = field.height;
    let mut out = OpticalFlowField::zeros(w, h);
    let mut buf_x = [0.0_f32; 9];
    let mut buf_y = [0.0_f32; 9];

    for y in 0..h as i32 {
        let row = (y as u32 * w) as usize;
        for x in 0..w as i32 {
            let mut k = 0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let (u, v) = field.get(x + dx, y + dy);
                    buf_x[k] = u;
                    buf_y[k] = v;
                    k += 1;
                }
            }
            buf_x.sort_by(|a, b| a.total_cmp(b));
            buf_y.sort_by(|a, b| a.total_cmp(b));
            out.vx[row + x as usize] = buf_x[4];
            out.vy[row + x as usize] = buf_y[4];
        }
    }
    out
}

fn estimate_flow_pyramid(src_pyr: &[LumaImage], dst_pyr: &[LumaImage]) -> OpticalFlowField {
    let num_levels = src_pyr.len();
    let mut flow = OpticalFlowField::zeros(
        src_pyr[num_levels - 1].width,
        src_pyr[num_levels - 1].height,
    );

    for lvl in (0..num_levels).rev() {
        let src = &src_pyr[lvl];
        let dst = &dst_pyr[lvl];
        let w = src.width;
        let h = src.height;
        let is_coarsest = lvl + 1 == num_levels;
        let is_finest = lvl == 0;

        let init_flow = if is_coarsest {
            OpticalFlowField::zeros(w, h)
        } else {
            flow.resize_scaled(w, h)
        };

        let search_r: i32 = if is_coarsest {
            8
        } else if lvl >= 2 {
            3
        } else {
            2
        };
        let patch_r: i32 = 2;

        let mut next = OpticalFlowField::zeros(w, h);
        for y in 0..h as i32 {
            let row = (y as u32 * w) as usize;
            for x in 0..w as i32 {
                let (iu, iv) = init_flow.get(x, y);
                let pred_x = iu.round() as i32;
                let pred_y = iv.round() as i32;

                // Always evaluate zero motion so newly uncovered static background snaps to (0, 0).
                let mut best_dx = 0;
                let mut best_dy = 0;
                let mut best_cost = block_match_cost(src, dst, x, y, 0, 0, patch_r);

                for oy in -search_r..=search_r {
                    let dy = pred_y + oy;
                    for ox in -search_r..=search_r {
                        let dx = pred_x + ox;
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let cost = block_match_cost(src, dst, x, y, dx, dy, patch_r);
                        if cost < best_cost {
                            best_cost = cost;
                            best_dx = dx;
                            best_dy = dy;
                        }
                    }
                }

                // Parabolic sub-pixel refinement at the finest pyramid level.
                let mut fx = best_dx as f32;
                let mut fy = best_dy as f32;
                if is_finest {
                    let c_l = block_match_cost(src, dst, x, y, best_dx - 1, best_dy, patch_r);
                    let c_r = block_match_cost(src, dst, x, y, best_dx + 1, best_dy, patch_r);
                    let denom_x = c_l - 2.0 * best_cost + c_r;
                    if denom_x > 1e-3 {
                        fx += (0.5 * (c_l - c_r) / denom_x).clamp(-0.5, 0.5);
                    }
                    let c_u = block_match_cost(src, dst, x, y, best_dx, best_dy - 1, patch_r);
                    let c_d = block_match_cost(src, dst, x, y, best_dx, best_dy + 1, patch_r);
                    let denom_y = c_u - 2.0 * best_cost + c_d;
                    if denom_y > 1e-3 {
                        fy += (0.5 * (c_u - c_d) / denom_y).clamp(-0.5, 0.5);
                    }
                }

                next.vx[row + x as usize] = fx;
                next.vy[row + x as usize] = fy;
            }
        }

        flow = median_3x3_flow(&next);
    }

    flow
}

fn estimate_flow_on_luma(
    luma_a: &LumaImage,
    luma_b: &LumaImage,
    width: u32,
    height: u32,
) -> OpticalFlowField {
    let (work_a, work_b) = if width > MAX_FLOW_WIDTH {
        let scale = MAX_FLOW_WIDTH as f32 / width as f32;
        let work_w = MAX_FLOW_WIDTH;
        let work_h = ((height as f32 * scale).round() as u32).max(8);
        (
            resize_luma_bilinear(luma_a, work_w, work_h),
            resize_luma_bilinear(luma_b, work_w, work_h),
        )
    } else {
        (luma_a.clone(), luma_b.clone())
    };

    let pyr_a = build_pyramid(&work_a);
    let pyr_b = build_pyramid(&work_b);
    let flow = estimate_flow_pyramid(&pyr_a, &pyr_b);
    flow.resize_scaled(width, height)
}

struct FlowSplatAccum {
    width: u32,
    height: u32,
    acc_u: Vec<f32>,
    acc_v: Vec<f32>,
    acc_w: Vec<f32>,
}

impl FlowSplatAccum {
    fn new(width: u32, height: u32) -> Self {
        let len = (width as usize) * (height as usize);
        Self {
            width,
            height,
            acc_u: vec![0.0_f32; len],
            acc_v: vec![0.0_f32; len],
            acc_w: vec![0.0_f32; len],
        }
    }

    #[inline]
    fn splat_bilinear(&mut self, xt: f32, yt: f32, u: f32, v: f32, weight: f32) {
        if weight <= 1e-6 || !xt.is_finite() || !yt.is_finite() {
            return;
        }
        let w_i = self.width as i32;
        let h_i = self.height as i32;
        let x0 = xt.floor() as i32;
        let y0 = yt.floor() as i32;
        let fx = xt - x0 as f32;
        let fy = yt - y0 as f32;

        let coords = [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x0 + 1, y0, fx * (1.0 - fy)),
            (x0, y0 + 1, (1.0 - fx) * fy),
            (x0 + 1, y0 + 1, fx * fy),
        ];
        for (cx, cy, bw) in coords {
            if cx >= 0 && cx < w_i && cy >= 0 && cy < h_i {
                let idx = (cy as u32 * self.width + cx as u32) as usize;
                let sw = weight * bw;
                self.acc_u[idx] += u * sw;
                self.acc_v[idx] += v * sw;
                self.acc_w[idx] += sw;
            }
        }
    }

    fn resolve(self) -> OpticalFlowField {
        let len = (self.width as usize) * (self.height as usize);
        let mut flow_t = OpticalFlowField::zeros(self.width, self.height);
        for idx in 0..len {
            if self.acc_w[idx] > 1e-4 {
                flow_t.vx[idx] = self.acc_u[idx] / self.acc_w[idx];
                flow_t.vy[idx] = self.acc_v[idx] / self.acc_w[idx];
            }
        }
        flow_t
    }
}

/// Projects forward and backward flow onto the intermediate frame grid at fractional time `t`
/// using forward-backward consistency and photometric importance weighting.
fn splat_intermediate_flow(
    luma_a: &LumaImage,
    luma_b: &LumaImage,
    flow_ab: &OpticalFlowField,
    flow_ba: &OpticalFlowField,
    t: f32,
) -> OpticalFlowField {
    let w = luma_a.width;
    let h = luma_a.height;
    let mut accum = FlowSplatAccum::new(w, h);

    // Forward splat: A -> t
    for y in 0..h {
        let row = (y * w) as usize;
        for x in 0..w {
            let idx = row + x as usize;
            let u = flow_ab.vx[idx];
            let v = flow_ab.vy[idx];
            let xb = x as f32 + u;
            let yb = y as f32 + v;
            let (ub, vb) = flow_ba.sample_bilinear(xb, yb);
            let fb_err = (u + ub).hypot(v + vb);
            let photo_err = (luma_a.data[idx] - luma_b.sample_bilinear(xb, yb)).abs() / 255.0;
            let mag = u.hypot(v).min(64.0);
            // Coherent moving foreground wins over static background when splatting onto t.
            let weight = (-2.5 * photo_err - 0.35 * fb_err).exp() * (1.0 + 1.5 * mag);
            accum.splat_bilinear(x as f32 + t * u, y as f32 + t * v, u, v, weight);
        }
    }

    // Backward splat: B -> t
    let one_minus_t = 1.0 - t;
    for y in 0..h {
        let row = (y * w) as usize;
        for x in 0..w {
            let idx = row + x as usize;
            let ub = flow_ba.vx[idx];
            let vb = flow_ba.vy[idx];
            let xa = x as f32 + ub;
            let ya = y as f32 + vb;
            let (ua, va) = flow_ab.sample_bilinear(xa, ya);
            let fb_err = (ub + ua).hypot(vb + va);
            let photo_err = (luma_b.data[idx] - luma_a.sample_bilinear(xa, ya)).abs() / 255.0;
            let mag = ub.hypot(vb).min(64.0);
            let weight = (-2.5 * photo_err - 0.35 * fb_err).exp() * (1.0 + 1.5 * mag);
            accum.splat_bilinear(
                x as f32 + one_minus_t * ub,
                y as f32 + one_minus_t * vb,
                -ub,
                -vb,
                weight,
            );
        }
    }

    median_3x3_flow(&accum.resolve())
}

#[inline]
fn sample_rgba_bilinear(frame: &[u8], width: u32, height: u32, x: f32, y: f32) -> [f32; 4] {
    let max_x = (width - 1) as f32;
    let max_y = (height - 1) as f32;
    let cx = x.clamp(0.0, max_x);
    let cy = y.clamp(0.0, max_y);
    let x0 = cx.floor() as u32;
    let y0 = cy.floor() as u32;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;

    let w00 = (1.0 - fx) * (1.0 - fy);
    let w10 = fx * (1.0 - fy);
    let w01 = (1.0 - fx) * fy;
    let w11 = fx * fy;

    let i00 = ((y0 * width + x0) * 4) as usize;
    let i10 = ((y0 * width + x1) * 4) as usize;
    let i01 = ((y1 * width + x0) * 4) as usize;
    let i11 = ((y1 * width + x1) * 4) as usize;

    let mut out = [0.0_f32; 4];
    for c in 0..4 {
        out[c] = frame[i00 + c] as f32 * w00
            + frame[i10 + c] as f32 * w10
            + frame[i01 + c] as f32 * w01
            + frame[i11 + c] as f32 * w11;
    }
    out
}

fn interpolate_flow_bidirectional(
    frame_a: &[u8],
    frame_b: &[u8],
    width: u32,
    height: u32,
    t: f32,
    accelerator: Option<&dyn VisionOpticalFlowAccelerator>,
) -> Vec<u8> {
    let luma_a = rgba_to_luma(frame_a, width, height);
    let luma_b = rgba_to_luma(frame_b, width, height);

    let (flow_ab, flow_ba) = if let Some(accel) = accelerator
        && accel.is_available()
        && let (Some(ab), Some(ba)) = (
            accel.estimate_flow_ab(frame_a, frame_b, width, height),
            accel.estimate_flow_ab(frame_b, frame_a, width, height),
        )
        && ab.width == width
        && ab.height == height
        && ba.width == width
        && ba.height == height
    {
        (ab, ba)
    } else {
        let ab = estimate_flow_on_luma(&luma_a, &luma_b, width, height);
        let ba = estimate_flow_on_luma(&luma_b, &luma_a, width, height);
        (ab, ba)
    };

    let flow_t = splat_intermediate_flow(&luma_a, &luma_b, &flow_ab, &flow_ba, t);

    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    let one_minus_t = 1.0 - t;
    let max_x = (width - 1) as f32;
    let max_y = (height - 1) as f32;

    for y in 0..height {
        let row = (y * width) as usize;
        for x in 0..width {
            let idx = row + x as usize;
            let u = flow_t.vx[idx];
            let v = flow_t.vy[idx];

            let xa = x as f32 - t * u;
            let ya = y as f32 - t * v;
            let xb = x as f32 + one_minus_t * u;
            let yb = y as f32 + one_minus_t * v;

            let in_a = xa >= 0.0 && xa <= max_x && ya >= 0.0 && ya <= max_y;
            let in_b = xb >= 0.0 && xb <= max_x && yb >= 0.0 && yb <= max_y;

            let vis_a = if in_a {
                let (u_ab, v_ab) = flow_ab.sample_bilinear(xa, ya);
                let err_a = (u_ab - u).hypot(v_ab - v);
                (-0.6 * err_a).exp()
            } else {
                0.0
            };

            let vis_b = if in_b {
                let (u_ba, v_ba) = flow_ba.sample_bilinear(xb, yb);
                let err_b = (u_ba + u).hypot(v_ba + v);
                (-0.6 * err_b).exp()
            } else {
                0.0
            };

            let wa = one_minus_t * vis_a;
            let wb = t * vis_b;
            let alpha_b = if wa + wb > 1e-5 { wb / (wa + wb) } else { t };
            let alpha_a = 1.0 - alpha_b;

            let ca = sample_rgba_bilinear(frame_a, width, height, xa, ya);
            let cb = sample_rgba_bilinear(frame_b, width, height, xb, yb);

            let o = idx * 4;
            for c in 0..4 {
                out[o + c] = (ca[c] * alpha_a + cb[c] * alpha_b)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_vertical_bar_frame(
        width: u32,
        height: u32,
        bar_center_x: i32,
        bar_half_w: i32,
    ) -> Vec<u8> {
        let mut frame = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                let inside = (x as i32 - bar_center_x).abs() <= bar_half_w;
                let val = if inside { 255u8 } else { 12u8 };
                frame[idx] = val;
                frame[idx + 1] = val;
                frame[idx + 2] = val;
                frame[idx + 3] = 255;
            }
        }
        frame
    }

    fn column_mean_luma(frame: &[u8], width: u32, height: u32, x: u32) -> f32 {
        let mut sum = 0.0_f32;
        let y0 = height / 6;
        let y1 = height - height / 6;
        let count = (y1 - y0).max(1) as f32;
        for y in y0..y1 {
            let idx = ((y * width + x) * 4) as usize;
            sum += 0.299 * frame[idx] as f32
                + 0.587 * frame[idx + 1] as f32
                + 0.114 * frame[idx + 2] as f32;
        }
        sum / count
    }

    #[test]
    fn nearest_and_blend_behave_deterministically() {
        let w = 16;
        let h = 16;
        let a = vec![20u8; (w * h * 4) as usize];
        let b = vec![220u8; (w * h * 4) as usize];

        let n_low = interpolate_rgba_frame(&a, &b, w, h, 0.25, MediaInterpolation::Nearest);
        let n_high = interpolate_rgba_frame(&a, &b, w, h, 0.75, MediaInterpolation::Nearest);
        let mid = interpolate_rgba_frame(&a, &b, w, h, 0.5, MediaInterpolation::Blend);

        assert_eq!(n_low, a);
        assert_eq!(n_high, b);
        assert!(mid.iter().all(|&v| v == 120));
    }

    #[test]
    fn optical_flow_moving_vertical_bar_centers_at_60_with_less_ghosting_than_blend() {
        let width = 128;
        let height = 64;
        let frame_a = make_vertical_bar_frame(width, height, 40, 5);
        let frame_b = make_vertical_bar_frame(width, height, 80, 5);

        let blended = interpolate_rgba_frame(
            &frame_a,
            &frame_b,
            width,
            height,
            0.5,
            MediaInterpolation::Blend,
        );
        let flowed = interpolate_rgba_frame(
            &frame_a,
            &frame_b,
            width,
            height,
            0.5,
            MediaInterpolation::Flow,
        );

        let blend_luma_60 = column_mean_luma(&blended, width, height, 60);
        let blend_luma_40 = column_mean_luma(&blended, width, height, 40);
        let blend_luma_80 = column_mean_luma(&blended, width, height, 80);

        let flow_luma_60 = column_mean_luma(&flowed, width, height, 60);
        let flow_luma_40 = column_mean_luma(&flowed, width, height, 40);
        let flow_luma_80 = column_mean_luma(&flowed, width, height, 80);

        // Flow synthesizes a sharp bright white bar centered near x=60 (much brighter than Blend).
        assert!(
            flow_luma_60 > 200.0 && flow_luma_60 > blend_luma_60 + 150.0,
            "expected Flow peak at x=60 > 200 and far above Blend: flow={flow_luma_60:.1}, blend={blend_luma_60:.1}"
        );
        // Flow suppresses double-exposure ghosting at the old (x=40) and new (x=80) positions.
        assert!(
            flow_luma_40 < 40.0 && flow_luma_40 + 60.0 < blend_luma_40,
            "expected Flow to remove ghosting at x=40: flow={flow_luma_40:.1}, blend={blend_luma_40:.1}"
        );
        assert!(
            flow_luma_80 < 40.0 && flow_luma_80 + 60.0 < blend_luma_80,
            "expected Flow to remove ghosting at x=80: flow={flow_luma_80:.1}, blend={blend_luma_80:.1}"
        );

        // Verify the bright bar's center of mass across the frame is centered near x=60.
        let mut weighted_x = 0.0_f64;
        let mut weight_sum = 0.0_f64;
        for x in 0..width {
            let excess = (column_mean_luma(&flowed, width, height, x) - 20.0).max(0.0) as f64;
            weighted_x += x as f64 * excess;
            weight_sum += excess;
        }
        assert!(
            weight_sum > 100.0,
            "expected bright bar energy in flow frame"
        );
        let centroid_x = weighted_x / weight_sum;
        assert!(
            (centroid_x - 60.0).abs() <= 1.5,
            "expected bar centroid near x=60.0, got {centroid_x:.2}"
        );
    }
}
