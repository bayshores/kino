//! Real glyph vector outline extraction via `skrifa::outline` and `outline_text` conversion.
//!
//! Extracts glyph paths (`MoveTo`, `LineTo`, `QuadTo`, `CurveTo`, `Close`) into
//! normalized SVG path strings and exact tight ink bounding boxes for rendering,
//! `outline_text`, and `kino-quality`.

use serde::{Deserialize, Serialize};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};

use crate::{ShapedGlyph, TextBox, TextError};

/// One segment of a glyph vector outline contour in cubic Bezier form.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CubicSegment {
    pub c1: [f64; 2],
    pub c2: [f64; 2],
    pub end: [f64; 2],
}

/// A single vector contour (either open or closed).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutlineContour {
    pub start: [f64; 2],
    pub segments: Vec<CubicSegment>,
    pub closed: bool,
}

/// Extracted glyph vector outline in either font design units or placed canvas coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlyphOutline {
    /// SVG path `d` string (`M`, `L`, `Q`, `C`, `Z` commands).
    pub svg_path: String,
    /// Equivalent cubic Bezier contours for exact bounds and geometric transforms.
    pub contours: Vec<OutlineContour>,
    /// Exact tight ink bounding box of the outline (`None` for empty/whitespace glyphs).
    pub ink_box: Option<TextBox>,
}

impl GlyphOutline {
    pub fn empty() -> Self {
        Self {
            svg_path: String::new(),
            contours: Vec::new(),
            ink_box: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.contours.is_empty()
    }
}

/// An `OutlinePen` that records both the raw SVG path commands and exact cubic contours.
#[derive(Default)]
struct RecordingPen {
    svg: String,
    contours: Vec<OutlineContour>,
    current_start: [f64; 2],
    current_pos: [f64; 2],
    in_contour: bool,
}

fn fmt_num(v: f64) -> String {
    let clean = if v == 0.0 || v.abs() < 1e-9 { 0.0 } else { v };
    let rounded = (clean * 10000.0).round() / 10000.0;
    if (rounded - rounded.trunc()).abs() < 1e-9 {
        format!("{}", rounded as i64)
    } else {
        let s = format!("{rounded:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

impl RecordingPen {
    fn push_cmd(&mut self, cmd: &str) {
        if !self.svg.is_empty() {
            self.svg.push(' ');
        }
        self.svg.push_str(cmd);
    }

    fn finish(self) -> GlyphOutline {
        let ink_box = contours_tight_bounds(&self.contours);
        GlyphOutline {
            svg_path: self.svg,
            contours: self.contours,
            ink_box,
        }
    }
}

impl OutlinePen for RecordingPen {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = [f64::from(x), f64::from(y)];
        self.current_start = p;
        self.current_pos = p;
        self.in_contour = true;
        self.contours.push(OutlineContour {
            start: p,
            segments: Vec::new(),
            closed: false,
        });
        self.push_cmd(&format!("M{} {}", fmt_num(p[0]), fmt_num(p[1])));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let end = [f64::from(x), f64::from(y)];
        let p0 = self.current_pos;
        if let Some(c) = self.contours.last_mut() {
            let c1 = [
                p0[0] + (end[0] - p0[0]) / 3.0,
                p0[1] + (end[1] - p0[1]) / 3.0,
            ];
            let c2 = [
                p0[0] + 2.0 * (end[0] - p0[0]) / 3.0,
                p0[1] + 2.0 * (end[1] - p0[1]) / 3.0,
            ];
            c.segments.push(CubicSegment { c1, c2, end });
        }
        self.current_pos = end;
        self.push_cmd(&format!("L{} {}", fmt_num(end[0]), fmt_num(end[1])));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let q = [f64::from(cx0), f64::from(cy0)];
        let end = [f64::from(x), f64::from(y)];
        let p0 = self.current_pos;
        if let Some(c) = self.contours.last_mut() {
            // Exact degree elevation from quadratic Bezier (p0, q, end) to cubic Bezier.
            let c1 = [
                p0[0] + (2.0 / 3.0) * (q[0] - p0[0]),
                p0[1] + (2.0 / 3.0) * (q[1] - p0[1]),
            ];
            let c2 = [
                end[0] + (2.0 / 3.0) * (q[0] - end[0]),
                end[1] + (2.0 / 3.0) * (q[1] - end[1]),
            ];
            c.segments.push(CubicSegment { c1, c2, end });
        }
        self.current_pos = end;
        self.push_cmd(&format!(
            "Q{} {} {} {}",
            fmt_num(q[0]),
            fmt_num(q[1]),
            fmt_num(end[0]),
            fmt_num(end[1])
        ));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let c1 = [f64::from(cx0), f64::from(cy0)];
        let c2 = [f64::from(cx1), f64::from(cy1)];
        let end = [f64::from(x), f64::from(y)];
        if let Some(c) = self.contours.last_mut() {
            c.segments.push(CubicSegment { c1, c2, end });
        }
        self.current_pos = end;
        self.push_cmd(&format!(
            "C{} {} {} {} {} {}",
            fmt_num(c1[0]),
            fmt_num(c1[1]),
            fmt_num(c2[0]),
            fmt_num(c2[1]),
            fmt_num(end[0]),
            fmt_num(end[1])
        ));
    }

    fn close(&mut self) {
        if let Some(c) = self.contours.last_mut() {
            let end = self.current_start;
            let p0 = self.current_pos;
            if (p0[0] - end[0]).abs() > 1e-9 || (p0[1] - end[1]).abs() > 1e-9 {
                let c1 = [
                    p0[0] + (end[0] - p0[0]) / 3.0,
                    p0[1] + (end[1] - p0[1]) / 3.0,
                ];
                let c2 = [
                    p0[0] + 2.0 * (end[0] - p0[0]) / 3.0,
                    p0[1] + 2.0 * (end[1] - p0[1]) / 3.0,
                ];
                c.segments.push(CubicSegment { c1, c2, end });
            }
            c.closed = true;
        }
        self.current_pos = self.current_start;
        self.in_contour = false;
        self.push_cmd("Z");
    }
}

/// Extracts the unscaled (font design unit, Y-up) outline of `glyph_id` at normalized `location`.
pub fn extract_glyph_outline_unscaled(
    font: &FontRef<'_>,
    glyph_id: u16,
    location: LocationRef<'_>,
) -> Result<GlyphOutline, TextError> {
    let outlines = font.outline_glyphs();
    let Some(glyph) = outlines.get(GlyphId::from(glyph_id)) else {
        return Ok(GlyphOutline::empty());
    };
    let settings = DrawSettings::unhinted(Size::unscaled(), location);
    let mut pen = RecordingPen::default();
    glyph
        .draw(settings, &mut pen)
        .map_err(|e| TextError::Font(format!("failed to extract glyph {glyph_id} outline: {e}")))?;
    Ok(pen.finish())
}

/// The box a glyph's ink fills once it is placed, `None` when it has none. Drawing asks this for
/// every letter of every frame, so it never writes the outline out as text.
pub fn placed_ink(glyph: &ShapedGlyph) -> Option<TextBox> {
    contours_tight_bounds(&placed_contours(glyph))
}

/// Places a font-unit (Y-up) glyph outline into canvas (Y-down) coordinates,
/// applying scale, baseline shift, per-glyph stretch (`scale_x`/`scale_y`), and rotation.
pub fn place_glyph_outline(glyph: &ShapedGlyph) -> GlyphOutline {
    if glyph.outline.contours.is_empty() {
        return GlyphOutline::empty();
    }
    let contours = placed_contours(glyph);
    GlyphOutline {
        svg_path: serialize_contours(&contours),
        ink_box: contours_tight_bounds(&contours),
        contours,
    }
}

/// `place_glyph_outline`'s curves alone.
pub fn placed_contours(glyph: &ShapedGlyph) -> Vec<OutlineContour> {
    let lift = glyph.shift;
    let turn = glyph.rotation.to_radians();
    let sx = glyph.stretch_x;
    let sy = glyph.stretch_y;
    let scale = glyph.scale;

    let flat =
        |p: [f64; 2]| -> [f64; 2] { [glyph.x + p[0] * scale, glyph.y - lift - p[1] * scale] };

    let has_transform = turn != 0.0 || (sx - 1.0).abs() > 1e-12 || (sy - 1.0).abs() > 1e-12;
    let cx = glyph.x + glyph.bounds.x + glyph.bounds.width / 2.0;
    let cy = glyph.y - lift + glyph.bounds.y + glyph.bounds.height / 2.0;
    let (sin_t, cos_t) = turn.sin_cos();

    let transform = |p: [f64; 2]| -> [f64; 2] {
        let [fx, fy] = flat(p);
        if !has_transform {
            return [fx, fy];
        }
        let px = cx + (fx - cx) * sx;
        let py = cy + (fy - cy) * sy;
        [
            cx + (px - cx) * cos_t - (py - cy) * sin_t,
            cy + (px - cx) * sin_t + (py - cy) * cos_t,
        ]
    };

    glyph
        .outline
        .contours
        .iter()
        .map(|c| OutlineContour {
            start: transform(c.start),
            closed: c.closed,
            segments: c
                .segments
                .iter()
                .map(|s| CubicSegment {
                    c1: transform(s.c1),
                    c2: transform(s.c2),
                    end: transform(s.end),
                })
                .collect(),
        })
        .collect()
}

/// Serializes cubic Bezier contours to an SVG `d` string.
pub fn serialize_contours(contours: &[OutlineContour]) -> String {
    let mut d = String::new();
    for contour in contours {
        if !d.is_empty() {
            d.push(' ');
        }
        d.push_str(&format!(
            "M{} {}",
            fmt_num(contour.start[0]),
            fmt_num(contour.start[1])
        ));
        for seg in &contour.segments {
            d.push_str(&format!(
                " C{} {} {} {} {} {}",
                fmt_num(seg.c1[0]),
                fmt_num(seg.c1[1]),
                fmt_num(seg.c2[0]),
                fmt_num(seg.c2[1]),
                fmt_num(seg.end[0]),
                fmt_num(seg.end[1])
            ));
        }
        if contour.closed {
            d.push_str(" Z");
        }
    }
    d
}

/// Computes the exact tight bounding box of a set of cubic Bezier contours by solving
/// the derivative roots of every segment in X and Y.
pub fn contours_tight_bounds(contours: &[OutlineContour]) -> Option<TextBox> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut has_any = false;

    let mut include = |x: f64, y: f64| {
        if x.is_finite() && y.is_finite() {
            let px = if x == 0.0 { 0.0 } else { x };
            let py = if y == 0.0 { 0.0 } else { y };
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
            has_any = true;
        }
    };

    for contour in contours {
        let mut p0 = contour.start;
        include(p0[0], p0[1]);
        for seg in &contour.segments {
            let p1 = seg.c1;
            let p2 = seg.c2;
            let p3 = seg.end;
            include(p3[0], p3[1]);

            for axis in 0..2 {
                let a = -p0[axis] + 3.0 * p1[axis] - 3.0 * p2[axis] + p3[axis];
                let b = 2.0 * (p0[axis] - 2.0 * p1[axis] + p2[axis]);
                let c = p1[axis] - p0[axis];

                let eval = |t: f64| {
                    let u = 1.0 - t;
                    let x = u * u * u * p0[0]
                        + 3.0 * u * u * t * p1[0]
                        + 3.0 * u * t * t * p2[0]
                        + t * t * t * p3[0];
                    let y = u * u * u * p0[1]
                        + 3.0 * u * u * t * p1[1]
                        + 3.0 * u * t * t * p2[1]
                        + t * t * t * p3[1];
                    (x, y)
                };

                if a.abs() < 1e-12 {
                    if b.abs() > 1e-12 {
                        let t = -c / b;
                        if t > 0.0 && t < 1.0 {
                            let (x, y) = eval(t);
                            include(x, y);
                        }
                    }
                } else {
                    let disc = b * b - 4.0 * a * c;
                    if disc >= 0.0 {
                        let sqrt_d = disc.sqrt();
                        for t in [(-b + sqrt_d) / (2.0 * a), (-b - sqrt_d) / (2.0 * a)] {
                            if t > 0.0 && t < 1.0 {
                                let (x, y) = eval(t);
                                include(x, y);
                            }
                        }
                    }
                }
            }
            p0 = p3;
        }
    }

    if !has_any {
        return None;
    }
    Some(TextBox {
        x: min_x,
        y: min_y,
        width: (max_x - min_x).max(0.0),
        height: (max_y - min_y).max(0.0),
    })
}

/// Output of `outline_glyphs` for `outline_text` conversion: a combined vector shape
/// whose path is shifted so its tight bounding box starts at `(0, 0)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutlinedShape {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub svg_path: String,
    pub ink_box: TextBox,
}

/// Converts a slice of placed `ShapedGlyph`s into a single origin-normalized `OutlinedShape`.
pub fn outline_glyphs(glyphs: &[ShapedGlyph]) -> Option<OutlinedShape> {
    let mut all = Vec::new();
    let mut left = f64::INFINITY;
    let mut top = f64::INFINITY;
    let mut right = f64::NEG_INFINITY;
    let mut bottom = f64::NEG_INFINITY;

    for glyph in glyphs {
        if glyph.outline.is_empty() {
            continue;
        }
        let placed = placed_contours(glyph);
        if let Some(b) = contours_tight_bounds(&placed)
            && (b.width > 0.0 || b.height > 0.0)
        {
            left = left.min(b.x);
            top = top.min(b.y);
            right = right.max(b.x + b.width);
            bottom = bottom.max(b.y + b.height);
            all.extend(placed);
        }
    }

    if !left.is_finite() || all.is_empty() {
        return None;
    }

    let width = (right - left).max(0.0);
    let height = (bottom - top).max(0.0);

    let shifted: Vec<OutlineContour> = all
        .into_iter()
        .map(|c| OutlineContour {
            start: [c.start[0] - left, c.start[1] - top],
            closed: c.closed,
            segments: c
                .segments
                .into_iter()
                .map(|s| CubicSegment {
                    c1: [s.c1[0] - left, s.c1[1] - top],
                    c2: [s.c2[0] - left, s.c2[1] - top],
                    end: [s.end[0] - left, s.end[1] - top],
                })
                .collect(),
        })
        .collect();

    let svg_path = serialize_contours(&shifted);
    Some(OutlinedShape {
        x: left,
        y: top,
        width,
        height,
        svg_path,
        ink_box: TextBox {
            x: 0.0,
            y: 0.0,
            width,
            height,
        },
    })
}

/// Built-in replacement box outline in 1000-UPM design space for missing glyphs.
pub fn missing_glyph_outline() -> GlyphOutline {
    let outer = OutlineContour {
        start: [100.0, 0.0],
        closed: true,
        segments: vec![
            line_seg([100.0, 0.0], [100.0, 800.0]),
            line_seg([100.0, 800.0], [700.0, 800.0]),
            line_seg([700.0, 800.0], [700.0, 0.0]),
            line_seg([700.0, 0.0], [100.0, 0.0]),
        ],
    };
    let inner = OutlineContour {
        start: [160.0, 60.0],
        closed: true,
        segments: vec![
            line_seg([160.0, 60.0], [640.0, 60.0]),
            line_seg([640.0, 60.0], [640.0, 740.0]),
            line_seg([640.0, 740.0], [160.0, 740.0]),
            line_seg([160.0, 740.0], [160.0, 60.0]),
        ],
    };
    let contours = vec![outer, inner];
    GlyphOutline {
        svg_path: "M100 0 L100 800 L700 800 L700 0 Z M160 60 L640 60 L640 740 L160 740 Z"
            .to_string(),
        contours,
        ink_box: Some(TextBox {
            x: 100.0,
            y: 0.0,
            width: 600.0,
            height: 800.0,
        }),
    }
}

fn line_seg(p0: [f64; 2], end: [f64; 2]) -> CubicSegment {
    CubicSegment {
        c1: [
            p0[0] + (end[0] - p0[0]) / 3.0,
            p0[1] + (end[1] - p0[1]) / 3.0,
        ],
        c2: [
            p0[0] + 2.0 * (end[0] - p0[0]) / 3.0,
            p0[1] + 2.0 * (end[1] - p0[1]) / 3.0,
        ],
        end,
    }
}
