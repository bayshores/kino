//! Cached 2x Retina rotated card and contact-strip rasterizer for the Spatial Light Table.
//!
//! GPUI's standard `div` / `img` elements are strictly axis-aligned, so this module renders real
//! rotated physical studio artifacts (`-4 deg` file sheets, `+5 deg` wing stills, `-1.6 deg`
//! recessed strips, `+1.5 deg` matte note slips, smart-framed square/portrait pictures, and
//! razor-sharp single 16:9 frames sliced from horizontal contact strips) using `tiny-skia`,
//! `resvg`/`usvg`, and `image` into bounded cached `gpui::RenderImage` textures.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use tiny_skia::{
    FillRule, FilterQuality, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Transform,
};

/// Render scale factor for crisp Retina output on macOS displays.
const CARD_SCALE: f32 = 2.0;
/// Maximum number of pre-rotated card textures kept in the thread-local LRU cache.
const MAX_CARD_CACHE: usize = 48;
/// Maximum number of decoded source bitmaps kept in memory.
const MAX_SRC_CACHE: usize = 16;

const INTER_400_TTF: &[u8] = include_bytes!("../../../assets/fonts/Inter-400.ttf");
const INTER_500_TTF: &[u8] = include_bytes!("../../../assets/fonts/Inter-500.ttf");
const INTER_600_TTF: &[u8] = include_bytes!("../../../assets/fonts/Inter-600.ttf");
const JETBRAINS_MONO_REGULAR_TTF: &[u8] = include_bytes!("../fonts/JetBrainsMono-Regular.ttf");

/// A cached rotated texture together with its exact logical bounding box (including rotation and
/// soft shadow margin) so callers can center it over the target layout rect cleanly.
#[derive(Clone)]
pub(crate) struct RotatedCard {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
    /// Horizontal offset from the unrotated card's top-left corner to the texture's top-left.
    pub pad_x: f32,
    /// Vertical offset from the unrotated card's top-left corner to the texture's top-left.
    pub pad_y: f32,
}

/// How a source image should be framed inside a card before rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ImageFraming {
    /// Center-crop to fill the target box completely (ideal for landscape stills and strips).
    Cover,
    /// Extract one crisp 16:9 frame tile from a horizontal contact strip.
    StripTile { tile_index: usize },
    /// Landscape images (`aspect >= 1.25`) fill borderless `Cover`; square/portrait assets (like
    /// app icons) sit sharply centered (`Contain`) inside a refined matte showcase card.
    SmartHero,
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

fn bundled_fontdb() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    Arc::clone(FONTS.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        for bytes in [
            INTER_400_TTF,
            INTER_500_TTF,
            INTER_600_TTF,
            JETBRAINS_MONO_REGULAR_TTF,
        ] {
            db.load_font_source(usvg::fontdb::Source::Binary(Arc::new(bytes.to_vec())));
        }
        Arc::new(db)
    }))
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

/// Builds a sharp rounded card bitmap for an image (with smart matte framing for square/portrait
/// assets such as app icons so they are never stretched blurry across 16:9).
fn build_framed_card_pixmap(
    src: &RgbaImage,
    w_px: u32,
    h_px: u32,
    radius_px: f32,
    framing: ImageFraming,
    dark: bool,
) -> Option<Pixmap> {
    let mut card = Pixmap::new(w_px.max(1), h_px.max(1))?;
    let sw = src.width().max(1) as f32;
    let sh = src.height().max(1) as f32;
    let aspect = sw / sh;

    let smart_contain = matches!(framing, ImageFraming::SmartHero) && aspect < 1.25;
    if smart_contain {
        // Refined dark/light studio showcase matte for square/portrait assets (e.g. app icons).
        let mut bg_paint = Paint::default();
        if dark {
            bg_paint.set_color_rgba8(17, 21, 30, 255);
        } else {
            bg_paint.set_color_rgba8(255, 255, 255, 255);
        }
        bg_paint.anti_alias = true;
        if let Some(rr) = rounded_rect_path(0.0, 0.0, w_px as f32, h_px as f32, radius_px) {
            card.fill_path(
                &rr,
                &bg_paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        let pad_y = (h_px as f32 * 0.14).round().max(16.0);
        let pad_x = (w_px as f32 * 0.14).round().max(16.0);
        let avail_w = (w_px as f32 - pad_x * 2.0).max(16.0);
        let avail_h = (h_px as f32 - pad_y * 2.0).max(16.0);
        let scale = (avail_w / sw).min(avail_h / sh);
        let draw_w = (sw * scale).round().max(1.0) as u32;
        let draw_h = (sh * scale).round().max(1.0) as u32;
        let resized =
            image::imageops::resize(src, draw_w, draw_h, image::imageops::FilterType::CatmullRom);
        if let Some(icon_pix) = rgba_to_premul_pixmap(&resized) {
            let ox = ((w_px as f32 - draw_w as f32) * 0.5).round();
            let oy = ((h_px as f32 - draw_h as f32) * 0.5).round();
            let paint = PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..PixmapPaint::default()
            };
            // Subtle rounded clip on the inner asset so square screenshots look crisp too.
            let mut inner_mask = Mask::new(w_px, h_px)?;
            let inner_r = (draw_w.min(draw_h) as f32 * 0.14).min(28.0);
            if let Some(ip) = rounded_rect_path(ox, oy, draw_w as f32, draw_h as f32, inner_r) {
                inner_mask.fill_path(&ip, FillRule::Winding, true, Transform::identity());
                card.draw_pixmap(
                    ox as i32,
                    oy as i32,
                    icon_pix.as_ref(),
                    &paint,
                    Transform::identity(),
                    Some(&inner_mask),
                );
            }
        }
    } else {
        let fitted = match framing {
            ImageFraming::Cover | ImageFraming::SmartHero => crop_cover_rgba(src, w_px, h_px),
            ImageFraming::StripTile { tile_index } => {
                crop_strip_tile_rgba(src, tile_index, w_px, h_px)
            }
        };
        let fitted_pix = rgba_to_premul_pixmap(&fitted)?;
        let mut mask = Mask::new(w_px, h_px)?;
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
    }

    // Subtle hairline specular edge so dark imagery separates cleanly against obsidian `#07090c`.
    if let Some(rr) = rounded_rect_path(0.5, 0.5, w_px as f32 - 1.0, h_px as f32 - 1.0, radius_px) {
        let mut stroke_paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        if dark {
            stroke_paint.set_color_rgba8(255, 255, 255, 20);
        } else {
            stroke_paint.set_color_rgba8(18, 22, 31, 18);
        }
        let stroke = tiny_skia::Stroke {
            width: 1.5,
            ..tiny_skia::Stroke::default()
        };
        card.stroke_path(&rr, &stroke_paint, &stroke, Transform::identity(), None);
    }

    Some(card)
}

/// Renders a rotated, softly shadowed, rounded image card into a cached `RotatedCard`.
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
        "img:{path}:{len}:{mtime_secs}:{}x{}:{}:{:?}:{}:{}",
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

    let card_pix = build_framed_card_pixmap(
        &src,
        card_w_px,
        card_h_px,
        corner_radius * CARD_SCALE,
        framing,
        dark,
    )?;

    let mut out = Pixmap::new(out_w_px, out_h_px)?;
    let cx = out_w_px as f32 * 0.5;
    let cy = out_h_px as f32 * 0.5;
    let card_left = cx - card_w_px as f32 * 0.5;
    let card_top = cy - card_h_px as f32 * 0.5;

    // Multi-pass soft cast shadow matching the Pen gallery elevation depth.
    if shadow_strength > 0.01 {
        let base_alpha = if dark {
            0.34 * shadow_strength
        } else {
            0.10 * shadow_strength
        };
        let (sr, sg, sb) = if dark {
            (0u8, 0u8, 0u8)
        } else {
            (18u8, 22u8, 31u8)
        };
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

    let draw_paint = PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..PixmapPaint::default()
    };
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

fn svg_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let prefix: String = text.chars().take(keep).collect();
    format!("{prefix}...")
}

fn wrap_lines(text: &str, max_chars: usize, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if cur.is_empty() {
            cur.push_str(word);
        } else if cur.chars().count() + 1 + word.chars().count() <= max_chars {
            cur.push(' ');
            cur.push_str(word);
        } else {
            lines.push(std::mem::take(&mut cur));
            if lines.len() >= max_lines {
                break;
            }
            cur.push_str(word);
        }
    }
    if !cur.is_empty() && lines.len() < max_lines {
        lines.push(cur);
    }
    if lines.len() == max_lines {
        let total_words: usize = text.split_whitespace().count();
        let kept_words: usize = lines.iter().map(|l| l.split_whitespace().count()).sum();
        if kept_words < total_words
            && let Some(last) = lines.last_mut()
        {
            *last = truncate_chars(last, max_chars.saturating_sub(2));
            if !last.ends_with("...") {
                last.push_str("...");
            }
        }
    }
    lines
}

fn render_svg_card(
    svg: &str,
    out_lw: f32,
    out_lh: f32,
    pad_x: f32,
    pad_y: f32,
) -> Option<RotatedCard> {
    let opts = usvg::Options {
        fontdb: bundled_fontdb(),
        font_family: "Inter".to_string(),
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(svg, &opts).ok()?;
    let px_w = (out_lw * CARD_SCALE).round().max(1.0) as u32;
    let px_h = (out_lh * CARD_SCALE).round().max(1.0) as u32;
    let mut pixmap = Pixmap::new(px_w, px_h)?;
    resvg::render(
        &tree,
        Transform::from_scale(CARD_SCALE, CARD_SCALE),
        &mut pixmap.as_mut(),
    );
    let image = pixmap_to_render_image(&pixmap)?;
    Some(RotatedCard {
        image,
        width: out_lw,
        height: out_lh,
        pad_x,
        pad_y,
    })
}

/// Renders the Pen-faithful `-4 deg` tilted `DeskFileSheet` card (`README.md`, `fly.py`, etc.)
/// using bundled Inter + JetBrains Mono fonts and a soft cast gallery shadow.
pub(crate) fn rotated_file_sheet_card(
    name: &str,
    lines: &[String],
    logical_w: f32,
    logical_h: f32,
    angle_deg: f32,
    dark: bool,
) -> Option<RotatedCard> {
    let lw = logical_w.round().max(180.0);
    let lh = logical_h.round().max(120.0);
    let cache_key = format!(
        "file:{name}:{}:{}x{}:{}:{}",
        lines.join("\n"),
        lw as i32,
        lh as i32,
        (angle_deg * 100.0).round() as i32,
        u8::from(dark),
    );
    if let Some(hit) = cache_get(&cache_key) {
        return Some(hit);
    }

    let rad = angle_deg.to_radians();
    let rot_w = lw * rad.cos().abs() + lh * rad.sin().abs();
    let rot_h = lw * rad.sin().abs() + lh * rad.cos().abs();
    let shadow_pad = 24.0;
    let out_lw = (rot_w + shadow_pad * 2.0).ceil();
    let out_lh = (rot_h + shadow_pad * 2.0).ceil();
    let pad_x = (out_lw - lw) * 0.5;
    let pad_y = (out_lh - lh) * 0.5;
    let cx = out_lw * 0.5;
    let cy = out_lh * 0.5;

    let bg = if dark { "#151923" } else { "#ffffff" };
    let rim = if dark {
        "rgba(255,255,255,0.08)"
    } else {
        "rgba(18,22,31,0.08)"
    };
    let title_col = if dark { "#e8edf5" } else { "#12161f" };
    let code_col = if dark { "#8593ab" } else { "#596271" };
    let shadow_col = if dark { "#000000" } else { "#12161f" };
    let shadow_op = if dark { "0.52" } else { "0.14" };

    let max_code_chars = (((lw - 40.0) / 7.4).floor() as usize).clamp(18, 44);
    let max_lines = (((lh - 58.0) / 21.0).floor() as usize).clamp(3, 8);
    let mut lines_svg = String::new();
    for (i, line) in lines.iter().take(max_lines).enumerate() {
        let y = pad_y + 56.0 + (i as f32) * 21.0;
        let clean = svg_escape(&truncate_chars(line, max_code_chars));
        lines_svg.push_str(&format!(
            r#"<text x="{:.1}" y="{:.1}" font-family="JetBrains Mono" font-size="12" fill="{code_col}">{clean}</text>"#,
            pad_x + 20.0,
            y,
        ));
    }
    let clean_name = svg_escape(&truncate_chars(name, 28));

    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{out_lw}" height="{out_lh}" viewBox="0 0 {out_lw} {out_lh}">
  <defs>
    <filter id="sh" x="-25%" y="-25%" width="150%" height="150%">
      <feDropShadow dx="0" dy="12" stdDeviation="12" flood-color="{shadow_col}" flood-opacity="{shadow_op}"/>
    </filter>
    <clipPath id="cp">
      <rect x="{pad_x:.1}" y="{pad_y:.1}" width="{lw:.1}" height="{lh:.1}" rx="12" ry="12"/>
    </clipPath>
  </defs>
  <g transform="rotate({angle_deg:.2} {cx:.1} {cy:.1})" filter="url(#sh)">
    <rect x="{pad_x:.1}" y="{pad_y:.1}" width="{lw:.1}" height="{lh:.1}" rx="12" ry="12" fill="{bg}" stroke="{rim}" stroke-width="1"/>
    <g clip-path="url(#cp)">
      <text x="{tx:.1}" y="{ty:.1}" font-family="Inter" font-weight="600" font-size="13.5" fill="{title_col}">{clean_name}</text>
      {lines_svg}
    </g>
  </g>
</svg>"##,
        tx = pad_x + 20.0,
        ty = pad_y + 30.0,
    );

    let card = render_svg_card(&svg, out_lw, out_lh, pad_x, pad_y)?;
    cache_put(cache_key, card.clone());
    Some(card)
}

/// Renders the Pen-faithful `+1.5 deg` floating matte note / action slip (`SavedTakeNote`)
/// with soft gallery elevation shadow and crisp wrapped typography.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rotated_note_slip_card(
    body: &str,
    sublabel: &str,
    logical_w: f32,
    logical_h: f32,
    angle_deg: f32,
    dark: bool,
    amber_sublabel: bool,
) -> Option<RotatedCard> {
    let lw = logical_w.round().max(180.0);
    let lh = logical_h.round().max(84.0);
    let cache_key = format!(
        "note:{body}:{sublabel}:{}x{}:{}:{}:{}",
        lw as i32,
        lh as i32,
        (angle_deg * 100.0).round() as i32,
        u8::from(dark),
        u8::from(amber_sublabel),
    );
    if let Some(hit) = cache_get(&cache_key) {
        return Some(hit);
    }

    let rad = angle_deg.to_radians();
    let rot_w = lw * rad.cos().abs() + lh * rad.sin().abs();
    let rot_h = lw * rad.sin().abs() + lh * rad.cos().abs();
    let shadow_pad = 24.0;
    let out_lw = (rot_w + shadow_pad * 2.0).ceil();
    let out_lh = (rot_h + shadow_pad * 2.0).ceil();
    let pad_x = (out_lw - lw) * 0.5;
    let pad_y = (out_lh - lh) * 0.5;
    let cx = out_lw * 0.5;
    let cy = out_lh * 0.5;

    let bg = if dark { "#151923" } else { "#ffffff" };
    let rim = if dark {
        "rgba(255,255,255,0.09)"
    } else {
        "rgba(18,22,31,0.08)"
    };
    let ink = if dark { "#f3f4f6" } else { "#12161f" };
    let sub_col = if amber_sublabel {
        "#f59e0b"
    } else if dark {
        "#8c98ad"
    } else {
        "#5b6472"
    };
    let shadow_col = if dark { "#000000" } else { "#12161f" };
    let shadow_op = if dark { "0.56" } else { "0.14" };

    let has_sub = !sublabel.trim().is_empty();
    let max_chars = (((lw - 40.0) / 7.6).floor() as usize).clamp(20, 42);
    let max_body_lines = if has_sub { 3 } else { 4 };
    let wrapped = wrap_lines(body.trim(), max_chars, max_body_lines);
    let line_h = 21.0_f32;
    let total_text_h = wrapped.len() as f32 * line_h + if has_sub { 22.0 } else { 0.0 };
    let start_y = pad_y + ((lh - total_text_h) * 0.5).max(16.0) + 14.0;

    let mut text_svg = String::new();
    for (i, line) in wrapped.iter().enumerate() {
        let y = start_y + (i as f32) * line_h;
        let clean = svg_escape(line);
        text_svg.push_str(&format!(
            r#"<text x="{:.1}" y="{:.1}" font-family="Inter" font-weight="500" font-size="14" fill="{ink}">{clean}</text>"#,
            pad_x + 20.0,
            y,
        ));
    }
    if has_sub {
        let sy = start_y + (wrapped.len() as f32) * line_h + 6.0;
        let clean_sub = svg_escape(&truncate_chars(sublabel.trim(), max_chars + 4));
        text_svg.push_str(&format!(
            r#"<text x="{:.1}" y="{:.1}" font-family="Inter" font-weight="400" font-size="12.5" fill="{sub_col}">{clean_sub}</text>"#,
            pad_x + 20.0,
            sy,
        ));
    }

    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{out_lw}" height="{out_lh}" viewBox="0 0 {out_lw} {out_lh}">
  <defs>
    <filter id="sh" x="-25%" y="-25%" width="150%" height="150%">
      <feDropShadow dx="0" dy="14" stdDeviation="14" flood-color="{shadow_col}" flood-opacity="{shadow_op}"/>
    </filter>
    <clipPath id="cp">
      <rect x="{pad_x:.1}" y="{pad_y:.1}" width="{lw:.1}" height="{lh:.1}" rx="12" ry="12"/>
    </clipPath>
  </defs>
  <g transform="rotate({angle_deg:.2} {cx:.1} {cy:.1})" filter="url(#sh)">
    <rect x="{pad_x:.1}" y="{pad_y:.1}" width="{lw:.1}" height="{lh:.1}" rx="12" ry="12" fill="{bg}" stroke="{rim}" stroke-width="1"/>
    <g clip-path="url(#cp)">
      {text_svg}
    </g>
  </g>
</svg>"##,
    );

    let card = render_svg_card(&svg, out_lw, out_lh, pad_x, pad_y)?;
    cache_put(cache_key, card.clone());
    Some(card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_file_and_note_cards_render_non_empty_textures() {
        let file = rotated_file_sheet_card(
            "README.md",
            &[
                "# godspeed".to_string(),
                "Focused learning workspace".to_string(),
            ],
            296.0,
            222.0,
            -4.0,
            true,
        )
        .expect("rotated dark file card renders");
        assert!(file.width > 296.0);
        assert!(file.height > 222.0);

        let note = rotated_note_slip_card(
            "Extreme close-up dark glass UI, slow push per shot.",
            "",
            274.0,
            138.0,
            1.5,
            false,
            false,
        )
        .expect("rotated light note card renders");
        assert!(note.width > 274.0);
        assert!(note.height > 138.0);
    }

    #[test]
    fn wrap_lines_bounds_line_count_and_adds_ellipsis_when_truncated() {
        let wrapped = wrap_lines(
            "Extreme close-up dark glass UI, slow push per shot, shallow focus edges, and crisp kinetic transitions across every scene.",
            24,
            3,
        );
        assert_eq!(wrapped.len(), 3);
        assert!(wrapped[2].ends_with("..."));
    }
}
