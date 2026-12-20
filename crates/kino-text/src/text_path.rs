//! Kinetic text-on-path layout (`arc`, `wave`, `circle`, `bezier`) with tangent glyph rotation.
//!
//! Displaces shaped glyph origins along parametric curves in local text-box space while
//! optionally rotating each glyph to follow the curve tangent (`align_to_tangent`).

use std::f64::consts::{PI, TAU};

use kino_schema::{TextPathKind, TextPathSpec};

use crate::{ShapedGlyph, ShapedText};

/// One sampled point and tangent angle (in degrees, clockwise in Y-down canvas space) on a text path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextPathSample {
    pub x: f64,
    pub y: f64,
    pub tangent_deg: f64,
}

#[inline]
fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

fn eval_quad_bezier(p0: [f64; 2], p1: [f64; 2], p2: [f64; 2], t: f64) -> [f64; 2] {
    let u = 1.0 - t;
    [
        u * u * p0[0] + 2.0 * u * t * p1[0] + t * t * p2[0],
        u * u * p0[1] + 2.0 * u * t * p1[1] + t * t * p2[1],
    ]
}

fn eval_cubic_bezier(p0: [f64; 2], p1: [f64; 2], p2: [f64; 2], p3: [f64; 2], t: f64) -> [f64; 2] {
    let u = 1.0 - t;
    let u2 = u * u;
    let t2 = t * t;
    [
        u2 * u * p0[0] + 3.0 * u2 * t * p1[0] + 3.0 * u * t2 * p2[0] + t2 * t * p3[0],
        u2 * u * p0[1] + 3.0 * u2 * t * p1[1] + 3.0 * u * t2 * p2[1] + t2 * t * p3[1],
    ]
}

fn eval_catmull_rom(p0: [f64; 2], p1: [f64; 2], p2: [f64; 2], p3: [f64; 2], t: f64) -> [f64; 2] {
    let t2 = t * t;
    let t3 = t2 * t;
    let x = 0.5
        * ((2.0 * p1[0])
            + (-p0[0] + p2[0]) * t
            + (2.0 * p0[0] - 5.0 * p1[0] + 4.0 * p2[0] - p3[0]) * t2
            + (-p0[0] + 3.0 * p1[0] - 3.0 * p2[0] + p3[0]) * t3);
    let y = 0.5
        * ((2.0 * p1[1])
            + (-p0[1] + p2[1]) * t
            + (2.0 * p0[1] - 5.0 * p1[1] + 4.0 * p2[1] - p3[1]) * t2
            + (-p0[1] + 3.0 * p1[1] - 3.0 * p2[1] + p3[1]) * t3);
    [x, y]
}

/// Arc-length parameterized polyline sampled from a `TextPathKind::Bezier` point list.
struct BezierCurveLut {
    pts: Vec<[f64; 2]>,
    cum_len: Vec<f64>,
    total_len: f64,
}

impl BezierCurveLut {
    fn build(points: &[[f64; 2]]) -> Option<Self> {
        if points.len() < 2 {
            return None;
        }
        let samples_per_seg = 64usize;
        let mut pts = Vec::new();
        match points.len() {
            2 => {
                let p0 = points[0];
                let p1 = points[1];
                for i in 0..=samples_per_seg {
                    let t = i as f64 / samples_per_seg as f64;
                    pts.push([p0[0] + (p1[0] - p0[0]) * t, p0[1] + (p1[1] - p0[1]) * t]);
                }
            }
            3 => {
                for i in 0..=samples_per_seg {
                    let t = i as f64 / samples_per_seg as f64;
                    pts.push(eval_quad_bezier(points[0], points[1], points[2], t));
                }
            }
            4 => {
                for i in 0..=samples_per_seg {
                    let t = i as f64 / samples_per_seg as f64;
                    pts.push(eval_cubic_bezier(
                        points[0], points[1], points[2], points[3], t,
                    ));
                }
            }
            n => {
                // Chained cubic bezier segments when (n - 1) % 3 == 0; otherwise smooth Catmull-Rom.
                if (n - 1).is_multiple_of(3) {
                    let segs = (n - 1) / 3;
                    for seg in 0..segs {
                        let base = seg * 3;
                        let start_i = usize::from(seg > 0);
                        for i in start_i..=samples_per_seg {
                            let t = i as f64 / samples_per_seg as f64;
                            pts.push(eval_cubic_bezier(
                                points[base],
                                points[base + 1],
                                points[base + 2],
                                points[base + 3],
                                t,
                            ));
                        }
                    }
                } else {
                    let segs = n - 1;
                    for seg in 0..segs {
                        let p0 = points[seg.saturating_sub(1)];
                        let p1 = points[seg];
                        let p2 = points[seg + 1];
                        let p3 = points[(seg + 2).min(n - 1)];
                        let start_i = usize::from(seg > 0);
                        for i in start_i..=samples_per_seg {
                            let t = i as f64 / samples_per_seg as f64;
                            pts.push(eval_catmull_rom(p0, p1, p2, p3, t));
                        }
                    }
                }
            }
        }
        if pts.len() < 2 {
            return None;
        }
        let mut cum_len = Vec::with_capacity(pts.len());
        cum_len.push(0.0);
        let mut acc = 0.0;
        for w in pts.windows(2) {
            acc += (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
            cum_len.push(acc);
        }
        Some(Self {
            pts,
            cum_len,
            total_len: acc.max(1e-6),
        })
    }

    fn sample_at_arc_fraction(&self, u: f64) -> TextPathSample {
        let target = u.clamp(0.0, 1.0) * self.total_len;
        let idx = match self
            .cum_len
            .binary_search_by(|v| v.partial_cmp(&target).unwrap_or(std::cmp::Ordering::Equal))
        {
            Ok(i) => i.min(self.pts.len() - 2),
            Err(i) => i.saturating_sub(1).min(self.pts.len() - 2),
        };
        let d0 = self.cum_len[idx];
        let d1 = self.cum_len[idx + 1];
        let seg_len = (d1 - d0).max(1e-9);
        let local_t = ((target - d0) / seg_len).clamp(0.0, 1.0);
        let a = self.pts[idx];
        let b = self.pts[idx + 1];
        let x = a[0] + (b[0] - a[0]) * local_t;
        let y = a[1] + (b[1] - a[1]) * local_t;
        let tangent_deg = (b[1] - a[1]).atan2(b[0] - a[0]).to_degrees();
        TextPathSample { x, y, tangent_deg }
    }
}

/// Samples a `TextPathSpec` for a glyph whose original horizontal center along the line is
/// `glyph_cx` (in local text-box pixels).
pub fn sample_text_path(
    spec: &TextPathSpec,
    glyph_cx: f64,
    line_center_x: f64,
    line_span: f64,
    box_w: f64,
    box_h: f64,
    base_y: f64,
) -> TextPathSample {
    let offset = finite_or(spec.offset, 0.0);
    match spec.kind {
        TextPathKind::Arc => {
            let r = finite_or(spec.radius, 240.0).max(1.0);
            let dx = glyph_cx - line_center_x;
            let theta = (dx / r) + offset * PI;
            let x = line_center_x + r * theta.sin();
            let y = base_y + r * (1.0 - theta.cos());
            TextPathSample {
                x,
                y,
                tangent_deg: theta.to_degrees(),
            }
        }
        TextPathKind::Circle => {
            let r = finite_or(spec.radius, 240.0).max(1.0);
            let cx = box_w * 0.5;
            let cy = box_h * 0.5;
            let dx = glyph_cx - line_center_x;
            let theta = (dx / r) + offset * TAU;
            let x = cx + r * theta.sin();
            let y = cy - r * theta.cos();
            TextPathSample {
                x,
                y,
                tangent_deg: theta.to_degrees(),
            }
        }
        TextPathKind::Wave => {
            let amp = finite_or(spec.amplitude, 32.0);
            let freq = finite_or(spec.frequency, 1.0).max(0.0);
            let span = line_span.max(box_w).max(1.0);
            let u = glyph_cx / span;
            let phi = (u * freq + offset) * TAU;
            let y = base_y + amp * phi.sin();
            let dydx = amp * (freq * TAU / span) * phi.cos();
            TextPathSample {
                x: glyph_cx,
                y,
                tangent_deg: dydx.atan().to_degrees(),
            }
        }
        TextPathKind::Bezier => {
            if let Some(lut) = BezierCurveLut::build(&spec.points) {
                let span = line_span.max(1.0);
                let line_start = line_center_x - span * 0.5;
                let u = ((glyph_cx - line_start) / span) + offset;
                lut.sample_at_arc_fraction(u)
            } else {
                TextPathSample {
                    x: glyph_cx,
                    y: base_y,
                    tangent_deg: 0.0,
                }
            }
        }
    }
}

/// Applies `spec` to a slice of glyphs belonging to one shaped line in text-box local coordinates.
pub fn apply_text_path_to_line(
    glyphs: &mut [ShapedGlyph],
    spec: &TextPathSpec,
    line_x: f64,
    line_y: f64,
    line_width: f64,
    box_w: f64,
    box_h: f64,
) {
    let line_span = line_width.max(1.0);
    let line_center_x = line_x + line_width * 0.5;
    let bezier_lut = (spec.kind == TextPathKind::Bezier)
        .then(|| BezierCurveLut::build(&spec.points))
        .flatten();
    let offset = finite_or(spec.offset, 0.0);

    for glyph in glyphs.iter_mut() {
        if glyph.hidden {
            continue;
        }
        let orig_cx = line_x + glyph.x + glyph.advance * 0.5;
        let orig_dy = glyph.y;
        let sample = if let Some(ref lut) = bezier_lut {
            let line_start = line_center_x - line_span * 0.5;
            let u = ((orig_cx - line_start) / line_span) + offset;
            lut.sample_at_arc_fraction(u)
        } else {
            sample_text_path(
                spec,
                orig_cx,
                line_center_x,
                line_span,
                box_w,
                box_h,
                line_y,
            )
        };
        glyph.x = sample.x - line_x - glyph.advance * 0.5;
        glyph.y = sample.y - line_y + orig_dy;
        if spec.align_to_tangent {
            glyph.rotation += sample.tangent_deg;
        }
    }
}

/// Warps every shaped line's glyphs onto the curve defined by `spec`.
pub fn apply_text_path(shaped: &mut ShapedText, spec: &TextPathSpec) {
    let box_w = shaped.width.max(shaped.natural_width).max(1.0);
    let box_h = shaped.height.max(shaped.natural_height).max(1.0);
    for line in &mut shaped.lines {
        apply_text_path_to_line(
            &mut line.glyphs,
            spec,
            line.x,
            line.y,
            line.width,
            box_w,
            box_h,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FontRegistry, FontSpec, TextLayoutInput, layout_text};

    #[test]
    fn arc_and_wave_displace_glyphs_and_rotate_to_tangent() {
        let fonts = FontRegistry::with_bundled();
        let input = TextLayoutInput {
            text: "KINETIC".to_string(),
            font: FontSpec {
                family: "Inter".to_string(),
                weight: 700.0,
                ..Default::default()
            },
            font_size: 48.0,
            width: 600.0,
            height: 200.0,
            ..Default::default()
        };
        let straight = layout_text(&input, &fonts).unwrap();

        let mut arc = straight.clone();
        apply_text_path(
            &mut arc,
            &TextPathSpec {
                kind: TextPathKind::Arc,
                radius: 200.0,
                align_to_tangent: true,
                ..Default::default()
            },
        );
        let first_g = &arc.lines[0].glyphs[0];
        let last_g = arc.lines[0].glyphs.last().unwrap();
        assert!(
            first_g.y > 1.0 && last_g.y > 1.0,
            "arc endpoints should curve downward relative to center crest"
        );
        assert!(first_g.rotation < -5.0 && last_g.rotation > 5.0);

        let mut wave = straight.clone();
        apply_text_path(
            &mut wave,
            &TextPathSpec {
                kind: TextPathKind::Wave,
                amplitude: 40.0,
                frequency: 1.5,
                align_to_tangent: true,
                ..Default::default()
            },
        );
        let ys: Vec<f64> = wave.lines[0].glyphs.iter().map(|g| g.y).collect();
        let min_y = ys.iter().copied().fold(f64::INFINITY, f64::min);
        let max_y = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert!(max_y - min_y > 20.0, "wave must displace glyphs vertically");
    }

    #[test]
    fn bezier_and_circle_follow_curve_geometry() {
        let fonts = FontRegistry::with_bundled();
        let input = TextLayoutInput {
            text: "CURVE".to_string(),
            font: FontSpec {
                family: "Inter".to_string(),
                weight: 600.0,
                ..Default::default()
            },
            font_size: 36.0,
            width: 400.0,
            height: 400.0,
            ..Default::default()
        };
        let straight = layout_text(&input, &fonts).unwrap();

        let mut bez = straight.clone();
        apply_text_path(
            &mut bez,
            &TextPathSpec {
                kind: TextPathKind::Bezier,
                points: vec![[40.0, 260.0], [160.0, 60.0], [260.0, 340.0], [360.0, 120.0]],
                align_to_tangent: true,
                ..Default::default()
            },
        );
        let mut any_rotated = false;
        for g in &bez.lines[0].glyphs {
            if g.rotation.abs() > 5.0 {
                any_rotated = true;
            }
        }
        assert!(any_rotated, "bezier glyphs should align to curve tangents");

        let mut circ = straight;
        apply_text_path(
            &mut circ,
            &TextPathSpec {
                kind: TextPathKind::Circle,
                radius: 140.0,
                align_to_tangent: true,
                ..Default::default()
            },
        );
        let g0 = &circ.lines[0].glyphs[0];
        let g_last = circ.lines[0].glyphs.last().unwrap();
        assert!((g_last.rotation - g0.rotation).abs() > 15.0);
    }
}
