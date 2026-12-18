//! How a picture moves, from the measure helper's optical flow (Apple Vision), as the original's
//! fingerprint.mjs reads it: each frame pair's whole-frame move (pan, zoom, rotation) fitted to a
//! 16 x 9 grid of arrows, then the share of still pairs, the longest still stretch, the share with
//! the camera moving and how many cuts land in motion. Plain math on numbers: a saved reference's
//! measure (kino-agent ref_text.rs) and reference_drift's render measure both use it, so the two
//! sides are measured the same way.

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairKind {
    Cut,
    Still,
    Inside,
    Camera,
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

/// One frame pair's motion (`pairMotion`) at `t`, `dt` seconds after its first frame, measured at
/// `width` x `height`: its speed and whether it is still, moves inside or moves the camera.
pub fn pair_motion(grid: &FlowGrid, (width, height): (f64, f64), t: f64, dt: f64) -> FlowPair {
    let ([tx, ty, s, r], residual, magnitude) = fit_global_motion(grid, width, height);
    let diagonal = width.hypot(height);
    let per_second = |pixels: f64| pixels / diagonal / dt;
    // A corner is half a diagonal from the center: zoom and rotation move it that far times s or r.
    let camera = per_second(tx.hypot(ty)) + (s / dt).abs() * 0.5 + (r / dt).abs() * 0.5;
    let speed = per_second(magnitude);
    let inside = per_second(residual);
    let kind = if speed < STILL_SPEED {
        PairKind::Still
    } else if camera >= CAMERA_SPEED && camera >= inside {
        PairKind::Camera
    } else {
        PairKind::Inside
    };
    FlowPair {
        t,
        dt: Some(dt),
        speed,
        kind,
    }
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
