//! Shape modifiers (round corners, bloat/pucker, twist, zig zag, roughen/wiggle, offset path)
//! and repeater transforms.
//!
//! Wiggly shape displacement math is ported from ArtCraft EffectCraft
//! (<https://github.com/storytold>), MIT OR Apache-2.0, Copyright (c) the ArtCraft authors
//! (`assets/licenses/artcraft-LICENSE-MIT.txt`).

use serde::{Deserialize, Serialize};

use crate::bounds::BoundingBox;
use crate::matrix::Affine2D;
use crate::path::{Contour, CubicSegment, line_segment};

pub const OUTLINE_LIMIT: usize = 7_000;
pub const REPEAT_MAX_COPIES: f64 = 64.0;

const MITER_LIMIT: f64 = 4.0;
const ROUND_STEP: f64 = std::f64::consts::PI / 18.0;
const TWIST_POINTS: f64 = 3000.0;
const ZIGZAG_POINTS: usize = 3000;
const TWIST_STEP: f64 = 3.0;
const ROUGHEN_POINTS: f64 = 3000.0;
const ROUGHEN_REACH: f64 = 2.3;

/// Zig zag corner style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ZigZagPoints {
    #[default]
    Corner,
    Smooth,
}

/// Offset path join style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OffsetJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// Roughen / wiggle path style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RoughenStyle {
    #[default]
    Teeth,
    Torn,
    Brush,
}

/// Complete modifier configuration for a shape or path layer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ShapeModifierConfig {
    pub width: f64,
    pub height: f64,
    pub round_corners: f64,
    pub bloat_amount: f64,
    pub twist_angle: f64,
    pub twist_x: f64,
    pub twist_y: f64,
    pub zigzag_size: f64,
    pub zigzag_count: f64,
    pub zigzag_points: ZigZagPoints,
    pub offset_amount: f64,
    pub offset_join: OffsetJoin,
    pub roughen_size: f64,
    pub roughen_detail: f64,
    pub roughen_seed: f64,
    pub roughen_boil: f64,
    pub roughen_style: RoughenStyle,
    pub roughen_angle: f64,
}

impl Default for ShapeModifierConfig {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            round_corners: 0.0,
            bloat_amount: 0.0,
            twist_angle: 0.0,
            twist_x: 0.0,
            twist_y: 0.0,
            zigzag_size: 0.0,
            zigzag_count: 5.0,
            zigzag_points: ZigZagPoints::Corner,
            offset_amount: 0.0,
            offset_join: OffsetJoin::Miter,
            roughen_size: 0.0,
            roughen_detail: 0.5,
            roughen_seed: 0.0,
            roughen_boil: 0.0,
            roughen_style: RoughenStyle::Teeth,
            roughen_angle: 0.0,
        }
    }
}

impl ShapeModifierConfig {
    fn finite_clamp(v: f64, fallback: f64, min: f64, max: f64) -> f64 {
        let val = if v.is_finite() { v } else { fallback };
        val.clamp(min, max)
    }

    pub fn has_any(&self) -> bool {
        Self::finite_clamp(self.round_corners, 0.0, 0.0, 1000.0) != 0.0
            || Self::finite_clamp(self.bloat_amount, 0.0, -1.0, 1.0) != 0.0
            || Self::finite_clamp(self.twist_angle, 0.0, -3600.0, 3600.0) != 0.0
            || Self::finite_clamp(self.zigzag_size, 0.0, -1000.0, 1000.0) != 0.0
            || Self::finite_clamp(self.offset_amount, 0.0, -1000.0, 1000.0) != 0.0
            || Self::finite_clamp(self.roughen_size, 0.0, 0.0, 500.0) != 0.0
    }
}

/// How far past the outline the modifiers can draw, in pixels.
pub fn modifier_reach(config: &ShapeModifierConfig) -> f64 {
    if !config.has_any() {
        return 0.0;
    }
    let width = if config.width.is_finite() {
        config.width.max(0.0)
    } else {
        0.0
    };
    let height = if config.height.is_finite() {
        config.height.max(0.0)
    } else {
        0.0
    };
    let bloat = ShapeModifierConfig::finite_clamp(config.bloat_amount, 0.0, -1.0, 1.0);
    let twist_angle = ShapeModifierConfig::finite_clamp(config.twist_angle, 0.0, -3600.0, 3600.0);
    let twist_x = ShapeModifierConfig::finite_clamp(config.twist_x, 0.0, -10_000.0, 10_000.0);
    let twist_y = ShapeModifierConfig::finite_clamp(config.twist_y, 0.0, -10_000.0, 10_000.0);
    let zigzag_size = ShapeModifierConfig::finite_clamp(config.zigzag_size, 0.0, -1000.0, 1000.0);
    let offset_amount =
        ShapeModifierConfig::finite_clamp(config.offset_amount, 0.0, -1000.0, 1000.0);
    let roughen_size = ShapeModifierConfig::finite_clamp(config.roughen_size, 0.0, 0.0, 500.0);

    let mut reach = bloat.abs() * width.hypot(height);
    if twist_angle != 0.0 {
        let dx = twist_x.abs();
        let dy = twist_y.abs();
        let far = (width / 2.0 + dx + reach).hypot(height / 2.0 + dy + reach);
        reach = reach
            .max(dx + far - width / 2.0)
            .max(dy + far - height / 2.0);
    }
    let zig = if zigzag_size != 0.0 {
        zigzag_size.abs()
            * if config.zigzag_points == ZigZagPoints::Smooth {
                1.5
            } else {
                MITER_LIMIT
            }
    } else {
        0.0
    };
    let rough = roughen_size * ROUGHEN_REACH;
    let grow = offset_amount.abs() * MITER_LIMIT;
    reach + zig + rough + grow
}

// --- Vector helpers ---

#[inline]
fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

#[inline]
fn add(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

#[inline]
fn scale(a: [f64; 2], s: f64) -> [f64; 2] {
    [a[0] * s, a[1] * s]
}

#[inline]
fn len(a: [f64; 2]) -> f64 {
    a[0].hypot(a[1])
}

#[inline]
fn cross(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

#[inline]
fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

#[inline]
fn unit(a: [f64; 2]) -> [f64; 2] {
    let l = len(a);
    if l > 1e-12 {
        [a[0] / l, a[1] / l]
    } else {
        [0.0, 0.0]
    }
}

#[inline]
fn normal_of(dir: [f64; 2], sign: f64) -> [f64; 2] {
    [dir[1] * sign, -dir[0] * sign]
}

#[inline]
fn cubic_at(p0: [f64; 2], s: CubicSegment, t: f64) -> [f64; 2] {
    let m = 1.0 - t;
    let a = m * m * m;
    let b = 3.0 * m * m * t;
    let c = 3.0 * m * t * t;
    let d = t * t * t;
    [
        a * p0[0] + b * s.c1[0] + c * s.c2[0] + d * s.end[0],
        a * p0[1] + b * s.c1[1] + c * s.c2[1] + d * s.end[1],
    ]
}

fn tangent_at(p0: [f64; 2], s: CubicSegment, t: f64) -> [f64; 2] {
    let m = 1.0 - t;
    let dx = 3.0 * m * m * (s.c1[0] - p0[0])
        + 6.0 * m * t * (s.c2[0] - s.c1[0])
        + 3.0 * t * t * (s.end[0] - s.c2[0]);
    let dy = 3.0 * m * m * (s.c1[1] - p0[1])
        + 6.0 * m * t * (s.c2[1] - s.c1[1])
        + 3.0 * t * t * (s.end[1] - s.c2[1]);
    if len([dx, dy]) > 1e-9 {
        return unit([dx, dy]);
    }
    unit(sub(
        cubic_at(p0, s, (t + 1e-3).min(1.0)),
        cubic_at(p0, s, (t - 1e-3).max(0.0)),
    ))
}

fn is_straight(p0: [f64; 2], s: CubicSegment) -> bool {
    let chord = sub(s.end, p0);
    let l = len(chord);
    if l < 1e-9 {
        return len(sub(s.c1, p0)) < 1e-9 && len(sub(s.c2, p0)) < 1e-9;
    }
    let off = |p: [f64; 2]| cross(chord, sub(p, p0)).abs() / l;
    let along = |p: [f64; 2]| dot(chord, sub(p, p0)) / (l * l);
    let tol = 1e-6 * l.max(1.0);
    off(s.c1) < tol
        && off(s.c2) < tol
        && along(s.c1) >= -1e-9
        && along(s.c1) <= 1.0 + 1e-9
        && along(s.c2) >= -1e-9
        && along(s.c2) <= 1.0 + 1e-9
}

fn length_table(p0: [f64; 2], s: CubicSegment, steps: usize) -> Vec<(f64, f64)> {
    let mut table = Vec::with_capacity(steps + 1);
    table.push((0.0, 0.0));
    let mut prev = p0;
    let mut total = 0.0;
    for i in 1..=steps {
        let t = (i as f64) / (steps as f64);
        let pt = cubic_at(p0, s, t);
        total += len(sub(pt, prev));
        table.push((t, total));
        prev = pt;
    }
    table
}

fn t_at_distance(table: &[(f64, f64)], dist: f64) -> f64 {
    for i in 1..table.len() {
        if table[i].1 >= dist {
            let (t0, d0) = table[i - 1];
            let (t1, d1) = table[i];
            return if d1 > d0 {
                t0 + ((dist - d0) / (d1 - d0)) * (t1 - t0)
            } else {
                t1
            };
        }
    }
    1.0
}

fn segments_of(contour: &Contour) -> Vec<([f64; 2], CubicSegment)> {
    let mut out = Vec::with_capacity(contour.segments.len());
    let mut from = contour.start;
    for &seg in &contour.segments {
        out.push((from, seg));
        from = seg.end;
    }
    out
}

fn signed_area(points: &[[f64; 2]]) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    let mut area = 0.0;
    let n = points.len();
    for i in 0..n {
        area += cross(points[i], points[(i + 1) % n]);
    }
    area / 2.0
}

/// Computes the outward normal sign (`+1.0` or `-1.0`) for a set of contours,
/// matching `shapeModifiers.js` `outwardSign`.
pub fn outward_sign(contours: &[Contour]) -> f64 {
    let mut best = 0.0_f64;
    for contour in contours {
        let mut pts = Vec::with_capacity(contour.segments.len() * 4);
        for (from, seg) in segments_of(contour) {
            for step in 1..=4 {
                pts.push(cubic_at(from, seg, (step as f64) / 4.0));
            }
        }
        let area = signed_area(&pts);
        if area.abs() > best.abs() {
            best = area;
        }
    }
    if best < 0.0 { -1.0 } else { 1.0 }
}

fn polyline_contour(points: &[[f64; 2]], closed: bool) -> Option<Contour> {
    if points.is_empty() {
        return None;
    }
    let mut segments = Vec::with_capacity(if closed {
        points.len()
    } else {
        points.len().saturating_sub(1)
    });
    for i in 1..points.len() {
        segments.push(line_segment(points[i - 1], points[i]));
    }
    if closed {
        segments.push(line_segment(*points.last().unwrap(), points[0]));
    }
    Some(Contour {
        start: points[0],
        segments,
        closed,
    })
}

fn smooth_contour(points: &[[f64; 2]], closed: bool) -> Option<Contour> {
    let n = points.len();
    if n < 3 {
        return polyline_contour(points, closed);
    }
    let at = |i: isize| -> [f64; 2] {
        if closed {
            let idx = ((i % (n as isize)) + (n as isize)) as usize % n;
            points[idx]
        } else {
            points[i.clamp(0, (n - 1) as isize) as usize]
        }
    };
    let count = if closed { n } else { n - 1 };
    let mut segments = Vec::with_capacity(count);
    for i in 0..count {
        let ii = i as isize;
        let p0 = at(ii - 1);
        let p1 = at(ii);
        let p2 = at(ii + 1);
        let p3 = at(ii + 2);
        segments.push(CubicSegment {
            c1: add(p1, scale(sub(p2, p0), 1.0 / 6.0)),
            c2: sub(p2, scale(sub(p3, p1), 1.0 / 6.0)),
            end: p2,
        });
    }
    Some(Contour {
        start: points[0],
        segments,
        closed,
    })
}

fn clean_contour(contour: &Contour) -> Contour {
    let near = |a: [f64; 2], b: [f64; 2]| len(sub(a, b)) < 1e-9;
    let mut segments: Vec<CubicSegment> = segments_of(contour)
        .into_iter()
        .filter(|&(from, seg)| !(near(from, seg.end) && near(from, seg.c1) && near(from, seg.c2)))
        .map(|(_, seg)| seg)
        .collect();
    let end = segments.last().map(|s| s.end).unwrap_or(contour.start);
    if contour.closed && !segments.is_empty() && !near(end, contour.start) {
        segments.push(line_segment(end, contour.start));
    }
    Contour {
        start: contour.start,
        segments,
        closed: contour.closed,
    }
}

fn split_cubic(p0: [f64; 2], s: CubicSegment, t: f64) -> (CubicSegment, CubicSegment) {
    let lerp = |a: [f64; 2], b: [f64; 2]| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
    let a = lerp(p0, s.c1);
    let b = lerp(s.c1, s.c2);
    let c = lerp(s.c2, s.end);
    let d = lerp(a, b);
    let e = lerp(b, c);
    let f = lerp(d, e);
    (
        CubicSegment {
            c1: a,
            c2: d,
            end: f,
        },
        CubicSegment {
            c1: e,
            c2: c,
            end: s.end,
        },
    )
}

fn sub_cubic(p0: [f64; 2], s: CubicSegment, t0: f64, t1: f64) -> ([f64; 2], CubicSegment) {
    let left = if t1 < 1.0 {
        split_cubic(p0, s, t1).0
    } else {
        s
    };
    if t0 <= 0.0 {
        return (p0, left);
    }
    let (head, tail) = split_cubic(p0, left, t0 / t1);
    (head.end, tail)
}

type MeasuredSegment = ([f64; 2], CubicSegment, Vec<(f64, f64)>);
type SampledContour = (Vec<[f64; 2]>, bool, Option<Vec<usize>>);

/// Rounds sharp corners of a contour by `radius`, matching `shapeModifiers.js` `roundCorners`.
pub fn round_corners(contour: &Contour, radius: f64) -> Contour {
    let parts: Vec<MeasuredSegment> = segments_of(contour)
        .into_iter()
        .map(|(from, seg)| {
            let table = length_table(from, seg, 32);
            (from, seg, table)
        })
        .collect();
    let n = parts.len();
    if n < 2 && !(contour.closed && n == 1) {
        return contour.clone();
    }

    let cut: Vec<f64> = (0..n)
        .map(|j| {
            if j == 0 && !contour.closed {
                return 0.0;
            }
            let before = &parts[(j + n - 1) % n];
            let part = &parts[j];
            let cos_a = dot(
                tangent_at(before.0, before.1, 1.0),
                tangent_at(part.0, part.1, 0.0),
            )
            .clamp(-1.0, 1.0);
            let turn = cos_a.acos();
            if turn < std::f64::consts::PI / 360.0 || turn > std::f64::consts::PI * 0.995 {
                return 0.0;
            }
            radius * (turn / 2.0).tan()
        })
        .collect();

    let limit: Vec<f64> = parts
        .iter()
        .map(|p| p.2.last().map(|x| x.1).unwrap_or(0.0) / 2.0)
        .collect();
    let cut_at: Vec<f64> = (0..n)
        .map(|j| cut[j].min(limit[j]).min(limit[(j + n - 1) % n]))
        .collect();

    let mut pieces: Vec<([f64; 2], CubicSegment)> = Vec::new();
    for j in 0..n {
        let (from_p, seg_p, ref table_p) = parts[j];
        let total = table_p.last().map(|x| x.1).unwrap_or(0.0);
        let head = cut_at[j];
        let tail = if j == n - 1 && !contour.closed {
            0.0
        } else {
            cut_at[(j + 1) % n]
        };
        if head > 1e-9 {
            let before = &parts[(j + n - 1) % n];
            let before_total = before.2.last().map(|x| x.1).unwrap_or(0.0);
            let t_before = t_at_distance(&before.2, before_total - head);
            let t_here = t_at_distance(table_p, head);
            let from = cubic_at(before.0, before.1, t_before);
            let to = cubic_at(from_p, seg_p, t_here);
            let d1 = tangent_at(before.0, before.1, t_before);
            let d2 = tangent_at(from_p, seg_p, t_here);
            let turn = dot(d1, d2).clamp(-1.0, 1.0).acos();
            let chord = len(sub(to, from));
            let handle = if turn > 1e-6 {
                ((4.0 / 3.0) * (turn / 4.0).tan() * chord) / (2.0 * (turn / 2.0).sin())
            } else {
                chord / 3.0
            };
            pieces.push((
                from,
                CubicSegment {
                    c1: add(from, scale(d1, handle)),
                    c2: sub(to, scale(d2, handle)),
                    end: to,
                },
            ));
        }
        if total - head - tail > 1e-9 {
            let t0 = if head > 1e-9 {
                t_at_distance(table_p, head)
            } else {
                0.0
            };
            let t1 = if tail > 1e-9 {
                t_at_distance(table_p, total - tail)
            } else {
                1.0
            };
            pieces.push(sub_cubic(from_p, seg_p, t0, t1));
        }
    }
    if pieces.is_empty() {
        return contour.clone();
    }
    Contour {
        start: pieces[0].0,
        segments: pieces.into_iter().map(|(_, s)| s).collect(),
        closed: contour.closed,
    }
}

/// Applies pucker (`amount < 0`) or bloat (`amount > 0`) to a contour,
/// matching `shapeModifiers.js` `bloat`.
pub fn bloat(contour: &Contour, amount: f64) -> Contour {
    let parts = segments_of(contour);
    if parts.is_empty() {
        return contour.clone();
    }
    let mut anchors: Vec<[f64; 2]> = parts.iter().map(|&(from, _)| from).collect();
    if !contour.closed {
        anchors.push(parts.last().unwrap().1.end);
    }
    let sum = anchors.iter().fold([0.0, 0.0], |acc, &p| add(acc, p));
    let center = scale(sum, 1.0 / (anchors.len() as f64));
    let move_pt = |p: [f64; 2], by: f64| add(p, scale(sub(center, p), by));
    Contour {
        start: move_pt(contour.start, amount),
        closed: contour.closed,
        segments: contour
            .segments
            .iter()
            .map(|s| CubicSegment {
                c1: move_pt(s.c1, -amount),
                c2: move_pt(s.c2, -amount),
                end: move_pt(s.end, amount),
            })
            .collect(),
    }
}

fn twist_internal(
    contours: &[Contour],
    angle: f64,
    center: [f64; 2],
) -> Vec<(Contour, Option<Vec<usize>>)> {
    let total: f64 = contours
        .iter()
        .map(|c| {
            segments_of(c)
                .into_iter()
                .map(|(from, seg)| {
                    length_table(from, seg, 16)
                        .last()
                        .map(|x| x.1)
                        .unwrap_or(0.0)
                })
                .sum::<f64>()
        })
        .sum();
    let step = TWIST_STEP.max(total / TWIST_POINTS);

    let mut sampled: Vec<SampledContour> = Vec::with_capacity(contours.len());
    let mut far = 0.0_f64;
    for contour in contours {
        let mut points = Vec::new();
        let mut spans = Vec::new();
        for (from, seg) in segments_of(contour) {
            let seg_len = length_table(from, seg, 16)
                .last()
                .map(|x| x.1)
                .unwrap_or(0.0);
            let pieces = ((seg_len / step).ceil() as usize).max(1);
            for j in 0..pieces {
                let pt = cubic_at(from, seg, (j as f64) / (pieces as f64));
                far = far.max(len(sub(pt, center)));
                points.push(pt);
            }
            spans.push(pieces);
        }
        if !contour.closed || contour.segments.is_empty() {
            let end_pt = contour
                .segments
                .last()
                .map(|s| s.end)
                .unwrap_or(contour.start);
            far = far.max(len(sub(end_pt, center)));
            points.push(end_pt);
        }
        let spans_opt = if contour.segments.is_empty() {
            None
        } else {
            Some(spans)
        };
        sampled.push((points, contour.closed, spans_opt));
    }

    if far < 1e-9 {
        return contours.iter().cloned().map(|c| (c, None)).collect();
    }

    let turn = |pt: [f64; 2]| -> [f64; 2] {
        let offset = sub(pt, center);
        let a = (angle * len(offset)) / far;
        let (sin_a, cos_a) = a.sin_cos();
        add(
            center,
            [
                offset[0] * cos_a - offset[1] * sin_a,
                offset[0] * sin_a + offset[1] * cos_a,
            ],
        )
    };

    sampled
        .into_iter()
        .filter_map(|(pts, closed, spans)| {
            let turned: Vec<[f64; 2]> = pts.into_iter().map(turn).collect();
            polyline_contour(&turned, closed).map(|c| (c, spans))
        })
        .collect()
}

/// Twists contours around `center` by `angle_rad` at the farthest point,
/// matching `shapeModifiers.js` `twist`.
pub fn twist(contours: &[Contour], angle_rad: f64, center: [f64; 2]) -> Vec<Contour> {
    twist_internal(contours, angle_rad, center)
        .into_iter()
        .map(|(c, _)| c)
        .collect()
}

fn zig_zag_internal(
    contour: &Contour,
    spans: Option<&[usize]>,
    size: f64,
    count: usize,
    smooth: bool,
    sign: f64,
) -> Contour {
    let table_steps = if spans.is_some() { 1 } else { 32 };
    let parts: Vec<MeasuredSegment> = segments_of(contour)
        .into_iter()
        .map(|(from, seg)| (from, seg, length_table(from, seg, table_steps)))
        .collect();

    let mut sides: Vec<Vec<usize>> = Vec::new();
    if let Some(sp) = spans {
        if sp.iter().sum::<usize>() == parts.len() {
            let mut at = 0;
            for &n in sp {
                sides.push((at..at + n).collect());
                at += n;
            }
        } else {
            sides = (0..parts.len()).map(|i| vec![i]).collect();
        }
    } else {
        sides = (0..parts.len()).map(|i| vec![i]).collect();
    }

    sides = sides
        .into_iter()
        .map(|side| {
            side.into_iter()
                .filter(|&i| parts[i].2.last().map(|x| x.1).unwrap_or(0.0) > 1e-6)
                .collect::<Vec<_>>()
        })
        .filter(|side| !side.is_empty())
        .collect();

    if sides.is_empty() {
        return contour.clone();
    }

    if sides.len() * 2 > ZIGZAG_POINTS {
        let per = (sides.len() * 2).div_ceil(ZIGZAG_POINTS);
        let mut merged = Vec::new();
        let mut i = 0;
        while i < sides.len() {
            let end = (i + per).min(sides.len());
            let mut flat = Vec::new();
            for s in &sides[i..end] {
                flat.extend_from_slice(s);
            }
            merged.push(flat);
            i = end;
        }
        sides = merged;
    }

    let max_steps = ((ZIGZAG_POINTS / sides.len() / 2) * 2).max(2);
    let steps = (count * 2).min(max_steps);

    struct Run {
        pieces: Vec<usize>,
        starts: Vec<f64>,
        total: f64,
    }
    let runs: Vec<Run> = sides
        .into_iter()
        .map(|pieces| {
            let mut total = 0.0;
            let mut starts = Vec::with_capacity(pieces.len());
            for &idx in &pieces {
                starts.push(total);
                total += parts[idx].2.last().map(|x| x.1).unwrap_or(0.0);
            }
            Run {
                pieces,
                starts,
                total,
            }
        })
        .collect();

    let along = |run: &Run, dist: f64| -> ([f64; 2], [f64; 2]) {
        let mut lo = 0usize;
        let mut hi = run.pieces.len() - 1;
        while lo < hi {
            let mid = (lo + hi + 1) >> 1;
            if run.starts[mid] <= dist {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let (from, seg, ref table) = parts[run.pieces[lo]];
        let t = t_at_distance(table, dist - run.starts[lo]);
        (cubic_at(from, seg, t), tangent_at(from, seg, t))
    };

    let corner = |incoming: [f64; 2], outgoing: [f64; 2]| -> [f64; 2] {
        let sum = add(normal_of(incoming, sign), normal_of(outgoing, sign));
        if len(sum) > 1e-9 {
            unit(sum)
        } else {
            normal_of(outgoing, sign)
        }
    };

    let mut points = Vec::new();
    let run_count = runs.len();
    for (index, run) in runs.iter().enumerate() {
        for k in 0..steps {
            let (pt, tangent) = along(run, (run.total * (k as f64)) / (steps as f64));
            let mut normal = normal_of(tangent, sign);
            if k == 0 && (index > 0 || contour.closed) {
                let prev_run = &runs[(index + run_count - 1) % run_count];
                let prev_last = &parts[*prev_run.pieces.last().unwrap()];
                let curr_first = &parts[run.pieces[0]];
                normal = corner(
                    tangent_at(prev_last.0, prev_last.1, 1.0),
                    tangent_at(curr_first.0, curr_first.1, 0.0),
                );
            }
            let mult = if k % 2 == 1 { -size } else { size };
            points.push(add(pt, scale(normal, mult)));
        }
    }
    if !contour.closed {
        let last_idx = *runs.last().unwrap().pieces.last().unwrap();
        let last = &parts[last_idx];
        let mult = if steps % 2 == 1 { -size } else { size };
        points.push(add(
            last.1.end,
            scale(normal_of(tangent_at(last.0, last.1, 1.0), sign), mult),
        ));
    }

    let built = if smooth {
        smooth_contour(&points, contour.closed)
    } else {
        polyline_contour(&points, contour.closed)
    };
    built.unwrap_or_else(|| contour.clone())
}

/// Applies zig zag teeth or wave to a contour, matching `shapeModifiers.js` `zigzag`.
pub fn zig_zag(contour: &Contour, size: f64, count: usize, smooth: bool, sign: f64) -> Contour {
    zig_zag_internal(contour, None, size, count.clamp(1, 100), smooth, sign)
}

// --- Roughen / Wiggle Paths ---

#[inline]
fn roughen_hash(seed: i32, index: i32, salt: i32) -> f64 {
    let a = ((seed.wrapping_add(1) as u32) ^ 0x9e37_79b9).wrapping_mul(0x85eb_ca6b);
    let b = (index as u32)
        .wrapping_add((salt as u32).wrapping_mul(0x632b_e5ab))
        .wrapping_add(1)
        .wrapping_mul(0xc2b2_ae35);
    let mut h = a ^ b;
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    (h as f64) / 4_294_967_296.0
}

fn bump(seed: i32, x: f64) -> f64 {
    let i_f = x.floor();
    let i = i_f as i64 as i32;
    let f = x - i_f;
    let s = f * f * (3.0 - 2.0 * f);
    (roughen_hash(seed, i, 1) * (1.0 - s) + roughen_hash(seed, i.wrapping_add(1), 1) * s) * 2.0
        - 1.0
}

fn torn_offset(seed: i32, distance: f64, size: f64, detail: f64) -> f64 {
    0.45 * bump(seed, distance / (size * 5.0))
        + 0.35 * bump(seed.wrapping_add(5), distance / (size * 1.6))
        + 0.45 * bump(seed.wrapping_add(9), distance / (size * 0.55))
        + (0.08 + 0.1 * detail) * bump(seed.wrapping_add(13), distance / (size * 0.15))
}

fn brush_offset(
    seed: i32,
    point: [f64; 2],
    normal: [f64; 2],
    distance: f64,
    size: f64,
    detail: f64,
    angle: f64,
) -> [f64; 2] {
    let direction = [angle.cos(), angle.sin()];
    let across = [-direction[1], direction[0]];
    let facing = dot(normal, direction);
    let band = (dot(point, across) / size) / (0.15 - 0.07 * detail);
    let bristle = band.floor() as i64 as i32;
    let h = roughen_hash(seed, bristle, 7);
    let length_val = if roughen_hash(seed, bristle, 8) < 0.2 {
        -0.35 * h
    } else {
        0.15 + 0.35 * (bump(seed.wrapping_add(3), band / 9.0) + 1.0) / 2.0 + 1.5 * h * h
    };
    let weight = ((facing.abs() - 0.15) / 0.55).clamp(0.0, 1.0);
    let sign_facing = if facing > 0.0 {
        1.0
    } else if facing < 0.0 {
        -1.0
    } else {
        0.0
    };
    let pull = scale(direction, sign_facing * weight * length_val * size);
    add(
        pull,
        scale(
            normal,
            0.1 * size * bump(seed.wrapping_add(21), distance / (size * 0.3)),
        ),
    )
}

/// Applies roughen / wiggle displacement to contours, matching `shapeModifiers.js` `roughen`.
pub fn wiggle_paths(
    contours: &[Contour],
    size: f64,
    detail: f64,
    seed: i32,
    style: RoughenStyle,
    angle_rad: f64,
    sign: f64,
) -> Vec<Contour> {
    if size <= 0.0 {
        return contours.to_vec();
    }
    let total: f64 = contours
        .iter()
        .map(|c| {
            segments_of(c)
                .into_iter()
                .map(|(from, seg)| {
                    length_table(from, seg, 16)
                        .last()
                        .map(|x| x.1)
                        .unwrap_or(0.0)
                })
                .sum::<f64>()
        })
        .sum();
    let fine = match style {
        RoughenStyle::Torn => size * 0.07,
        RoughenStyle::Brush => size * (0.06 - 0.03 * detail),
        RoughenStyle::Teeth => size * (0.45 - 0.3 * detail),
    };
    let spacing = 1.5_f64.max(fine).max(total / ROUGHEN_POINTS);
    let hairs = 0.05 + 0.2 * detail;
    let mut index: i32 = 0;
    let mut along = 0.0;

    let mut result = Vec::with_capacity(contours.len());
    for (which, contour) in contours.iter().enumerate() {
        let parts: Vec<MeasuredSegment> = segments_of(contour)
            .into_iter()
            .map(|(from, seg)| (from, seg, length_table(from, seg, 32)))
            .filter(|(_, _, table)| table.last().map(|x| x.1).unwrap_or(0.0) > 1e-6)
            .collect();
        if parts.is_empty() {
            result.push(contour.clone());
            continue;
        }
        let contour_seed = seed.wrapping_add((which as i32).wrapping_mul(31));
        let mut points = Vec::new();
        let mut push_point = |pt: [f64; 2], normal: [f64; 2], dist: f64| {
            index = index.wrapping_add(1);
            match style {
                RoughenStyle::Torn => {
                    let off = torn_offset(contour_seed, dist, size, detail) * size;
                    points.push(add(pt, scale(normal, off)));
                }
                RoughenStyle::Brush => {
                    points.push(add(
                        pt,
                        brush_offset(contour_seed, pt, normal, dist, size, detail, angle_rad),
                    ));
                }
                RoughenStyle::Teeth => {
                    let lobe = 0.6 * bump(contour_seed, dist / (size * 4.0))
                        + 0.4 * bump(contour_seed.wrapping_add(17), dist / (size * 1.2));
                    let mut off = lobe + 0.12 * (roughen_hash(seed, index, 2) * 2.0 - 1.0);
                    if roughen_hash(seed, index, 3) < hairs {
                        let dir = if roughen_hash(seed, index, 5) < 0.7 {
                            1.0
                        } else {
                            -1.0
                        };
                        off = 0.3 * lobe + dir * (0.5 + roughen_hash(seed, index, 4) * 1.5);
                    }
                    points.push(add(pt, scale(normal, off * size)));
                }
            }
        };

        let part_count = parts.len();
        for (j, (from, seg, table)) in parts.iter().enumerate() {
            let seg_len = table.last().map(|x| x.1).unwrap_or(0.0);
            let pieces = ((seg_len / spacing).round() as usize).max(1);
            for k in 0..pieces {
                let d_local = (seg_len * (k as f64)) / (pieces as f64);
                let t = t_at_distance(table, d_local);
                let mut normal = normal_of(tangent_at(*from, *seg, t), sign);
                if k == 0 && (j > 0 || contour.closed) {
                    let before = &parts[(j + part_count - 1) % part_count];
                    let sum = add(normal_of(tangent_at(before.0, before.1, 1.0), sign), normal);
                    if len(sum) > 1e-9 {
                        normal = unit(sum);
                    }
                }
                push_point(cubic_at(*from, *seg, t), normal, along + d_local);
            }
            along += seg_len;
        }
        if !contour.closed {
            let last = parts.last().unwrap();
            push_point(
                last.1.end,
                normal_of(tangent_at(last.0, last.1, 1.0), sign),
                along,
            );
        }
        if let Some(built) = polyline_contour(&points, contour.closed) {
            result.push(built);
        }
    }
    result
}

// --- Offset Path ---

struct FlattenPlan {
    pieces: Vec<usize>,
    count: usize,
}

fn flatten_plan(contour: &Contour) -> FlattenPlan {
    let pieces: Vec<usize> = segments_of(contour)
        .into_iter()
        .map(|(from, seg)| {
            if is_straight(from, seg) {
                1
            } else {
                let l = length_table(from, seg, 16)
                    .last()
                    .map(|x| x.1)
                    .unwrap_or(0.0);
                ((l / 3.0).ceil() as usize).clamp(4, 64)
            }
        })
        .collect();
    let count = pieces.iter().sum();
    FlattenPlan { pieces, count }
}

fn flatten_contour(contour: &Contour, plan: &FlattenPlan, most: usize) -> Vec<[f64; 2]> {
    let mut points = Vec::new();
    let straight = plan.pieces.iter().filter(|&&n| n == 1).count();
    let curved = plan.count.saturating_sub(straight);
    let share = if plan.count > most && curved > 0 {
        (most.saturating_sub(straight) as f64) / (curved as f64)
    } else {
        1.0
    };
    for (i, (from, seg)) in segments_of(contour).into_iter().enumerate() {
        if plan.pieces[i] == 1 {
            points.push(from);
            continue;
        }
        let pieces = (((plan.pieces[i] as f64) * share).floor() as usize).max(1);
        for j in 0..pieces {
            points.push(cubic_at(from, seg, (j as f64) / (pieces as f64)));
        }
    }
    points.push(
        contour
            .segments
            .last()
            .map(|s| s.end)
            .unwrap_or(contour.start),
    );
    let mut clean: Vec<[f64; 2]> = Vec::with_capacity(points.len());
    for pt in points {
        if clean.is_empty() || len(sub(pt, *clean.last().unwrap())) > 1e-9 {
            clean.push(pt);
        }
    }
    if contour.closed && clean.len() > 1 && len(sub(clean[0], *clean.last().unwrap())) < 1e-9 {
        clean.pop();
    }
    clean
}

fn inside_out(points: &[[f64; 2]], anchors: &[[f64; 2]], directions: &[[f64; 2]]) -> bool {
    let sign_pts = signed_area(points);
    let sign_anc = signed_area(anchors);
    let s1 = if sign_pts > 0.0 {
        1
    } else if sign_pts < 0.0 {
        -1
    } else {
        0
    };
    let s2 = if sign_anc > 0.0 {
        1
    } else if sign_anc < 0.0 {
        -1
    } else {
        0
    };
    if s1 != s2 {
        return true;
    }
    let mut total = 0.0;
    let mut backward = 0.0;
    let n = points.len();
    let m = anchors.len();
    for (i, &dir) in directions.iter().enumerate() {
        let edge = len(sub(points[(i + 1) % n], points[i]));
        total += edge;
        if m > 0 && dot(sub(anchors[(i + 1) % m], anchors[i % m]), dir) < 0.0 {
            backward += edge;
        }
    }
    backward * 2.0 >= total
}

fn offset_internal(
    contour: &Contour,
    amount: f64,
    join: OffsetJoin,
    sign: f64,
    room: usize,
    plan: &FlattenPlan,
) -> Option<Contour> {
    let points = flatten_contour(contour, plan, room / 2);
    let closed = contour.closed;
    if points.len() < 2 {
        return if closed { None } else { Some(contour.clone()) };
    }
    let edge_count = if closed {
        points.len()
    } else {
        points.len() - 1
    };
    let directions: Vec<[f64; 2]> = (0..edge_count)
        .map(|i| unit(sub(points[(i + 1) % points.len()], points[i])))
        .collect();
    let normals: Vec<[f64; 2]> = directions.iter().map(|&d| normal_of(d, sign)).collect();

    struct CornerInfo {
        n1: [f64; 2],
        n2: [f64; 2],
        cosine: f64,
        turn: f64,
        gap: bool,
    }
    let corners: Vec<Option<CornerInfo>> = (0..points.len())
        .map(|j| {
            if !closed && (j == 0 || j == points.len() - 1) {
                return None;
            }
            let prev_e = (j + edge_count - 1) % edge_count;
            let curr_e = j % edge_count;
            let n1 = normals[prev_e];
            let n2 = normals[curr_e];
            let cosine = dot(n1, n2);
            let turn = cosine.clamp(-1.0, 1.0).acos();
            let gap = cross(directions[prev_e], directions[curr_e]) * sign * amount > 0.0;
            Some(CornerInfo {
                n1,
                n2,
                cosine,
                turn,
                gap,
            })
        })
        .collect();

    let mut arc_step = ROUND_STEP;
    if join == OffsetJoin::Round {
        let mut arc_count = 0usize;
        let mut turns = 0.0;
        for c in corners.iter().flatten() {
            if c.gap && c.turn >= ROUND_STEP && c.cosine <= 1.0 - 1e-12 && 1.0 + c.cosine >= 1e-9 {
                arc_count += 1;
                turns += c.turn;
            }
        }
        let spare = (room as isize) - (points.len() as isize) - (2 * arc_count) as isize;
        if arc_count > 0 && turns / ROUND_STEP > (spare as f64) {
            arc_step = if spare > 0 {
                turns / (spare as f64)
            } else {
                f64::INFINITY
            };
        }
    }

    let mut out = Vec::new();
    let mut anchors = Vec::new();
    for (j, &pt) in points.iter().enumerate() {
        let Some(ref info) = corners[j] else {
            let norm = normals[if j == 0 { 0 } else { edge_count - 1 }];
            out.push(add(pt, scale(norm, amount)));
            continue;
        };
        let a = add(pt, scale(info.n1, amount));
        let b = add(pt, scale(info.n2, amount));
        if info.cosine > 1.0 - 1e-12 {
            out.push(a);
            anchors.push(a);
            continue;
        }
        if 1.0 + info.cosine < 1e-9 {
            out.push(a);
            out.push(b);
            anchors.push(a);
            continue;
        }
        let far = (2.0 / (1.0 + info.cosine)).sqrt() > MITER_LIMIT;
        let miter = if !info.gap && far {
            add(pt, scale(unit(add(info.n1, info.n2)), amount * MITER_LIMIT))
        } else {
            add(
                pt,
                scale(add(info.n1, info.n2), amount / (1.0 + info.cosine)),
            )
        };
        anchors.push(miter);
        if !info.gap || info.turn < ROUND_STEP {
            out.push(miter);
            continue;
        }
        if join == OffsetJoin::Miter && !far {
            out.push(miter);
        } else if join == OffsetJoin::Round {
            let start = info.n1[1].atan2(info.n1[0]);
            let steps = ((info.turn / arc_step).ceil() as usize).max(1);
            let dir = if cross(info.n1, info.n2) >= 0.0 {
                1.0
            } else {
                -1.0
            };
            for s in 0..=steps {
                let ang = start + (dir * info.turn * (s as f64)) / (steps as f64);
                out.push(add(pt, [ang.cos() * amount, ang.sin() * amount]));
            }
        } else {
            out.push(a);
            out.push(b);
        }
    }

    let area_sign = if signed_area(&points) > 0.0 {
        1.0
    } else if signed_area(&points) < 0.0 {
        -1.0
    } else {
        0.0
    };
    let shrinks = (area_sign == sign) == (amount < 0.0);
    if closed && shrinks && inside_out(&points, &anchors, &directions) {
        return None;
    }
    polyline_contour(&out, closed)
}

/// Offsets a single contour outward (`amount > 0`) or inward (`amount < 0`),
/// matching `shapeModifiers.js` `offset`.
pub fn offset_path(contour: &Contour, amount: f64, join: OffsetJoin, sign: f64) -> Option<Contour> {
    let cleaned = clean_contour(contour);
    let plan = flatten_plan(&cleaned);
    offset_internal(&cleaned, amount, join, sign, OUTLINE_LIMIT, &plan)
}

fn within_limit(contours: Vec<Contour>) -> Vec<Contour> {
    let total: usize = contours.iter().map(|c| c.segments.len()).sum();
    if total <= OUTLINE_LIMIT {
        return contours;
    }
    let denom = OUTLINE_LIMIT.saturating_sub(contours.len()).max(1);
    let stride = total.div_ceil(denom);
    contours
        .into_iter()
        .filter_map(|contour| {
            let mut ends: Vec<[f64; 2]> = contour
                .segments
                .iter()
                .enumerate()
                .filter(|(i, _)| (i + 1) % stride == 0)
                .map(|(_, s)| s.end)
                .collect();
            if contour.closed
                && let Some(&last) = ends.last()
                && len(sub(last, contour.start)) < 1e-9
            {
                ends.pop();
            }
            let mut pts = Vec::with_capacity(ends.len() + 1);
            pts.push(contour.start);
            pts.extend(ends);
            polyline_contour(&pts, contour.closed).filter(|c| !c.segments.is_empty())
        })
        .collect()
}

/// Applies all active shape modifiers to `contours` in kino's canonical pipeline order:
/// round corners -> bloat/pucker -> twist -> zig zag -> roughen -> offset path.
pub fn modify_contours(
    contours: &[Contour],
    config: &ShapeModifierConfig,
    time: f64,
) -> Vec<Contour> {
    if !config.has_any() {
        return contours.to_vec();
    }
    let round = ShapeModifierConfig::finite_clamp(config.round_corners, 0.0, 0.0, 1000.0);
    let bloat_amt = ShapeModifierConfig::finite_clamp(config.bloat_amount, 0.0, -1.0, 1.0);
    let twist_deg = ShapeModifierConfig::finite_clamp(config.twist_angle, 0.0, -3600.0, 3600.0);
    let twist_x = ShapeModifierConfig::finite_clamp(config.twist_x, 0.0, -10_000.0, 10_000.0);
    let twist_y = ShapeModifierConfig::finite_clamp(config.twist_y, 0.0, -10_000.0, 10_000.0);
    let zz_size = ShapeModifierConfig::finite_clamp(config.zigzag_size, 0.0, -1000.0, 1000.0);
    let zz_count =
        ShapeModifierConfig::finite_clamp(config.zigzag_count, 5.0, 1.0, 100.0).round() as usize;
    let offset_amt = ShapeModifierConfig::finite_clamp(config.offset_amount, 0.0, -1000.0, 1000.0);
    let rough_size = ShapeModifierConfig::finite_clamp(config.roughen_size, 0.0, 0.0, 500.0);
    let rough_detail = ShapeModifierConfig::finite_clamp(config.roughen_detail, 0.5, 0.0, 1.0);
    let rough_seed =
        ShapeModifierConfig::finite_clamp(config.roughen_seed, 0.0, 0.0, 9999.0).round() as i32;
    let rough_boil = ShapeModifierConfig::finite_clamp(config.roughen_boil, 0.0, 0.0, 30.0);
    let rough_angle =
        ShapeModifierConfig::finite_clamp(config.roughen_angle, 0.0, -360.0, 360.0).to_radians();

    let t = if time.is_finite() { time } else { 0.0 };
    let boil_step = if rough_boil > 0.0 {
        (t * rough_boil + 1e-6).floor() as i64 as i32
    } else {
        0
    };

    let width = if config.width.is_finite() {
        config.width.max(0.0)
    } else {
        0.0
    };
    let height = if config.height.is_finite() {
        config.height.max(0.0)
    } else {
        0.0
    };

    let sign = outward_sign(contours);
    let mut items: Vec<(Contour, Option<Vec<usize>>)> =
        contours.iter().map(|c| (clean_contour(c), None)).collect();

    if round != 0.0 {
        items = items
            .into_iter()
            .map(|(c, _)| (round_corners(&c, round), None))
            .collect();
    }
    if bloat_amt != 0.0 {
        items = items
            .into_iter()
            .map(|(c, _)| (bloat(&c, bloat_amt), None))
            .collect();
    }
    if twist_deg != 0.0 {
        let plain: Vec<Contour> = items.into_iter().map(|(c, _)| c).collect();
        items = twist_internal(
            &plain,
            twist_deg.to_radians(),
            [width / 2.0 + twist_x, height / 2.0 + twist_y],
        );
    }
    if zz_size != 0.0 {
        let smooth = config.zigzag_points == ZigZagPoints::Smooth;
        items = items
            .into_iter()
            .map(|(c, spans)| {
                (
                    zig_zag_internal(&c, spans.as_deref(), zz_size, zz_count, smooth, sign),
                    None,
                )
            })
            .collect();
    }
    let mut result: Vec<Contour> = items.into_iter().map(|(c, _)| c).collect();
    if rough_size != 0.0 {
        result = wiggle_paths(
            &result,
            rough_size,
            rough_detail,
            rough_seed.wrapping_add(boil_step.wrapping_mul(7919)),
            config.roughen_style,
            rough_angle,
            sign,
        );
    }
    if offset_amt != 0.0 {
        let plans: Vec<FlattenPlan> = result.iter().map(flatten_plan).collect();
        let total: usize = plans.iter().map(|p| p.count).sum::<usize>().max(1);
        result = result
            .into_iter()
            .zip(plans.iter())
            .filter_map(|(c, plan)| {
                let room = ((OUTLINE_LIMIT * plan.count) / total).max(8);
                offset_internal(&c, offset_amt, config.offset_join, sign, room, plan)
            })
            .collect();
    }

    within_limit(result)
}

// --- Repeater (repeater.js) ---

/// Repeater configuration matching `repeater.js`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RepeaterConfig {
    pub width: f64,
    pub height: f64,
    pub copies: f64,
    pub x: f64,
    pub y: f64,
    pub rotation: f64,
    pub scale: f64,
    pub anchor_x: f64,
    pub anchor_y: f64,
    pub start_opacity: f64,
    pub end_opacity: f64,
}

impl Default for RepeaterConfig {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            copies: 1.0,
            x: 0.0,
            y: 0.0,
            rotation: 0.0,
            scale: 1.0,
            anchor_x: 0.0,
            anchor_y: 0.0,
            start_opacity: 1.0,
            end_opacity: 1.0,
        }
    }
}

/// One copy produced by a repeater.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RepeaterCopy {
    pub matrix: Affine2D,
    pub opacity: f64,
}

/// Computed repeater copies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepeaterResult {
    pub count: usize,
    pub copies: Vec<RepeaterCopy>,
}

/// Computes all repeater copy transforms and opacities, matching `repeater.js` `repeaterOf`.
///
/// Returns `None` when `copies <= 1`.
pub fn repeater_of(config: &RepeaterConfig) -> Option<RepeaterResult> {
    let clamp_fin = |v: f64, fallback: f64, min: f64, max: f64| -> f64 {
        (if v.is_finite() { v } else { fallback }).clamp(min, max)
    };
    let copies = clamp_fin(config.copies, 1.0, 1.0, REPEAT_MAX_COPIES);
    if copies <= 1.0 {
        return None;
    }
    let count = (copies - 1e-9).ceil() as usize;
    let width = if config.width.is_finite() {
        config.width
    } else {
        0.0
    };
    let height = if config.height.is_finite() {
        config.height
    } else {
        0.0
    };
    let px = width / 2.0 + clamp_fin(config.anchor_x, 0.0, -100_000.0, 100_000.0);
    let py = height / 2.0 + clamp_fin(config.anchor_y, 0.0, -100_000.0, 100_000.0);
    let angle = clamp_fin(config.rotation, 0.0, -3_600.0, 3_600.0).to_radians();
    let sc = clamp_fin(config.scale, 1.0, 0.0, 10.0);
    let cos = angle.cos() * sc;
    let sin = angle.sin() * sc;
    let rx = clamp_fin(config.x, 0.0, -100_000.0, 100_000.0);
    let ry = clamp_fin(config.y, 0.0, -100_000.0, 100_000.0);
    let step = Affine2D([
        cos,
        sin,
        -sin,
        cos,
        rx + px - cos * px + sin * py,
        ry + py - sin * px - cos * py,
    ]);
    let start_op = clamp_fin(config.start_opacity, 1.0, 0.0, 1.0);
    let end_op = clamp_fin(config.end_opacity, 1.0, 0.0, 1.0);
    let last_frac = copies - ((count - 1) as f64);

    let mut list = Vec::with_capacity(count);
    let mut matrix = Affine2D::IDENTITY;
    for index in 0..count {
        let share = if count > 1 {
            (index as f64) / ((count - 1) as f64)
        } else {
            0.0
        };
        let fade = if index == count - 1 { last_frac } else { 1.0 };
        let opacity = (start_op + (end_op - start_op) * share) * fade;
        list.push(RepeaterCopy { matrix, opacity });
        matrix = matrix.multiply(step);
    }
    Some(RepeaterResult {
        count,
        copies: list,
    })
}

/// Computes the combined local bounding box of all repeater copies, matching `repeater.js` `repeatBounds`.
pub fn repeat_bounds(bounds: BoundingBox, config: &RepeaterConfig) -> BoundingBox {
    let Some(rep) = repeater_of(config) else {
        return bounds;
    };
    let boxes: Vec<BoundingBox> = rep
        .copies
        .iter()
        .map(|copy| bounds.transform(copy.matrix))
        .collect();
    BoundingBox::union_all(&boxes).unwrap_or(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::contour_bounds;
    use crate::shapes::{RectangleSpec, rectangle_contours};

    #[test]
    fn round_corners_and_offset_modify_rect() {
        let rect = rectangle_contours(&RectangleSpec {
            width: 100.0,
            height: 100.0,
            ..Default::default()
        })
        .unwrap();
        let grown = modify_contours(
            &rect,
            &ShapeModifierConfig {
                width: 100.0,
                height: 100.0,
                offset_amount: 10.0,
                offset_join: OffsetJoin::Miter,
                ..Default::default()
            },
            0.0,
        );
        let b = contour_bounds(&grown).unwrap();
        assert!((b.x - (-10.0)).abs() < 1e-4);
        assert!((b.y - (-10.0)).abs() < 1e-4);
        assert!((b.width - 120.0).abs() < 1e-4);
        assert!((b.height - 120.0).abs() < 1e-4);

        let shrunk_gone = modify_contours(
            &rect,
            &ShapeModifierConfig {
                width: 100.0,
                height: 100.0,
                offset_amount: -60.0,
                ..Default::default()
            },
            0.0,
        );
        assert!(shrunk_gone.is_empty());
    }

    #[test]
    fn zigzag_twist_bloat_and_wiggle_produce_valid_contours() {
        let rect = rectangle_contours(&RectangleSpec {
            width: 100.0,
            height: 100.0,
            ..Default::default()
        })
        .unwrap();
        let cfg = ShapeModifierConfig {
            width: 100.0,
            height: 100.0,
            round_corners: 8.0,
            bloat_amount: 0.2,
            twist_angle: 45.0,
            zigzag_size: 4.0,
            zigzag_count: 3.0,
            zigzag_points: ZigZagPoints::Smooth,
            roughen_size: 3.0,
            roughen_detail: 0.5,
            roughen_seed: 7.0,
            ..Default::default()
        };
        let out = modify_contours(&rect, &cfg, 0.0);
        assert_eq!(out.len(), 1);
        assert!(out[0].segments.len() > 8);
        assert!(modifier_reach(&cfg) > 0.0);
    }

    #[test]
    fn repeater_accumulates_transforms_and_fades_fractional_last_copy() {
        let cfg = RepeaterConfig {
            width: 20.0,
            height: 20.0,
            copies: 3.5,
            x: 30.0,
            y: 0.0,
            start_opacity: 1.0,
            end_opacity: 0.4,
            ..Default::default()
        };
        let rep = repeater_of(&cfg).unwrap();
        assert_eq!(rep.count, 4);
        assert!((rep.copies[0].opacity - 1.0).abs() < 1e-6);
        assert!((rep.copies[3].opacity - 0.2).abs() < 1e-6);
        let b = repeat_bounds(BoundingBox::new(0.0, 0.0, 20.0, 20.0), &cfg);
        assert!((b.width - 110.0).abs() < 1e-6);
    }

    #[test]
    fn js_parity_modifier_pipeline_and_repeater() {
        let rect = rectangle_contours(&RectangleSpec {
            width: 100.0,
            height: 100.0,
            ..Default::default()
        })
        .unwrap();
        let cfg = ShapeModifierConfig {
            width: 100.0,
            height: 100.0,
            round_corners: 10.0,
            bloat_amount: 0.15,
            twist_angle: 30.0,
            zigzag_size: 3.0,
            zigzag_count: 2.0,
            roughen_size: 2.0,
            roughen_seed: 5.0,
            ..Default::default()
        };
        let out = modify_contours(&rect, &cfg, 0.0);
        assert_eq!(out[0].segments.len(), 300);
        let b = contour_bounds(&out).unwrap();
        assert!((b.x - (-22.319528348041665)).abs() < 1e-9);
        assert!((b.y - (-19.06939316646872)).abs() < 1e-9);
        assert!((b.width - 142.3471490346848).abs() < 1e-9);
        assert!((b.height - 137.4457962782813).abs() < 1e-9);

        let rep = repeater_of(&RepeaterConfig {
            width: 20.0,
            height: 20.0,
            copies: 3.5,
            x: 30.0,
            rotation: 15.0,
            scale: 0.9,
            start_opacity: 1.0,
            end_opacity: 0.4,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(rep.count, 4);
        assert!((rep.copies[1].matrix.0[4] - 33.63603896932107).abs() < 1e-9);
        assert!((rep.copies[3].matrix.0[5] - 18.828497348068197).abs() < 1e-9);
    }
}
