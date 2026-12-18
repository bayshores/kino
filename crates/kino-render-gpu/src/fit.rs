//! Fits a picture into its layer: an image covers the layer (its edges are cut), a clip stays
//! whole inside it (see-through bars fill the rest). SVG pictures are drawn at the layer's size.

use std::sync::{Arc, OnceLock};

use image::RgbaImage;
use image::imageops::{FilterType, resize};
use tiny_skia::{Pixmap, Transform};

use crate::RenderError;
use crate::raster_cache::{ExternalRgbaFrame, MAX_LAYER_TEXTURE_DIM};

/// Cuts `frame` to the shape of `width` x `height` around its center, then makes it smaller if it
/// is larger than that. A smaller picture keeps its own pixels: the GPU stretches it.
pub fn cover(frame: &ExternalRgbaFrame, width: u32, height: u32) -> Option<ExternalRgbaFrame> {
    let (width, height) = (width.max(1), height.max(1));
    let (fw, fh) = (f64::from(frame.width), f64::from(frame.height));
    let scale = (f64::from(width) / fw).max(f64::from(height) / fh);
    let cut_w = (f64::from(width) / scale).round().clamp(1.0, fw) as u32;
    let cut_h = (f64::from(height) / scale).round().clamp(1.0, fh) as u32;
    if (cut_w, cut_h) == (frame.width, frame.height) && scale >= 1.0 {
        return Some(frame.clone());
    }
    let (x, y) = ((frame.width - cut_w) / 2, (frame.height - cut_h) / 2);
    let row = frame.width as usize * 4;
    let (from, len) = (x as usize * 4, cut_w as usize * 4);
    let mut cut = Vec::with_capacity(len * cut_h as usize);
    for line in frame
        .rgba
        .chunks_exact(row)
        .skip(y as usize)
        .take(cut_h as usize)
    {
        cut.extend_from_slice(&line[from..from + len]);
    }
    let cut = RgbaImage::from_raw(cut_w, cut_h, cut)?;
    let fitted = if scale < 1.0 {
        resize(&cut, width, height, FilterType::Triangle)
    } else {
        cut
    };
    Some(ExternalRgbaFrame {
        width: fitted.width(),
        height: fitted.height(),
        rgba: Arc::new(fitted.into_raw()),
        premultiplied: frame.premultiplied,
        content_hash: frame.content_hash,
    })
}

/// The largest size with the shape of `source` that fits inside `width` x `height`, never larger
/// than the source itself.
pub fn contain_size(source: (u32, u32), width: u32, height: u32) -> (u32, u32) {
    let (sw, sh) = (f64::from(source.0.max(1)), f64::from(source.1.max(1)));
    let scale = (f64::from(width) / sw).min(f64::from(height) / sh).min(1.0);
    (
        (sw * scale).round().max(1.0) as u32,
        (sh * scale).round().max(1.0) as u32,
    )
}

/// Adds see-through bars so `frame` has the shape of `width` x `height`. A frame whose shape is
/// within one pixel of that is returned as it is.
pub fn contain(frame: ExternalRgbaFrame, width: u32, height: u32) -> ExternalRgbaFrame {
    let (fw, fh) = (f64::from(frame.width), f64::from(frame.height));
    let aspect = f64::from(width.max(1)) / f64::from(height.max(1));
    let full_w = (fh * aspect).round().max(fw) as u32;
    let full_h = (fw / aspect).round().max(fh) as u32;
    if full_w <= frame.width + 1 && full_h <= frame.height + 1 {
        return frame;
    }
    let (full_w, full_h) = (
        full_w.min(MAX_LAYER_TEXTURE_DIM).max(frame.width),
        full_h.min(MAX_LAYER_TEXTURE_DIM).max(frame.height),
    );
    let mut rgba = vec![0u8; full_w as usize * full_h as usize * 4];
    let left = ((full_w - frame.width) / 2) as usize;
    let top = ((full_h - frame.height) / 2) as usize;
    let row = frame.width as usize * 4;
    for (y, line) in frame.rgba.chunks_exact(row).enumerate() {
        let at = ((top + y) * full_w as usize + left) * 4;
        rgba[at..at + row].copy_from_slice(line);
    }
    ExternalRgbaFrame {
        width: full_w,
        height: full_h,
        rgba: Arc::new(rgba),
        ..frame
    }
}

/// The size an SVG picture gives itself, in pixels.
pub fn svg_size(markup: &str) -> Result<(u32, u32), RenderError> {
    let size = svg_tree(markup)?.size();
    Ok((
        size.width().round().max(1.0) as u32,
        size.height().round().max(1.0) as u32,
    ))
}

fn svg_tree(markup: &str) -> Result<usvg::Tree, RenderError> {
    let options = usvg::Options {
        fontdb: svg_fonts(),
        font_family: "Inter".to_string(),
        ..usvg::Options::default()
    };
    usvg::Tree::from_str(markup, &options)
        .map_err(|e| RenderError::Render(format!("SVG parse error: {e}")))
}

/// Draws an SVG picture so it covers `width` x `height`. Its words use kino's own fonts.
pub fn svg_cover(markup: &str, width: u32, height: u32) -> Result<ExternalRgbaFrame, RenderError> {
    let width = width.clamp(1, MAX_LAYER_TEXTURE_DIM);
    let height = height.clamp(1, MAX_LAYER_TEXTURE_DIM);
    let tree = svg_tree(markup)?;
    let size = tree.size();
    let (w, h) = (width as f32, height as f32);
    let scale = (w / size.width()).max(h / size.height());
    let place = Transform::from_scale(scale, scale).post_translate(
        (w - size.width() * scale) / 2.0,
        (h - size.height() * scale) / 2.0,
    );
    let mut pixmap = Pixmap::new(width, height)
        .ok_or_else(|| RenderError::Render(format!("no room for a {width}x{height} SVG")))?;
    resvg::render(&tree, place, &mut pixmap.as_mut());
    Ok(ExternalRgbaFrame {
        width,
        height,
        rgba: Arc::new(pixmap.take()),
        premultiplied: true,
        content_hash: 0,
    })
}

fn svg_fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut fonts = usvg::fontdb::Database::new();
            for bytes in kino_text::bundled_font_files() {
                fonts.load_font_source(usvg::fontdb::Source::Binary(bytes));
            }
            Arc::new(fonts)
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 4x2 picture: its left half is red, its right half is blue.
    fn halves() -> ExternalRgbaFrame {
        let row: Vec<u8> = [
            [255, 0, 0, 255],
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            [0, 0, 255, 255],
        ]
        .concat();
        ExternalRgbaFrame {
            width: 4,
            height: 2,
            rgba: Arc::new([row.clone(), row].concat()),
            premultiplied: true,
            content_hash: 7,
        }
    }

    #[test]
    fn cover_cuts_the_sides_and_contain_adds_bars() {
        let square = cover(&halves(), 2, 2).unwrap();
        assert_eq!((square.width, square.height), (2, 2));
        assert_eq!(square.rgba[..8], [255, 0, 0, 255, 0, 0, 255, 255]);

        assert_eq!(contain_size((1920, 1080), 400, 400), (400, 225));
        let barred = contain(halves(), 100, 100);
        assert_eq!((barred.width, barred.height), (4, 4));
        assert_eq!(barred.rgba[3], 0, "the top bar is see-through");
        assert_eq!(barred.rgba[16..20], [255, 0, 0, 255]);
    }

    #[test]
    fn svg_pictures_cover_the_layer_and_draw_words() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#00ff00"/><text x="12" y="16" font-size="18" font-family="Inter" fill="#000000">A</text></svg>"##;
        let frame = svg_cover(svg, 80, 80).unwrap();
        assert_eq!(frame.rgba[..4], [0, 255, 0, 255], "no gap at the corner");
        let dark = frame.rgba.as_chunks::<4>().0.iter().any(|px| px[1] < 40);
        assert!(dark, "the letter is drawn");
    }
}
