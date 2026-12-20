//! Procedural vector drawing ops: `doodle`, `pen`, `hatch`, `line_art`, `trace_image`, and `splatter`.
//!
//! Variable-width pen stroke outlines are adapted from `perfect-freehand` 1.2 by Steve Ruiz
//! (<https://github.com/steveruizok/perfect-freehand>), MIT License, Copyright (c) 2021 Stephen
//! Ruiz Ltd (`assets/licenses/perfect-freehand-LICENSE-MIT.txt`).
//!
//! Hatch, crosshatch, and scribble scanline fills follow `rough.js` 4.6 by Preet Shihn
//! (<https://github.com/rough-stuff/rough>), MIT License, Copyright (c) 2019 Preet Shihn
//! (`assets/licenses/rough-js-LICENSE-MIT.txt`).

use std::collections::BTreeMap;
use std::f64::consts::PI;

use kino_geom::prng::Mulberry32;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::formats::RectBox;
use crate::looks::{round_n, seeded_rng};

/// Simple 2D point used by procedural drawing generators.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DrawPoint {
    pub x: f64,
    pub y: f64,
}

impl DrawPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

fn fmt_num(v: f64) -> String {
    let r = round_n(v, 2);
    if (r - r.round()).abs() < 1e-6 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r:.2}")
    }
}

fn polyline_to_svg(pts: &[DrawPoint], closed: bool) -> String {
    if pts.is_empty() {
        return String::new();
    }
    let mut out = format!("M{} {}", fmt_num(pts[0].x), fmt_num(pts[0].y));
    for p in &pts[1..] {
        out.push_str(&format!(" L{} {}", fmt_num(p.x), fmt_num(p.y)));
    }
    if closed {
        out.push('Z');
    }
    out
}

fn smooth_to_svg(pts: &[DrawPoint], closed: bool) -> String {
    if pts.len() < 3 {
        return polyline_to_svg(pts, closed);
    }
    let mut out = format!("M{} {}", fmt_num(pts[0].x), fmt_num(pts[0].y));
    for i in 1..pts.len() - 1 {
        let mx = (pts[i].x + pts[i + 1].x) * 0.5;
        let my = (pts[i].y + pts[i + 1].y) * 0.5;
        out.push_str(&format!(
            " Q{} {} {} {}",
            fmt_num(pts[i].x),
            fmt_num(pts[i].y),
            fmt_num(mx),
            fmt_num(my)
        ));
    }
    if let Some(last) = pts.last() {
        out.push_str(&format!(" L{} {}", fmt_num(last.x), fmt_num(last.y)));
    }
    if closed {
        out.push('Z');
    }
    out
}

fn jitter_point(p: DrawPoint, amount: f64, rng: &mut Mulberry32) -> DrawPoint {
    DrawPoint::new(
        p.x + (rng.next_f64() - 0.5) * 2.0 * amount,
        p.y + (rng.next_f64() - 0.5) * 2.0 * amount,
    )
}

fn subdivide_wobble(
    a: DrawPoint,
    b: DrawPoint,
    step: f64,
    wobble: f64,
    rng: &mut Mulberry32,
) -> Vec<DrawPoint> {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let dist = dx.hypot(dy);
    let segs = ((dist / step.max(8.0)).ceil() as usize).clamp(2, 64);
    let mut pts = Vec::with_capacity(segs + 1);
    for i in 0..=segs {
        let t = (i as f64) / (segs as f64);
        let base = DrawPoint::new(a.x + dx * t, a.y + dy * t);
        let amp = if i == 0 || i == segs {
            wobble * 0.25
        } else {
            wobble
        };
        pts.push(jitter_point(base, amp, rng));
    }
    pts
}

// ---------------------------------------------------------------------------
// 1. Doodle (`engine/doodle.js`)
// ---------------------------------------------------------------------------

/// Supported procedural doodle shapes.
pub const DOODLE_KINDS: [&str; 12] = [
    "line",
    "underline",
    "circle",
    "box",
    "arrow",
    "arc",
    "bracket",
    "check",
    "cross",
    "star",
    "squiggle",
    "blob",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoodleOptions {
    pub kind: String,
    pub width: f64,
    pub height: f64,
    pub seed: u32,
    pub roughness: f64,
    pub passes: u32,
}

impl Default for DoodleOptions {
    fn default() -> Self {
        Self {
            kind: "underline".to_string(),
            width: 240.0,
            height: 60.0,
            seed: 1,
            roughness: 1.0,
            passes: 1,
        }
    }
}

/// Generate a hand-drawn SVG path string for a named doodle shape inside `(0..width, 0..height)`.
pub fn doodle_path(opts: &DoodleOptions) -> String {
    let w = opts.width.max(8.0);
    let h = opts.height.max(8.0);
    let wobble = (opts.roughness.clamp(0.1, 4.0) * w.min(h) * 0.035).clamp(0.6, 12.0);
    let passes = opts.passes.clamp(1, 3);
    let mut rng = seeded_rng(opts.seed);
    let mut parts = Vec::new();

    for pass in 0..passes {
        let off = (pass as f64) * wobble * 0.35;
        let seg = match opts.kind.to_ascii_lowercase().as_str() {
            "line" | "underline" => {
                let y = h * 0.55 + off;
                let pts = subdivide_wobble(
                    DrawPoint::new(0.0, y),
                    DrawPoint::new(w, y),
                    24.0,
                    wobble,
                    &mut rng,
                );
                smooth_to_svg(&pts, false)
            }
            "circle" => {
                let cx = w * 0.5;
                let cy = h * 0.5;
                let rx = w * 0.46;
                let ry = h * 0.46;
                let n = 28usize;
                let mut pts = Vec::with_capacity(n + 2);
                let start_ang = rng.next_f64() * 0.4;
                for i in 0..=n + 1 {
                    let t = (i as f64) / (n as f64);
                    let ang = start_ang + t * PI * 2.04;
                    let rj = 1.0 + (rng.next_f64() - 0.5) * 0.08 * opts.roughness;
                    pts.push(DrawPoint::new(
                        cx + ang.cos() * rx * rj,
                        cy + ang.sin() * ry * rj,
                    ));
                }
                smooth_to_svg(&pts, false)
            }
            "box" => {
                let pad = wobble * 0.5;
                let corners = [
                    DrawPoint::new(pad, pad),
                    DrawPoint::new(w - pad, pad),
                    DrawPoint::new(w - pad, h - pad),
                    DrawPoint::new(pad, h - pad),
                    DrawPoint::new(pad, pad),
                ];
                let mut all = Vec::new();
                for pair in corners.windows(2) {
                    let mut seg_pts = subdivide_wobble(pair[0], pair[1], 28.0, wobble, &mut rng);
                    if !all.is_empty() {
                        seg_pts.remove(0);
                    }
                    all.extend(seg_pts);
                }
                smooth_to_svg(&all, false)
            }
            "arrow" => {
                let y = h * 0.5 + off;
                let shaft = subdivide_wobble(
                    DrawPoint::new(0.0, y),
                    DrawPoint::new(w * 0.94, y),
                    22.0,
                    wobble,
                    &mut rng,
                );
                let head_len = (w * 0.18).min(h * 0.45).max(10.0);
                let tip = DrawPoint::new(w * 0.96, y);
                let up = DrawPoint::new(w * 0.96 - head_len, y - head_len * 0.65);
                let dn = DrawPoint::new(w * 0.96 - head_len, y + head_len * 0.65);
                let h1 = subdivide_wobble(up, tip, 14.0, wobble * 0.6, &mut rng);
                let h2 = subdivide_wobble(tip, dn, 14.0, wobble * 0.6, &mut rng);
                format!(
                    "{} {} {}",
                    smooth_to_svg(&shaft, false),
                    smooth_to_svg(&h1, false),
                    smooth_to_svg(&h2, false)
                )
            }
            "arc" => {
                let n = 16usize;
                let mut pts = Vec::with_capacity(n + 1);
                for i in 0..=n {
                    let t = (i as f64) / (n as f64);
                    let x = t * w;
                    let y = h * 0.8 - (t * PI).sin() * h * 0.65;
                    pts.push(jitter_point(
                        DrawPoint::new(x, y + off),
                        wobble * 0.6,
                        &mut rng,
                    ));
                }
                smooth_to_svg(&pts, false)
            }
            "bracket" => {
                let pts = vec![
                    jitter_point(DrawPoint::new(w * 0.85, 2.0), wobble * 0.5, &mut rng),
                    jitter_point(DrawPoint::new(w * 0.25, 2.0), wobble * 0.5, &mut rng),
                    jitter_point(DrawPoint::new(w * 0.25, h - 2.0), wobble * 0.5, &mut rng),
                    jitter_point(DrawPoint::new(w * 0.85, h - 2.0), wobble * 0.5, &mut rng),
                ];
                smooth_to_svg(&pts, false)
            }
            "check" => {
                let a = DrawPoint::new(w * 0.08, h * 0.54);
                let b = DrawPoint::new(w * 0.38, h * 0.84);
                let c = DrawPoint::new(w * 0.92, h * 0.16);
                let mut p1 = subdivide_wobble(a, b, 18.0, wobble * 0.6, &mut rng);
                let mut p2 = subdivide_wobble(b, c, 18.0, wobble * 0.6, &mut rng);
                p2.remove(0);
                p1.extend(p2);
                smooth_to_svg(&p1, false)
            }
            "cross" => {
                let p1 = subdivide_wobble(
                    DrawPoint::new(w * 0.12, h * 0.12),
                    DrawPoint::new(w * 0.88, h * 0.88),
                    20.0,
                    wobble * 0.6,
                    &mut rng,
                );
                let p2 = subdivide_wobble(
                    DrawPoint::new(w * 0.88, h * 0.12),
                    DrawPoint::new(w * 0.12, h * 0.88),
                    20.0,
                    wobble * 0.6,
                    &mut rng,
                );
                format!(
                    "{} {}",
                    smooth_to_svg(&p1, false),
                    smooth_to_svg(&p2, false)
                )
            }
            "star" => {
                let cx = w * 0.5;
                let cy = h * 0.5;
                let ro = w.min(h) * 0.46;
                let ri = ro * 0.42;
                let mut pts = Vec::with_capacity(11);
                for i in 0..=10 {
                    let ang = -PI * 0.5 + (i as f64) * PI / 5.0;
                    let r = if i % 2 == 0 { ro } else { ri };
                    pts.push(jitter_point(
                        DrawPoint::new(cx + ang.cos() * r, cy + ang.sin() * r),
                        wobble * 0.5,
                        &mut rng,
                    ));
                }
                smooth_to_svg(&pts, true)
            }
            "squiggle" => {
                let waves = 5usize;
                let steps = waves * 6;
                let mut pts = Vec::with_capacity(steps + 1);
                for i in 0..=steps {
                    let t = (i as f64) / (steps as f64);
                    let x = t * w;
                    let y = h * 0.5 + (t * waves as f64 * PI * 2.0).sin() * h * 0.34 + off;
                    pts.push(jitter_point(DrawPoint::new(x, y), wobble * 0.5, &mut rng));
                }
                smooth_to_svg(&pts, false)
            }
            _ => {
                // "blob" or fallback organic loop
                let cx = w * 0.5;
                let cy = h * 0.5;
                let rx = w * 0.42;
                let ry = h * 0.42;
                let n = 14usize;
                let mut pts = Vec::with_capacity(n);
                for i in 0..n {
                    let ang = (i as f64) / (n as f64) * PI * 2.0;
                    let wave = 0.82 + 0.28 * rng.next_f64();
                    pts.push(DrawPoint::new(
                        cx + ang.cos() * rx * wave,
                        cy + ang.sin() * ry * wave,
                    ));
                }
                smooth_to_svg(&pts, true)
            }
        };
        parts.push(seg);
    }
    parts.join(" ")
}

/// Bounding box for a doodle placed around a target rectangle with margin.
pub fn doodle_box(target: RectBox, pad: f64) -> RectBox {
    RectBox::new(
        (target.x - pad).round(),
        (target.y - pad).round(),
        (target.width + pad * 2.0).max(8.0).round(),
        (target.height + pad * 2.0).max(8.0).round(),
    )
}

/// Expand a shorthand `doodle` property on a path layer map into concrete `pathData` and `stroke`.
pub fn with_doodle(props: &Map<String, Value>) -> Map<String, Value> {
    let mut out = props.clone();
    let Some(doodle_val) = out.remove("doodle") else {
        return out;
    };
    let kind = doodle_val
        .as_str()
        .or_else(|| doodle_val.get("kind").and_then(Value::as_str))
        .unwrap_or("underline")
        .to_string();
    let width = props.get("width").and_then(Value::as_f64).unwrap_or(240.0);
    let height = props.get("height").and_then(Value::as_f64).unwrap_or(60.0);
    let seed = doodle_val
        .get("seed")
        .and_then(Value::as_u64)
        .map(|s| s as u32)
        .unwrap_or(1);
    let roughness = doodle_val
        .get("roughness")
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    let passes = doodle_val
        .get("passes")
        .and_then(Value::as_u64)
        .map(|p| p as u32)
        .unwrap_or(1);

    let d = doodle_path(&DoodleOptions {
        kind,
        width,
        height,
        seed,
        roughness,
        passes,
    });
    out.insert("path".into(), Value::String(d));
    out.entry("fill".to_string())
        .or_insert_with(|| Value::String("#000000".to_string()));
    out.entry("fillEnabled".to_string())
        .or_insert_with(|| Value::Bool(false));
    out.entry("stroke".to_string())
        .or_insert_with(|| Value::String("#F5F7FA".to_string()));
    out.entry("strokeWidth".to_string())
        .or_insert_with(|| json!(4.0));
    out
}

// ---------------------------------------------------------------------------
// 2. Pen (`engine/pen.js`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PenSample {
    pub x: f64,
    pub y: f64,
    pub pressure: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PenOptions {
    pub size: f64,
    pub thinning: f64,
    pub smoothing: f64,
    pub taper_start: f64,
    pub taper_end: f64,
}

impl Default for PenOptions {
    fn default() -> Self {
        Self {
            size: 12.0,
            thinning: 0.5,
            smoothing: 0.45,
            taper_start: 0.15,
            taper_end: 0.2,
        }
    }
}

/// Resample and smooth raw stroke samples with velocity-sensitive pressure.
pub fn stroke_points(samples: &[PenSample], opts: &PenOptions) -> Vec<PenSample> {
    if samples.len() <= 2 {
        return samples.to_vec();
    }
    let smooth = opts.smoothing.clamp(0.0, 0.9);
    let mut out = Vec::with_capacity(samples.len());
    out.push(samples[0]);
    for &cur in samples.iter().skip(1) {
        let prev = *out.last().unwrap();
        let x = prev.x + (cur.x - prev.x) * (1.0 - smooth * 0.6);
        let y = prev.y + (cur.y - prev.y) * (1.0 - smooth * 0.6);
        let dist = (x - prev.x).hypot(y - prev.y);
        let speed_factor =
            (1.0 - (dist / 80.0).min(0.75) * opts.thinning.clamp(0.0, 1.0)).clamp(0.2, 1.0);
        let pressure = (cur.pressure.clamp(0.05, 1.0) * 0.7 + speed_factor * 0.3).clamp(0.1, 1.0);
        out.push(PenSample { x, y, pressure });
    }
    out
}

/// Compute left+right closed ribbon polygon outline around pen stroke samples.
pub fn stroke_outline(samples: &[PenSample], opts: &PenOptions) -> Vec<DrawPoint> {
    if samples.len() < 2 {
        return Vec::new();
    }
    let n = samples.len();
    let mut left = Vec::with_capacity(n);
    let mut right = Vec::with_capacity(n);
    let base_r = (opts.size * 0.5).max(0.5);

    for i in 0..n {
        let prev = samples[i.saturating_sub(1)];
        let next = samples[(i + 1).min(n - 1)];
        let dx = next.x - prev.x;
        let dy = next.y - prev.y;
        let len = dx.hypot(dy).max(1e-6);
        let nx = -dy / len;
        let ny = dx / len;

        let t = (i as f64) / ((n - 1) as f64);
        let mut taper = 1.0;
        if opts.taper_start > 0.0 && t < opts.taper_start {
            taper *= (t / opts.taper_start).clamp(0.1, 1.0);
        }
        if opts.taper_end > 0.0 && (1.0 - t) < opts.taper_end {
            taper *= ((1.0 - t) / opts.taper_end).clamp(0.1, 1.0);
        }
        let r = base_r * samples[i].pressure * taper;
        left.push(DrawPoint::new(samples[i].x + nx * r, samples[i].y + ny * r));
        right.push(DrawPoint::new(samples[i].x - nx * r, samples[i].y - ny * r));
    }

    let mut outline = left;
    right.reverse();
    outline.extend(right);
    outline
}

/// Compute smoothed calligraphic outline points from raw `(x, y, pressure)` samples.
pub fn pen_outline(samples: &[PenSample], opts: &PenOptions) -> Vec<DrawPoint> {
    let pts = stroke_points(samples, opts);
    stroke_outline(&pts, opts)
}

/// Serialize a calligraphic pen stroke to a closed SVG path string.
pub fn pen_path(samples: &[PenSample], opts: &PenOptions) -> String {
    let outline = pen_outline(samples, opts);
    smooth_to_svg(&outline, true)
}

// ---------------------------------------------------------------------------
// 3. Hatch (`engine/hatch.js`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HatchOptions {
    pub angle_deg: f64,
    pub spacing: f64,
    pub cross: bool,
    pub wobble: f64,
    pub seed: u32,
}

impl Default for HatchOptions {
    fn default() -> Self {
        Self {
            angle_deg: -45.0,
            spacing: 12.0,
            cross: false,
            wobble: 1.5,
            seed: 1,
        }
    }
}

/// Compute clipped hatch line segments across a polygon contour.
pub fn hatch_lines(polygon: &[DrawPoint], opts: &HatchOptions) -> Vec<(DrawPoint, DrawPoint)> {
    if polygon.len() < 3 {
        return Vec::new();
    }
    let spacing = opts.spacing.clamp(2.0, 200.0);
    let mut rng = seeded_rng(opts.seed);
    let mut segments = Vec::new();
    let mut angles = vec![opts.angle_deg];
    if opts.cross {
        angles.push(opts.angle_deg + 90.0);
    }

    for deg in angles {
        let rad = deg * PI / 180.0;
        let cos = rad.cos();
        let sin = rad.sin();
        // Rotate polygon into scanline-aligned space (scan along rotated Y)
        let rot: Vec<DrawPoint> = polygon
            .iter()
            .map(|p| DrawPoint::new(p.x * cos + p.y * sin, -p.x * sin + p.y * cos))
            .collect();
        let min_y = rot.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
        let max_y = rot.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
        let mut y = min_y + spacing * 0.5;
        while y < max_y {
            let mut xs = Vec::new();
            for i in 0..rot.len() {
                let a = rot[i];
                let b = rot[(i + 1) % rot.len()];
                if (a.y <= y && b.y > y) || (b.y <= y && a.y > y) {
                    let t = (y - a.y) / (b.y - a.y);
                    xs.push(a.x + t * (b.x - a.x));
                }
            }
            xs.sort_by(|a, b| a.total_cmp(b));
            for pair in xs.as_chunks::<2>().0 {
                let x0 = pair[0];
                let x1 = pair[1];
                if (x1 - x0).abs() < 1.0 {
                    continue;
                }
                let p0 = DrawPoint::new(x0 * cos - y * sin, x0 * sin + y * cos);
                let p1 = DrawPoint::new(x1 * cos - y * sin, x1 * sin + y * cos);
                segments.push((
                    jitter_point(p0, opts.wobble * 0.5, &mut rng),
                    jitter_point(p1, opts.wobble * 0.5, &mut rng),
                ));
            }
            y += spacing;
        }
    }
    segments
}

/// Convert hatch segments into open polylines with slight midpoint wobble.
pub fn hatch_outline(polygon: &[DrawPoint], opts: &HatchOptions) -> Vec<Vec<DrawPoint>> {
    let segs = hatch_lines(polygon, opts);
    let mut rng = seeded_rng(opts.seed.wrapping_add(17));
    segs.into_iter()
        .map(|(a, b)| {
            let mid = jitter_point(
                DrawPoint::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5),
                opts.wobble,
                &mut rng,
            );
            vec![a, mid, b]
        })
        .collect()
}

/// Serialize clipped hatch shading inside `polygon` to an SVG path string.
pub fn hatch_path(polygon: &[DrawPoint], opts: &HatchOptions) -> String {
    hatch_outline(polygon, opts)
        .iter()
        .map(|pts| smooth_to_svg(pts, false))
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// 4. Line Art (`engine/lineArt.js`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct EdgeMap {
    pub width: usize,
    pub height: usize,
    pub mag: Vec<f32>,
    pub dir: Vec<u8>,
}

/// Compute Sobel edge magnitude and quantized 4-direction orientation map from grayscale bytes.
pub fn edge_map(gray: &[u8], width: usize, height: usize) -> EdgeMap {
    let mut mag = vec![0.0f32; width * height];
    let mut dir = vec![0u8; width * height];
    if width < 3 || height < 3 || gray.len() < width * height {
        return EdgeMap {
            width,
            height,
            mag,
            dir,
        };
    }
    for y in 1..height - 1 {
        for x in 1..width - 1 {
            let g = |xx: usize, yy: usize| -> f32 { gray[yy * width + xx] as f32 };
            let gx = -g(x - 1, y - 1) - 2.0 * g(x - 1, y) - g(x - 1, y + 1)
                + g(x + 1, y - 1)
                + 2.0 * g(x + 1, y)
                + g(x + 1, y + 1);
            let gy = -g(x - 1, y - 1) - 2.0 * g(x, y - 1) - g(x + 1, y - 1)
                + g(x - 1, y + 1)
                + 2.0 * g(x, y + 1)
                + g(x + 1, y + 1);
            let idx = y * width + x;
            mag[idx] = (gx * gx + gy * gy).sqrt();
            let ang = gy.atan2(gx).to_degrees().rem_euclid(180.0);
            dir[idx] = if !(22.5..157.5).contains(&ang) {
                0
            } else if ang < 67.5 {
                1
            } else if ang < 112.5 {
                2
            } else {
                3
            };
        }
    }
    EdgeMap {
        width,
        height,
        mag,
        dir,
    }
}

/// Non-maximum suppression thinning on a Sobel `EdgeMap`.
pub fn thin_edges(map: &EdgeMap, threshold: f32) -> Vec<u8> {
    let (w, h) = (map.width, map.height);
    let mut out = vec![0u8; w * h];
    if w < 3 || h < 3 {
        return out;
    }
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let idx = y * w + x;
            let m = map.mag[idx];
            if m < threshold {
                continue;
            }
            let (n1, n2) = match map.dir[idx] {
                0 => (map.mag[idx - 1], map.mag[idx + 1]),
                1 => (
                    map.mag[(y - 1) * w + (x + 1)],
                    map.mag[(y + 1) * w + (x - 1)],
                ),
                2 => (map.mag[(y - 1) * w + x], map.mag[(y + 1) * w + x]),
                _ => (
                    map.mag[(y - 1) * w + (x - 1)],
                    map.mag[(y + 1) * w + (x + 1)],
                ),
            };
            if m >= n1 && m >= n2 {
                out[idx] = 1;
            }
        }
    }
    out
}

/// Trace connected 8-neighbor edge pixel chains from a thinned binary edge map.
pub fn edge_chains(
    thinned: &[u8],
    width: usize,
    height: usize,
    min_len: usize,
) -> Vec<Vec<DrawPoint>> {
    let mut visited = vec![false; width * height];
    let mut chains = Vec::new();
    let dirs: [(isize, isize); 8] = [
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
    ];

    for y in 0..height {
        for x in 0..width {
            let start_idx = y * width + x;
            if thinned.get(start_idx).copied().unwrap_or(0) == 0 || visited[start_idx] {
                continue;
            }
            let mut chain = Vec::new();
            let mut cx = x as isize;
            let mut cy = y as isize;
            loop {
                let idx = (cy as usize) * width + (cx as usize);
                visited[idx] = true;
                chain.push(DrawPoint::new(cx as f64, cy as f64));
                let mut found = None;
                for (dx, dy) in dirs {
                    let nx = cx + dx;
                    let ny = cy + dy;
                    if nx >= 0 && ny >= 0 && (nx as usize) < width && (ny as usize) < height {
                        let nidx = (ny as usize) * width + (nx as usize);
                        if thinned[nidx] != 0 && !visited[nidx] {
                            found = Some((nx, ny));
                            break;
                        }
                    }
                }
                if let Some((nx, ny)) = found {
                    cx = nx;
                    cy = ny;
                } else {
                    break;
                }
            }
            if chain.len() >= min_len.max(2) {
                chains.push(chain);
            }
        }
    }
    chains
}

/// Trace grayscale image edges into simplified SVG path strings.
pub fn trace_lines(
    gray: &[u8],
    width: usize,
    height: usize,
    threshold: f32,
    epsilon: f64,
) -> Vec<String> {
    let map = edge_map(gray, width, height);
    let thin = thin_edges(&map, threshold);
    let chains = edge_chains(&thin, width, height, 3);
    chains
        .into_iter()
        .map(|c| {
            let simp = simplify_open(&c, epsilon.max(0.5));
            polyline_to_svg(&simp, false)
        })
        .collect()
}

/// Evaluate animated trim progress `[0..1]` for line-art reveal at time `t`.
pub fn line_art_frame_at(t: f64, start: f64, duration: f64, count: usize) -> Vec<f64> {
    if count == 0 {
        return Vec::new();
    }
    let dur = duration.max(0.1);
    let stagger = (dur * 0.45) / (count.max(1) as f64);
    let stroke_dur = (dur - stagger * (count.saturating_sub(1) as f64)).max(0.1);
    (0..count)
        .map(|i| {
            let s = start + (i as f64) * stagger;
            ((t - s) / stroke_dur).clamp(0.0, 1.0)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 5. Trace Image (`engine/traceImage.js`)
// ---------------------------------------------------------------------------

/// Douglas-Peucker polyline simplification.
pub fn simplify_open(pts: &[DrawPoint], epsilon: f64) -> Vec<DrawPoint> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let first = pts[0];
    let last = *pts.last().unwrap();
    let dx = last.x - first.x;
    let dy = last.y - first.y;
    let len_sq = dx * dx + dy * dy;

    let mut max_d = 0.0f64;
    let mut split = 0usize;
    for (i, p) in pts.iter().enumerate().take(pts.len() - 1).skip(1) {
        let d = if len_sq < 1e-9 {
            (p.x - first.x).hypot(p.y - first.y)
        } else {
            ((p.x - first.x) * dy - (p.y - first.y) * dx).abs() / len_sq.sqrt()
        };
        if d > max_d {
            max_d = d;
            split = i;
        }
    }
    if max_d > epsilon && split > 0 {
        let mut left = simplify_open(&pts[..=split], epsilon);
        let right = simplify_open(&pts[split..], epsilon);
        left.pop();
        left.extend(right);
        left
    } else {
        vec![first, last]
    }
}

/// Quantized RGB palette entry and indexed pixel buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct QuantizedImage {
    pub width: usize,
    pub height: usize,
    pub palette: Vec<[u8; 3]>,
    pub indices: Vec<usize>,
}

/// Deterministic median-bucket quantization of RGBA pixels into up to `colors` palette entries.
pub fn quantize(rgba: &[u8], width: usize, height: usize, colors: usize) -> QuantizedImage {
    let n = width * height;
    let k = colors.clamp(2, 16);
    if rgba.len() < n * 4 || n == 0 {
        return QuantizedImage {
            width,
            height,
            palette: vec![[0, 0, 0]],
            indices: vec![0; n],
        };
    }
    // Collect histogram buckets (4 bits per channel)
    type BucketKey = (u8, u8, u8);
    type BucketAcc = (usize, u64, u64, u64);
    let mut counts: BTreeMap<BucketKey, BucketAcc> = BTreeMap::new();
    for i in 0..n {
        let r = rgba[i * 4];
        let g = rgba[i * 4 + 1];
        let b = rgba[i * 4 + 2];
        let key = (r >> 4, g >> 4, b >> 4);
        let entry = counts.entry(key).or_insert((0, 0, 0, 0));
        entry.0 += 1;
        entry.1 += r as u64;
        entry.2 += g as u64;
        entry.3 += b as u64;
    }
    let mut buckets: Vec<(usize, [u8; 3])> = counts
        .into_values()
        .map(|(c, sr, sg, sb)| {
            (
                c,
                [
                    (sr / c as u64) as u8,
                    (sg / c as u64) as u8,
                    (sb / c as u64) as u8,
                ],
            )
        })
        .collect();
    buckets.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let palette: Vec<[u8; 3]> = buckets.into_iter().take(k).map(|(_, rgb)| rgb).collect();
    let palette = if palette.is_empty() {
        vec![[0, 0, 0]]
    } else {
        palette
    };

    let mut indices = Vec::with_capacity(n);
    for i in 0..n {
        let r = rgba[i * 4] as i32;
        let g = rgba[i * 4 + 1] as i32;
        let b = rgba[i * 4 + 2] as i32;
        let mut best_idx = 0usize;
        let mut best_dist = i32::MAX;
        for (pi, p) in palette.iter().enumerate() {
            let dr = r - p[0] as i32;
            let dg = g - p[1] as i32;
            let db = b - p[2] as i32;
            let d = dr * dr + dg * dg + db * db;
            if d < best_dist {
                best_dist = d;
                best_idx = pi;
            }
        }
        indices.push(best_idx);
    }
    QuantizedImage {
        width,
        height,
        palette,
        indices,
    }
}

/// One traced color layer produced by `trace_image`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TracedShape {
    pub color: String,
    pub path_data: String,
    pub pixel_count: usize,
}

/// Trace an RGBA image into quantized vector color layers (axis-aligned run boxes merged per color).
pub fn trace_image(rgba: &[u8], width: usize, height: usize, colors: usize) -> Vec<TracedShape> {
    let q = quantize(rgba, width, height, colors);
    let mut shapes = Vec::new();
    for (ci, rgb) in q.palette.iter().enumerate() {
        let mut d = String::new();
        let mut count = 0usize;
        for y in 0..q.height {
            let mut x = 0usize;
            while x < q.width {
                if q.indices[y * q.width + x] == ci {
                    let x0 = x;
                    while x < q.width && q.indices[y * q.width + x] == ci {
                        x += 1;
                    }
                    count += x - x0;
                    d.push_str(&format!("M{x0} {y}H{x}V{}H{x0}Z ", y + 1));
                } else {
                    x += 1;
                }
            }
        }
        if count > 0 {
            shapes.push(TracedShape {
                color: format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
                path_data: d.trim_end().to_string(),
                pixel_count: count,
            });
        }
    }
    shapes
}

/// Render traced shapes as a self-contained SVG document string.
pub fn trace_svg(rgba: &[u8], width: usize, height: usize, colors: usize) -> String {
    let shapes = trace_image(rgba, width, height, colors);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} {height}\" width=\"{width}\" height=\"{height}\">"
    );
    for s in shapes {
        svg.push_str(&format!(
            "<path d=\"{}\" fill=\"{}\"/>",
            s.path_data, s.color
        ));
    }
    svg.push_str("</svg>");
    svg
}

// ---------------------------------------------------------------------------
// 6. Splatter (`engine/splatter.js`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplatterOptions {
    pub width: f64,
    pub height: f64,
    pub drops: usize,
    pub seed: u32,
    pub spread: f64,
}

impl Default for SplatterOptions {
    fn default() -> Self {
        Self {
            width: 320.0,
            height: 320.0,
            drops: 18,
            seed: 1,
            spread: 1.0,
        }
    }
}

/// Generate a deterministic organic ink/paint splatter SVG path inside `(0..width, 0..height)`.
pub fn splatter_path(opts: &SplatterOptions) -> String {
    let w = opts.width.max(16.0);
    let h = opts.height.max(16.0);
    let cx = w * 0.5;
    let cy = h * 0.5;
    let max_r = w.min(h) * 0.44 * opts.spread.clamp(0.3, 1.2);
    let count = opts.drops.clamp(3, 80);
    let mut rng = seeded_rng(opts.seed);
    let mut subpaths = Vec::with_capacity(count + 1);

    // Central core splat
    let core_n = 12usize;
    let core_r = max_r * 0.34;
    let mut core_pts = Vec::with_capacity(core_n);
    for i in 0..core_n {
        let ang = (i as f64) / (core_n as f64) * PI * 2.0;
        let r = core_r * (0.72 + rng.next_f64() * 0.56);
        core_pts.push(DrawPoint::new(cx + ang.cos() * r, cy + ang.sin() * r));
    }
    subpaths.push(smooth_to_svg(&core_pts, true));

    // Satellite droplets
    for _ in 0..count {
        let ang = rng.next_f64() * PI * 2.0;
        let dist = core_r * (0.8 + rng.next_f64() * 1.9);
        let dx = (cx + ang.cos() * dist).clamp(4.0, w - 4.0);
        let dy = (cy + ang.sin() * dist).clamp(4.0, h - 4.0);
        let rx = (max_r * (0.04 + rng.next_f64() * 0.1)).max(2.0);
        let ry = rx * (0.65 + rng.next_f64() * 0.6);
        let mut drop_pts = Vec::with_capacity(8);
        for k in 0..8 {
            let a = (k as f64) / 8.0 * PI * 2.0;
            let j = 0.88 + rng.next_f64() * 0.24;
            drop_pts.push(DrawPoint::new(dx + a.cos() * rx * j, dy + a.sin() * ry * j));
        }
        subpaths.push(smooth_to_svg(&drop_pts, true));
    }
    subpaths.join(" ")
}

/// Expand a `splatter` shorthand property on a path layer map into concrete `pathData`.
pub fn with_splatter(props: &Map<String, Value>) -> Map<String, Value> {
    let mut out = props.clone();
    let Some(sp) = out.remove("splatter") else {
        return out;
    };
    let width = props.get("width").and_then(Value::as_f64).unwrap_or(320.0);
    let height = props.get("height").and_then(Value::as_f64).unwrap_or(320.0);
    let drops = sp.get("drops").and_then(Value::as_u64).unwrap_or(18) as usize;
    let seed = sp.get("seed").and_then(Value::as_u64).unwrap_or(1) as u32;
    let spread = sp.get("spread").and_then(Value::as_f64).unwrap_or(1.0);
    let d = splatter_path(&SplatterOptions {
        width,
        height,
        drops,
        seed,
        spread,
    });
    out.insert("path".into(), Value::String(d));
    out.entry("fill".to_string())
        .or_insert_with(|| Value::String("#FACC15".to_string()));
    out
}
