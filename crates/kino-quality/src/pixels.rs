//! Pluggable `FrameProvider` trait and all 16 pixel-based quality rule analyzers.

use kino_schema::LayerType;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Mutex;

use kino_anim::{PROGRAM_EFFECT, media_frame_state};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::check_view::{
    CheckView, ViewItem, area, box_at, contrast_of, fill_colors_at, hex_rgba, intersection,
    luminance, overlap_area, paint_colors, round_box, runs, sec,
};
use crate::clip_flicker::{UnreadClip, clip_windows, not_checked};
use crate::flashing::{Cells, Flashes, Kind, flashes_in, luminance_transitions};
use crate::programs::{ProgramFacts, ProgramTime, SLOW_FRAME_MS, letters_near, touching};
use crate::techniques::{covered_at, techniques_used, transitions};
use crate::types::{
    CheckContext, Finding, FixSpec, QualityError, Rect, ReferenceFingerprint, ReferenceSpec,
    ScriptIssue, Severity, TextEntrances,
};

/// Rendered RGBA frame buffer passed to pixel quality analyzers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    /// Interleaved RGBA bytes (`width * height * 4`).
    pub pixels: Vec<u8>,
    /// Optional per-pixel coverage mask (`0..=255`) from layers in front of text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<Vec<u8>>,
    /// Script layer issues reported while drawing this frame.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub script_issues: Vec<ScriptIssue>,
}

impl RgbaFrame {
    /// Creates a solid-color RGBA frame.
    pub fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            pixels.extend_from_slice(&rgba);
        }
        Self {
            width,
            height,
            pixels,
            cover: None,
            script_issues: Vec::new(),
        }
    }

    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y * self.width + x) * 4) as usize;
        if idx + 3 < self.pixels.len() {
            [
                self.pixels[idx],
                self.pixels[idx + 1],
                self.pixels[idx + 2],
                self.pixels[idx + 3],
            ]
        } else {
            [0, 0, 0, 0]
        }
    }
}

/// Optional extended render options (hiding layers, soloing layers, etc.).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RenderFrameRequest {
    pub width: u32,
    pub height: u32,
    pub hide: Vec<String>,
    pub solo: Option<Vec<String>>,
    pub background: Option<String>,
    pub no_grain: bool,
    /// Animation ids of effects left out of the picture.
    pub skip_effects: Vec<String>,
    /// Text layers whose letters are left out while their effects still run.
    pub blank_text: Vec<String>,
    /// Animation ids of programs that paint the pixels whose loops ran out of turns magenta.
    pub show_cut: Vec<String>,
}

/// Pluggable frame renderer trait for the pixel quality rules.
///
/// Phase 4's `kino-render-gpu` implements this directly, and tests pass synthetic `RgbaFrame` providers.
pub trait FrameProvider: Send + Sync {
    fn render_rgba(
        &self,
        scene_id: &str,
        time: f64,
        width: u32,
        height: u32,
    ) -> Result<RgbaFrame, QualityError>;

    fn render_rgba_with_options(
        &self,
        scene_id: &str,
        time: f64,
        req: &RenderFrameRequest,
    ) -> Result<RgbaFrame, QualityError> {
        self.render_rgba(scene_id, time, req.width, req.height)
    }

    /// What each GPU program cost in the frame drawn last, where the GPU can tell.
    fn program_times(&self) -> Vec<ProgramTime> {
        Vec::new()
    }
}

/// Thread-safe frame cache wrapper avoiding duplicate renders across rules during one check run.
pub struct CachedFrameProvider<'a> {
    inner: &'a dyn FrameProvider,
    cache: Mutex<HashMap<String, RgbaFrame>>,
}

impl<'a> CachedFrameProvider<'a> {
    pub fn new(inner: &'a dyn FrameProvider) -> Self {
        Self {
            inner,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn render_with_options(
        &self,
        scene_id: &str,
        time: f64,
        req: &RenderFrameRequest,
    ) -> Result<RgbaFrame, QualityError> {
        let mut hide = req.hide.clone();
        hide.sort();
        let solo_key = req
            .solo
            .as_ref()
            .map(|s| {
                let mut v = s.clone();
                v.sort();
                v.join(",")
            })
            .unwrap_or_default();
        let key = format!(
            "{}|{}x{}|{}|{}|{}|{}|{}|{}|{}|{:.4}",
            scene_id,
            req.width,
            req.height,
            hide.join(","),
            solo_key,
            req.background.as_deref().unwrap_or(""),
            req.no_grain,
            req.skip_effects.join(","),
            req.blank_text.join(","),
            req.show_cut.join(","),
            time
        );
        if let Ok(guard) = self.cache.lock()
            && let Some(frame) = guard.get(&key)
        {
            return Ok(frame.clone());
        }
        let frame = self.inner.render_rgba_with_options(scene_id, time, req)?;
        if let Ok(mut guard) = self.cache.lock() {
            guard.insert(key, frame.clone());
        }
        Ok(frame)
    }

    /// A frame no other rule reads, drawn without keeping it (reference_drift's frame pairs).
    pub fn render_once(
        &self,
        scene_id: &str,
        time: f64,
        req: &RenderFrameRequest,
    ) -> Result<RgbaFrame, QualityError> {
        self.inner.render_rgba_with_options(scene_id, time, req)
    }
}

pub(crate) fn scaled_dims(view: &CheckView, max_width: u32) -> (u32, u32) {
    let w = (view.width.round() as u32).min(max_width).max(2);
    let h = ((w as f64 * view.height / view.width.max(1.0)).round() as u32).max(2);
    (w, h)
}

// ============================================================================
// Low-level image metrics
// ============================================================================

fn pixel_box(frame: &RgbaFrame, box_rect: Option<Rect>) -> (u32, u32, u32, u32) {
    match box_rect {
        None => (0, 0, frame.width, frame.height),
        Some(b) => {
            let x0 = (b.x0.floor().max(0.0) as u32).min(frame.width);
            let y0 = (b.y0.floor().max(0.0) as u32).min(frame.height);
            let x1 = (b.x1.ceil().max(0.0) as u32).min(frame.width);
            let y1 = (b.y1.ceil().max(0.0) as u32).min(frame.height);
            (x0, y0, x1, y1)
        }
    }
}

/// Mean Rec.709 display luma (0..=255) of `frame` or the sub-rectangle `box_rect`.
pub fn brightness(frame: &RgbaFrame, box_rect: Option<Rect>) -> f64 {
    let (x0, y0, x1, y1) = pixel_box(frame, box_rect);
    let mut sum = 0.0_f64;
    let mut count = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = frame.pixel(x, y);
            sum += 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64;
            count += 1;
        }
    }
    sum / count.max(1) as f64
}

/// Standard deviation of display luma inside `box_rect`.
pub fn luma_spread(frame: &RgbaFrame, box_rect: Option<Rect>, mean: f64) -> f64 {
    let (x0, y0, x1, y1) = pixel_box(frame, box_rect);
    let mut sum = 0.0_f64;
    let mut count = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = frame.pixel(x, y);
            let l = 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64;
            let d = l - mean;
            sum += d * d;
            count += 1;
        }
    }
    (sum / count.max(1) as f64).sqrt()
}

/// Mean absolute difference (0..=1) between two same-sized frames inside `box_rect`.
pub fn frame_diff(a: &RgbaFrame, b: &RgbaFrame, box_rect: Option<Rect>) -> f64 {
    let (x0, y0, x1, y1) = pixel_box(a, box_rect);
    let mut sum = 0.0_f64;
    let mut count = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let pa = a.pixel(x, y);
            let pb = b.pixel(x, y);
            sum += (pa[0] as i32 - pb[0] as i32).abs() as f64
                + (pa[1] as i32 - pb[1] as i32).abs() as f64
                + (pa[2] as i32 - pb[2] as i32).abs() as f64;
            count += 1;
        }
    }
    sum / (3.0 * 255.0 * count.max(1) as f64)
}

/// Contrast (0..=1) of an RGBA frame: 2x stdev of its 16x9 cell mean lumas.
pub fn frame_contrast(frame: &RgbaFrame) -> f64 {
    const COLS: u32 = 16;
    const ROWS: u32 = 9;
    let mut means = Vec::with_capacity((COLS * ROWS) as usize);
    for row in 0..ROWS {
        let y0 = (row * frame.height) / ROWS;
        let y1 = (((row + 1) * frame.height) / ROWS)
            .max(y0 + 1)
            .min(frame.height);
        for col in 0..COLS {
            let x0 = (col * frame.width) / COLS;
            let x1 = (((col + 1) * frame.width) / COLS)
                .max(x0 + 1)
                .min(frame.width);
            let b = brightness(
                frame,
                Some(Rect::new(x0 as f64, y0 as f64, x1 as f64, y1 as f64)),
            ) / 255.0;
            means.push(b);
        }
    }
    let n = means.len().max(1) as f64;
    let avg = means.iter().sum::<f64>() / n;
    let sq = means.iter().map(|v| v * v).sum::<f64>() / n;
    let val = 2.0 * (sq - avg * avg).max(0.0).sqrt();
    (val * 100.0).round() / 100.0
}

/// Share (0..=1) of edge pixels inside `box_rect` (scene pixels).
pub fn edge_share(frame: &RgbaFrame, box_rect: Rect, model_width: f64) -> f64 {
    const EDGE_STEP: f64 = 0.08;
    let k = frame.width as f64 / model_width.max(1.0);
    let x0 = (box_rect.x0 * k).floor().max(0.0) as u32;
    let y0 = (box_rect.y0 * k).floor().max(0.0) as u32;
    let x1 = ((box_rect.x1 * k).ceil().max(0.0) as u32).min(frame.width.saturating_sub(1));
    let y1 = ((box_rect.y1 * k).ceil().max(0.0) as u32).min(frame.height.saturating_sub(1));
    let luma_at = |x: u32, y: u32| {
        let p = frame.pixel(x, y);
        (0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64) / 255.0
    };
    let mut edges = 0usize;
    let mut total = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let here = luma_at(x, y);
            let step = (luma_at(x + 1, y) - here)
                .abs()
                .max((luma_at(x, y + 1) - here).abs());
            total += 1;
            if step >= EDGE_STEP {
                edges += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        edges as f64 / total as f64
    }
}

/// Share (0..=1) of a rendered frame that is NOT its one dominant flat background color.
pub fn content_share(frame: &RgbaFrame) -> f64 {
    let total = (frame.width * frame.height) as usize;
    if total == 0 {
        return 0.0;
    }
    let mut counts: HashMap<u16, usize> = HashMap::new();
    for i in 0..total {
        let at = i * 4;
        if at + 2 >= frame.pixels.len() {
            break;
        }
        let key = (((frame.pixels[at] >> 4) as u16) << 8)
            | (((frame.pixels[at + 1] >> 4) as u16) << 4)
            | ((frame.pixels[at + 2] >> 4) as u16);
        *counts.entry(key).or_insert(0) += 1;
    }
    let top_key = counts
        .into_iter()
        .max_by_key(|&(_, c)| c)
        .map_or(0, |(k, _)| k);
    let cr = (((top_key >> 8) & 15) * 16 + 8) as i32;
    let cg = (((top_key >> 4) & 15) * 16 + 8) as i32;
    let cb = ((top_key & 15) * 16 + 8) as i32;
    let mut flat = 0usize;
    for i in 0..total {
        let at = i * 4;
        if at + 2 >= frame.pixels.len() {
            break;
        }
        if (frame.pixels[at] as i32 - cr).abs() <= 20
            && (frame.pixels[at + 1] as i32 - cg).abs() <= 20
            && (frame.pixels[at + 2] as i32 - cb).abs() <= 20
        {
            flat += 1;
        }
    }
    1.0 - flat as f64 / total as f64
}

/// Share (0..=1) of a frame in loud, flat saturated RGB slabs.
pub fn slab_share(frame: &RgbaFrame) -> f64 {
    let total = (frame.width * frame.height) as usize;
    if total == 0 {
        return 0.0;
    }
    let mut loud = 0usize;
    for i in 0..total {
        let at = i * 4;
        if at + 2 >= frame.pixels.len() {
            break;
        }
        let r = frame.pixels[at];
        let g = frame.pixels[at + 1];
        let b = frame.pixels[at + 2];
        if r.max(g).max(b) >= 190 && r.min(g).min(b) <= 40 {
            loud += 1;
        }
    }
    loud as f64 / total as f64
}

// ============================================================================
// 1. contrast
// ============================================================================

const CONTRAST_WIDTH: u32 = 384;
const CONTRAST_FRAMES: usize = 60;
const PIXELS_PER_TEXT: usize = 4000;
const BRIEF_SPAN: f64 = 0.2;
const HALO_COVER: f64 = 0.75;

pub fn required_contrast_ratio(size: f64, weight: f64, scale: f64) -> f64 {
    if size >= 48.0 * scale || (size >= 36.0 * scale && weight >= 700.0) {
        3.0
    } else {
        4.5
    }
}

fn halo_of(item: &ViewItem, size: f64) -> Option<([f64; 3], f64)> {
    let sh = item.shadow.as_ref()?;
    let hex = sh.color.as_deref()?;
    let rgba = hex_rgba(hex)?;
    if size <= 0.0 {
        return None;
    }
    let alpha = rgba[3] as f64 / 255.0;
    if alpha < 0.6 || sh.x.hypot(sh.y) > 0.08 * size || sh.blur < 0.1 * size {
        return None;
    }
    Some((
        [rgba[0] as f64, rgba[1] as f64, rgba[2] as f64],
        alpha * HALO_COVER,
    ))
}

fn pixels_behind(frame: &RgbaFrame, box_rect: Rect, model_width: f64) -> Vec<[u8; 3]> {
    let k = frame.width as f64 / model_width.max(1.0);
    let x0 = (box_rect.x0 * k).floor().max(0.0) as u32;
    let y0 = (box_rect.y0 * k).floor().max(0.0) as u32;
    let x1 = ((box_rect.x1 * k).ceil().max(0.0) as u32).min(frame.width);
    let y1 = ((box_rect.y1 * k).ceil().max(0.0) as u32).min(frame.height);
    let total = (x1.saturating_sub(x0) * y1.saturating_sub(y0)) as usize;
    if total == 0 {
        return Vec::new();
    }
    let step = ((total as f64 / PIXELS_PER_TEXT as f64).sqrt().floor() as u32).max(1);
    let mut found = Vec::with_capacity(total.min(PIXELS_PER_TEXT));
    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            if let Some(cover) = &frame.cover {
                let ci = (y * frame.width + x) as usize;
                if cover.get(ci).copied().unwrap_or(0) > 128 {
                    x += step;
                    continue;
                }
            }
            let p = frame.pixel(x, y);
            found.push([p[0], p[1], p[2]]);
            x += step;
        }
        y += step;
    }
    found
}

/// 10th-percentile WCAG contrast ratio of `color` at `alpha` over `behind` RGB pixels.
pub fn contrast_over(color: &str, alpha: f64, behind: &[[u8; 3]]) -> Option<f64> {
    let ink = hex_rgba(color)?;
    if behind.is_empty() {
        return None;
    }
    let a = (alpha * (ink[3] as f64 / 255.0)).clamp(0.0, 1.0);
    let mut values: Vec<f64> = behind
        .iter()
        .map(|&px| {
            let shown = [
                (ink[0] as f64 * a + px[0] as f64 * (1.0 - a)).round() as u8,
                (ink[1] as f64 * a + px[1] as f64 * (1.0 - a)).round() as u8,
                (ink[2] as f64 * a + px[2] as f64 * (1.0 - a)).round() as u8,
            ];
            contrast_of(luminance(shown), luminance(px))
        })
        .collect();
    values.sort_by(f64::total_cmp);
    Some(values[(values.len() as f64 * 0.1).floor() as usize])
}

fn palette_of(view: &CheckView) -> Vec<String> {
    let mut colors: Vec<String> = vec!["#ffffff".to_string(), "#0b0b0c".to_string()];
    let mut add_paint = |p: Option<&kino_schema::Paint>| {
        for c in paint_colors(p) {
            if hex_rgba(&c).is_some_and(|rgba| rgba[3] == 255) {
                let norm = c.to_ascii_lowercase().chars().take(7).collect::<String>();
                if !colors.contains(&norm) {
                    colors.push(norm);
                }
            }
        }
    };
    add_paint(view.background.as_ref());
    for item in &view.items {
        add_paint(item.fill.as_ref());
    }
    colors
}

fn scrim_color_for(text_color: &str) -> &'static str {
    let l = hex_rgba(text_color)
        .map(|rgba| luminance([rgba[0], rgba[1], rgba[2]]))
        .unwrap_or(1.0);
    if l < 0.35 { "#f5f5f7" } else { "#0b0b0c" }
}

fn padded_plate_rect(b: Rect, view: &CheckView, font_size: f64) -> Rect {
    let px = (font_size * 0.24).clamp(10.0, 36.0);
    let py = (font_size * 0.16).clamp(8.0, 28.0);
    let frame = view.frame_rect();
    Rect::new(
        (b.x0 - px).max(frame.x0).round(),
        (b.y0 - py).max(frame.y0).round(),
        (b.x1 + px).min(frame.x1).round(),
        (b.y1 + py).min(frame.y1).round(),
    )
}

fn collides_other_text(view: &CheckView, item: &ViewItem, cand: Rect, idx: usize) -> bool {
    let pad = 8.0;
    let expanded = Rect::new(cand.x0 - pad, cand.y0 - pad, cand.x1 + pad, cand.y1 + pad);
    view.items.iter().any(|other| {
        other.id != item.id
            && other.kind == LayerType::Text
            && !other.is_mask
            && other.samples.opacity[idx] >= 0.25
            && {
                let ob = box_at(other, idx);
                overlap_area(expanded, ob) > 0.0
            }
    })
}

fn safe_move_candidates(view: &CheckView, item: &ViewItem, b: Rect, idx: usize) -> Vec<(f64, f64)> {
    let margin_x = view.width * 0.08;
    let margin_y = view.height * 0.08;
    let min_x = margin_x;
    let max_x = (view.width - margin_x - b.width()).max(min_x);
    let min_y = margin_y;
    let max_y = (view.height - margin_y - b.height()).max(min_y);
    let anchors_x = [
        b.x0.clamp(min_x, max_x),
        min_x,
        (min_x + max_x) * 0.5,
        max_x,
    ];
    let anchors_y = [
        min_y,
        min_y + (max_y - min_y) * 0.25,
        (min_y + max_y) * 0.5,
        min_y + (max_y - min_y) * 0.75,
        max_y,
    ];
    let mut cands: Vec<(f64, f64)> = Vec::new();
    for &tx in &anchors_x {
        for &ty in &anchors_y {
            let dx = (tx - b.x0).round();
            let dy = (ty - b.y0).round();
            if dx.abs() < 4.0 && dy.abs() < 4.0 {
                continue;
            }
            let cand = Rect::new(b.x0 + dx, b.y0 + dy, b.x1 + dx, b.y1 + dy);
            if collides_other_text(view, item, cand, idx) {
                continue;
            }
            if !cands
                .iter()
                .any(|&(ex, ey)| (ex - dx).abs() < 6.0 && (ey - dy).abs() < 6.0)
            {
                cands.push((dx, dy));
            }
        }
    }
    cands.sort_by(|a, b| (a.0 * a.0 + a.1 * a.1).total_cmp(&(b.0 * b.0 + b.1 * b.1)));
    cands
}

fn minimal_scrim_opacity(
    text_color: &str,
    scrim: &str,
    samples: &[(usize, f64, String, Vec<[u8; 3]>)],
    item: &ViewItem,
    required: f64,
) -> f64 {
    let Some(srgba) = hex_rgba(scrim) else {
        return 0.78;
    };
    let steps = [0.50, 0.58, 0.66, 0.72, 0.78, 0.85, 0.92];
    for &a in &steps {
        let passes_all = samples.iter().all(|(idx, _, _, behind)| {
            let composited: Vec<[u8; 3]> = behind
                .iter()
                .map(|&px| {
                    [
                        (srgba[0] as f64 * a + px[0] as f64 * (1.0 - a)).round() as u8,
                        (srgba[1] as f64 * a + px[1] as f64 * (1.0 - a)).round() as u8,
                        (srgba[2] as f64 * a + px[2] as f64 * (1.0 - a)).round() as u8,
                    ]
                })
                .collect();
            contrast_over(text_color, item.samples.opacity[*idx] as f64, &composited)
                .is_some_and(|r| r >= required)
        });
        if passes_all {
            return a;
        }
    }
    0.85
}

struct ContrastCascadeInput<'a> {
    palette: &'a [String],
    measured_list: &'a [(usize, f64, String, Vec<[u8; 3]>)],
    frame_map: &'a HashMap<usize, RgbaFrame>,
    worst: &'a (usize, f64, String, Vec<[u8; 3]>),
    halo: Option<([f64; 3], f64)>,
    required: f64,
}

fn contrast_fix_cascade(
    item: &ViewItem,
    view: &CheckView,
    input: &ContrastCascadeInput<'_>,
) -> FixSpec {
    let ContrastCascadeInput {
        palette,
        measured_list,
        frame_map,
        worst,
        halo,
        required,
    } = *input;
    // Step 1: High-contrast text fill from scene palette / light-dark polarity.
    let mut passing_all: Vec<&String> = palette
        .iter()
        .filter(|c| {
            measured_list.iter().all(|(idx, _, _, behind)| {
                contrast_over(c, item.samples.opacity[*idx] as f64, behind)
                    .is_some_and(|v| v >= required)
            })
        })
        .collect();
    passing_all.sort_by(|a, b| color_distance(a, &worst.2).total_cmp(&color_distance(b, &worst.2)));
    if let Some(&best_color) = passing_all.first() {
        let mut props = BTreeMap::new();
        props.insert("fill".to_string(), json!(best_color));
        return FixSpec::Item {
            item_id: item.id.clone(),
            properties: props,
            auto: true,
            why: Some(format!(
                "{best_color} is the nearest color in the scene that passes"
            )),
        };
    }

    // Step 2: Move text to a cleaner safe-area region (preserving fill first, then pairing
    // with a high-contrast palette fill if needed).
    let worst_box = box_at(item, worst.0);
    let candidates = safe_move_candidates(view, item, worst_box, worst.0);
    let behind_at_shift = |idx: usize, dx: f64, dy: f64| -> Option<Vec<[u8; 3]>> {
        let frame = frame_map.get(&idx)?;
        let shifted = {
            let b = box_at(item, idx);
            Rect::new(b.x0 + dx, b.y0 + dy, b.x1 + dx, b.y1 + dy)
        };
        let mut behind = pixels_behind(frame, shifted, view.width);
        if behind.is_empty() {
            return None;
        }
        if let Some((rgb, a)) = halo {
            for px in &mut behind {
                px[0] = (rgb[0] * a + px[0] as f64 * (1.0 - a)).round() as u8;
                px[1] = (rgb[1] * a + px[1] as f64 * (1.0 - a)).round() as u8;
                px[2] = (rgb[2] * a + px[2] as f64 * (1.0 - a)).round() as u8;
            }
        }
        Some(behind)
    };
    for &(dx, dy) in &candidates {
        let all_samples: Vec<(usize, Vec<[u8; 3]>)> = measured_list
            .iter()
            .filter_map(|(idx, _, _, _)| behind_at_shift(*idx, dx, dy).map(|b| (*idx, b)))
            .collect();
        if all_samples.len() != measured_list.len() {
            continue;
        }
        if all_samples.iter().all(|(idx, behind)| {
            contrast_over(&worst.2, item.samples.opacity[*idx] as f64, behind)
                .is_some_and(|v| v >= required)
        }) {
            return FixSpec::Move {
                item_id: item.id.clone(),
                dx,
                dy,
                auto: true,
                why: Some("moved text to a cleaner safe-area region for contrast".to_string()),
            };
        }
    }
    for &(dx, dy) in &candidates {
        let all_samples: Vec<(usize, Vec<[u8; 3]>)> = measured_list
            .iter()
            .filter_map(|(idx, _, _, _)| behind_at_shift(*idx, dx, dy).map(|b| (*idx, b)))
            .collect();
        if all_samples.len() != measured_list.len() {
            continue;
        }
        let mut spot_colors: Vec<&String> = palette
            .iter()
            .filter(|c| {
                all_samples.iter().all(|(idx, behind)| {
                    contrast_over(c, item.samples.opacity[*idx] as f64, behind)
                        .is_some_and(|v| v >= required)
                })
            })
            .collect();
        spot_colors
            .sort_by(|a, b| color_distance(a, &worst.2).total_cmp(&color_distance(b, &worst.2)));
        if let Some(&best_color) = spot_colors.first() {
            let mut props = BTreeMap::new();
            props.insert("fill".to_string(), json!(best_color));
            return FixSpec::Group {
                changes: vec![
                    FixSpec::Move {
                        item_id: item.id.clone(),
                        dx,
                        dy,
                        auto: true,
                        why: None,
                    },
                    FixSpec::Item {
                        item_id: item.id.clone(),
                        properties: props,
                        auto: true,
                        why: None,
                    },
                ],
                auto: true,
                push: false,
                why: Some(format!(
                    "moved text to a cleaner safe-area region with {best_color} fill"
                )),
            };
        }
    }

    // Step 3 (last resort): subtle timed scrim/plate inheriting the text's visibility and animations.
    let scrim_fill = scrim_color_for(&worst.2);
    let scrim_alpha = minimal_scrim_opacity(&worst.2, scrim_fill, measured_list, item, required);
    let font_size = view.drawn_size(item);
    let radius = (font_size * 0.16).clamp(6.0, 14.0).round();
    FixSpec::Plate {
        item_id: item.id.clone(),
        box_rect: padded_plate_rect(worst_box, view, font_size),
        fill: scrim_fill.to_string(),
        opacity: scrim_alpha,
        radius,
        auto: true,
    }
}

fn color_distance(a: &str, b: &str) -> f64 {
    let (Some(x), Some(y)) = (hex_rgba(a), hex_rgba(b)) else {
        return f64::INFINITY;
    };
    let mean = (x[0] as f64 + y[0] as f64) * 0.5;
    let dr = x[0] as f64 - y[0] as f64;
    let dg = x[1] as f64 - y[1] as f64;
    let db = x[2] as f64 - y[2] as f64;
    ((2.0 + mean / 256.0) * dr * dr + 4.0 * dg * dg + (2.0 + (255.0 - mean) / 256.0) * db * db)
        .sqrt()
}

pub fn check_contrast(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let texts: Vec<&ViewItem> = view
        .reading_texts()
        .into_iter()
        .filter(|it| (0..view.times.len()).any(|i| !fill_colors_at(it, i).is_empty()))
        .collect();
    if texts.is_empty() {
        return Vec::new();
    }

    let mut runs_of: HashMap<&str, Vec<crate::types::SampleRun>> = HashMap::new();
    // In a set order, so the same scene is always read at the same moments.
    let mut wanted: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let last_shown = view.last_shown(ctx.output_fps);
    for &item in &texts {
        let readable: Vec<bool> = (0..view.times.len())
            .map(|i| i <= last_shown && view.readable_at(item, i))
            .collect();
        let alphas: Vec<f64> = (0..view.times.len())
            .map(|i| {
                fill_colors_at(item, i)
                    .iter()
                    .filter_map(|c| hex_rgba(c).map(|r| r[3] as f64 / 255.0))
                    .fold(f64::INFINITY, f64::min)
            })
            .map(|v| if v.is_finite() { v } else { 0.0 })
            .collect();
        let most = alphas
            .iter()
            .enumerate()
            .filter(|&(i, _)| readable[i])
            .map(|(_, &a)| a)
            .fold(0.0_f64, f64::max);
        let item_runs = runs(view.times.len(), |i| readable[i] && alphas[i] >= 0.9 * most);
        let mut sorted = item_runs.clone();
        sorted.sort_by_key(|r| std::cmp::Reverse(r.length));
        let mut picks = Vec::new();
        if let Some(longest) = sorted.first() {
            let at =
                |s: f64| longest.from + ((longest.to - longest.from) as f64 * s).round() as usize;
            for p in [at(0.5), longest.from, longest.to, at(0.25), at(0.75)] {
                if !picks.contains(&p) {
                    picks.push(p);
                }
            }
        }
        if let Some(second) = sorted.get(1) {
            let mid = (second.from + second.to) / 2;
            if !picks.contains(&mid) {
                picks.push(mid);
            }
        }
        runs_of.insert(item.id.as_str(), item_runs);
        wanted.insert(item.id.as_str(), picks);
    }

    let mut chosen = Vec::new();
    let max_rounds = wanted.values().map(Vec::len).max().unwrap_or(0);
    for r in 0..max_rounds {
        for picks in wanted.values() {
            if let Some(&idx) = picks.get(r)
                && (chosen.len() < CONTRAST_FRAMES || chosen.contains(&idx))
                && !chosen.contains(&idx)
            {
                chosen.push(idx);
            }
        }
    }
    if chosen.is_empty() {
        return Vec::new();
    }
    chosen.sort_unstable();

    let (w, h) = scaled_dims(view, CONTRAST_WIDTH);
    let hide: Vec<String> = texts
        .iter()
        .map(|i| i.id.clone())
        .chain(
            view.items
                .iter()
                .filter(|i| i.overlay)
                .map(|i| i.id.clone()),
        )
        .collect();
    let req = RenderFrameRequest {
        width: w,
        height: h,
        hide,
        ..RenderFrameRequest::default()
    };

    let mut frame_map: HashMap<usize, RgbaFrame> = HashMap::new();
    for &idx in &chosen {
        if let Ok(f) = provider.render_with_options(&view.scene_id, view.times[idx], &req) {
            frame_map.insert(idx, f);
        }
    }

    let palette = palette_of(view);
    let mut findings = Vec::new();
    for &item in &texts {
        let required = required_contrast_ratio(
            view.drawn_size(item),
            item.font_weight.unwrap_or(400.0),
            view.scale_of(),
        );
        let picks = &wanted[item.id.as_str()];
        // Under a program the declared color says nothing: the drawn letters are measured.
        let programmed = |idx: usize| view.programs.is_some() && touching(view, item, idx);
        let (drawn, picks): (Vec<usize>, Vec<usize>) = picks
            .iter()
            .copied()
            .filter(|idx| view.inside_share(box_at(item, *idx)) >= 0.5)
            // Under a layer that fills the frame it is only judged if it still shows.
            .filter(|&idx| {
                programmed(idx)
                    || !crate::seen::buried(view, item, idx)
                    || drawn_contrast(view, provider, item, &req.hide, idx)
                        .is_some_and(|seen| seen.is_some())
            })
            .partition(|&idx| programmed(idx));
        let halo = halo_of(item, view.drawn_size(item));

        let mut measured_list: Vec<(usize, f64, String, Vec<[u8; 3]>)> = Vec::new();
        for &idx in &picks {
            let Some(frame) = frame_map.get(&idx) else {
                continue;
            };
            let b = box_at(item, idx);
            let mut behind = pixels_behind(frame, b, view.width);
            if let Some((rgb, a)) = halo {
                for px in &mut behind {
                    px[0] = (rgb[0] * a + px[0] as f64 * (1.0 - a)).round() as u8;
                    px[1] = (rgb[1] * a + px[1] as f64 * (1.0 - a)).round() as u8;
                    px[2] = (rgb[2] * a + px[2] as f64 * (1.0 - a)).round() as u8;
                }
            }
            let mut worst: Option<(f64, String)> = None;
            for col in fill_colors_at(item, idx) {
                if let Some(m) = contrast_over(&col, item.samples.opacity[idx] as f64, &behind)
                    && worst.as_ref().is_none_or(|w| m < w.0)
                {
                    worst = Some((m, col));
                }
            }
            if let Some((m, col)) = worst {
                measured_list.push((idx, m, col, behind));
            }
        }

        let failing: Vec<&(usize, f64, String, Vec<[u8; 3]>)> = measured_list
            .iter()
            .filter(|e| e.1 < required - 1e-9)
            .collect();
        let shown = &runs_of[item.id.as_str()];
        if !drawn.is_empty() {
            let plain = !measured_list.is_empty() && failing.is_empty();
            findings.extend(program_text_contrast(
                view,
                ctx,
                provider,
                &ProgramText {
                    item,
                    hide: &req.hide,
                    runs: shown,
                    required,
                    reads_at: &|idx| (!programmed(idx)).then_some(plain),
                },
            ));
        }
        if failing.is_empty() {
            continue;
        }
        let worst = failing
            .iter()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .copied()
            .unwrap();
        let longest_len = shown.iter().map(|r| r.length).max().unwrap_or(0);
        let fail_duration = if failing.len() == 1 && measured_list.len() > 1 {
            1.0 / view.fps
        } else {
            longest_len as f64 / view.fps
        };
        let brief = fail_duration < BRIEF_SPAN - 1e-9;
        let severity = if longest_len <= 2 {
            Severity::Info
        } else if brief {
            Severity::Warn
        } else {
            Severity::Error
        };

        let fix = contrast_fix_cascade(
            item,
            view,
            &ContrastCascadeInput {
                palette: &palette,
                measured_list: &measured_list,
                frame_map: &frame_map,
                worst,
                halo,
                required,
            },
        );

        let ratio_rounded = (worst.1 * 100.0).round() / 100.0;
        let at = sec(view.times[worst.0]);
        findings.push(
            Finding::new(
                "contrast",
                severity,
                format!(
                    "{} ({}) has {ratio_rounded}:1 contrast with what is behind it at {at}s; it needs {required}:1.",
                    ctx.format_item_name(Some(&item.name)),
                    worst.2
                ),
            )
            .with_item(&item.id)
            .with_time(at)
            .with_bbox(round_box(box_at(item, worst.0)))
            .with_measured(format!("{ratio_rounded}:1"), format!("{required}:1"))
            .with_fix(fix),
        );
    }
    findings
}

/// Letters are drawn about this many pixels tall to measure them.
const INK_SIZE: f64 = 40.0;
const INK_MAX_WIDTH: f64 = 1920.0;
/// A channel this many levels off the picture without the text is ink.
const INK_LEVELS: u8 = 12;

fn inks(a: [u8; 4], b: [u8; 4], levels: u8) -> bool {
    (0..3).any(|c| a[c].abs_diff(b[c]) > levels)
}

/// Pixels of `mask` with ink on all four sides: the middle of the strokes, without their soft edge.
fn stroke_middles(mask: &[bool], width: usize) -> Vec<usize> {
    let ink = |at: Option<usize>| at.and_then(|at| mask.get(at)).copied().unwrap_or(false);
    let inner: Vec<usize> = (0..mask.len())
        .filter(|&at| {
            ink(Some(at))
                && ink(at.checked_sub(1))
                && ink(Some(at + 1))
                && ink(at.checked_sub(width))
                && ink(Some(at + width))
        })
        .collect();
    if inner.is_empty() {
        (0..mask.len()).filter(|&at| mask[at]).collect()
    } else {
        inner
    }
}

/// Under this share of the letters' own area, a program shows too little of them to read.
const SEEN_SHARE: f64 = 0.1;
/// Moments measured of one text under a program, at most.
const PROGRAM_MOMENTS: usize = 16;

/// The contrast of one text as a program draws it at one sample: `Some(None)` when its letters are
/// not in the picture then, and `None` when a frame did not draw.
///
/// The letters are where the picture changes when they are left out and the program still runs, so
/// it does not matter whether the program moves, bends, squashes, splits or recolors them, or
/// paints a field of its own behind them.
fn drawn_contrast(
    view: &CheckView,
    provider: &CachedFrameProvider<'_>,
    item: &ViewItem,
    hide: &[String],
    idx: usize,
) -> Option<Option<f64>> {
    let grow = INK_SIZE / view.drawn_size(item).max(1.0);
    let width = (view.width * grow).clamp(f64::from(CONTRAST_WIDTH), INK_MAX_WIDTH);
    let (width, height) = scaled_dims(view, width as u32);
    let time = view.times[idx];
    let draw =
        |request: RenderFrameRequest| provider.render_once(&view.scene_id, time, &request).ok();
    let request = |hide: Vec<String>| RenderFrameRequest {
        width,
        height,
        hide,
        no_grain: true,
        ..RenderFrameRequest::default()
    };
    let others: Vec<String> = hide.iter().filter(|id| **id != item.id).cloned().collect();
    let with = draw(request(others.clone()))?;
    let without = draw(RenderFrameRequest {
        blank_text: vec![item.id.clone()],
        ..request(others)
    })?;
    let pixel = |frame: &RgbaFrame, at: usize| {
        frame.pixel(at as u32 % frame.width, at as u32 / frame.width)
    };
    let count = (width * height) as usize;
    let ink: Vec<bool> = (0..count)
        .map(|at| inks(pixel(&with, at), pixel(&without, at), INK_LEVELS))
        .collect();
    if !ink.contains(&true) {
        return Some(None);
    }

    // How much ink the letters are: drawn without any program, on a ground they cannot blend into.
    let colors: Vec<[u8; 4]> = fill_colors_at(item, idx)
        .iter()
        .filter_map(|color| hex_rgba(color))
        .collect();
    let light = colors
        .iter()
        .map(|c| luminance([c[0], c[1], c[2]]))
        .fold(0.0, f64::max);
    let ground = if light > 0.3 { "#000000" } else { "#ffffff" };
    let plain = draw(RenderFrameRequest {
        solo: Some(vec![item.id.clone()]),
        background: Some(ground.to_string()),
        skip_effects: crate::programs::ids(view),
        ..request(Vec::new())
    })?;
    let letters: Vec<bool> = (0..count)
        .map(|at| {
            let p = pixel(&plain, at);
            colors.iter().any(|color| !inks(p, *color, 48))
        })
        .collect();
    let letters = stroke_middles(&letters, width as usize).len();

    let light_at = |frame: &RgbaFrame, at: usize| {
        let p = pixel(frame, at);
        luminance([p[0], p[1], p[2]])
    };
    let middles = stroke_middles(&ink, width as usize);
    if letters == 0 || (middles.len() as f64) < SEEN_SHARE * letters as f64 {
        return Some(None);
    }
    // Echoes, trails and dust are ink beyond the letters' own area: the strongest ink is the
    // letters, and three quarters of it has to stand out.
    let most_stand_out = |mut ratios: Vec<f64>| {
        ratios.sort_by(|a, b| b.total_cmp(a));
        ratios.truncate(letters);
        ratios.get(ratios.len() * 3 / 4).copied()
    };
    let lights: Vec<f64> = (0..count).map(|at| light_at(&with, at)).collect();
    let behind = most_stand_out(
        middles
            .iter()
            .map(|&at| contrast_of(lights[at], light_at(&without, at)))
            .collect(),
    );
    // Letters that light the ground under them hide their own light: the eye sets them against
    // the picture around them.
    let around = light_around(&lights, &ink, width as usize, INK_SIZE as usize / 3);
    let beside = most_stand_out(
        middles
            .iter()
            .filter_map(|&at| Some(contrast_of(lights[at], around(at)?)))
            .collect(),
    );
    Some(behind.map(|ratio| beside.map_or(ratio, |other| ratio.max(other))))
}

/// The mean light of the picture beside a pixel, within `reach` pixels and without the ink;
/// `None` where everything near is ink.
pub(crate) fn light_around(
    lights: &[f64],
    ink: &[bool],
    width: usize,
    reach: usize,
) -> impl Fn(usize) -> Option<f64> {
    // Sums over the rectangle from the corner, so every pixel costs the same whatever the reach.
    let (stride, height) = (width + 1, lights.len() / width);
    let mut sums = vec![(0.0f64, 0.0f64); stride * (height + 1)];
    for y in 0..height {
        let mut row = (0.0, 0.0);
        for x in 0..width {
            let at = y * width + x;
            if !ink[at] {
                row = (row.0 + lights[at], row.1 + 1.0);
            }
            let above = sums[y * stride + x + 1];
            sums[(y + 1) * stride + x + 1] = (above.0 + row.0, above.1 + row.1);
        }
    }
    move |at| {
        let (x, y) = (at % width, at / width);
        let (x0, x1) = (x.saturating_sub(reach), (x + reach + 1).min(width));
        let (y0, y1) = (y.saturating_sub(reach), (y + reach + 1).min(height));
        let corner = |x: usize, y: usize| sums[y * stride + x];
        let (a, b, c, d) = (
            corner(x1, y1),
            corner(x0, y1),
            corner(x1, y0),
            corner(x0, y0),
        );
        let seen = a.1 - b.1 - c.1 + d.1;
        (seen > 0.5).then_some((a.0 - b.0 - c.0 + d.0) / seen)
    }
}

/// A text a program can recolor, and when it is up.
struct ProgramText<'a> {
    item: &'a ViewItem,
    hide: &'a [String],
    runs: &'a [crate::types::SampleRun],
    required: f64,
    /// Whether the text reads at a sample no program touches, `None` at the others.
    reads_at: &'a dyn Fn(usize) -> Option<bool>,
}

/// The contrast finding of a text under a program, judged on the stretches it reads best in: a
/// program may bring letters in, burn them away or hit them for a moment, as long as they read long
/// enough.
fn program_text_contrast(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
    text: &ProgramText<'_>,
) -> Option<Finding> {
    let ProgramText {
        item,
        hide,
        runs,
        required,
        reads_at,
    } = *text;
    let mut runs: Vec<_> = runs.to_vec();
    runs.sort_by_key(|run| std::cmp::Reverse(run.length));
    runs.truncate(2);
    let longest = runs.first()?.length;
    // As long as reading it takes; a text up for less (reading_time's finding) has to be clear
    // for half of its time.
    let words = item.text.as_deref().unwrap_or_default();
    let reading = (crate::rules::typography::seconds_to_read(words) * view.fps).ceil() as usize;
    let need = reading.min(longest.div_ceil(2)).max(1);
    let step = (need / 2).max(longest.div_ceil(PROGRAM_MOMENTS)).max(1);

    let mut seen: Vec<(usize, Option<f64>)> = Vec::new();
    let mut clear_at = |idx: usize| {
        if let Some(clear) = reads_at(idx) {
            return clear;
        }
        let known = seen
            .iter()
            .find(|(at, _)| *at == idx)
            .map(|(_, ratio)| *ratio);
        let ratio = known.or_else(|| {
            let ratio = drawn_contrast(view, provider, item, hide, idx)?;
            seen.push((idx, ratio));
            Some(ratio)
        });
        ratio
            .flatten()
            .is_some_and(|ratio| ratio >= required - 1e-9)
    };
    // A word that comes back is read on, so its clear stretches add up; a blink reads nothing.
    let blink = 0.2 * view.fps;
    let mut clear = 0usize;
    for run in &runs {
        let moments: Vec<usize> = (run.from..=run.to)
            .step_by(step)
            .filter(|&idx| view.inside_share(box_at(item, idx)) >= 0.5)
            .collect();
        // From the middle out, so a text that reads all along is settled in a few frames.
        let middle = usize::midpoint(run.from, run.to);
        let mut order = moments.clone();
        order.sort_by_key(|idx| idx.abs_diff(middle));
        let mut reads: Vec<usize> = Vec::new();
        for idx in order {
            if clear_at(idx) {
                reads.push(idx);
                let longest = clear_stretches(&moments, &reads).map(|(from, to)| to - from);
                if longest.max().is_some_and(|longest| longest >= need) {
                    return None;
                }
            }
        }
        // Then how far each clear stretch really goes on, between the moments around it.
        let fine = (step / 4).max(1);
        for (first, last) in clear_stretches(&moments, &reads) {
            let (mut from, mut to) = (first, last);
            while from >= run.from + fine && first - from < step && clear_at(from - fine) {
                from -= fine;
            }
            while to + fine <= run.to && to - last < step && clear_at(to + fine) {
                to += fine;
            }
            if (to - from + fine) as f64 >= blink {
                clear += to - from + fine;
            }
        }
        if clear + fine > need {
            return None;
        }
    }
    let ratios = seen
        .iter()
        .filter_map(|(idx, ratio)| Some((*idx, (*ratio)?)));
    let name = ctx.format_item_name(Some(&item.name));
    let two = |ratio: f64| (ratio * 100.0).round() / 100.0;
    let mut hint = "Change the program's colors where the letters are, or the picture behind them, until the text stands out.";
    let (idx, message, measured) = match ratios.max_by(|a, b| a.1.total_cmp(&b.1)) {
        // Drawn only for a program to read, which shows nothing of it as text.
        None if crate::seen::feeds_a_program(view, item) => return None,
        None => (
            seen.first()?.0,
            format!(
                "{name} is not seen under the program at any of {} readable moments",
                seen.len()
            ),
            "not seen".to_string(),
        ),
        Some((idx, ratio)) if ratio < required => (
            idx,
            format!(
                "{name} as its program draws it has {}:1 contrast at best with what is behind it, at {}s",
                two(ratio),
                sec(view.times[idx])
            ),
            format!("{}:1", two(ratio)),
        ),
        Some(_) => {
            // Its worst moment is the one to look at.
            let low = |ratio: Option<f64>| ratio.unwrap_or(1.0);
            let (idx, ratio) = *seen.iter().min_by(|a, b| low(a.1).total_cmp(&low(b.1)))?;
            let frames = |samples: usize| sec(samples as f64 / view.fps);
            let at = sec(view.times[idx]);
            let worst = ratio.map_or_else(
                || format!("not seen at {at}s"),
                |ratio| format!("{}:1 at {at}s", two(ratio)),
            );
            hint = "Keep the words readable in the program for longer, or shorten them.";
            (
                idx,
                format!(
                    "{name} as its program draws it can be read for {}s in all and takes {}s to read ({worst})",
                    frames(clear),
                    frames(need)
                ),
                worst,
            )
        }
    };
    Some(
        Finding::new(
            "contrast",
            Severity::Error,
            format!("{message}; it needs {required}:1."),
        )
        .with_item(&item.id)
        .with_time(sec(view.times[idx]))
        .with_bbox(round_box(box_at(item, idx)))
        .with_measured(measured, format!("{required}:1"))
        .with_fix(FixSpec::hint(hint)),
    )
}

/// The first and last of each unbroken row of clear `reads` among the measured `moments`.
fn clear_stretches(moments: &[usize], reads: &[usize]) -> impl Iterator<Item = (usize, usize)> {
    moments
        .split(|idx| !reads.contains(idx))
        .filter_map(|row| Some((*row.first()?, *row.last()?)))
}

// ============================================================================
// 2. flashing
// ============================================================================

/// Tiny pictures say where to look; [`FLASH_FINE`] is wide enough for moving texture to average out.
pub(crate) const FLASH_WIDTH: u32 = 96;
pub(crate) const FLASH_FINE: u32 = 384;
/// Seconds of pictures read where the layers' own numbers point to flashing.
const FLASH_SECONDS: f64 = 40.0;
/// Layers left out one by one to find the one that flashes.
const FLASH_SUSPECTS: usize = 8;
/// Layers under this share of the frame are too small to flash dangerously.
const FLASH_AREA: f64 = 0.028;
pub(crate) const MAX_FLASHES: usize = 3;

/// One stretch where the picture flashes, in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct FlashSpan {
    /// The layer that flashes, or the shots whose quick cuts do, in order.
    pub item_ids: Vec<String>,
    /// Several layers make it by cutting from one to the next.
    pub cuts: bool,
    /// A strong red flashes, not the brightness.
    pub red: bool,
    pub from: f64,
    pub to: f64,
    /// Where its worst second starts.
    pub second: f64,
    /// The most flashes any part makes in that second.
    pub worst: usize,
    /// The share of the picture that flashes in it.
    pub share: f64,
    /// The box around that part, as shares of the picture: left, top, right, bottom.
    pub place: [f64; 4],
}

impl FlashSpan {
    /// What the measuring found, made by `item_ids`. `time` gives the second of a tick; a change
    /// shows from the picture before it on.
    pub(crate) fn of(
        found: &Flashes,
        item_ids: Vec<String>,
        cuts: bool,
        time: impl Fn(usize) -> f64,
    ) -> Self {
        Self {
            item_ids,
            cuts,
            red: found.kind == Kind::Red,
            from: time(found.from.saturating_sub(1)),
            to: time(found.to),
            second: time(found.second.saturating_sub(1)),
            worst: found.worst,
            share: found.share,
            place: found.place,
        }
    }

    /// The worst second and where: `12% of the frame (x 0-640, y 0-360) in strong red from 3.2s`.
    fn told(&self, view: &CheckView) -> String {
        let [left, top, right, bottom] = self.place;
        let share = (self.share * 100.0).round();
        let place = if share >= 95.0 {
            String::new()
        } else {
            format!(
                " (x {:.0}-{:.0}, y {:.0}-{:.0})",
                left * view.width,
                right * view.width,
                top * view.height,
                bottom * view.height
            )
        };
        let red = if self.red { " in strong red" } else { "" };
        format!(
            "{share}% of the frame{place}{red} from {}s",
            sec(self.second)
        )
    }
}

/// Spans named in one finding; the rest are counted.
const FLASH_SPANS: usize = 12;
/// Shots named for one span of quick cuts.
const FLASH_NAMED: usize = 6;

/// Every flashing span of the scene in one finding, so one round of fixes can end them all.
fn flash_finding(view: &CheckView, spans: &[FlashSpan]) -> Option<Finding> {
    let (first, rest) = spans.split_first()?;
    let worst = spans.iter().max_by(|a, b| {
        a.worst
            .cmp(&b.worst)
            .then_with(|| a.share.total_cmp(&b.share))
    })?;
    let made_by = |span: &FlashSpan| {
        let name = |id: &String| {
            (view.item_by_id(id)).map_or_else(|| id.clone(), |item| item.name.clone())
        };
        let named: Vec<String> = (span.item_ids.iter().take(FLASH_NAMED))
            .map(|id| format!("\"{}\"", name(id)))
            .collect();
        let more = match span.item_ids.len().saturating_sub(FLASH_NAMED) {
            0 => String::new(),
            more => format!(" +{more}"),
        };
        match named.as_slice() {
            [one] => one.clone(),
            _ if span.cuts => format!("quick cuts between {}{more}", named.join(", ")),
            _ => format!("{}{more} together", named.join(", ")),
        }
    };
    let message = if rest.is_empty() {
        format!(
            "The picture flashes {} times a second over {}, made by {}; more than 3 a second can trigger seizures.",
            first.worst,
            first.told(view),
            made_by(first)
        )
    } else {
        let mut told: Vec<String> = spans
            .iter()
            .take(FLASH_SPANS)
            .map(|s| {
                let (from, to) = (sec(s.from), sec(s.to));
                format!("{from}-{to} s {} {} times", made_by(s), s.worst)
            })
            .collect();
        if spans.len() > FLASH_SPANS {
            told.push(format!("+{} more", spans.len() - FLASH_SPANS));
        }
        format!(
            "The picture flashes more than 3 times a second, which can trigger seizures, in {} spans (the most a second in each): {}. Worst: {}.",
            spans.len(),
            told.join(", "),
            worst.told(view)
        )
    };
    let mut items: Vec<String> = Vec::new();
    for id in spans.iter().flat_map(|span| &span.item_ids) {
        if !items.contains(id) {
            items.push(id.clone());
        }
    }
    let end = spans.iter().map(|s| s.to).fold(first.to, f64::max);
    let mut finding = Finding::new("flashing", Severity::Error, message)
        .with_span(sec(first.from), sec(end))
        .with_measured(
            format!("{} flashes a second", worst.worst),
            format!(
                "at most {MAX_FLASHES} a second over a quarter of any 341x256 px block (frame at 1024x768)"
            ),
        )
        .with_fix(FixSpec::hint(
            "Slow the flicker, the clip or the cuts to 3 or fewer flashes a second, use a calmer part of the clip, make the flashing area smaller, or bring the brightness closer (a strong red: its color).",
        ));
    // Several layers: the finding is the scene's, and a waiver on the scene or on each covers it.
    finding = if items.len() == 1 {
        finding.with_item(&items[0])
    } else {
        finding.with_items(items)
    };
    Some(finding)
}

pub fn check_flashing(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let (mut spans, unseen) = data_flashing(view, ctx, provider);
    // A program's flashing shows only in its pictures, which are measured already.
    let drawn = view.programs.as_ref().map(|report| &report.flashes);
    for flash in drawn.into_iter().flatten() {
        if !spans.iter().any(|s| s.from < flash.to && s.to > flash.from) {
            spans.push(flash.clone());
        }
    }
    spans.sort_by(|a, b| a.from.total_cmp(&b.from));
    let mut findings: Vec<Finding> = flash_finding(view, &spans).into_iter().collect();
    findings.extend(unseen);
    findings
}

/// A layer whose own timing can make the picture flash.
struct Flicker<'a> {
    item: &'a ViewItem,
    /// The samples it comes, goes or changes strength at.
    changes: Vec<usize>,
}

/// What can flash, and when.
#[derive(Default)]
struct Suspects<'a> {
    layers: Vec<Flicker<'a>>,
    /// Stretches of samples in which the layers' own timing changes often enough.
    windows: Vec<(usize, usize)>,
    /// The same for what a clip does by itself.
    clips: Vec<(&'a ViewItem, (usize, usize))>,
    /// Clips nobody has read for that, and why.
    unread: Vec<UnreadClip<'a>>,
}

/// Where layers change often enough to flash, in samples: every stretch with more than twice
/// [`MAX_FLASHES`] changes in a second, whichever layers make them, and every flickering one.
fn flash_windows<'a>(view: &'a CheckView, ctx: &'a CheckContext<'_>) -> Suspects<'a> {
    let frame_a = view.frame_area();
    let end = view.times.len().saturating_sub(1);
    let mut found = Suspects::default();
    let mut windows: Vec<(usize, usize)> = Vec::new();
    let mut changes: BTreeSet<usize> = BTreeSet::new();
    for item in &view.items {
        if item.is_mask || item.kind == LayerType::Group {
            continue;
        }
        let big = |idx: usize| -> bool {
            item.samples.opacity[idx] > 0.05
                && area(box_at(item, idx)) * view.inside_share(box_at(item, idx))
                    >= FLASH_AREA * frame_a
        };
        let shown: Vec<f64> = (0..view.times.len())
            .map(|i| {
                if big(i) {
                    f64::from(item.samples.opacity[i])
                } else {
                    0.0
                }
            })
            .collect();
        let mut own = luminance_transitions(&shown);
        // A color that turns light and dark flashes as well as a strength does.
        let paint = (item.samples.luma.iter().zip(&shown)).map(|(luma, shown)| {
            if luma.is_nan() {
                0.0
            } else {
                f64::from(*luma) * shown
            }
        });
        own.extend(luminance_transitions(&paint.collect::<Vec<_>>()));
        // So does an effect that comes and goes. A program's pictures are measured on their own.
        let effects = (view.effects.iter())
            .filter(|effect| effect.item_id == item.id && effect.effect != PROGRAM_EFFECT);
        let moments = effects.flat_map(|effect| [effect.start, effect.end]);
        own.extend(
            moments
                .map(|at| view.frame_at(at))
                .filter(|&at| shown[at] > 0.0),
        );
        changes.extend(&own);
        if let Some(hz) = &item.samples.flicker_hz {
            let fast: Vec<usize> = (0..view.times.len())
                .filter(|&i| hz[i] as usize > MAX_FLASHES && shown[i] > 0.0)
                .collect();
            for run in fast.chunk_by(|a, b| b - a == 1) {
                windows.push((run[0].saturating_sub(1), run[run.len() - 1]));
            }
            own.extend(&fast);
        }
        for (from, to) in clip_windows(view, ctx, item, &shown) {
            own.extend(from..=to);
            found.clips.push((item, (from, to)));
        }
        let unread = item.src.as_ref().and_then(|src| ctx.unread_clips.get(src));
        let first = shown.iter().position(|shown| *shown > 0.0);
        if let (Some(&why), Some(first)) = (unread, first) {
            let first = view.times[first];
            let mut known = found.unread.iter_mut();
            match known.find(|clip| clip.item.src == item.src) {
                Some(clip) => {
                    clip.shots += 1;
                    clip.first = clip.first.min(first);
                }
                None => found.unread.push(UnreadClip {
                    item,
                    why,
                    shots: 1,
                    first,
                }),
            }
        }
        if !own.is_empty() {
            found.layers.push(Flicker { item, changes: own });
        }
    }
    let changes: Vec<usize> = changes.into_iter().collect();
    for run in changes.windows(2 * MAX_FLASHES + 1) {
        let last = run[run.len() - 1];
        if (last - run[0]) as f64 <= view.fps {
            windows.push((run[0].saturating_sub(1), (last + 1).min(end)));
        }
    }
    windows.sort_unstable();
    for (from, to) in windows {
        match found.windows.last_mut().filter(|last| from <= last.1 + 1) {
            Some(last) => last.1 = last.1.max(to),
            None => found.windows.push((from, to)),
        }
    }
    found
}

/// Flashing the layers' own numbers point to: opacity, color, effects, flicker, clips and cuts
/// that change too fast. Whether it flashes, and which layer makes it, is read from the pictures.
/// With it, what was not looked at.
fn data_flashing(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> (Vec<FlashSpan>, Vec<Finding>) {
    let suspects = flash_windows(view, ctx);
    // What the layers do comes first, so a restless clip cannot use up the pictures it needs.
    let most = (FLASH_SECONDS * view.fps).round() as usize;
    let mut looked: BTreeSet<usize> = BTreeSet::new();
    // What is left over, once a file however many shots it is cut into.
    let mut late: Vec<(Option<&ViewItem>, usize, usize)> = Vec::new();
    let layers = suspects.windows.iter().map(|window| (None, *window));
    let clips = (suspects.clips.iter()).map(|(item, window)| (Some(*item), *window));
    for (item, (from, to)) in layers.chain(clips) {
        let new: Vec<usize> = (from..=to).filter(|at| !looked.contains(at)).collect();
        let (now, rest) = new.split_at(new.len().min(most - looked.len()));
        looked.extend(now);
        if let (Some(&first), Some(&last)) = (rest.first(), rest.last()) {
            let file = |item: Option<&ViewItem>| item.and_then(|item| item.src.clone());
            match late.iter_mut().find(|was| file(was.0) == file(item)) {
                Some(was) => (was.1, was.2) = (was.1.min(first), was.2.max(last)),
                None => late.push((item, first, last)),
            }
        }
    }
    let mut unseen: Vec<Finding> = suspects.unread.iter().map(UnreadClip::told).collect();
    unseen.extend(late.into_iter().map(|(item, first, last)| {
        let name = item.map_or("the layers".to_string(), |item| {
            format!("the clip \"{}\"", item.name)
        });
        let [from, to] = [first, last].map(|at| view.times[at].round());
        not_checked(&format!("{name} from {from} to {to} seconds"), "that part")
    }));
    let (width, height) = scaled_dims(view, FLASH_FINE);
    let light = |indexes: std::ops::RangeInclusive<usize>, hide: &[String]| {
        let req = RenderFrameRequest {
            width,
            height,
            hide: hide.to_vec(),
            ..RenderFrameRequest::default()
        };
        indexes
            .filter_map(|idx| {
                let frame = provider.render_once(&view.scene_id, view.times[idx], &req);
                frame.ok().map(|frame| (idx, Cells::of(&frame)))
            })
            .collect::<Vec<_>>()
    };
    let mut spans: Vec<FlashSpan> = Vec::new();
    let looked: Vec<usize> = looked.into_iter().collect();
    for run in looked.chunk_by(|a, b| b - a == 1) {
        let (from, to) = (run[0], run[run.len() - 1]);
        for found in flashes_in(&light(from..=to, &[]), view.fps) {
            let near = found.second.saturating_sub(1)..=(found.second + view.fps as usize).min(to);
            let left = |hide: &ViewItem| {
                flashes_in(
                    &light(near.clone(), std::slice::from_ref(&hide.id)),
                    view.fps,
                )
                .iter()
                .map(|flash| flash.share)
                .fold(0.0, f64::max)
            };
            let flickers = &suspects.layers;
            let made_by = flashing_layers(view, flickers, near.clone(), found.share, &left);
            spans.push(FlashSpan::of(&found, made_by, true, |tick| {
                view.times[tick]
            }));
        }
    }
    (spans, unseen)
}

/// The layers that flash in the samples `near`: the one without which most of it is gone
/// (`left` gives the share that still flashes), else the shots that cut in it.
fn flashing_layers(
    view: &CheckView,
    flickers: &[Flicker<'_>],
    near: std::ops::RangeInclusive<usize>,
    share: f64,
    left: &dyn Fn(&ViewItem) -> f64,
) -> Vec<String> {
    let changes = |item: &ViewItem| {
        (flickers.iter().filter(|flicker| flicker.item.id == item.id))
            .flat_map(|flicker| &flicker.changes)
            .filter(|at| near.contains(at))
            .count()
    };
    let seen = |item: &ViewItem| {
        (near.clone())
            .filter(|&at| {
                item.samples.opacity[at] > 0.05
                    && view.frame_share(view.visible_box_at(item, at)) > 0.0
                    && !covered_at(view, item, at)
            })
            .count()
    };
    let mut here: Vec<(&ViewItem, usize, usize)> = (view.items.iter())
        .filter(|item| {
            !item.is_mask && item.kind != LayerType::Group && item.kind != LayerType::Audio
        })
        .map(|item| (item, changes(item), seen(item)))
        .filter(|(_, _, seen)| *seen > 0)
        .collect();
    // Those that change the most themselves first: one of them is nearly always it. A shot that
    // is up for a part of it only takes its own cuts with it, which says nothing.
    here.sort_by_key(|(item, changes, _)| (std::cmp::Reverse(*changes), std::cmp::Reverse(item.z)));
    let half = near.clone().count() / 2;
    let alone = (here.iter())
        .filter(|(_, changes, seen)| *changes > 2 * MAX_FLASHES || *seen > half)
        .take(FLASH_SUSPECTS)
        .find(|(item, _, _)| left(item) <= share / 2.0);
    if let Some((item, _, _)) = alone {
        return vec![item.id.clone()];
    }
    let mut cut: Vec<&ViewItem> = (here.iter())
        .filter(|(_, changes, _)| *changes > 0)
        .map(|(item, _, _)| *item)
        .collect();
    let first = |item: &ViewItem| near.clone().find(|&at| item.samples.opacity[at] > 0.05);
    cut.sort_by_key(|item| first(item));
    if cut.is_empty() {
        cut.extend(here.first().map(|(item, _, _)| *item));
    }
    cut.into_iter().map(|item| item.id.clone()).collect()
}

// ============================================================================
// 3. luma_jump
// ============================================================================

const MOTION_WIDTH: u32 = 64;
const STEP_LEVELS: f64 = 12.0;
const STEP_SPAN: f64 = 0.2;
const DIP_LEVELS: f64 = 8.0;
/// A picture at most this bright (0-255) is black, with a small light left on at most.
const BLACK_LEVELS: f64 = 12.0;
const LARGE_SHARE: f64 = 0.08;
const POP_CHANGE: f64 = 0.5;
const POP_TIME: f64 = 0.1;

/// True when one whole shot replaces another within a frame, whatever moves after it (a matching
/// cut eases its framing back, so it is also read as a zoom).
fn swaps_at_once(view: &CheckView, change: &crate::techniques::ShotTransition) -> bool {
    let idx = view.frame_at(change.at);
    let shown = |id: &str, idx: usize| {
        view.item_by_id(id)
            .map_or(0.0, |item| item.samples.opacity[idx])
    };
    let before = idx.saturating_sub(1);
    let after = (idx + 1).min(view.times.len() - 1);
    shown(&change.from, before) >= 0.95
        && shown(&change.from, after) <= 0.05
        && shown(&change.item_id, before) <= 0.05
        && shown(&change.item_id, after) >= 0.95
}

/// When one drawn place gives way to the next: most of what stood in a place is gone in one frame
/// and something else stands there. The next place has its own colors, as after any cut.
fn place_changes(view: &CheckView) -> Vec<f64> {
    let standing = |idx: usize| -> Vec<usize> {
        let stands = |i: &usize| {
            let item = &view.items[*i];
            item.in_room && !item.is_mask && item.samples.opacity[idx] >= 0.5
        };
        (0..view.items.len()).filter(stands).collect()
    };
    let mut before = standing(0);
    let mut found = Vec::new();
    for (idx, time) in view.times.iter().enumerate().skip(1) {
        let now = standing(idx);
        if now != before {
            let kept = before.iter().filter(|i| now.contains(i)).count();
            if !before.is_empty() && kept < now.len() && 5 * kept <= 2 * before.len() {
                found.push(*time);
            }
            before = now;
        }
    }
    found
}

/// Where a brightness step is looked for: near a transition (with its name, if it has one), or
/// only across the moments layers pop on or off, as the camera or another layer may change the
/// light around them.
struct JumpWindow {
    from: f64,
    to: f64,
    tag: Option<&'static str>,
    item: String,
    pops: Vec<(f64, f64)>,
}

pub fn check_luma_jump(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let fps = ctx.output_fps.max(1.0);
    let (w, h) = scaled_dims(view, MOTION_WIDTH);
    let req = RenderFrameRequest {
        width: w,
        height: h,
        ..RenderFrameRequest::default()
    };
    let trans = transitions(view);
    let mut windows: Vec<JumpWindow> = Vec::new();
    let in_room = |id: &str| view.item_by_id(id).is_some_and(|item| item.in_room);

    for tr in &trans {
        // Between two places the camera makes the transition: what pops there is looked at below.
        if matches!(tr.tag, Some("fade-black" | "flash" | "cut"))
            || (tr.tag.is_none() && in_room(&tr.from) && in_room(&tr.item_id))
        {
            continue;
        }
        windows.push(JumpWindow {
            from: (tr.at - 0.45).max(0.0),
            to: (tr.at + 0.25).min(view.duration),
            tag: tr.tag,
            item: tr.item_id.clone(),
            pops: Vec::new(),
        });
    }

    // Popping non-text layers off a cut
    let back_steps = (POP_TIME * view.fps).round().max(1.0) as usize;
    let cut_times: Vec<f64> = view
        .cuts()
        .into_iter()
        .chain(
            trans
                .iter()
                .filter(|t| t.tag == Some("cut") || swaps_at_once(view, t))
                .map(|t| t.at),
        )
        .chain(place_changes(view))
        .collect();
    let flashes: Vec<f64> = techniques_used(view)
        .get("flash")
        .map(|l| l.iter().map(|u| u.at).collect())
        .unwrap_or_default();

    for item in &view.items {
        if item.is_mask || matches!(item.kind, LayerType::Text | LayerType::Audio) {
            continue;
        }
        let op = &item.samples.opacity;
        for idx in 1..view.times.len() {
            let before = idx.saturating_sub(back_steps);
            if (op[idx] - op[before]).abs() < POP_CHANGE as f32 {
                continue;
            }
            let shown_big = (op[idx] >= 0.3
                && view.frame_share(view.visible_box_at(item, idx)) >= LARGE_SHARE)
                || (op[before] >= 0.3
                    && view.frame_share(view.visible_box_at(item, before)) >= LARGE_SHARE);
            if !shown_big {
                continue;
            }
            let t = view.times[idx];
            let near_cut = cut_times.iter().any(|&c| (c - t).abs() <= 0.15);
            let near_flash = flashes.iter().any(|&f| (f - t).abs() <= 0.5);
            if near_cut || near_flash {
                continue;
            }
            // Skip full-frame video/image cuts
            if matches!(item.kind, LayerType::Video | LayerType::Image)
                && view.frame_share(view.visible_box_at(item, idx)) >= 0.3
            {
                continue;
            }
            let from = (t - 0.1).max(0.0);
            let to = (t + 0.1).min(view.duration);
            // The frames it pops in: from the last at its old opacity to the first at its new one.
            let same = |a: usize, b: usize| (op[a] - op[b]).abs() < 0.02;
            let start = (before..idx)
                .rev()
                .find(|i| same(*i, before))
                .unwrap_or(before);
            let end = (start + 1..idx).find(|i| same(*i, idx)).unwrap_or(idx);
            let pop = (view.times[start], view.times[end]);
            match windows
                .iter_mut()
                .find(|w| (w.from - from).abs() < 0.1 && (w.to - to).abs() < 0.1)
            {
                // A transition's window is read whole.
                Some(near) if near.pops.is_empty() => {}
                Some(near) => {
                    if !near.pops.contains(&pop) {
                        near.pops.push(pop);
                        near.to = near.to.max(to);
                    }
                }
                None => windows.push(JumpWindow {
                    from,
                    to,
                    tag: None,
                    item: item.id.clone(),
                    pops: vec![pop],
                }),
            }
        }
    }

    // A last cut to black: from `from` to the film's last frame the picture is dark.
    let stays_dark = |from: f64| {
        let last = (view.duration * fps).round() as i64 - 1;
        let first = ((from * fps).round() as i64).min(last);
        (first..=last)
            .step_by((fps / 10.0).ceil() as usize)
            .chain([last])
            .all(|k| {
                let frame = provider.render_with_options(&view.scene_id, k as f64 / fps, &req);
                frame.is_ok_and(|frame| brightness(&frame, None) <= BLACK_LEVELS)
            })
    };
    let mut findings = Vec::new();
    let mut flagged: Vec<(f64, f64)> = Vec::new();
    let tolerance = 1.0 / view.fps + 1.0 / fps;
    let programs = crate::programs::ids(view);

    for window in windows {
        let JumpWindow {
            from,
            to,
            tag,
            item,
            pops,
        } = window;
        let k_start = (from * fps - 1e-6).ceil().max(0.0) as i64;
        // The film's last frame shows one frame before its end.
        let last = (view.duration * fps).round() as i64 - 1;
        let k_end = ((to * fps + 1e-6).floor() as i64).min(last);
        let mut points: Vec<(f64, f64)> = Vec::new();
        for k in k_start..=k_end {
            let t = k as f64 / fps;
            if let Ok(frame) = provider.render_with_options(&view.scene_id, t, &req) {
                points.push((t, brightness(&frame, None)));
            }
        }
        if points.len() < 2 {
            continue;
        }
        if let Some(tr_tag) = tag {
            let first = points[0].1;
            let last = points.last().unwrap().1;
            let high = points.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
            let low = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
            let over = high - first.max(last);
            let under = first.min(last) - low;
            if over.max(under) > DIP_LEVELS {
                let peak = points
                    .iter()
                    .find(|p| (p.1 - if over >= under { high } else { low }).abs() < 1e-6)
                    .unwrap();
                if !flagged
                    .iter()
                    .any(|&(a, b)| from <= b + 0.1 && to >= a - 0.1)
                {
                    flagged.push((from, to));
                    let mut f = Finding::new(
                        "luma_jump",
                        Severity::Error,
                        format!(
                            "The picture {} mid-transition ({tr_tag}): {}, then {} at {}s, then {}.",
                            if over >= under { "brightens" } else { "darkens" },
                            first.round() as i32,
                            peak.1.round() as i32,
                            sec(peak.0),
                            last.round() as i32
                        ),
                    )
                    .with_span(sec(peak.0), sec(points.last().unwrap().0))
                    .with_measured(
                        format!("brightness {} to {} to {} (0-255)", first.round() as i32, peak.1.round() as i32, last.round() as i32),
                        format!("within {DIP_LEVELS} levels past either end"),
                    )
                    .with_fix(FixSpec::hint("Keep both shots lit through the transition or make it a planned fade_black or flash."));
                    f = f.with_item(item);
                    findings.push(f);
                }
                continue;
            }
        }

        // Step off a cut
        'outer: for i in 1..points.len() {
            for j in (0..i).rev() {
                if points[i].0 - points[j].0 > STEP_SPAN + 1e-6 {
                    break;
                }
                let step = points[i].1 - points[j].1;
                if step.abs() <= STEP_LEVELS {
                    continue;
                }
                // Exactly a pop's frames: the last before it and the first after it.
                let across = |(start, end): &(f64, f64)| {
                    let next = 1.0 / fps - 1e-6;
                    let (a, b) = (points[j].0, points[i].0);
                    a <= start + 1e-6 && a + next > *start && b >= end - 1e-6 && b - next < *end
                };
                if !pops.is_empty() && !pops.iter().any(across) {
                    continue;
                }
                // A camera that flies into the light goes on at its pace over the pop: what the
                // picture changes by just before it and just after it is not the pop's.
                if !pops.is_empty() && j > 0 && i + 1 < points.len() {
                    let way = step.signum();
                    let before = way * (points[j].1 - points[j - 1].1);
                    let after = way * (points[i + 1].1 - points[i].1);
                    let pace = before.min(after).max(0.0) * (i - j) as f64;
                    if step.abs() - pace <= STEP_LEVELS {
                        continue;
                    }
                }
                if cut_times
                    .iter()
                    .any(|&c| c >= points[j].0 - tolerance && c <= points[i].0 + tolerance)
                {
                    continue;
                }
                if step < 0.0 && stays_dark(points[i].0) {
                    continue;
                }
                let times: Vec<f64> = points.iter().map(|p| p.0).collect();
                if !programs.is_empty()
                    && (j..i).any(|k| program_cuts(view, provider, &req, &programs, &times, k))
                {
                    continue;
                }
                if !flagged
                    .iter()
                    .any(|&(a, b)| points[j].0 <= b + 0.1 && points[i].0 >= a - 0.1)
                {
                    flagged.push((points[j].0, points[i].0));
                    let hole = view.item_by_id(&item).and_then(|next| {
                        let span = (points[j].0, points[i].0);
                        hole_before(view, ctx, provider, &req, next, span)
                    });
                    if let Some(finding) = hole {
                        findings.push(finding);
                        break 'outer;
                    }
                    let mut f = Finding::new(
                        "luma_jump",
                        Severity::Error,
                        format!(
                            "The picture {} by {} levels from {} to {} s with no cut.",
                            if step > 0.0 { "brightens" } else { "darkens" },
                            step.abs().round() as i32,
                            sec(points[j].0),
                            sec(points[i].0)
                        ),
                    )
                    .with_span(sec(points[j].0), sec(points[i].0))
                    .with_measured(
                        format!("brightness {} to {} in {} s", points[j].1.round() as i32, points[i].1.round() as i32, sec(points[i].0 - points[j].0)),
                        format!("at most {STEP_LEVELS} levels in {STEP_SPAN} s off a cut"),
                    )
                    .with_fix(FixSpec::hint(
                        "Fade the layer over 0.3 s or more instead of popping it, or change brightness on a cut.",
                    ));
                    f = f.with_item(item);
                    findings.push(f);
                }
                break 'outer;
            }
        }
    }
    findings
}

/// A hole shows at least this much of the picture, for no longer than this (s).
const HOLE_SHARE: f64 = 0.05;
const HOLE_TIME: f64 = 1.5;

/// The scene's empty background showing for a moment, from when the picture stops covering it
/// until `next` starts inside `span`. A background that was bare all along is a plain backdrop.
fn hole_before(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
    req: &RenderFrameRequest,
    next: &ViewItem,
    (before, after): (f64, f64),
) -> Option<Finding> {
    let shown = |index: f64| {
        let last = next.samples.opacity.len() - 1;
        next.samples.opacity[(index.max(0.0) as usize).min(last)]
    };
    if shown((after * view.fps - 1e-6).ceil()) <= shown((before * view.fps + 1e-6).floor()) {
        return None;
    }
    let colors = paint_colors(view.background.as_ref());
    let [color] = colors.as_slice() else {
        return None;
    };
    let empty = hex_rgba(color)?;
    let bare = |t: f64| -> Option<f64> {
        let frame = provider.render_with_options(&view.scene_id, t, req).ok()?;
        let count = (0..frame.width * frame.height)
            .filter(|at| {
                let pixel = frame.pixel(at % frame.width, at / frame.width);
                !inks(pixel, empty, INK_LEVELS)
            })
            .count();
        Some(count as f64 / f64::from(frame.width * frame.height))
    };
    let (open, closed) = (bare(before)?, bare(after)?);
    if open - closed < HOLE_SHARE {
        return None;
    }
    let fps = ctx.output_fps.max(1.0);
    let last = (before * fps).round() as i64;
    let first = (last - (HOLE_TIME * fps) as i64).max(0);
    let mut from = None;
    for k in (first..last).rev() {
        if bare(k as f64 / fps)? <= closed + HOLE_SHARE / 5.0 {
            from = Some((k + 1) as f64 / fps);
            break;
        }
    }
    let from = sec(from?);
    let show = (view.tweens.iter()).find(|tween| {
        tween.item_id == next.id
            && tween.kind == "show"
            && tween.start > before - 0.1
            && tween.start <= after + 0.1
    });
    let starts = sec(show.map_or(after, |tween| tween.start));
    let name = ctx.format_item_name(Some(&next.name));
    let fix = match show {
        Some(tween) => FixSpec::Tween {
            tween_id: tween.id.clone(),
            item_id: next.id.clone(),
            properties: [("start".to_string(), json!(from))].into(),
            auto: false,
            why: Some(format!("starts {name} at {from} s, when the hole opens")),
        },
        None => FixSpec::hint(format!("Start {name} at {from} s, when the hole opens.")),
    };
    Some(
        Finding::new(
            "luma_jump",
            Severity::Error,
            format!(
                "The scene's empty background ({color}) shows through from {from} s: {name} starts only at {starts} s."
            ),
        )
        .with_span(from, starts)
        .with_measured(
            format!("{}% of the picture is bare", (open * 100.0).round() as i32),
            "covered until the next layer starts",
        )
        .with_item(next.id.clone())
        .with_fix(fix),
    )
}

/// At least this share of the picture switches in the one frame of a cut.
const CUT_SHARE: f64 = 0.5;
/// And the programs switch at least this share of it themselves.
const PROGRAM_CUT_SHARE: f64 = 0.1;

/// Whether the picture cuts from output frame `k` of `times` to the next with a program taking
/// part: most of it switches in that one frame, far more than a frame earlier or later, and some
/// of it switches only with the programs on. A cut made that way is on no layer's timing.
fn program_cuts(
    view: &CheckView,
    provider: &CachedFrameProvider<'_>,
    req: &RenderFrameRequest,
    programs: &[String],
    times: &[f64],
    k: usize,
) -> bool {
    let draw = |at: usize, req: &RenderFrameRequest| {
        provider
            .render_with_options(&view.scene_id, times[at], req)
            .ok()
    };
    // The pixels that switch from one output frame to the next.
    let switched = |from: usize, req: &RenderFrameRequest| -> Option<Vec<bool>> {
        let (a, b) = (draw(from, req)?, draw(from + 1, req)?);
        let pixels = (0..a.width * a.height).map(|at| (at % a.width, at / a.width));
        Some(
            pixels
                .map(|(x, y)| inks(a.pixel(x, y), b.pixel(x, y), INK_LEVELS))
                .collect(),
        )
    };
    let share_of = |pixels: &[bool]| {
        pixels.iter().filter(|on| **on).count() as f64 / pixels.len().max(1) as f64
    };
    let Some(cut) = switched(k, req).filter(|cut| share_of(cut) >= CUT_SHARE) else {
        return false;
    };
    let steady = |from: usize| {
        switched(from, req).is_none_or(|other| share_of(&other) < share_of(&cut) / 2.0)
    };
    if (k > 0 && !steady(k - 1)) || (k + 2 < times.len() && !steady(k + 1)) {
        return false;
    }
    let off = RenderFrameRequest {
        skip_effects: programs.to_vec(),
        ..req.clone()
    };
    let Some(plain) = switched(k, &off) else {
        return false;
    };
    let own: Vec<bool> = cut
        .iter()
        .zip(&plain)
        .map(|(on, off)| *on && !off)
        .collect();
    share_of(&own) >= PROGRAM_CUT_SHARE
}

// ============================================================================
// 4. frozen_picture
// ============================================================================

const FREEZE_MIN: f64 = 0.3;
const FREEZE_DIFF: f64 = 0.002;
const FREEZE_STEP: f64 = 0.15;
const FREEZE_PIXELS: f64 = 12.0;

pub fn check_frozen_picture(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let (w, h) = scaled_dims(view, MOTION_WIDTH);
    let k = w as f64 / view.width.max(1.0);
    let req = RenderFrameRequest {
        width: w,
        height: h,
        ..RenderFrameRequest::default()
    };

    let mut findings = Vec::new();
    for item in &view.items {
        // A clip without its subject stands still when its camera does.
        if item.kind != LayerType::Video
            || item.is_mask
            || item.background_of.is_some()
            || view.is_filmed_screen(item)
        {
            continue;
        }
        let watched_runs = runs(view.times.len(), |idx| {
            let b = intersection(view.visible_box_at(item, idx), view.frame_rect());
            item.samples.opacity[idx] >= 0.5
                && b.area() * k * k >= FREEZE_PIXELS
                && !covered_at(view, item, idx)
        });
        for run in watched_runs {
            let span_from = view.times[run.from];
            let span_to = view.times[run.to];
            if span_to - span_from < FREEZE_MIN {
                continue;
            }
            let mut times = Vec::new();
            let mut t = span_from;
            while t <= span_to + 1e-6 && times.len() < 40 {
                times.push(t.min(view.duration));
                t += FREEZE_STEP;
            }
            if times.len() < 2 {
                continue;
            }
            let frames: Vec<(f64, RgbaFrame)> = times
                .into_iter()
                .filter_map(|tm| {
                    provider
                        .render_with_options(&view.scene_id, tm, &req)
                        .ok()
                        .map(|f| (tm, f))
                })
                .collect();
            if frames.len() < 2 {
                continue;
            }

            let mut from_i = 0usize;
            for i in 1..=frames.len() {
                let same = if i < frames.len() {
                    let b_idx = view.frame_at(frames[i].0);
                    let a_idx = view.frame_at(frames[from_i].0);
                    let steady = (item.samples.opacity[b_idx] - item.samples.opacity[a_idx]).abs()
                        <= 0.02
                        && (item.samples.blur[b_idx] - item.samples.blur[a_idx]).abs() <= 0.5;
                    if !steady {
                        false
                    } else {
                        let vb = view.visible_box_at(item, b_idx);
                        let scaled = Rect::new(vb.x0 * k, vb.y0 * k, vb.x1 * k, vb.y1 * k);
                        frame_diff(&frames[from_i].1, &frames[i].1, Some(scaled)) < FREEZE_DIFF
                    }
                } else {
                    false
                };
                if same {
                    continue;
                }
                if i - 1 > from_i {
                    let ft = frames[from_i].0;
                    let tt = frames[i - 1].0;
                    if tt - ft >= FREEZE_MIN - 1e-6 && !alive_during(view, item, ft, tt) {
                        let dur = (tt - ft).max(FREEZE_MIN);
                        let grow = (0.04 * dur).clamp(0.02, 0.12);
                        findings.push(
                            Finding::new(
                                "frozen_picture",
                                Severity::Error,
                                format!(
                                    "{} shows a still picture from {} to {} s while it is on screen.",
                                    ctx.format_item_name(Some(&item.name)),
                                    sec(ft),
                                    sec(tt)
                                ),
                            )
                            .with_item(&item.id)
                            .with_span(sec(ft), sec(tt))
                            .with_measured(
                                format!("picture changes under {}% for {} s", FREEZE_DIFF * 100.0, sec(tt - ft)),
                                format!("video on screen keeps moving (still under {FREEZE_MIN} s)"),
                            )
                            .with_fix(FixSpec::Motion {
                                technique: "slow-push".to_string(),
                                item_id: item.id.clone(),
                                start: sec(ft),
                                duration: sec(dur),
                                easing: json!([0.4, 0.2, 0.6, 0.8]),
                                scale: Some(((1.0 + grow) * 1000.0).round() / 1000.0),
                                dx: None,
                                dy: None,
                                spacing: None,
                                card: false,
                                auto: false,
                                why: Some("add an eased slow push across the hold".to_string()),
                            }),
                        );
                    }
                }
                from_i = i;
            }
        }
    }
    findings
}

fn alive_during(view: &CheckView, item: &ViewItem, from: f64, to: f64) -> bool {
    let mut spans: Vec<(f64, f64)> = Vec::new();
    for entry in view.chain_of(item) {
        for tw in view.tweens_of(&entry.id) {
            if tw.discrete.is_none() && tw.end > tw.start && tw.end >= from && tw.start <= to {
                spans.push((tw.start.max(from), tw.end.min(to)));
            }
        }
        for ef in &view.effects {
            if ef.item_id == entry.id && ef.end > ef.start && ef.end >= from && ef.start <= to {
                spans.push((ef.start.max(from), ef.end.min(to)));
            }
        }
    }
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut reached = from;
    for (s, e) in spans {
        if s - reached >= FREEZE_MIN - 1e-6 {
            return false;
        }
        reached = reached.max(e);
    }
    to - reached < FREEZE_MIN - 1e-6
}

// ============================================================================
// 5 & 10. script_layer_error & script_layer_empty
// ============================================================================

const SCRIPT_WIDTH: u32 = 320;
const MAX_SCRIPT_LAYERS: usize = 8;

type ScriptProbeResult = (String, String, Vec<(f64, Vec<ScriptIssue>)>);

fn script_issues_for(
    view: &CheckView,
    provider: &CachedFrameProvider<'_>,
) -> Vec<ScriptProbeResult> {
    let (w, h) = scaled_dims(view, SCRIPT_WIDTH);
    let req = RenderFrameRequest {
        width: w,
        height: h,
        ..RenderFrameRequest::default()
    };
    let mut out = Vec::new();
    for item in view
        .items
        .iter()
        .filter(|i| i.kind == LayerType::Script)
        .take(MAX_SCRIPT_LAYERS)
    {
        let seen: Vec<usize> = item
            .samples
            .opacity
            .iter()
            .enumerate()
            .filter(|&(_, &op)| op > 0.0)
            .map(|(i, _)| i)
            .collect();
        if seen.is_empty() {
            continue;
        }
        let mut picks = vec![seen[0], seen[(seen.len() - 1) / 2], *seen.last().unwrap()];
        picks.sort_unstable();
        picks.dedup();
        let mut found = Vec::new();
        for idx in picks {
            let t = view.times[idx];
            if let Ok(frame) = provider.render_with_options(&view.scene_id, t, &req) {
                let matching: Vec<ScriptIssue> = frame
                    .script_issues
                    .into_iter()
                    .filter(|iss| iss.layer_id == item.id || iss.layer_id == item.source.layer_id)
                    .collect();
                found.push((t, matching));
            }
        }
        out.push((item.id.clone(), item.name.clone(), found));
    }
    out
}

pub fn check_script_layer_error(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (item_id, name, found) in script_issues_for(view, provider) {
        if let Some((t, iss)) = found.into_iter().find_map(|(t, list)| {
            list.into_iter()
                .find(|iss| iss.kind == "error")
                .map(|iss| (t, iss))
        }) {
            let layer_id = view
                .item_by_id(&item_id)
                .map_or_else(|| item_id.clone(), |i| i.source.layer_id.clone());
            let mut props = BTreeMap::new();
            props.insert("script".to_string(), json!("<fixed module>"));
            findings.push(
                Finding::new(
                    "script_layer_error",
                    Severity::Error,
                    format!(
                        "{}: the layer draws nothing there, and a final render is refused until it is fixed.",
                        iss.message
                    ),
                )
                .with_item(&item_id)
                .with_time(sec(t))
                .with_measured(iss.message, "the module draws every checked frame without an error")
                .with_fix(FixSpec::Layer {
                    layer_id,
                    properties: props,
                    auto: false,
                    why: Some(format!(
                        "rewrite the module so {} draws at {} s",
                        ctx.format_item_name(Some(&name)),
                        sec(t)
                    )),
                }),
            );
        }
    }
    findings
}

pub fn check_script_layer_empty(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (item_id, name, found) in script_issues_for(view, provider) {
        let total = found.len();
        if total == 0 {
            continue;
        }
        let empty_times: Vec<f64> = found
            .iter()
            .filter(|(_, list)| {
                list.iter().any(|iss| iss.kind == "empty")
                    && !list.iter().any(|iss| iss.kind == "error")
            })
            .map(|(t, _)| *t)
            .collect();
        if empty_times.len() < total {
            continue;
        }
        let layer_id = view
            .item_by_id(&item_id)
            .map_or_else(|| item_id.clone(), |i| i.source.layer_id.clone());
        let mut props = BTreeMap::new();
        props.insert("script".to_string(), json!("<fixed module>"));
        let at_list = empty_times
            .iter()
            .map(|&t| format!("{} s", sec(t)))
            .collect::<Vec<_>>()
            .join(", ");
        findings.push(
            Finding::new(
                "script_layer_empty",
                Severity::Warn,
                format!(
                    "{} is shown but its module drew nothing at {at_list}. The draw may be missing a fill, a size or a value.",
                    ctx.format_item_name(Some(&name))
                ),
            )
            .with_item(&item_id)
            .with_time(sec(empty_times[0]))
            .with_measured(
                format!("drew nothing at {at_list}"),
                "a visible script layer draws something at one checked frame or more",
            )
            .with_fix(FixSpec::Layer {
                layer_id,
                properties: props,
                auto: false,
                why: Some(format!("make the module draw something at {} s", sec(empty_times[0]))),
            }),
        );
    }
    findings
}

// ============================================================================
// program_error & program_no_effect
// ============================================================================

pub fn check_program_error(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    _provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let Some(report) = &view.programs else {
        return Vec::new();
    };
    let mut findings: Vec<Finding> = report
        .programs
        .iter()
        .filter_map(|facts| {
            let (at, why) = facts.error.as_ref()?;
            let layer = view.item_by_id(&facts.item_id).map(|item| item.name.as_str());
            Some(
                Finding::new(
                    "program_error",
                    Severity::Error,
                    format!(
                        "The program \"{}\" on {} does not run: {why}. A final render is refused until it does.",
                        facts.name,
                        ctx.format_item_name(layer)
                    ),
                )
                .with_item(&facts.item_id)
                .with_tween(&facts.animation_id)
                .with_time(sec(*at))
                .with_measured(why.clone(), "the program runs at every checked frame")
                .with_fix(FixSpec::hint(
                    "Fix it with update_animation {animation, properties:{code}} (or its inputs), or remove the animation.",
                )),
            )
        })
        .collect();
    if let Some(why) = &report.unchecked {
        findings.push(
            Finding::new(
                "program_error",
                Severity::Error,
                format!("This scene has a program, and its picture could not be checked: {why}."),
            )
            .with_measured(why.clone(), "every checked frame draws")
            .with_fix(FixSpec::hint(
                "Fix what stops the frame from drawing, then check again.",
            )),
        );
    }
    findings
}

/// The solid layer that covers a program's layer at every moment it was compared.
fn lies_under<'a>(view: &'a CheckView, facts: &ProgramFacts) -> Option<&'a ViewItem> {
    let item = view.item_by_id(&facts.item_id)?;
    let covers = |top: &ViewItem| {
        let solid = top.opaque || (top.src.is_some() && top.src == item.src);
        solid
            && top.z > item.z
            && !top.is_mask
            && facts.moments.iter().all(|&(time, ..)| {
                let after = view.times.partition_point(|&t| t < time - 1e-6);
                let index = after.min(view.times.len().saturating_sub(1));
                let (above, below) = (
                    view.visible_box_at(top, index),
                    view.visible_box_at(item, index),
                );
                let below = intersection(below, view.frame_rect());
                top.samples.opacity[index] > 0.99
                    && !crate::programs::see_through(view, top, index)
                    && overlap_area(above, below) >= below.area() * 0.99
            })
    };
    view.items.iter().find(|top| covers(top))
}

pub fn check_program_no_effect(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    _provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let Some(report) = &view.programs else {
        return Vec::new();
    };
    report
        .programs
        .iter()
        .filter(|facts| {
            facts.error.is_none() && !facts.moments.is_empty() && !facts.changes_picture()
        })
        // A frame that did not draw could be the one it changes.
        .filter(|_| report.unchecked.is_none())
        .map(|facts| {
            let layer = view.item_by_id(&facts.item_id).map(|item| item.name.as_str());
            let count = facts.moments.len();
            Finding::new(
                "program_no_effect",
                Severity::Warn,
                format!(
                    "The program \"{}\" on {} changes nothing: the picture is the same with it on and off at {count} moments.",
                    facts.name,
                    ctx.format_item_name(layer)
                ),
            )
            .with_item(&facts.item_id)
            .with_tween(&facts.animation_id)
            .with_time(sec(facts.moments[0].0))
            .with_measured(
                format!("no difference at {count} moments"),
                "a visible difference at one moment or more",
            )
            .with_fix(FixSpec::hint(match lies_under(view, facts) {
                Some(top) => format!(
                    "{} lies over it the whole time: put this layer above it, or remove this layer.",
                    ctx.format_item_name(Some(&top.name))
                ),
                None => "Look at it (look {mode:\"frames\"}), then change its code or params until it shows, or remove it.".into(),
            }))
        })
        .collect()
}

/// A drawn place whose rays run out of steps on less of the picture than this is left alone.
const SHORT_RAYS: f64 = 0.01;

pub fn check_program_slow(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    _provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let Some(report) = &view.programs else {
        return Vec::new();
    };
    let slow = |facts: &&ProgramFacts| facts.cost.is_some_and(|c| c.total() > SLOW_FRAME_MS);
    let found = report.programs.iter().filter(slow).filter_map(|facts| {
        let cost = facts.cost?;
        let layer = view.item_by_id(&facts.item_id).map(|item| item.name.as_str());
        let ms = cost.total().round();
        let (part, lower) = if cost.step_ms > cost.draw_ms {
            (
                "its steps",
                "Lower `//! rate`, `//! steps` or `//! scale` (the size of its state), or the loop turns and noise calls in `step`",
            )
        } else {
            (
                "drawing it",
                "Lower `//! dots`, `//! copies` or `//! grid`, the size of its dots, or the loop turns and noise calls for each pixel",
            )
        };
        Some(
            Finding::new(
                "program_slow",
                Severity::Warn,
                format!(
                    "The program \"{}\" on {} takes about {ms} ms of GPU time a frame at {}x{}, most of it {part}.",
                    facts.name,
                    ctx.format_item_name(layer),
                    view.width.round(),
                    view.height.round(),
                ),
            )
            .with_item(&facts.item_id)
            .with_tween(&facts.animation_id)
            .with_measured(format!("{ms} ms a frame"), format!("{SLOW_FRAME_MS} ms or less"))
            .with_fix(FixSpec::hint(format!("{lower}. It does not block a render."))),
        )
    });
    let mut found: Vec<Finding> = found.collect();
    let worst_of = |moments: &[(f64, f64)], from: f64| {
        let worst = moments.iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
        (worst.1 > from).then_some(*worst)
    };
    found.extend(report.programs.iter().filter_map(|facts| {
        let (time, share) = worst_of(&facts.cut, 0.0)?;
        let share = format!("{:.1}%", (share * 100.0).max(0.1));
        let layer = view.item_by_id(&facts.item_id).map(|item| item.name.as_str());
        Some(
            Finding::new(
                "program_slow",
                Severity::Warn,
                format!(
                    "The program \"{}\" on {} runs out of loop turns on {share} of the picture at {time:.2} s: kino stopped its loops there, so what they draw is cut short.",
                    facts.name,
                    ctx.format_item_name(layer),
                ),
            )
            .with_item(&facts.item_id)
            .with_tween(&facts.animation_id)
            .with_time(sec(time))
            .with_measured(format!("{share} cut short"), "every loop finishes")
            .with_fix(FixSpec::hint(
                "See where: put the line `//! show cut` in its code and look at that second (those pixels are magenta). Then use fewer loop turns or cheaper ones, or leave a loop early. It does not block a render.",
            )),
        )
    }));
    found.extend(report.programs.iter().filter_map(|facts| {
        let (time, share) = worst_of(&facts.short, SHORT_RAYS)?;
        let share = format!("{:.0}%", share * 100.0);
        let layer = view.item_by_id(&facts.item_id).map(|item| item.name.as_str());
        Some(
            Finding::new(
                "program_slow",
                Severity::Warn,
                format!(
                    "The drawn place \"{}\" on {} runs out of steps on {share} of the picture at {time:.2} s: kino goes on in long steps there, so thin things may be missing.",
                    facts.name,
                    ctx.format_item_name(layer),
                ),
            )
            .with_item(&facts.item_id)
            .with_tween(&facts.animation_id)
            .with_time(sec(time))
            .with_measured(format!("{share} out of steps"), "every ray arrives")
            .with_fix(FixSpec::hint(
                "Make the steps longer: `//! stride 1`, multiply `solid` by less, or return the plain distance where nothing is near. A shorter `//! far` helps too. `//! show cut` in its code paints those pixels yellow. It does not block a render.",
            )),
        )
    }));
    found
}

// ============================================================================
// 6. source_jump (askOnly: true)
// ============================================================================

const MEDIA_WIDTH: u32 = 48;
const EDGE_SEC: f64 = 0.25;
const JUMP_DIFF: f64 = 0.1;
const JUMP_RATIO: f64 = 4.0;

pub fn check_source_jump(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let reach = (EDGE_SEC * view.fps).round().max(2.0) as usize;
    let (w, h) = scaled_dims(view, MEDIA_WIDTH);
    let mut findings = Vec::new();

    for item in &view.items {
        if item.kind != LayerType::Video || item.is_mask || item.blur >= 16.0 {
            continue;
        }
        let mut first: Option<usize> = None;
        let mut last: usize = 0;
        for idx in 0..view.times.len() {
            if item.samples.opacity[idx] >= 0.5
                && view.frame_share(view.visible_box_at(item, idx)) >= 0.2
                && !covered_at(view, item, idx)
            {
                if first.is_none() {
                    first = Some(idx);
                }
                last = idx;
            }
        }
        let Some(first) = first else { continue };
        if last < first + reach {
            continue;
        }
        let keep: HashSet<&str> = view
            .chain_of(item)
            .into_iter()
            .map(|e| e.id.as_str())
            .collect();
        let hide: Vec<String> = view
            .items
            .iter()
            .filter(|e| !keep.contains(e.id.as_str()))
            .map(|e| e.id.clone())
            .collect();
        let req = RenderFrameRequest {
            width: w,
            height: h,
            hide,
            ..RenderFrameRequest::default()
        };
        let layer = view.layer_of(&item.id);
        let k = w as f64 / view.width.max(1.0);

        for (edge_name, start_idx, end_idx) in [
            ("start", first, (first + reach).min(last)),
            ("end", last.saturating_sub(reach).max(first), last),
        ] {
            let frames: Vec<(usize, RgbaFrame)> = (start_idx..=end_idx)
                .filter_map(|idx| {
                    provider
                        .render_with_options(&view.scene_id, view.times[idx], &req)
                        .ok()
                        .map(|f| (idx, f))
                })
                .collect();
            let mut diffs: Vec<(usize, f64)> = Vec::new();
            for pair in frames.windows(2) {
                let (ia, ref fa) = pair[0];
                let (ib, ref fb) = pair[1];
                if let Some(l) = layer {
                    let sa = media_frame_state(l, view.times[ia]).source_time;
                    let sb = media_frame_state(l, view.times[ib]).source_time;
                    if (sb - sa).abs() < 1e-4 {
                        continue;
                    }
                }
                let vb = intersection(view.visible_box_at(item, ib), view.frame_rect());
                let scaled = Rect::new(vb.x0 * k, vb.y0 * k, vb.x1 * k, vb.y1 * k);
                diffs.push((ib, frame_diff(fa, fb, Some(scaled))));
            }
            if diffs.len() < 3 {
                continue;
            }
            let &(top_idx, top_diff) = diffs.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
            let mut others: Vec<f64> = diffs
                .iter()
                .filter(|&&(idx, _)| idx != top_idx)
                .map(|&(_, d)| d)
                .collect();
            others.sort_by(f64::total_cmp);
            let usual = others.get(others.len() / 2).copied().unwrap_or(0.0);
            if top_diff < JUMP_DIFF || top_diff < JUMP_RATIO * usual.max(0.01) {
                continue;
            }
            let time = view.times[top_idx];
            let before = view.times[top_idx.saturating_sub(1)];
            let into = if edge_name == "start" {
                time - view.times[start_idx]
            } else {
                view.times[end_idx] - before
            };
            findings.push(
                Finding::new(
                    "source_jump",
                    Severity::Warn,
                    format!(
                        "{} jumps to another picture {} s {} it {}: a flash frame or camera jump right at the cut.",
                        ctx.format_item_name(Some(&item.name)),
                        sec(into),
                        if edge_name == "start" { "after" } else { "before" },
                        if edge_name == "start" { "starts" } else { "ends" }
                    ),
                )
                .with_item(&item.id)
                .with_span(sec(before), sec(time))
                .with_measured(
                    format!(
                        "frame-to-frame change {}% at {} s, usual {}%",
                        (top_diff * 100.0).round() as i32,
                        sec(time),
                        (usual * 100.0).round() as i32
                    ),
                    format!("no jump over {}% and {JUMP_RATIO}x usual within {EDGE_SEC} s of clip edge", (JUMP_DIFF * 100.0).round() as i32),
                )
                .with_fix(FixSpec::hint("Trim the clip past the flash frame or camera jump by adjusting mediaOffset or mediaDuration.")),
            );
        }
    }
    findings
}

// ============================================================================
// 7. dark_under_title
// ============================================================================

const DARK_LUMA: f64 = 28.0;
const FLAT_SPREAD: f64 = 10.0;
const EMPTY_SHARE: f64 = 0.6;
const TITLE_SAMPLES: usize = 6;
const TITLE_MIN: f64 = 0.5;
const TITLE_SIZE: f64 = 0.1;

pub fn check_dark_under_title(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let (w, h) = scaled_dims(view, MEDIA_WIDTH);
    let k = w as f64 / view.width.max(1.0);
    let mut findings = Vec::new();

    for title in &view.items {
        let is_title = title.kind == LayerType::Text
            && !title.is_mask
            && (matches!(title.role.as_deref(), Some("display" | "headline"))
                || title.font_size.unwrap_or(0.0) >= TITLE_SIZE * view.height);
        if !is_title {
            continue;
        }
        let shown: Vec<usize> = (0..view.times.len())
            .filter(|&i| title.samples.opacity[i] >= 0.5)
            .collect();
        if (shown.len() as f64 / view.fps) < TITLE_MIN {
            continue;
        }
        let mut picks = Vec::with_capacity(TITLE_SAMPLES);
        for s in 0..TITLE_SAMPLES {
            let pos =
                (((s as f64 + 0.5) / TITLE_SAMPLES as f64) * shown.len() as f64).floor() as usize;
            picks.push(shown[pos.min(shown.len() - 1)]);
        }

        let mut reads: Vec<(&ViewItem, f64, f64, f64)> = Vec::new();
        for idx in picks {
            let (cx, cy) = box_at(title, idx).center();
            let clip = view
                .items
                .iter()
                .filter(|it| {
                    it.kind == LayerType::Video
                        && !it.is_mask
                        && it.z < title.z
                        && it.samples.opacity[idx] >= 0.5
                        && view.frame_share(view.visible_box_at(it, idx)) >= 0.2
                        && !covered_at(view, it, idx)
                        && {
                            let vb = view.visible_box_at(it, idx);
                            cx >= vb.x0 && cx <= vb.x1 && cy >= vb.y0 && cy <= vb.y1
                        }
                })
                .max_by_key(|it| it.z);
            let Some(clip) = clip else { continue };
            let keep: HashSet<&str> = view
                .chain_of(clip)
                .into_iter()
                .map(|e| e.id.as_str())
                .collect();
            let hide: Vec<String> = view
                .items
                .iter()
                .filter(|e| !keep.contains(e.id.as_str()))
                .map(|e| e.id.clone())
                .collect();
            let req = RenderFrameRequest {
                width: w,
                height: h,
                hide,
                ..RenderFrameRequest::default()
            };
            if let Ok(frame) = provider.render_with_options(&view.scene_id, view.times[idx], &req) {
                let vb = intersection(view.visible_box_at(clip, idx), view.frame_rect());
                let scaled = Rect::new(vb.x0 * k, vb.y0 * k, vb.x1 * k, vb.y1 * k);
                let luma = brightness(&frame, Some(scaled));
                let sp = luma_spread(&frame, Some(scaled), luma);
                reads.push((clip, view.times[idx], luma, sp));
            }
        }
        if reads.len() < ((TITLE_SAMPLES as f64 * EMPTY_SHARE).ceil() as usize) {
            continue;
        }
        let empty: Vec<&(&ViewItem, f64, f64, f64)> = reads
            .iter()
            .filter(|r| r.2 < DARK_LUMA || r.3 < FLAT_SPREAD)
            .collect();
        if (empty.len() as f64 / TITLE_SAMPLES as f64) < EMPTY_SHARE {
            continue;
        }
        let mut clip_ids = vec![title.id.clone()];
        let mut clip_names = Vec::new();
        for r in &empty {
            if !clip_ids.contains(&r.0.id) {
                clip_ids.push(r.0.id.clone());
                clip_names.push(ctx.format_item_name(Some(&r.0.name)));
            }
        }
        let from = view.times[shown[0]];
        let to = view.times[*shown.last().unwrap()];
        let mid_idx = shown[shown.len() / 2];
        let title_fill = fill_colors_at(title, mid_idx)
            .into_iter()
            .next()
            .unwrap_or_else(|| "#ffffff".to_string());
        let title_luma = hex_rgba(&title_fill)
            .map(|rgba| luminance([rgba[0], rgba[1], rgba[2]]))
            .unwrap_or(1.0);
        // Never slap an opaque dark rounded card onto dark footage. If the title itself is dark,
        // lift its fill to crisp light text; otherwise leave a craft hint to adjust the clip timing.
        let fix = if title_luma < 0.35 {
            let mut props = BTreeMap::new();
            props.insert("fill".to_string(), json!("#f5f5f7"));
            FixSpec::Item {
                item_id: title.id.clone(),
                properties: props,
                auto: true,
                why: Some(
                    "lifted dark title fill to #f5f5f7 for clarity over dark footage".to_string(),
                ),
            }
        } else {
            FixSpec::hint(
                "Show a clearer moment of the clip under the title (adjust mediaOffset) or move the title to a stronger shot.",
            )
        };
        findings.push(
            Finding::new(
                "dark_under_title",
                Severity::Warn,
                format!(
                    "{} sits over {}, whose picture is near black or empty most of the time the title shows ({} to {} s): the reveal lands on nothing.",
                    ctx.format_item_name(Some(&title.name)),
                    clip_names.join(" and "),
                    sec(from),
                    sec(to)
                ),
            )
            .with_item(&title.id)
            .with_items(clip_ids)
            .with_span(sec(from), sec(to))
            .with_measured(
                format!("{} of {TITLE_SAMPLES} samples dark or flat", empty.len()),
                format!("luma >= {DARK_LUMA} and spread >= {FLAT_SPREAD}"),
            )
            .with_fix(fix),
        );
    }
    findings
}

// ============================================================================
// 8. text_on_busy
// ============================================================================

const BUSY_WIDTH: u32 = 384;
pub const BUSY_SHARE: f64 = 0.16;
const INSET_SHARE: f64 = 0.02;

pub fn check_text_on_busy(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let texts = view.reading_texts();
    if texts.is_empty() {
        return Vec::new();
    }
    let (w, h) = scaled_dims(view, BUSY_WIDTH);
    let hide: Vec<String> = texts.iter().map(|i| i.id.clone()).collect();
    let req = RenderFrameRequest {
        width: w,
        height: h,
        hide,
        ..RenderFrameRequest::default()
    };

    let mut findings = Vec::new();
    for item in &texts {
        let mut item_runs = view.readable_runs(item, None);
        item_runs.sort_by_key(|r| std::cmp::Reverse(r.length));
        let Some(run) = item_runs.first().copied() else {
            continue;
        };
        let idx = (run.from + run.to) / 2;
        let Ok(frame) = provider.render_with_options(&view.scene_id, view.times[idx], &req) else {
            continue;
        };
        let b = box_at(item, idx);
        let pad = 0.15 * view.drawn_size(item);
        let around = Rect::new(b.x0 - pad, b.y0 - pad, b.x1 + pad, b.y1 + pad);
        let size = b.area();
        let inset = if size > 0.0 {
            view.items.iter().find(|pic| {
                matches!(pic.kind, LayerType::Image | LayerType::Video)
                    && !pic.is_mask
                    && pic.z < item.z
                    && pic.samples.opacity[idx] >= 0.3
                    && view.frame_share(box_at(pic, idx)) >= 0.03
                    && view.frame_share(box_at(pic, idx)) < 0.7
                    && overlap_area(box_at(pic, idx), b) >= 0.15 * size
            })
        } else {
            None
        };
        let measure_box = match inset {
            Some(pic) => intersection(around, box_at(pic, idx)),
            None => around,
        };
        let share = edge_share(&frame, measure_box, view.width);
        let limit = if inset.is_some() {
            INSET_SHARE
        } else {
            BUSY_SHARE
        };
        if share < limit {
            continue;
        }
        let busy_fix = safe_move_candidates(view, item, b, idx)
            .into_iter()
            .find_map(|(dx, dy)| {
                let cand_around = Rect::new(
                    around.x0 + dx,
                    around.y0 + dy,
                    around.x1 + dx,
                    around.y1 + dy,
                );
                let cand_box = match inset {
                    Some(pic) => intersection(cand_around, box_at(pic, idx)),
                    None => cand_around,
                };
                if edge_share(&frame, cand_box, view.width) < limit {
                    Some(FixSpec::Move {
                        item_id: item.id.clone(),
                        dx,
                        dy,
                        auto: true,
                        why: Some("moved text to a calmer part of the frame".to_string()),
                    })
                } else {
                    None
                }
            })
            .unwrap_or_else(|| {
                let text_fill = fill_colors_at(item, idx)
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| "#ffffff".to_string());
                let font_size = view.drawn_size(item);
                let radius = (font_size * 0.16).clamp(6.0, 14.0).round();
                FixSpec::Plate {
                    item_id: item.id.clone(),
                    box_rect: padded_plate_rect(b, view, font_size),
                    fill: scrim_color_for(&text_fill).to_string(),
                    opacity: 0.72,
                    radius,
                    auto: true,
                }
            });
        let mut f = Finding::new(
            "text_on_busy",
            Severity::Warn,
            format!(
                "{} sits over {} at {}s; the words fight the picture.",
                ctx.format_item_name(Some(&item.name)),
                inset.map_or("busy detail".to_string(), |p| ctx
                    .format_item_name(Some(&p.name))),
                sec(view.times[idx])
            ),
        )
        .with_item(&item.id)
        .with_span(sec(view.times[run.from]), sec(view.times[run.to]))
        .with_bbox(round_box(b))
        .with_measured(
            format!("{}% edge pixels behind it", (share * 100.0).round() as i32),
            format!("under {}%", (limit * 100.0).round() as i32),
        )
        .with_fix(busy_fix);
        if let Some(pic) = inset {
            f = f.with_other(&pic.id);
        }
        findings.push(f);
    }
    findings
}

// ============================================================================
// 9. small_on_empty
// ============================================================================

const EMPTY_WIDTH: u32 = 96;
const EMPTY_STEP: f64 = 0.75;
const EMPTY_CONTENT: f64 = 0.25;
const EMPTY_FOOTAGE: f64 = 0.4;

pub fn check_small_on_empty(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let step = (EMPTY_STEP * view.fps).round().max(1.0) as usize;
    let (w, h) = scaled_dims(view, EMPTY_WIDTH);
    let req = RenderFrameRequest {
        width: w,
        height: h,
        ..RenderFrameRequest::default()
    };

    let pictures_at = |idx: usize| -> Vec<&ViewItem> {
        let shown: Vec<&ViewItem> = view
            .items
            .iter()
            .filter(|it| {
                matches!(it.kind, LayerType::Video | LayerType::Image)
                    && !it.is_mask
                    && !matches!(it.role.as_deref(), Some("logo" | "background"))
                    && it.samples.opacity[idx] >= 0.3
                    && !covered_at(view, it, idx)
            })
            .collect();
        let has_video = shown.iter().any(|i| i.kind == LayerType::Video);
        let images: Vec<&ViewItem> = shown
            .iter()
            .copied()
            .filter(|i| i.kind == LayerType::Image)
            .collect();
        let img_share: f64 = images
            .iter()
            .map(|i| view.frame_share(box_at(i, idx)))
            .sum();
        if has_video || images.len() >= 3 || img_share >= 0.05 {
            shown
        } else {
            Vec::new()
        }
    };

    let mut empty_samples: Vec<(usize, f64, f64, Option<String>)> = Vec::new();
    let mut idx = 0usize;
    while idx < view.times.len() {
        let pics = pictures_at(idx);
        if !pics.is_empty() {
            let largest_share = pics
                .iter()
                .map(|p| view.shown_share(p, idx) * area(box_at(p, idx)) / view.frame_area())
                .fold(0.0_f64, f64::max);
            if largest_share < 0.5
                && let Ok(frame) =
                    provider.render_with_options(&view.scene_id, view.times[idx], &req)
            {
                let share = content_share(&frame);
                let limit = if pics.iter().any(|p| p.kind == LayerType::Video) {
                    EMPTY_FOOTAGE
                } else {
                    EMPTY_CONTENT
                };
                if share < limit {
                    let biggest = pics
                        .iter()
                        .max_by(|a, b| area(box_at(a, idx)).total_cmp(&area(box_at(b, idx))))
                        .map(|p| p.id.clone());
                    empty_samples.push((idx, share, limit, biggest));
                }
            }
        }
        idx += step;
    }

    let mut stretches: Vec<(usize, usize, f64, f64, Option<String>)> = Vec::new();
    for (i, share, limit, holder) in empty_samples {
        if let Some(last) = stretches.last_mut()
            && i <= last.1 + step
            && last.4 == holder
        {
            last.1 = i;
            if share < last.2 {
                last.2 = share;
            }
            continue;
        }
        stretches.push((i, i, share, limit, holder));
    }

    let mut findings = Vec::new();
    for (from, to, share, limit, holder_id) in stretches {
        let length = (to - from) as f64 / view.fps + EMPTY_STEP;
        if length < 1.5 {
            continue;
        }
        let name = holder_id
            .as_deref()
            .and_then(|id| view.item_by_id(id))
            .map(|i| ctx.format_item_name(Some(&i.name)))
            .unwrap_or_else(|| "the picture".to_string());
        let empty_fix = holder_id
            .as_deref()
            .and_then(|hid| view.item_by_id(hid))
            .filter(|it| matches!(it.kind, LayerType::Video | LayerType::Image))
            .map(|holder| {
                let mid = (from + to) / 2;
                let hb = box_at(holder, mid);
                let holder_share = view.frame_share(hb).max(0.05);
                let scale = (((0.70 / holder_share).sqrt() * 100.0).round() / 100.0).clamp(1.25, 2.5);
                let (bcx, bcy) = hb.center();
                let (fcx, fcy) = (view.width * 0.5, view.height * 0.5);
                let [ax, ay] = view
                    .layer_of(&holder.id)
                    .and_then(|l| l.anchor)
                    .unwrap_or([50.0, 50.0]);
                let dx = ((fcx - bcx) - (scale - 1.0) * (0.5 - ax / 100.0) * hb.width()).round();
                let dy = ((fcy - bcy) - (scale - 1.0) * (0.5 - ay / 100.0) * hb.height()).round();
                FixSpec::Transform {
                    item_id: holder.id.clone(),
                    scale,
                    dx,
                    dy,
                    auto: true,
                    why: Some(format!("scaled picture up {scale}x toward center to fill the empty frame")),
                }
            })
            .unwrap_or_else(|| {
                FixSpec::hint(
                    "Scale the picture up and crop to the subject, set it in a scene, or give the frame texture or a background.",
                )
            });
        let mut f = Finding::new(
            "small_on_empty",
            Severity::Warn,
            format!(
                "From {}s for {}s, {name} is a small island on a flat empty frame ({}% of the frame has anything in it).",
                sec(view.times[from]),
                sec(length),
                (share * 100.0).round() as i32
            ),
        )
        .with_span(
            sec(view.times[from]),
            sec((view.times[to] + EMPTY_STEP).min(view.duration)),
        )
        .with_measured(
            format!("{}% of the frame has content", (share * 100.0).round() as i32),
            format!("{}% or more", (limit * 100.0).round() as i32),
        )
        .with_fix(empty_fix);
        if let Some(hid) = holder_id {
            f = f.with_item(hid);
        }
        findings.push(f);
    }
    findings
}

// ============================================================================
// 11. render_artifact
// ============================================================================

const ARTIFACT_WIDTH: u32 = 96;
const ARTIFACT_SHARE: f64 = 0.03;

pub fn check_render_artifact(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let splits: Vec<&crate::types::ViewEffect> = view
        .effects
        .iter()
        .filter(|e| {
            e.effect == "rgb-shift"
                && e.end - e.start >= 0.3
                && view.item_by_id(&e.item_id).is_some()
        })
        .take(8)
        .collect();
    if splits.is_empty() {
        return Vec::new();
    }
    let (w, h) = scaled_dims(view, ARTIFACT_WIDTH);
    let req = RenderFrameRequest {
        width: w,
        height: h,
        ..RenderFrameRequest::default()
    };

    let mut findings = Vec::new();
    for ef in splits {
        let before_t = (ef.start - 0.1).max(0.0);
        let base = provider
            .render_with_options(&view.scene_id, before_t, &req)
            .map(|f| slab_share(&f))
            .unwrap_or(0.0);
        let mut worst = (0.0_f64, ef.start);
        for share in [0.5, 0.8] {
            let t = ef.start + share * (ef.end - ef.start);
            if let Ok(frame) = provider.render_with_options(&view.scene_id, t, &req) {
                let delta = slab_share(&frame) - base;
                if delta > worst.0 {
                    worst = (delta, t);
                }
            }
        }
        if worst.0 < ARTIFACT_SHARE {
            continue;
        }
        let item = view.item_by_id(&ef.item_id).unwrap();
        let fix = if let (Some(aid), Some(amount)) = (
            ef.animation_id.as_ref(),
            ef.to.get("amount").and_then(Value::as_f64),
        ) {
            let mut next_to = ef.to.clone();
            next_to.insert("amount".to_string(), json!((amount * 40.0).round() / 100.0));
            let mut props = BTreeMap::new();
            props.insert("to".to_string(), json!(next_to));
            FixSpec::Animation {
                animation_id: aid.clone(),
                item_id: item.id.clone(),
                properties: props,
                auto: false,
                why: Some("softens the split to 40%".to_string()),
            }
        } else {
            FixSpec::hint("Lower the RGB split amount or keep it to a few frames.")
        };
        findings.push(
            Finding::new(
                "render_artifact",
                Severity::Warn,
                format!(
                    "The {} on {} draws flat saturated slabs over {}% of the frame at {}s.",
                    ef.effect,
                    ctx.format_item_name(Some(&item.name)),
                    (worst.0 * 100.0).round() as i32,
                    sec(worst.1)
                ),
            )
            .with_item(&item.id)
            .with_span(sec(worst.1), sec(ef.end))
            .with_measured(
                format!(
                    "{}% of the frame in flat saturated slabs",
                    (worst.0 * 100.0).round() as i32
                ),
                format!("under {}%", (ARTIFACT_SHARE * 100.0).round() as i32),
            )
            .with_fix(fix),
        );
    }
    findings
}

// ============================================================================
// 12 & 13. reference_drift & reference_range
// ============================================================================

const RANGE_REFS: usize = 2;
const RANGE_STEP: f64 = 0.5;
const RANGE_FRAMES: usize = 120;
const DARK_LEVEL: f64 = 0.15;
const LEVEL_MARGIN: f64 = 8.0 / 255.0;
const SHARE_MARGIN: f64 = 0.15;
const CONTRAST_GAP: f64 = 0.05;
const CONTRAST_RATIO: f64 = 1.5;
/// Text entrances per 10 s past the references' range before the text row speaks.
const TEXT_MARGIN: f64 = 1.0;

pub fn check_reference_drift(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    if ctx.references.is_empty() || view.duration <= 0.0 {
        return Vec::new();
    }
    let prints: Vec<&ReferenceFingerprint> = ctx
        .references
        .iter()
        .filter_map(|r| r.fingerprint.as_ref())
        .collect();
    let moved = |fp: &&ReferenceFingerprint| {
        fp.still_share.is_some()
            || fp.camera_moving.is_some()
            || fp.longest_still.is_some()
            || fp.only_share.is_some()
    };
    if !prints
        .iter()
        .any(|fp| fp.text_share.is_some() || fp.big_share.is_some() || moved(fp))
    {
        return Vec::new();
    }
    // Render one verification frame to confirm provider works
    let (w, h) = scaled_dims(view, MOTION_WIDTH);
    let req = RenderFrameRequest {
        width: w,
        height: h,
        ..RenderFrameRequest::default()
    };
    if provider
        .render_with_options(&view.scene_id, view.duration * 0.5, &req)
        .is_err()
    {
        return Vec::new();
    }

    let mut render = render_text_print(view);
    // The motion rows and text alone on a plain frame need flow on frames kino draws: only when a
    // saved reference has those measures and the measure helper can read them.
    if let Some(reader) = ctx.flow_reader.filter(|_| prints.iter().any(moved)) {
        measure_render_motion(view, provider, reader, &mut render);
    }
    let rows = drift_rows(&render, &prints);
    // referenceDrift's drifted: a text row off, or two advice rows off.
    let off: Vec<&DriftRow> = rows.iter().filter(|row| row.off).collect();
    if !(off.iter().any(|row| row.drives) || off.iter().filter(|row| !row.drives).count() >= 2) {
        return Vec::new();
    }
    let names = ctx
        .references
        .iter()
        .map(|r| r.id.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let all = rows
        .iter()
        .map(|row| {
            format!(
                "{}{}{}",
                if row.off { "OFF " } else { "" },
                row.line,
                if row.drives { "" } else { " (advice)" }
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let first = ctx.references.first().map_or("", |r| r.id.as_str());
    vec![
        Finding::new(
            "reference_drift",
            Severity::Warn,
            format!(
                "{} is far from its references ({names}): {all}.",
                view.scene_name
            ),
        )
        .with_measured(
            off.iter()
                .map(|row| row.line.as_str())
                .collect::<Vec<_>>()
                .join("; "),
            format!("near the saved references ({names})"),
        )
        .with_fix(FixSpec::hint(format!(
            "Look at how the references do it: look {{mode:\"reference\", ref:\"{first}\"}}, then change the scene toward them, or waive this if the difference is wanted."
        ))),
    ]
}

/// Minimum share of frame height for a line to count as designed display type
/// (smaller is small print: interface text, credits).
const BIG_TEXT: f64 = 0.035;

/// The render's own text measures, from the scene's samples (one per sample time): the share of
/// samples with text on screen, with big type (a reading text at least BIG_TEXT of the height,
/// its font size times its scale, with 2 or more letters or digits), and its text entrances (each
/// reading text's way in; word by word when its words come in one after another). Words a program
/// prints count at the size the picture shows them; when that is not known the shares are left out.
fn render_text_print(view: &CheckView) -> ReferenceFingerprint {
    let texts = view.reading_texts();
    let samples = view.times.len().max(1) as f64;
    let shown = |t: &ViewItem, i: usize| t.samples.opacity.get(i).is_some_and(|o| *o >= 0.5);
    let printed = |i: usize| letters_near(view, view.times[i]);
    let known = view.program_prints.is_empty() || printed(0).is_some();
    let text_frames = (0..view.times.len())
        .filter(|&i| {
            texts.iter().any(|t| shown(t, i))
                || printed(i).is_some_and(|size| size >= READABLE_TEXT)
        })
        .count();
    let big_min = BIG_TEXT * view.height;
    let readable = |words: &str| words.chars().filter(|c| c.is_alphanumeric()).count() >= 2;
    let big_frames = (0..view.times.len())
        .filter(|&i| {
            texts.iter().any(|t| {
                let scale = t.samples.scale.get(i).copied().unwrap_or(1.0) as f64;
                shown(t, i)
                    && readable(t.text.as_deref().unwrap_or(""))
                    && t.font_size.unwrap_or(0.0) * scale >= big_min
            }) || printed(i).is_some_and(|size| size >= BIG_TEXT)
        })
        .count();
    let ids: HashSet<&str> = texts.iter().map(|t| t.id.as_str()).collect();
    let mut entered: Vec<(String, bool)> = Vec::new();
    for m in view.motions() {
        if m.kind != "in" || !ids.contains(m.item_id.as_str()) {
            continue;
        }
        let by_word = m.tween_indices.iter().any(|&ti| {
            let tw = &view.tweens[ti];
            tw.unit == "words" && tw.stagger > 0.0
        });
        match entered.iter_mut().find(|(id, _)| *id == m.item_id) {
            Some((_, words)) => *words |= by_word,
            None => entered.push((m.item_id, by_word)),
        }
    }
    ReferenceFingerprint {
        text_share: known.then_some(text_frames as f64 / samples),
        big_share: known.then_some(big_frames as f64 / samples),
        entrances: Some(TextEntrances {
            total: entered.len() + view.program_prints.len(),
            words: entered.iter().filter(|(_, words)| *words).count(),
        }),
        ..ReferenceFingerprint::default()
    }
}

/// Frame-pair sampling parameters for `reference_drift` (pair spacing, cap, measure width,
/// 1/12 s pair gap) and minimum readable text height (2% of frame height).
const PAIR_SPACING: f64 = 0.5;
const MAX_PAIRS: f64 = 120.0;
const MEASURE_WIDTH: u32 = 640;
const PAIR_GAP: f64 = 1.0 / 12.0;
const READABLE_TEXT: f64 = 0.02;

/// The `[a, b]` frame times reference_drift measures in a scene `duration` seconds long
/// (`pairTimes`).
fn pair_times(duration: f64) -> Vec<(f64, f64)> {
    let spacing = PAIR_SPACING.max(duration / MAX_PAIRS);
    let ms = |t: f64| (t * 1000.0).round() / 1000.0;
    let mut pairs = Vec::new();
    let mut time = 0.25;
    while time + PAIR_GAP < duration {
        pairs.push((ms(time), ms(time + PAIR_GAP)));
        time += spacing;
    }
    pairs
}

/// Measures rendered motion across pairs of frames 1/12 s apart every
/// half second (at most 120, at most 640 px wide), flow within each pair from the measure helper
/// (no cuts: a render check knows none), and text alone on a plain frame on each pair's first
/// frame (a reading text shown there, the frame a plain background). Leaves `render` as it is
/// when the frames or the helper fail.
fn measure_render_motion(
    view: &CheckView,
    provider: &CachedFrameProvider<'_>,
    reader: &dyn crate::flow::FlowReader,
    render: &mut ReferenceFingerprint,
) {
    let pairs = pair_times(view.duration);
    let (w, h) = scaled_dims(view, MEASURE_WIDTH);
    let Some(mut session) = (!pairs.is_empty()).then(|| reader.session(w, h)).flatten() else {
        return;
    };
    let req = RenderFrameRequest {
        width: w,
        height: h,
        ..RenderFrameRequest::default()
    };
    let texts = view.reading_texts();
    let readable_min = READABLE_TEXT * view.height;
    let text_at = |t: f64| {
        let Some(index) = (0..view.times.len()).min_by(|&a, &b| {
            (view.times[a] - t)
                .abs()
                .total_cmp(&(view.times[b] - t).abs())
        }) else {
            return false;
        };
        texts.iter().any(|item| {
            let letters = item.text.as_deref().unwrap_or("");
            let scale = item.samples.scale.get(index).copied().unwrap_or(1.0) as f64;
            item.samples.opacity.get(index).is_some_and(|o| *o >= 0.5)
                && letters.chars().filter(|c| c.is_alphanumeric()).count() >= 2
                && item.font_size.unwrap_or(0.0) * scale >= readable_min
        }) || letters_near(view, t).is_some_and(|size| size >= READABLE_TEXT)
    };
    let mut text_only = 0usize;
    for &(a, b) in &pairs {
        let (Ok(first), Ok(second)) = (
            provider.render_once(&view.scene_id, a, &req),
            provider.render_once(&view.scene_id, b, &req),
        ) else {
            return;
        };
        if text_at(a) && crate::flow::plain_frame(&first.pixels, w as usize, h as usize, false) {
            text_only += 1;
        }
        if !session.pair(&first.pixels, &second.pixels) {
            break;
        }
    }
    let Some(flows) = session.finish() else {
        return;
    };
    let measured: Vec<crate::flow::FlowPair> = pairs
        .iter()
        .zip(&flows)
        .filter_map(|(&(a, b), flow)| {
            let grid = flow.as_ref()?;
            Some(crate::flow::pair_motion(
                grid,
                (f64::from(w), f64::from(h)),
                b,
                b - a,
            ))
        })
        .collect();
    let (motion, camera, _) = crate::flow::flow_facts(&measured, &[]);
    let share = text_only as f64 / pairs.len() as f64;
    render.only_share = Some((share * 100.0 + 0.5).floor() / 100.0);
    render.still_share = motion.map(|m| m.still_share);
    render.longest_still = motion.map(|m| m.longest_still.seconds);
    render.camera_moving = camera.map(|c| c.moving);
}

/// One row of the render against its references.
struct DriftRow {
    line: String,
    off: bool,
    /// A text row drives the warning on its own; the others only advise.
    drives: bool,
}

/// compareFingerprints' rows a side measured, in its order: text on screen, big type and text
/// alone on a plain frame (they drive), then advice: camera still, camera moving, text entrances
/// word by word (with 3 or more entrances on a side), cuts in motion and the longest still hold.
/// A share is off past the references' range by SHARE_MARGIN. (Its nearest reference shot needs
/// Vision feature prints, which kino does not measure natively.)
fn drift_rows(render: &ReferenceFingerprint, refs: &[&ReferenceFingerprint]) -> Vec<DriftRow> {
    let percent = |value: f64| format!("{}%", (value * 100.0).round() as i64);
    let words = |fp: &ReferenceFingerprint| {
        fp.entrances
            .filter(|e| e.total >= 3)
            .map(|e| e.words as f64 / e.total as f64)
    };
    let range = |pick: &dyn Fn(&ReferenceFingerprint) -> Option<f64>| {
        let values: Vec<f64> = refs
            .iter()
            .filter_map(|fp| pick(fp))
            .filter(|v| v.is_finite())
            .collect();
        (!values.is_empty()).then(|| {
            (
                values.iter().copied().fold(f64::INFINITY, f64::min),
                values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            )
        })
    };
    // Text alone on a plain frame (no picture): off at over twice the references' highest share,
    // and more than SHARE_MARGIN over it (an end card is text alone too).
    let text_only = render
        .only_share
        .filter(|v| v.is_finite())
        .zip(range(&|fp| fp.only_share));
    let mut rows = Vec::new();
    let share_row = |rows: &mut Vec<DriftRow>,
                     label: &str,
                     pick: &dyn Fn(&ReferenceFingerprint) -> Option<f64>,
                     drives| {
        let (Some(value), Some((low, high))) =
            (pick(render).filter(|v| v.is_finite()), range(pick))
        else {
            return;
        };
        let off = value > high + SHARE_MARGIN || value < low - SHARE_MARGIN;
        let span = if low == high {
            format!("reference {}", percent(low))
        } else {
            format!("references {} to {}", percent(low), percent(high))
        };
        rows.push(DriftRow {
            line: format!("{label} {} ({span})", percent(value)),
            off,
            drives,
        });
    };
    share_row(&mut rows, "text on screen", &|fp| fp.text_share, true);
    share_row(&mut rows, "big type on screen", &|fp| fp.big_share, true);
    if let Some((only, (low, high))) = text_only {
        let span = if low == high {
            format!("reference {}", percent(low))
        } else {
            format!("references {} to {}", percent(low), percent(high))
        };
        rows.push(DriftRow {
            line: format!(
                "text alone on a plain frame {} ({span}; twice is off)",
                percent(only)
            ),
            off: only > 2.0 * high && only - high > SHARE_MARGIN,
            drives: true,
        });
    }
    share_row(&mut rows, "camera still", &|fp| fp.still_share, false);
    share_row(&mut rows, "camera moving", &|fp| fp.camera_moving, false);
    share_row(&mut rows, "text entrances word by word", &words, false);
    // How shots hand off: cuts that land while the picture moves (a render check knows no cuts,
    // so it shows when the render's own measure has them).
    share_row(&mut rows, "cuts in motion", &|fp| fp.cuts_in_motion, false);
    // The longest stretch the picture holds still: off only when it is much longer than the
    // references' longest (half again, plus half a second).
    if let (Some(hold), Some((low, high))) = (
        render.longest_still.filter(|v| v.is_finite()),
        range(&|fp| fp.longest_still),
    ) {
        let span = if low == high {
            format!("reference {low} s")
        } else {
            format!("references {low} to {high} s")
        };
        rows.push(DriftRow {
            line: format!("longest still hold {hold} s ({span})"),
            off: hold > high * 1.5 + 0.5,
            drives: false,
        });
    }
    rows
}

pub fn check_reference_range(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    provider: &CachedFrameProvider<'_>,
) -> Vec<Finding> {
    let brights: Vec<f64> = ctx
        .range_refs
        .iter()
        .filter_map(|r| r.fingerprint.as_ref()?.brightness)
        .collect();
    // A reference saved for one part of the film has only the measures of that part.
    let measured = |r: &&ReferenceSpec| r.fingerprint.is_some();
    if ctx.range_refs.iter().filter(measured).count() < RANGE_REFS || view.duration <= 0.0 {
        return Vec::new();
    }
    let looks = brights.len() >= RANGE_REFS;
    let names = ctx
        .range_refs
        .iter()
        .filter(measured)
        .map(|r| r.id.as_str())
        .collect::<Vec<_>>()
        .join(", ");

    let spacing = RANGE_STEP.max(view.duration / RANGE_FRAMES as f64);
    let mut times = Vec::new();
    let mut t = 0.25;
    while t < view.duration {
        times.push((t * 1000.0).round() / 1000.0);
        t += spacing;
    }
    if times.is_empty() {
        times.push(view.duration * 0.5);
    }
    if !looks {
        times.clear();
    }

    let (w, h) = scaled_dims(view, MOTION_WIDTH);
    let req = RenderFrameRequest {
        width: w,
        height: h,
        ..RenderFrameRequest::default()
    };
    let frames: Vec<(f64, RgbaFrame)> = times
        .into_iter()
        .filter_map(|tm| {
            provider
                .render_with_options(&view.scene_id, tm, &req)
                .ok()
                .map(|f| (tm, f))
        })
        .collect();

    let mut findings = Vec::new();
    // With no frame rendered, the picture rows have nothing to read; the text and voice rows
    // still speak, as the original.
    if !frames.is_empty() {
        picture_rows(view, ctx, (&brights, &names), &frames, &mut findings);
    }

    // 3. Text entrances per 10 s: one per text layer shown (the original's readingTexts).
    let ref_text_rates: Vec<f64> = ctx
        .range_refs
        .iter()
        .filter_map(|r| r.fingerprint.as_ref()?.text_entrances_per_10s)
        .filter(|rate| rate.is_finite())
        .collect();
    if !ref_text_rates.is_empty() {
        let near = crate::rules::reference_voice::near;
        let texts = view.reading_texts().len() + view.program_prints.len();
        let texts = texts as f64 / view.duration * 10.0;
        let low = ref_text_rates.iter().copied().fold(f64::INFINITY, f64::min);
        let high = ref_text_rates
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        if texts > high + TEXT_MARGIN || texts < low - TEXT_MARGIN {
            let span = if low == high {
                format!("{}", near(low))
            } else {
                format!("{} to {}", near(low), near(high))
            };
            let scene = &view.scene_name;
            let waive =
                format!("waive_check {{code:\"reference_range\", target:\"{scene}\", reason}}");
            let how = if texts > high {
                "Fold texts together or drop the ones the picture already says"
            } else {
                "Add the words the story needs"
            };
            findings.push(
                Finding::new(
                    "reference_range",
                    Severity::Warn,
                    format!(
                        "{scene} brings in {} texts per 10 s; its saved references ({names}) bring in {span}.",
                        near(texts)
                    ),
                )
                .with_measured(
                    format!("{} text entrances per 10 s", near(texts)),
                    format!("{span} per 10 s, as your references"),
                )
                .with_fix(FixSpec::hint(format!("{how}, or keep the count: {waive}."))),
            );
        }
    }

    // 4. A voice before the loudest change of the music.
    findings.extend(crate::rules::reference_voice::voice_row(view, ctx));
    findings
}

/// reference_range's brightness and contrast rows, on the rendered `frames`.
fn picture_rows(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    (brights, names): (&[f64], &str),
    frames: &[(f64, RgbaFrame)],
    findings: &mut Vec<Finding>,
) {
    // 1. Brightness & dark share
    let mut levels: Vec<f64> = frames
        .iter()
        .map(|(_, f)| brightness(f, None) / 255.0)
        .collect();
    let dark_share =
        levels.iter().filter(|&&l| l < DARK_LEVEL).count() as f64 / levels.len() as f64;
    levels.sort_by(f64::total_cmp);
    let median = levels[levels.len() / 2];

    let b_low = brights.iter().copied().fold(f64::INFINITY, f64::min);
    let b_high = brights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let darks: Vec<f64> = ctx
        .range_refs
        .iter()
        .filter_map(|r| r.fingerprint.as_ref()?.dark_share)
        .collect();
    let off_light = median < b_low - LEVEL_MARGIN || median > b_high + LEVEL_MARGIN;
    let off_dark = if darks.len() >= RANGE_REFS {
        let d_low = darks.iter().copied().fold(f64::INFINITY, f64::min);
        let d_high = darks.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        dark_share > d_high + SHARE_MARGIN || dark_share < d_low - SHARE_MARGIN
    } else {
        false
    };
    if off_light || off_dark {
        let lower = median < b_low || off_dark && dark_share > 0.5;
        let higher = median > b_high;
        let word = if lower && !higher {
            "darker than"
        } else if higher && !lower {
            "brighter than"
        } else {
            "lit differently from"
        };
        findings.push(
            Finding::new(
                "reference_range",
                Severity::Warn,
                format!(
                    "\"{}\" is {word} its saved references ({names}): median brightness {} of 255 against {} to {}.",
                    view.scene_name,
                    (median * 255.0).round() as i32,
                    (b_low * 255.0).round() as i32,
                    (b_high * 255.0).round() as i32
                ),
            )
            .with_span(0.0, sec(view.duration))
            .with_measured(
                format!(
                    "median brightness {} of 255; under 38 for {}% of the video",
                    (median * 255.0).round() as i32,
                    (dark_share * 100.0).round() as i32
                ),
                format!(
                    "inside your {} saved references: {} to {}",
                    brights.len(),
                    (b_low * 255.0).round() as i32,
                    (b_high * 255.0).round() as i32
                ),
            )
            .with_fix(FixSpec::MatchReferences {
                lower: higher && !lower,
                auto: !(higher && !lower),
                text: "Match exposure toward your saved references (match_references or lift_dark).".to_string(),
            }),
        );
    }

    // 2. Contrast
    let ref_contrasts: Vec<f64> = ctx
        .range_refs
        .iter()
        .filter_map(|r| r.fingerprint.as_ref()?.contrast)
        .collect();
    if ref_contrasts.len() >= RANGE_REFS {
        let mut cvals: Vec<f64> = frames.iter().map(|(_, f)| frame_contrast(f)).collect();
        cvals.sort_by(f64::total_cmp);
        let ours = cvals[cvals.len() / 2];
        let c_low = ref_contrasts.iter().copied().fold(f64::INFINITY, f64::min);
        let c_high = ref_contrasts
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        let less = ours < c_low && c_low - ours >= CONTRAST_GAP && c_low >= ours * CONTRAST_RATIO;
        let more =
            ours > c_high && ours - c_high >= CONTRAST_GAP && ours >= c_high * CONTRAST_RATIO;
        if less || more {
            findings.push(
                Finding::new(
                    "reference_range",
                    Severity::Warn,
                    format!(
                        "\"{}\" has {} contrast than its saved references ({names}): {ours} against {c_low} to {c_high}.",
                        view.scene_name,
                        if less { "less" } else { "more" }
                    ),
                )
                .with_measured(
                    format!("median contrast {ours}"),
                    format!("inside your {} saved references: {c_low} to {c_high}", ref_contrasts.len()),
                )
                .with_fix(FixSpec::hint("Adjust color-grade contrast one step toward the saved references' range.")),
            );
        }
    }
}

/// The notes reference_range leaves where it runs (the original's `ctx.note`): references whose
/// voice is still being measured.
pub fn reference_range_notes(view: &CheckView, ctx: &CheckContext<'_>) -> Option<String> {
    let brights = ctx
        .range_refs
        .iter()
        .filter(|r| r.fingerprint.as_ref().and_then(|f| f.brightness).is_some())
        .count();
    if brights < RANGE_REFS || view.duration <= 0.0 {
        return None;
    }
    crate::rules::reference_voice::voice_pending_note(view, ctx)
}
