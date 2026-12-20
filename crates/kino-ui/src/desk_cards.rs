//! Cached 2x Retina borderless artwork and flipbook frame slicer for the crafting stage.
//!
//! Renders real media directly on the stage with zero React-style card wrappers or outline
//! borders:
//! - Horizontal reference strips (`1xN`) and 2D contact sheets (`4x3`, `3x2`, `6xN`, etc.) are
//!   auto-sliced into individual full-frame `RotatedCard` textures, with all-black fade frames
//!   and flat blank trailing cells skipped, ready for smooth looping flipbook playback.
//! - Transparent cutouts (like macOS app icons) preserve their alpha silhouette with a soft
//!   grounded silhouette shadow.
//! - Single stills and captures render at their true natural aspect ratio without over-upscaling.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use tiny_skia::{
    FillRule, FilterQuality, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Transform,
};

/// Render scale factor for crisp Retina output on macOS displays.
const CARD_SCALE: f32 = 2.0;
/// Maximum number of pre-rendered single textures kept in the thread-local LRU cache.
const MAX_CARD_CACHE: usize = 32;
/// Maximum number of pre-sliced flipbook decks kept in the thread-local LRU cache.
const MAX_FLIPBOOK_CACHE: usize = 8;
/// Maximum number of decoded source bitmaps kept in memory.
const MAX_SRC_CACHE: usize = 16;
/// Maximum number of frames retained per flipbook deck (keeps GPU memory bounded).
const MAX_FLIPBOOK_FRAMES: usize = 12;
/// Minimum natural dimension (in px) for a standalone picture to be shown on the stage.
const MIN_STAGE_PICTURE_DIM: u32 = 96;
/// Maximum upscale multiplier over natural pixels for opaque single stills (prevents pixel blur).
const MAX_STILL_UPSCALE: f32 = 1.5;

/// A cached softly-shadowed media texture together with its logical bounding box (including
/// soft shadow margin) so callers can place it cleanly centered on the stage.
#[derive(Clone)]
pub(crate) struct RotatedCard {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
    /// Horizontal offset from the artwork's top-left corner to the texture's top-left.
    pub pad_x: f32,
    /// Vertical offset from the artwork's top-left corner to the texture's top-left.
    pub pad_y: f32,
}

/// Pre-sliced, black-frame-filtered flipbook deck ready for zero-decode looping playback.
#[derive(Clone)]
pub(crate) struct FlipbookDeck {
    pub frames: Vec<RotatedCard>,
    /// Clearest, highest-contrast frame for idle rest, pause/hold, or Reduce Motion.
    pub best_index: usize,
    /// Logical unpadded width of each frame in the deck.
    pub frame_w: f32,
    /// Logical unpadded height of each frame in the deck.
    pub frame_h: f32,
}

/// Detected tile grid for a horizontal reference strip or 2D contact sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SheetLayout {
    pub cols: usize,
    pub rows: usize,
    /// Optional top label/caption bar height (in source pixels) above each row (e.g. `22px`).
    pub label_band_px: u32,
    /// Inner seam/divider trim (in source pixels) per tile edge.
    pub seam_px: u32,
}

struct CachedSource {
    path: String,
    len: u64,
    modified: Option<SystemTime>,
    rgba: Arc<RgbaImage>,
}

struct CachedCard {
    key: String,
    card: RotatedCard,
}

struct CachedDeck {
    key: String,
    deck: FlipbookDeck,
}

thread_local! {
    static SRC_CACHE: RefCell<VecDeque<CachedSource>> = const { RefCell::new(VecDeque::new()) };
    static CARD_CACHE: RefCell<VecDeque<CachedCard>> = const { RefCell::new(VecDeque::new()) };
    static DECK_CACHE: RefCell<VecDeque<CachedDeck>> = const { RefCell::new(VecDeque::new()) };
}

fn load_source_rgba(path: &str) -> Option<(Arc<RgbaImage>, u64, Option<SystemTime>)> {
    let p = Path::new(path);
    let meta = std::fs::metadata(p).ok().filter(|m| m.is_file())?;
    let len = meta.len();
    let modified = meta.modified().ok();
    if let Some(hit) = SRC_CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|c| c.path == path && c.len == len && c.modified == modified)
            .map(|c| Arc::clone(&c.rgba))
    }) {
        return Some((hit, len, modified));
    }
    let decoded = image::open(p).ok()?.to_rgba8();
    let rgba = Arc::new(decoded);
    SRC_CACHE.with(|cache| {
        let mut q = cache.borrow_mut();
        q.retain(|c| c.path != path);
        q.push_back(CachedSource {
            path: path.to_string(),
            len,
            modified,
            rgba: Arc::clone(&rgba),
        });
        while q.len() > MAX_SRC_CACHE {
            q.pop_front();
        }
    });
    Some((rgba, len, modified))
}

fn card_cache_get(key: &str) -> Option<RotatedCard> {
    CARD_CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|c| c.key == key)
            .map(|c| c.card.clone())
    })
}

fn card_cache_put(key: String, card: RotatedCard) {
    CARD_CACHE.with(|cache| {
        let mut q = cache.borrow_mut();
        q.retain(|c| c.key != key);
        q.push_back(CachedCard { key, card });
        while q.len() > MAX_CARD_CACHE {
            q.pop_front();
        }
    });
}

fn deck_cache_get(key: &str) -> Option<FlipbookDeck> {
    DECK_CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|c| c.key == key)
            .map(|c| c.deck.clone())
    })
}

fn deck_cache_put(key: String, deck: FlipbookDeck) {
    DECK_CACHE.with(|cache| {
        let mut q = cache.borrow_mut();
        q.retain(|c| c.key != key);
        q.push_back(CachedDeck { key, deck });
        while q.len() > MAX_FLIPBOOK_CACHE {
            q.pop_front();
        }
    });
}

/// Returns whether a picture file is suitable for the single-focus stage:
/// rejects tiny low-resolution sprites/favicons (< 96px) and unreadable files.
pub(crate) fn picture_eligible_for_stage(path: &str) -> bool {
    let Some((src, _, _)) = load_source_rgba(path) else {
        return false;
    };
    let w = src.width();
    let h = src.height();
    // Always allow horizontal strips/sheets even if row height is compact (e.g. 135px).
    if detect_sheet_layout(&src, path, false).is_some() {
        return w >= MIN_STAGE_PICTURE_DIM && h >= 48;
    }
    w >= MIN_STAGE_PICTURE_DIM && h >= MIN_STAGE_PICTURE_DIM
}

/// Detects images with transparent corners (such as macOS app icons or alpha cutouts) so they
/// float directly on the stage with a silhouette shadow instead of a rectangular frame.
pub(crate) fn has_transparent_corners(img: &RgbaImage) -> bool {
    let w = img.width();
    let h = img.height();
    if w < 4 || h < 4 {
        return false;
    }
    let corners = [
        img.get_pixel(1, 1)[3],
        img.get_pixel(w - 2, 1)[3],
        img.get_pixel(1, h - 2)[3],
        img.get_pixel(w - 2, h - 2)[3],
    ];
    corners.iter().filter(|&&a| a < 235).count() >= 2
}

/// Detects whether an image is a horizontal reference strip (`1xN`) or a 2D contact sheet
/// (`4x3`, `3x2`, `6xN`, etc.) that should be sliced into individual frames.
///
/// Only slices wide horizontal strips when `is_reference` is true, when the filename explicitly
/// indicates a strip/sheet, or when the aspect ratio is unmistakably strip-wide (`>= 5.2:1`,
/// e.g. `1440x135`), so normal wide banners like `banner.png` (`1280x320`, `4:1`) stay whole.
pub(crate) fn detect_sheet_layout(
    src: &RgbaImage,
    path: &str,
    is_reference: bool,
) -> Option<SheetLayout> {
    if has_transparent_corners(src) {
        return None;
    }
    let w = src.width();
    let h = src.height();
    if w < 160 || h < 48 {
        return None;
    }

    let lower = path.to_ascii_lowercase();
    let path_hint = [
        "sheet",
        "contact",
        "strip",
        "frames",
        "grid",
        "storyboard",
        "thumbs",
    ]
    .iter()
    .any(|kw| lower.contains(kw));

    // 1. Horizontal reference strip (`1xN`, e.g. `1440 x 135` 6-frame strip).
    let aspect = w as f32 / h as f32;
    if (is_reference && aspect >= 2.6) || (path_hint && aspect >= 2.6) || aspect >= 5.2 {
        let ideal = (h as f32 * (16.0 / 9.0)).max(1.0);
        let cols = (w as f32 / ideal).round() as usize;
        let cols = cols.clamp(2, MAX_FLIPBOOK_FRAMES);
        let tile_w = w / cols as u32;
        return Some(SheetLayout {
            cols,
            rows: 1,
            label_band_px: 0,
            seam_px: if tile_w > 40 { 2 } else { 0 },
        });
    }

    // 2. Exact kino footage scan sheet (`4x3` of `320x180` = `1280x540`).
    if w == 1280 && h == 540 {
        return Some(SheetLayout {
            cols: 4,
            rows: 3,
            label_band_px: 0,
            seam_px: 2,
        });
    }

    // 3. Exact kino multi-row reference sheet (`6` tiles wide, `22px` dark label band per row).
    if w >= 600 && h >= 180 && w.is_multiple_of(6) {
        let tile_w = w / 6;
        let est_tile_h = (tile_w as f32 * 9.0 / 16.0).round() as u32;
        if est_tile_h >= 48 {
            let row_h = est_tile_h + 22;
            for rows in 2..=6usize {
                let expected_h = row_h * rows as u32;
                if expected_h.abs_diff(h) <= (rows as u32 * 3) && has_uniform_top_band(src, 18) {
                    return Some(SheetLayout {
                        cols: 6,
                        rows,
                        label_band_px: 22,
                        seam_px: 2,
                    });
                }
            }
        }
    }

    // 4. General 2D contact sheets (either path-hinted or confirmed by uniform grid seams).
    let candidates: [(usize, usize); 7] = [(4, 3), (4, 2), (3, 3), (3, 2), (2, 2), (5, 3), (6, 2)];

    for (cols, rows) in candidates {
        let tile_w = w / cols as u32;
        let tile_h = h / rows as u32;
        if tile_w < 80 || tile_h < 50 {
            continue;
        }
        let tile_aspect = tile_w as f32 / tile_h as f32;
        if !(0.95..=2.35).contains(&tile_aspect) {
            continue;
        }
        if has_grid_seams(src, cols, rows) {
            return Some(SheetLayout {
                cols,
                rows,
                label_band_px: 0,
                seam_px: 3,
            });
        }
        if (is_reference || path_hint) && (1.25..=2.05).contains(&tile_aspect) {
            return Some(SheetLayout {
                cols,
                rows,
                label_band_px: 0,
                seam_px: 2,
            });
        }
    }

    None
}

fn pixel_luma(rgba: &[u8; 4]) -> f32 {
    (0.2126 * f32::from(rgba[0]) + 0.7152 * f32::from(rgba[1]) + 0.0722 * f32::from(rgba[2]))
        / 255.0
}

fn has_uniform_top_band(src: &RgbaImage, band_h: u32) -> bool {
    let w = src.width();
    let h = src.height().min(band_h);
    if w < 16 || h < 6 {
        return false;
    }
    let step_x = (w / 48).max(1);
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut n = 0u64;
    for y in (1..h).step_by(3) {
        for x in (0..w).step_by(step_x as usize) {
            let l = f64::from(pixel_luma(&src.get_pixel(x, y).0));
            sum += l;
            sum_sq += l * l;
            n += 1;
        }
    }
    if n == 0 {
        return false;
    }
    let mean = sum / n as f64;
    let std = ((sum_sq / n as f64) - mean * mean).max(0.0).sqrt();
    mean < 0.24 && std < 0.14
}

/// Checks whether an image has uniform dark or light divider seams along the interior boundaries
/// of a `cols x rows` grid while the tile interiors contain real visual contrast.
fn has_grid_seams(src: &RgbaImage, cols: usize, rows: usize) -> bool {
    let w = src.width();
    let h = src.height();
    let tile_w = w / cols as u32;
    let tile_h = h / rows as u32;
    if tile_w < 80 || tile_h < 50 {
        return false;
    }

    let mut seam_sum = 0.0_f64;
    let mut seam_sq = 0.0_f64;
    let mut seam_n = 0u64;
    let step_y = (h / 60).max(1);
    for c in 1..cols {
        let x = (c as u32 * tile_w).min(w - 1);
        for y in (0..h).step_by(step_y as usize) {
            let l = f64::from(pixel_luma(&src.get_pixel(x, y).0));
            seam_sum += l;
            seam_sq += l * l;
            seam_n += 1;
        }
    }
    let step_x = (w / 60).max(1);
    for r in 1..rows {
        let y = (r as u32 * tile_h).min(h - 1);
        for x in (0..w).step_by(step_x as usize) {
            let l = f64::from(pixel_luma(&src.get_pixel(x, y).0));
            seam_sum += l;
            seam_sq += l * l;
            seam_n += 1;
        }
    }
    if seam_n < 16 {
        return false;
    }
    let seam_mean = seam_sum / seam_n as f64;
    let seam_std = ((seam_sq / seam_n as f64) - seam_mean * seam_mean)
        .max(0.0)
        .sqrt();
    let uniform_border_color = seam_mean < 0.16 || seam_mean > 0.85;
    if !uniform_border_color || seam_std > 0.055 {
        return false;
    }

    // Confirm the interiors actually have rich image contrast (not a flat solid color).
    let (int_mean, int_std) = region_luma_stats(src, 0, 0, w, h);
    int_std > 0.08 && (int_mean - seam_mean as f32).abs() > 0.04
}

/// Computes `(mean_luma, std_luma)` in `[0.0, 1.0]` on the inner 80% of a sub-rectangle.
fn region_luma_stats(src: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> (f32, f32) {
    let pad_x = (w / 10).min(w.saturating_sub(1) / 2);
    let pad_y = (h / 10).min(h.saturating_sub(1) / 2);
    let x0 = x + pad_x;
    let y0 = y + pad_y;
    let x1 = (x + w).saturating_sub(pad_x).max(x0 + 1).min(src.width());
    let y1 = (y + h).saturating_sub(pad_y).max(y0 + 1).min(src.height());
    let step_x = ((x1 - x0) / 24).max(1);
    let step_y = ((y1 - y0) / 16).max(1);
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut n = 0u64;
    for py in (y0..y1).step_by(step_y as usize) {
        for px in (x0..x1).step_by(step_x as usize) {
            let l = f64::from(pixel_luma(&src.get_pixel(px, py).0));
            sum += l;
            sum_sq += l * l;
            n += 1;
        }
    }
    if n == 0 {
        return (0.0, 0.0);
    }
    let mean = sum / n as f64;
    let std = ((sum_sq / n as f64) - mean * mean).max(0.0).sqrt();
    (mean as f32, std as f32)
}

/// Extracts all non-black, non-blank frames from a detected strip or 2D contact sheet,
/// returning `(frames, best_index)`. Always returns at least 1 frame as fallback.
pub(crate) fn extract_sheet_frames(
    src: &RgbaImage,
    layout: SheetLayout,
) -> (Vec<RgbaImage>, usize) {
    let sw = src.width().max(1);
    let sh = src.height().max(1);
    let tile_w = (sw / layout.cols.max(1) as u32).max(1);
    let row_h = (sh / layout.rows.max(1) as u32).max(1);

    struct Candidate {
        img: RgbaImage,
        mean: f32,
        std: f32,
        score: f32,
    }

    let mut all: Vec<Candidate> = Vec::new();
    for r in 0..layout.rows {
        let row_y = (r as u32 * row_h).min(sh.saturating_sub(1));
        let top_trim = layout.label_band_px.min(row_h.saturating_sub(8));
        let cell_y = (row_y + top_trim + layout.seam_px).min(sh.saturating_sub(1));
        let cell_h = row_h
            .saturating_sub(top_trim + layout.seam_px * 2)
            .max(1)
            .min(sh - cell_y);

        for c in 0..layout.cols {
            if all.len() >= MAX_FLIPBOOK_FRAMES * 2 {
                break;
            }
            let col_x = (c as u32 * tile_w).min(sw.saturating_sub(1));
            let cell_x = (col_x + layout.seam_px).min(sw.saturating_sub(1));
            let cell_w = tile_w
                .saturating_sub(layout.seam_px * 2)
                .max(1)
                .min(sw - cell_x);

            let (mean, std) = region_luma_stats(src, cell_x, cell_y, cell_w, cell_h);
            let score = mean.min(0.60) + std * 2.0;
            let tile = image::imageops::crop_imm(src, cell_x, cell_y, cell_w, cell_h).to_image();
            all.push(Candidate {
                img: tile,
                mean,
                std,
                score,
            });
        }
    }

    if all.is_empty() {
        return (vec![src.clone()], 0);
    }

    // Filter out all-black fade frames and empty flat trailing cells.
    let mut kept: Vec<Candidate> = all
        .iter()
        .filter(|c| !(c.mean < 0.055 && c.std < 0.035) && c.std >= 0.015)
        .map(|c| Candidate {
            img: c.img.clone(),
            mean: c.mean,
            std: c.std,
            score: c.score,
        })
        .collect();

    if kept.is_empty() {
        // Fallback: keep the single brightest / highest-contrast frame so we never show blank.
        let best = all
            .into_iter()
            .max_by(|a, b| a.score.total_cmp(&b.score))
            .expect("all non-empty");
        return (vec![best.img], 0);
    }

    // Evenly subsample if a large sheet produced more than `MAX_FLIPBOOK_FRAMES` surviving frames.
    if kept.len() > MAX_FLIPBOOK_FRAMES {
        let total = kept.len();
        kept = (0..MAX_FLIPBOOK_FRAMES)
            .map(|i| {
                let idx = i * total / MAX_FLIPBOOK_FRAMES;
                Candidate {
                    img: kept[idx].img.clone(),
                    mean: kept[idx].mean,
                    std: kept[idx].std,
                    score: kept[idx].score,
                }
            })
            .collect();
    }

    let best_index = kept
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.score.total_cmp(&b.score))
        .map(|(i, _)| i)
        .unwrap_or(0);

    let frames = kept.into_iter().map(|c| c.img).collect();
    (frames, best_index)
}

/// Converts a premultiplied `tiny_skia::Pixmap` to a straight-alpha BGRA `gpui::RenderImage`.
fn pixmap_to_render_image(pixmap: &Pixmap) -> Option<Arc<RenderImage>> {
    let w = pixmap.width();
    let h = pixmap.height();
    let src = pixmap.data();
    let mut bgra = vec![0u8; src.len()];
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(bgra.as_chunks_mut::<4>().0)
    {
        let a = s[3];
        if a == 0 {
            d.fill(0);
        } else if a == 255 {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        } else {
            let a_u16 = u16::from(a);
            let r = ((u16::from(s[0]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
            let g = ((u16::from(s[1]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
            let b = ((u16::from(s[2]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
            d[0] = b;
            d[1] = g;
            d[2] = r;
            d[3] = a;
        }
    }
    let buf = RgbaImage::from_raw(w, h, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(buf)])))
}

fn rgba_to_premul_pixmap(img: &RgbaImage) -> Option<Pixmap> {
    let mut pix = Pixmap::new(img.width(), img.height())?;
    let src = img.as_raw();
    let dst = pix.data_mut();
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0)
    {
        let a = u16::from(s[3]);
        d[0] = ((u16::from(s[0]) * a + 127) / 255) as u8;
        d[1] = ((u16::from(s[1]) * a + 127) / 255) as u8;
        d[2] = ((u16::from(s[2]) * a + 127) / 255) as u8;
        d[3] = s[3];
    }
    Some(pix)
}

/// Builds a monochrome tinted silhouette pixmap from an image's alpha channel for soft cast
/// shadows behind transparent cutouts and app icons.
fn alpha_silhouette_pixmap(img: &RgbaImage, r: u8, g: u8, b: u8, opacity: f32) -> Option<Pixmap> {
    let mut pix = Pixmap::new(img.width(), img.height())?;
    let src = img.as_raw();
    let dst = pix.data_mut();
    let op = opacity.clamp(0.0, 1.0);
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0)
    {
        let a = ((f32::from(s[3]) * op).round().clamp(0.0, 255.0)) as u8;
        let a_u16 = u16::from(a);
        d[0] = ((u16::from(r) * a_u16 + 127) / 255) as u8;
        d[1] = ((u16::from(g) * a_u16 + 127) / 255) as u8;
        d[2] = ((u16::from(b) * a_u16 + 127) / 255) as u8;
        d[3] = a;
    }
    Some(pix)
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    if r > 0.0 {
        pb.quad_to(x + w, y, x + w, y + r);
    }
    pb.line_to(x + w, y + h - r);
    if r > 0.0 {
        pb.quad_to(x + w, y + h, x + w - r, y + h);
    }
    pb.line_to(x + r, y + h);
    if r > 0.0 {
        pb.quad_to(x, y + h, x, y + h - r);
    }
    pb.line_to(x, y + r);
    if r > 0.0 {
        pb.quad_to(x, y, x + r, y);
    }
    pb.close();
    pb.finish()
}

/// Renders one borderless, softly-shadowed frame from an RGBA image at `(logical_w, logical_h)`.
fn rasterize_frame(
    src: &RgbaImage,
    logical_w: f32,
    logical_h: f32,
    corner_radius: f32,
    dark: bool,
    shadow_strength: f32,
) -> Option<RotatedCard> {
    let lw = logical_w.round().max(16.0);
    let lh = logical_h.round().max(16.0);
    let shadow_pad = if shadow_strength > 0.01 { 26.0 } else { 4.0 };
    let out_lw = (lw + shadow_pad * 2.0).ceil();
    let out_lh = (lh + shadow_pad * 2.0).ceil();
    let pad_x = (out_lw - lw) * 0.5;
    let pad_y = (out_lh - lh) * 0.5;

    let card_w_px = (lw * CARD_SCALE).round().max(1.0) as u32;
    let card_h_px = (lh * CARD_SCALE).round().max(1.0) as u32;
    let out_w_px = (out_lw * CARD_SCALE).round().max(1.0) as u32;
    let out_h_px = (out_lh * CARD_SCALE).round().max(1.0) as u32;

    let is_cutout = has_transparent_corners(src);
    let resized = image::imageops::resize(
        src,
        card_w_px,
        card_h_px,
        image::imageops::FilterType::CatmullRom,
    );
    let fitted_pix = rgba_to_premul_pixmap(&resized)?;

    let card_pix = if is_cutout {
        fitted_pix
    } else {
        let mut masked = Pixmap::new(card_w_px, card_h_px)?;
        let mut mask = Mask::new(card_w_px, card_h_px)?;
        if let Some(rr) = rounded_rect_path(
            0.0,
            0.0,
            card_w_px as f32,
            card_h_px as f32,
            corner_radius * CARD_SCALE,
        ) {
            mask.fill_path(&rr, FillRule::Winding, true, Transform::identity());
        }
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        };
        masked.draw_pixmap(
            0,
            0,
            fitted_pix.as_ref(),
            &paint,
            Transform::identity(),
            Some(&mask),
        );
        masked
    };

    let mut out = Pixmap::new(out_w_px, out_h_px)?;
    let cx = out_w_px as f32 * 0.5;
    let cy = out_h_px as f32 * 0.5;
    let card_left = cx - card_w_px as f32 * 0.5;
    let card_top = cy - card_h_px as f32 * 0.5;

    let draw_paint = PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..PixmapPaint::default()
    };

    if shadow_strength > 0.01 {
        let base_alpha = if dark {
            0.38 * shadow_strength
        } else {
            0.12 * shadow_strength
        };
        let (sr, sg, sb) = if dark {
            (0u8, 0u8, 0u8)
        } else {
            (18u8, 22u8, 31u8)
        };
        if is_cutout {
            for (scale, dy, weight) in
                [(1.05f32, 14.0, 0.24), (1.025, 9.0, 0.32), (1.01, 4.0, 0.36)]
            {
                if let Some(sil) =
                    alpha_silhouette_pixmap(&resized, sr, sg, sb, base_alpha * weight)
                {
                    let sw = card_w_px as f32 * scale;
                    let sh = card_h_px as f32 * scale;
                    let sx = cx - sw * 0.5;
                    let sy = cy - sh * 0.5 + dy * CARD_SCALE;
                    let xform = Transform::from_scale(scale, scale).post_translate(sx, sy);
                    out.draw_pixmap(0, 0, sil.as_ref(), &draw_paint, xform, None);
                }
            }
        } else {
            for (spread, dy, weight) in [(18.0, 14.0, 0.28), (11.0, 10.0, 0.34), (5.0, 6.0, 0.38)] {
                let sp = spread * CARD_SCALE;
                let sy = dy * CARD_SCALE;
                if let Some(p) = rounded_rect_path(
                    card_left - sp * 0.5,
                    card_top - sp * 0.35 + sy,
                    card_w_px as f32 + sp,
                    card_h_px as f32 + sp * 0.75,
                    (corner_radius + spread * 0.4) * CARD_SCALE,
                ) {
                    let mut spaint = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    let a = (base_alpha * weight * 255.0).round().clamp(1.0, 255.0) as u8;
                    spaint.set_color_rgba8(sr, sg, sb, a);
                    out.fill_path(&p, &spaint, FillRule::Winding, Transform::identity(), None);
                }
            }
        }
    }

    let xform = Transform::from_translate(card_left, card_top);
    out.draw_pixmap(0, 0, card_pix.as_ref(), &draw_paint, xform, None);

    let image = pixmap_to_render_image(&out)?;
    Some(RotatedCard {
        image,
        width: out_lw,
        height: out_lh,
        pad_x,
        pad_y,
    })
}

/// Fits `(aspect)` inside `(max_w, max_h)` while optionally capping upscale against natural size.
fn fit_dimensions(
    natural_w: u32,
    natural_h: u32,
    max_w: f32,
    max_h: f32,
    cap_upscale: Option<f32>,
) -> (f32, f32) {
    let nw = natural_w.max(1) as f32;
    let nh = natural_h.max(1) as f32;
    let aspect = (nw / nh).clamp(0.20, 6.0);
    let mut cap_w = max_w.max(64.0);
    let mut cap_h = max_h.max(64.0);
    if let Some(mult) = cap_upscale {
        cap_w = cap_w.min((nw * mult).max(64.0));
        cap_h = cap_h.min((nh * mult).max(64.0));
    }
    if cap_w / cap_h > aspect {
        let fh = cap_h;
        let fw = (fh * aspect).min(cap_w);
        (fw.round(), fh.round())
    } else {
        let fw = cap_w;
        let fh = (fw / aspect).min(cap_h);
        (fw.round(), fh.round())
    }
}

/// Builds (or retrieves from cache) a `FlipbookDeck` for any reference strip, 2D contact sheet,
/// transparent app icon, or standalone still image.
pub(crate) fn flipbook_deck(
    path: &str,
    is_reference: bool,
    max_w: f32,
    max_h: f32,
    corner_radius: f32,
    dark: bool,
    shadow_strength: f32,
) -> Option<FlipbookDeck> {
    let (src, len, modified) = load_source_rgba(path)?;
    let mtime_secs = modified
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mw = max_w.round().max(64.0) as i32;
    let mh = max_h.round().max(64.0) as i32;
    let cache_key = format!(
        "deck:{path}:{}:{len}:{mtime_secs}:{mw}x{mh}:{}:{}",
        u8::from(is_reference),
        u8::from(dark),
        (shadow_strength * 100.0).round() as i32
    );
    if let Some(hit) = deck_cache_get(&cache_key) {
        return Some(hit);
    }

    if let Some(layout) = detect_sheet_layout(&src, path, is_reference) {
        let (tiles, best_index) = extract_sheet_frames(&src, layout);
        let first = tiles.first()?;
        let (fw, fh) = fit_dimensions(first.width(), first.height(), max_w, max_h, None);
        let mut frames = Vec::with_capacity(tiles.len());
        for tile in &tiles {
            if let Some(card) = rasterize_frame(tile, fw, fh, corner_radius, dark, shadow_strength)
            {
                frames.push(card);
            }
        }
        if frames.is_empty() {
            return None;
        }
        let deck = FlipbookDeck {
            best_index: best_index.min(frames.len() - 1),
            frames,
            frame_w: fw,
            frame_h: fh,
        };
        deck_cache_put(cache_key, deck.clone());
        return Some(deck);
    }

    // Standalone image or transparent app icon cutout.
    let is_cutout = has_transparent_corners(&src);
    let (eff_max_w, eff_max_h, cap_upscale) = if is_cutout {
        // Restrained iconic size for transparent app icons (never bloated across the whole stage).
        let icon_cap = max_w.min(max_h).clamp(96.0, 240.0);
        (icon_cap, icon_cap, Some(1.0))
    } else {
        (max_w, max_h, Some(MAX_STILL_UPSCALE))
    };
    let (fw, fh) = fit_dimensions(src.width(), src.height(), eff_max_w, eff_max_h, cap_upscale);
    let single_key = format!(
        "single:{path}:{len}:{mtime_secs}:{}x{}:{}:{}",
        fw as i32,
        fh as i32,
        u8::from(dark),
        (shadow_strength * 100.0).round() as i32
    );
    let card = if let Some(hit) = card_cache_get(&single_key) {
        hit
    } else {
        let built = rasterize_frame(&src, fw, fh, corner_radius, dark, shadow_strength)?;
        card_cache_put(single_key, built.clone());
        built
    };

    let deck = FlipbookDeck {
        frames: vec![card],
        best_index: 0,
        frame_w: fw,
        frame_h: fh,
    };
    deck_cache_put(cache_key, deck.clone());
    Some(deck)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_strip_with_black_ends() -> RgbaImage {
        // 6 horizontal 16:9 tiles (`240x135` each = `1440x135`): frames 0 and 5 are pure black,
        // frames 1..=4 have bright distinct colors & contrast.
        let tile_w = 240u32;
        let tile_h = 135u32;
        let mut img = RgbaImage::from_pixel(tile_w * 6, tile_h, image::Rgba([0, 0, 0, 255]));
        for tile_idx in 1..5u32 {
            let x0 = tile_idx * tile_w;
            for y in 0..tile_h {
                for x in 0..tile_w {
                    let stripe = if (x + y) % 24 < 12 { 220u8 } else { 70u8 };
                    let r = ((tile_idx * 55) as u8).saturating_add(stripe / 3);
                    img.put_pixel(x0 + x, y, image::Rgba([r, stripe, 180, 255]));
                }
            }
        }
        img
    }

    fn make_4x3_contact_sheet() -> RgbaImage {
        // Exact kino footage scan contact sheet (`1280x540`, 4x3 grid of 320x180 tiles),
        // with the last 2 cells black (unfilled trailing cells).
        let mut img = RgbaImage::from_pixel(1280, 540, image::Rgba([0, 0, 0, 255]));
        for idx in 0..10u32 {
            let col = idx % 4;
            let row = idx / 4;
            let x0 = col * 320;
            let y0 = row * 180;
            for y in 4..176 {
                for x in 4..316 {
                    let v = if ((x + idx * 17) / 16 + y / 16) % 2 == 0 {
                        210u8
                    } else {
                        80u8
                    };
                    img.put_pixel(x0 + x, y0 + y, image::Rgba([v, 140, 200, 255]));
                }
            }
        }
        img
    }

    #[test]
    fn has_transparent_corners_distinguishes_cutout_icons_from_opaque_frames() {
        let mut icon = RgbaImage::from_pixel(128, 128, image::Rgba([0, 0, 0, 0]));
        for y in 20..108 {
            for x in 20..108 {
                icon.put_pixel(x, y, image::Rgba([90, 160, 255, 255]));
            }
        }
        assert!(has_transparent_corners(&icon));

        let frame = RgbaImage::from_pixel(128, 128, image::Rgba([20, 24, 32, 255]));
        assert!(!has_transparent_corners(&frame));
    }

    #[test]
    fn strip_detector_slices_horizontal_strip_and_skips_black_fade_frames() {
        let strip = make_strip_with_black_ends();
        let layout =
            detect_sheet_layout(&strip, "/tmp/ref_strip.jpg", true).expect("strip detected");
        assert_eq!(layout.cols, 6);
        assert_eq!(layout.rows, 1);

        let (frames, best_idx) = extract_sheet_frames(&strip, layout);
        // The 2 pure-black fade tiles at indices 0 and 5 are dropped, leaving 4 rich frames.
        assert_eq!(frames.len(), 4);
        assert!(best_idx < frames.len());
    }

    #[test]
    fn wide_banner_image_is_never_sliced_in_half() {
        let banner = RgbaImage::from_pixel(1280, 320, image::Rgba([28, 30, 36, 255]));
        assert!(detect_sheet_layout(&banner, "/tmp/banner.png", false).is_none());
    }

    #[test]
    fn grid_detector_slices_4x3_contact_sheet_and_skips_empty_trailing_cells() {
        let sheet = make_4x3_contact_sheet();
        let layout =
            detect_sheet_layout(&sheet, "/tmp/footage_scan.jpg", false).expect("4x3 detected");
        assert_eq!(layout.cols, 4);
        assert_eq!(layout.rows, 3);

        let (frames, best_idx) = extract_sheet_frames(&sheet, layout);
        assert_eq!(frames.len(), 10);
        assert!(best_idx < frames.len());
    }

    #[test]
    fn all_black_strip_falls_back_to_single_frame() {
        let black = RgbaImage::from_pixel(1440, 135, image::Rgba([4, 4, 4, 255]));
        let layout =
            detect_sheet_layout(&black, "/tmp/dark_strip.jpg", true).expect("strip detected");
        let (frames, best_idx) = extract_sheet_frames(&black, layout);
        assert_eq!(frames.len(), 1);
        assert_eq!(best_idx, 0);
    }

    #[test]
    fn transparent_icon_is_never_sliced_as_contact_sheet() {
        let mut icon = RgbaImage::from_pixel(512, 512, image::Rgba([0, 0, 0, 0]));
        for y in 64..448 {
            for x in 64..448 {
                icon.put_pixel(x, y, image::Rgba([65, 135, 245, 255]));
            }
        }
        assert!(detect_sheet_layout(&icon, "/tmp/icon_sheet.png", false).is_none());
    }
}
