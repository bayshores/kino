//! 2D points, affine transforms, anchor-aware layer matrices, and resize math.
//!
//! Ports `engine/geometry.js` and `engine/transformMath.js`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::GeomError;

/// Maximum supported box dimension in pixels (`transformMath.js` `MAX_SIZE`).
pub const MAX_SIZE: f64 = 65_536.0;

/// Smallest width or height a drag resize produces (`transformMath.js` `MIN_DRAG_SIZE`).
pub const MIN_DRAG_SIZE: f64 = 1.0;

/// Smallest width or height accepted by size fields (`transformMath.js` `MIN_FIELD_SIZE`).
pub const MIN_FIELD_SIZE: f64 = 0.001;

/// A 2D point or vector.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    #[inline]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    #[inline]
    pub const fn from_array(p: [f64; 2]) -> Self {
        Self { x: p[0], y: p[1] }
    }

    #[inline]
    pub const fn to_array(self) -> [f64; 2] {
        [self.x, self.y]
    }

    #[inline]
    #[allow(clippy::should_implement_trait)]
    pub fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y)
    }

    #[inline]
    #[allow(clippy::should_implement_trait)]
    pub fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y)
    }

    #[inline]
    pub fn scale(self, factor: f64) -> Self {
        Self::new(self.x * factor, self.y * factor)
    }

    #[inline]
    pub fn lerp(self, other: Self, t: f64) -> Self {
        Self::new(
            self.x + (other.x - self.x) * t,
            self.y + (other.y - self.y) * t,
        )
    }

    #[inline]
    pub fn distance(self, other: Self) -> f64 {
        (other.x - self.x).hypot(other.y - self.y)
    }

    #[inline]
    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }
}

/// A 2D affine matrix `[a, b, c, d, e, f]` in SVG / CSS column-vector form:
/// `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Affine2D(pub [f64; 6]);

impl Default for Affine2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine2D {
    /// Identity transform `[1, 0, 0, 1, 0, 0]`.
    pub const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    #[inline]
    pub const fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self([a, b, c, d, e, f])
    }

    #[inline]
    pub const fn as_array(self) -> [f64; 6] {
        self.0
    }

    #[inline]
    pub const fn translate(x: f64, y: f64) -> Self {
        Self([1.0, 0.0, 0.0, 1.0, x, y])
    }

    #[inline]
    pub const fn scale(sx: f64, sy: f64) -> Self {
        Self([sx, 0.0, 0.0, sy, 0.0, 0.0])
    }

    #[inline]
    pub fn rotate_deg(degrees: f64) -> Self {
        let rad = degrees.to_radians();
        let (s, c) = rad.sin_cos();
        Self([c, s, -s, c, 0.0, 0.0])
    }

    #[inline]
    pub fn rotate_around_deg(degrees: f64, cx: f64, cy: f64) -> Self {
        Self::translate(cx, cy)
            .multiply(Self::rotate_deg(degrees))
            .multiply(Self::translate(-cx, -cy))
    }

    #[inline]
    pub fn skew_x_deg(degrees: f64) -> Self {
        Self([1.0, 0.0, degrees.to_radians().tan(), 1.0, 0.0, 0.0])
    }

    #[inline]
    pub fn skew_y_deg(degrees: f64) -> Self {
        Self([1.0, degrees.to_radians().tan(), 0.0, 1.0, 0.0, 0.0])
    }

    /// Multiplies `self * other` matching `geometry.js` `multiply(a, b)`.
    #[inline]
    pub fn multiply(self, other: Self) -> Self {
        let a = self.0;
        let b = other.0;
        Self([
            a[0] * b[0] + a[2] * b[1],
            a[1] * b[0] + a[3] * b[1],
            a[0] * b[2] + a[2] * b[3],
            a[1] * b[2] + a[3] * b[3],
            a[0] * b[4] + a[2] * b[5] + a[4],
            a[1] * b[4] + a[3] * b[5] + a[5],
        ])
    }

    /// Returns the determinant `a * d - b * c`.
    #[inline]
    pub fn determinant(self) -> f64 {
        let [a, b, c, d, _, _] = self.0;
        a * d - b * c
    }

    /// Returns the inverse matrix, or `None` if singular (`|det| < 1e-9`).
    #[inline]
    pub fn inverse(self) -> Option<Self> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if det.abs() < 1e-9 {
            return None;
        }
        Some(Self([
            d / det,
            -b / det,
            -c / det,
            a / det,
            (c * f - d * e) / det,
            (b * e - a * f) / det,
        ]))
    }

    /// Applies the full affine transform to `(x, y)`.
    #[inline]
    pub fn transform_point(self, x: f64, y: f64) -> Point {
        let m = self.0;
        Point::new(m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }

    /// Applies only the linear part of the matrix to a displacement vector `(dx, dy)`.
    #[inline]
    pub fn transform_vector(self, dx: f64, dy: f64) -> Point {
        let m = self.0;
        Point::new(m[0] * dx + m[2] * dy, m[1] * dx + m[3] * dy)
    }

    /// Returns true if all 6 entries are finite.
    #[inline]
    pub fn is_finite(self) -> bool {
        self.0.iter().all(|v| v.is_finite())
    }
}

/// Layer transform parameters used to build an anchor-aware 2D affine matrix.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LayerTransform {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub skew_x: f64,
    pub skew_y: f64,
    /// Optional anchor in `[x%, y%]` of the box (`[0, 0]` top-left, `[100, 100]` bottom-right).
    /// When `None`, the pivot is the center `(width / 2, height / 2)`.
    pub anchor: Option<[f64; 2]>,
}

impl Default for LayerTransform {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            rotation: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            skew_x: 0.0,
            skew_y: 0.0,
            anchor: None,
        }
    }
}

/// Decomposed transform properties returned by `transform_properties`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DecomposedTransform {
    pub x: f64,
    pub y: f64,
    pub rotation: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub skew_x: f64,
}

/// Computes the pivot point in box pixels matching `geometry.js` `pivotOf`.
#[inline]
pub fn pivot_of(width: f64, height: f64, anchor: Option<[f64; 2]>) -> (f64, f64) {
    match anchor {
        Some([ax, ay]) => ((width * ax) / 100.0, (height * ay) / 100.0),
        None => (width / 2.0, height / 2.0),
    }
}

/// Composes `rotate * scale * skewX * skewY` around the layer's pivot, matching `geometry.js` `layerMatrix`.
pub fn layer_matrix(layer: &LayerTransform) -> Affine2D {
    let angle = layer.rotation * std::f64::consts::PI / 180.0;
    let c = angle.cos();
    let s = angle.sin();
    let mut a = c * layer.scale_x;
    let mut b = s * layer.scale_x;
    let shear = (layer.skew_x * std::f64::consts::PI / 180.0).tan();
    let d = c * layer.scale_y + b * shear;
    let e = -s * layer.scale_y + a * shear;
    if layer.skew_y != 0.0 {
        let shear_y = (layer.skew_y * std::f64::consts::PI / 180.0).tan();
        a += e * shear_y;
        b += d * shear_y;
    }
    let (cx, cy) = pivot_of(layer.width, layer.height, layer.anchor);
    Affine2D([
        a,
        b,
        e,
        d,
        layer.x + cx - a * cx - e * cy,
        layer.y + cy - b * cx - d * cy,
    ])
}

/// Decomposes an affine matrix into `{ x, y, rotation, scale_x, scale_y, skew_x }`,
/// matching `geometry.js` `transformProperties`.
pub fn transform_properties(
    matrix: Affine2D,
    width: f64,
    height: f64,
    anchor: Option<[f64; 2]>,
) -> Result<DecomposedTransform, GeomError> {
    let [a, b, c, d, e, f] = matrix.0;
    let scale_x = a.hypot(b);
    if scale_x < 1e-9 {
        return Err(GeomError::InvalidTransform(
            "Reset zero scale before ungrouping.".to_string(),
        ));
    }
    let (px, py) = pivot_of(width, height, anchor);
    Ok(DecomposedTransform {
        x: e - px + a * px + c * py,
        y: f - py + b * px + d * py,
        rotation: b.atan2(a) * 180.0 / std::f64::consts::PI,
        scale_x,
        scale_y: (a * d - b * c) / scale_x,
        skew_x: ((a * c + b * d) / (scale_x * scale_x)).atan() * 180.0 / std::f64::consts::PI,
    })
}

/// Node in a layer hierarchy for parent/world matrix traversal.
#[derive(Debug, Clone)]
pub struct HierarchyNode<'a> {
    pub id: &'a str,
    pub parent_id: Option<&'a str>,
    pub transform: LayerTransform,
}

/// Computes the combined ancestor matrix for `layer_id`, matching `geometry.js` `parentMatrix`.
pub fn parent_matrix(layer_id: &str, layers: &[HierarchyNode<'_>]) -> Affine2D {
    let Some(layer) = layers.iter().find(|item| item.id == layer_id) else {
        return Affine2D::IDENTITY;
    };
    let mut ancestors = Vec::new();
    let mut visited = HashSet::new();
    visited.insert(layer.id);
    let mut current_parent = layer.parent_id;
    while let Some(pid) = current_parent {
        if !visited.insert(pid) {
            break;
        }
        let Some(parent) = layers.iter().find(|item| item.id == pid) else {
            break;
        };
        ancestors.push(parent.transform);
        current_parent = parent.parent_id;
    }
    ancestors
        .into_iter()
        .rev()
        .fold(Affine2D::IDENTITY, |acc, t| acc.multiply(layer_matrix(&t)))
}

/// Computes the world matrix of `layer_id`, matching `geometry.js` `worldMatrix`.
pub fn world_matrix(layer_id: &str, layers: &[HierarchyNode<'_>]) -> Affine2D {
    let Some(layer) = layers.iter().find(|item| item.id == layer_id) else {
        return Affine2D::IDENTITY;
    };
    parent_matrix(layer_id, layers).multiply(layer_matrix(&layer.transform))
}

/// Computes the new local `(x, y)` for a layer moved by world delta `(dx, dy)`,
/// matching `geometry.js` `moveLayerByWorldDelta`.
pub fn move_layer_by_world_delta(
    layer_id: &str,
    layers: &[HierarchyNode<'_>],
    dx: f64,
    dy: f64,
) -> Point {
    let Some(layer) = layers.iter().find(|item| item.id == layer_id) else {
        return Point::new(dx, dy);
    };
    let to_parent = parent_matrix(layer_id, layers).inverse();
    let delta = match to_parent {
        Some(inv) => inv.transform_vector(dx, dy),
        None => Point::new(dx, dy),
    };
    Point::new(layer.transform.x + delta.x, layer.transform.y + delta.y)
}

// --- Resize math (transformMath.js) ---

/// Width and height of a box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Size2D {
    pub width: f64,
    pub height: f64,
}

impl Size2D {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

/// Fractional anchor `(u, v)` in `[0, 1]^2` that remains fixed during a resize.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FixedPoint {
    pub u: f64,
    pub v: f64,
}

/// Options for `resize_box`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResizeOptions {
    pub dx: f64,
    pub dy: f64,
    pub h: i8,
    pub v: i8,
    pub keep_aspect: bool,
    pub from_center: bool,
    pub min: f64,
    pub max: f64,
}

impl ResizeOptions {
    pub const fn new(h: i8, v: i8, dx: f64, dy: f64) -> Self {
        Self {
            dx,
            dy,
            h,
            v,
            keep_aspect: false,
            from_center: false,
            min: MIN_DRAG_SIZE,
            max: MAX_SIZE,
        }
    }
}

/// Which size field was edited in `size_field_patch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeFieldKey {
    Width,
    Height,
}

/// Patch returned by `size_field_patch`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SizeFieldPatch {
    pub width: Option<f64>,
    pub height: Option<f64>,
}

fn require_handle(h: i8, v: i8) -> Result<(), GeomError> {
    let valid_h = h == -1 || h == 0 || h == 1;
    let valid_v = v == -1 || v == 0 || v == 1;
    if !valid_h || !valid_v || (h == 0 && v == 0) {
        return Err(GeomError::InvalidRange(
            "A handle is a corner or an edge: h and v are -1, 0 or 1, not both 0.".to_string(),
        ));
    }
    Ok(())
}

fn require_positive_box(box_size: Size2D) -> Result<(), GeomError> {
    if !box_size.width.is_finite()
        || box_size.width <= 0.0
        || !box_size.height.is_finite()
        || box_size.height <= 0.0
    {
        return Err(GeomError::InvalidRange(
            "A layer needs a positive width and height to resize.".to_string(),
        ));
    }
    Ok(())
}

/// Computes the fixed point fraction `{ u, v }` for dragging handle `(h, v)`,
/// matching `transformMath.js` `fixedPoint`.
pub fn fixed_point(
    h: i8,
    v: i8,
    from_center: bool,
    keep_aspect: bool,
) -> Result<FixedPoint, GeomError> {
    require_handle(h, v)?;
    let fraction = |sign: i8| -> f64 {
        if from_center {
            0.5
        } else if sign > 0 {
            0.0
        } else if sign < 0 {
            1.0
        } else if keep_aspect {
            0.5
        } else {
            0.0
        }
    };
    Ok(FixedPoint {
        u: fraction(h),
        v: fraction(v),
    })
}

/// Computes the new `{ width, height }` after dragging a resize handle,
/// matching `transformMath.js` `resizeBox`.
pub fn resize_box(start: Size2D, opts: ResizeOptions) -> Result<Size2D, GeomError> {
    require_positive_box(start)?;
    require_handle(opts.h, opts.v)?;
    if !opts.dx.is_finite() || !opts.dy.is_finite() {
        return Err(GeomError::InvalidRange(
            "The resize distance must be finite.".to_string(),
        ));
    }
    let stretch = if opts.from_center { 2.0 } else { 1.0 };
    let width = if opts.h != 0 {
        start.width + stretch * (opts.h as f64) * opts.dx
    } else {
        start.width
    };
    let height = if opts.v != 0 {
        start.height + stretch * (opts.v as f64) * opts.dy
    } else {
        start.height
    };
    let min_width = opts.min.min(start.width);
    let min_height = opts.min.min(start.height);
    if !opts.keep_aspect {
        return Ok(Size2D::new(
            width.clamp(min_width, opts.max),
            height.clamp(min_height, opts.max),
        ));
    }
    let across = width / start.width;
    let down = height / start.height;
    let mut ratio = if opts.v == 0 {
        across
    } else if opts.h == 0 {
        down
    } else if (across - 1.0).abs() >= (down - 1.0).abs() {
        across
    } else {
        down
    };
    let lowest = (min_width / start.width).max(min_height / start.height);
    let highest = lowest.max((opts.max / start.width).min(opts.max / start.height));
    ratio = ratio.clamp(lowest, highest);
    Ok(Size2D::new(start.width * ratio, start.height * ratio))
}

/// Computes the `(x, y)` that keeps `fixed` stationary during a resize,
/// matching `transformMath.js` `placeResized`.
pub fn place_resized(start: &LayerTransform, next: &LayerTransform, fixed: FixedPoint) -> Point {
    let before = layer_matrix(start).transform_point(fixed.u * start.width, fixed.v * start.height);
    let next_zero = LayerTransform {
        x: 0.0,
        y: 0.0,
        ..*next
    };
    let offset =
        layer_matrix(&next_zero).transform_point(fixed.u * next.width, fixed.v * next.height);
    Point::new(before.x - offset.x, before.y - offset.y)
}

/// Computes the width/height patch when typing into a size field,
/// matching `transformMath.js` `sizeFieldPatch`.
pub fn size_field_patch(
    width: f64,
    height: f64,
    lock_aspect: bool,
    key: SizeFieldKey,
    value: f64,
    min: f64,
    max: f64,
) -> SizeFieldPatch {
    if !lock_aspect
        || !width.is_finite()
        || width <= 0.0
        || !height.is_finite()
        || height <= 0.0
        || !value.is_finite()
    {
        return match key {
            SizeFieldKey::Width => SizeFieldPatch {
                width: Some(value),
                height: None,
            },
            SizeFieldKey::Height => SizeFieldPatch {
                width: None,
                height: Some(value),
            },
        };
    }
    let ratio = match key {
        SizeFieldKey::Width => height / width,
        SizeFieldKey::Height => width / height,
    };
    let mut edited = value.clamp(min, max);
    let mut derived = edited * ratio;
    if derived < min {
        derived = min;
        edited = (min / ratio).clamp(min, max);
    } else if derived > max {
        derived = max;
        edited = (max / ratio).clamp(min, max);
    }
    let rounded_derived = (derived * 1e6).round() / 1e6;
    match key {
        SizeFieldKey::Width => SizeFieldPatch {
            width: Some(edited),
            height: Some(rounded_derived),
        },
        SizeFieldKey::Height => SizeFieldPatch {
            width: Some(rounded_derived),
            height: Some(edited),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "expected {a} ~= {b}");
    }

    #[test]
    fn matrix_multiply_and_inverse_roundtrip() {
        let m = Affine2D::translate(10.0, -5.0)
            .multiply(Affine2D::rotate_deg(30.0))
            .multiply(Affine2D::scale(2.0, 0.5));
        let inv = m.inverse().expect("invertible");
        let id = m.multiply(inv);
        for (actual, expected) in id.0.iter().zip(Affine2D::IDENTITY.0.iter()) {
            approx(*actual, *expected);
        }
        assert!(Affine2D::scale(0.0, 1.0).inverse().is_none());
    }

    #[test]
    fn layer_matrix_and_decompose_roundtrip() {
        let layer = LayerTransform {
            x: 120.0,
            y: 80.0,
            width: 200.0,
            height: 100.0,
            rotation: 35.0,
            scale_x: 1.5,
            scale_y: 0.75,
            skew_x: 12.0,
            skew_y: 0.0,
            anchor: Some([25.0, 75.0]),
        };
        let m = layer_matrix(&layer);
        let d = transform_properties(m, layer.width, layer.height, layer.anchor).unwrap();
        approx(d.x, layer.x);
        approx(d.y, layer.y);
        approx(d.rotation, layer.rotation);
        approx(d.scale_x, layer.scale_x);
        approx(d.scale_y, layer.scale_y);
        approx(d.skew_x, layer.skew_x);
    }

    #[test]
    fn world_delta_inverts_parent_scale() {
        let parent = HierarchyNode {
            id: "g1",
            parent_id: None,
            transform: LayerTransform {
                x: 1000.0,
                y: 2000.0,
                width: 100.0,
                height: 100.0,
                scale_x: 10.0,
                scale_y: 10.0,
                ..Default::default()
            },
        };
        let child = HierarchyNode {
            id: "c1",
            parent_id: Some("g1"),
            transform: LayerTransform {
                x: 5.0,
                y: 8.0,
                width: 20.0,
                height: 20.0,
                ..Default::default()
            },
        };
        let moved = move_layer_by_world_delta("c1", &[parent, child], 20.0, -30.0);
        approx(moved.x, 7.0);
        approx(moved.y, 5.0);
    }

    #[test]
    fn resize_box_and_place_resized_keep_fixed_corner() {
        let start = LayerTransform {
            x: 50.0,
            y: 40.0,
            width: 100.0,
            height: 50.0,
            rotation: 20.0,
            ..Default::default()
        };
        let fp = fixed_point(1, 1, false, true).unwrap();
        assert_eq!(fp, FixedPoint { u: 0.0, v: 0.0 });
        let mut opts = ResizeOptions::new(1, 1, 50.0, 10.0);
        opts.keep_aspect = true;
        let resized = resize_box(Size2D::new(start.width, start.height), opts).unwrap();
        approx(resized.width, 150.0);
        approx(resized.height, 75.0);
        let next = LayerTransform {
            width: resized.width,
            height: resized.height,
            ..start
        };
        let pos = place_resized(&start, &next, fp);
        let next_placed = LayerTransform {
            x: pos.x,
            y: pos.y,
            ..next
        };
        let before_tl = layer_matrix(&start).transform_point(0.0, 0.0);
        let after_tl = layer_matrix(&next_placed).transform_point(0.0, 0.0);
        approx(before_tl.x, after_tl.x);
        approx(before_tl.y, after_tl.y);
    }

    #[test]
    fn size_field_patch_locks_aspect() {
        let patch = size_field_patch(
            200.0,
            100.0,
            true,
            SizeFieldKey::Width,
            50.0,
            MIN_FIELD_SIZE,
            MAX_SIZE,
        );
        assert_eq!(patch.width, Some(50.0));
        assert_eq!(patch.height, Some(25.0));
    }

    #[test]
    fn layer_matrix_matches_js_with_skew_y_and_anchor() {
        let m = layer_matrix(&LayerTransform {
            x: 120.0,
            y: 80.0,
            width: 200.0,
            height: 100.0,
            rotation: 35.0,
            scale_x: 1.5,
            scale_y: 0.75,
            skew_x: 12.0,
            skew_y: 5.0,
            anchor: Some([25.0, 75.0]),
        });
        let expected = [
            1.2139417723940547,
            0.9301141329058347,
            -0.1690081142347279,
            0.7972401859653278,
            121.97851994790187,
            48.7012794073087,
        ];
        for (a, b) in m.0.iter().zip(expected.iter()) {
            assert!((a - b).abs() < 1e-12, "{a} != {b}");
        }
    }
}
