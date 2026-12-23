//! 2.5D/3D scene camera rig math: view-projection matrix, handheld micro-motion,
//! 3D point projection, and optical Circle-of-Confusion Depth-of-Field blur.

use serde::{Deserialize, Serialize};

use crate::matrix::Point;
use crate::prng::noise1;
use crate::tilt::Mat4;

/// Minimum vertical field of view in degrees.
pub const CAMERA_MIN_FOV_DEG: f64 = 5.0;
/// Maximum vertical field of view in degrees.
pub const CAMERA_MAX_FOV_DEG: f64 = 150.0;
/// Default vertical field of view in degrees.
pub const CAMERA_DEFAULT_FOV_DEG: f64 = 50.0;

/// Evaluated 2.5D/3D scene camera rig parameters at one frame time.
///
/// Coordinate system:
/// - Scene canvas is `0..scene_w` (left-to-right), `0..scene_h` (top-to-bottom).
/// - `z = 0` is the nominal focal plane; positive `z` recedes deeper into the scene.
/// - A resting camera (`x = 0, y = 0, z = 0, pan = 0, tilt = 0, roll = 0`) projects the
///   `z = 0` plane pixel-identically to the 2D orthographic canvas projection.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraState {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub pan_deg: f64,
    pub tilt_deg: f64,
    pub roll_deg: f64,
    pub fov_deg: f64,
    pub focal_length_mm: f64,
    pub focus_distance: f64,
    pub aperture_fstop: f64,
    pub dof_strength: f64,
    pub handheld_shake: f64,
    pub handheld_freq_hz: f64,
    /// Moves the whole scene before the camera sees it: how a shadow or a reflection is drawn.
    #[serde(skip)]
    pub laid: Option<Mat4>,
}

impl Default for CameraState {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            pan_deg: 0.0,
            tilt_deg: 0.0,
            roll_deg: 0.0,
            fov_deg: CAMERA_DEFAULT_FOV_DEG,
            focal_length_mm: 35.0,
            focus_distance: 0.0,
            aperture_fstop: 2.8,
            dof_strength: 0.0,
            handheld_shake: 0.0,
            handheld_freq_hz: 1.6,
            laid: None,
        }
    }
}

#[inline]
fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

/// Computes the eye-to-focal-plane distance in scene pixels for `scene_h` and vertical `fov_deg`.
pub fn camera_focal_distance(scene_h: f64, fov_deg: f64) -> f64 {
    let h = finite_or(scene_h, 1080.0).max(1.0);
    let fov_rad = finite_or(fov_deg, CAMERA_DEFAULT_FOV_DEG)
        .clamp(CAMERA_MIN_FOV_DEG, CAMERA_MAX_FOV_DEG)
        .to_radians();
    (h * 0.5) / (fov_rad * 0.5).tan().max(1e-5)
}

/// Deterministic smooth handheld camera micro-motion offset `(dx, dy, dpan_deg, dtilt_deg, droll_deg)`.
pub fn camera_handheld_offset(
    time: f64,
    shake: f64,
    freq_hz: f64,
    scene_w: f64,
    scene_h: f64,
) -> (f64, f64, f64, f64, f64) {
    let amp = finite_or(shake, 0.0).clamp(0.0, 1.0);
    if amp <= 1e-6 {
        return (0.0, 0.0, 0.0, 0.0, 0.0);
    }
    let freq = finite_or(freq_hz, 1.6).clamp(0.0, 20.0);
    let t = finite_or(time, 0.0) * freq;
    let w = finite_or(scene_w, 1920.0).max(1.0);
    let h = finite_or(scene_h, 1080.0).max(1.0);

    let nx = noise1(17, 101, t) * 0.65 + noise1(17, 103, t * 2.17 + 1.9) * 0.35;
    let ny = noise1(17, 211, t + 7.3) * 0.65 + noise1(17, 223, t * 1.93 + 3.1) * 0.35;
    let nroll = noise1(17, 307, t * 0.85 + 13.7) * 0.7 + noise1(17, 311, t * 1.71 + 4.2) * 0.3;
    let npan = noise1(17, 401, t * 0.70 + 29.1);
    let ntilt = noise1(17, 409, t * 0.75 + 41.3);

    (
        nx * amp * w * 0.015,
        ny * amp * h * 0.015,
        npan * amp * 0.6,
        ntilt * amp * 0.6,
        nroll * amp * 1.8,
    )
}

/// Returns a copy of `state` with deterministic handheld shake applied at `time`.
pub fn camera_with_handheld(
    mut state: CameraState,
    time: f64,
    scene_w: f64,
    scene_h: f64,
) -> CameraState {
    let (dx, dy, dpan, dtilt, droll) = camera_handheld_offset(
        time,
        state.handheld_shake,
        state.handheld_freq_hz,
        scene_w,
        scene_h,
    );
    state.x += dx;
    state.y += dy;
    state.pan_deg += dpan;
    state.tilt_deg += dtilt;
    state.roll_deg += droll;
    state
}

/// Builds the 4x4 camera view matrix transforming scene world coordinates `(X, Y, Z, 1)`
/// into camera-eye space `(vx, vy, vz, 1)` where `+vz` looks forward into the scene.
pub fn camera_view_matrix(cam: &CameraState, scene_w: f64, scene_h: f64) -> Mat4 {
    let w = finite_or(scene_w, 1920.0).max(1.0);
    let h = finite_or(scene_h, 1080.0).max(1.0);
    let d = camera_focal_distance(h, cam.fov_deg);

    let ex = w * 0.5 + finite_or(cam.x, 0.0);
    let ey = h * 0.5 + finite_or(cam.y, 0.0);
    let ez = finite_or(cam.z, 0.0) - d;

    let pan = finite_or(cam.pan_deg, 0.0).to_radians();
    let tilt = finite_or(cam.tilt_deg, 0.0).to_radians();
    let roll = finite_or(cam.roll_deg, 0.0).to_radians();

    let (sp, cp) = pan.sin_cos();
    let (st, ct) = tilt.sin_cos();
    let (sr, cr) = roll.sin_cos();

    // R_y(-pan): positive pan turns camera right so world shifts left (-x).
    let ry = Mat4::from_rows([
        [cp, 0.0, -sp, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [sp, 0.0, cp, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    // R_x(-tilt): positive tilt pitches camera up so world shifts down (+y in Y-down space).
    let rx = Mat4::from_rows([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, ct, st, 0.0],
        [0.0, -st, ct, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    // R_z(-roll): positive roll tilts camera clockwise so world rotates counter-clockwise.
    let rz = Mat4::from_rows([
        [cr, sr, 0.0, 0.0],
        [-sr, cr, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);

    let rot = rz.multiply(rx).multiply(ry);
    let view = rot.multiply(Mat4::translate(-ex, -ey, -ez));
    cam.laid.map_or(view, |laid| view.multiply(laid))
}

/// Builds the 4x4 perspective view-projection matrix mapping scene world coordinates
/// `(X, Y, Z, 1)` directly to GPU clip space `(x_c, y_c, 0, w_c)`.
///
/// The third row is zeroed so 2.5D quads stay at NDC `z = 0.0` (never clipped by near/far
/// planes) while `w_c = vz` delivers true perspective foreshortening and Z-depth parallax.
pub fn camera_view_projection(cam: &CameraState, scene_w: f64, scene_h: f64) -> Mat4 {
    let w = finite_or(scene_w, 1920.0).max(1.0);
    let h = finite_or(scene_h, 1080.0).max(1.0);
    let d = camera_focal_distance(h, cam.fov_deg);

    let proj = Mat4::from_rows([
        [2.0 * d / w, 0.0, 0.0, 0.0],
        [0.0, -2.0 * d / h, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ]);
    proj.multiply(camera_view_matrix(cam, w, h))
}

/// Returns the camera-space forward depth `vz` of world point `(x, y, z)`.
pub fn camera_point_depth(
    cam: &CameraState,
    scene_w: f64,
    scene_h: f64,
    x: f64,
    y: f64,
    z: f64,
) -> f64 {
    let view = camera_view_matrix(cam, scene_w, scene_h);
    let [_, _, vz, _] = view.transform_vec4([x, y, z, 1.0]);
    vz
}

/// Projects a 3D scene point `(x, y, z)` into 2D screen pixel coordinates `(0..scene_w, 0..scene_h)`.
/// Returns `None` if the point lies at or behind the near eye plane.
pub fn camera_project_point(
    cam: &CameraState,
    scene_w: f64,
    scene_h: f64,
    x: f64,
    y: f64,
    z: f64,
) -> Option<Point> {
    let w = finite_or(scene_w, 1920.0).max(1.0);
    let h = finite_or(scene_h, 1080.0).max(1.0);
    let d = camera_focal_distance(h, cam.fov_deg);
    let vp = camera_view_projection(cam, w, h);
    let [xc, yc, _, wc] = vp.transform_vec4([x, y, z, 1.0]);
    if !wc.is_finite() || wc <= d * 0.02 {
        return None;
    }
    let ndc_x = xc / wc;
    let ndc_y = yc / wc;
    Some(Point::new((ndc_x * 0.5 + 0.5) * w, (0.5 - ndc_y * 0.5) * h))
}

/// How much the lens blurs the point `at` of the scene: a Gaussian sigma in scene pixels, 0 at the
/// distance in focus. How far ahead of the eye the point is counts, whichever way the camera looks.
pub fn camera_blur_at(cam: &CameraState, [scene_w, scene_h]: [f64; 2], at: [f64; 3]) -> f64 {
    let Some(lens) = camera_lens(cam, scene_h) else {
        return 0.0;
    };
    let [x, y, z] = at.map(|v| finite_or(v, 0.0));
    let away = camera_point_depth(cam, scene_w, scene_h, x, y, z).max(lens.nearest);
    ((away - lens.focus).abs() / away * lens.spread).clamp(0.0, CAMERA_MOST_BLUR_PX)
}

/// The `focus_distance` with which `cam` sees the point `at` of the scene sharp.
pub fn camera_focus_for(cam: &CameraState, [scene_w, scene_h]: [f64; 2], at: [f64; 3]) -> f64 {
    let [x, y, z] = at;
    let from_eye = camera_focal_distance(scene_h, cam.fov_deg) - finite_or(cam.z, 0.0);
    camera_point_depth(cam, scene_w, scene_h, x, y, z) - from_eye
}

/// The widest Gaussian sigma a lens may give, in scene pixels.
pub const CAMERA_MOST_BLUR_PX: f64 = 32.0;

/// How a camera blurs what is out of focus.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lens {
    /// Distance from the eye that is sharp.
    pub focus: f64,
    /// Sigma, in scene pixels, for a point that is out of focus by its own whole distance.
    pub spread: f64,
    /// Nothing counts as nearer to the eye than this.
    pub nearest: f64,
}

/// The camera's lens, or `None` when everything is sharp.
pub fn camera_lens(cam: &CameraState, scene_h: f64) -> Option<Lens> {
    let strength = finite_or(cam.dof_strength, 0.0).clamp(0.0, 1.0);
    if strength <= 1e-5 {
        return None;
    }
    let h = finite_or(scene_h, 1080.0).max(1.0);
    let d = camera_focal_distance(h, cam.fov_deg);
    let eye_to_zero = d - finite_or(cam.z, 0.0);
    let focal = finite_or(cam.focal_length_mm, 35.0).clamp(8.0, 400.0);
    let fstop = finite_or(cam.aperture_fstop, 2.8).clamp(0.7, 32.0);
    Some(Lens {
        focus: (eye_to_zero + finite_or(cam.focus_distance, 0.0)).max(d * 0.05),
        spread: (focal / 35.0) * (2.8 / fstop) * strength * (h * 0.045),
        nearest: d * 0.05,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resting_camera_matches_2d_ortho_on_z0() {
        let cam = CameraState::default();
        let w = 1280.0;
        let h = 720.0;
        for (x, y) in [(0.0, 0.0), (640.0, 360.0), (1280.0, 720.0), (213.5, 519.25)] {
            let pt = camera_project_point(&cam, w, h, x, y, 0.0).expect("in front of eye");
            assert!((pt.x - x).abs() < 1e-6, "x mismatch: {} vs {}", pt.x, x);
            assert!((pt.y - y).abs() < 1e-6, "y mismatch: {} vs {}", pt.y, y);
        }
    }

    #[test]
    fn camera_move_produces_real_z_parallax() {
        let w = 1280.0;
        let h = 720.0;
        let cam0 = CameraState::default();
        let cam1 = CameraState {
            x: 160.0,
            ..CameraState::default()
        };

        let near0 = camera_project_point(&cam0, w, h, 640.0, 360.0, 0.0).unwrap();
        let near1 = camera_project_point(&cam1, w, h, 640.0, 360.0, 0.0).unwrap();
        let far0 = camera_project_point(&cam0, w, h, 640.0, 360.0, 400.0).unwrap();
        let far1 = camera_project_point(&cam1, w, h, 640.0, 360.0, 400.0).unwrap();

        let near_shift = (near1.x - near0.x).abs();
        let far_shift = (far1.x - far0.x).abs();
        assert!((near_shift - 160.0).abs() < 1e-5);
        assert!(
            near_shift > far_shift * 1.2,
            "near shift ({near_shift}) must significantly exceed far shift ({far_shift})"
        );
        assert!(far_shift > 20.0, "far layer should still shift noticeably");
    }

    #[test]
    fn dof_blur_is_zero_at_focus_and_increases_with_depth_and_aperture() {
        let frame = [1280.0, 720.0];
        let blur = |cam: &CameraState, z| camera_blur_at(cam, frame, [640.0, 360.0, z]);
        let mut cam = CameraState {
            focus_distance: 0.0,
            aperture_fstop: 2.0,
            dof_strength: 0.85,
            ..CameraState::default()
        };
        let sharp = blur(&cam, 0.0);
        let far_blur = blur(&cam, 400.0);
        assert!(sharp < 1e-9);
        assert!(far_blur > 4.0, "expected visible DOF blur, got {far_blur}");

        // Stopping down the aperture reduces CoC blur.
        cam.aperture_fstop = 8.0;
        let stopped_down = blur(&cam, 400.0);
        assert!(stopped_down < far_blur * 0.4);

        // Whichever way it looks, the focus worked out for a point is right for that point.
        let turned = CameraState {
            z: 200.0,
            pan_deg: 70.0,
            ..cam
        };
        let at = [2400.0, 300.0, 500.0];
        assert!(camera_blur_at(&turned, frame, at) > 0.5);
        let focused = CameraState {
            focus_distance: camera_focus_for(&turned, frame, at),
            ..turned
        };
        assert!(camera_blur_at(&focused, frame, at) < 1e-9);
    }

    #[test]
    fn handheld_motion_is_deterministic_and_zero_when_off() {
        assert_eq!(
            camera_handheld_offset(1.2, 0.0, 1.6, 1280.0, 720.0),
            (0.0, 0.0, 0.0, 0.0, 0.0)
        );
        let a = camera_handheld_offset(1.25, 0.5, 2.0, 1280.0, 720.0);
        let b = camera_handheld_offset(1.25, 0.5, 2.0, 1280.0, 720.0);
        let c = camera_handheld_offset(1.85, 0.5, 2.0, 1280.0, 720.0);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
