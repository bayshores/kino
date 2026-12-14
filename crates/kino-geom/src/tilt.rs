//! 2.5D perspective tilt math: exact 4x4 projection matrix, quad projection, bounds,
//! backface/visibility checks, and homography clipping.
//!
//! Ports `engine/tilt.js` and adds an exact 4x4 matrix for GPU renderers.

use serde::{Deserialize, Serialize};

use crate::bounds::BoundingBox;
use crate::matrix::{Affine2D, Point};

/// Maximum tilt angle in degrees (at 90 degrees the plane is edge-on).
pub const TILT_LIMIT: f64 = 89.0;
pub const PERSPECTIVE_MIN: f64 = 100.0;
pub const PERSPECTIVE_MAX: f64 = 100_000.0;
pub const DEFAULT_PERSPECTIVE: f64 = 1600.0;
pub const TILT_TOLERANCE: f64 = 0.3;
const MAX_CELLS: usize = 32;

/// 2.5D tilt state of a layer: `rotateX`, `rotateY` (degrees), and eye distance `perspective` (px).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TiltState {
    pub rotate_x: f64,
    pub rotate_y: f64,
    pub perspective: f64,
}

impl Default for TiltState {
    fn default() -> Self {
        Self {
            rotate_x: 0.0,
            rotate_y: 0.0,
            perspective: DEFAULT_PERSPECTIVE,
        }
    }
}

/// A projected 2D point together with its normalized homogeneous depth `h = depth / perspective`
/// and whether the eye-plane clamp (`0.02 * perspective`) was triggered.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProjectedPoint {
    pub x: f64,
    pub y: f64,
    pub depth: f64,
    pub held: bool,
}

/// Column-major 4x4 matrix suitable for GPU uniforms (WGSL / Metal / OpenGL).
///
/// Indexing: `cols[col][row]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Mat4 {
    pub cols: [[f64; 4]; 4],
}

impl Default for Mat4 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat4 {
    pub const IDENTITY: Self = Self {
        cols: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    /// Constructs a `Mat4` from row-major rows `rows[row][col]`.
    pub const fn from_rows(rows: [[f64; 4]; 4]) -> Self {
        Self {
            cols: [
                [rows[0][0], rows[1][0], rows[2][0], rows[3][0]],
                [rows[0][1], rows[1][1], rows[2][1], rows[3][1]],
                [rows[0][2], rows[1][2], rows[2][2], rows[3][2]],
                [rows[0][3], rows[1][3], rows[2][3], rows[3][3]],
            ],
        }
    }

    /// Returns a flat column-major `[f64; 16]` array.
    pub const fn to_cols_array(self) -> [f64; 16] {
        let c = self.cols;
        [
            c[0][0], c[0][1], c[0][2], c[0][3],
            c[1][0], c[1][1], c[1][2], c[1][3],
            c[2][0], c[2][1], c[2][2], c[2][3],
            c[3][0], c[3][1], c[3][2], c[3][3],
        ]
    }

    /// Returns a flat column-major `[f32; 16]` array ready for wgpu buffer upload.
    pub fn to_cols_array_f32(self) -> [f32; 16] {
        let arr = self.to_cols_array();
        let mut out = [0.0_f32; 16];
        for (dst, &src) in out.iter_mut().zip(arr.iter()) {
            *dst = src as f32;
        }
        out
    }

    /// Returns a flat row-major `[f64; 16]` array.
    pub const fn to_rows_array(self) -> [f64; 16] {
        let c = self.cols;
        [
            c[0][0], c[1][0], c[2][0], c[3][0],
            c[0][1], c[1][1], c[2][1], c[3][1],
            c[0][2], c[1][2], c[2][2], c[3][2],
            c[0][3], c[1][3], c[2][3], c[3][3],
        ]
    }

    pub const fn translate(x: f64, y: f64, z: f64) -> Self {
        Self::from_rows([
            [1.0, 0.0, 0.0, x],
            [0.0, 1.0, 0.0, y],
            [0.0, 0.0, 1.0, z],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Lifts a 2D affine matrix into a 4x4 matrix operating on `(x, y, 0, 1)`.
    pub const fn from_affine2d(m: Affine2D) -> Self {
        let [a, b, c, d, e, f] = m.0;
        Self::from_rows([
            [a, c, 0.0, e],
            [b, d, 0.0, f],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Matrix multiplication `self * other`.
    pub fn multiply(self, other: Self) -> Self {
        let mut cols = [[0.0_f64; 4]; 4];
        for c in 0..4 {
            for r in 0..4 {
                cols[c][r] = self.cols[0][r] * other.cols[c][0]
                    + self.cols[1][r] * other.cols[c][1]
                    + self.cols[2][r] * other.cols[c][2]
                    + self.cols[3][r] * other.cols[c][3];
            }
        }
        Self { cols }
    }

    /// Multiplies a homogeneous 4-vector `[x, y, z, w]`.
    #[inline]
    pub fn transform_vec4(self, v: [f64; 4]) -> [f64; 4] {
        let c = self.cols;
        [
            c[0][0] * v[0] + c[1][0] * v[1] + c[2][0] * v[2] + c[3][0] * v[3],
            c[0][1] * v[0] + c[1][1] * v[1] + c[2][1] * v[2] + c[3][1] * v[3],
            c[0][2] * v[0] + c[1][2] * v[1] + c[2][2] * v[2] + c[3][2] * v[3],
            c[0][3] * v[0] + c[1][3] * v[1] + c[2][3] * v[2] + c[3][3] * v[3],
        ]
    }

    /// Projects a 2D plane point `(x, y, 0, 1)` with perspective divide `(x'/w', y'/w')`.
    /// Returns `None` if `w' <= 1e-12`.
    pub fn project_point(self, x: f64, y: f64) -> Option<Point> {
        let [px, py, _, pw] = self.transform_vec4([x, y, 0.0, 1.0]);
        if pw <= 1e-12 {
            return None;
        }
        Some(Point::new(px / pw, py / pw))
    }
}

#[inline]
fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

fn clamped_params(state: &TiltState) -> (f64, f64, f64) {
    let rx = finite_or(state.rotate_x, 0.0)
        .clamp(-TILT_LIMIT, TILT_LIMIT)
        .to_radians();
    let ry = finite_or(state.rotate_y, 0.0)
        .clamp(-TILT_LIMIT, TILT_LIMIT)
        .to_radians();
    let p = finite_or(state.perspective, DEFAULT_PERSPECTIVE)
        .clamp(PERSPECTIVE_MIN, PERSPECTIVE_MAX);
    (rx, ry, p)
}

/// True when the layer state is tilted in 3D (`|rotate_x| > 1e-6 || |rotate_y| > 1e-6`).
pub fn has_tilt(state: &TiltState) -> bool {
    finite_or(state.rotate_x, 0.0).abs() > 1e-6 || finite_or(state.rotate_y, 0.0).abs() > 1e-6
}

/// Builds the exact 4x4 perspective tilt matrix around the local origin `(0, 0)`:
/// `Persp(p) * RotX(rx) * RotY(ry)`, matching CSS `perspective(p) rotateX(rx) rotateY(ry)`
/// and `tilt.js` `tiltDepthProjector`.
pub fn tilt_matrix4_local(state: &TiltState) -> Mat4 {
    let (rx, ry, p) = clamped_params(state);
    let (sx, cx) = rx.sin_cos();
    let (sy, cy) = ry.sin_cos();
    let inv_p = 1.0 / p;
    Mat4::from_rows([
        [cy, 0.0, sy, 0.0],
        [sy * sx, cx, -cy * sx, 0.0],
        [-sy * cx, sx, cy * cx, 0.0],
        [sy * cx * inv_p, -sx * inv_p, -cy * cx * inv_p, 1.0],
    ])
}

/// Builds the exact 4x4 perspective tilt matrix around `pivot` (for example the layer center or anchor).
pub fn tilt_matrix4_around_pivot(state: &TiltState, pivot: Point) -> Mat4 {
    Mat4::translate(pivot.x, pivot.y, 0.0)
        .multiply(tilt_matrix4_local(state))
        .multiply(Mat4::translate(-pivot.x, -pivot.y, 0.0))
}

/// Projects a point `(u, v)` relative to the pivot with depth and eye-clamp status,
/// matching `tilt.js` `tiltDepthProjector`.
pub fn tilt_project_depth(state: &TiltState, u: f64, v: f64) -> ProjectedPoint {
    let (rx, ry, p) = clamped_params(state);
    let (sx, cx) = rx.sin_cos();
    let (sy, cy) = ry.sin_cos();
    let x1 = u * cy;
    let z1 = -u * sy;
    let y2 = v * cx - z1 * sx;
    let z2 = v * sx + z1 * cx;
    let raw_depth = p - z2;
    let depth = raw_depth.max(p * 0.02);
    let w = p / depth;
    ProjectedPoint {
        x: x1 * w,
        y: y2 * w,
        depth: depth / p,
        held: depth != raw_depth,
    }
}

/// Projects a point `(u, v)` relative to the pivot to screen coordinates relative to the pivot,
/// matching `tilt.js` `tiltProjector`.
pub fn tilt_project(state: &TiltState, u: f64, v: f64) -> Point {
    let pt = tilt_project_depth(state, u, v);
    Point::new(pt.x, pt.y)
}

/// Projects the 4 corners of `box_` (relative to the pivot) in clockwise order
/// (top-left, top-right, bottom-right, bottom-left).
pub fn tilt_quad_corners(state: &TiltState, box_: BoundingBox) -> [ProjectedPoint; 4] {
    [
        tilt_project_depth(state, box_.x, box_.y),
        tilt_project_depth(state, box_.right(), box_.y),
        tilt_project_depth(state, box_.right(), box_.bottom()),
        tilt_project_depth(state, box_.x, box_.bottom()),
    ]
}

/// Computes the exact projected bounding box of `box_` (relative to the pivot),
/// matching `tilt.js` `tiltedBounds`.
pub fn tilted_bounds(state: &TiltState, box_: BoundingBox) -> BoundingBox {
    let corners = tilt_quad_corners(state, box_);
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for c in corners {
        min_x = min_x.min(c.x);
        min_y = min_y.min(c.y);
        max_x = max_x.max(c.x);
        max_y = max_y.max(c.y);
    }
    BoundingBox::new(min_x, min_y, max_x - min_x, max_y - min_y)
}

/// Computes the layer's default pivot in parent coordinates (middle of its box),
/// matching `tilt.js` `tiltPivot`.
pub fn tilt_pivot(x: f64, y: f64, width: f64, height: f64) -> Point {
    Point::new(
        finite_or(x, 0.0) + finite_or(width, 0.0) / 2.0,
        finite_or(y, 0.0) + finite_or(height, 0.0) / 2.0,
    )
}

/// Returns the row-major 3x3 plane-to-screen homography matching `tilt.js` `tiltHomography`.
pub fn tilt_homography(state: &TiltState) -> [f64; 9] {
    let (rx, ry, p) = clamped_params(state);
    let (sx, cx) = rx.sin_cos();
    let (sy, cy) = ry.sin_cos();
    [
        cy,
        0.0,
        0.0,
        sy * sx,
        cx,
        0.0,
        (sy * cx) / p,
        -sx / p,
        1.0,
    ]
}

/// Returns true when the tilted plane faces away from the viewer (backface) or collapses.
///
/// Evaluates the raw (unclamped) signed area of the projected quad or plane normal z-component.
pub fn tilt_is_backface(state: &TiltState, box_: BoundingBox) -> bool {
    let rx = finite_or(state.rotate_x, 0.0).to_radians();
    let ry = finite_or(state.rotate_y, 0.0).to_radians();
    let normal_z = rx.cos() * ry.cos();
    if normal_z <= 0.0 {
        return true;
    }
    let corners = tilt_quad_corners(state, box_);
    let mut signed_area = 0.0;
    for i in 0..4 {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        signed_area += a.x * b.y - b.x * a.y;
    }
    signed_area <= 0.0
}

/// Clipped visible portion of a tilted plane on a convex screen polygon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TiltVisiblePart {
    /// Corners on the flat plane `[u, v]` relative to the pivot.
    pub plane: Vec<[f64; 2]>,
    /// Corners on screen `[x, y, h]` relative to the pivot.
    pub points: Vec<[f64; 3]>,
}

fn clip_polygon(
    polygon: &[[f64; 2]],
    inside: impl Fn([f64; 2]) -> f64,
) -> Vec<[f64; 2]> {
    let mut kept = Vec::new();
    let n = polygon.len();
    for i in 0..n {
        let point = polygon[i];
        let next = polygon[(i + 1) % n];
        let a = inside(point);
        let b = inside(next);
        if a >= 0.0 {
            kept.push(point);
        }
        if (a >= 0.0) != (b >= 0.0) {
            let t = a / (a - b);
            kept.push([
                point[0] + (next[0] - point[0]) * t,
                point[1] + (next[1] - point[1]) * t,
            ]);
        }
    }
    kept
}

/// Clips the tilted `box_` (relative to the pivot) to what lies in front of the eye and inside
/// the convex `screen` polygon (relative to the pivot), matching `tilt.js` `tiltVisiblePart`.
pub fn tilt_visible_part(
    state: &TiltState,
    box_: BoundingBox,
    screen: &[Point],
) -> Option<TiltVisiblePart> {
    if screen.len() < 3 {
        return None;
    }
    let m = tilt_homography(state);
    let depth = |pt: [f64; 2]| m[6] * pt[0] + m[7] * pt[1] + m[8];
    let mut plane = clip_polygon(
        &[
            [box_.x, box_.y],
            [box_.right(), box_.y],
            [box_.right(), box_.bottom()],
            [box_.x, box_.bottom()],
        ],
        |pt| depth(pt) - 0.021,
    );
    if plane.len() < 3 {
        return None;
    }
    let mut area = 0.0;
    for i in 0..screen.len() {
        let a = screen[i];
        let b = screen[(i + 1) % screen.len()];
        area += a.x * b.y - b.x * a.y;
    }
    let turn = if area > 0.0 { 1.0 } else { -1.0 };
    for i in 0..screen.len() {
        if plane.len() < 3 {
            return None;
        }
        let p0 = screen[i];
        let p1 = screen[(i + 1) % screen.len()];
        plane = clip_polygon(&plane, |pt| {
            let h = depth(pt);
            let x = m[0] * pt[0] + m[1] * pt[1] + m[2];
            let y = m[3] * pt[0] + m[4] * pt[1] + m[5];
            turn * ((p1.x - p0.x) * (y - p0.y * h) - (p1.y - p0.y) * (x - p0.x * h))
        });
    }
    if plane.len() < 3 {
        return None;
    }
    let points = plane
        .iter()
        .map(|&pt| {
            let h = depth(pt);
            [
                (m[0] * pt[0] + m[1] * pt[1] + m[2]) / h,
                (m[3] * pt[0] + m[4] * pt[1] + m[5]) / h,
                h,
            ]
        })
        .collect();
    Some(TiltVisiblePart { plane, points })
}

/// Returns true if any part of the tilted `box_` is in front of the eye and visible inside `screen`.
pub fn tilt_is_visible(state: &TiltState, box_: BoundingBox, screen: &[Point]) -> bool {
    tilt_visible_part(state, box_, screen).is_some()
}

/// Computes the adaptive triangle grid dimensions for SVG fallback rendering, matching `tilt.js` `tiltGrid`.
pub fn tilt_grid(state: &TiltState, box_: BoundingBox, tolerance: f64) -> (usize, usize, f64) {
    let grid_error = |cols: usize, rows: usize| -> f64 {
        let mut worst = 0.0_f64;
        for row in 0..rows {
            let v0 = box_.y + (box_.height * (row as f64)) / (rows as f64);
            let v1 = box_.y + (box_.height * ((row + 1) as f64)) / (rows as f64);
            for col in 0..cols {
                let u0 = box_.x + (box_.width * (col as f64)) / (cols as f64);
                let u1 = box_.x + (box_.width * ((col + 1) as f64)) / (cols as f64);
                let a = tilt_project(state, u0, v0);
                let b = tilt_project(state, u1, v1);
                let mid = tilt_project(state, (u0 + u1) / 2.0, (v0 + v1) / 2.0);
                let err = (mid.x - (a.x + b.x) / 2.0).hypot(mid.y - (a.y + b.y) / 2.0);
                worst = worst.max(err);
            }
        }
        worst
    };
    let mut cols = 1usize;
    let mut rows = 1usize;
    let mut error = grid_error(cols, rows);
    while error > tolerance && (cols < MAX_CELLS || rows < MAX_CELLS) {
        let wider = if cols < MAX_CELLS {
            grid_error((cols + 1).min(MAX_CELLS), rows)
        } else {
            f64::INFINITY
        };
        let taller = if rows < MAX_CELLS {
            grid_error(cols, (rows + 1).min(MAX_CELLS))
        } else {
            f64::INFINITY
        };
        if wider <= taller {
            cols += 1;
            error = wider;
        } else {
            rows += 1;
            error = taller;
        }
    }
    (cols, rows, error)
}

/// Computes the 2D affine matrix mapping source triangle `s` onto target triangle `t`,
/// matching `tilt.js` `triangleMatrix`.
pub fn triangle_matrix(s: [[f64; 2]; 3], t: [[f64; 2]; 3]) -> Option<Affine2D> {
    let [[x0, y0], [x1, y1], [x2, y2]] = s;
    let det = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
    if det.abs() < 1e-12 {
        return None;
    }
    let solve = |r0: f64, r1: f64, r2: f64| -> (f64, f64, f64) {
        let p = ((r1 - r0) * (y2 - y0) - (r2 - r0) * (y1 - y0)) / det;
        let q = ((x1 - x0) * (r2 - r0) - (x2 - x0) * (r1 - r0)) / det;
        (p, q, r0 - p * x0 - q * y0)
    };
    let (a, c, e) = solve(t[0][0], t[1][0], t[2][0]);
    let (b, d, f) = solve(t[0][1], t[1][1], t[2][1]);
    Some(Affine2D([a, b, c, d, e, f]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mat4_projection_matches_tilt_depth_projector() {
        let state = TiltState {
            rotate_x: 25.0,
            rotate_y: -35.0,
            perspective: 1200.0,
        };
        let mat = tilt_matrix4_local(&state);
        for (u, v) in [(-100.0, -50.0), (100.0, -50.0), (100.0, 50.0), (-100.0, 50.0)] {
            let projected = tilt_project_depth(&state, u, v);
            let m_pt = mat.project_point(u, v).unwrap();
            assert!((m_pt.x - projected.x).abs() < 1e-9);
            assert!((m_pt.y - projected.y).abs() < 1e-9);
            let vec4 = mat.transform_vec4([u, v, 0.0, 1.0]);
            assert!((vec4[3] - projected.depth).abs() < 1e-9);
        }
    }

    #[test]
    fn mat4_around_pivot_keeps_pivot_fixed() {
        let state = TiltState {
            rotate_x: 30.0,
            rotate_y: 20.0,
            perspective: 1000.0,
        };
        let pivot = Point::new(320.0, 180.0);
        let mat = tilt_matrix4_around_pivot(&state, pivot);
        let p = mat.project_point(pivot.x, pivot.y).unwrap();
        assert!((p.x - pivot.x).abs() < 1e-9);
        assert!((p.y - pivot.y).abs() < 1e-9);
    }

    #[test]
    fn visibility_and_backface_checks() {
        let front = TiltState {
            rotate_x: 20.0,
            rotate_y: 15.0,
            perspective: 1600.0,
        };
        let box_ = BoundingBox::new(-100.0, -50.0, 200.0, 100.0);
        assert!(!tilt_is_backface(&front, box_));

        let screen = [
            Point::new(-500.0, -500.0),
            Point::new(500.0, -500.0),
            Point::new(500.0, 500.0),
            Point::new(-500.0, 500.0),
        ];
        assert!(tilt_is_visible(&front, box_, &screen));
        let offscreen = [
            Point::new(1000.0, 1000.0),
            Point::new(1200.0, 1000.0),
            Point::new(1200.0, 1200.0),
            Point::new(1000.0, 1200.0),
        ];
        assert!(!tilt_is_visible(&front, box_, &offscreen));
    }

    #[test]
    fn js_parity_tilt_depth_and_bounds() {
        let state = TiltState {
            rotate_x: 25.0,
            rotate_y: -35.0,
            perspective: 1200.0,
        };
        let d = tilt_project_depth(&state, 80.0, -40.0);
        assert!((d.x - 66.90836904486258).abs() < 1e-12);
        assert!((d.y - (-56.81318418635064)).abs() < 1e-12);
        assert!((d.depth - 0.9794314893429776).abs() < 1e-12);
        assert!(!d.held);

        let b = tilted_bounds(&state, BoundingBox::new(-100.0, -50.0, 200.0, 100.0));
        assert!((b.x - (-79.86190390202553)).abs() < 1e-12);
        assert!((b.y - (-71.3912927085612)).abs() < 1e-12);
        assert!((b.width - 167.09193157898451).abs() < 1e-12);
        assert!((b.height - 139.20357270624248).abs() < 1e-12);
    }
}
