//! In-memory `look` image compositors (contact sheets, single frames, zooms with labeled
//! grids, filmstrips, side-by-side comparisons, source/crop inspection, storyboard pages,
//! and multi-page review grids) composited directly on RGBA pixel buffers using `tiny-skia`
//! and `image` (zero `@napi-rs/canvas`, zero intermediate PNG encode/decode hops), plus
//! 480px `check-proxy` and 320px `posters` generators.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use image::imageops::FilterType;
use serde::{Deserialize, Serialize};
use tiny_skia::{
    Color, FillRule as SkiaFillRule, LineCap, LineJoin, Paint as SkiaPaint, PathBuilder, Pixmap,
    Rect, Stroke, StrokeDash, Transform,
};

use crate::ffmpeg_pipe::{
    FfmpegPipeDecoder, FrameRenderer, PipeDecodeOptions, RgbaFrameBuffer, probe_media,
};
use crate::{FfmpegPipeConfig, RenderError};

// ============================================================================
// Look Plan Constants & Helpers
// ============================================================================

pub const SHEET_FRAMES: usize = 12;
pub const TILE_LONG_EDGE: u32 = 240;
pub const ZOOM_EDGE: u32 = 1024;
pub const STRIP_TILES: usize = 6;
pub const FRAME_RATE: f64 = 30.0;
pub const FRAMES_MOST: usize = 36;
pub const TIMES_MOST: usize = 60;
pub const PAGE_WIDTH: u32 = 1568;
pub const PAGE_PIXELS: u64 = 1_300_000;
pub const PAGES_MOST: usize = 3;
pub const TILE_GAP: u32 = 4;
pub const SEAM_OFFSETS: [f64; 5] = [-0.2, -0.1, 0.0, 0.1, 0.2];
pub const SEAM_EDGE: u32 = 200;
pub const VERSUS_EDGE: u32 = 320;
pub const REVIEW_EDGE: u32 = 1280;
pub const REVIEW_ROWS: usize = 2;
pub const REVIEW_PAGE_WIDTH: u32 = 2576;
pub const REVIEW_GAP: u32 = 8;
pub const REVIEW_MARGIN: u32 = 2;
pub const REVIEW_THUMB_WIDTH: u32 = 48;
pub const REVIEW_THUMB_HEIGHT: u32 = 27;
pub const REVIEW_NOTE_LINES: usize = 3;
pub const BOARD_WIDTH: u32 = 1092;
pub const BOARD_ROW: u32 = 273;
pub const BOARD_SOURCE_W: u32 = 439;
pub const BOARD_SOURCE_H: u32 = 239;
pub const BOARD_STILL_W: u32 = 200;
pub const BOARD_STILL_H: u32 = 239;
pub const CHANGED_PROBES: usize = 60;

/// Channel difference threshold (20% of 255 = 51) for `changed_pixels`.
const PIXEL_CHANGE_THRESHOLD: u8 = 51;
const DARK_BG: [u8; 4] = [0x10, 0x11, 0x14, 0xff];
const REVIEW_OUTLINE: [u8; 4] = [0x8a, 0x8f, 0x99, 0xff];
const COLOR_WHITE: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
const COLOR_BLACK: [u8; 4] = [0x00, 0x00, 0x00, 0xff];
const COLOR_AGENT_YELLOW: [u8; 4] = [0xff, 0xd2, 0x3f, 0xff];
const COLOR_VISION_TEAL: [u8; 4] = [0x2e, 0xc4, 0xb6, 0xff];
const COLOR_MUTED: [u8; 4] = [0xb8, 0xbc, 0xc4, 0xff];
const COLOR_DIVIDER: [u8; 4] = [0x2a, 0x2d, 0x33, 0xff];
const COLOR_GRID_MAGENTA: [u8; 4] = [0xff, 0x2b, 0xd6, 0xf2];

/// Compute scaled tile dimensions so the long edge equals `long_edge`.
pub fn tile_size(scene_width: f64, scene_height: f64, long_edge: u32) -> (u32, u32, f64) {
    let sw = scene_width.max(1.0);
    let sh = scene_height.max(1.0);
    let scale = long_edge as f64 / sw.max(sh);
    let w = (sw * scale).round().max(2.0) as u32;
    let h = (sh * scale).round().max(2.0) as u32;
    (w, h, scale)
}

fn round_sec(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

/// Evenly spaced timestamps from `start` to `end` inclusive.
pub fn even_times(start: f64, end: f64, count: usize) -> Vec<f64> {
    if count <= 1 || end <= start {
        return vec![round_sec(start)];
    }
    (0..count)
        .map(|i| round_sec(start + ((end - start) * i as f64) / (count - 1) as f64))
        .collect()
}

/// Default contact sheet timestamps evenly distributed across `[0, duration - eps]`.
pub fn sheet_times(duration: f64, count: usize) -> Vec<f64> {
    let last = (duration - (duration / 100.0).min(0.05)).max(0.0);
    even_times(0.0, last, count)
}

/// How many review frames `tile_width` px wide fit across a `REVIEW_PAGE_WIDTH` page.
pub fn review_columns(tile_width: u32) -> usize {
    let avail = REVIEW_PAGE_WIDTH.saturating_sub(2 * REVIEW_MARGIN) + REVIEW_GAP;
    let denom = tile_width + REVIEW_GAP;
    (avail / denom.max(1)).max(1) as usize
}

/// Count pixels whose RGBA channels differ by more than 20% (`51`), directly on RGBA buffers.
pub fn changed_pixels(first: &RgbaFrameBuffer, second: &RgbaFrameBuffer) -> usize {
    if first.width != second.width || first.height != second.height {
        return (first.width as usize) * (first.height as usize);
    }
    if first.data == second.data {
        return 0;
    }
    first
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(second.data.as_chunks::<4>().0.iter())
        .filter(|(a, b)| {
            a[0].abs_diff(b[0]) > PIXEL_CHANGE_THRESHOLD
                || a[1].abs_diff(b[1]) > PIXEL_CHANGE_THRESHOLD
                || a[2].abs_diff(b[2]) > PIXEL_CHANGE_THRESHOLD
                || a[3].abs_diff(b[3]) > PIXEL_CHANGE_THRESHOLD
        })
        .count()
}

// ============================================================================
// Direct RGBA Canvas & Built-In Crisp Bitmap Font Renderer (Zero Canvas2D)
// ============================================================================

/// Lightweight RGBA pixel canvas backed by `tiny-skia::Pixmap`.
pub struct LookCanvas {
    pixmap: Pixmap,
}

impl LookCanvas {
    pub fn new(width: u32, height: u32, bg: [u8; 4]) -> Result<Self, RenderError> {
        let mut pixmap = Pixmap::new(width.max(1), height.max(1)).ok_or_else(|| {
            RenderError::Render(format!("failed to allocate look canvas {width}x{height}"))
        })?;
        pixmap.fill(Color::from_rgba8(bg[0], bg[1], bg[2], bg[3]));
        Ok(Self { pixmap })
    }

    pub fn dark(width: u32, height: u32) -> Result<Self, RenderError> {
        Self::new(width, height, DARK_BG)
    }

    pub fn width(&self) -> u32 {
        self.pixmap.width()
    }

    pub fn height(&self) -> u32 {
        self.pixmap.height()
    }

    /// Fill an axis-aligned rectangle with alpha blending (`src-over`).
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, rgba: [u8; 4]) {
        if let Some(rect) = Rect::from_xywh(x, y, w.max(0.0), h.max(0.0)) {
            let mut paint = SkiaPaint::default();
            paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
            paint.anti_alias = true;
            self.pixmap
                .fill_rect(rect, &paint, Transform::identity(), None);
        }
    }

    /// Stroke an axis-aligned rectangle outline.
    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32, width: f32, rgba: [u8; 4]) {
        let mut pb = PathBuilder::new();
        if let Some(rect) = Rect::from_xywh(x, y, w.max(0.0), h.max(0.0)) {
            pb.push_rect(rect);
            if let Some(path) = pb.finish() {
                let mut paint = SkiaPaint::default();
                paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width,
                    line_cap: LineCap::Butt,
                    line_join: LineJoin::Miter,
                    ..Stroke::default()
                };
                self.pixmap
                    .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
    }

    /// Draw a straight line segment with optional dash pattern.
    #[allow(clippy::too_many_arguments)]
    pub fn stroke_line(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        width: f32,
        rgba: [u8; 4],
        dash: Option<&[f32]>,
    ) {
        let mut pb = PathBuilder::new();
        pb.move_to(x0, y0);
        pb.line_to(x1, y1);
        if let Some(path) = pb.finish() {
            let mut paint = SkiaPaint::default();
            paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
            paint.anti_alias = true;
            let stroke = Stroke {
                width,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                dash: dash.and_then(|d| StrokeDash::new(d.to_vec(), 0.0)),
                ..Stroke::default()
            };
            self.pixmap
                .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }

    /// Stroke a closed polygon (e.g. a crop quad) with optional dash pattern.
    pub fn stroke_polygon(
        &mut self,
        pts: &[[f32; 2]],
        width: f32,
        rgba: [u8; 4],
        dash: Option<&[f32]>,
    ) {
        if pts.len() < 2 {
            return;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0][0], pts[0][1]);
        for p in &pts[1..] {
            pb.line_to(p[0], p[1]);
        }
        pb.close();
        if let Some(path) = pb.finish() {
            let mut paint = SkiaPaint::default();
            paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
            paint.anti_alias = true;
            let stroke = Stroke {
                width,
                line_cap: LineCap::Butt,
                line_join: LineJoin::Miter,
                dash: dash.and_then(|d| StrokeDash::new(d.to_vec(), 0.0)),
                ..Stroke::default()
            };
            self.pixmap
                .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }

    /// Fill a closed polygon (e.g. the L-shaped app-covered overlay on storyboard stills).
    pub fn fill_polygon(&mut self, pts: &[[f32; 2]], rgba: [u8; 4]) {
        if pts.len() < 3 {
            return;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0][0], pts[0][1]);
        for p in &pts[1..] {
            pb.line_to(p[0], p[1]);
        }
        pb.close();
        if let Some(path) = pb.finish() {
            let mut paint = SkiaPaint::default();
            paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
            paint.anti_alias = true;
            self.pixmap.fill_path(
                &path,
                &paint,
                SkiaFillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    /// Blit an `RgbaFrameBuffer` directly into `(dst_x, dst_y, dst_w, dst_h)` with optional source crop.
    /// Zero intermediate PNG encoding/decoding.
    pub fn draw_rgba(
        &mut self,
        src: &RgbaFrameBuffer,
        crop: Option<CropRect>,
        dst_x: i32,
        dst_y: i32,
        dst_w: u32,
        dst_h: u32,
    ) -> Result<(), RenderError> {
        if dst_w == 0 || dst_h == 0 {
            return Ok(());
        }
        let img = src.to_rgba_image()?;
        let cropped = if let Some(c) = crop {
            let cx = c.x.min(src.width.saturating_sub(1));
            let cy = c.y.min(src.height.saturating_sub(1));
            let cw = c.width.min(src.width - cx).max(1);
            let ch = c.height.min(src.height - cy).max(1);
            image::imageops::crop_imm(&img, cx, cy, cw, ch).to_image()
        } else {
            img
        };
        let scaled = if cropped.width() != dst_w || cropped.height() != dst_h {
            image::imageops::resize(&cropped, dst_w, dst_h, FilterType::Triangle)
        } else {
            cropped
        };

        let pix_w = self.pixmap.width();
        let cw = pix_w as i32;
        let ch = self.pixmap.height() as i32;
        let dst_data = self.pixmap.data_mut();
        let src_raw = scaled.as_raw();
        for sy in 0..dst_h as i32 {
            let ty = dst_y + sy;
            if ty < 0 || ty >= ch {
                continue;
            }
            for sx in 0..dst_w as i32 {
                let tx = dst_x + sx;
                if tx < 0 || tx >= cw {
                    continue;
                }
                let si = ((sy as u32 * dst_w + sx as u32) * 4) as usize;
                let di = ((ty as u32 * pix_w + tx as u32) * 4) as usize;
                let sa = src_raw[si + 3] as u32;
                if sa == 255 {
                    dst_data[di..di + 4].copy_from_slice(&src_raw[si..si + 4]);
                } else if sa > 0 {
                    // Premultiply source and blend over premultiplied pixmap destination.
                    let inv = 255 - sa;
                    let sr = (src_raw[si] as u32 * sa + 127) / 255;
                    let sg = (src_raw[si + 1] as u32 * sa + 127) / 255;
                    let sb = (src_raw[si + 2] as u32 * sa + 127) / 255;
                    dst_data[di] = (sr + (dst_data[di] as u32 * inv + 127) / 255).min(255) as u8;
                    dst_data[di + 1] =
                        (sg + (dst_data[di + 1] as u32 * inv + 127) / 255).min(255) as u8;
                    dst_data[di + 2] =
                        (sb + (dst_data[di + 2] as u32 * inv + 127) / 255).min(255) as u8;
                    dst_data[di + 3] =
                        (sa + (dst_data[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
                }
            }
        }
        Ok(())
    }

    /// Measure pixel width of `text` drawn with our crisp built-in 5x7 font at integer `scale`.
    pub fn measure_text(text: &str, scale: u32) -> u32 {
        let s = scale.max(1);
        let count = text.chars().count() as u32;
        if count == 0 { 0 } else { count * (6 * s) - s }
    }

    /// Draw crisp bitmap text at `(x, y)` (top-left of glyph cell) with integer `scale`.
    pub fn draw_text(&mut self, text: &str, x: i32, y: i32, scale: u32, rgba: [u8; 4]) {
        let s = scale.max(1) as i32;
        let mut cursor_x = x;
        for ch in text.chars() {
            let glyph = bitmap_glyph_5x7(ch);
            for (row, &bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits >> (4 - col)) & 1 == 1 {
                        self.fill_rect(
                            (cursor_x + col * s) as f32,
                            (y + row as i32 * s) as f32,
                            s as f32,
                            s as f32,
                            rgba,
                        );
                    }
                }
            }
            cursor_x += 6 * s;
        }
    }

    /// Draw a bottom-left dark translucent badge over a tile (`drawTileBadge`).
    pub fn draw_tile_badge(&mut self, label: &str, tile_x: u32, tile_bottom_y: u32, scale: u32) {
        let s = scale.max(1);
        let pad_x = (4 * s) as i32;
        let pad_y = (3 * s) as i32;
        let text_w = Self::measure_text(label, s) as i32;
        let box_w = text_w + pad_x * 2;
        let box_h = (7 * s as i32) + pad_y * 2;
        let box_y = tile_bottom_y as i32 - box_h;
        self.fill_rect(
            tile_x as f32,
            box_y as f32,
            box_w as f32,
            box_h as f32,
            [0, 0, 0, 184],
        );
        self.draw_text(label, tile_x as i32 + pad_x, box_y + pad_y, s, COLOR_WHITE);
    }

    /// Draw a colored tag box clamped inside `area` (`drawTag`).
    pub fn draw_tag(
        &mut self,
        area: (i32, i32, i32, i32),
        word: &str,
        x: i32,
        y: i32,
        bg: [u8; 4],
    ) {
        let scale = 1u32;
        let tag_w = Self::measure_text(word, scale) as i32 + 8;
        let tag_h = 13i32;
        let tag_x = x.max(area.0).min(area.0 + area.2 - tag_w);
        let tag_y = if y - tag_h >= area.1 { y - tag_h } else { y }.min(area.1 + area.3 - tag_h);
        self.fill_rect(tag_x as f32, tag_y as f32, tag_w as f32, tag_h as f32, bg);
        self.draw_text(word, tag_x + 4, tag_y + 3, scale, COLOR_BLACK);
    }

    /// Convert premultiplied `Pixmap` back into straight RGBA8 `RgbaFrameBuffer`.
    pub fn into_rgba(self) -> RgbaFrameBuffer {
        let width = self.pixmap.width();
        let height = self.pixmap.height();
        let mut data = self.pixmap.take();
        for px in data.as_chunks_mut::<4>().0.iter_mut() {
            let a = px[3];
            if a > 0 && a < 255 {
                let af = a as f32 / 255.0;
                px[0] = ((px[0] as f32 / af).round().clamp(0.0, 255.0)) as u8;
                px[1] = ((px[1] as f32 / af).round().clamp(0.0, 255.0)) as u8;
                px[2] = ((px[2] as f32 / af).round().clamp(0.0, 255.0)) as u8;
            }
        }
        RgbaFrameBuffer {
            width,
            height,
            data,
        }
    }
}

/// Source crop rectangle in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// One tile passed to `compose_sheet` or `compose_strip`.
#[derive(Debug, Clone)]
pub struct LookTile {
    pub frame: RgbaFrameBuffer,
    pub label: String,
    pub crop: Option<CropRect>,
}

/// Compose an RGBA contact sheet grid directly in memory (`composeSheet`).
pub fn compose_sheet(
    tiles: &[LookTile],
    columns: usize,
    tile_width: u32,
    tile_height: u32,
) -> Result<RgbaFrameBuffer, RenderError> {
    if tiles.is_empty() {
        return Err(RenderError::Render(
            "contact sheet requires at least one tile".to_string(),
        ));
    }
    let cols = columns.max(1).min(tiles.len());
    let rows = tiles.len().div_ceil(cols);
    let total_w = cols as u32 * tile_width + (cols.saturating_sub(1) as u32) * TILE_GAP;
    let total_h = rows as u32 * tile_height + (rows.saturating_sub(1) as u32) * TILE_GAP;
    let mut canvas = LookCanvas::dark(total_w, total_h)?;
    let label_scale = (tile_width.min(tile_height) / 140).clamp(1, 2);

    for (idx, tile) in tiles.iter().enumerate() {
        let x = (idx % cols) as u32 * (tile_width + TILE_GAP);
        let y = (idx / cols) as u32 * (tile_height + TILE_GAP);
        canvas.draw_rgba(
            &tile.frame,
            tile.crop,
            x as i32,
            y as i32,
            tile_width,
            tile_height,
        )?;
        if !tile.label.is_empty() {
            canvas.draw_tile_badge(&tile.label, x, y + tile_height, label_scale);
        }
    }
    Ok(canvas.into_rgba())
}

/// Render a single frame via `FrameRenderer` scaled so its long edge fits `long_edge`.
pub fn render_single_frame<R: FrameRenderer>(
    renderer: &mut R,
    time_secs: f64,
    scene_width: f64,
    scene_height: f64,
    long_edge: u32,
) -> Result<RgbaFrameBuffer, RenderError> {
    let (w, h, _) = tile_size(scene_width, scene_height, long_edge);
    renderer.render_frame(time_secs, w, h)
}

/// Render a horizontal filmstrip of labeled tiles (`compose_strip`).
pub fn compose_strip(
    tiles: &[LookTile],
    tile_width: u32,
    tile_height: u32,
) -> Result<RgbaFrameBuffer, RenderError> {
    compose_sheet(tiles, tiles.len().max(1), tile_width, tile_height)
}

/// Parameters for `compose_zoom`'s optional labeled grid overlay (`drawGrid`).
#[derive(Debug, Clone, Copy)]
pub struct ZoomGridSpec {
    pub columns: usize,
    pub rows: usize,
}

/// Crop `frame` to `crop`, scale up to `max_edge` (at most 2x), and optionally overlay a
/// labeled magenta/dark `A-H` / `1-8` grid (`look zoom`).
pub fn compose_zoom(
    frame: &RgbaFrameBuffer,
    crop: CropRect,
    max_edge: u32,
    grid: Option<ZoomGridSpec>,
) -> Result<RgbaFrameBuffer, RenderError> {
    let cw = crop.width.max(1);
    let ch = crop.height.max(1);
    let scale = (max_edge as f64 / cw.max(ch) as f64).min(2.0);
    let out_w = (cw as f64 * scale).round().max(2.0) as u32;
    let out_h = (ch as f64 * scale).round().max(2.0) as u32;
    let mut canvas = LookCanvas::dark(out_w, out_h)?;
    canvas.draw_rgba(frame, Some(crop), 0, 0, out_w, out_h)?;

    if let Some(g) = grid {
        let cols = g.columns.clamp(1, 8);
        let rows = g.rows.clamp(1, 8);
        let letters = ["A", "B", "C", "D", "E", "F", "G", "H"];

        // Dark backing lines then bright magenta grid lines.
        for &(lw, color) in &[(3.0f32, [0, 0, 0, 140]), (1.0f32, COLOR_GRID_MAGENTA)] {
            for c in 0..=cols {
                let x = (out_w as f32 * c as f32) / cols as f32;
                canvas.stroke_line(x, 0.0, x, out_h as f32, lw, color, None);
            }
            for r in 0..=rows {
                let y = (out_h as f32 * r as f32) / rows as f32;
                canvas.stroke_line(0.0, y, out_w as f32, y, lw, color, None);
            }
        }
        let scale_txt = (out_w.min(out_h) / 260).clamp(1, 2);
        for (c, letter) in letters.iter().enumerate().take(cols) {
            let cx =
                ((out_w as f32 * (c as f32 + 0.5)) / cols as f32) as i32 - 3 * scale_txt as i32;
            canvas.draw_text(letter, cx.max(2), 4, scale_txt, COLOR_BLACK);
            canvas.draw_text(letter, (cx - 1).max(2), 3, scale_txt, COLOR_GRID_MAGENTA);
        }
        for r in 0..rows {
            let cy =
                ((out_h as f32 * (r as f32 + 0.5)) / rows as f32) as i32 - 3 * scale_txt as i32;
            let num = (r + 1).to_string();
            canvas.draw_text(&num, 5, cy.max(2), scale_txt, COLOR_BLACK);
            canvas.draw_text(&num, 4, (cy - 1).max(2), scale_txt, COLOR_GRID_MAGENTA);
        }
    }

    Ok(canvas.into_rgba())
}

/// One before/after pair for side-by-side comparison (`look versus`).
#[derive(Debug, Clone)]
pub struct ComparisonPair {
    pub left: RgbaFrameBuffer,
    pub right: RgbaFrameBuffer,
    pub left_label: String,
    pub right_label: String,
}

/// Result of `compose_side_by_side`.
#[derive(Debug, Clone)]
pub struct SideBySideResult {
    pub image: RgbaFrameBuffer,
    pub changed_pixel_counts: Vec<usize>,
}

/// Composite one or more side-by-side comparison rows (`left` vs `right`) directly in memory.
pub fn compose_side_by_side(
    pairs: &[ComparisonPair],
    tile_width: u32,
    tile_height: u32,
) -> Result<SideBySideResult, RenderError> {
    if pairs.is_empty() {
        return Err(RenderError::Render(
            "side-by-side comparison requires at least one pair".to_string(),
        ));
    }
    let total_w = tile_width * 2 + TILE_GAP;
    let total_h =
        pairs.len() as u32 * tile_height + (pairs.len().saturating_sub(1) as u32) * TILE_GAP;
    let mut canvas = LookCanvas::dark(total_w, total_h)?;
    let mut counts = Vec::with_capacity(pairs.len());

    for (idx, pair) in pairs.iter().enumerate() {
        let y = idx as u32 * (tile_height + TILE_GAP);
        counts.push(changed_pixels(&pair.left, &pair.right));
        canvas.draw_rgba(&pair.left, None, 0, y as i32, tile_width, tile_height)?;
        canvas.draw_rgba(
            &pair.right,
            None,
            (tile_width + TILE_GAP) as i32,
            y as i32,
            tile_width,
            tile_height,
        )?;
        if !pair.left_label.is_empty() {
            canvas.draw_tile_badge(&pair.left_label, 0, y + tile_height, 1);
        }
        if !pair.right_label.is_empty() {
            canvas.draw_tile_badge(&pair.right_label, tile_width + TILE_GAP, y + tile_height, 1);
        }
    }

    Ok(SideBySideResult {
        image: canvas.into_rgba(),
        changed_pixel_counts: counts,
    })
}

/// Subject bounding box in 0..100% source coordinates (`drawMarks`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubjectBox {
    pub by: String,
    pub box_pct: [f32; 4],
}

/// Horizontal eye-line overlay in 0..100% source coordinates.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct EyeLine {
    pub y: f32,
    pub from: f32,
    pub to: f32,
}

fn draw_source_marks(
    canvas: &mut LookCanvas,
    panel: (i32, i32, i32, i32),
    quad_pct: Option<&[[f32; 2]]>,
    boxes: &[SubjectBox],
    eyes: Option<EyeLine>,
) {
    let at = |px: f32, py: f32| -> [f32; 2] {
        [
            panel.0 as f32 + (px / 100.0) * panel.2 as f32,
            panel.1 as f32 + (py / 100.0) * panel.3 as f32,
        ]
    };

    if let Some(q) = quad_pct
        && q.len() >= 3
    {
        let pts: Vec<[f32; 2]> = q.iter().map(|&[x, y]| at(x, y)).collect();
        canvas.stroke_polygon(&pts, 4.0, [0, 0, 0, 153], None);
        canvas.stroke_polygon(&pts, 2.0, COLOR_WHITE, Some(&[8.0, 6.0]));
    }
    for b in boxes {
        let p0 = at(b.box_pct[0], b.box_pct[1]);
        let p1 = at(b.box_pct[0] + b.box_pct[2], b.box_pct[1] + b.box_pct[3]);
        let col = match b.by.as_str() {
            "agent" => COLOR_AGENT_YELLOW,
            "vision" => COLOR_VISION_TEAL,
            _ => COLOR_WHITE,
        };
        canvas.stroke_rect(
            p0[0] + 1.0,
            p0[1] + 1.0,
            p1[0] - p0[0] - 2.0,
            p1[1] - p0[1] - 2.0,
            2.0,
            col,
        );
    }
    if let Some(e) = eyes {
        let p0 = at(e.from, e.y);
        let p1 = at(e.to, e.y);
        canvas.stroke_line(
            p0[0],
            p0[1],
            p1[0],
            p1[1],
            1.5,
            COLOR_AGENT_YELLOW,
            Some(&[4.0, 3.0]),
        );
    }

    // Draw tags last so they sit above lines.
    if let Some(q) = quad_pct
        && !q.is_empty()
    {
        let min_x = q.iter().map(|p| p[0]).fold(100.0f32, f32::min).max(0.0);
        let max_y = q.iter().map(|p| p[1]).fold(0.0f32, f32::max).min(100.0);
        let p = at(min_x, max_y);
        canvas.draw_tag(panel, "crop", p[0] as i32 + 3, p[1] as i32 - 3, COLOR_WHITE);
    }
    for b in boxes {
        let p = at(b.box_pct[0], b.box_pct[1]);
        let col = match b.by.as_str() {
            "agent" => COLOR_AGENT_YELLOW,
            "vision" => COLOR_VISION_TEAL,
            _ => COLOR_WHITE,
        };
        canvas.draw_tag(panel, &b.by, p[0] as i32, p[1] as i32, col);
    }
    if let Some(e) = eyes {
        let p = at(e.to, e.y);
        canvas.draw_tag(
            panel,
            "eyes",
            p[0] as i32 - 32,
            p[1] as i32,
            COLOR_AGENT_YELLOW,
        );
    }
}

/// One row of a storyboard page (`composeBoardImage`, `1092 x 273` per row).
#[derive(Debug, Clone)]
pub struct BoardRowInput {
    pub header: String,
    pub source_frame: Option<RgbaFrameBuffer>,
    pub no_footage_note: Option<String>,
    pub still_frame: RgbaFrameBuffer,
    pub quad_pct: Option<Vec<[f32; 2]>>,
    pub boxes: Vec<SubjectBox>,
    pub eyes: Option<EyeLine>,
    /// Optional `(right_fraction, bottom_fraction)` app UI overlay mask on the still.
    pub covered: Option<(f32, f32)>,
    /// `(text, ink, most)` where `ink` is `"line"`, `"flag"`, or `"why"` and `most` the lines the
    /// text may wrap to (its last one ends in "…" when it runs longer).
    pub lines: Vec<(String, String, usize)>,
}

/// The lines `text` wraps to in `max_chars` columns, at most `most`:
/// past that, the last line takes the rest of the words, cut to fit with "…".
fn wrap_board_line(text: &str, max_chars: usize, most: usize) -> Vec<String> {
    let width = |s: &str| s.chars().count();
    let words: Vec<&str> = text.split(' ').collect();
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for (index, word) in words.iter().enumerate() {
        let next = if line.is_empty() {
            (*word).to_string()
        } else {
            format!("{line} {word}")
        };
        if line.is_empty() || width(&next) <= max_chars {
            line = next;
            continue;
        }
        lines.push(std::mem::replace(&mut line, (*word).to_string()));
        if lines.len() == most {
            let mut last = format!(
                "{} {}",
                lines.pop().unwrap_or_default(),
                words[index..].join(" ")
            );
            while width(&last) > 1 && width(&last) + 1 > max_chars {
                last.pop();
            }
            lines.push(format!("{}\u{2026}", last.trim_end()));
            return lines;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// A row's wrapped lines, each `(text, ink)`: at most `most_lines`, the last replaced by
/// "… N more lines in the look's text" when they run longer (`composeBoardImage`).
fn board_row_lines(
    lines: &[(String, String, usize)],
    max_chars: usize,
    most_lines: usize,
) -> Vec<(String, String)> {
    let mut wrapped: Vec<(String, String)> = lines
        .iter()
        .flat_map(|(text, ink, most)| {
            wrap_board_line(text, max_chars, (*most).max(1))
                .into_iter()
                .map(move |line| (line, ink.clone()))
        })
        .collect();
    if wrapped.len() > most_lines {
        let more = wrapped.len() - most_lines + 1;
        wrapped.truncate(most_lines.saturating_sub(1));
        wrapped.push((
            format!("\u{2026} {more} more lines in the look's text"),
            "why".to_string(),
        ));
    }
    wrapped
}

/// Composite a multi-row storyboard review image directly on RGBA pixels (`composeBoardImage`).
pub fn compose_board_image(rows: &[BoardRowInput]) -> Result<RgbaFrameBuffer, RenderError> {
    if rows.is_empty() {
        return Err(RenderError::Render(
            "board image requires at least one row".to_string(),
        ));
    }
    let pad = 8u32;
    let header_h = 18u32;
    let gap = 12u32;
    let line_h = 16i32;
    let source_x = pad;
    let still_x = source_x + BOARD_SOURCE_W + gap;
    let text_x = still_x + BOARD_STILL_W + gap;
    let text_w = BOARD_WIDTH.saturating_sub(pad + text_x) as usize;
    let max_chars = (text_w / 6).max(8);

    let mut canvas = LookCanvas::dark(BOARD_WIDTH, rows.len() as u32 * BOARD_ROW)?;
    for (idx, row) in rows.iter().enumerate() {
        let top = idx as u32 * BOARD_ROW;
        if idx > 0 {
            canvas.fill_rect(0.0, top as f32, BOARD_WIDTH as f32, 1.0, COLOR_DIVIDER);
        }
        let panel_y = top + 1 + pad + header_h;
        canvas.draw_text(
            &row.header,
            pad as i32,
            (top + 1 + pad + 4) as i32,
            1,
            COLOR_WHITE,
        );

        if let Some(src) = &row.source_frame {
            let fit = (BOARD_SOURCE_W as f64 / src.width as f64)
                .min(BOARD_SOURCE_H as f64 / src.height as f64);
            let pw = ((src.width as f64 * fit).round() as u32).max(2);
            let ph = ((src.height as f64 * fit).round() as u32).max(2);
            canvas.draw_rgba(src, None, source_x as i32, panel_y as i32, pw, ph)?;
            draw_source_marks(
                &mut canvas,
                (source_x as i32, panel_y as i32, pw as i32, ph as i32),
                row.quad_pct.as_deref(),
                &row.boxes,
                row.eyes,
            );
        } else {
            canvas.stroke_rect(
                source_x as f32 + 0.5,
                panel_y as f32 + 0.5,
                BOARD_SOURCE_W as f32 - 1.0,
                BOARD_SOURCE_H as f32 - 1.0,
                1.0,
                COLOR_DIVIDER,
            );
            let note = row.no_footage_note.as_deref().unwrap_or("no footage");
            let tw = LookCanvas::measure_text(note, 1) as i32;
            canvas.draw_text(
                note,
                source_x as i32 + (BOARD_SOURCE_W as i32 - tw) / 2,
                panel_y as i32 + BOARD_SOURCE_H as i32 / 2 - 4,
                1,
                COLOR_MUTED,
            );
        }

        let sf = &row.still_frame;
        let sfit =
            (BOARD_STILL_W as f64 / sf.width as f64).min(BOARD_STILL_H as f64 / sf.height as f64);
        let sw = ((sf.width as f64 * sfit).round() as u32).max(2);
        let sh = ((sf.height as f64 * sfit).round() as u32).max(2);
        let sx = still_x + (BOARD_STILL_W.saturating_sub(sw)) / 2;
        canvas.draw_rgba(sf, None, sx as i32, panel_y as i32, sw, sh)?;

        if let Some((right_frac, bottom_frac)) = row.covered {
            let right = (sx + sw) as f32;
            let bottom = (panel_y + sh) as f32;
            let left = right - (sw as f32 * right_frac).round();
            let band = bottom - (sh as f32 * bottom_frac).round();
            let pts = [
                [left, panel_y as f32],
                [right, panel_y as f32],
                [right, bottom],
                [sx as f32, bottom],
                [sx as f32, band],
                [left, band],
            ];
            canvas.fill_polygon(&pts, [0, 0, 0, 115]);
            canvas.stroke_polygon(&pts, 1.0, [255, 255, 255, 178], Some(&[4.0, 3.0]));
            canvas.draw_tag(
                (sx as i32, panel_y as i32, sw as i32, sh as i32),
                "app",
                sx as i32 + 2,
                band as i32 + 16,
                COLOR_WHITE,
            );
        }

        let max_lines = (BOARD_SOURCE_H as i32 / line_h).max(1) as usize;
        for (cursor_line, (text, ink)) in board_row_lines(&row.lines, max_chars, max_lines)
            .iter()
            .enumerate()
        {
            let color = match ink.as_str() {
                "flag" => COLOR_AGENT_YELLOW,
                "why" => COLOR_MUTED,
                _ => COLOR_WHITE,
            };
            canvas.draw_text(
                text,
                text_x as i32,
                panel_y as i32 + cursor_line as i32 * line_h + 2,
                1,
                color,
            );
        }
    }
    Ok(canvas.into_rgba())
}

/// One review entry for `compose_review_pages`.
#[derive(Debug, Clone)]
pub struct ReviewEntry {
    pub time: f64,
    pub label: String,
    pub notes: Vec<String>,
    pub frame: RgbaFrameBuffer,
}

/// Build a 48x27 grayscale review thumbnail and 24-hex-char FNV-1a digest (`buildReviewThumb`).
pub fn build_review_thumb(frame: &RgbaFrameBuffer) -> Result<(Vec<u8>, String), RenderError> {
    let img = frame.to_rgba_image()?;
    let small = image::imageops::resize(
        &img,
        REVIEW_THUMB_WIDTH,
        REVIEW_THUMB_HEIGHT,
        FilterType::Triangle,
    );
    let mut gray = Vec::with_capacity((REVIEW_THUMB_WIDTH * REVIEW_THUMB_HEIGHT) as usize);
    for px in small.as_raw().as_chunks::<4>().0.iter() {
        let y = (0.299 * px[0] as f64 + 0.587 * px[1] as f64 + 0.114 * px[2] as f64)
            .round()
            .clamp(0.0, 255.0) as u8;
        gray.push(y);
    }
    let h1 = fnv1a_64(&frame.data, 0xcbf29ce484222325);
    let h2 = fnv1a_64(&gray, 0x84222325cbf29ce4);
    let digest = format!("{h1:016x}{:08x}", (h2 >> 32) as u32);
    Ok((gray, digest))
}

/// Composite multi-page high-res review grids with tile outlines and note strips (`composeReviewPages`).
pub fn compose_review_pages(
    entries: &[ReviewEntry],
    scene_width: f64,
    scene_height: f64,
    long_edge: u32,
    rows_per_page: usize,
) -> Result<Vec<RgbaFrameBuffer>, RenderError> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let capped_edge = long_edge.min(scene_width.max(scene_height).round().max(2.0) as u32);
    let (tile_w, tile_h, _) = tile_size(scene_width, scene_height, capped_edge);
    let per_row = review_columns(tile_w);
    let per_page = (per_row * rows_per_page.max(1)).max(1);
    let pad = 10u32;
    let text_scale = if tile_w >= 640 { 2u32 } else { 1u32 };
    let line_h = (10 * text_scale) + 6;
    let max_chars = ((tile_w.saturating_sub(pad * 2)) / (6 * text_scale)).max(8) as usize;

    let mut pages = Vec::new();
    for chunk in entries.chunks(per_page) {
        let cols = per_row.min(chunk.len());
        let rows = chunk.len().div_ceil(cols);
        let wrapped_strips: Vec<(Vec<String>, Vec<String>)> = chunk
            .iter()
            .map(|e| {
                let lbl: Vec<String> = wrap_plain_text(&e.label, max_chars)
                    .into_iter()
                    .take(2)
                    .collect();
                let notes: Vec<String> = e
                    .notes
                    .iter()
                    .take(REVIEW_NOTE_LINES)
                    .flat_map(|n| wrap_plain_text(n, max_chars).into_iter().take(1))
                    .collect();
                (lbl, notes)
            })
            .collect();
        let max_lines = wrapped_strips
            .iter()
            .map(|(l, n)| l.len() + n.len())
            .max()
            .unwrap_or(1);
        let strip_h = pad + line_h * max_lines as u32 + pad / 2;
        let cell_w = tile_w;
        let cell_h = tile_h + strip_h;
        let page_w =
            cols as u32 * cell_w + (cols.saturating_sub(1) as u32) * REVIEW_GAP + 2 * REVIEW_MARGIN;
        let page_h =
            rows as u32 * cell_h + (rows.saturating_sub(1) as u32) * REVIEW_GAP + 2 * REVIEW_MARGIN;
        let mut canvas = LookCanvas::dark(page_w, page_h)?;

        for (i, entry) in chunk.iter().enumerate() {
            let x = REVIEW_MARGIN + (i % cols) as u32 * (cell_w + REVIEW_GAP);
            let y = REVIEW_MARGIN + (i / cols) as u32 * (cell_h + REVIEW_GAP);
            canvas.stroke_rect(
                x as f32 - 1.0,
                y as f32 - 1.0,
                tile_w as f32 + 2.0,
                tile_h as f32 + 2.0,
                2.0,
                REVIEW_OUTLINE,
            );
            canvas.draw_rgba(&entry.frame, None, x as i32, y as i32, tile_w, tile_h)?;
            let (ref lbls, ref notes) = wrapped_strips[i];
            let mut row_i = 0u32;
            for l in lbls {
                canvas.draw_text(
                    l,
                    (x + pad) as i32,
                    (y + tile_h + pad + row_i * line_h) as i32,
                    text_scale,
                    COLOR_WHITE,
                );
                row_i += 1;
            }
            for n in notes {
                canvas.draw_text(
                    n,
                    (x + pad) as i32,
                    (y + tile_h + pad + row_i * line_h) as i32,
                    text_scale,
                    COLOR_AGENT_YELLOW,
                );
                row_i += 1;
            }
        }
        pages.push(canvas.into_rgba());
    }
    Ok(pages)
}

fn wrap_plain_text(text: &str, max_chars: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let next_len = if current.is_empty() {
            word.len()
        } else {
            current.len() + 1 + word.len()
        };
        if !current.is_empty() && next_len > max_chars {
            lines.push(current);
            current = word.chars().take(max_chars).collect();
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

// ============================================================================
// 480px Check-Proxy Generator
// ============================================================================

pub const PROXY_WIDTH: u32 = 480;
pub const PROXY_KEY_INTERVAL: u32 = 6;
pub const PROXY_CACHE_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB
const PROXY_VERSION: u32 = 1;

/// Manages 480px intra-friendly H.264 proxies for fast check/look seeking.
#[derive(Debug, Clone)]
pub struct CheckProxyManager {
    cache_dir: PathBuf,
    max_bytes: u64,
    failed: HashSet<String>,
}

impl CheckProxyManager {
    pub fn new(cache_dir: impl Into<PathBuf>, max_bytes: u64) -> Self {
        Self {
            cache_dir: cache_dir.into(),
            max_bytes: max_bytes.max(1024 * 1024),
            failed: HashSet::new(),
        }
    }

    /// Deterministic cache filename keyed by path hash, file size, and mtime.
    pub fn proxy_name(video_path: impl AsRef<Path>) -> Result<String, RenderError> {
        let video_path = video_path.as_ref();
        let meta = fs::metadata(video_path)?;
        let size = meta.len();
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let h = fnv1a_64(video_path.to_string_lossy().as_bytes(), 0xcbf29ce484222325);
        Ok(format!("{h:016x}-{size}-{mtime_ms}-v{PROXY_VERSION}.mp4"))
    }

    /// Return the ready proxy path if it exists and `target_w x target_h` fits inside it.
    pub fn get_ready(
        &self,
        video_path: impl AsRef<Path>,
        source_width: u32,
        source_height: u32,
        target_width: u32,
        target_height: u32,
    ) -> Option<PathBuf> {
        if source_width <= PROXY_WIDTH || source_height == 0 {
            return None;
        }
        let proxy_h = 2
            * (((PROXY_WIDTH as f64 * source_height as f64) / source_width as f64 / 2.0).round()
                as u32);
        if target_width > PROXY_WIDTH || target_height > proxy_h {
            return None;
        }
        let name = Self::proxy_name(video_path).ok()?;
        if self.failed.contains(&name) {
            return None;
        }
        let path = self.cache_dir.join(name);
        let meta = fs::metadata(&path).ok()?;
        (meta.is_file() && meta.len() > 0).then_some(path)
    }

    /// Generate a 480px fast-seek H.264 proxy (GOP 6, 0 B-frames, 1 thread) into the cache.
    pub fn make_proxy(
        &mut self,
        config: &FfmpegPipeConfig,
        video_path: impl AsRef<Path>,
    ) -> Result<Option<PathBuf>, RenderError> {
        let video_path = video_path.as_ref();
        let name = Self::proxy_name(video_path)?;
        let target = self.cache_dir.join(&name);
        if fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Ok(Some(target));
        }

        let probe = probe_media(config, video_path)?;
        let sdr = |val: Option<&str>| -> bool {
            match val {
                None => true,
                Some(v) => matches!(
                    v,
                    "bt709" | "bt470bg" | "smpte170m" | "unknown" | "unspecified"
                ),
            }
        };
        let pix_ok = matches!(
            probe.pix_fmt.as_deref(),
            Some("yuv420p" | "yuvj420p" | "yuv422p" | "yuv444p")
        );
        if probe.width.unwrap_or(0) <= PROXY_WIDTH
            || !pix_ok
            || !sdr(probe.color_transfer.as_deref())
            || !sdr(probe.color_primaries.as_deref())
        {
            self.failed.insert(name);
            return Ok(None);
        }

        fs::create_dir_all(&self.cache_dir)?;
        let part = target.with_extension("mp4.part");
        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-nostdin".to_string(),
            "-y".to_string(),
            "-threads".to_string(),
            "1".to_string(),
            "-filter_threads".to_string(),
            "1".to_string(),
            "-i".to_string(),
            video_path.to_string_lossy().into_owned(),
            "-threads".to_string(),
            "1".to_string(),
            "-map".to_string(),
            "0:v:0".to_string(),
            "-an".to_string(),
            "-sn".to_string(),
            "-dn".to_string(),
            "-vf".to_string(),
            format!("scale={PROXY_WIDTH}:-2:flags=bicubic+accurate_rnd+full_chroma_int"),
            "-c:v".to_string(),
            "libx264".to_string(),
            "-preset".to_string(),
            "veryfast".to_string(),
            "-crf".to_string(),
            "14".to_string(),
            "-g".to_string(),
            PROXY_KEY_INTERVAL.to_string(),
            "-keyint_min".to_string(),
            PROXY_KEY_INTERVAL.to_string(),
            "-sc_threshold".to_string(),
            "0".to_string(),
            "-bf".to_string(),
            "0".to_string(),
            "-pix_fmt".to_string(),
            probe.pix_fmt.unwrap_or_else(|| "yuv420p".to_string()),
            "-fps_mode".to_string(),
            "passthrough".to_string(),
            "-f".to_string(),
            "mp4".to_string(),
            part.to_string_lossy().into_owned(),
        ];
        if let Some(tb) = probe.time_base.as_deref()
            && let Some(den) = tb.strip_prefix("1/")
            && den.chars().all(|c| c.is_ascii_digit())
            && !den.is_empty()
        {
            let insert_at = args.len() - 3;
            args.splice(
                insert_at..insert_at,
                ["-video_track_timescale".to_string(), den.to_string()],
            );
        }

        let status = Command::new(&config.ffmpeg_path)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        match status {
            Ok(s) if s.success() => {
                fs::rename(&part, &target)?;
                let _ = trim_cache_dir(
                    &self.cache_dir,
                    "mp4",
                    self.max_bytes,
                    Duration::from_secs(600),
                );
                Ok(Some(target))
            }
            _ => {
                let _ = fs::remove_file(&part);
                self.failed.insert(name);
                Ok(None)
            }
        }
    }
}

// ============================================================================
// 320px Posters Generator
// ============================================================================

pub const POSTER_WIDTH: u32 = 320;
pub const POSTER_CACHE_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB
pub const POSTER_SAMPLES: usize = 5;
const POSTER_DARK: f64 = 28.0;
const POSTER_LIGHT: f64 = 228.0;
const POSTER_FLAT: f64 = 24.0;
const POSTER_EDGE: f64 = 80.0;

/// Compute `samples` evenly spaced candidate timestamps across the middle third of `duration`.
pub fn middle_times(duration: f64, samples: usize) -> Vec<f64> {
    if !duration.is_finite() || duration <= 0.0 || samples == 0 {
        return vec![0.0];
    }
    let step = duration / 3.0 / samples as f64;
    (0..samples)
        .map(|i| round_sec(duration / 3.0 + step * (i as f64 + 0.5)))
        .collect()
}

/// Measured poster candidate metrics (average luma, saturation, dynamic range, max Sobel edge).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PosterCandidateStats {
    pub index: usize,
    pub time: f64,
    pub luma: f64,
    pub color: f64,
    pub range: f64,
    pub edge: f64,
}

/// True when a candidate frame is near-black, near-white, flat, or lacks edge detail.
pub fn is_poster_blank(stats: &PosterCandidateStats) -> bool {
    stats.luma <= POSTER_DARK
        || stats.luma >= POSTER_LIGHT
        || stats.range < POSTER_FLAT
        || stats.edge < POSTER_EDGE
}

/// Whether every frame is one even color, as in a video with nothing in it yet.
pub fn frames_are_empty(frames: &[RgbaFrameBuffer]) -> bool {
    frames.iter().enumerate().all(|(index, frame)| {
        measure_poster_stats(frame, index, 0.0).is_ok_and(|stats| stats.range < POSTER_FLAT)
    })
}

/// Measure luma, saturation, range, and 96px Sobel edge strength directly on an RGBA frame.
pub fn measure_poster_stats(
    frame: &RgbaFrameBuffer,
    index: usize,
    time: f64,
) -> Result<PosterCandidateStats, RenderError> {
    let img = frame.to_rgba_image()?;
    let small_w = 96u32.min(frame.width).max(3);
    let small_h = ((small_w as f64 * frame.height as f64) / frame.width as f64)
        .round()
        .max(3.0) as u32;
    let small = image::imageops::resize(&img, small_w, small_h, FilterType::Triangle);

    let px_count = (small_w * small_h) as usize;
    let mut gray = vec![0.0f64; px_count];
    let mut luma_sum = 0.0;
    let mut sat_sum = 0.0;
    let mut min_y = 255.0f64;
    let mut max_y = 0.0f64;

    for (i, px) in small.as_raw().as_chunks::<4>().0.iter().enumerate() {
        let r = px[0] as f64;
        let g = px[1] as f64;
        let b = px[2] as f64;
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let sat = r.max(g).max(b) - r.min(g).min(b);
        gray[i] = y;
        luma_sum += y;
        sat_sum += sat;
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }

    // 3x3 Sobel gradient magnitude on the 96px grayscale copy.
    let sw = small_w as usize;
    let sh = small_h as usize;
    let mut max_edge = 0.0f64;
    for y in 1..sh - 1 {
        for x in 1..sw - 1 {
            let p = |dx: isize, dy: isize| {
                gray[(y as isize + dy) as usize * sw + (x as isize + dx) as usize]
            };
            let gx = -p(-1, -1) + p(1, -1) - 2.0 * p(-1, 0) + 2.0 * p(1, 0) - p(-1, 1) + p(1, 1);
            let gy = -p(-1, -1) - 2.0 * p(0, -1) - p(1, -1) + p(-1, 1) + 2.0 * p(0, 1) + p(1, 1);
            let mag = (gx.abs() + gy.abs()).min(255.0);
            if mag > max_edge {
                max_edge = mag;
            }
        }
    }

    Ok(PosterCandidateStats {
        index,
        time,
        luma: luma_sum / px_count as f64,
        color: sat_sum / px_count as f64,
        range: max_y - min_y,
        edge: max_edge,
    })
}

/// Pick the representative candidate nearest median luma & saturation, skipping blank frames when possible.
pub fn pick_representative_poster(
    candidates: &[PosterCandidateStats],
) -> Option<PosterCandidateStats> {
    if candidates.is_empty() {
        return None;
    }
    let plain: Vec<PosterCandidateStats> = candidates
        .iter()
        .copied()
        .filter(|c| !is_poster_blank(c))
        .collect();
    let pool = if plain.is_empty() { candidates } else { &plain };
    let median = |mut vals: Vec<f64>| -> f64 {
        vals.sort_by(|a, b| a.total_cmp(b));
        vals[(vals.len().saturating_sub(1)) / 2]
    };
    let med_luma = median(pool.iter().map(|c| c.luma).collect());
    let med_color = median(pool.iter().map(|c| c.color).collect());
    let dist = |c: &PosterCandidateStats| (c.luma - med_luma).abs() + (c.color - med_color).abs();
    pool.iter()
        .copied()
        .min_by(|a, b| dist(a).total_cmp(&dist(b)))
}

/// Manages 320px JPEG poster generation and bounded LRU disk caching.
#[derive(Debug, Clone)]
pub struct PosterGenerator {
    cache_dir: PathBuf,
    max_bytes: u64,
}

impl PosterGenerator {
    pub fn new(cache_dir: impl Into<PathBuf>, max_bytes: u64) -> Self {
        Self {
            cache_dir: cache_dir.into(),
            max_bytes: max_bytes.max(64 * 1024),
        }
    }

    pub fn poster_path(&self, key: &str) -> PathBuf {
        let safe: String = key
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(80)
            .collect();
        self.cache_dir.join(format!("{safe}.jpg"))
    }

    /// Generate a 320px JPEG poster directly from candidate RGBA frames in memory.
    pub fn make_from_frames(
        &self,
        key: &str,
        candidates: &[(f64, RgbaFrameBuffer)],
    ) -> Result<Option<PathBuf>, RenderError> {
        let target = self.poster_path(key);
        if fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Ok(Some(target));
        }
        if candidates.is_empty() {
            return Ok(None);
        }
        let mut stats = Vec::with_capacity(candidates.len());
        for (i, (t, frame)) in candidates.iter().enumerate() {
            stats.push(measure_poster_stats(frame, i, *t)?);
        }
        let Some(chosen) = pick_representative_poster(&stats) else {
            return Ok(None);
        };
        let (_, ref frame) = candidates[chosen.index];
        self.write_poster_jpeg(&target, frame)?;
        Ok(Some(target))
    }

    /// Generate a 320px JPEG poster from a rendered video file by sampling its middle third.
    pub fn make_from_video(
        &self,
        config: &FfmpegPipeConfig,
        key: &str,
        video_path: impl AsRef<Path>,
        duration_secs: f64,
    ) -> Result<Option<PathBuf>, RenderError> {
        let target = self.poster_path(key);
        if fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Ok(Some(target));
        }
        let times = middle_times(duration_secs, POSTER_SAMPLES);
        let mut frames = Vec::new();
        for t in times {
            let opts = PipeDecodeOptions {
                width: Some(POSTER_WIDTH),
                height: None,
                start_secs: Some(t),
                max_frames: Some(1),
                ..PipeDecodeOptions::default()
            };
            if let Ok(mut dec) = FfmpegPipeDecoder::open(config, &video_path, &opts)
                && let Ok(Some(frame)) = dec.read_next_frame()
            {
                frames.push((t, frame));
            }
        }
        self.make_from_frames(key, &frames)
    }

    fn write_poster_jpeg(&self, target: &Path, frame: &RgbaFrameBuffer) -> Result<(), RenderError> {
        fs::create_dir_all(&self.cache_dir)?;
        let img = frame.to_rgba_image()?;
        let out_w = POSTER_WIDTH.min(frame.width).max(2);
        let out_h = ((out_w as f64 * frame.height as f64) / frame.width as f64)
            .round()
            .max(2.0) as u32;
        let scaled = if frame.width != out_w || frame.height != out_h {
            image::imageops::resize(&img, out_w, out_h, FilterType::Lanczos3)
        } else {
            img
        };
        let rgb = image::DynamicImage::ImageRgba8(scaled).to_rgb8();
        let part = target.with_extension("jpg.part");
        {
            let file = File::create(&part)?;
            let mut enc =
                image::codecs::jpeg::JpegEncoder::new_with_quality(BufWriter::new(file), 82);
            enc.encode(rgb.as_raw(), out_w, out_h, image::ExtendedColorType::Rgb8)
                .map_err(|e| RenderError::Render(format!("poster JPEG encode error: {e}")))?;
        }
        fs::rename(&part, target)?;
        let _ = trim_cache_dir(&self.cache_dir, "jpg", self.max_bytes, Duration::ZERO);
        Ok(())
    }
}

fn trim_cache_dir(
    dir: &Path,
    ext: &str,
    max_bytes: u64,
    keep_recent: Duration,
) -> Result<(), RenderError> {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(RenderError::Io(e)),
    };
    let now = SystemTime::now();
    let mut files = Vec::new();
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some(ext) {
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
    if total <= max_bytes {
        return Ok(());
    }
    files.sort_by_key(|(_, _, m)| *m);
    for (path, len, mtime) in files {
        if total <= max_bytes {
            break;
        }
        if !keep_recent.is_zero()
            && now.duration_since(mtime).unwrap_or(Duration::MAX) < keep_recent
        {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
    Ok(())
}

fn fnv1a_64(bytes: &[u8], seed: u64) -> u64 {
    let mut hash = seed;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Compact 5x7 uppercase/ASCII bitmap glyph table for zero-dependency crisp overlay labels.
fn bitmap_glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100,
        ],
        ',' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000,
        ],
        ':' => [
            0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        '+' => [
            0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000,
        ],
        '/' => [
            0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
        ],
        '%' => [
            0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011,
        ],
        '(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        ')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        '[' => [
            0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110,
        ],
        ']' => [
            0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110,
        ],
        '!' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
        ],
        '?' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100,
        ],
        '_' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111,
        ],
        ' ' => [0b00000; 7],
        '\u{2026}' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b10101,
        ],
        _ => [
            0b00000, 0b00000, 0b01110, 0b01110, 0b01110, 0b00000, 0b00000,
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(PathBuf);
    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "kino-look-{tag}-{}-{}",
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

    fn checker_frame(w: u32, h: u32, bright: u8) -> RgbaFrameBuffer {
        let mut data = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let hi = ((x / 8) + (y / 8)) % 2 == 0;
                let v = if hi { bright } else { 30 };
                let i = ((y * w + x) * 4) as usize;
                data[i] = v;
                data[i + 1] = v.saturating_sub(20);
                data[i + 2] = 200u8.saturating_sub(v / 2);
                data[i + 3] = 255;
            }
        }
        RgbaFrameBuffer {
            width: w,
            height: h,
            data,
        }
    }

    #[test]
    fn composes_sheet_zoom_strip_side_by_side_board_and_review_directly_on_rgba() {
        let f1 = checker_frame(160, 90, 210);
        let f2 = RgbaFrameBuffer::solid(160, 90, [40, 180, 220, 255]).unwrap();

        let sheet = compose_sheet(
            &[
                LookTile {
                    frame: f1.clone(),
                    label: "0.0s".into(),
                    crop: None,
                },
                LookTile {
                    frame: f2.clone(),
                    label: "1.0s".into(),
                    crop: None,
                },
            ],
            2,
            160,
            90,
        )
        .unwrap();
        assert_eq!((sheet.width, sheet.height), (324, 90));

        let zoom = compose_zoom(
            &f1,
            CropRect {
                x: 10,
                y: 10,
                width: 80,
                height: 45,
            },
            320,
            Some(ZoomGridSpec {
                columns: 4,
                rows: 2,
            }),
        )
        .unwrap();
        assert_eq!((zoom.width, zoom.height), (160, 90));

        let vs = compose_side_by_side(
            &[ComparisonPair {
                left: f1.clone(),
                right: f2.clone(),
                left_label: "before".into(),
                right_label: "after".into(),
            }],
            160,
            90,
        )
        .unwrap();
        assert_eq!((vs.image.width, vs.image.height), (324, 90));
        assert!(vs.changed_pixel_counts[0] > 0);

        let board = compose_board_image(&[BoardRowInput {
            header: "Shot 1 (0.0s - 2.0s)".into(),
            source_frame: Some(f1.clone()),
            no_footage_note: None,
            still_frame: f2.clone(),
            quad_pct: Some(vec![[10.0, 10.0], [90.0, 10.0], [90.0, 90.0], [10.0, 90.0]]),
            boxes: vec![SubjectBox {
                by: "agent".into(),
                box_pct: [20.0, 20.0, 40.0, 50.0],
            }],
            eyes: Some(EyeLine {
                y: 35.0,
                from: 20.0,
                to: 60.0,
            }),
            covered: Some((0.2, 0.25)),
            lines: vec![
                ("Wide establishing shot".into(), "line".into(), 1),
                ("Check safe zone".into(), "flag".into(), 1),
            ],
        }])
        .unwrap();
        assert_eq!((board.width, board.height), (BOARD_WIDTH, BOARD_ROW));
        // A line wraps to its allowed lines, the last cut with "…"; past the panel's lines the
        // rest is one note in "why" ink.
        let words = "one two three four five six".to_string();
        assert_eq!(
            wrap_board_line(&words, 9, 2),
            vec!["one two".to_string(), "three fo\u{2026}".to_string()]
        );
        let long: Vec<(String, String, usize)> =
            (0..20).map(|_| (words.clone(), "line".into(), 1)).collect();
        let shown = board_row_lines(&long, 40, 14);
        assert_eq!(shown.len(), 14);
        assert_eq!(
            shown[13],
            (
                "\u{2026} 7 more lines in the look's text".to_string(),
                "why".to_string()
            )
        );

        let (thumb, digest) = build_review_thumb(&f1).unwrap();
        assert_eq!(
            thumb.len(),
            (REVIEW_THUMB_WIDTH * REVIEW_THUMB_HEIGHT) as usize
        );
        assert_eq!(digest.len(), 24);

        let pages = compose_review_pages(
            &[ReviewEntry {
                time: 0.5,
                label: "0.5s Opening".into(),
                notes: vec!["Check contrast".into()],
                frame: f1,
            }],
            640.0,
            360.0,
            480,
            REVIEW_ROWS,
        )
        .unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].width >= 480);
    }

    #[test]
    fn poster_generator_skips_blank_frames_and_writes_320px_jpeg() {
        let guard = TempDirGuard::new("posters");
        let generator = PosterGenerator::new(&guard.0, POSTER_CACHE_BYTES);

        let black = RgbaFrameBuffer::solid(320, 180, [5, 5, 5, 255]).unwrap();
        let flat = RgbaFrameBuffer::solid(320, 180, [120, 120, 120, 255]).unwrap();
        let detailed = checker_frame(640, 360, 210);
        assert!(frames_are_empty(&[black.clone(), flat.clone()]));
        assert!(!frames_are_empty(&[flat.clone(), detailed.clone()]));

        let path = generator
            .make_from_frames("demo-r1", &[(1.0, black), (2.0, flat), (3.0, detailed)])
            .unwrap()
            .unwrap();
        assert!(path.exists());
        let decoded = image::open(&path).unwrap();
        assert_eq!(decoded.width(), POSTER_WIDTH);
        assert_eq!(decoded.height(), 180);
    }
}
