//! Parametric shapes (rectangle, ellipse, star) and shape-to-path conversion.
//!
//! Ports `engine/shapes.js` and `engine/shapeConversion.js`.

use serde::{Deserialize, Serialize};

use crate::GeomError;
use crate::bounds::BoundingBox;
use crate::path::{Contour, CubicSegment, line_segment, serialize_path};

const CIRCLE_K: f64 = 0.5522847498307936; // (4 / 3) * tan(PI / 8)
const TAU: f64 = std::f64::consts::TAU;

/// Rectangle shape parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectangleSpec {
    pub width: f64,
    pub height: f64,
    pub radius: f64,
    /// Optional per-corner radii `[top_left, top_right, bottom_right, bottom_left]`.
    pub corner_radii: Option<[f64; 4]>,
}

impl Default for RectangleSpec {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            radius: 0.0,
            corner_radii: None,
        }
    }
}

/// Ellipse / arc / donut shape parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EllipseSpec {
    pub width: f64,
    pub height: f64,
    pub donut: f64,
    pub sweep: f64,
    pub start_angle: f64,
}

impl Default for EllipseSpec {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            donut: 0.0,
            sweep: 1.0,
            start_angle: 0.0,
        }
    }
}

/// Star polygon parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StarSpec {
    pub width: f64,
    pub height: f64,
    pub spikes: f64,
    pub star_thickness: f64,
}

impl Default for StarSpec {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            spikes: 5.0,
            star_thickness: 0.382,
        }
    }
}

/// Supported parametric shapes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ParametricShape {
    Rectangle(RectangleSpec),
    Ellipse(EllipseSpec),
    Star(StarSpec),
}

fn finite_non_negative(value: f64, label: &str) -> Result<f64, GeomError> {
    if !value.is_finite() || value < 0.0 {
        return Err(GeomError::InvalidShape(format!(
            "{label} must be a finite non-negative number."
        )));
    }
    Ok(value)
}

fn check_contour(contour: Contour) -> Result<Contour, GeomError> {
    if !contour.start[0].is_finite() || !contour.start[1].is_finite() {
        return Err(GeomError::InvalidShape(
            "Shape coordinates are outside the supported range.".to_string(),
        ));
    }
    for seg in &contour.segments {
        for coord in [
            seg.c1[0], seg.c1[1], seg.c2[0], seg.c2[1], seg.end[0], seg.end[1],
        ] {
            if !coord.is_finite() {
                return Err(GeomError::InvalidShape(
                    "Shape coordinates are outside the supported range.".to_string(),
                ));
            }
        }
    }
    Ok(contour)
}

fn edge_scale(limit: f64, first: f64, second: f64) -> f64 {
    let total = first + second;
    if total <= limit || total == 0.0 {
        return 1.0;
    }
    if !total.is_finite() {
        let largest = first.max(second);
        return (limit / largest) / (first / largest + second / largest);
    }
    limit / total
}

/// Returns the effective `[TL, TR, BR, BL]` corner radii after local edge-overlap limits,
/// matching `shapes.js` `resolvedCornerRadii`.
pub fn resolved_corner_radii(spec: &RectangleSpec) -> Result<[f64; 4], GeomError> {
    let width = finite_non_negative(spec.width, "Shape width")?;
    let height = finite_non_negative(spec.height, "Shape height")?;

    let radii = if let Some(cr) = spec.corner_radii {
        if !cr.iter().all(|r| r.is_finite()) {
            return Err(GeomError::InvalidShape(
                "Corner radii must contain four finite values.".to_string(),
            ));
        }
        [
            cr[0].max(0.0),
            cr[1].max(0.0),
            cr[2].max(0.0),
            cr[3].max(0.0),
        ]
    } else {
        if !spec.radius.is_finite() {
            return Err(GeomError::InvalidShape(
                "Corner radius must be finite.".to_string(),
            ));
        }
        let r = spec.radius.max(0.0);
        [r, r, r, r]
    };

    let [tl, tr, br, bl] = radii;
    let scales = [
        1.0_f64
            .min(edge_scale(width, tl, tr))
            .min(edge_scale(height, tl, bl)),
        1.0_f64
            .min(edge_scale(width, tl, tr))
            .min(edge_scale(height, tr, br)),
        1.0_f64
            .min(edge_scale(width, bl, br))
            .min(edge_scale(height, tr, br)),
        1.0_f64
            .min(edge_scale(width, bl, br))
            .min(edge_scale(height, tl, bl)),
    ];
    Ok([
        tl * scales[0],
        tr * scales[1],
        br * scales[2],
        bl * scales[3],
    ])
}

/// Converts a rectangle specification into canonical cubic contours.
pub fn rectangle_contours(spec: &RectangleSpec) -> Result<Vec<Contour>, GeomError> {
    let width = finite_non_negative(spec.width, "Shape width")?;
    let height = finite_non_negative(spec.height, "Shape height")?;
    let [tl, tr, br, bl] = resolved_corner_radii(spec)?;

    let start = [tl, 0.0];
    let segments = vec![
        line_segment(start, [width - tr, 0.0]),
        CubicSegment {
            c1: [width - tr + CIRCLE_K * tr, 0.0],
            c2: [width, tr - CIRCLE_K * tr],
            end: [width, tr],
        },
        line_segment([width, tr], [width, height - br]),
        CubicSegment {
            c1: [width, height - br + CIRCLE_K * br],
            c2: [width - br + CIRCLE_K * br, height],
            end: [width - br, height],
        },
        line_segment([width - br, height], [bl, height]),
        CubicSegment {
            c1: [bl - CIRCLE_K * bl, height],
            c2: [0.0, height - bl + CIRCLE_K * bl],
            end: [0.0, height - bl],
        },
        line_segment([0.0, height - bl], [0.0, tl]),
        CubicSegment {
            c1: [0.0, tl - CIRCLE_K * tl],
            c2: [tl - CIRCLE_K * tl, 0.0],
            end: start,
        },
    ];
    Ok(vec![check_contour(Contour {
        start,
        segments,
        closed: true,
    })?])
}

fn fraction(value: f64, label: &str) -> Result<f64, GeomError> {
    if !value.is_finite() {
        return Err(GeomError::InvalidShape(format!("{label} must be finite.")));
    }
    Ok(value.clamp(0.0, 1.0))
}

fn normalized_angle(degrees: f64) -> Result<f64, GeomError> {
    if !degrees.is_finite() {
        return Err(GeomError::InvalidShape(
            "Start angle must be finite.".to_string(),
        ));
    }
    let result = ((degrees % 360.0) + 360.0) % 360.0;
    Ok(if result == 0.0 {
        0.0
    } else {
        result * std::f64::consts::PI / 180.0
    })
}

#[inline]
fn snap_trig(value: f64) -> f64 {
    if value.abs() < 1e-15 {
        return 0.0;
    }
    if (value.abs() - 1.0).abs() < 1e-15 {
        return value.signum();
    }
    value
}

#[inline]
fn ellipse_pt(cx: f64, cy: f64, rx: f64, ry: f64, angle: f64) -> [f64; 2] {
    [
        cx + rx * snap_trig(angle.cos()),
        cy + ry * snap_trig(angle.sin()),
    ]
}

#[inline]
fn ellipse_tan(rx: f64, ry: f64, angle: f64) -> [f64; 2] {
    [-rx * snap_trig(angle.sin()), ry * snap_trig(angle.cos())]
}

fn ellipse_arc(
    cx: f64,
    cy: f64,
    rx: f64,
    ry: f64,
    start_angle: f64,
    delta_angle: f64,
    last_point: Option<[f64; 2]>,
) -> ([f64; 2], Vec<CubicSegment>) {
    let start = ellipse_pt(cx, cy, rx, ry, start_angle);
    let count = ((delta_angle.abs() / std::f64::consts::FRAC_PI_2).ceil() as usize).max(1);
    let step = delta_angle / (count as f64);
    let mut segments = Vec::with_capacity(count);
    for index in 0..count {
        let a0 = start_angle + step * (index as f64);
        let a1 = a0 + step;
        let p0 = if index == 0 {
            start
        } else {
            ellipse_pt(cx, cy, rx, ry, a0)
        };
        let p1 = if index == count - 1 {
            last_point.unwrap_or_else(|| ellipse_pt(cx, cy, rx, ry, a1))
        } else {
            ellipse_pt(cx, cy, rx, ry, a1)
        };
        let alpha = (4.0 / 3.0) * ((a1 - a0) / 4.0).tan();
        let t0 = ellipse_tan(rx, ry, a0);
        let t1 = ellipse_tan(rx, ry, a1);
        segments.push(CubicSegment {
            c1: [p0[0] + t0[0] * alpha, p0[1] + t0[1] * alpha],
            c2: [p1[0] - t1[0] * alpha, p1[1] - t1[1] * alpha],
            end: p1,
        });
    }
    (start, segments)
}

/// Converts an ellipse / arc / donut specification into canonical cubic contours.
pub fn ellipse_contours(spec: &EllipseSpec) -> Result<Vec<Contour>, GeomError> {
    let width = finite_non_negative(spec.width, "Shape width")?;
    let height = finite_non_negative(spec.height, "Shape height")?;
    let donut = fraction(spec.donut, "Donut fraction")?;
    let sweep = fraction(spec.sweep, "Sweep fraction")?;
    if sweep == 0.0 || donut == 1.0 {
        return Ok(Vec::new());
    }

    let start_angle = normalized_angle(spec.start_angle)?;
    let angle = sweep * TAU;
    let full = sweep == 1.0;
    let cx = width / 2.0;
    let cy = height / 2.0;
    let rx = width / 2.0;
    let ry = height / 2.0;

    let (outer_start, outer_segments) = ellipse_arc(
        cx,
        cy,
        rx,
        ry,
        start_angle,
        angle,
        if full {
            Some(ellipse_pt(cx, cy, rx, ry, start_angle))
        } else {
            None
        },
    );

    if full && donut == 0.0 {
        return Ok(vec![check_contour(Contour {
            start: outer_start,
            segments: outer_segments,
            closed: true,
        })?]);
    }

    if full {
        let (inner_start, inner_segments) = ellipse_arc(
            cx,
            cy,
            rx * donut,
            ry * donut,
            start_angle,
            -TAU,
            Some(ellipse_pt(cx, cy, rx * donut, ry * donut, start_angle)),
        );
        return Ok(vec![
            check_contour(Contour {
                start: outer_start,
                segments: outer_segments,
                closed: true,
            })?,
            check_contour(Contour {
                start: inner_start,
                segments: inner_segments,
                closed: true,
            })?,
        ]);
    }

    let outer_end = outer_segments.last().unwrap().end;
    let mut segments = outer_segments;
    if donut > 0.0 {
        let inner_end = ellipse_pt(cx, cy, rx * donut, ry * donut, start_angle + angle);
        let inner_start = ellipse_pt(cx, cy, rx * donut, ry * donut, start_angle);
        segments.push(line_segment(outer_end, inner_end));
        let (_, inner_segs) = ellipse_arc(
            cx,
            cy,
            rx * donut,
            ry * donut,
            start_angle + angle,
            -angle,
            Some(inner_start),
        );
        segments.extend(inner_segs);
    } else {
        segments.push(line_segment(outer_end, [cx, cy]));
    }
    Ok(vec![check_contour(Contour {
        start: outer_start,
        segments,
        closed: true,
    })?])
}

/// Converts a star specification into canonical cubic contours.
pub fn star_contours(spec: &StarSpec) -> Result<Vec<Contour>, GeomError> {
    let width = finite_non_negative(spec.width, "Shape width")?;
    let height = finite_non_negative(spec.height, "Shape height")?;
    if !spec.spikes.is_finite() {
        return Err(GeomError::InvalidShape(
            "Star spikes must be finite.".to_string(),
        ));
    }
    let spikes = (spec.spikes.round().clamp(0.0, 1000.0)) as usize;
    if spikes == 0 {
        return Ok(Vec::new());
    }
    let thickness = fraction(spec.star_thickness, "Star thickness")?;
    let cx = width / 2.0;
    let cy = height / 2.0;
    let rx = width / 2.0;
    let ry = height / 2.0;
    let start_angle = -std::f64::consts::FRAC_PI_2;
    let count = spikes * 2;
    let mut vertices = Vec::with_capacity(count);
    for index in 0..count {
        let angle = start_angle + (index as f64) * std::f64::consts::PI / (spikes as f64);
        let radius = if index % 2 == 0 { 1.0 } else { thickness };
        vertices.push([
            cx + rx * radius * angle.cos(),
            cy + ry * radius * angle.sin(),
        ]);
    }

    let start = vertices[0];
    let mut segments = Vec::with_capacity(count);
    for i in 0..count {
        segments.push(line_segment(vertices[i], vertices[(i + 1) % count]));
    }
    Ok(vec![check_contour(Contour {
        start,
        segments,
        closed: true,
    })?])
}

/// Builds local cubic contours for a parametric shape.
pub fn shape_contours(shape: &ParametricShape) -> Result<Vec<Contour>, GeomError> {
    match shape {
        ParametricShape::Rectangle(spec) => rectangle_contours(spec),
        ParametricShape::Ellipse(spec) => ellipse_contours(spec),
        ParametricShape::Star(spec) => star_contours(spec),
    }
}

/// Serializes a parametric shape into canonical cubic SVG path data.
pub fn shape_path(shape: &ParametricShape) -> Result<String, GeomError> {
    serialize_path(&shape_contours(shape)?)
}

/// Returns whether a parametric shape can be baked into an editable path layer,
/// matching `shapeConversion.js` `canConvertToShape`.
pub fn can_convert_to_shape(shape: &ParametricShape) -> bool {
    match shape {
        ParametricShape::Rectangle(_) | ParametricShape::Star(_) => true,
        ParametricShape::Ellipse(spec) => !(spec.donut != 0.0 && spec.sweep == 1.0),
    }
}

/// Converts an eligible parametric shape into `(path_data, path_bounds)`,
/// matching `shapeConversion.js` `convertLayerToShape`.
pub fn convert_to_shape_path(shape: &ParametricShape) -> Result<(String, BoundingBox), GeomError> {
    if !can_convert_to_shape(shape) {
        return Err(GeomError::InvalidShape(
            "Cannot convert to shape: a full donut ellipse cannot be converted; only rectangles, stars, and eligible ellipses are supported.".to_string(),
        ));
    }
    let (width, height) = match shape {
        ParametricShape::Rectangle(s) => (s.width, s.height),
        ParametricShape::Ellipse(s) => (s.width, s.height),
        ParametricShape::Star(s) => (s.width, s.height),
    };
    let d = shape_path(shape)?;
    Ok((d, BoundingBox::new(0.0, 0.0, width, height)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::contour_bounds;

    #[test]
    fn rounded_rect_scales_overlapping_corner_radii() {
        let spec = RectangleSpec {
            width: 100.0,
            height: 60.0,
            radius: 0.0,
            corner_radii: Some([80.0, 80.0, 20.0, 20.0]),
        };
        let resolved = resolved_corner_radii(&spec).unwrap();
        assert!((resolved[0] - 48.0).abs() < 1e-6);
        assert!((resolved[1] - 48.0).abs() < 1e-6);
        assert!((resolved[2] - 12.0).abs() < 1e-6);
        assert!((resolved[3] - 12.0).abs() < 1e-6);
        let contours = rectangle_contours(&spec).unwrap();
        assert_eq!(contours.len(), 1);
        assert_eq!(contours[0].segments.len(), 8);
        let b = contour_bounds(&contours).unwrap();
        assert!((b.width - 100.0).abs() < 1e-6);
        assert!((b.height - 60.0).abs() < 1e-6);
    }

    #[test]
    fn ellipse_full_donut_and_partial_arc() {
        let donut = ParametricShape::Ellipse(EllipseSpec {
            width: 100.0,
            height: 100.0,
            donut: 0.5,
            sweep: 1.0,
            start_angle: 0.0,
        });
        assert!(!can_convert_to_shape(&donut));
        assert!(convert_to_shape_path(&donut).is_err());
        let contours = shape_contours(&donut).unwrap();
        assert_eq!(contours.len(), 2);

        let arc = ParametricShape::Ellipse(EllipseSpec {
            width: 100.0,
            height: 80.0,
            donut: 0.4,
            sweep: 0.5,
            start_angle: 90.0,
        });
        assert!(can_convert_to_shape(&arc));
        let (d, bounds) = convert_to_shape_path(&arc).unwrap();
        assert!(d.starts_with('M'));
        assert_eq!(bounds.width, 100.0);
        assert_eq!(bounds.height, 80.0);
    }

    #[test]
    fn star_generates_2n_segments_and_matches_js_bounds() {
        let spec = StarSpec {
            width: 100.0,
            height: 100.0,
            spikes: 5.0,
            star_thickness: 0.382,
        };
        let contours = star_contours(&spec).unwrap();
        assert_eq!(contours.len(), 1);
        assert_eq!(contours[0].segments.len(), 10);
        assert!(contours[0].closed);
        let b = contour_bounds(&contours).unwrap();
        assert!((b.x - 2.447174185242318).abs() < 1e-9);
        assert!((b.y - 0.0).abs() < 1e-9);
        assert!((b.width - 95.10565162951536).abs() < 1e-9);
        assert!((b.height - 90.45084971874738).abs() < 1e-9);
    }
}
