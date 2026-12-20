//! Sculpted 3D beveled liquid-chrome stage wordmarks for the crafting centerpiece.
//!
//! Each phrase is authored as a 2-line architectural lockup in Unbounded Black (SIL OFL) with
//! kino's keyframe-diamond `i` tittles, stored as clean pure-`<path>` vector masks. At render
//! time, `desk_wordmark` rasterizes the mask at 2x Retina (`usvg` + `resvg`), computes an exact
//! 2D Euclidean Distance Transform (Felzenszwalb-Huttenlocher `O(W*H)`), sculpts a rounded
//! pillow bevel and crowned heightfield with 3x3 Sobel normals, renders 16-layer metallic depth
//! extrusion over a grounded studio contact shadow, and shades the front and bevels with a
//! physically-based liquid-chrome horizon reflection, studio softboxes, thin-film iridescence,
//! and ACES filmic tone mapping.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use tiny_skia::{Pixmap, Transform};

/// Render scale factor for crisp Retina output on macOS displays.
const WORDMARK_SCALE: f32 = 2.0;
/// Maximum cached shaded wordmark textures in thread-local LRU memory.
const MAX_WORDMARK_CACHE: usize = 32;
/// Maximum cached rasterized geometry/normal buffers (reused across live tilt steps).
const MAX_GEOM_CACHE: usize = 6;
/// Number of stepped 3D metallic depth layers behind the front chrome face.
const EXTRUSION_STEPS: usize = 26;
/// Discrete quantization half-range for horizontal tilt (9 steps: -4..=4).
const TILT_X_HALF_STEPS: i32 = 4;
/// Discrete quantization half-range for vertical tilt (5 steps: -2..=2).
const TILT_Y_HALF_STEPS: i32 = 2;
/// Large finite sentinel for the 2D Euclidean distance transform.
const EDT_INF: f32 = 1.0e8;

/// High-level creative mood of the active agent turn, used to pick an appropriate studio phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WordmarkMood {
    Cooking,
    Editing,
    Sound,
    Polishing,
}

/// Curated sculpted 3D liquid-chrome display wordmarks shown in the center of the crafting stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StageWordmark {
    KinoCooking,
    FindingRhythm,
    StudyingCraft,
    GatheringPieces,
    CuttingEdit,
    ShapingStory,
    BuildingCut,
    LockingBeat,
    TuningMix,
    CheckingFrame,
    PolishingCut,
}

impl StageWordmark {
    /// Stable identifier used for cross-fade keys and caching.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::KinoCooking => "kino_cooking",
            Self::FindingRhythm => "finding_rhythm",
            Self::StudyingCraft => "studying_craft",
            Self::GatheringPieces => "gathering_pieces",
            Self::CuttingEdit => "cutting_edit",
            Self::ShapingStory => "shaping_story",
            Self::BuildingCut => "building_cut",
            Self::LockingBeat => "locking_beat",
            Self::TuningMix => "tuning_mix",
            Self::CheckingFrame => "checking_frame",
            Self::PolishingCut => "polishing_cut",
        }
    }

    /// Plain accessible text describing this 3D chrome wordmark.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::KinoCooking => "kino is cooking",
            Self::FindingRhythm => "finding the rhythm",
            Self::StudyingCraft => "studying the craft",
            Self::GatheringPieces => "gathering the pieces",
            Self::CuttingEdit => "cutting the edit",
            Self::ShapingStory => "shaping the story",
            Self::BuildingCut => "building the cut",
            Self::LockingBeat => "locking to the beat",
            Self::TuningMix => "tuning the mix",
            Self::CheckingFrame => "checking every frame",
            Self::PolishingCut => "polishing the cut",
        }
    }

    /// Raw embedded pure-`<path>` SVG silhouette mask.
    fn template_svg(self) -> &'static str {
        match self {
            Self::KinoCooking => include_str!("../assets/stage-wordmarks/kino_cooking.svg"),
            Self::FindingRhythm => include_str!("../assets/stage-wordmarks/finding_rhythm.svg"),
            Self::StudyingCraft => include_str!("../assets/stage-wordmarks/studying_craft.svg"),
            Self::GatheringPieces => include_str!("../assets/stage-wordmarks/gathering_pieces.svg"),
            Self::CuttingEdit => include_str!("../assets/stage-wordmarks/cutting_edit.svg"),
            Self::ShapingStory => include_str!("../assets/stage-wordmarks/shaping_story.svg"),
            Self::BuildingCut => include_str!("../assets/stage-wordmarks/building_cut.svg"),
            Self::LockingBeat => include_str!("../assets/stage-wordmarks/locking_beat.svg"),
            Self::TuningMix => include_str!("../assets/stage-wordmarks/tuning_mix.svg"),
            Self::CheckingFrame => include_str!("../assets/stage-wordmarks/checking_frame.svg"),
            Self::PolishingCut => include_str!("../assets/stage-wordmarks/polishing_cut.svg"),
        }
    }

    /// Picks a varied phrase for `(mood, seed)` so each project has its own personality rather
    /// than repeating the exact same phrase every time.
    pub(crate) fn pick(mood: WordmarkMood, seed: u64) -> Self {
        let pool: &[Self] = match mood {
            WordmarkMood::Cooking => &[
                Self::KinoCooking,
                Self::FindingRhythm,
                Self::StudyingCraft,
                Self::GatheringPieces,
            ],
            WordmarkMood::Editing => &[Self::CuttingEdit, Self::ShapingStory, Self::BuildingCut],
            WordmarkMood::Sound => &[Self::LockingBeat, Self::TuningMix],
            WordmarkMood::Polishing => &[Self::CheckingFrame, Self::PolishingCut],
        };
        pool[(seed as usize) % pool.len()]
    }
}

/// Deterministic FNV-1a hash used to vary the wordmark phrase per project ID.
pub(crate) fn project_seed(project_id: &str, title: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let src = if project_id.trim().is_empty() {
        title
    } else {
        project_id
    };
    for b in src.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Cached 2x Retina sculpted 3D liquid-chrome wordmark ready to place on the stage.
#[derive(Clone)]
pub(crate) struct WordmarkCard {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct WordmarkCacheKey {
    wordmark: StageWordmark,
    dark: bool,
    bucket_w: i32,
    qx: i32,
    qy: i32,
}

struct CachedWordmark {
    key: WordmarkCacheKey,
    card: WordmarkCard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GeomCacheKey {
    wordmark: StageWordmark,
    bucket_w: i32,
}

/// Precomputed 2x Retina mask, 3D bevel normals, bevel shoulder factor, and blurred contact shadow
/// shared across quantized tilt frames for the same `(wordmark, bucket_w)`.
struct WordmarkGeometry {
    logical_w: f32,
    logical_h: f32,
    px_w: usize,
    px_h: usize,
    alpha: Vec<f32>,
    bevel_u: Vec<f32>,
    nx: Vec<f32>,
    ny: Vec<f32>,
    nz: Vec<f32>,
    shadow: Vec<f32>,
    glyph_min_x: usize,
    glyph_max_x: usize,
    glyph_min_y: usize,
    glyph_max_y: usize,
}

struct CachedGeom {
    key: GeomCacheKey,
    geom: Arc<WordmarkGeometry>,
}

thread_local! {
    static WORDMARK_CACHE: RefCell<VecDeque<CachedWordmark>> =
        const { RefCell::new(VecDeque::new()) };
    static GEOM_CACHE: RefCell<VecDeque<CachedGeom>> =
        const { RefCell::new(VecDeque::new()) };
}

#[derive(Clone, Copy)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

impl Vec3 {
    #[inline]
    const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    #[inline]
    fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    #[inline]
    fn normalize(self) -> Self {
        let len_sq = self.dot(self);
        if len_sq <= 1.0e-12 {
            return Self::new(0.0, 0.0, 1.0);
        }
        let inv = len_sq.sqrt().recip();
        Self::new(self.x * inv, self.y * inv, self.z * inv)
    }
}

#[derive(Clone, Copy)]
struct Rgb {
    r: f32,
    g: f32,
    b: f32,
}

impl Rgb {
    #[inline]
    const fn new(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b }
    }

    #[inline]
    fn lerp(self, other: Self, t: f32) -> Self {
        Self::new(
            self.r + (other.r - self.r) * t,
            self.g + (other.g - self.g) * t,
            self.b + (other.b - self.b) * t,
        )
    }

    #[inline]
    fn scale(self, s: f32) -> Self {
        Self::new(self.r * s, self.g * s, self.b * s)
    }

    #[inline]
    fn add(self, other: Self) -> Self {
        Self::new(self.r + other.r, self.g + other.g, self.b + other.b)
    }

    #[inline]
    fn mul(self, other: Self) -> Self {
        Self::new(self.r * other.r, self.g * other.g, self.b * other.b)
    }
}

#[inline]
fn srgb_to_linear_ch(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb_ch(c: f32) -> f32 {
    let clamped = c.clamp(0.0, 1.0);
    if clamped <= 0.003_130_8 {
        clamped * 12.92
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
fn rgb_from_hex_linear(hex: u32) -> Rgb {
    let r = ((hex >> 16) & 0xff) as f32 / 255.0;
    let g = ((hex >> 8) & 0xff) as f32 / 255.0;
    let b = (hex & 0xff) as f32 / 255.0;
    Rgb::new(
        srgb_to_linear_ch(r),
        srgb_to_linear_ch(g),
        srgb_to_linear_ch(b),
    )
}

#[inline]
fn aces_filmic(x: f32) -> f32 {
    let x = x.max(0.0);
    ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0)
}

#[inline]
fn tonemap_to_srgb(hdr: Rgb, exposure: f32) -> Rgb {
    Rgb::new(
        linear_to_srgb_ch(aces_filmic(hdr.r * exposure)),
        linear_to_srgb_ch(aces_filmic(hdr.g * exposure)),
        linear_to_srgb_ch(aces_filmic(hdr.b * exposure)),
    )
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 1D squared Euclidean distance transform in O(n) time (Felzenszwalb & Huttenlocher).
fn edt_1d(f: &[f32], out: &mut [f32], v: &mut [usize], z: &mut [f64]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut k: usize = 0;
    v[0] = 0;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    for q in 1..n {
        let fq = f64::from(f[q]);
        let qf = q as f64;
        let s = loop {
            let vk = v[k];
            let vkf = vk as f64;
            let intersect = ((fq + qf * qf) - (f64::from(f[vk]) + vkf * vkf)) / (2.0 * (qf - vkf));
            if intersect <= z[k] {
                if k == 0 {
                    break intersect;
                }
                k -= 1;
            } else {
                break intersect;
            }
        };
        k += 1;
        v[k] = q;
        z[k] = s;
        z[k + 1] = f64::INFINITY;
    }
    let mut idx = 0;
    for (q, dst) in out.iter_mut().enumerate() {
        let qf = q as f64;
        while z[idx + 1] < qf {
            idx += 1;
        }
        let vk = v[idx];
        let d = qf - vk as f64;
        *dst = (d * d + f64::from(f[vk])) as f32;
    }
}

/// Computes exact 2D Euclidean distance inside the glyph mask to the nearest exterior pixel.
fn edt_2d_interior(alpha: &[f32], w: usize, h: usize) -> Vec<f32> {
    let n = w * h;
    let mut tmp = vec![0.0f32; n];
    let mut dist = vec![0.0f32; n];
    let max_dim = w.max(h);
    let mut col_in = vec![0.0f32; h];
    let mut col_out = vec![0.0f32; h];
    let mut v = vec![0usize; max_dim];
    let mut z = vec![0.0f64; max_dim + 1];

    // Pass 1: columns
    for x in 0..w {
        for y in 0..h {
            let a = alpha[y * w + x];
            col_in[y] = if a >= 0.5 { EDT_INF } else { 0.0 };
        }
        edt_1d(&col_in, &mut col_out, &mut v, &mut z);
        for y in 0..h {
            tmp[y * w + x] = col_out[y];
        }
    }

    // Pass 2: rows
    let mut row_out = vec![0.0f32; w];
    for y in 0..h {
        let row_start = y * w;
        edt_1d(&tmp[row_start..row_start + w], &mut row_out, &mut v, &mut z);
        for x in 0..w {
            let d = row_out[x].max(0.0).sqrt();
            // Subpixel anti-aliased boundary refinement removes pixel-grid stepping on bevels.
            let a = alpha[row_start + x];
            dist[row_start + x] = if a <= 0.002 {
                0.0
            } else if d <= 1.5 {
                (d - 0.5 + a).max(0.0)
            } else {
                d
            };
        }
    }
    dist
}

/// Fast separable 5-tap `[1, 4, 6, 4, 1] / 16` Gaussian smoothing pass on a scalar field.
fn smooth_field_5tap(src: &[f32], dst: &mut [f32], scratch: &mut [f32], w: usize, h: usize) {
    let wm1 = w.saturating_sub(1);
    let hm1 = h.saturating_sub(1);
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let x_m2 = x.saturating_sub(2);
            let x_m1 = x.saturating_sub(1);
            let x_p1 = (x + 1).min(wm1);
            let x_p2 = (x + 2).min(wm1);
            scratch[row + x] = (src[row + x_m2]
                + 4.0 * src[row + x_m1]
                + 6.0 * src[row + x]
                + 4.0 * src[row + x_p1]
                + src[row + x_p2])
                * 0.0625;
        }
    }
    for y in 0..h {
        let y_m2 = y.saturating_sub(2) * w;
        let y_m1 = y.saturating_sub(1) * w;
        let y_0 = y * w;
        let y_p1 = (y + 1).min(hm1) * w;
        let y_p2 = (y + 2).min(hm1) * w;
        for x in 0..w {
            dst[y_0 + x] = (scratch[y_m2 + x]
                + 4.0 * scratch[y_m1 + x]
                + 6.0 * scratch[y_0 + x]
                + 4.0 * scratch[y_p1 + x]
                + scratch[y_p2 + x])
                * 0.0625;
        }
    }
}

/// Fast O(W*H) separable box blur (3 passes approximates a smooth Gaussian contact shadow).
fn box_blur_separable(buf: &mut [f32], scratch: &mut [f32], w: usize, h: usize, radius: usize) {
    if radius == 0 || w == 0 || h == 0 {
        return;
    }
    let inv = 1.0 / (2 * radius + 1) as f32;
    let r_i = radius as isize;
    let w_i = w as isize;
    let h_i = h as isize;

    // Horizontal pass
    for y in 0..h {
        let row = y * w;
        let mut sum = 0.0f32;
        for k in -r_i..=r_i {
            let sx = k.clamp(0, w_i - 1) as usize;
            sum += buf[row + sx];
        }
        for x in 0..w {
            scratch[row + x] = sum * inv;
            let add_x = (x as isize + r_i + 1).clamp(0, w_i - 1) as usize;
            let sub_x = (x as isize - r_i).clamp(0, w_i - 1) as usize;
            sum += buf[row + add_x] - buf[row + sub_x];
        }
    }

    // Vertical pass
    for x in 0..w {
        let mut sum = 0.0f32;
        for k in -r_i..=r_i {
            let sy = k.clamp(0, h_i - 1) as usize;
            sum += scratch[sy * w + x];
        }
        for y in 0..h {
            buf[y * w + x] = sum * inv;
            let add_y = (y as isize + r_i + 1).clamp(0, h_i - 1) as usize;
            let sub_y = (y as isize - r_i).clamp(0, h_i - 1) as usize;
            sum += scratch[add_y * w + x] - scratch[sub_y * w + x];
        }
    }
}

/// Bilinear alpha sample from the rasterized 2x Retina mask.
#[inline]
fn sample_bilinear(buf: &[f32], w: usize, h: usize, fx: f32, fy: f32) -> f32 {
    if fx < 0.0 || fy < 0.0 {
        return 0.0;
    }
    let x0 = fx.floor() as usize;
    let y0 = fy.floor() as usize;
    if x0 + 1 >= w || y0 + 1 >= h {
        return 0.0;
    }
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let row0 = y0 * w + x0;
    let row1 = row0 + w;
    let a00 = buf[row0];
    let a10 = buf[row0 + 1];
    let a01 = buf[row1];
    let a11 = buf[row1 + 1];
    let top = a00 + (a10 - a00) * tx;
    let bot = a01 + (a11 - a01) * tx;
    top + (bot - top) * ty
}

fn build_geometry(wordmark: StageWordmark, bucket_w: i32) -> Option<Arc<WordmarkGeometry>> {
    let key = GeomCacheKey { wordmark, bucket_w };
    if let Some(hit) = GEOM_CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|c| c.key == key)
            .map(|c| Arc::clone(&c.geom))
    }) {
        return Some(hit);
    }

    let svg = wordmark.template_svg();
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let natural = tree.size();
    let nw = natural.width().max(1.0);
    let nh = natural.height().max(1.0);

    let target_w = nw.min(bucket_w as f32).max(180.0);
    let scale_logical = target_w / nw;
    let logical_w = (nw * scale_logical).round().max(16.0);
    let logical_h = (nh * scale_logical).round().max(16.0);

    let px_w = (logical_w * WORDMARK_SCALE).round().max(4.0) as usize;
    let px_h = (logical_h * WORDMARK_SCALE).round().max(4.0) as usize;
    let mut pix = Pixmap::new(px_w as u32, px_h as u32)?;
    let sx = px_w as f32 / nw;
    let sy = px_h as f32 / nh;
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pix.as_mut());

    let n = px_w * px_h;
    let mut alpha = vec![0.0f32; n];
    let mut glyph_min_x = px_w;
    let mut glyph_max_x = 0usize;
    let mut glyph_min_y = px_h;
    let mut glyph_max_y = 0usize;

    for (idx, px_bytes) in pix.data().as_chunks::<4>().0.iter().enumerate() {
        let a = f32::from(px_bytes[3]) / 255.0;
        alpha[idx] = a;
        if a > 0.01 {
            let x = idx % px_w;
            let y = idx / px_w;
            glyph_min_x = glyph_min_x.min(x);
            glyph_max_x = glyph_max_x.max(x);
            glyph_min_y = glyph_min_y.min(y);
            glyph_max_y = glyph_max_y.max(y);
        }
    }
    if glyph_min_x > glyph_max_x {
        return None;
    }

    // 1. Exact 2D Euclidean Distance Transform inside the glyph silhouette, then smooth out
    // diagonal raster staircase ripples so bevel reflections glide like poured liquid chrome.
    let mut dist = edt_2d_interior(&alpha, px_w, px_h);
    let mut dist_tmp = vec![0.0f32; n];
    let mut scratch = vec![0.0f32; n];
    smooth_field_5tap(&dist, &mut dist_tmp, &mut scratch, px_w, px_h);
    smooth_field_5tap(&dist_tmp, &mut dist, &mut scratch, px_w, px_h);

    // 2. Sculpt a sleek CNC-machined rounded bevel framing a wide, gently crowned mirror face
    // (avoiding pointy pyramid miter creases down narrow stems, matching Cinema4D / title3d.js).
    let bevel_r = (px_w as f32 * 0.0072).clamp(5.2, 7.8);
    let mut height = vec![0.0f32; n];
    let mut bevel_u = vec![0.0f32; n];
    for i in 0..n {
        let d = dist[i];
        if d <= 0.0 {
            continue;
        }
        let u = (d / bevel_r).clamp(0.0, 1.0);
        bevel_u[i] = u;
        // Smooth C1 rounded fillet: steep at the rim, easing cleanly to flat at u = 1.
        let fillet = 1.0 - (1.0 - u).powi(3);
        let dome = (1.0 - (1.0 - u) * (1.0 - u)).max(0.0).sqrt();
        let bevel_h = fillet * 0.45 + dome * 0.55;
        // Broad, gentle pillow crown across the interior face for organic liquid reflections.
        let crown_u = ((d - bevel_r) / (bevel_r * 3.8)).clamp(0.0, 1.0);
        let crown_h = smoothstep(0.0, 1.0, crown_u) * 0.14;
        height[i] = (bevel_h + crown_h) * bevel_r * 0.88;
    }

    // Two additional 5-tap Gaussian passes on the heightfield produce glass-smooth normals.
    let mut height_sm = vec![0.0f32; n];
    smooth_field_5tap(&height, &mut height_sm, &mut scratch, px_w, px_h);
    smooth_field_5tap(&height_sm, &mut height, &mut scratch, px_w, px_h);

    // 3. Compute 3D unit surface normals via 3x3 Scharr gradients + studio horizon curvature.
    let mut nx = vec![0.0f32; n];
    let mut ny = vec![0.0f32; n];
    let mut nz = vec![1.0f32; n];
    let span_x = (glyph_max_x.saturating_sub(glyph_min_x)).max(1) as f32;
    let span_y = (glyph_max_y.saturating_sub(glyph_min_y)).max(1) as f32;
    let normal_strength = 1.18;

    for y in 1..px_h.saturating_sub(1) {
        let row_t = (y - 1) * px_w;
        let row_c = y * px_w;
        let row_b = (y + 1) * px_w;
        // uv_y: +1 at top of sculpture, -1 at bottom (matches 3D world +Y up).
        let uv_y = 1.0 - 2.0 * ((y as f32 - glyph_min_y as f32) / span_y).clamp(0.0, 1.0);
        for x in 1..px_w.saturating_sub(1) {
            let idx = row_c + x;
            if alpha[idx] <= 0.002 && dist[idx] <= 0.002 {
                continue;
            }
            let tl = height[row_t + x - 1];
            let t = height[row_t + x];
            let tr = height[row_t + x + 1];
            let l = height[row_c + x - 1];
            let r = height[row_c + x + 1];
            let bl = height[row_b + x - 1];
            let b = height[row_b + x];
            let br = height[row_b + x + 1];

            // Rotation-invariant 3x3 Scharr derivative weights (3, 10, 3) / 32.
            let gx = (-3.0 * tl + 3.0 * tr - 10.0 * l + 10.0 * r - 3.0 * bl + 3.0 * br) * 0.03125;
            let gy = (-3.0 * tl - 10.0 * t - 3.0 * tr + 3.0 * bl + 10.0 * b + 3.0 * br) * 0.03125;

            let uv_x = 2.0 * ((x as f32 - glyph_min_x as f32) / span_x).clamp(0.0, 1.0) - 1.0;
            // Sculptural studio perspective curvature: upper line reflects cobalt sky, center
            // cuts the bright white horizon flash, lower line catches glowing coral reflections.
            let wave_x = 0.035 * (uv_x * 5.2 + uv_y * 1.8).sin();
            let wave_y = 0.048 * (uv_x * 3.8 - uv_y * 2.2).cos();
            let n_vec = Vec3::new(
                -gx * normal_strength + uv_x * 0.14 + wave_x,
                gy * normal_strength + uv_y * 0.28 + wave_y,
                1.0,
            )
            .normalize();
            nx[idx] = n_vec.x;
            ny[idx] = n_vec.y;
            nz[idx] = n_vec.z;
        }
    }

    // 4. Grounded studio contact shadow underneath (shifted down-right, 3-pass Gaussian blur).
    let scale_ref = (px_w as f32 / 960.0).clamp(0.45, 1.25);
    let sh_dx = (11.0 * scale_ref).round() as isize;
    let sh_dy = (19.0 * scale_ref).round() as isize;
    let mut shadow = vec![0.0f32; n];
    for y in 0..px_h {
        let sy = y as isize - sh_dy;
        if sy < 0 || sy >= px_h as isize {
            continue;
        }
        let src_row = sy as usize * px_w;
        let dst_row = y * px_w;
        for x in 0..px_w {
            let sx = x as isize - sh_dx;
            if sx < 0 || sx >= px_w as isize {
                continue;
            }
            shadow[dst_row + x] = alpha[src_row + sx as usize];
        }
    }
    let blur_r = (9.0 * scale_ref).round().clamp(4.0, 13.0) as usize;
    for _ in 0..3 {
        box_blur_separable(&mut shadow, &mut scratch, px_w, px_h, blur_r);
    }

    let geom = Arc::new(WordmarkGeometry {
        logical_w,
        logical_h,
        px_w,
        px_h,
        alpha,
        bevel_u,
        nx,
        ny,
        nz,
        shadow,
        glyph_min_x,
        glyph_max_x,
        glyph_min_y,
        glyph_max_y,
    });

    GEOM_CACHE.with(|cache| {
        let mut q = cache.borrow_mut();
        q.retain(|c| c.key != key);
        q.push_back(CachedGeom {
            key,
            geom: Arc::clone(&geom),
        });
        while q.len() > MAX_GEOM_CACHE {
            q.pop_front();
        }
    });
    Some(geom)
}

/// Samples the piecewise-linear studio chrome horizon gradient in linear HDR space.
fn sample_horizon(t: f32, stops: &[(f32, Rgb)]) -> Rgb {
    let tc = t.clamp(0.0, 1.0);
    for pair in stops.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if tc <= t1 {
            let u = ((tc - t0) / (t1 - t0).max(1.0e-5)).clamp(0.0, 1.0);
            return c0.lerp(c1, u);
        }
    }
    stops.last().map_or(Rgb::new(0.0, 0.0, 0.0), |s| s.1)
}

struct ChromePalette {
    horizon: [(f32, Rgb); 10],
    key_white: Rgb,
    rim_coral: Rgb,
    rim_teal: Rgb,
    rim_cobalt: Rgb,
    side_base: Rgb,
    side_highlight: Rgb,
    shadow_srgb: Rgb,
    shadow_alpha: f32,
    exposure: f32,
    iridescence_amt: f32,
    edge_darkening: f32,
    edge_rim_boost: f32,
}

fn build_palette(dark: bool) -> ChromePalette {
    if dark {
        // Mirror Liquid Chrome modeled after kino-site/src/title3d.js:
        // midnight -> deep cobalt -> electric blue -> bright silver -> HDR white horizon flash ->
        // warm peach -> glowing coral -> deep ember -> obsidian.
        ChromePalette {
            horizon: [
                (0.000, rgb_from_hex_linear(0x060b18)),
                (0.240, rgb_from_hex_linear(0x1b40a0)),
                (0.385, rgb_from_hex_linear(0x478aff).scale(1.15)),
                (0.458, rgb_from_hex_linear(0xd6e6ff).scale(1.30)),
                (0.496, rgb_from_hex_linear(0xffffff).scale(2.15)),
                (0.514, rgb_from_hex_linear(0xffd3c2).scale(1.45)),
                (0.562, rgb_from_hex_linear(0xff5a36).scale(1.35)),
                (0.650, rgb_from_hex_linear(0x5c190c)),
                (0.790, rgb_from_hex_linear(0x111216)),
                (1.000, rgb_from_hex_linear(0x06080d)),
            ],
            key_white: rgb_from_hex_linear(0xffffff).scale(2.4),
            rim_coral: rgb_from_hex_linear(0xff5a36).scale(2.0),
            rim_teal: rgb_from_hex_linear(0x19c2b0).scale(1.90),
            rim_cobalt: rgb_from_hex_linear(0x6e88b0).scale(0.85),
            side_base: rgb_from_hex_linear(0x0b101b),
            side_highlight: rgb_from_hex_linear(0x314569),
            shadow_srgb: Rgb::new(0.01, 0.012, 0.02),
            shadow_alpha: 0.64,
            exposure: 1.15,
            iridescence_amt: 0.20,
            edge_darkening: 0.0,
            edge_rim_boost: 0.42,
        }
    } else {
        // Smoked Titanium / Dark Liquid Mercury Chrome for warm alabaster (#eceae4):
        // deep obsidian-slate -> gunmetal cobalt -> brushed steel -> crisp silver-white flash ->
        // warm copper-coral -> deep espresso -> charcoal.
        ChromePalette {
            horizon: [
                (0.000, rgb_from_hex_linear(0x0a0f1a)),
                (0.220, rgb_from_hex_linear(0x1d3158)),
                (0.370, rgb_from_hex_linear(0x5a76aa)),
                (0.455, rgb_from_hex_linear(0xd8e4f7).scale(1.05)),
                (0.495, rgb_from_hex_linear(0xf5f9ff).scale(1.55)),
                (0.518, rgb_from_hex_linear(0xeb9c80).scale(1.05)),
                (0.568, rgb_from_hex_linear(0xd45a36).scale(1.10)),
                (0.665, rgb_from_hex_linear(0x3d1e15)),
                (0.815, rgb_from_hex_linear(0x181211)),
                (1.000, rgb_from_hex_linear(0x090c12)),
            ],
            key_white: rgb_from_hex_linear(0xf5f9ff).scale(1.55),
            rim_coral: rgb_from_hex_linear(0xd45a36).scale(1.40),
            rim_teal: rgb_from_hex_linear(0x149a8c).scale(1.25),
            rim_cobalt: rgb_from_hex_linear(0x4b6288).scale(0.65),
            side_base: rgb_from_hex_linear(0x080c14),
            side_highlight: rgb_from_hex_linear(0x273652),
            shadow_srgb: Rgb::new(0.04, 0.055, 0.09),
            shadow_alpha: 0.24,
            exposure: 1.02,
            iridescence_amt: 0.14,
            edge_darkening: 0.34,
            edge_rim_boost: 0.0,
        }
    }
}

/// Subtle physical thin-film iridescence tint driven by viewing angle `ndotv` (glides cleanly
/// from cool silver-cyan to warm champagne-amber with zero purple/magenta cast).
#[inline]
fn thin_film_tint(ndotv: f32) -> Rgb {
    let u = (1.0 - ndotv).clamp(0.0, 1.0);
    let cool = Rgb::new(0.88, 0.98, 1.08);
    let warm = Rgb::new(1.08, 0.99, 0.90);
    cool.lerp(warm, smoothstep(0.15, 0.85, u))
}

#[derive(Clone, Copy)]
struct StudioLights {
    key: Vec3,
    coral: Vec3,
    teal: Vec3,
    cobalt: Vec3,
}

impl StudioLights {
    fn standard() -> Self {
        Self {
            key: Vec3::new(-0.08, 0.80, 0.59).normalize(),
            coral: Vec3::new(-0.88, 0.14, 0.45).normalize(),
            teal: Vec3::new(0.88, 0.04, 0.47).normalize(),
            cobalt: Vec3::new(0.0, -0.82, 0.57).normalize(),
        }
    }
}

/// Shades a single front/bevel chrome pixel in straight sRGB `[0, 1]`.
#[inline]
fn shade_front_chrome(
    n: Vec3,
    v: Vec3,
    bevel_u: f32,
    pal: &ChromePalette,
    lights: &StudioLights,
) -> Rgb {
    let ndotv = n.dot(v).clamp(0.0, 1.0);
    // Reflected studio ray R = 2*(N.V)*N - V
    let r = Vec3::new(
        2.0 * ndotv * n.x - v.x,
        2.0 * ndotv * n.y - v.y,
        2.0 * ndotv * n.z - v.z,
    )
    .normalize();

    // Classic chrome horizon line sweeping along R.y + R.x * 0.14
    let h_coord = r.y + r.x * 0.14;
    let h_t = (0.50 - h_coord * 0.54).clamp(0.0, 1.0);
    let mut hdr = sample_horizon(h_t, &pal.horizon);

    // Overhead white studio key softbox (broad glossy reflection + crisp specular core).
    let key_dot = r.dot(lights.key).max(0.0);
    let key_broad = key_dot.powi(10) * 0.32;
    let key_sharp = key_dot.powi(48) * 1.15;
    hdr = hdr.add(pal.key_white.scale(key_broad + key_sharp));

    // Left coral vertical strip softbox + right teal vertical strip softbox + subtle cool steel
    // under-rim (strictly on sharp lower bevels so red+blue never blends into purple on faces).
    let coral_dot = r.dot(lights.coral).max(0.0);
    let teal_dot = r.dot(lights.teal).max(0.0);
    let cobalt_dot = r.dot(lights.cobalt).max(0.0);
    hdr = hdr.add(
        pal.rim_coral
            .scale(coral_dot.powi(8) * 0.48 + coral_dot.powi(32) * 0.65),
    );
    hdr = hdr.add(
        pal.rim_teal
            .scale(teal_dot.powi(8) * 0.48 + teal_dot.powi(32) * 0.62),
    );
    hdr = hdr.add(pal.rim_cobalt.scale(cobalt_dot.powi(10) * 0.30));

    // Crisp specular bevel glint right along the rounded shoulder transition.
    let shoulder = (1.0 - (bevel_u - 0.36).abs() / 0.36).clamp(0.0, 1.0);
    let bevel_glint = shoulder * shoulder * key_dot.powi(14) * 0.78;
    hdr = hdr.add(pal.key_white.scale(bevel_glint));

    // Fresnel grazing boost and subtle thin-film iridescence (matching title3d.js IOR 1.7).
    let fresnel = (1.0 - ndotv).powi(3);
    let film = thin_film_tint(ndotv);
    let tinted = hdr.mul(film);
    hdr = hdr.lerp(tinted, pal.iridescence_amt * (0.45 + 0.55 * fresnel));

    // Dark mode: crisp illuminated edge rim so dark reflections pop cleanly off #08090c.
    if pal.edge_rim_boost > 0.0 {
        let rim_mix = if n.x < 0.0 {
            pal.rim_coral.lerp(pal.key_white, 0.52)
        } else {
            pal.rim_teal.lerp(pal.key_white, 0.58)
        };
        hdr = hdr.add(rim_mix.scale(fresnel * pal.edge_rim_boost));
    }

    // Light mode: subtle dark-mercury edge containment so bright horizon flashes stay razor sharp
    // against warm alabaster #eceae4.
    if pal.edge_darkening > 0.0 {
        let edge_outer = (1.0 - smoothstep(0.0, 0.32, bevel_u)) * pal.edge_darkening;
        hdr = hdr.scale(1.0 - edge_outer);
    }

    tonemap_to_srgb(hdr, pal.exposure)
}

/// Shades a single 3D metallic depth extrusion sidewall sample in straight sRGB `[0, 1]`.
#[inline]
fn shade_extrusion_sidewall(
    t: f32,
    snx: f32,
    sny: f32,
    pal: &ChromePalette,
    lights: &StudioLights,
) -> Rgb {
    // Smooth outward sidewall normal derived from the pre-smoothed 3D bevel normal field.
    let n_side = Vec3::new(snx, sny, 0.24).normalize();
    // Recessed ambient occlusion crease immediately behind the front bevel, brightening smoothly
    // along the machined metallic wall with a subtle rear rim catch.
    let ao = 0.28 + 0.72 * smoothstep(0.0, 0.30, t);
    let rear_rim = smoothstep(0.80, 1.0, t) * 0.24;
    let depth_fade = 1.0 - 0.18 * t;

    let coral_kick = n_side.dot(lights.coral).max(0.0).powi(4) * 0.34;
    let teal_kick = n_side.dot(lights.teal).max(0.0).powi(4) * 0.32;
    let cobalt_kick = n_side.dot(lights.cobalt).max(0.0).powi(3) * 0.24;
    // Sleek metallic sheen where the curved wall turns toward the overhead light.
    let wall_sheen = (1.0 - (n_side.x - 0.35).abs() * 1.4)
        .clamp(0.0, 1.0)
        .powi(2);

    let mut hdr = pal
        .side_base
        .lerp(
            pal.side_highlight,
            (0.18 + 0.62 * wall_sheen + rear_rim).clamp(0.0, 1.0),
        )
        .scale(ao * depth_fade);
    hdr = hdr.add(pal.rim_coral.scale(coral_kick * ao));
    hdr = hdr.add(pal.rim_teal.scale(teal_kick * ao));
    hdr = hdr.add(pal.rim_cobalt.scale(cobalt_kick * ao));

    tonemap_to_srgb(hdr, pal.exposure)
}

/// Renders the full 3D liquid-chrome wordmark into a straight RGBA8 buffer `(width, height, rgba)`.
fn render_wordmark_rgba(geom: &WordmarkGeometry, dark: bool, tilt_x: f32, tilt_y: f32) -> Vec<u8> {
    let w = geom.px_w;
    let h = geom.px_h;
    let mut out = vec![0u8; w * h * 4];

    let pal = build_palette(dark);
    let lights = StudioLights::standard();
    let v = Vec3::new(tilt_x * 0.30, tilt_y * 0.24, 1.0).normalize();

    let scale_ref = (w as f32 / 960.0).clamp(0.45, 1.25);
    let ex_total = (8.5 - tilt_x * 2.6) * scale_ref;
    let ey_total = (13.0 - tilt_y * 2.2) * scale_ref;
    let ext_pad_x = ex_total.abs().ceil() as usize + 2;
    let ext_pad_y = ey_total.abs().ceil() as usize + 2;

    let ext_min_x = geom.glyph_min_x.saturating_sub(ext_pad_x);
    let ext_max_x = (geom.glyph_max_x + ext_pad_x).min(w - 1);
    let ext_min_y = geom.glyph_min_y.saturating_sub(ext_pad_y);
    let ext_max_y = (geom.glyph_max_y + ext_pad_y).min(h - 1);

    for y in 0..h {
        let row = y * w;
        let in_ext_y = y >= ext_min_y && y <= ext_max_y;
        for x in 0..w {
            let idx = row + x;
            let front_a = geom.alpha[idx];
            let sh = geom.shadow[idx] * pal.shadow_alpha;

            // Fast skip for completely transparent pixels outside the glyph + extrusion + shadow.
            if front_a <= 0.002 && sh <= 0.002 && (!in_ext_y || x < ext_min_x || x > ext_max_x) {
                continue;
            }

            // Front-to-back premultiplied-alpha accumulation (Porter-Duff dst-over).
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;

            // 1. Front sculpted liquid-chrome face + bevel.
            if front_a > 0.002 {
                let n = Vec3::new(geom.nx[idx], geom.ny[idx], geom.nz[idx]);
                let c = shade_front_chrome(n, v, geom.bevel_u[idx], &pal, &lights);
                acc_r = c.r * front_a;
                acc_g = c.g * front_a;
                acc_b = c.b * front_a;
                acc_a = front_a;
            }

            // 2. Stepped 3D metallic depth extrusion behind the front face (skipped for opaque
            // interior pixels, so only the visible extrusion rim pays the step cost).
            if acc_a < 0.995 && in_ext_y && x >= ext_min_x && x <= ext_max_x {
                for step in 1..=EXTRUSION_STEPS {
                    let t = step as f32 / EXTRUSION_STEPS as f32;
                    let sx = x as f32 - ex_total * t;
                    let sy = y as f32 - ey_total * t;
                    let la = sample_bilinear(&geom.alpha, w, h, sx, sy);
                    if la <= 0.015 {
                        continue;
                    }
                    let snx = sample_bilinear(&geom.nx, w, h, sx, sy);
                    let sny = sample_bilinear(&geom.ny, w, h, sx, sy);
                    let side_c = shade_extrusion_sidewall(t, snx, sny, &pal, &lights);
                    let remain = 1.0 - acc_a;
                    acc_r += remain * side_c.r * la;
                    acc_g += remain * side_c.g * la;
                    acc_b += remain * side_c.b * la;
                    acc_a += remain * la;
                    if acc_a >= 0.995 {
                        break;
                    }
                }
            }

            // 3. Soft grounded studio contact shadow underneath.
            if acc_a < 0.995 && sh > 0.002 {
                let remain = 1.0 - acc_a;
                acc_r += remain * pal.shadow_srgb.r * sh;
                acc_g += remain * pal.shadow_srgb.g * sh;
                acc_b += remain * pal.shadow_srgb.b * sh;
                acc_a += remain * sh;
            }

            if acc_a > 0.002 {
                let inv_a = acc_a.recip();
                let o = idx * 4;
                out[o] = ((acc_r * inv_a).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                out[o + 1] = ((acc_g * inv_a).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                out[o + 2] = ((acc_b * inv_a).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                out[o + 3] = (acc_a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
    }
    out
}

/// Converts a straight RGBA8 buffer into a GPUI `RenderImage` (straight BGRA8 pixel order).
fn rgba_to_render_image(rgba: &[u8], w: u32, h: u32) -> Option<Arc<RenderImage>> {
    let mut bgra = vec![0u8; rgba.len()];
    for (s, d) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(bgra.as_chunks_mut::<4>().0)
    {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
    let buf = RgbaImage::from_raw(w, h, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(buf)])))
}

/// Quantizes `(tilt_x, tilt_y)` into discrete `(qx, qy)` cache buckets (~9x5 grid) so live
/// pointer and ambient breath motion glides smoothly across cached chrome frames with zero CPU
/// churn.
#[inline]
fn quantize_tilt(tilt_x: f32, tilt_y: f32) -> (i32, i32, f32, f32) {
    let tx = tilt_x.clamp(-1.0, 1.0);
    let ty = tilt_y.clamp(-1.0, 1.0);
    let qx = (tx * TILT_X_HALF_STEPS as f32)
        .round()
        .clamp(-TILT_X_HALF_STEPS as f32, TILT_X_HALF_STEPS as f32) as i32;
    let qy = (ty * TILT_Y_HALF_STEPS as f32)
        .round()
        .clamp(-TILT_Y_HALF_STEPS as f32, TILT_Y_HALF_STEPS as f32) as i32;
    (
        qx,
        qy,
        qx as f32 / TILT_X_HALF_STEPS as f32,
        qy as f32 / TILT_Y_HALF_STEPS as f32,
    )
}

/// Renders (or retrieves from thread-local LRU cache) the sculpted 3D liquid-chrome wordmark
/// scaled cleanly to fit `max_w`, lit according to `dark` and live studio tilt `(tilt_x, tilt_y)`.
pub(crate) fn render_wordmark(
    wordmark: StageWordmark,
    max_w: f32,
    dark: bool,
    tilt_x: f32,
    tilt_y: f32,
) -> Option<WordmarkCard> {
    let bucket_w = ((max_w.clamp(180.0, 560.0) / 16.0).round() * 16.0) as i32;
    let (qx, qy, snapped_x, snapped_y) = quantize_tilt(tilt_x, tilt_y);
    let cache_key = WordmarkCacheKey {
        wordmark,
        dark,
        bucket_w,
        qx,
        qy,
    };

    if let Some(hit) = WORDMARK_CACHE.with(|cache| {
        let mut q = cache.borrow_mut();
        if let Some(pos) = q.iter().position(|c| c.key == cache_key) {
            let entry = q.remove(pos)?;
            let card = entry.card.clone();
            q.push_back(entry);
            Some(card)
        } else {
            None
        }
    }) {
        return Some(hit);
    }

    let geom = build_geometry(wordmark, bucket_w)?;
    let rgba = render_wordmark_rgba(&geom, dark, snapped_x, snapped_y);
    let image = rgba_to_render_image(&rgba, geom.px_w as u32, geom.px_h as u32)?;

    let card = WordmarkCard {
        image,
        width: geom.logical_w,
        height: geom.logical_h,
    };
    WORDMARK_CACHE.with(|cache| {
        let mut q = cache.borrow_mut();
        q.retain(|c| c.key != cache_key);
        q.push_back(CachedWordmark {
            key: cache_key,
            card: card.clone(),
        });
        while q.len() > MAX_WORDMARK_CACHE {
            q.pop_front();
        }
    });
    Some(card)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_WORDMARKS: [StageWordmark; 11] = [
        StageWordmark::KinoCooking,
        StageWordmark::FindingRhythm,
        StageWordmark::StudyingCraft,
        StageWordmark::GatheringPieces,
        StageWordmark::CuttingEdit,
        StageWordmark::ShapingStory,
        StageWordmark::BuildingCut,
        StageWordmark::LockingBeat,
        StageWordmark::TuningMix,
        StageWordmark::CheckingFrame,
        StageWordmark::PolishingCut,
    ];

    #[test]
    fn every_custom_svg_wordmark_rasterizes_cleanly_in_dark_and_light() {
        for wm in ALL_WORDMARKS {
            let svg = wm.template_svg();
            assert!(
                !svg.contains("stroke=") && !svg.contains("fill=\"none\"") && svg.contains("<path"),
                "wordmark {} must be pure filled path geometry with zero corner brackets or strokes",
                wm.key()
            );
            for dark in [true, false] {
                let card = render_wordmark(wm, 520.0, dark, 0.15, -0.10)
                    .unwrap_or_else(|| panic!("wordmark {} failed to rasterize", wm.key()));
                assert!(
                    card.width >= 180.0 && card.width <= 528.0,
                    "unexpected width {} for {}",
                    card.width,
                    wm.key()
                );
                assert!(
                    card.height >= 120.0 && card.height <= 240.0,
                    "unexpected height {} for {}",
                    card.height,
                    wm.key()
                );
            }
        }
    }

    #[test]
    fn chrome_shader_produces_real_3d_depth_and_no_clipped_edges() {
        let geom = build_geometry(StageWordmark::KinoCooking, 480).expect("geometry");
        let rgba_dark = render_wordmark_rgba(&geom, true, 0.12, -0.08);
        let rgba_light = render_wordmark_rgba(&geom, false, 0.12, -0.08);

        // Verify zero border clipping: outermost 2px frame must remain fully transparent.
        for &(label, buf) in &[("dark", &rgba_dark), ("light", &rgba_light)] {
            for x in 0..geom.px_w {
                for y in [0, 1, geom.px_h - 2, geom.px_h - 1] {
                    let a = buf[(y * geom.px_w + x) * 4 + 3];
                    assert!(
                        a <= 2,
                        "{label} wordmark clipped top/bottom edge at ({x},{y}) alpha={a}"
                    );
                }
            }
            for y in 0..geom.px_h {
                for x in [0, 1, geom.px_w - 2, geom.px_w - 1] {
                    let a = buf[(y * geom.px_w + x) * 4 + 3];
                    assert!(
                        a <= 2,
                        "{label} wordmark clipped left/right edge at ({x},{y}) alpha={a}"
                    );
                }
            }
        }

        // Verify genuine multi-tone liquid-chrome specular range (both deep shadow and bright flash).
        let mut dark_min_lum = 255u8;
        let mut dark_max_lum = 0u8;
        for px in rgba_dark.as_chunks::<4>().0 {
            if px[3] >= 240 {
                let lum = ((u16::from(px[0]) * 77 + u16::from(px[1]) * 150 + u16::from(px[2]) * 29)
                    >> 8) as u8;
                dark_min_lum = dark_min_lum.min(lum);
                dark_max_lum = dark_max_lum.max(lum);
            }
        }
        assert!(
            dark_min_lum < 60 && dark_max_lum > 230,
            "expected high-contrast chrome specular range, got min={dark_min_lum} max={dark_max_lum}"
        );
    }

    #[test]
    fn different_project_ids_vary_phrases_across_moods() {
        let mut seen = std::collections::HashSet::new();
        for idx in 0..24 {
            let seed = project_seed(&format!("proj-{idx}"), "demo");
            seen.insert(StageWordmark::pick(WordmarkMood::Cooking, seed));
        }
        assert_eq!(seen.len(), 4);
    }

    #[test]
    fn export_wordmark_previews_when_requested() {
        let Ok(out_dir) = std::env::var("KINO_WORDMARK_PREVIEW_DIR") else {
            return;
        };
        std::fs::create_dir_all(&out_dir).expect("create preview dir");
        for wm in [StageWordmark::KinoCooking, StageWordmark::StudyingCraft] {
            let geom = build_geometry(wm, 512).expect("geometry");
            for (mode, dark, bg) in [
                ("dark", true, [0x08u8, 0x09, 0x0c]),
                ("light", false, [0xec, 0xea, 0xe4]),
            ] {
                let rgba = render_wordmark_rgba(&geom, dark, 0.14, -0.06);
                let pad = 64usize;
                let cw = geom.px_w + pad * 2;
                let ch = geom.px_h + pad * 2;
                let mut canvas = vec![0u8; cw * ch * 4];
                for px in canvas.as_chunks_mut::<4>().0 {
                    px[0] = bg[0];
                    px[1] = bg[1];
                    px[2] = bg[2];
                    px[3] = 255;
                }
                for y in 0..geom.px_h {
                    for x in 0..geom.px_w {
                        let s = (y * geom.px_w + x) * 4;
                        let d = ((y + pad) * cw + (x + pad)) * 4;
                        let a = f32::from(rgba[s + 3]) / 255.0;
                        for ch_idx in 0..3 {
                            let fg = f32::from(rgba[s + ch_idx]);
                            let bg_c = f32::from(bg[ch_idx]);
                            canvas[d + ch_idx] = (fg * a + bg_c * (1.0 - a)).round() as u8;
                        }
                        canvas[d + 3] = 255;
                    }
                }
                let img = RgbaImage::from_raw(cw as u32, ch as u32, canvas).expect("canvas");
                let path = std::path::Path::new(&out_dir).join(format!("{}-{mode}.png", wm.key()));
                img.save(&path).expect("save preview png");
            }
        }
    }
}
