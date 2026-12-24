//! Laying a flat layer on a flat surface of a shot (the ground, a wall, a phone's screen).
//!
//! A [`Surface`] says where each place of the surface shows in the scene. Places on it are measured
//! in its own pixels from its middle, x to the right and y down. A layer that lies there is given
//! back as the plain transform and 3D tilt that draw it there, so everything that knows a tilted
//! layer (drawing, bounds, checks) knows this one too.

use crate::matrix::{Affine2D, LayerTransform, layer_matrix, transform_properties};
use crate::tilt::{PERSPECTIVE_MIN, TiltState};

/// `[a, b, c, d, e, f, g, h]`: the place (u, v) shows at
/// `((a u + b v + c) / (g u + h v + 1), (d u + e v + f) / (g u + h v + 1))`.
pub type Surface = [f64; 8];

/// The eye is never farther than this from a layer laid on a surface.
const FARTHEST_EYE: f64 = 1600.0;

/// Where a place of the surface shows, or None when it is behind the eye.
pub fn surface_point(surface: &Surface, u: f64, v: f64) -> Option<(f64, f64)> {
    let [a, b, c, d, e, f, g, h] = *surface;
    let w = g * u + h * v + 1.0;
    (w > 1e-6).then_some(((a * u + b * v + c) / w, (d * u + e * v + f) / w))
}

/// How much bigger or smaller the middle of the surface shows than its own pixels.
pub fn surface_scale(surface: &Surface) -> f64 {
    let [a, b, c, d, e, f, g, h] = *surface;
    ((a - c * g) * (e - f * h) - (b - c * h) * (d - f * g))
        .abs()
        .sqrt()
}

/// The 3x3 matrix (rows) that takes a place counted from the layer's middle to the surface: its
/// own turn, size and skew, then its own tilt, then the middle's place `at` on the surface.
fn layer_on_page(layer: &LayerTransform, tilt: &TiltState, at: (f64, f64)) -> [[f64; 3]; 3] {
    let [a, b, c, d, _, _] = layer_matrix(layer).0;
    let t = crate::tilt::tilt_homography(tilt);
    let flat = [[a, c, 0.0], [b, d, 0.0], [0.0, 0.0, 1.0]];
    let tilted = times(
        [[t[0], t[1], 0.0], [t[3], t[4], 0.0], [t[6], t[7], 1.0]],
        flat,
    );
    times(
        [[1.0, 0.0, at.0], [0.0, 1.0, at.1], [0.0, 0.0, 1.0]],
        tilted,
    )
}

fn times(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

/// The transform and tilt that draw `layer` with its middle at `at` on the surface. None when that
/// place is behind the eye, or the layer is seen exactly from its edge.
pub fn lay_on_surface(
    surface: &Surface,
    layer: &LayerTransform,
    tilt: &TiltState,
    at: (f64, f64),
) -> Option<(LayerTransform, TiltState)> {
    let [a, b, c, d, e, f, g, h] = *surface;
    let m = times(
        [[a, b, c], [d, e, f], [g, h, 1.0]],
        layer_on_page(layer, tilt, at),
    );
    let w = m[2][2];
    if w.is_nan() || w <= 1e-6 {
        return None;
    }
    let m = m.map(|row| row.map(|v| v / w));
    let (cx, cy, g) = (m[0][2], m[1][2], [m[2][0], m[2][1]]);
    // Near the middle: `seen = middle + near q / (1 + g q)`.
    let near = [
        [m[0][0] - cx * g[0], m[0][1] - cx * g[1]],
        [m[1][0] - cy * g[0], m[1][1] - cy * g[1]],
    ];
    let det = near[0][0] * near[1][1] - near[0][1] * near[1][0];
    if det.is_nan() || det.abs() <= 1e-9 {
        return None;
    }
    // How fast the picture shrinks per scene pixel, and the tilt around the eye that does so.
    let k = [
        (g[0] * near[1][1] - g[1] * near[1][0]) / det,
        (g[1] * near[0][0] - g[0] * near[0][1]) / det,
    ];
    let eye = (1.7 / k[0].hypot(k[1]).max(1e-12)).clamp(PERSPECTIVE_MIN, FARTHEST_EYE);
    let rx = (-eye * k[1]).atan();
    let ry = (eye * k[0] * rx.cos()).atan();
    let ((sx, cx_), (sy, cy_)) = (rx.sin_cos(), ry.sin_cos());
    // What the layer does on its plane first, so that the tilt ends up at `near`.
    let row = |i: usize| {
        (
            near[0][i] / cy_,
            (near[1][i] - sy * sx * near[0][i] / cy_) / cx_,
        )
    };
    let ((a, b), (c, d)) = (row(0), row(1));
    let (px, py) = (layer.width / 2.0, layer.height / 2.0);
    let matrix = Affine2D([a, b, c, d, cx - a * px - c * py, cy - b * px - d * py]);
    let flat = transform_properties(matrix, layer.width, layer.height, None).ok()?;
    Some((
        LayerTransform {
            x: flat.x,
            y: flat.y,
            width: layer.width,
            height: layer.height,
            rotation: flat.rotation,
            scale_x: flat.scale_x,
            scale_y: flat.scale_y,
            skew_x: flat.skew_x,
            skew_y: 0.0,
            anchor: None,
        },
        TiltState {
            rotate_x: rx.to_degrees(),
            rotate_y: ry.to_degrees(),
            perspective: eye,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tilt::tilt_project;

    #[test]
    fn a_layer_on_a_surface_is_drawn_where_the_surface_shows_it() {
        // The ground of a shot: its far side is small and high in the picture.
        let ground: Surface = [1.1, 0.35, 900.0, 0.12, 0.42, 760.0, 0.0002, -0.0011];
        let layer = LayerTransform {
            x: 5.0,
            y: 9.0,
            width: 400.0,
            height: 120.0,
            rotation: 20.0,
            scale_x: 1.5,
            scale_y: 0.8,
            skew_x: 6.0,
            anchor: Some([0.0, 0.0]),
            ..LayerTransform::default()
        };
        let own = TiltState {
            rotate_x: 12.0,
            rotate_y: -8.0,
            perspective: 1200.0,
        };
        let at = (60.0, -140.0);
        let (flat, tilt) = lay_on_surface(&ground, &layer, &own, at).expect("in view");
        let page = layer_on_page(&layer, &own, at);
        let middle = layer_matrix(&flat).transform_point(200.0, 60.0);
        for (x, y) in [(0.0, 0.0), (400.0, 0.0), (400.0, 120.0), (90.0, 70.0)] {
            let q = [x - 200.0, y - 60.0, 1.0];
            let [u, v, w] = page.map(|r| r[0] * q[0] + r[1] * q[1] + r[2]);
            let wanted = surface_point(&ground, u / w, v / w).unwrap();
            let on_plane = layer_matrix(&flat).transform_point(x, y);
            let seen = tilt_project(&tilt, on_plane.x - middle.x, on_plane.y - middle.y);
            let off = (seen.x + middle.x - wanted.0).hypot(seen.y + middle.y - wanted.1);
            assert!(off < 1e-6, "({x}, {y}) is {off} px off");
        }
        let behind = lay_on_surface(&ground, &layer, &own, (0.0, 2000.0));
        assert_eq!(behind, None);
    }
}
