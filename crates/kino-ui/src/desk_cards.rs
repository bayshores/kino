//! Cached 2x Retina borderless artwork and contact-strip rasterizer for the Spatial Light Table.
//!
//! Renders real media directly on the light table with zero React-style card wrappers or outline
//! borders: natural-aspect borderless hero frames, alpha-preserving transparent icons/cutouts with
//! silhouette shadows, tilted secondary frames (`+4.5 deg`), recessed panoramic strips (`-1.6 deg`),
//! and sharp single 16:9 frames sliced from horizontal contact strips.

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
/// Maximum number of pre-rendered textures kept in the thread-local LRU cache.
const MAX_CARD_CACHE: usize = 48;
/// Maximum number of decoded source bitmaps kept in memory.
const MAX_SRC_CACHE: usize = 16;

/// A cached rotated/shadowed media texture together with its logical bounding box (including
/// rotation and soft shadow margin) so callers can place it cleanly over the target rect.
#[derive(Clone)]
pub(crate) struct RotatedCard {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
    /// Horizontal offset from the unrotated artwork's top-left corner to the texture's top-left.
    pub pad_x: f32,
    /// Vertical offset from the unrotated artwork's top-left corner to the texture's top-left.
    pub pad_y: f32,
}

/// How a source image should be cropped/fitted before rotation and shadow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ImageFraming {
    /// Center-crop to fill the target box completely (for panoramic strips and tilted wings).
    Cover,
    /// Extract one crisp 16:9 frame tile from a horizontal contact strip.
    StripTile { tile_index: usize },
    /// Render the full image edge-to-edge at its natural aspect ratio with zero matte box and
    /// zero outline border. Transparent cutouts (like app icons) preserve their alpha silhouette.
    Natural,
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

thread_local! {
    static SRC_CACHE: RefCell<VecDeque<CachedSource>> = const { RefCell::new(VecDeque::new()) };
    static CARD_CACHE: RefCell<VecDeque<CachedCard>> = const { RefCell::new(VecDeque::new()) };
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

fn cache_get(key: &str) -> Option<RotatedCard> {
    CARD_CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|c| c.key == key)
            .map(|c| c.card.clone())
    })
}

fn cache_put(key: String, card: RotatedCard) {
    CARD_CACHE.with(|cache| {
        let mut q = cache.borrow_mut();
        q.retain(|c| c.key != key);
        q.push_back(CachedCard { key, card });
        while q.len() > MAX_CARD_CACHE {
            q.pop_front();
        }
    });
}

/// Returns the natural pixel dimensions `(width, height)` of an image using the bounded source
/// cache so callers can size hero frames to the artwork's true aspect ratio (no wrapper boxes).
pub(crate) fn image_natural_size(path: &str) -> Option<(u32, u32)> {
    let (src, _, _) = load_source_rgba(path)?;
    Some((src.width().max(1), src.height().max(1)))
}

/// Computes how many crisp 16:9-like frames exist inside a horizontal contact strip image.
pub(crate) fn strip_tile_count(path: &str) -> usize {
    let Some((src, _, _)) = load_source_rgba(path) else {
        return 1;
    };
    let w = src.width().max(1) as f32;
    let h = src.height().max(1) as f32;
    let ideal = (h * (16.0 / 9.0)).max(1.0);
    let est = (w / ideal).round() as usize;
    est.clamp(1, 12)
}

/// Detects images with transparent corners (such as macOS app icons or alpha cutouts) so they
/// float directly on the light table with a silhouette shadow instead of a rectangular card.
fn has_transparent_corners(img: &RgbaImage) -> bool {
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

fn crop_cover_rgba(src: &RgbaImage, out_w: u32, out_h: u32) -> RgbaImage {
    let sw = src.width().max(1) as f32;
    let sh = src.height().max(1) as f32;
    let target_aspect = out_w.max(1) as f32 / out_h.max(1) as f32;
    let src_aspect = sw / sh;
    let (cx, cy, cw, ch) = if src_aspect > target_aspect {
        let cw = (sh * target_aspect).round().clamp(1.0, sw) as u32;
        let cx = ((src.width().saturating_sub(cw)) / 2).min(src.width().saturating_sub(1));
        (cx, 0, cw.min(src.width() - cx), src.height())
    } else {
        let ch = (sw / target_aspect).round().clamp(1.0, sh) as u32;
        let cy = ((src.height().saturating_sub(ch)) / 2).min(src.height().saturating_sub(1));
        (0, cy, src.width(), ch.min(src.height() - cy))
    };
    let cropped = image::imageops::crop_imm(src, cx, cy, cw.max(1), ch.max(1)).to_image();
    image::imageops::resize(
        &cropped,
        out_w.max(1),
        out_h.max(1),
        image::imageops::FilterType::Triangle,
    )
}

fn crop_strip_tile_rgba(src: &RgbaImage, tile_index: usize, out_w: u32, out_h: u32) -> RgbaImage {
    let sw = src.width().max(1);
    let sh = src.height().max(1);
    let ideal = ((sh as f32) * (16.0 / 9.0)).max(1.0);
    let count = ((sw as f32 / ideal).round() as usize).clamp(1, 12);
    if count <= 1 {
        return crop_cover_rgba(src, out_w, out_h);
    }
    let tile_w = (sw / count as u32).max(1);
    let idx = (tile_index % count) as u32;
    let x = (idx * tile_w).min(sw.saturating_sub(tile_w));
    // Trim 2px inner frame seams when the strip has dark dividers between tiles.
    let seam = if tile_w > 40 { 2 } else { 0 };
    let crop_x = (x + seam).min(sw.saturating_sub(1));
    let crop_w = tile_w.saturating_sub(seam * 2).max(1).min(sw - crop_x);
    let tile = image::imageops::crop_imm(src, crop_x, 0, crop_w, sh).to_image();
    crop_cover_rgba(&tile, out_w, out_h)
}

/// Builds a borderless artwork pixmap (`zero` React wrapper boxes, `zero` outline strokes).
/// Returns `(pixmap, is_alpha_cutout, resized_rgba_for_silhouette_shadow)`.
fn build_artwork_pixmap(
    src: &RgbaImage,
    w_px: u32,
    h_px: u32,
    radius_px: f32,
    framing: ImageFraming,
) -> Option<(Pixmap, bool, Option<RgbaImage>)> {
    if matches!(framing, ImageFraming::Natural) && has_transparent_corners(src) {
        let resized = image::imageops::resize(
            src,
            w_px.max(1),
            h_px.max(1),
            image::imageops::FilterType::CatmullRom,
        );
        let pix = rgba_to_premul_pixmap(&resized)?;
        return Some((pix, true, Some(resized)));
    }

    let fitted = match framing {
        ImageFraming::Natural => image::imageops::resize(
            src,
            w_px.max(1),
            h_px.max(1),
            image::imageops::FilterType::CatmullRom,
        ),
        ImageFraming::Cover => crop_cover_rgba(src, w_px, h_px),
        ImageFraming::StripTile { tile_index } => crop_strip_tile_rgba(src, tile_index, w_px, h_px),
    };
    let fitted_pix = rgba_to_premul_pixmap(&fitted)?;

    let mut card = Pixmap::new(w_px.max(1), h_px.max(1))?;
    let mut mask = Mask::new(w_px.max(1), h_px.max(1))?;
    if let Some(rr) = rounded_rect_path(0.0, 0.0, w_px as f32, h_px as f32, radius_px) {
        mask.fill_path(&rr, FillRule::Winding, true, Transform::identity());
    }
    let paint = PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..PixmapPaint::default()
    };
    card.draw_pixmap(
        0,
        0,
        fitted_pix.as_ref(),
        &paint,
        Transform::identity(),
        Some(&mask),
    );
    Some((card, false, None))
}

/// Renders a borderless, softly shadowed, optionally rotated image into a cached `RotatedCard`.
/// Never draws wrapper cards or gray outline strokes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rotated_image_card(
    path: &str,
    logical_w: f32,
    logical_h: f32,
    angle_deg: f32,
    corner_radius: f32,
    framing: ImageFraming,
    dark: bool,
    shadow_strength: f32,
) -> Option<RotatedCard> {
    let (src, len, modified) = load_source_rgba(path)?;
    let lw = logical_w.round().max(16.0);
    let lh = logical_h.round().max(16.0);
    let mtime_secs = modified
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let cache_key = format!(
        "art:{path}:{len}:{mtime_secs}:{}x{}:{}:{:?}:{}:{}",
        lw as i32,
        lh as i32,
        (angle_deg * 100.0).round() as i32,
        framing,
        u8::from(dark),
        (shadow_strength * 100.0).round() as i32
    );
    if let Some(hit) = cache_get(&cache_key) {
        return Some(hit);
    }

    let rad = angle_deg.to_radians();
    let cos_a = rad.cos().abs();
    let sin_a = rad.sin().abs();
    let rot_w = lw * cos_a + lh * sin_a;
    let rot_h = lw * sin_a + lh * cos_a;
    let shadow_pad = if shadow_strength > 0.01 { 26.0 } else { 4.0 };
    let out_lw = (rot_w + shadow_pad * 2.0).ceil();
    let out_lh = (rot_h + shadow_pad * 2.0).ceil();
    let pad_x = (out_lw - lw) * 0.5;
    let pad_y = (out_lh - lh) * 0.5;

    let card_w_px = (lw * CARD_SCALE).round().max(1.0) as u32;
    let card_h_px = (lh * CARD_SCALE).round().max(1.0) as u32;
    let out_w_px = (out_lw * CARD_SCALE).round().max(1.0) as u32;
    let out_h_px = (out_lh * CARD_SCALE).round().max(1.0) as u32;

    let (card_pix, is_cutout, cutout_rgba) = build_artwork_pixmap(
        &src,
        card_w_px,
        card_h_px,
        corner_radius * CARD_SCALE,
        framing,
    )?;

    let mut out = Pixmap::new(out_w_px, out_h_px)?;
    let cx = out_w_px as f32 * 0.5;
    let cy = out_h_px as f32 * 0.5;
    let card_left = cx - card_w_px as f32 * 0.5;
    let card_top = cy - card_h_px as f32 * 0.5;

    let draw_paint = PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..PixmapPaint::default()
    };

    // Soft grounded shadow directly beneath the artwork (silhouette for transparent cutouts,
    // rounded rect for opaque frames).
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
            if let Some(ref rgba) = cutout_rgba {
                for (scale, dy, weight) in
                    [(1.05f32, 14.0, 0.24), (1.025, 9.0, 0.32), (1.01, 4.0, 0.36)]
                {
                    if let Some(sil) =
                        alpha_silhouette_pixmap(rgba, sr, sg, sb, base_alpha * weight)
                    {
                        let sw = card_w_px as f32 * scale;
                        let sh = card_h_px as f32 * scale;
                        let sx = cx - sw * 0.5;
                        let sy = cy - sh * 0.5 + dy * CARD_SCALE;
                        let xform = Transform::from_scale(scale, scale)
                            .post_translate(sx, sy)
                            .post_rotate_at(angle_deg, cx, cy);
                        out.draw_pixmap(0, 0, sil.as_ref(), &draw_paint, xform, None);
                    }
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
                    let xform = Transform::from_rotate_at(angle_deg, cx, cy);
                    out.fill_path(&p, &spaint, FillRule::Winding, xform, None);
                }
            }
        }
    }

    let xform = Transform::from_translate(card_left, card_top).post_rotate_at(angle_deg, cx, cy);
    out.draw_pixmap(0, 0, card_pix.as_ref(), &draw_paint, xform, None);

    let image = pixmap_to_render_image(&out)?;
    let card = RotatedCard {
        image,
        width: out_lw,
        height: out_lh,
        pad_x,
        pad_y,
    };
    cache_put(cache_key, card.clone());
    Some(card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_transparent_corners_distinguishes_cutout_icons_from_opaque_frames() {
        let mut icon = RgbaImage::from_pixel(32, 32, image::Rgba([0, 0, 0, 0]));
        for y in 6..26 {
            for x in 6..26 {
                icon.put_pixel(x, y, image::Rgba([90, 160, 255, 255]));
            }
        }
        assert!(has_transparent_corners(&icon));

        let frame = RgbaImage::from_pixel(32, 32, image::Rgba([20, 24, 32, 255]));
        assert!(!has_transparent_corners(&frame));
    }

    #[test]
    fn natural_framing_renders_square_artwork_without_wrapper_matte() {
        let mut icon = RgbaImage::from_pixel(64, 64, image::Rgba([0, 0, 0, 0]));
        for y in 12..52 {
            for x in 12..52 {
                icon.put_pixel(x, y, image::Rgba([90, 160, 255, 255]));
            }
        }
        let (pix, is_cutout, _) = build_artwork_pixmap(&icon, 128, 128, 8.0, ImageFraming::Natural)
            .expect("cutout renders");
        assert!(is_cutout);
        // Top-left corner pixel stays completely transparent (no opaque matte box).
        assert_eq!(pix.data()[3], 0);
    }
}
