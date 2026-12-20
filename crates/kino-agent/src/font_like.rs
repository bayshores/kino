//! library {topic:"fonts", like, region?, text?, count?}: the faces whose letters look most like the
//! lettering in a picture (the region given, else the largest lettering box kino finds), as
//! font-like.mjs fontsLikeText ranks them. kino measures the lettering in the crop (stroke weight,
//! letter width, slant, corners, stroke contrast, edge roughness, dots) and the same measures on
//! sample letters it draws in each installed face, then ranks the faces by the distance between the
//! two.
//!
//! Candidates: every installed face (bundled, uploaded, downloaded). Not ported: the catalog
//! families of the measured class that the original downloads (its lookFamilies is the catalog
//! search native kino does not have), saved reference frames (`yt:` ids; native kino keeps no frame
//! strips) and house memory's "seen before" marks. A face's measures are kept in memory, keyed by
//! the measure version, the face's source, its weight and the sample text, 2048 entries at most
//! (least recently used first).

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use image::RgbaImage;
use lru::LruCache;
use serde_json::{Value, json};
use skrifa::MetadataProvider;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};

use crate::{AgentError, AgentService, CallerContext, ToolResponse};

// The height the lettering block is scaled to before measuring, so pixel measures compare across
// sizes. GUESS (the original's): big enough for a 2 px stroke on light faces.
const NORMAL_HEIGHT: f64 = 64.0;
/// Letters drawn for a face when the call gives no text.
pub(crate) const SAMPLE_TEXT: &str = "HAMBURGEFONS";
const SHOWN: usize = 8;
// Raised whenever measure_ink changes, so kept measures of an older version are measured again.
const MEASURE_VERSION: u32 = 2;
// Steps between a dotted and a solid lettering, and the dot share from which a lettering counts as
// dotted (the original's GUESSes, from its product-film crop).
const DOT_CLASS_STEPS: f64 = 4.0;
const DOTTED: f64 = 0.4;
// The longest side the picture is scaled to before kino looks for lettering boxes.
const SEARCH_SIDE: f64 = 1920.0;
const BOXES_KEPT: usize = 8;
const OTHER_BOXES: usize = 3;
// The ink height under which stroke weight, contrast and slant are not measurable.
const SMALLEST_LETTERS: i64 = 24;
// Faces' measures kept in memory (each is seven numbers).
const MEASURES_KEPT: usize = 2048;

/// How far apart two faces are on one measure before it counts as one step of difference, and the
/// words for each direction (font-like.mjs MEASURES, in its order).
const MEASURES: [(&str, f64, &str, &str); 7] = [
    ("weight", 0.025, "heavier", "lighter"),
    ("width", 0.12, "wider", "more condensed"),
    ("slant", 5.0, "more slanted", "more upright"),
    ("corners", 0.2, "squarer corners", "rounder corners"),
    (
        "contrast",
        0.2,
        "more stroke contrast",
        "less stroke contrast",
    ),
    ("rough", 0.06, "rougher edges", "cleaner edges"),
    ("dots", 0.25, "more dotted", "solid strokes"),
];

/// The measures of one lettering (font-like.mjs measureInk's answer).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Measures {
    pub weight: f64,
    pub width: f64,
    pub slant: f64,
    pub corners: f64,
    pub contrast: f64,
    pub rough: f64,
    pub dots: f64,
}

impl Measures {
    fn get(&self, key: &str) -> f64 {
        match key {
            "weight" => self.weight,
            "width" => self.width,
            "slant" => self.slant,
            "corners" => self.corners,
            "contrast" => self.contrast,
            "rough" => self.rough,
            _ => self.dots,
        }
    }

    fn pairs(&self) -> [(&'static str, f64); 7] {
        [
            ("weight", self.weight),
            ("width", self.width),
            ("slant", self.slant),
            ("corners", self.corners),
            ("contrast", self.contrast),
            ("rough", self.rough),
            ("dots", self.dots),
        ]
    }

    fn to_json(self) -> Value {
        Value::Object(
            self.pairs()
                .iter()
                .map(|(key, value)| ((*key).to_string(), json!(value)))
                .collect(),
        )
    }
}

/// JavaScript's Math.round (halves round up).
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    js_round(value * scale) / scale
}

/// A number as JavaScript prints it (no "-0", no trailing ".0").
fn num(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    format!("{value}")
}

fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// 1 where something is, row by row.
struct Mask {
    ink: Vec<u8>,
    width: usize,
    height: usize,
}

impl Mask {
    fn at(&self, x: i64, y: i64) -> u8 {
        if x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height {
            self.ink[y as usize * self.width + x as usize]
        } else {
            0
        }
    }
}

fn gray_of(image: &RgbaImage) -> Vec<u8> {
    image
        .pixels()
        .map(|p| {
            js_round(0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]))
                as u8
        })
        .collect()
}

/// Otsu's threshold of a gray histogram.
fn otsu(gray: &[u8]) -> u8 {
    let mut histogram = [0f64; 256];
    for &value in gray {
        histogram[value as usize] += 1.0;
    }
    let total = gray.len() as f64;
    let sum: f64 = (0..256).map(|i| i as f64 * histogram[i]).sum();
    let (mut below, mut sum_below, mut best, mut threshold) = (0.0, 0.0, 0.0, 128u8);
    for (i, &count) in histogram.iter().enumerate() {
        below += count;
        if below == 0.0 || below == total {
            continue;
        }
        sum_below += i as f64 * count;
        let above = total - below;
        let between = below * above * (sum_below / below - (sum - sum_below) / above).powi(2);
        if between > best {
            best = between;
            threshold = i as u8;
        }
    }
    threshold
}

/// Ink of an image: 1 where the lettering is, the side of Otsu's threshold the border pixels are
/// not on (white letters on a dark plate and dark letters on paper both work).
fn ink_mask(image: &RgbaImage) -> Mask {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let gray = gray_of(image);
    let threshold = otsu(&gray);
    let (mut border, mut bright) = (0usize, 0usize);
    for x in 0..width {
        for y in [0, height - 1] {
            border += 1;
            bright += usize::from(gray[y * width + x] > threshold);
        }
    }
    for y in 0..height {
        for x in [0, width - 1] {
            border += 1;
            bright += usize::from(gray[y * width + x] > threshold);
        }
    }
    let ink_is_dark = bright * 2 >= border;
    let ink = gray
        .iter()
        .map(|&value| {
            u8::from(if ink_is_dark {
                value <= threshold
            } else {
                value > threshold
            })
        })
        .collect();
    Mask { ink, width, height }
}

/// The ink's box: (x, y, width, height).
fn bounds(mask: &Mask) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (mask.width, mask.height, 0usize, 0usize);
    let mut any = false;
    for y in 0..mask.height {
        for x in 0..mask.width {
            if mask.ink[y * mask.width + x] != 0 {
                any = true;
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
        }
    }
    any.then(|| (x0, y0, x1 - x0 + 1, y1 - y0 + 1))
}

/// Bilinear sample of channel `c` at (u, v) in pixel coordinates (centers at .5), edges clamped.
fn bilinear(
    width: usize,
    height: usize,
    value: impl Fn(usize, usize) -> f64,
    u: f64,
    v: f64,
) -> f64 {
    let x = (u - 0.5).clamp(0.0, (width - 1) as f64);
    let y = (v - 0.5).clamp(0.0, (height - 1) as f64);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
    let (fx, fy) = (x - x0 as f64, y - y0 as f64);
    let top = value(x0, y0) * (1.0 - fx) + value(x1, y0) * fx;
    let bottom = value(x0, y1) * (1.0 - fx) + value(x1, y1) * fx;
    top * (1.0 - fy) + bottom * fy
}

/// A canvas drawImage(source, sx, sy, sw, sh, 0, 0, dw, dh) with smoothing.
fn draw_scaled(source: &RgbaImage, region: [f64; 4], dw: u32, dh: u32) -> RgbaImage {
    let [sx, sy, sw, sh] = region;
    let (width, height) = (source.width() as usize, source.height() as usize);
    let raw = source.as_raw();
    let mut out = RgbaImage::new(dw.max(1), dh.max(1));
    for (x, y, pixel) in out.enumerate_pixels_mut() {
        let u = sx + (f64::from(x) + 0.5) * sw / f64::from(dw.max(1));
        let v = sy + (f64::from(y) + 0.5) * sh / f64::from(dh.max(1));
        for c in 0..4 {
            let value = bilinear(
                width,
                height,
                |px, py| f64::from(raw[(py * width + px) * 4 + c]),
                u,
                v,
            );
            pixel[c] = js_round(value).clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// The lettering of a picture in `region`, scaled so its ink block is NORMAL_HEIGHT x lines high,
/// white ink on black, thresholded at half.
fn normalized(source: &RgbaImage, region: [f64; 4], lines: usize) -> Option<Mask> {
    let first = draw_scaled(
        source,
        region,
        js_round(region[2]).max(1.0) as u32,
        js_round(region[3]).max(1.0) as u32,
    );
    let mask = ink_mask(&first);
    let (bx, by, bw, bh) = bounds(&mask)?;
    if bh < 4 {
        return None;
    }
    let scale = NORMAL_HEIGHT * lines as f64 / bh as f64;
    let pad = 4.0;
    let width = (js_round(bw as f64 * scale) as usize + 8).max(8);
    let height = js_round(bh as f64 * scale) as usize + 8;
    let (right, bottom) = (pad + bw as f64 * scale, pad + bh as f64 * scale);
    let mut ink = vec![0u8; width * height];
    for y in 0..height {
        for x in 0..width {
            let (cx, cy) = (x as f64 + 0.5, y as f64 + 0.5);
            if cx < pad || cy < pad || cx > right || cy > bottom {
                continue;
            }
            let value = bilinear(
                bw,
                bh,
                |px, py| {
                    if mask.ink[(by + py) * mask.width + bx + px] != 0 {
                        255.0
                    } else {
                        0.0
                    }
                },
                (cx - pad) / scale,
                (cy - pad) / scale,
            );
            ink[y * width + x] = u8::from(value > 127.0);
        }
    }
    Some(Mask { ink, width, height })
}

/// A connected piece of ink (4-neighbors).
#[derive(Clone)]
struct Piece {
    area: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

fn pieces(mask: &Mask) -> Vec<Piece> {
    let (width, height) = (mask.width, mask.height);
    let mut label = vec![false; width * height];
    let mut found = Vec::new();
    let mut stack = Vec::new();
    for start in 0..mask.ink.len() {
        if mask.ink[start] == 0 || label[start] {
            continue;
        }
        let mut piece = Piece {
            area: 0,
            x0: width,
            y0: height,
            x1: 0,
            y1: 0,
        };
        label[start] = true;
        stack.push(start);
        while let Some(at) = stack.pop() {
            let (x, y) = (at % width, at / width);
            piece.area += 1;
            piece.x0 = piece.x0.min(x);
            piece.x1 = piece.x1.max(x);
            piece.y0 = piece.y0.min(y);
            piece.y1 = piece.y1.max(y);
            let next = [
                (x > 0).then(|| at - 1),
                (x + 1 < width).then(|| at + 1),
                (y > 0).then(|| at - width),
                (y + 1 < height).then(|| at + width),
            ];
            for n in next.into_iter().flatten() {
                if mask.ink[n] != 0 && !label[n] {
                    label[n] = true;
                    stack.push(n);
                }
            }
        }
        found.push(piece);
    }
    found
}

/// Letters as column runs: ink columns, joined across gaps under `join` of the height.
fn letter_runs(mask: &Mask, join: f64) -> Vec<(usize, usize)> {
    let (width, height) = (mask.width, mask.height);
    let has: Vec<bool> = (0..width)
        .map(|x| (0..height).any(|y| mask.ink[y * width + x] != 0))
        .collect();
    let mut runs = Vec::new();
    let mut x = 0;
    while x < width {
        if !has[x] {
            x += 1;
            continue;
        }
        let mut end = x;
        loop {
            while end + 1 < width && has[end + 1] {
                end += 1;
            }
            let mut gap = end + 1;
            while gap < width && !has[gap] {
                gap += 1;
            }
            if gap < width && ((gap - end - 1) as f64) < join * height as f64 {
                end = gap;
                continue;
            }
            break;
        }
        runs.push((x, end));
        x = end + 1;
    }
    runs
}

/// The measures of one ink mask (already normalized). `letters`: how many letters it holds.
fn measure_ink(mask: &Mask, letters: Option<usize>, lines: usize) -> Option<Measures> {
    let (width, height) = (mask.width as i64, mask.height as i64);
    let line_height = height as f64 / lines as f64;
    let at = |x: i64, y: i64| mask.at(x, y);
    // Edge pixels before and after a 3x3 majority smoothing: rough edges lose more of them.
    let mut smooth = Mask {
        ink: vec![0; mask.ink.len()],
        width: mask.width,
        height: mask.height,
    };
    for y in 0..height {
        for x in 0..width {
            let mut count = 0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    count += at(x + dx, y + dy);
                }
            }
            smooth.ink[(y * width + x) as usize] = u8::from(count >= 5);
        }
    }
    let (mut area, mut edge, mut smooth_edge) = (0usize, 0usize, 0usize);
    for y in 0..height {
        for x in 0..width {
            if at(x, y) != 0 {
                area += 1;
                if at(x - 1, y) == 0 || at(x + 1, y) == 0 || at(x, y - 1) == 0 || at(x, y + 1) == 0
                {
                    edge += 1;
                }
            }
            let s = |x, y| smooth.at(x, y);
            if s(x, y) != 0
                && (s(x - 1, y) == 0 || s(x + 1, y) == 0 || s(x, y - 1) == 0 || s(x, y + 1) == 0)
            {
                smooth_edge += 1;
            }
        }
    }
    if area == 0 {
        return None;
    }
    // Stroke thickness: ink area over half its outline.
    let stroke = (2 * area) as f64 / edge.max(1) as f64;
    // Stem thickness (horizontal runs) against bar thickness (vertical runs).
    let runs = |horizontal: bool| {
        let mut found = Vec::new();
        let (outer, inner) = if horizontal {
            (height, width)
        } else {
            (width, height)
        };
        for o in 0..outer {
            let mut run = 0.0;
            for i in 0..=inner {
                let value = i < inner && (if horizontal { at(i, o) } else { at(o, i) }) != 0;
                if value {
                    run += 1.0;
                } else if run > 0.0 {
                    found.push(run);
                    run = 0.0;
                }
            }
        }
        median(&mut found)
    };
    let (stems, bars) = (runs(true), runs(false));
    let contrast = if stems > 0.0 && bars > 0.0 {
        1.0 - stems.min(bars) / stems.max(bars)
    } else {
        0.0
    };
    // Dots: small, square-ish, filled pieces; their share of the ink.
    let dot_area: usize = pieces(mask)
        .iter()
        .filter(|piece| {
            let (w, h) = (
                (piece.x1 - piece.x0 + 1) as f64,
                (piece.y1 - piece.y0 + 1) as f64,
            );
            w < 0.3 * line_height
                && h < 0.3 * line_height
                && w / h > 0.5
                && w / h < 2.0
                && piece.area as f64 / (w * h) > 0.55
                && piece.area > 3
        })
        .map(|piece| piece.area)
        .sum();
    let dots = dot_area as f64 / area as f64;
    // Letters: given, else column runs. Width: the letters' ink width each, against the line height.
    let column_runs = letter_runs(mask, if dots >= DOTTED { 0.1 } else { 0.0 });
    let count = letters
        .filter(|n| *n > 0)
        .unwrap_or(column_runs.len())
        .max(1) as f64;
    let ink_width: usize = column_runs.iter().map(|(a, b)| b - a + 1).sum();
    let lines_f = lines as f64;
    let width_ratio = ink_width as f64 / lines_f / (count / lines_f) / line_height;
    // Slant: the shear that makes the column profile sharpest, -30 to 30 degrees, nearest upright
    // first so a near tie keeps the smaller slant.
    let (mut slant, mut sharpest) = (0i32, -1.0f64);
    let mut profile = vec![0f64; (width + 2 * height) as usize];
    for i in 0..61i32 {
        let degrees = if i % 2 == 1 { (i + 1) / 2 } else { -i / 2 };
        let shear = (f64::from(degrees) * std::f64::consts::PI / 180.0).tan();
        profile.iter_mut().for_each(|value| *value = 0.0);
        for y in 0..height {
            for x in 0..width {
                if at(x, y) != 0 {
                    let index = js_round(
                        x as f64 + (y as f64 - height as f64 / 2.0) * shear + height as f64,
                    );
                    if index >= 0.0 && (index as usize) < profile.len() {
                        profile[index as usize] += 1.0;
                    }
                }
            }
        }
        let score: f64 = profile.iter().map(|value| value * value).sum();
        if score > sharpest * 1.001 {
            sharpest = score;
            slant = degrees;
        }
    }
    // Corners per letter run.
    let mut corners = Vec::new();
    for &(a, b) in &column_runs {
        let (a, b) = (a as i64, b as i64);
        let mut n = 0usize;
        let (mut y0, mut y1) = (height, 0i64);
        for y in 0..height {
            for x in a..=b {
                if at(x, y) != 0 {
                    n += 1;
                    y0 = y0.min(y);
                    y1 = y1.max(y);
                }
            }
        }
        if n < 10 {
            continue;
        }
        let (w, h) = (b - a + 1, y1 - y0 + 1);
        let side = (js_round(0.2 * w.min(h) as f64) as i64).max(2);
        let mut in_corners = 0usize;
        for (cx, cy) in [
            (a, y0),
            (b - side + 1, y0),
            (a, y1 - side + 1),
            (b - side + 1, y1 - side + 1),
        ] {
            for y in cy..cy + side {
                for x in cx..cx + side {
                    in_corners += usize::from(at(x, y));
                }
            }
        }
        let density = n as f64 / (w * h) as f64;
        corners.push(in_corners as f64 / (4 * side * side) as f64 / density.max(0.05));
    }
    Some(Measures {
        weight: round_to(stroke / line_height, 3),
        width: round_to(width_ratio, 3),
        slant: f64::from(slant),
        corners: round_to(median(&mut corners).min(2.0) / 2.0, 3),
        contrast: round_to(contrast, 3),
        rough: round_to(
            if smooth_edge > 0 {
                (edge as f64 / smooth_edge as f64 - 1.0).max(0.0)
            } else {
                0.0
            },
            3,
        ),
        dots: round_to(dots, 3),
    })
}

/// Builds a tiny-skia path from a glyph outline drawn at pixel size, Y flipped at `origin`.
struct PathPen {
    builder: tiny_skia::PathBuilder,
    origin: (f32, f32),
}

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.builder.move_to(self.origin.0 + x, self.origin.1 - y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.builder.line_to(self.origin.0 + x, self.origin.1 - y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let (ox, oy) = self.origin;
        self.builder.quad_to(ox + cx0, oy - cy0, ox + x, oy - y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (ox, oy) = self.origin;
        self.builder
            .cubic_to(ox + cx0, oy - cy0, ox + cx1, oy - cy1, ox + x, oy - y);
    }
    fn close(&mut self) {
        self.builder.close();
    }
}

/// Draws `text` in a face (black on white, 160 px) and measures it (font-like.mjs measureFace).
fn measure_face(bytes: &[u8], text: &str) -> Option<Measures> {
    let shaper = rustybuzz::Face::from_slice(bytes, 0)?;
    let font = skrifa::FontRef::new(bytes).ok()?;
    let size = 160.0f64;
    let scale = size / f64::from(shaper.units_per_em());
    let lines: Vec<&str> = text.split('\n').collect();
    let laid: Vec<rustybuzz::GlyphBuffer> = lines
        .iter()
        .map(|line| {
            let mut buffer = rustybuzz::UnicodeBuffer::new();
            buffer.push_str(line);
            rustybuzz::shape(&shaper, &[], buffer)
        })
        .collect();
    let widest = laid
        .iter()
        .map(|run| {
            run.glyph_positions()
                .iter()
                .map(|p| f64::from(p.x_advance))
                .sum::<f64>()
                * scale
        })
        .fold(10.0f64, f64::max);
    let width = (widest + size).ceil() as u32;
    let height = (lines.len() as f64 * size * 1.4 + size).ceil() as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    pixmap.fill(tiny_skia::Color::WHITE);
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
    let outlines = font.outline_glyphs();
    for (row, run) in laid.iter().enumerate() {
        let mut x = size / 2.0;
        let baseline = size * 1.2 + row as f64 * size * 1.4;
        for (info, position) in run.glyph_infos().iter().zip(run.glyph_positions()) {
            if let Some(glyph) = outlines.get(skrifa::GlyphId::new(info.glyph_id)) {
                let mut pen = PathPen {
                    builder: tiny_skia::PathBuilder::new(),
                    origin: (
                        (x + f64::from(position.x_offset) * scale) as f32,
                        (baseline - f64::from(position.y_offset) * scale) as f32,
                    ),
                };
                let settings =
                    DrawSettings::unhinted(Size::new(size as f32), LocationRef::default());
                if glyph.draw(settings, &mut pen).is_ok()
                    && let Some(path) = pen.builder.finish()
                {
                    pixmap.fill_path(
                        &path,
                        &paint,
                        tiny_skia::FillRule::Winding,
                        tiny_skia::Transform::identity(),
                        None,
                    );
                }
            }
            x += f64::from(position.x_advance) * scale;
        }
    }
    let image = RgbaImage::from_raw(width, height, pixmap.take())?;
    let mask = normalized(
        &image,
        [0.0, 0.0, f64::from(width), f64::from(height)],
        lines.len(),
    )?;
    let letters = text.chars().filter(|c| !c.is_whitespace()).count();
    measure_ink(&mask, (letters > 0).then_some(letters), lines.len())
}

/// Each measure's difference in steps (candidate minus reference), largest first.
fn differences(reference: &Measures, candidate: &Measures) -> Vec<(&'static str, f64)> {
    // Dots make every edge look rough, so rough edges do not count when either side is dotted.
    let dotted = reference.dots >= DOTTED || candidate.dots >= DOTTED;
    let mut steps: Vec<(&'static str, f64)> = MEASURES
        .iter()
        .filter(|(key, ..)| !(dotted && *key == "rough"))
        .map(|&(key, scale, ..)| {
            let step = match key {
                "slant" => (candidate.slant.abs() - reference.slant.abs()) / scale,
                "dots" => {
                    (f64::from(u8::from(candidate.dots >= DOTTED))
                        - f64::from(u8::from(reference.dots >= DOTTED)))
                        * DOT_CLASS_STEPS
                }
                _ => (candidate.get(key) - reference.get(key)) / scale,
            };
            (key, step)
        })
        .collect();
    steps.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    steps
}

fn distance(reference: &Measures, candidate: &Measures) -> f64 {
    let steps = differences(reference, candidate);
    let sum: f64 = steps.iter().map(|(_, step)| step * step).sum();
    round_to((sum / steps.len() as f64).sqrt(), 2)
}

/// "heavier, more condensed": the measures that differ by a step or more, at most two.
fn difference_words(reference: &Measures, candidate: &Measures) -> String {
    let words: Vec<&str> = differences(reference, candidate)
        .into_iter()
        .filter(|(_, step)| step.abs() >= 1.0)
        .take(2)
        .filter_map(|(key, step)| {
            MEASURES
                .iter()
                .find(|m| m.0 == key)
                .map(|m| if step > 0.0 { m.2 } else { m.3 })
        })
        .collect();
    if words.is_empty() {
        "close on every measure".into()
    } else {
        words.join(", ")
    }
}

/// The plain words for a lettering's class (font-like.mjs classWords).
fn class_words(measures: &Measures) -> Vec<&'static str> {
    let mut words = Vec::new();
    if measures.dots >= DOTTED {
        words.push("dot-matrix");
    }
    if measures.rough >= 0.12 || measures.slant.abs() >= 12.0 {
        words.push("brush");
    }
    if measures.width < 0.6 {
        words.push("condensed");
    }
    if measures.width > 0.95 {
        words.push("extended");
    }
    let shaped = !words.is_empty() && (words[0] == "dot-matrix" || words.contains(&"brush"));
    if measures.weight >= 0.16 && !shaped {
        words.push("heavy");
    }
    if measures.weight <= 0.07 && !shaped {
        words.push("light");
    }
    if measures.contrast >= 0.45 {
        words.push("serif");
    }
    if measures.corners <= 0.25 && measures.dots < DOTTED {
        words.push("rounded");
    }
    words
}

/// The lettering's own look in `region`: (fill as hex, ink height over the picture's height).
fn ink_look(image: &RgbaImage, region: [f64; 4]) -> Option<(String, f64)> {
    let [rx, ry, rw, rh] = region.map(js_round);
    let crop = draw_scaled(
        image,
        [rx, ry, rw, rh],
        rw.max(1.0) as u32,
        rh.max(1.0) as u32,
    );
    let mask = ink_mask(&crop);
    let (_, _, _, box_height) = bounds(&mask)?;
    let (mut sum, mut count) = ([0f64; 3], 0f64);
    for (i, pixel) in crop.pixels().enumerate() {
        if mask.ink[i] != 0 {
            for c in 0..3 {
                sum[c] += f64::from(pixel[c]);
            }
            count += 1.0;
        }
    }
    let fill = format!(
        "#{}",
        sum.iter()
            .map(|value| format!("{:02x}", js_round(value / count) as u8))
            .collect::<String>()
    );
    let share = js_round(box_height as f64 / f64::from(image.height()) * 1000.0) / 1000.0;
    Some((fill, share))
}

/// A box (x0, y0, x1, y1) with the boxes it was merged from.
#[derive(Clone)]
struct LineBox {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    parts: Vec<LineBox>,
}

/// The boxes of the lines in a mask: its pixels joined along the line (6 px each way) and 1 px
/// across it, pieces at least 8 x 5 px, and pieces on one row merged when the gap between them is
/// under 1.5 line heights.
fn line_boxes(mask: &[u8], width: usize, height: usize) -> Vec<LineBox> {
    let mut joined = vec![0u8; width * height];
    let reach = 6i64;
    for y in 0..height {
        let mut last = -1_000_000_000i64;
        for x in 0..width {
            if mask[y * width + x] != 0 {
                last = x as i64;
            }
            if x as i64 - last <= reach {
                joined[y * width + x] = 1;
            }
        }
        let mut last = 1_000_000_000i64;
        for x in (0..width).rev() {
            if mask[y * width + x] != 0 {
                last = x as i64;
            }
            if last - x as i64 <= reach {
                joined[y * width + x] = 1;
            }
        }
    }
    let mut tall = vec![0u8; width * height];
    for y in 0..height {
        for x in 0..width {
            if joined[y * width + x] != 0 {
                tall[y * width + x] = 1;
                if y > 0 {
                    tall[(y - 1) * width + x] = 1;
                }
                if y + 1 < height {
                    tall[(y + 1) * width + x] = 1;
                }
            }
        }
    }
    let mut boxes: Vec<LineBox> = pieces(&Mask {
        ink: tall,
        width,
        height,
    })
    .into_iter()
    .filter(|p| p.y1 - p.y0 + 1 >= 5 && p.x1 - p.x0 + 1 >= 8)
    .map(|p| LineBox {
        x0: p.x0,
        y0: p.y0,
        x1: p.x1,
        y1: p.y1,
        parts: Vec::new(),
    })
    .collect();
    let mut merged = true;
    while merged {
        merged = false;
        let mut i = 0;
        while i < boxes.len() {
            let mut j = i + 1;
            while j < boxes.len() {
                let (a, b) = (&boxes[i], &boxes[j]);
                let (ha, hb) = ((a.y1 - a.y0 + 1) as f64, (b.y1 - b.y0 + 1) as f64);
                let overlap = a.y1.min(b.y1) as f64 - a.y0.max(b.y0) as f64 + 1.0;
                let gap = a.x0.max(b.x0) as f64 - a.x1.min(b.x1) as f64 - 1.0;
                if overlap >= 0.6 * ha.min(hb)
                    && gap < 1.5 * ha.max(hb)
                    && ha.max(hb) < 3.0 * ha.min(hb)
                {
                    let parts_of = |line: &LineBox| {
                        if line.parts.is_empty() {
                            vec![line.clone()]
                        } else {
                            line.parts.clone()
                        }
                    };
                    let mut parts = parts_of(a);
                    parts.extend(parts_of(b));
                    boxes[i] = LineBox {
                        x0: a.x0.min(b.x0),
                        y0: a.y0.min(b.y0),
                        x1: a.x1.max(b.x1),
                        y1: a.y1.max(b.y1),
                        parts,
                    };
                    boxes.remove(j);
                    j = i + 1;
                    merged = true;
                    continue;
                }
                j += 1;
            }
            i += 1;
        }
    }
    boxes
}

/// The picture's lettering boxes, largest first: [x, y, width, height] in the picture's pixels
/// (font-like.mjs letteringBoxes, with its numbers).
fn lettering_boxes(image: &RgbaImage) -> Vec<[f64; 4]> {
    let factor = (SEARCH_SIDE / f64::from(image.width().max(image.height()))).min(1.0);
    let width = js_round(f64::from(image.width()) * factor).max(1.0) as usize;
    let height = js_round(f64::from(image.height()) * factor).max(1.0) as usize;
    let canvas = draw_scaled(
        image,
        [
            0.0,
            0.0,
            f64::from(image.width()),
            f64::from(image.height()),
        ],
        width as u32,
        height as u32,
    );
    let gray = gray_of(&canvas);
    let mut edge = vec![0u8; width * height];
    for y in 1..height.saturating_sub(1) {
        for x in 1..width.saturating_sub(1) {
            let at = y * width + x;
            let step = (i32::from(gray[at + 1]) - i32::from(gray[at - 1])).abs()
                + (i32::from(gray[at + width]) - i32::from(gray[at - width])).abs();
            edge[at] = u8::from(step >= 40);
        }
    }
    let white: Vec<u8> = gray.iter().map(|&g| u8::from(g >= 225)).collect();
    let mut boxes = line_boxes(&edge, width, height);
    boxes.extend(line_boxes(&white, width, height));
    let mut found: Vec<[f64; 4]> = Vec::new();
    let mut kept: Vec<LineBox> = Vec::new();
    let mut at = 0;
    while at < boxes.len() {
        let line = boxes[at].clone();
        at += 1;
        let (w, h) = (line.x1 - line.x0 + 1, line.y1 - line.y0 + 1);
        let try_parts = |boxes: &mut Vec<LineBox>| boxes.extend(line.parts.iter().cloned());
        if (w as f64) < 1.2 * h as f64 || h as f64 > 0.45 * height as f64 {
            try_parts(&mut boxes);
            continue;
        }
        let crop =
            image::imageops::crop_imm(&canvas, line.x0 as u32, line.y0 as u32, w as u32, h as u32)
                .to_image();
        let mask = ink_mask(&crop);
        let ink: usize = mask.ink.iter().map(|&v| usize::from(v)).sum();
        let share = ink as f64 / (w * h) as f64;
        if !(0.08..=0.75).contains(&share) {
            try_parts(&mut boxes);
            continue;
        }
        let letters = letter_runs(&mask, 0.0);
        let mut widths: Vec<f64> = letters.iter().map(|(a, b)| (b - a + 1) as f64).collect();
        let least = if h as f64 > height as f64 / 10.0 {
            3
        } else {
            2
        };
        if letters.len() < least || median(&mut widths) < 0.2 * h as f64 {
            try_parts(&mut boxes);
            continue;
        }
        let mut edges = 0usize;
        for yy in line.y0..=line.y1 {
            for xx in line.x0..=line.x1 {
                edges += usize::from(edge[yy * width + xx]);
            }
        }
        if (edges as f64 / (w * h) as f64) < 0.09 {
            try_parts(&mut boxes);
            continue;
        }
        let shared = |other: &LineBox| {
            let across = (line.x1.min(other.x1) as i64 - line.x0.max(other.x0) as i64 + 1).max(0);
            let down = (line.y1.min(other.y1) as i64 - line.y0.max(other.y0) as i64 + 1).max(0);
            (across * down) as f64
        };
        if kept.iter().any(|other| {
            let other_area = ((other.x1 - other.x0 + 1) * (other.y1 - other.y0 + 1)) as f64;
            shared(other) > 0.5 * ((w * h) as f64).min(other_area)
        }) {
            continue;
        }
        // Padded by a tenth of the line height, back in the picture's pixels.
        let pad = (js_round(h as f64 * 0.1) as usize).max(1);
        let x = line.x0.saturating_sub(pad);
        let y = line.y0.saturating_sub(pad);
        let right = width.min(line.x1 + 1 + pad);
        let bottom = height.min(line.y1 + 1 + pad);
        kept.push(line);
        found.push([
            js_round(x as f64 / factor),
            js_round(y as f64 / factor),
            js_round((right - x) as f64 / factor),
            js_round((bottom - y) as f64 / factor),
        ]);
    }
    found.sort_by(|a, b| (b[2] * b[3]).total_cmp(&(a[2] * a[3])));
    found.truncate(BOXES_KEPT);
    found
}

fn stance(measures: &Measures) -> String {
    if measures.slant.abs() >= 12.0 {
        format!("script {} deg", num(measures.slant))
    } else {
        "upright".into()
    }
}

/// "face vs ref: weight 0.16 vs 0.17, ...": what a face was matched on.
fn matched_on(reference: &Measures, measures: &Measures, measurable: bool) -> String {
    let refd = |value: String| {
        if measurable {
            value
        } else {
            "not measured".into()
        }
    };
    format!(
        "face vs ref: weight {} vs {}, width {} vs {}, contrast {} vs {}, {} vs {}",
        num(measures.weight),
        refd(num(reference.weight)),
        num(measures.width),
        num(reference.width),
        num(measures.contrast),
        refd(num(reference.contrast)),
        stance(measures),
        refd(stance(reference)),
    )
}

/// Whether `text` names the family: its words, not letters inside a longer word.
fn names(text: &str, family: &str) -> bool {
    let text = text.to_lowercase();
    let family = family.to_lowercase();
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    text.match_indices(&family).any(|(at, _)| {
        !word(text[..at].chars().next_back()) && !word(text[at + family.len()..].chars().next())
    })
}

/// The fact the project knows about a face (font-like.mjs faceNote): the person turned it down.
fn face_note(family: &str, rejected: &[String]) -> Option<String> {
    rejected
        .iter()
        .find(|text| names(text, family))
        .map(|text| {
            let short = String::from_utf16_lossy(&text.encode_utf16().take(60).collect::<Vec<_>>());
            format!("named in text the person turned down: \"{short}\"")
        })
}

fn kept_measures() -> &'static Mutex<LruCache<String, Option<Measures>>> {
    static KEPT: OnceLock<Mutex<LruCache<String, Option<Measures>>>> = OnceLock::new();
    KEPT.get_or_init(|| Mutex::new(LruCache::new(NonZeroUsize::new(MEASURES_KEPT).unwrap())))
}

fn bad(message: impl std::fmt::Display) -> AgentError {
    AgentError::InvalidInput(format!("fonts like: {message}"))
}

/// The picture to measure and the region in its pixels, from `like` and `region`
/// (font-like.mjs letteringSource), with the boxes kino found when no region was given.
type Source = (RgbaImage, [f64; 4], Option<(usize, Vec<[f64; 4]>)>);

fn lettering_source(input: &Value) -> Result<Source, AgentError> {
    let text = match input.get("like") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    if text.starts_with("yt:") {
        return Err(bad("saved references are not available here."));
    }
    if !Path::new(&text).is_absolute() {
        return Err(bad(format!(
            "like takes an absolute path of a picture (PNG or JPEG) or a saved reference id with t (like:\"yt:<id>\", t:<seconds>); \"{text}\" is neither."
        )));
    }
    let image = image::open(&text).map_err(bad)?.to_rgba8();
    let (iw, ih) = (f64::from(image.width()), f64::from(image.height()));
    let given: Option<[f64; 4]> = input
        .get("region")
        .and_then(Value::as_array)
        .filter(|list| list.len() == 4)
        .and_then(|list| {
            let values: Vec<f64> = list.iter().filter_map(Value::as_f64).collect();
            (values.len() == 4 && values.iter().all(|v| v.is_finite()))
                .then(|| [values[0], values[1], values[2], values[3]])
        });
    let mut region = given.unwrap_or([0.0, 0.0, iw, ih]);
    let mut boxes = None;
    if given.is_none() {
        let found = lettering_boxes(&image);
        if let Some(first) = found.first() {
            region = *first;
        }
        let others = found.iter().skip(1).take(OTHER_BOXES).copied().collect();
        boxes = Some((found.len(), others));
    } else if region.iter().all(|v| *v <= 1.0) {
        region = [
            region[0] * iw,
            region[1] * ih,
            region[2] * iw,
            region[3] * ih,
        ];
    }
    let (x, y) = (region[0].max(0.0), region[1].max(0.0));
    Ok((
        image,
        [x, y, (iw - x).min(region[2]), (ih - y).min(region[3])],
        boxes,
    ))
}

/// The style's rejected texts of the call's project (font-like.mjs faceMarks' `rejected`).
async fn rejected_texts(svc: &AgentService, caller: &CallerContext) -> Vec<String> {
    let Some(id) = caller
        .project_id
        .clone()
        .or_else(|| svc.current_project().read())
    else {
        return Vec::new();
    };
    let Ok(state) = svc.agent_state().read(&id).await else {
        return Vec::new();
    };
    state
        .brief
        .as_ref()
        .and_then(|brief| brief["style"]["rejected"].as_array())
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn region_text(region: &[f64; 4]) -> String {
    format!(
        "[{}]",
        region
            .iter()
            .map(|v| num(js_round(*v)))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// library {topic:"fonts", like, region?, text?, count?}: the ranking, as fontsLikeText answers it.
pub(crate) async fn fonts_like(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let (image, region, boxes) = lettering_source(input)?;
    let words = input
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let lines = words.as_deref().map_or(1, |w| w.split('\n').count());
    let letters = words
        .as_deref()
        .map(|w| w.chars().filter(|c| !c.is_whitespace()).count());
    let reference = normalized(&image, region, lines)
        .and_then(|mask| measure_ink(&mask, letters, lines))
        .ok_or_else(|| {
            bad("no lettering found in that region: give region [x, y, width, height] around one line of the letters.")
        })?;
    let sample = words.clone().unwrap_or_else(|| SAMPLE_TEXT.to_string());
    let asked = input.get("count").and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    });
    let count = match asked {
        Some(n) if n.is_finite() && n != 0.0 => n.clamp(1.0, 20.0) as usize,
        _ => SHOWN,
    };
    // Letters under SMALLEST_LETTERS tall: stroke weight, contrast and slant are not measurable,
    // so they neither pick the class nor rank faces.
    let look = ink_look(&image, region);
    let ink_height = look.as_ref().map_or(0, |(_, share)| {
        js_round(share * f64::from(image.height())) as i64
    });
    let measurable = look.is_none() || ink_height >= SMALLEST_LETTERS;
    let comparable = |measures: &Measures| {
        if measurable {
            reference
        } else {
            Measures {
                weight: measures.weight,
                contrast: measures.contrast,
                slant: measures.slant,
                ..reference
            }
        }
    };
    let kinds = class_words(&if measurable {
        reference
    } else {
        Measures {
            slant: 0.0,
            weight: 0.11,
            contrast: 0.0,
            ..reference
        }
    });

    // One face per family and weight that draws the sample's letters.
    let fonts = svc.base_fonts();
    let mut seen = std::collections::HashSet::new();
    let mut ranked: Vec<(String, f64, Measures, f64, String)> = Vec::new();
    let wanted: Vec<char> = sample.chars().filter(|c| !c.is_whitespace()).collect();
    for face in fonts.faces() {
        let entry = &face.entry;
        if entry.style != kino_text::FontStyle::Normal {
            continue;
        }
        let key = format!("{}|{}", entry.family, num(entry.weight));
        if seen.contains(&key) {
            continue;
        }
        let Ok(font) = skrifa::FontRef::new(face.bytes.as_slice()) else {
            continue;
        };
        let charmap = font.charmap();
        if !wanted.iter().all(|c| charmap.map(*c).is_some()) {
            continue;
        }
        seen.insert(key);
        let cache_key = format!(
            "{MEASURE_VERSION}|{}|{}|{sample}",
            entry.source.as_deref().unwrap_or(&entry.id),
            num(entry.weight)
        );
        let kept = kept_measures()
            .lock()
            .ok()
            .and_then(|mut kept| kept.get(&cache_key).copied());
        let measures = match kept {
            Some(found) => found,
            None => {
                let measured = measure_face(face.bytes.as_slice(), &sample);
                if let Ok(mut kept) = kept_measures().lock() {
                    kept.put(cache_key, measured);
                }
                measured
            }
        };
        let Some(measures) = measures else { continue };
        let against = comparable(&measures);
        ranked.push((
            entry.family.clone(),
            entry.weight,
            measures,
            distance(&against, &measures),
            difference_words(&against, &measures),
        ));
    }
    // A face of the other stance comes after every face of the reference's own stance; letters too
    // small to measure have no stance, so only the distance orders them.
    let leans = |m: &Measures| m.slant.abs() >= 12.0;
    let off_stance = |m: &Measures| measurable && leans(m) != leans(&reference);
    ranked.sort_by(|a, b| {
        off_stance(&a.2)
            .cmp(&off_stance(&b.2))
            .then(a.3.total_cmp(&b.3))
    });
    let rejected = rejected_texts(svc, caller).await;
    let shown: Vec<_> = ranked
        .iter()
        .take(count)
        .map(|(family, weight, measures, gap, differs)| {
            (
                family,
                *weight,
                measures,
                *gap,
                differs,
                face_note(family, &rejected),
            )
        })
        .collect();

    let measured = reference
        .pairs()
        .iter()
        .map(|(key, value)| format!("{key} {}", num(*value)))
        .collect::<Vec<_>>()
        .join(", ");
    let like = match input.get("like") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let area = format!(
        "{} px of the {}x{} picture",
        region_text(&region),
        image.width(),
        image.height()
    );
    let box_line = match &boxes {
        None => String::new(),
        Some((0, _)) => "\nno lettering box found, so the whole picture was measured: pass region [x, y, width, height] around one line of the letters.".into(),
        Some((found, others)) => format!(
            "\nbox measured: {}, the largest of {found} lettering box{} kino found{}.",
            region_text(&region),
            if *found == 1 { "" } else { "es" },
            if others.is_empty() {
                String::new()
            } else {
                format!(
                    "; others, to measure one pass region: {}",
                    others.iter().map(region_text).collect::<Vec<_>>().join(", ")
                )
            }
        ),
    };
    let small = if measurable {
        String::new()
    } else {
        format!(
            "\nthe letters measured are {ink_height} px tall (under {SMALLEST_LETTERS} px their stroke weight, contrast and slant are not measurable, so faces are ranked on width, corners, rough edges and dots only): pass t at a moment with large lettering and region around one word."
        )
    };
    let mut text = vec![format!(
        "fonts like the lettering in {like} {area}: {measured} (weight and width against the line height; corners 0 round to 1 square).{box_line}{small}"
    )];
    for (index, (family, weight, measures, gap, differs, note)) in shown.iter().enumerate() {
        text.push(format!(
            "{}. {family} {} (distance {}: {differs}; {}){} set_font {{layerIds:[\"<layer>\"], family:{}, weight:{}}}",
            index + 1,
            num(*weight),
            num(*gap),
            matched_on(&reference, measures, measurable),
            note.as_ref().map(|n| format!(" [{n}]")).unwrap_or_default(),
            serde_json::to_string(family).unwrap_or_default(),
            num(*weight),
        ));
    }
    text.push(format!(
        "{} faces measured on \"{sample}\"{}.{}",
        ranked.len(),
        if kinds.is_empty() {
            String::new()
        } else {
            format!("; class: {}", kinds.join(", "))
        },
        if words.is_some() {
            ""
        } else {
            " text:\"<the words in the region>\" measures the same letters and ranks closer."
        }
    ));
    let rounded: Vec<f64> = region.iter().map(|v| js_round(*v)).collect();
    let mut data = json!({
        "topic": "fonts",
        "fonts": shown.iter().map(|(family, weight, _, gap, differs, note)| {
            let mut font = json!({ "family": family, "weight": weight, "distance": gap, "differs": differs });
            if let Some(note) = note {
                font["note"] = json!(note);
            }
            font
        }).collect::<Vec<_>>(),
        "measures": reference.to_json(),
        "look": look.map(|(fill, share)| json!({ "fill": fill, "share": share })),
        "region": rounded,
    });
    if let Some((found, others)) = &boxes {
        data["box"] = json!({ "found": found, "others": others });
    }
    Ok(ToolResponse::ok(data, text.join("\n")))
}

/// Ranked open-foundry face candidate matched against a [`kino_schema::TypeDna`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FoundryTypeMatch {
    pub family: String,
    pub weight: f64,
    pub style: String,
    pub distance: f64,
    pub differs: String,
    pub recent_house: bool,
}

/// Convert [`kino_schema::TypeDna`] ink geometry into `font_like::Measures`.
pub(crate) fn measures_from_type_dna(type_dna: &kino_schema::TypeDna) -> Measures {
    let valid_pos = |v: f32, fallback: f64| {
        if v.is_finite() && v > 0.0 {
            f64::from(v)
        } else {
            fallback
        }
    };
    let valid_nonneg = |v: f32, fallback: f64| {
        if v.is_finite() && v >= 0.0 {
            f64::from(v)
        } else {
            fallback
        }
    };
    Measures {
        weight: valid_pos(type_dna.weight, 0.13),
        width: valid_pos(type_dna.width, 0.72),
        slant: if type_dna.slant.is_finite() {
            f64::from(type_dna.slant)
        } else {
            0.0
        },
        corners: valid_nonneg(type_dna.corners, 0.55),
        contrast: valid_nonneg(type_dna.contrast, 0.22),
        rough: valid_nonneg(type_dna.rough, 0.04),
        dots: valid_nonneg(type_dna.dots, 0.01),
    }
}

/// Estimate ink-geometry [`Measures`] for any open-foundry catalog face from its foundry category,
/// typographic classes, weight, and style when its outline file is not yet downloaded locally.
pub(crate) fn synth_foundry_measures(
    family: &crate::font_catalog::FoundryFamily,
    face: &crate::font_catalog::FoundryFace,
) -> Measures {
    let has = |cls: &str| family.classes.iter().any(|c| c.eq_ignore_ascii_case(cls));
    let cat = family.category.as_deref().unwrap_or("");
    let is_serif = cat.eq_ignore_ascii_case("serif") || has("serif") || has("editorial-serif");
    let is_mono = cat.eq_ignore_ascii_case("monospace") || has("mono");

    let mut weight: f64 = match face.weight {
        0..=350 => 0.085,
        351..=549 => 0.115,
        550..=799 => 0.185,
        _ => 0.235,
    };
    if has("heavy") {
        weight = (weight + 0.075).min(0.28);
    }

    let width = if has("condensed") {
        0.46
    } else if has("extended") {
        0.98
    } else if is_mono {
        0.66
    } else if has("display") && is_serif {
        0.72
    } else if has("grotesk") {
        0.75
    } else {
        0.73
    };

    let slant = if face.style.eq_ignore_ascii_case("italic") {
        14.0
    } else {
        0.0
    };

    let corners = if has("pixel") || has("techno") || has("slab") {
        0.88
    } else if has("grotesk") || has("heavy") || has("caps") {
        0.78
    } else if has("geometric") || is_mono {
        0.68
    } else if has("editorial-serif") || is_serif || has("decorative") {
        0.30
    } else {
        0.55
    };

    let contrast = if has("editorial-serif") {
        0.76
    } else if is_serif && !has("slab") {
        0.56
    } else if has("decorative") || has("quirky") {
        0.32
    } else if has("grotesk") || has("sans") || is_mono || has("pixel") {
        0.10
    } else {
        0.24
    };

    let rough = if has("decorative") || has("typewriter") || has("quirky") {
        0.14
    } else if has("pixel") {
        0.18
    } else {
        0.04
    };

    let dots = if has("pixel") { 0.52 } else { 0.01 };

    Measures {
        weight,
        width,
        slant,
        corners,
        contrast,
        rough,
        dots,
    }
}

/// Load all 41 open-foundry faces from `assets/foundry-fonts.json`, checking workspace root as
/// fallback when running from tests.
pub(crate) fn load_foundry_catalog(svc: &AgentService) -> Vec<crate::font_catalog::FoundryFamily> {
    let mut list = crate::font_catalog::foundry(svc.config().repo_root.as_deref())
        .as_ref()
        .clone();
    if list.is_empty() {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent());
        list = crate::font_catalog::foundry(workspace_root)
            .as_ref()
            .clone();
    }
    list
}

/// Rank all 41 open-foundry faces in `assets/foundry-fonts.json` against [`kino_schema::TypeDna`]
/// ink geometry, using real rasterized `measure_face` measurements for kept/installed faces and
/// class-calibrated ink profiles for unfetched foundry faces, while deprioritizing families used
/// in recent `HouseMemory` projects.
pub(crate) fn rank_foundry_for_type_dna(
    type_dna: &kino_schema::TypeDna,
    foundry: &[crate::font_catalog::FoundryFamily],
    kept_fonts: Option<&kino_text::FontRegistry>,
    recent_house: &std::collections::HashSet<String>,
) -> Vec<FoundryTypeMatch> {
    let target = measures_from_type_dna(type_dna);
    let mut ranked: Vec<FoundryTypeMatch> = Vec::new();
    for fam in foundry {
        let recent = recent_house.contains(&fam.family.to_ascii_lowercase());
        for face in &fam.faces {
            let measured = kept_fonts.and_then(|reg| {
                let want_style = if face.style.eq_ignore_ascii_case("italic") {
                    kino_text::FontStyle::Italic
                } else {
                    kino_text::FontStyle::Normal
                };
                let found = reg.faces().iter().find(|f| {
                    f.entry.family.eq_ignore_ascii_case(&fam.family)
                        && (f.entry.weight - f64::from(face.weight)).abs() < 1.0
                        && f.entry.style == want_style
                })?;
                let cache_key = format!(
                    "{MEASURE_VERSION}|{}|{}|{SAMPLE_TEXT}",
                    found.entry.source.as_deref().unwrap_or(&found.entry.id),
                    face.weight
                );
                if let Ok(mut kept) = kept_measures().lock()
                    && let Some(hit) = kept.get(&cache_key).copied()
                {
                    return hit;
                }
                let m = measure_face(found.bytes.as_slice(), SAMPLE_TEXT);
                if let Ok(mut kept) = kept_measures().lock() {
                    kept.put(cache_key, m);
                }
                m
            });
            let measures = measured.unwrap_or_else(|| synth_foundry_measures(fam, face));
            let gap = distance(&target, &measures);
            let differs = difference_words(&target, &measures);
            ranked.push(FoundryTypeMatch {
                family: fam.family.clone(),
                weight: f64::from(face.weight),
                style: face.style.clone(),
                distance: gap,
                differs,
                recent_house: recent,
            });
        }
    }
    // Unused families come strictly ahead of recently used HouseMemory families; ties break by
    // ink-geometry distance then family name for determinism.
    ranked.sort_by(|a, b| {
        a.recent_house
            .cmp(&b.recent_house)
            .then(a.distance.total_cmp(&b.distance))
            .then(a.family.cmp(&b.family))
            .then(a.weight.total_cmp(&b.weight))
    });
    ranked
}

/// Select a non-Inter open-foundry `(display, body)` pair matched to `type_dna`, excluding
/// recently used `HouseMemory` families when fresh foundry faces exist.
pub(crate) fn match_foundry_pair_for_type_dna(
    type_dna: &kino_schema::TypeDna,
    foundry: &[crate::font_catalog::FoundryFamily],
    kept_fonts: Option<&kino_text::FontRegistry>,
    recent_house: &std::collections::HashSet<String>,
) -> (FoundryTypeMatch, FoundryTypeMatch) {
    let ranked = rank_foundry_for_type_dna(type_dna, foundry, kept_fonts, recent_house);
    let display = ranked.first().cloned().unwrap_or_else(|| FoundryTypeMatch {
        family: "Apfel Grotezk".to_string(),
        weight: 700.0,
        style: "normal".to_string(),
        distance: 0.0,
        differs: "default foundry fallback".to_string(),
        recent_house: false,
    });

    // Body face: clean readable grotesk/sans/mono face from the foundry catalog, distinct from
    // display and not in recent HouseMemory when available.
    let mut body_candidates: Vec<FoundryTypeMatch> = Vec::new();
    for fam in foundry {
        if fam.family.eq_ignore_ascii_case(&display.family) {
            continue;
        }
        let readable = fam
            .classes
            .iter()
            .any(|c| matches!(c.as_str(), "grotesk" | "sans" | "mono" | "geometric"));
        if !readable {
            continue;
        }
        let recent = recent_house.contains(&fam.family.to_ascii_lowercase());
        if let Some(face) = fam
            .faces
            .iter()
            .find(|f| f.weight == 400 && f.style == "normal")
            .or_else(|| fam.faces.first())
        {
            let measures = synth_foundry_measures(fam, face);
            let target = Measures {
                weight: 0.115,
                width: 0.74,
                slant: 0.0,
                corners: 0.68,
                contrast: 0.10,
                rough: 0.04,
                dots: 0.01,
            };
            body_candidates.push(FoundryTypeMatch {
                family: fam.family.clone(),
                weight: f64::from(face.weight),
                style: face.style.clone(),
                distance: distance(&target, &measures),
                differs: difference_words(&target, &measures),
                recent_house: recent,
            });
        }
    }
    body_candidates.sort_by(|a, b| {
        a.recent_house
            .cmp(&b.recent_house)
            .then(a.distance.total_cmp(&b.distance))
            .then(a.family.cmp(&b.family))
    });
    let body = body_candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| FoundryTypeMatch {
            family: "Absans".to_string(),
            weight: 400.0,
            style: "normal".to_string(),
            distance: 0.0,
            differs: "default body fallback".to_string(),
            recent_house: false,
        });
    (display, body)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A picture of `text` drawn in bundled Inter (black on white), a stand-in for a frame.
    pub(crate) fn drawn(text: &str, family_weight: f64) -> RgbaImage {
        let fonts = kino_text::FontRegistry::with_bundled();
        let face = fonts
            .faces()
            .iter()
            .find(|f| {
                f.entry.family == "Inter"
                    && f.entry.weight == family_weight
                    && f.entry.style == kino_text::FontStyle::Normal
            })
            .expect("bundled Inter");
        let mut image = RgbaImage::from_pixel(900, 300, image::Rgba([255, 255, 255, 255]));
        let shaper = rustybuzz::Face::from_slice(face.bytes.as_slice(), 0).unwrap();
        let font = skrifa::FontRef::new(face.bytes.as_slice()).unwrap();
        let mut buffer = rustybuzz::UnicodeBuffer::new();
        buffer.push_str(text);
        let run = rustybuzz::shape(&shaper, &[], buffer);
        let scale = 90.0 / f64::from(shaper.units_per_em());
        let mut pixmap = tiny_skia::Pixmap::new(900, 300).unwrap();
        pixmap.fill(tiny_skia::Color::WHITE);
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(0, 0, 0, 255);
        let mut x = 60.0;
        for (info, position) in run.glyph_infos().iter().zip(run.glyph_positions()) {
            let glyph = font
                .outline_glyphs()
                .get(skrifa::GlyphId::new(info.glyph_id))
                .unwrap();
            let mut pen = PathPen {
                builder: tiny_skia::PathBuilder::new(),
                origin: (x as f32, 190.0),
            };
            glyph
                .draw(
                    DrawSettings::unhinted(Size::new(90.0), LocationRef::default()),
                    &mut pen,
                )
                .unwrap();
            if let Some(path) = pen.builder.finish() {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tiny_skia::Transform::identity(),
                    None,
                );
            }
            x += f64::from(position.x_advance) * scale;
        }
        image.copy_from_slice(pixmap.data());
        image
    }

    #[test]
    fn lettering_measures_and_boxes_follow_font_like() {
        // A heavy face measures heavier than a regular one, and the box kino finds holds the word.
        let bold = drawn("HAMBURGEFONS", 700.0);
        let boxes = lettering_boxes(&bold);
        assert!(!boxes.is_empty(), "a box around the word");
        let [x, y, w, h] = boxes[0];
        assert!(x < 70.0 && y < 130.0 && w > 600.0 && h > 60.0, "{boxes:?}");
        let heavy = measure_ink(&normalized(&bold, boxes[0], 1).unwrap(), Some(12), 1).unwrap();
        let regular_picture = drawn("HAMBURGEFONS", 400.0);
        let regular = measure_ink(
            &normalized(&regular_picture, lettering_boxes(&regular_picture)[0], 1).unwrap(),
            Some(12),
            1,
        )
        .unwrap();
        assert!(heavy.weight > regular.weight, "{heavy:?} {regular:?}");
        assert_eq!(heavy.slant, 0.0, "{heavy:?}");
        assert!(heavy.dots < DOTTED, "{heavy:?}");
        // The words: a step or more apart names the measure, the class words come from the measures.
        assert_eq!(difference_words(&heavy, &heavy), "close on every measure");
        let lighter = Measures {
            weight: heavy.weight - 0.06,
            ..heavy
        };
        assert!(difference_words(&heavy, &lighter).starts_with("lighter"));
        assert_eq!(distance(&heavy, &heavy), 0.0);
        let condensed = Measures {
            width: 0.5,
            weight: 0.2,
            ..heavy
        };
        assert_eq!(&class_words(&condensed)[..2], ["condensed", "heavy"]);
        // The face's own measure, drawn at 160 px, lands near the picture's.
        let fonts = kino_text::FontRegistry::with_bundled();
        let inter = fonts
            .faces()
            .iter()
            .find(|f| f.entry.family == "Inter" && f.entry.weight == 700.0)
            .unwrap();
        let face = measure_face(inter.bytes.as_slice(), SAMPLE_TEXT).unwrap();
        assert!(distance(&heavy, &face) < 1.0, "{heavy:?} {face:?}");
        // A rejected text that names a family marks it; a longer word does not.
        let rejected = vec!["no Inter titles".to_string()];
        assert!(
            face_note("Inter", &rejected)
                .unwrap()
                .contains("turned down")
        );
        assert!(face_note("Inte", &rejected).is_none());
    }

    #[test]
    fn type_dna_matches_distinct_open_foundry_families_and_excludes_house_memory() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root");
        let foundry = crate::font_catalog::foundry(Some(repo_root));
        let total_faces: usize = foundry.iter().map(|f| f.faces.len()).sum();
        assert_eq!(total_faces, 41, "expected all 41 open-foundry faces");

        let editorial_serif = kino_schema::TypeDna {
            weight: 0.115,
            width: 0.72,
            slant: 0.0,
            corners: 0.30,
            contrast: 0.76,
            rough: 0.04,
            dots: 0.01,
            ..kino_schema::TypeDna::default()
        };
        let condensed_heavy = kino_schema::TypeDna {
            weight: 0.21,
            width: 0.46,
            slant: 0.0,
            corners: 0.80,
            contrast: 0.10,
            rough: 0.04,
            dots: 0.01,
            ..kino_schema::TypeDna::default()
        };

        let empty = std::collections::HashSet::new();
        let (disp_a, body_a) =
            match_foundry_pair_for_type_dna(&editorial_serif, &foundry, None, &empty);
        let (disp_b, _body_b) =
            match_foundry_pair_for_type_dna(&condensed_heavy, &foundry, None, &empty);

        assert_ne!(disp_a.family, disp_b.family);
        assert_ne!(disp_a.family, "Inter");
        assert_ne!(disp_b.family, "Inter");
        assert_ne!(disp_a.family, body_a.family);

        // Excluding disp_a via HouseMemory moves it out of the top slot.
        let mut recent = std::collections::HashSet::new();
        recent.insert(disp_a.family.to_ascii_lowercase());
        let (disp_a_next, _) =
            match_foundry_pair_for_type_dna(&editorial_serif, &foundry, None, &recent);
        assert_ne!(disp_a_next.family, disp_a.family);
        assert!(!disp_a_next.recent_house);
    }
}
