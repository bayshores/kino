//! How a picture moves, from the measure helper's optical flow (Apple Vision), as the original's
//! fingerprint.mjs reads it: each frame pair's whole-frame move (pan, zoom, rotation) fitted to a
//! 16 x 9 grid of arrows, then the share of still pairs, the longest still stretch, the share with
//! the camera moving and how many cuts land in motion. Plain math on numbers: a saved reference's
//! measure (kino-agent ref_text.rs) and reference_drift's render measure both use it, so the two
//! sides are measured the same way.

use kino_schema::{CameraCurveDna, CameraMoveKind, TransitionDna, TransitionKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Below this much motion (frame diagonals a second) a frame pair is still (`STILL_SPEED`).
pub const STILL_SPEED: f64 = 0.015;
/// A camera move: the whole-frame part of the motion is at least this fast and at least as big
/// as the motion left over inside the picture (`CAMERA_SPEED`).
pub const CAMERA_SPEED: f64 = 0.02;
/// A cut lands in motion when the motion around it (median of 3 pairs each side) is at least this
/// (`MOVING_CUT`).
pub const MOVING_CUT: f64 = 0.06;

/// The helper's grid of arrows (`flow`: `{cols, rows, u, v}`), in pixels of the frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlowGrid {
    pub cols: usize,
    pub rows: usize,
    pub u: Vec<f64>,
    pub v: Vec<f64>,
}

impl FlowGrid {
    /// The helper's answer, or `None` when it is not a whole grid.
    pub fn from_json(flow: &Value) -> Option<Self> {
        let numbers = |key: &str| -> Option<Vec<f64>> {
            flow[key]
                .as_array()?
                .iter()
                .map(|v| v.as_f64().or(Some(0.0)))
                .collect()
        };
        let grid = Self {
            cols: flow["cols"].as_u64()? as usize,
            rows: flow["rows"].as_u64()? as usize,
            u: numbers("u")?,
            v: numbers("v")?,
        };
        let cells = grid.cols * grid.rows;
        (cells > 0 && grid.u.len() >= cells && grid.v.len() >= cells).then_some(grid)
    }
}

/// What one frame pair shows: a hard cut between its frames, a still picture, motion inside a
/// steady frame, or the camera moving (a pan, zoom or rotation).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairKind {
    Cut,
    #[default]
    Still,
    Inside,
    Camera,
}

/// Per-frame-pair fitted 2D similarity motion from optical flow, normalized to frame coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowTransform {
    pub t: f64,
    pub dt: f64,
    /// Horizontal pan velocity as fraction of frame width per second (positive = right).
    pub tx_per_s: f64,
    /// Vertical pan velocity as fraction of frame height per second (positive = down).
    pub ty_per_s: f64,
    /// Scale rate per second (`s / dt`; positive = push/zoom-in, negative = pull/zoom-out).
    pub scale_per_s: f64,
    /// Rotation rate in degrees per second.
    pub rot_deg_per_s: f64,
    /// Total flow speed in frame diagonals per second.
    pub speed: f64,
    /// Residual inside-frame motion unexplained by global similarity (diagonals per second).
    pub inside_speed: f64,
    /// Whole-frame camera speed (diagonals per second).
    pub camera_speed: f64,
    /// Spatial directional asymmetry across halves of the flow grid (wipe indicator, 0..1).
    pub directional_asymmetry: f64,
    /// Classification matching [`PairKind`].
    pub kind: PairKind,
}

impl FlowTransform {
    /// Convert a full per-pair transform to the compact [`FlowPair`] used by `flow_facts`.
    pub fn to_flow_pair(self) -> FlowPair {
        FlowPair {
            t: self.t,
            dt: (self.kind != PairKind::Cut).then_some(self.dt),
            speed: self.speed,
            kind: self.kind,
        }
    }

    /// Construct a cut-marker transform for a frame pair spanning a hard cut.
    pub fn cut(t: f64, dt: f64) -> Self {
        Self {
            t,
            dt,
            kind: PairKind::Cut,
            ..Self::default()
        }
    }
}

/// One measured frame pair: the second frame's time, the seconds since the first (`dt`), its
/// speed in frame diagonals a second and its kind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlowPair {
    pub t: f64,
    pub dt: Option<f64>,
    pub speed: f64,
    pub kind: PairKind,
}

fn median(values: &[f64]) -> Option<f64> {
    let mut list: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if list.is_empty() {
        return None;
    }
    list.sort_by(f64::total_cmp);
    let middle = list.len() / 2;
    Some(if list.len() % 2 == 1 {
        list[middle]
    } else {
        (list[middle - 1] + list[middle]) / 2.0
    })
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len().max(1) as f64
}

fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale + 0.5).floor() / scale + 0.0
}

/// A cell of the grid: its center (pixels from the frame's center) and its arrow.
#[derive(Clone, Copy)]
struct Cell {
    x: f64,
    y: f64,
    u: f64,
    v: f64,
}

/// The whole-frame move fitted to the grid (`fitGlobalMotion`): pan `(tx, ty)` in pixels, zoom
/// `s` and rotation `r`, fitted twice (the second time without the cells the first fit explains
/// worst), and the mean arrow left unexplained and the mean arrow length.
fn fit_global_motion(grid: &FlowGrid, width: f64, height: f64) -> ([f64; 4], f64, f64) {
    let mut cells = Vec::with_capacity(grid.cols * grid.rows);
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let index = row * grid.cols + col;
            cells.push(Cell {
                x: ((col as f64 + 0.5) / grid.cols as f64 - 0.5) * width,
                y: ((row as f64 + 0.5) / grid.rows as f64 - 0.5) * height,
                u: grid.u[index],
                v: grid.v[index],
            });
        }
    }
    let fit = |list: &[Cell]| -> [f64; 4] {
        let n = list.len() as f64;
        let mx = list.iter().map(|c| c.x).sum::<f64>() / n;
        let my = list.iter().map(|c| c.y).sum::<f64>() / n;
        let mu = list.iter().map(|c| c.u).sum::<f64>() / n;
        let mv = list.iter().map(|c| c.v).sum::<f64>() / n;
        let (mut sxx, mut zoom, mut turn) = (0.0, 0.0, 0.0);
        for c in list {
            let (x, y, du, dv) = (c.x - mx, c.y - my, c.u - mu, c.v - mv);
            sxx += x * x + y * y;
            zoom += du * x + dv * y;
            turn += dv * x - du * y;
        }
        let s = if sxx > 0.0 { zoom / sxx } else { 0.0 };
        let r = if sxx > 0.0 { turn / sxx } else { 0.0 };
        [mu - s * mx + r * my, mv - r * mx - s * my, s, r]
    };
    let misses = |[tx, ty, s, r]: [f64; 4]| -> Vec<f64> {
        cells
            .iter()
            .map(|c| (c.u - (tx + s * c.x - r * c.y)).hypot(c.v - (ty + r * c.x + s * c.y)))
            .collect()
    };
    let mut model = fit(&cells);
    let first = misses(model);
    let limit = (2.0 * median(&first).unwrap_or(0.0)).max(0.5);
    let kept: Vec<Cell> = cells
        .iter()
        .zip(&first)
        .filter(|(_, miss)| **miss <= limit)
        .map(|(c, _)| *c)
        .collect();
    if kept.len() as f64 >= cells.len() as f64 / 3.0 && kept.len() < cells.len() {
        model = fit(&kept);
    }
    let residual = mean(&misses(model));
    let magnitude = mean(&cells.iter().map(|c| c.u.hypot(c.v)).collect::<Vec<_>>());
    (model, residual, magnitude)
}

/// Directional asymmetry of flow magnitudes between left/right and top/bottom halves of the
/// grid (0..1): high values indicate localized wipe/edge sweeps across part of the frame.
fn grid_asymmetry(grid: &FlowGrid) -> f64 {
    if grid.cols < 2 || grid.rows < 2 {
        return 0.0;
    }
    let mid_c = grid.cols / 2;
    let mid_r = grid.rows / 2;
    let (mut left, mut right, mut top, mut bottom) = (0.0, 0.0, 0.0, 0.0);
    let (mut lc, mut rc, mut tc, mut bc) = (0usize, 0usize, 0usize, 0usize);
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let idx = row * grid.cols + col;
            let mag = grid.u[idx].hypot(grid.v[idx]);
            if col < mid_c {
                left += mag;
                lc += 1;
            } else {
                right += mag;
                rc += 1;
            }
            if row < mid_r {
                top += mag;
                tc += 1;
            } else {
                bottom += mag;
                bc += 1;
            }
        }
    }
    let l_avg = left / lc.max(1) as f64;
    let r_avg = right / rc.max(1) as f64;
    let t_avg = top / tc.max(1) as f64;
    let b_avg = bottom / bc.max(1) as f64;
    let h_asym = if l_avg + r_avg > 1e-6 {
        (l_avg - r_avg).abs() / (l_avg + r_avg)
    } else {
        0.0
    };
    let v_asym = if t_avg + b_avg > 1e-6 {
        (t_avg - b_avg).abs() / (t_avg + b_avg)
    } else {
        0.0
    };
    h_asym.max(v_asym).clamp(0.0, 1.0)
}

/// Full 2D similarity transform `(tx, ty, scale, rot)` fitted to one frame pair at `t`, `dt`
/// seconds after its first frame, measured at `width` x `height`.
pub fn pair_transform(
    grid: &FlowGrid,
    (width, height): (f64, f64),
    t: f64,
    dt: f64,
) -> FlowTransform {
    let dt = dt.max(1e-6);
    let ([tx, ty, s, r], residual, magnitude) = fit_global_motion(grid, width, height);
    let diagonal = width.hypot(height).max(1.0);
    let per_second = |pixels: f64| pixels / diagonal / dt;
    // A corner is half a diagonal from the center: zoom and rotation move it that far times s or r.
    let camera_speed = per_second(tx.hypot(ty)) + (s / dt).abs() * 0.5 + (r / dt).abs() * 0.5;
    let speed = per_second(magnitude);
    let inside_speed = per_second(residual);
    let kind = if speed < STILL_SPEED {
        PairKind::Still
    } else if camera_speed >= CAMERA_SPEED && camera_speed >= inside_speed {
        PairKind::Camera
    } else {
        PairKind::Inside
    };
    FlowTransform {
        t,
        dt,
        tx_per_s: tx / width.max(1.0) / dt,
        ty_per_s: ty / height.max(1.0) / dt,
        scale_per_s: s / dt,
        rot_deg_per_s: (r / dt).to_degrees(),
        speed,
        inside_speed,
        camera_speed,
        directional_asymmetry: grid_asymmetry(grid),
        kind,
    }
}

/// One frame pair's motion (`pairMotion`) at `t`, `dt` seconds after its first frame, measured at
/// `width` x `height`: its speed and whether it is still, moves inside or moves the camera.
pub fn pair_motion(grid: &FlowGrid, (width, height): (f64, f64), t: f64, dt: f64) -> FlowPair {
    pair_transform(grid, (width, height), t, dt).to_flow_pair()
}

/// Whether a pair ending at `t`, `dt` after its first frame, spans one of the hard `cuts`.
pub fn spans_cut(t: f64, dt: f64, cuts: &[f64]) -> bool {
    cuts.iter()
        .any(|&cut| cut > t - dt - 1e-6 && cut <= t + 1e-6)
}

/// The longest still stretch (`motion.longestStill`): seconds (1 decimal) and where it starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct StillHold {
    pub seconds: f64,
    pub at: Option<f64>,
}

/// The motion part of a fingerprint that reference_drift reads (`motion`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionFacts {
    pub still_share: f64,
    pub longest_still: StillHold,
}

/// The camera part (`camera.moving`: the share of pairs with the camera moving).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CameraFacts {
    pub moving: f64,
}

/// How cuts hand off (`handoff`): in the middle of motion, or between held pictures.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handoff {
    pub cuts: usize,
    pub in_motion: usize,
    pub hard: usize,
}

/// The motion, camera and handoff of measured pairs (`fingerprint` motion, camera, handoff), in
/// time order; `None` each without a pair that is not a cut (and handoff without cuts).
pub fn flow_facts(
    pairs: &[FlowPair],
    cuts: &[f64],
) -> (Option<MotionFacts>, Option<CameraFacts>, Option<Handoff>) {
    let moving: Vec<&FlowPair> = pairs.iter().filter(|p| p.kind != PairKind::Cut).collect();
    if moving.is_empty() {
        return (None, None, None);
    }
    let gaps: Vec<f64> = moving.windows(2).map(|w| w[1].t - w[0].t).collect();
    let spacing = median(&gaps).unwrap_or(1.0 / 12.0);
    let (mut longest, mut run, mut still) = (StillHold::default(), None::<(f64, f64)>, 0usize);
    for pair in pairs {
        if pair.kind == PairKind::Still {
            still += 1;
            let (start, _) = run.unwrap_or((pair.t - pair.dt.unwrap_or(spacing), pair.t));
            run = Some((start, pair.t));
            if pair.t - start > longest.seconds {
                longest = StillHold {
                    seconds: pair.t - start,
                    at: Some(start),
                };
            }
        } else {
            run = None;
        }
    }
    let count = moving.len() as f64;
    let motion = MotionFacts {
        still_share: round(still as f64 / count, 2),
        longest_still: StillHold {
            seconds: round(longest.seconds, 1),
            at: longest.at.map(|at| round(at, 1)),
        },
    };
    let camera = CameraFacts {
        moving: round(
            moving.iter().filter(|p| p.kind == PairKind::Camera).count() as f64 / count,
            2,
        ),
    };
    let handoff = (!cuts.is_empty()).then(|| {
        let in_motion = cuts
            .iter()
            .filter(|&&cut| {
                let near: Vec<f64> = moving
                    .iter()
                    .filter(|p| (p.t - cut).abs() <= 3.5 * spacing)
                    .map(|p| p.speed)
                    .collect();
                median(&near).is_some_and(|m| m >= MOVING_CUT)
            })
            .count();
        Handoff {
            cuts: cuts.len(),
            in_motion,
            hard: cuts.len() - in_motion,
        }
    });
    (Some(motion), Some(camera), handoff)
}

/// Reads optical flow between frames kino renders (reference_drift's render measure): the
/// kino-measure helper in the agent. One session per check of a scene, frames sent as they are
/// drawn so only one pair is held at a time.
pub trait FlowReader: Send + Sync {
    /// A session for frames of `width` x `height`, or `None` when the helper cannot run.
    fn session(&self, width: u32, height: u32) -> Option<Box<dyn FlowSession>>;
}

/// One run of the flow reader.
pub trait FlowSession {
    /// Sends one pair's two RGBA frames; false when the reader stopped.
    fn pair(&mut self, first: &[u8], second: &[u8]) -> bool;
    /// The flow from each pair's first frame to its second, in the order sent (`None` for a pair
    /// it could not read); `None` in all when the run failed.
    fn finish(self: Box<Self>) -> Option<Vec<Option<FlowGrid>>>;
}

/// Whether a frame (RGBA bytes, `width` x `height`) is a plain background (`pixelStats` cells,
/// then `plainFrame`): at least 70% of its 16 x 9 patches spread under 0.02 on a 160 x 90 gray
/// copy. `bgra`: the bytes are blue first.
pub fn plain_frame(bytes: &[u8], width: usize, height: usize, bgra: bool) -> bool {
    const SHARP_W: usize = 160;
    const SHARP_H: usize = 90;
    const CELL_COLS: usize = 16;
    const CELL_ROWS: usize = 9;
    const PLAIN_SHARE: f64 = 0.7;
    if width == 0 || height == 0 || bytes.len() < width * height * 4 {
        return false;
    }
    let (ri, bi) = if bgra { (2, 0) } else { (0, 2) };
    let mut gray = vec![0f32; SHARP_W * SHARP_H];
    let mut count = vec![0u16; SHARP_W * SHARP_H];
    let step = (width.min(height) / 180).max(1);
    for y in (0..height).step_by(step) {
        let sy = (y * SHARP_H / height).min(SHARP_H - 1);
        for x in (0..width).step_by(step) {
            let at = (y * width + x) * 4;
            let (r, g, b) = (
                f64::from(bytes[at + ri]),
                f64::from(bytes[at + 1]),
                f64::from(bytes[at + bi]),
            );
            let luma = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
            let sc = sy * SHARP_W + (x * SHARP_W / width).min(SHARP_W - 1);
            // Float32 cells added and divided in double, as the original's Float32Array.
            gray[sc] = (f64::from(gray[sc]) + luma) as f32;
            count[sc] = count[sc].saturating_add(1);
        }
    }
    for (value, n) in gray.iter_mut().zip(&count) {
        *value = (f64::from(*value) / f64::from((*n).max(1))) as f32;
    }
    let (cell_w, cell_h) = (SHARP_W / CELL_COLS, SHARP_H / CELL_ROWS);
    let mut flat = 0usize;
    for row in 0..CELL_ROWS {
        for col in 0..CELL_COLS {
            let (mut sum, mut squares) = (0f64, 0f64);
            for y in row * cell_h..(row + 1) * cell_h {
                for x in col * cell_w..(col + 1) * cell_w {
                    let value = f64::from(gray[y * SHARP_W + x]);
                    sum += value;
                    squares += value * value;
                }
            }
            let n = (cell_w * cell_h) as f64;
            let average = sum / n;
            let spread = (squares / n - average * average).max(0.0).sqrt() as f32;
            if f64::from(spread) < 0.02 {
                flat += 1;
            }
        }
    }
    flat as f64 / (CELL_COLS * CELL_ROWS) as f64 >= PLAIN_SHARE
}

/// Per-shot camera trajectory summary integrated from per-frame optical flow transforms.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotTrajectorySummary {
    pub start_s: f64,
    pub end_s: f64,
    pub sample_count: usize,
    pub tx_start: f64,
    pub tx_mid: f64,
    pub tx_end: f64,
    pub ty_start: f64,
    pub ty_mid: f64,
    pub ty_end: f64,
    pub zoom_start: f64,
    pub zoom_mid: f64,
    pub zoom_end: f64,
    pub rot_deg: f64,
    pub vel_start: f64,
    pub vel_mid: f64,
    pub vel_end: f64,
    pub peak_camera_speed: f64,
    pub motion_energy: f64,
    pub jitter_ratio: f64,
    pub camera_kind: CameraMoveKind,
    pub easing: String,
}

impl ShotTrajectorySummary {
    /// Convert this per-shot trajectory summary into a serializable [`CameraCurveDna`].
    pub fn to_camera_curve_dna(&self) -> CameraCurveDna {
        CameraCurveDna {
            kind: self.camera_kind,
            tx_start: self.tx_start as f32,
            tx_mid: self.tx_mid as f32,
            tx_end: self.tx_end as f32,
            ty_start: self.ty_start as f32,
            ty_mid: self.ty_mid as f32,
            ty_end: self.ty_end as f32,
            zoom_start: self.zoom_start as f32,
            zoom_mid: self.zoom_mid as f32,
            zoom_end: self.zoom_end as f32,
            rot_deg: self.rot_deg as f32,
            easing: self.easing.clone(),
        }
    }
}

/// Integrate per-frame [`FlowTransform`]s inside `[start_s, end_s]` into a per-shot trajectory
/// summary, fitting camera move class (`static`, `push`, `pull`, `pan`, `whip`, `handheld`,
/// `speed-ramp`), start/mid/end velocities, and easing curve.
pub fn summarize_shot_trajectory(
    transforms: &[FlowTransform],
    start_s: f64,
    end_s: f64,
) -> ShotTrajectorySummary {
    let shot: Vec<&FlowTransform> = transforms
        .iter()
        .filter(|tr| {
            tr.kind != PairKind::Cut
                && tr.t > start_s + 1e-4
                && tr.t <= end_s + 1e-4
                && tr.dt.is_finite()
                && tr.dt > 0.0
        })
        .collect();
    if shot.is_empty() {
        return ShotTrajectorySummary {
            start_s,
            end_s,
            zoom_start: 1.0,
            zoom_mid: 1.0,
            zoom_end: 1.0,
            camera_kind: CameraMoveKind::Static,
            easing: "hold".to_string(),
            ..ShotTrajectorySummary::default()
        };
    }

    let n = shot.len();
    let mid_idx = (n - 1) / 2;
    let (mut tx, mut ty, mut zoom, mut rot_deg) = (0.0, 0.0, 1.0, 0.0);
    let (mut tx_mid, mut ty_mid, mut zoom_mid) = (0.0, 0.0, 1.0);
    let mut cam_speeds = Vec::with_capacity(n);
    let mut total_speeds = Vec::with_capacity(n);

    for (i, tr) in shot.iter().enumerate() {
        tx += tr.tx_per_s * tr.dt;
        ty += tr.ty_per_s * tr.dt;
        zoom *= (1.0 + tr.scale_per_s * tr.dt).clamp(0.75, 1.35);
        rot_deg += tr.rot_deg_per_s * tr.dt;
        if i == mid_idx {
            tx_mid = tx;
            ty_mid = ty;
            zoom_mid = zoom;
        }
        cam_speeds.push(tr.camera_speed);
        total_speeds.push(tr.speed);
    }

    let third = (n / 3).max(1);
    let vel_start = mean(&cam_speeds[..third.min(n)]);
    let mid_lo = (n / 3).min(n.saturating_sub(1));
    let mid_hi = ((2 * n) / 3).max(mid_lo + 1).min(n);
    let vel_mid = mean(&cam_speeds[mid_lo..mid_hi]);
    let end_lo = n.saturating_sub(third);
    let vel_end = mean(&cam_speeds[end_lo..]);

    let peak_camera_speed = cam_speeds.iter().copied().fold(0.0, f64::max);
    let mean_camera_speed = mean(&cam_speeds);
    let med_camera_speed = median(&cam_speeds).unwrap_or(0.0);
    let mean_speed = mean(&total_speeds);
    // Normalize motion energy onto [0, 1] (0.35 frame diagonals/s = high energy 1.0).
    let motion_energy = (mean_speed / 0.35).clamp(0.0, 1.0);

    // Direction reversals across adjacent moving pairs indicate handheld jitter.
    let mut reversals = 0usize;
    let mut moving_adj = 0usize;
    for pair in shot.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a.camera_speed < STILL_SPEED && b.camera_speed < STILL_SPEED {
            continue;
        }
        moving_adj += 1;
        let flip_x = a.tx_per_s * b.tx_per_s < -1e-5;
        let flip_y = a.ty_per_s * b.ty_per_s < -1e-5;
        if flip_x || flip_y {
            reversals += 1;
        }
    }
    let jitter_ratio = if moving_adj > 0 {
        reversals as f64 / moving_adj as f64
    } else {
        0.0
    };

    let pan_mag = tx.hypot(ty);
    let zoom_delta = zoom - 1.0;
    let max_third = vel_start.max(vel_mid).max(vel_end);
    let min_third = vel_start.min(vel_mid).min(vel_end);

    let camera_kind = if peak_camera_speed >= 0.45
        && (peak_camera_speed >= 1.8 * med_camera_speed.max(0.02)
            || mean_camera_speed >= 0.42
            || pan_mag >= 0.25)
    {
        CameraMoveKind::Whip
    } else if peak_camera_speed >= 0.20
        && max_third >= 0.14
        && min_third <= max_third * 0.35
        && (max_third / min_third.max(0.015)) >= 2.8
    {
        CameraMoveKind::SpeedRamp
    } else if mean_camera_speed < CAMERA_SPEED
        && pan_mag < 0.025
        && zoom_delta.abs() < 0.03
        && rot_deg.abs() < 1.5
    {
        CameraMoveKind::Static
    } else if jitter_ratio >= 0.35 && pan_mag < 0.08 && zoom_delta.abs() < 0.05 {
        CameraMoveKind::Handheld
    } else if zoom_delta.abs() >= 0.035 && zoom_delta.abs() >= pan_mag * 0.8 {
        if zoom_delta > 0.0 {
            CameraMoveKind::Push
        } else {
            CameraMoveKind::Pull
        }
    } else if pan_mag >= 0.03 || mean_camera_speed >= CAMERA_SPEED {
        CameraMoveKind::Pan
    } else {
        CameraMoveKind::Static
    };

    let easing = match camera_kind {
        CameraMoveKind::Static => "hold",
        CameraMoveKind::Whip => "whip",
        _ => {
            if vel_mid > vel_start * 1.35 && vel_mid > vel_end * 1.35 {
                "ease-in-out"
            } else if vel_end > vel_start * 1.35 {
                "ease-in"
            } else if vel_start > vel_end * 1.35 {
                "ease-out"
            } else {
                "linear"
            }
        }
    }
    .to_string();

    ShotTrajectorySummary {
        start_s,
        end_s,
        sample_count: n,
        tx_start: 0.0,
        tx_mid: round(tx_mid, 4),
        tx_end: round(tx, 4),
        ty_start: 0.0,
        ty_mid: round(ty_mid, 4),
        ty_end: round(ty, 4),
        zoom_start: 1.0,
        zoom_mid: round(zoom_mid, 4),
        zoom_end: round(zoom, 4),
        rot_deg: round(rot_deg, 2),
        vel_start: round(vel_start, 4),
        vel_mid: round(vel_mid, 4),
        vel_end: round(vel_end, 4),
        peak_camera_speed: round(peak_camera_speed, 4),
        motion_energy: round(motion_energy, 3),
        jitter_ratio: round(jitter_ratio, 3),
        camera_kind,
        easing,
    }
}

/// Summarize per-shot trajectories across all shots defined by `cuts` within `[0, duration_s]`.
pub fn summarize_shot_trajectories(
    transforms: &[FlowTransform],
    cuts: &[f64],
    duration_s: f64,
) -> Vec<ShotTrajectorySummary> {
    if duration_s <= 0.0 {
        return Vec::new();
    }
    let mut edges = Vec::with_capacity(cuts.len() + 2);
    edges.push(0.0);
    for &cut in cuts {
        if cut.is_finite()
            && cut > 0.01
            && cut < duration_s - 0.01
            && edges.last().is_none_or(|&prev| cut - prev > 0.01)
        {
            edges.push(cut);
        }
    }
    edges.push(duration_s);
    edges
        .windows(2)
        .map(|w| summarize_shot_trajectory(transforms, w[0], w[1]))
        .collect()
}

/// Inputs describing one cut boundary for optical transition classification.
#[derive(Debug, Clone, Default)]
pub struct CutTransitionInput<'a> {
    pub at_s: f64,
    pub before: &'a [FlowTransform],
    pub after: &'a [FlowTransform],
    /// Mean frame lumas `[0..1]` sampled around the cut (oldest to newest).
    pub boundary_lumas: &'a [f64],
    /// Baseline mean luma of the surrounding shots outside the cut window.
    pub surround_luma: Option<f64>,
    /// Optional Vision feature-print cosine similarity `[0..1]` across the cut.
    pub feature_similarity: Option<f64>,
    /// Optional monotonic cross-frame dissolve score `[0..1]`.
    pub dissolve_score: Option<f64>,
}

/// Classify a cut boundary into [`TransitionDna`] (`hard-cut`, `cut-in-motion`, `dip-black`,
/// `flash`, `dissolve`, `whip-pan`, `zoom-through`, `mask-wipe`, `match-cut`).
pub fn classify_cut_transition(input: &CutTransitionInput<'_>) -> TransitionDna {
    let valid_before: Vec<&FlowTransform> = input
        .before
        .iter()
        .filter(|tr| tr.kind != PairKind::Cut)
        .collect();
    let valid_after: Vec<&FlowTransform> = input
        .after
        .iter()
        .filter(|tr| tr.kind != PairKind::Cut)
        .collect();

    let avg_pan = |list: &[&FlowTransform]| -> (f64, f64, f64, f64, f64) {
        if list.is_empty() {
            return (0.0, 0.0, 0.0, 0.0, 0.0);
        }
        let n = list.len() as f64;
        let tx = list.iter().map(|t| t.tx_per_s).sum::<f64>() / n;
        let ty = list.iter().map(|t| t.ty_per_s).sum::<f64>() / n;
        let sc = list.iter().map(|t| t.scale_per_s).sum::<f64>() / n;
        let cam = list.iter().map(|t| t.camera_speed).fold(0.0, f64::max);
        let spd = list.iter().map(|t| t.speed).sum::<f64>() / n;
        (tx, ty, sc, cam, spd)
    };

    let (b_tx, b_ty, b_sc, b_cam, b_spd) = avg_pan(&valid_before);
    let (a_tx, a_ty, a_sc, a_cam, a_spd) = avg_pan(&valid_after);

    let b_pan_mag = b_tx.hypot(b_ty);
    let a_pan_mag = a_tx.hypot(a_ty);
    let pan_dot = if b_pan_mag > 1e-4 && a_pan_mag > 1e-4 {
        (b_tx * a_tx + b_ty * a_ty) / (b_pan_mag * a_pan_mag)
    } else {
        0.0
    };

    let min_luma = input
        .boundary_lumas
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(f64::INFINITY, f64::min);
    let max_luma = input
        .boundary_lumas
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(f64::NEG_INFINITY, f64::max);
    let surround = input.surround_luma.unwrap_or_else(|| {
        if input.boundary_lumas.len() >= 2 {
            (input.boundary_lumas[0] + input.boundary_lumas[input.boundary_lumas.len() - 1]) * 0.5
        } else {
            0.45
        }
    });

    // Motion & structural continuity score in [0, 1].
    let motion_align = if b_pan_mag > 0.04 && a_pan_mag > 0.04 {
        ((pan_dot + 1.0) * 0.5).clamp(0.0, 1.0)
    } else if b_sc.abs() > 0.06 && a_sc.abs() > 0.06 && b_sc.signum() == a_sc.signum() {
        0.85
    } else {
        0.35
    };
    let continuity_score = match input.feature_similarity {
        Some(sim) if sim.is_finite() => 0.65 * sim.clamp(0.0, 1.0) + 0.35 * motion_align,
        _ => motion_align,
    };

    // Direction unit vector from the stronger pan side.
    let (raw_dx, raw_dy) = if b_pan_mag >= a_pan_mag {
        (b_tx, b_ty)
    } else {
        (a_tx, a_ty)
    };
    let dir_mag = raw_dx.hypot(raw_dy);
    let (dir_x, dir_y) = if dir_mag > 1e-4 {
        (raw_dx / dir_mag, raw_dy / dir_mag)
    } else {
        (0.0, 0.0)
    };

    let peak_inside = valid_before
        .iter()
        .chain(valid_after.iter())
        .map(|t| t.inside_speed)
        .fold(0.0, f64::max);
    let peak_asym = valid_before
        .iter()
        .chain(valid_after.iter())
        .map(|t| t.directional_asymmetry)
        .fold(0.0, f64::max);
    let all_speeds: Vec<f64> = valid_before
        .iter()
        .chain(valid_after.iter())
        .map(|t| t.speed)
        .collect();
    let near_med_speed = median(&all_speeds).unwrap_or((b_spd + a_spd) * 0.5);

    let (kind, dur_s, luma_peak) = if min_luma.is_finite()
        && min_luma <= 0.07
        && surround - min_luma >= 0.12
    {
        let dark_frames = input
            .boundary_lumas
            .iter()
            .filter(|&&l| l <= 0.10)
            .count()
            .max(2);
        (
            TransitionKind::DipBlack,
            (dark_frames as f64 / 12.0).clamp(0.15, 0.8),
            min_luma,
        )
    } else if max_luma.is_finite() && max_luma >= 0.88 && max_luma - surround >= 0.18 {
        let bright_frames = input
            .boundary_lumas
            .iter()
            .filter(|&&l| l >= 0.82)
            .count()
            .max(2);
        (
            TransitionKind::Flash,
            (bright_frames as f64 / 12.0).clamp(0.12, 0.5),
            max_luma,
        )
    } else if (b_cam >= 0.40 || a_cam >= 0.40)
        && (b_pan_mag >= 0.35 || a_pan_mag >= 0.35)
        && (b_pan_mag < 0.20 || a_pan_mag < 0.20 || pan_dot >= 0.3)
    {
        (TransitionKind::WhipPan, 0.22, surround)
    } else if (b_sc.abs() >= 0.35 || a_sc.abs() >= 0.35)
        && (b_sc.abs() < 0.15 || a_sc.abs() < 0.15 || b_sc.signum() == a_sc.signum())
    {
        (TransitionKind::ZoomThrough, 0.25, surround)
    } else if input.dissolve_score.is_some_and(|s| s >= 0.65) && b_cam.max(a_cam) < 0.12 {
        (TransitionKind::Dissolve, 0.45, surround)
    } else if peak_inside >= 0.16 && peak_asym >= 0.50 && b_cam.max(a_cam) < 0.12 {
        (TransitionKind::MaskWipe, 0.30, surround)
    } else if input.feature_similarity.is_some_and(|s| s >= 0.72)
        || (continuity_score >= 0.78 && b_pan_mag >= 0.08 && a_pan_mag >= 0.08 && pan_dot >= 0.8)
    {
        (TransitionKind::MatchCut, 0.0, surround)
    } else if near_med_speed >= MOVING_CUT {
        (TransitionKind::CutInMotion, 0.0, surround)
    } else {
        (TransitionKind::HardCut, 0.0, surround)
    };

    TransitionDna {
        at_s: round(input.at_s, 3) as f32,
        kind,
        dur_s: round(dur_s, 3) as f32,
        dir_x: round(dir_x, 3) as f32,
        dir_y: round(dir_y, 3) as f32,
        luma_peak: round(luma_peak.clamp(0.0, 1.0), 3) as f32,
        continuity_score: round(continuity_score.clamp(0.0, 1.0), 3) as f32,
    }
}

/// Classify all cut boundaries using per-frame optical flow transforms, optional 12 fps frame
/// lumas, and optional per-cut feature-print similarities.
pub fn classify_cut_transitions(
    transforms: &[FlowTransform],
    cuts: &[f64],
    frame_lumas: &[f64],
    fps: f64,
    cut_feature_sims: &[Option<f64>],
) -> Vec<TransitionDna> {
    let fps = fps.max(1.0);
    let window_s = 4.0 / fps;
    let mut out = Vec::with_capacity(cuts.len());
    for (idx, &cut) in cuts.iter().enumerate() {
        let before: Vec<FlowTransform> = transforms
            .iter()
            .copied()
            .filter(|tr| tr.t < cut - 1e-4 && tr.t >= cut - window_s)
            .collect();
        let after: Vec<FlowTransform> = transforms
            .iter()
            .copied()
            .filter(|tr| tr.t > cut + 1e-4 && tr.t <= cut + window_s)
            .collect();

        let (boundary_lumas, surround_luma, dissolve_score) = if !frame_lumas.is_empty() {
            let center = (cut * fps).round() as isize;
            let lo = (center - 3).max(0) as usize;
            let hi = ((center + 4) as usize).min(frame_lumas.len());
            let slice = if lo < hi { &frame_lumas[lo..hi] } else { &[] };
            let sur_lo = (center - 10).max(0) as usize;
            let sur_hi = ((center + 11) as usize).min(frame_lumas.len());
            let mut sur_vals = Vec::new();
            for (fi, &l) in frame_lumas.iter().enumerate().take(sur_hi).skip(sur_lo) {
                if fi < lo || fi >= hi {
                    sur_vals.push(l);
                }
            }
            let surround = median(&sur_vals);
            // Monotonic multi-frame luma ramp across >= 4 frames signals a dissolve.
            let dissolve = if slice.len() >= 4 {
                let first = slice[0];
                let last = slice[slice.len() - 1];
                let span = (last - first).abs();
                if span >= 0.14 {
                    let steps = slice.len() - 1;
                    let dir = (last - first).signum();
                    let aligned = slice
                        .windows(2)
                        .filter(|w| (w[1] - w[0]) * dir >= -0.015)
                        .count();
                    let max_jump = slice
                        .windows(2)
                        .map(|w| (w[1] - w[0]).abs())
                        .fold(0.0, f64::max);
                    if aligned == steps && max_jump <= span * 0.55 {
                        Some(0.75)
                    } else {
                        Some(0.0)
                    }
                } else {
                    Some(0.0)
                }
            } else {
                None
            };
            (slice, surround, dissolve)
        } else {
            (&[][..], None, None)
        };

        let feature_similarity = cut_feature_sims.get(idx).copied().flatten();
        out.push(classify_cut_transition(&CutTransitionInput {
            at_s: cut,
            before: &before,
            after: &after,
            boundary_lumas,
            surround_luma,
            feature_similarity,
            dissolve_score,
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pan_grid(u: f64, v: f64) -> FlowGrid {
        FlowGrid {
            cols: 16,
            rows: 9,
            u: vec![u; 144],
            v: vec![v; 144],
        }
    }

    fn zoom_grid(scale_per_frame: f64, width: f64, height: f64) -> FlowGrid {
        let mut u = Vec::with_capacity(144);
        let mut v = Vec::with_capacity(144);
        for row in 0..9 {
            for col in 0..16 {
                let x = ((col as f64 + 0.5) / 16.0 - 0.5) * width;
                let y = ((row as f64 + 0.5) / 9.0 - 0.5) * height;
                u.push(scale_per_frame * x);
                v.push(scale_per_frame * y);
            }
        }
        FlowGrid {
            cols: 16,
            rows: 9,
            u,
            v,
        }
    }

    #[test]
    fn per_shot_camera_curve_distinguishes_static_push_pull_pan_whip_handheld_speed_ramp() {
        let size = (640.0, 360.0);
        let dt = 1.0 / 12.0;

        // 1. Static shot (0..1.5s)
        let static_tr: Vec<FlowTransform> = (1..=18)
            .map(|i| pair_transform(&pan_grid(0.0, 0.0), size, i as f64 * dt, dt))
            .collect();
        let s_static = summarize_shot_trajectory(&static_tr, 0.0, 1.5);
        assert_eq!(s_static.camera_kind, CameraMoveKind::Static);
        assert_eq!(s_static.easing, "hold");

        // 2. Push-in zoom shot (0..1.5s)
        let push_tr: Vec<FlowTransform> = (1..=18)
            .map(|i| pair_transform(&zoom_grid(0.012, size.0, size.1), size, i as f64 * dt, dt))
            .collect();
        let s_push = summarize_shot_trajectory(&push_tr, 0.0, 1.5);
        assert_eq!(s_push.camera_kind, CameraMoveKind::Push);
        assert!(s_push.zoom_end > 1.15, "zoom_end={}", s_push.zoom_end);

        // 3. Pull-out zoom shot (0..1.5s)
        let pull_tr: Vec<FlowTransform> = (1..=18)
            .map(|i| pair_transform(&zoom_grid(-0.012, size.0, size.1), size, i as f64 * dt, dt))
            .collect();
        let s_pull = summarize_shot_trajectory(&pull_tr, 0.0, 1.5);
        assert_eq!(s_pull.camera_kind, CameraMoveKind::Pull);
        assert!(s_pull.zoom_end < 0.85, "zoom_end={}", s_pull.zoom_end);

        // 4. Steady pan (0..1.5s)
        let pan_tr: Vec<FlowTransform> = (1..=18)
            .map(|i| pair_transform(&pan_grid(5.0, 0.0), size, i as f64 * dt, dt))
            .collect();
        let s_pan = summarize_shot_trajectory(&pan_tr, 0.0, 1.5);
        assert_eq!(s_pan.camera_kind, CameraMoveKind::Pan);
        assert!(s_pan.tx_end > 0.1, "tx_end={}", s_pan.tx_end);

        // 5. Whip pan (fast horizontal burst >= 45% diag/s)
        let whip_tr: Vec<FlowTransform> = (1..=12)
            .map(|i| {
                let u = if (8..=12).contains(&i) { 42.0 } else { 1.0 };
                pair_transform(&pan_grid(u, 0.0), size, i as f64 * dt, dt)
            })
            .collect();
        let s_whip = summarize_shot_trajectory(&whip_tr, 0.0, 1.0);
        assert_eq!(s_whip.camera_kind, CameraMoveKind::Whip);
        assert_eq!(s_whip.easing, "whip");

        // 6. Handheld jitter (small alternating pan oscillations)
        let hh_tr: Vec<FlowTransform> = (1..=18)
            .map(|i| {
                let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
                pair_transform(&pan_grid(2.5 * sign, 1.5 * sign), size, i as f64 * dt, dt)
            })
            .collect();
        let s_hh = summarize_shot_trajectory(&hh_tr, 0.0, 1.5);
        assert_eq!(s_hh.camera_kind, CameraMoveKind::Handheld);
        assert!(s_hh.jitter_ratio >= 0.5);

        // 7. Speed ramp (slow start -> fast burst middle -> slow settle)
        let ramp_tr: Vec<FlowTransform> = (1..=18)
            .map(|i| {
                let u = if (7..=12).contains(&i) { 18.0 } else { 1.5 };
                pair_transform(&pan_grid(u, 0.0), size, i as f64 * dt, dt)
            })
            .collect();
        let s_ramp = summarize_shot_trajectory(&ramp_tr, 0.0, 1.5);
        assert_eq!(s_ramp.camera_kind, CameraMoveKind::SpeedRamp);
        assert_eq!(s_ramp.easing, "ease-in-out");
    }

    #[test]
    fn cut_transition_classifier_distinguishes_whip_flash_dip_black_zoom_and_hard_cut() {
        let size = (640.0, 360.0);
        let dt = 1.0 / 12.0;

        // Whip-pan cut: fast aligned pan on both sides of cut at 2.0s.
        let whip_before: Vec<FlowTransform> = (1..=3)
            .map(|i| pair_transform(&pan_grid(38.0, 0.0), size, 2.0 - i as f64 * dt, dt))
            .collect();
        let whip_after: Vec<FlowTransform> = (1..=3)
            .map(|i| pair_transform(&pan_grid(36.0, 0.0), size, 2.0 + i as f64 * dt, dt))
            .collect();
        let t_whip = classify_cut_transition(&CutTransitionInput {
            at_s: 2.0,
            before: &whip_before,
            after: &whip_after,
            boundary_lumas: &[0.45, 0.44, 0.46, 0.45],
            surround_luma: Some(0.45),
            feature_similarity: None,
            dissolve_score: None,
        });
        assert_eq!(t_whip.kind, TransitionKind::WhipPan);
        assert!(t_whip.dir_x > 0.9);

        // Dip-to-black cut.
        let still_before = vec![pair_transform(&pan_grid(0.0, 0.0), size, 1.9, dt)];
        let still_after = vec![pair_transform(&pan_grid(0.0, 0.0), size, 2.1, dt)];
        let t_dip = classify_cut_transition(&CutTransitionInput {
            at_s: 2.0,
            before: &still_before,
            after: &still_after,
            boundary_lumas: &[0.45, 0.12, 0.02, 0.03, 0.18, 0.42],
            surround_luma: Some(0.44),
            feature_similarity: None,
            dissolve_score: None,
        });
        assert_eq!(t_dip.kind, TransitionKind::DipBlack);
        assert!(t_dip.luma_peak <= 0.05);

        // Flash cut.
        let t_flash = classify_cut_transition(&CutTransitionInput {
            at_s: 2.0,
            before: &still_before,
            after: &still_after,
            boundary_lumas: &[0.38, 0.70, 0.96, 0.89, 0.40],
            surround_luma: Some(0.39),
            feature_similarity: None,
            dissolve_score: None,
        });
        assert_eq!(t_flash.kind, TransitionKind::Flash);
        assert!(t_flash.luma_peak >= 0.90);

        // Zoom-through cut.
        let zoom_b = vec![pair_transform(
            &zoom_grid(0.045, size.0, size.1),
            size,
            1.9,
            dt,
        )];
        let zoom_a = vec![pair_transform(
            &zoom_grid(0.042, size.0, size.1),
            size,
            2.1,
            dt,
        )];
        let t_zoom = classify_cut_transition(&CutTransitionInput {
            at_s: 2.0,
            before: &zoom_b,
            after: &zoom_a,
            boundary_lumas: &[0.45, 0.45, 0.45],
            surround_luma: Some(0.45),
            feature_similarity: None,
            dissolve_score: None,
        });
        assert_eq!(t_zoom.kind, TransitionKind::ZoomThrough);

        // Hard cut on steady frames.
        let t_hard = classify_cut_transition(&CutTransitionInput {
            at_s: 2.0,
            before: &still_before,
            after: &still_after,
            boundary_lumas: &[0.45, 0.46, 0.42],
            surround_luma: Some(0.44),
            feature_similarity: Some(0.25),
            dissolve_score: None,
        });
        assert_eq!(t_hard.kind, TransitionKind::HardCut);
    }
}
