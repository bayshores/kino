//! SVG path parsing, canonical cubic serialization, bounds, morphing, stroke trim, and motion path math.
//!
//! Ports `engine/vectorPath.js`, `engine/strokeTrim.js`, and `engine/motionPath.js`.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use serde::{Deserialize, Serialize};

use crate::GeomError;
use crate::bounds::BoundingBox;
use crate::matrix::Point;

pub const MAX_PATH_LENGTH: usize = 1_000_000;
pub const MAX_SEGMENTS: usize = 10_000;
pub const MAX_CONTOURS: usize = 512;
pub const MAX_MOTION_PATH_POINTS: usize = 64;

const MAX_STORED_COORDINATE: f64 = 1_000_000.0;
const MAX_FLATTEN_DEPTH: usize = 12;
const FLATTEN_RELATIVE_TOLERANCE: f64 = 1e-6;
const FLATTEN_ABSOLUTE_TOLERANCE: f64 = 1e-4;
const MOTION_EPSILON: f64 = 1e-12;
const TRIM_LENGTH_STEPS: usize = 32;

/// A cubic Bezier segment from the contour's current point through `c1` and `c2` to `end`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CubicSegment {
    pub c1: [f64; 2],
    pub c2: [f64; 2],
    pub end: [f64; 2],
}

/// A single subpath contour normalized to cubic Bezier segments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contour {
    pub start: [f64; 2],
    pub segments: Vec<CubicSegment>,
    pub closed: bool,
}

#[derive(Debug, Clone)]
enum PathToken<'a> {
    Command(char),
    Number { value: f64, raw: &'a str },
}

fn parse_number_prefix(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let start_digits = i;
    while i < len && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let has_int = i > start_digits;
    let mut has_frac = false;
    if i < len && bytes[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        has_frac = i > frac_start;
    }
    if !has_int && !has_frac {
        return None;
    }
    if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
        let exp_start = i;
        i += 1;
        if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let digit_start = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == digit_start {
            i = exp_start;
        }
    }
    Some(&s[..i])
}

fn tokenize_path(d: &str) -> Result<Vec<PathToken<'_>>, GeomError> {
    if d.len() > MAX_PATH_LENGTH {
        return Err(GeomError::InvalidPath("Path data is too long.".to_string()));
    }
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut previous_was_number = false;
    let bytes = d.as_bytes();

    while index < d.len() {
        while index < d.len() {
            let ch = d[index..].chars().next().unwrap();
            if ch.is_whitespace() {
                index += ch.len_utf8();
            } else {
                break;
            }
        }
        if index >= d.len() {
            break;
        }

        let mut comma = false;
        if bytes[index] == b',' {
            if !previous_was_number {
                return Err(GeomError::InvalidPath(
                    "Unexpected comma in path data.".to_string(),
                ));
            }
            comma = true;
            index += 1;
            while index < d.len() {
                let ch = d[index..].chars().next().unwrap();
                if ch.is_whitespace() {
                    index += ch.len_utf8();
                } else {
                    break;
                }
            }
            if index >= d.len() || bytes[index] == b',' {
                return Err(GeomError::InvalidPath(
                    "Unexpected comma in path data.".to_string(),
                ));
            }
        }

        let b = bytes[index];
        if b.is_ascii_alphabetic() {
            if comma {
                return Err(GeomError::InvalidPath(
                    "A comma must separate path numbers.".to_string(),
                ));
            }
            tokens.push(PathToken::Command(b as char));
            previous_was_number = false;
            index += 1;
            continue;
        }

        if let Some(raw) = parse_number_prefix(&d[index..]) {
            let value: f64 = raw.parse().map_err(|_| {
                GeomError::InvalidPath(format!("Invalid path data near character {index}."))
            })?;
            if !value.is_finite() {
                return Err(GeomError::InvalidPath(
                    "Path coordinates must be finite.".to_string(),
                ));
            }
            tokens.push(PathToken::Number { value, raw });
            previous_was_number = true;
            index += raw.len();
        } else {
            return Err(GeomError::InvalidPath(format!(
                "Invalid path data near character {index}."
            )));
        }
    }

    Ok(tokens)
}

fn read_arc_group(
    tokens: &[PathToken<'_>],
    start_index: usize,
) -> Result<([f64; 7], usize), GeomError> {
    let mut index = start_index;
    let read_number = |idx: &mut usize| -> Result<(f64, &str), GeomError> {
        match tokens.get(*idx) {
            Some(PathToken::Number { value, raw }) => {
                *idx += 1;
                Ok((*value, *raw))
            }
            _ => Err(GeomError::InvalidPath("Incomplete A command.".to_string())),
        }
    };

    let (rx, _) = read_number(&mut index)?;
    let (ry, _) = read_number(&mut index)?;
    let (rotation, _) = read_number(&mut index)?;
    let (_, mut raw) = read_number(&mut index)?;
    let mut flags = [0.0_f64; 2];

    let take_flag = |r: &mut &str| -> Result<f64, GeomError> {
        let first = r.as_bytes().first().copied();
        match first {
            Some(b'0') => {
                *r = &r[1..];
                Ok(0.0)
            }
            Some(b'1') => {
                *r = &r[1..];
                Ok(1.0)
            }
            _ => Err(GeomError::InvalidPath(
                "Arc flags must be 0 or 1.".to_string(),
            )),
        }
    };

    flags[0] = take_flag(&mut raw)?;
    if matches!(raw.as_bytes().first(), Some(b'0' | b'1')) {
        flags[1] = take_flag(&mut raw)?;
    } else {
        if !raw.is_empty() {
            return Err(GeomError::InvalidPath(
                "Arc flags must be 0 or 1.".to_string(),
            ));
        }
        let (_, next_raw) = read_number(&mut index)?;
        raw = next_raw;
        flags[1] = take_flag(&mut raw)?;
    }

    let x = if !raw.is_empty() {
        let matched = parse_number_prefix(raw)
            .filter(|m| m.len() == raw.len())
            .ok_or_else(|| GeomError::InvalidPath("Incomplete A command.".to_string()))?;
        let val: f64 = matched
            .parse()
            .map_err(|_| GeomError::InvalidPath("Incomplete A command.".to_string()))?;
        if !val.is_finite() {
            return Err(GeomError::InvalidPath(
                "Path coordinates must be finite.".to_string(),
            ));
        }
        val
    } else {
        read_number(&mut index)?.0
    };
    let (y, _) = read_number(&mut index)?;

    Ok(([rx, ry, rotation, flags[0], flags[1], x, y], index))
}

#[inline]
fn add2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

#[inline]
fn sub2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

#[inline]
fn scale2(a: [f64; 2], s: f64) -> [f64; 2] {
    [a[0] * s, a[1] * s]
}

#[inline]
fn assert_finite_pt(p: [f64; 2]) -> Result<(), GeomError> {
    if !p[0].is_finite() || !p[1].is_finite() {
        return Err(GeomError::InvalidPath(
            "Path coordinates are outside the supported numeric range.".to_string(),
        ));
    }
    Ok(())
}

/// Converts a straight line segment to a canonical cubic Bezier segment.
#[inline]
pub fn line_segment(from: [f64; 2], to: [f64; 2]) -> CubicSegment {
    let delta = sub2(to, from);
    CubicSegment {
        c1: add2(from, scale2(delta, 1.0 / 3.0)),
        c2: add2(from, scale2(delta, 2.0 / 3.0)),
        end: to,
    }
}

#[inline]
fn cubic_from_quadratic(from: [f64; 2], control: [f64; 2], end: [f64; 2]) -> CubicSegment {
    CubicSegment {
        c1: add2(from, scale2(sub2(control, from), 2.0 / 3.0)),
        c2: add2(end, scale2(sub2(control, end), 2.0 / 3.0)),
        end,
    }
}

#[inline]
fn ellipse_point(
    center: [f64; 2],
    rx: f64,
    ry: f64,
    cos_phi: f64,
    sin_phi: f64,
    angle: f64,
) -> [f64; 2] {
    let cos_a = angle.cos();
    let sin_a = angle.sin();
    [
        center[0] + rx * cos_phi * cos_a - ry * sin_phi * sin_a,
        center[1] + rx * sin_phi * cos_a + ry * cos_phi * sin_a,
    ]
}

#[inline]
fn ellipse_derivative(rx: f64, ry: f64, cos_phi: f64, sin_phi: f64, angle: f64) -> [f64; 2] {
    let cos_a = angle.cos();
    let sin_a = angle.sin();
    [
        -rx * cos_phi * sin_a - ry * sin_phi * cos_a,
        -rx * sin_phi * sin_a + ry * cos_phi * cos_a,
    ]
}

fn arc_segments(
    from: [f64; 2],
    rx_value: f64,
    ry_value: f64,
    rotation: f64,
    large_arc: bool,
    sweep: bool,
    to: [f64; 2],
) -> Result<Vec<CubicSegment>, GeomError> {
    let mut rx = rx_value.abs();
    let mut ry = ry_value.abs();
    if rx == 0.0 || ry == 0.0 {
        return Ok(vec![line_segment(from, to)]);
    }
    if from[0] == to[0] && from[1] == to[1] {
        return Ok(Vec::new());
    }

    let phi = (rotation % 360.0) * std::f64::consts::PI / 180.0;
    let cos_phi = phi.cos();
    let sin_phi = phi.sin();
    let half = [(from[0] - to[0]) / 2.0, (from[1] - to[1]) / 2.0];
    let x1 = cos_phi * half[0] + sin_phi * half[1];
    let y1 = -sin_phi * half[0] + cos_phi * half[1];
    let mut rx2 = rx * rx;
    let mut ry2 = ry * ry;
    let x12 = x1 * x1;
    let y12 = y1 * y1;
    let radius_check = x12 / rx2 + y12 / ry2;
    if !radius_check.is_finite() {
        return Err(GeomError::InvalidPath(
            "Arc coordinates are too large to convert safely.".to_string(),
        ));
    }
    if radius_check > 1.0 {
        let multiplier = radius_check.sqrt();
        rx *= multiplier;
        ry *= multiplier;
        rx2 = rx * rx;
        ry2 = ry * ry;
    }

    let denominator = rx2 * y12 + ry2 * x12;
    let numerator = (rx2 * ry2 - rx2 * y12 - ry2 * x12).max(0.0);
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let factor = if denominator == 0.0 {
        0.0
    } else {
        sign * (numerator / denominator).sqrt()
    };
    let cx_prime = (factor * rx * y1) / ry;
    let cy_prime = (-factor * ry * x1) / rx;
    let center = [
        cos_phi * cx_prime - sin_phi * cy_prime + (from[0] + to[0]) / 2.0,
        sin_phi * cx_prime + cos_phi * cy_prime + (from[1] + to[1]) / 2.0,
    ];
    let unit_start = [(x1 - cx_prime) / rx, (y1 - cy_prime) / ry];
    let unit_end = [(-x1 - cx_prime) / rx, (-y1 - cy_prime) / ry];
    let start_angle = unit_start[1].atan2(unit_start[0]);
    let mut delta = (unit_start[0] * unit_end[1] - unit_start[1] * unit_end[0])
        .atan2(unit_start[0] * unit_end[0] + unit_start[1] * unit_end[1]);
    if !sweep && delta > 0.0 {
        delta -= std::f64::consts::TAU;
    }
    if sweep && delta < 0.0 {
        delta += std::f64::consts::TAU;
    }

    let count = ((delta.abs() / (std::f64::consts::FRAC_PI_2)).ceil() as usize).max(1);
    let step = delta / (count as f64);
    let mut result = Vec::with_capacity(count);
    for i in 0..count {
        let a0 = start_angle + step * (i as f64);
        let a1 = a0 + step;
        let alpha = (4.0 / 3.0) * ((a1 - a0) / 4.0).tan();
        let p0 = ellipse_point(center, rx, ry, cos_phi, sin_phi, a0);
        let p1 = ellipse_point(center, rx, ry, cos_phi, sin_phi, a1);
        let seg = CubicSegment {
            c1: add2(
                p0,
                scale2(ellipse_derivative(rx, ry, cos_phi, sin_phi, a0), alpha),
            ),
            c2: sub2(
                p1,
                scale2(ellipse_derivative(rx, ry, cos_phi, sin_phi, a1), alpha),
            ),
            end: if i == count - 1 { to } else { p1 },
        };
        if !seg.c1[0].is_finite()
            || !seg.c1[1].is_finite()
            || !seg.c2[0].is_finite()
            || !seg.c2[1].is_finite()
            || !seg.end[0].is_finite()
            || !seg.end[1].is_finite()
        {
            return Err(GeomError::InvalidPath(
                "Arc coordinates are too large to convert safely.".to_string(),
            ));
        }
        result.push(seg);
    }
    Ok(result)
}

fn arg_count(upper: char) -> Option<usize> {
    match upper {
        'M' | 'L' | 'T' => Some(2),
        'H' | 'V' => Some(1),
        'C' => Some(6),
        'S' | 'Q' => Some(4),
        'A' => Some(7),
        _ => None,
    }
}

/// Parses SVG path `d` data and converts every drawable command to cubic Bezier contours.
///
/// Matches `engine/vectorPath.js` `parsePath`.
pub fn parse_path(d: &str) -> Result<Vec<Contour>, GeomError> {
    let tokens = tokenize_path(d)?;
    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    let mut contours: Vec<Contour> = Vec::new();
    let mut active_contour_idx: Option<usize> = None;
    let mut current = [0.0_f64, 0.0];
    let mut previous_cubic_control: Option<[f64; 2]> = None;
    let mut previous_quadratic_control: Option<[f64; 2]> = None;
    let mut previous_command: Option<char> = None;
    let mut active_command: Option<char> = None;
    let mut segment_count: usize = 0;
    let mut token_index: usize = 0;

    let append_segment = |contours: &mut Vec<Contour>,
                          active_idx: Option<usize>,
                          current: &mut [f64; 2],
                          seg_count: &mut usize,
                          segment: CubicSegment|
     -> Result<(), GeomError> {
        let idx = active_idx.ok_or_else(|| {
            GeomError::InvalidPath("A move command must start each path contour.".to_string())
        })?;
        assert_finite_pt(segment.c1)?;
        assert_finite_pt(segment.c2)?;
        assert_finite_pt(segment.end)?;
        contours[idx].segments.push(segment);
        *current = segment.end;
        *seg_count += 1;
        if *seg_count > MAX_SEGMENTS {
            return Err(GeomError::InvalidPath(
                "Path has too many segments.".to_string(),
            ));
        }
        Ok(())
    };

    while token_index < tokens.len() {
        match tokens[token_index] {
            PathToken::Command(cmd) => {
                active_command = Some(cmd);
                token_index += 1;
            }
            PathToken::Number { .. } => {
                if active_command.is_none() {
                    return Err(GeomError::InvalidPath(
                        "Path data must begin with a move command.".to_string(),
                    ));
                }
            }
        }

        let cmd = active_command
            .ok_or_else(|| GeomError::InvalidPath("Missing path command.".to_string()))?;
        let upper = cmd.to_ascii_uppercase();
        let relative = cmd != upper;

        if upper == 'Z' {
            if active_contour_idx.is_none() && contours.is_empty() {
                return Err(GeomError::InvalidPath(
                    "Close command requires a preceding move command.".to_string(),
                ));
            }
            if let Some(idx) = active_contour_idx {
                current = contours[idx].start;
                contours[idx].closed = true;
                active_contour_idx = None;
            }
            previous_cubic_control = None;
            previous_quadratic_control = None;
            previous_command = Some('Z');
            active_command = None;
            continue;
        }

        let argument_count = arg_count(upper)
            .ok_or_else(|| GeomError::InvalidPath(format!("Unsupported path command: {cmd}.")))?;
        let mut groups: usize = 0;
        let mut repeated_command = cmd;

        while token_index < tokens.len() && matches!(tokens[token_index], PathToken::Number { .. })
        {
            let values: [f64; 7] = if upper == 'A' {
                let (vals, next_idx) = read_arc_group(&tokens, token_index)?;
                token_index = next_idx;
                vals
            } else {
                if token_index + argument_count > tokens.len() {
                    return Err(GeomError::InvalidPath(format!("Incomplete {cmd} command.")));
                }
                let mut vals = [0.0_f64; 7];
                for slot in vals.iter_mut().take(argument_count) {
                    match tokens[token_index] {
                        PathToken::Number { value, .. } => {
                            *slot = value;
                            token_index += 1;
                        }
                        PathToken::Command(_) => {
                            return Err(GeomError::InvalidPath(format!(
                                "Incomplete {cmd} command."
                            )));
                        }
                    }
                }
                vals
            };
            groups += 1;

            let absolute_point = |x: f64, y: f64, cur: [f64; 2]| -> Result<[f64; 2], GeomError> {
                let pt = if relative {
                    [cur[0] + x, cur[1] + y]
                } else {
                    [x, y]
                };
                assert_finite_pt(pt)?;
                Ok(pt)
            };

            if upper == 'M' {
                let pt = absolute_point(values[0], values[1], current)?;
                if groups == 1 {
                    if contours.len() >= MAX_CONTOURS {
                        return Err(GeomError::InvalidPath(
                            "Path has too many contours.".to_string(),
                        ));
                    }
                    contours.push(Contour {
                        start: pt,
                        segments: Vec::new(),
                        closed: false,
                    });
                    active_contour_idx = Some(contours.len() - 1);
                    current = pt;
                    repeated_command = if relative { 'l' } else { 'L' };
                } else {
                    let seg = line_segment(current, pt);
                    append_segment(
                        &mut contours,
                        active_contour_idx,
                        &mut current,
                        &mut segment_count,
                        seg,
                    )?;
                }
                previous_cubic_control = None;
                previous_quadratic_control = None;
                previous_command = Some(if groups == 1 { 'M' } else { 'L' });
                continue;
            }

            if active_contour_idx.is_none() {
                if previous_command != Some('Z') {
                    return Err(GeomError::InvalidPath(
                        "A move command must start each path contour.".to_string(),
                    ));
                }
                if contours.len() >= MAX_CONTOURS {
                    return Err(GeomError::InvalidPath(
                        "Path has too many contours.".to_string(),
                    ));
                }
                contours.push(Contour {
                    start: current,
                    segments: Vec::new(),
                    closed: false,
                });
                active_contour_idx = Some(contours.len() - 1);
            }

            match upper {
                'L' => {
                    let end = absolute_point(values[0], values[1], current)?;
                    let seg = line_segment(current, end);
                    append_segment(
                        &mut contours,
                        active_contour_idx,
                        &mut current,
                        &mut segment_count,
                        seg,
                    )?;
                    previous_cubic_control = None;
                    previous_quadratic_control = None;
                    previous_command = Some('L');
                }
                'H' => {
                    let end = [
                        if relative {
                            current[0] + values[0]
                        } else {
                            values[0]
                        },
                        current[1],
                    ];
                    let seg = line_segment(current, end);
                    append_segment(
                        &mut contours,
                        active_contour_idx,
                        &mut current,
                        &mut segment_count,
                        seg,
                    )?;
                    previous_cubic_control = None;
                    previous_quadratic_control = None;
                    previous_command = Some('H');
                }
                'V' => {
                    let end = [
                        current[0],
                        if relative {
                            current[1] + values[0]
                        } else {
                            values[0]
                        },
                    ];
                    let seg = line_segment(current, end);
                    append_segment(
                        &mut contours,
                        active_contour_idx,
                        &mut current,
                        &mut segment_count,
                        seg,
                    )?;
                    previous_cubic_control = None;
                    previous_quadratic_control = None;
                    previous_command = Some('V');
                }
                'C' => {
                    let c1 = absolute_point(values[0], values[1], current)?;
                    let c2 = absolute_point(values[2], values[3], current)?;
                    let end = absolute_point(values[4], values[5], current)?;
                    append_segment(
                        &mut contours,
                        active_contour_idx,
                        &mut current,
                        &mut segment_count,
                        CubicSegment { c1, c2, end },
                    )?;
                    previous_cubic_control = Some(c2);
                    previous_quadratic_control = None;
                    previous_command = Some('C');
                }
                'S' => {
                    let c1 = if matches!(previous_command, Some('C' | 'S')) {
                        let prev = previous_cubic_control.unwrap_or(current);
                        [2.0 * current[0] - prev[0], 2.0 * current[1] - prev[1]]
                    } else {
                        current
                    };
                    let c2 = absolute_point(values[0], values[1], current)?;
                    let end = absolute_point(values[2], values[3], current)?;
                    append_segment(
                        &mut contours,
                        active_contour_idx,
                        &mut current,
                        &mut segment_count,
                        CubicSegment { c1, c2, end },
                    )?;
                    previous_cubic_control = Some(c2);
                    previous_quadratic_control = None;
                    previous_command = Some('S');
                }
                'Q' => {
                    let control = absolute_point(values[0], values[1], current)?;
                    let end = absolute_point(values[2], values[3], current)?;
                    let seg = cubic_from_quadratic(current, control, end);
                    append_segment(
                        &mut contours,
                        active_contour_idx,
                        &mut current,
                        &mut segment_count,
                        seg,
                    )?;
                    previous_cubic_control = None;
                    previous_quadratic_control = Some(control);
                    previous_command = Some('Q');
                }
                'T' => {
                    let control = if matches!(previous_command, Some('Q' | 'T')) {
                        let prev = previous_quadratic_control.unwrap_or(current);
                        [2.0 * current[0] - prev[0], 2.0 * current[1] - prev[1]]
                    } else {
                        current
                    };
                    let end = absolute_point(values[0], values[1], current)?;
                    let seg = cubic_from_quadratic(current, control, end);
                    append_segment(
                        &mut contours,
                        active_contour_idx,
                        &mut current,
                        &mut segment_count,
                        seg,
                    )?;
                    previous_cubic_control = None;
                    previous_quadratic_control = Some(control);
                    previous_command = Some('T');
                }
                'A' => {
                    let large_arc = values[3];
                    let sweep = values[4];
                    if (large_arc != 0.0 && large_arc != 1.0) || (sweep != 0.0 && sweep != 1.0) {
                        return Err(GeomError::InvalidPath(
                            "Arc flags must be 0 or 1.".to_string(),
                        ));
                    }
                    let end = absolute_point(values[5], values[6], current)?;
                    let segs = arc_segments(
                        current,
                        values[0],
                        values[1],
                        values[2],
                        large_arc == 1.0,
                        sweep == 1.0,
                        end,
                    )?;
                    for seg in segs {
                        append_segment(
                            &mut contours,
                            active_contour_idx,
                            &mut current,
                            &mut segment_count,
                            seg,
                        )?;
                    }
                    previous_cubic_control = None;
                    previous_quadratic_control = None;
                    previous_command = Some('A');
                }
                _ => {
                    return Err(GeomError::InvalidPath(format!(
                        "Unsupported path command: {cmd}."
                    )));
                }
            }
        }

        if groups == 0 {
            return Err(GeomError::InvalidPath(format!(
                "Command {cmd} needs coordinates."
            )));
        }
        active_command = Some(repeated_command);
    }

    Ok(contours)
}

/// Formats a finite coordinate number for SVG output, serializing `-0.0` as `"0"`.
pub fn format_number(value: f64) -> Result<String, GeomError> {
    if !value.is_finite() {
        return Err(GeomError::InvalidPath(
            "Path coordinates must be finite.".to_string(),
        ));
    }
    if value == 0.0 {
        return Ok("0".to_string());
    }
    Ok(format!("{value}"))
}

/// Serializes cubic contours into canonical `M ... C ... Z` SVG path data.
pub fn serialize_path(contours: &[Contour]) -> Result<String, GeomError> {
    if contours.len() > MAX_CONTOURS {
        return Err(GeomError::InvalidPath(
            "Path has too many contours.".to_string(),
        ));
    }
    let mut total_segments: usize = 0;
    let mut commands = Vec::with_capacity(contours.len());
    for contour in contours {
        total_segments += contour.segments.len();
        if total_segments > MAX_SEGMENTS {
            return Err(GeomError::InvalidPath(
                "Path has too many segments.".to_string(),
            ));
        }
        let mut pieces = Vec::with_capacity(contour.segments.len() + 2);
        pieces.push(format!(
            "M{} {}",
            format_number(contour.start[0])?,
            format_number(contour.start[1])?
        ));
        for seg in &contour.segments {
            pieces.push(format!(
                "C{} {} {} {} {} {}",
                format_number(seg.c1[0])?,
                format_number(seg.c1[1])?,
                format_number(seg.c2[0])?,
                format_number(seg.c2[1])?,
                format_number(seg.end[0])?,
                format_number(seg.end[1])?,
            ));
        }
        if contour.closed {
            pieces.push("Z".to_string());
        }
        commands.push(pieces.join(" "));
    }
    let output = commands.join(" ");
    if output.len() > MAX_PATH_LENGTH {
        return Err(GeomError::InvalidPath(
            "Serialized path is too long.".to_string(),
        ));
    }
    Ok(output)
}

#[inline]
pub(crate) fn cubic_value(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let inv = 1.0 - t;
    inv * inv * inv * p0 + 3.0 * inv * inv * t * p1 + 3.0 * inv * t * t * p2 + t * t * t * p3
}

fn cubic_extrema(p0: f64, p1: f64, p2: f64, p3: f64) -> ([f64; 2], usize) {
    let a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
    let b = 2.0 * (p0 - 2.0 * p1 + p2);
    let c = p1 - p0;
    let mut out = [0.0; 2];
    let mut len = 0;
    if a == 0.0 {
        if b != 0.0 {
            let t = -c / b;
            if t.is_finite() && t > 0.0 && t < 1.0 {
                out[len] = t;
                len += 1;
            }
        }
        return (out, len);
    }
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return (out, 0);
    }
    let root = disc.sqrt();
    for t in [(-b + root) / (2.0 * a), (-b - root) / (2.0 * a)] {
        if t.is_finite() && t > 0.0 && t < 1.0 {
            out[len] = t;
            len += 1;
        }
    }
    (out, len)
}

/// Computes the exact axis-aligned bounds of cubic contours.
pub fn contour_bounds(contours: &[Contour]) -> Result<BoundingBox, GeomError> {
    if contours.is_empty() {
        return Ok(BoundingBox::ZERO);
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    let mut include = |x: f64, y: f64| {
        if x < min_x {
            min_x = x;
        }
        if y < min_y {
            min_y = y;
        }
        if x > max_x {
            max_x = x;
        }
        if y > max_y {
            max_y = y;
        }
    };

    for contour in contours {
        let mut start = contour.start;
        include(start[0], start[1]);
        for seg in &contour.segments {
            include(seg.end[0], seg.end[1]);
            let (xs, xlen) = cubic_extrema(start[0], seg.c1[0], seg.c2[0], seg.end[0]);
            for &t in &xs[..xlen] {
                include(
                    cubic_value(start[0], seg.c1[0], seg.c2[0], seg.end[0], t),
                    cubic_value(start[1], seg.c1[1], seg.c2[1], seg.end[1], t),
                );
            }
            let (ys, ylen) = cubic_extrema(start[1], seg.c1[1], seg.c2[1], seg.end[1]);
            for &t in &ys[..ylen] {
                include(
                    cubic_value(start[0], seg.c1[0], seg.c2[0], seg.end[0], t),
                    cubic_value(start[1], seg.c1[1], seg.c2[1], seg.end[1], t),
                );
            }
            start = seg.end;
        }
    }

    let width = max_x - min_x;
    let height = max_y - min_y;
    if !min_x.is_finite()
        || !min_y.is_finite()
        || !max_x.is_finite()
        || !max_y.is_finite()
        || !width.is_finite()
        || !height.is_finite()
    {
        return Err(GeomError::InvalidPath(
            "Path bounds are outside the supported numeric range.".to_string(),
        ));
    }
    Ok(BoundingBox::new(min_x, min_y, width, height))
}

/// Computes the exact axis-aligned bounds of an SVG path string.
pub fn path_bounds(d: &str) -> Result<BoundingBox, GeomError> {
    contour_bounds(&parse_path(d)?)
}

// --- Path resampling & morphing (vectorPath.js) ---

#[inline]
fn midpoint(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] / 2.0 + b[0] / 2.0, a[1] / 2.0 + b[1] / 2.0]
}

fn split_segment_half(start: [f64; 2], seg: CubicSegment) -> (CubicSegment, CubicSegment) {
    let a = midpoint(start, seg.c1);
    let b = midpoint(seg.c1, seg.c2);
    let c = midpoint(seg.c2, seg.end);
    let d = midpoint(a, b);
    let e = midpoint(b, c);
    let center = midpoint(d, e);
    (
        CubicSegment {
            c1: a,
            c2: d,
            end: center,
        },
        CubicSegment {
            c1: e,
            c2: c,
            end: seg.end,
        },
    )
}

fn segment_length_estimate(start: [f64; 2], seg: CubicSegment) -> f64 {
    let dist = |a: [f64; 2], b: [f64; 2]| (b[0] - a[0]).hypot(b[1] - a[1]);
    dist(start, seg.c1) + dist(seg.c1, seg.c2) + dist(seg.c2, seg.end)
}

#[derive(Debug, Clone)]
struct EqualizeNode {
    segment: CubicSegment,
    start: [f64; 2],
    prev: Option<usize>,
    next: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
struct HeapEntry {
    length: f64,
    order: usize,
    node_idx: usize,
}

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.length == other.length && self.order == other.order
    }
}

impl Eq for HeapEntry {}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Larger length first; on tie, smaller order first (matching vectorPath.js heapBefore).
        self.length
            .total_cmp(&other.length)
            .then_with(|| other.order.cmp(&self.order))
    }
}

fn equalize_segments(contour: &mut Contour, target_count: usize) -> Result<(), GeomError> {
    if contour.segments.is_empty() && target_count > 0 {
        contour.segments.push(CubicSegment {
            c1: contour.start,
            c2: contour.start,
            end: contour.start,
        });
    }
    let mut segment_count = contour.segments.len();
    if segment_count >= target_count {
        return Ok(());
    }

    let mut nodes: Vec<EqualizeNode> = Vec::with_capacity(target_count * 2);
    let mut heap = BinaryHeap::with_capacity(target_count);
    let mut head: Option<usize> = None;
    let mut tail: Option<usize> = None;
    let mut order: usize = 0;
    let mut cursor = contour.start;

    for &segment in &contour.segments {
        let idx = nodes.len();
        let len = segment_length_estimate(cursor, segment);
        nodes.push(EqualizeNode {
            segment,
            start: cursor,
            prev: tail,
            next: None,
        });
        if let Some(t) = tail {
            nodes[t].next = Some(idx);
        } else {
            head = Some(idx);
        }
        tail = Some(idx);
        cursor = segment.end;
        heap.push(HeapEntry {
            length: len,
            order,
            node_idx: idx,
        });
        order += 1;
    }

    while segment_count < target_count {
        let entry = heap.pop().ok_or_else(|| {
            GeomError::InvalidPath("Could not match path segment counts.".to_string())
        })?;
        let longest_idx = entry.node_idx;
        let longest_start = nodes[longest_idx].start;
        let longest_seg = nodes[longest_idx].segment;
        let longest_prev = nodes[longest_idx].prev;
        let longest_next = nodes[longest_idx].next;

        let (left, right) = split_segment_half(longest_start, longest_seg);
        let left_idx = nodes.len();
        let right_idx = left_idx + 1;

        nodes.push(EqualizeNode {
            segment: left,
            start: longest_start,
            prev: longest_prev,
            next: Some(right_idx),
        });
        nodes.push(EqualizeNode {
            segment: right,
            start: left.end,
            prev: Some(left_idx),
            next: longest_next,
        });

        if let Some(p) = longest_prev {
            nodes[p].next = Some(left_idx);
        } else {
            head = Some(left_idx);
        }
        if let Some(n) = longest_next {
            nodes[n].prev = Some(right_idx);
        }

        let left_len = segment_length_estimate(longest_start, left);
        heap.push(HeapEntry {
            length: left_len,
            order,
            node_idx: left_idx,
        });
        order += 1;

        let right_len = segment_length_estimate(left.end, right);
        heap.push(HeapEntry {
            length: right_len,
            order,
            node_idx: right_idx,
        });
        order += 1;

        segment_count += 1;
    }

    let mut ordered = Vec::with_capacity(segment_count);
    let mut cur = head;
    while let Some(idx) = cur {
        ordered.push(nodes[idx].segment);
        cur = nodes[idx].next;
    }
    contour.segments = ordered;
    Ok(())
}

/// Subdivides corresponding contours so every contour set shares identical segment counts.
pub fn match_contour_sets(sets: &mut [Vec<Contour>], pad: bool) -> Result<(), GeomError> {
    if sets.is_empty() {
        return Ok(());
    }
    if pad {
        let max_count = sets.iter().map(|c| c.len()).max().unwrap_or(0);
        for index in 0..max_count {
            let owner = sets
                .iter()
                .find_map(|c| c.get(index))
                .map(|c| (c.start, c.closed));
            if let Some((start, closed)) = owner {
                for contours in sets.iter_mut() {
                    if contours.len() <= index {
                        contours.push(Contour {
                            start,
                            segments: Vec::new(),
                            closed,
                        });
                    }
                }
            }
        }
    }

    let ref_len = sets[0].len();
    let ref_closed: Vec<bool> = sets[0].iter().map(|c| c.closed).collect();
    for contours in sets.iter() {
        if contours.len() != ref_len {
            return Err(GeomError::InvalidPath(
                "Paths must have the same number of corresponding contours.".to_string(),
            ));
        }
        for (index, contour) in contours.iter().enumerate() {
            if contour.closed != ref_closed[index] {
                return Err(GeomError::InvalidPath(format!(
                    "Path contour {} must be open in both paths or closed in both paths.",
                    index + 1
                )));
            }
        }
    }

    for index in 0..ref_len {
        let count = sets
            .iter()
            .map(|c| c[index].segments.len())
            .max()
            .unwrap_or(0);
        for contours in sets.iter_mut() {
            equalize_segments(&mut contours[index], count)?;
        }
    }
    Ok(())
}

/// Parses and matches multiple SVG paths contour by contour.
pub fn match_path_contours(paths: &[&str], pad: bool) -> Result<Vec<Vec<Contour>>, GeomError> {
    let mut sets = Vec::with_capacity(paths.len());
    for p in paths {
        sets.push(parse_path(p)?);
    }
    match_contour_sets(&mut sets, pad)?;
    Ok(sets)
}

#[inline]
fn lerp_pt2(a: [f64; 2], b: [f64; 2], progress: f64) -> [f64; 2] {
    [
        a[0] + (b[0] - a[0]) * progress,
        a[1] + (b[1] - a[1]) * progress,
    ]
}

/// Interpolates between two SVG path strings at `progress`, matching `vectorPath.js` `interpolatePath`.
pub fn interpolate_path(from: &str, to: &str, progress: f64) -> Result<String, GeomError> {
    if !progress.is_finite() {
        return Err(GeomError::InvalidPath(
            "Path progress must be finite.".to_string(),
        ));
    }
    let left = parse_path(from)?;
    let right = parse_path(to)?;
    if progress <= 0.0 {
        return Ok(from.to_string());
    }
    if progress >= 1.0 {
        return Ok(to.to_string());
    }
    let mut sets = vec![left, right];
    match_contour_sets(&mut sets, true)?;
    let right = sets.pop().unwrap();
    let left = sets.pop().unwrap();

    let mixed: Vec<Contour> = left
        .iter()
        .zip(right.iter())
        .map(|(a, b)| Contour {
            start: lerp_pt2(a.start, b.start, progress),
            closed: a.closed,
            segments: a
                .segments
                .iter()
                .zip(b.segments.iter())
                .map(|(sa, sb)| CubicSegment {
                    c1: lerp_pt2(sa.c1, sb.c1, progress),
                    c2: lerp_pt2(sa.c2, sb.c2, progress),
                    end: lerp_pt2(sa.end, sb.end, progress),
                })
                .collect(),
        })
        .collect();
    serialize_path(&mixed)
}

// --- Stroke Trim (strokeTrim.js) ---

/// Trim and dash settings matching `strokeTrim.js` `trimOf`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrokeTrim {
    pub start: f64,
    pub end: f64,
    pub offset: f64,
    pub dash: Vec<f64>,
    pub dash_offset: f64,
}

impl Default for StrokeTrim {
    fn default() -> Self {
        Self {
            start: 0.0,
            end: 1.0,
            offset: 0.0,
            dash: Vec::new(),
            dash_offset: 0.0,
        }
    }
}

impl StrokeTrim {
    /// Returns a normalized copy with clamped start/end in `0..=1` and sanitized dash values.
    pub fn normalized(&self) -> Self {
        let start = if self.start.is_finite() {
            self.start.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let end = if self.end.is_finite() {
            self.end.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let offset = if self.offset.is_finite() {
            self.offset
        } else {
            0.0
        };
        let dash_clean: Vec<f64> = self
            .dash
            .iter()
            .map(|&v| if v.is_finite() { v.max(0.0) } else { 0.0 })
            .collect();
        let dash = if dash_clean.iter().sum::<f64>() > 0.0 {
            dash_clean
        } else {
            Vec::new()
        };
        let dash_offset = if self.dash_offset.is_finite() {
            self.dash_offset
        } else {
            0.0
        };
        Self {
            start,
            end,
            offset,
            dash,
            dash_offset,
        }
    }

    pub fn is_trimmed(&self) -> bool {
        let t = self.normalized();
        (t.end - t.start).abs() < 1.0
    }

    pub fn has_stroke_pattern(&self) -> bool {
        let t = self.normalized();
        (t.end - t.start).abs() < 1.0 || !t.dash.is_empty()
    }
}

/// Measured contour path data and length in pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct ContourLength {
    pub d: String,
    pub length: f64,
}

/// Result of `trim_dash`: dash array lengths and dash offset.
#[derive(Debug, Clone, PartialEq)]
pub struct TrimDashResult {
    pub array: Vec<f64>,
    pub offset: f64,
}

fn cubic_arc_length(p0: [f64; 2], c1: [f64; 2], c2: [f64; 2], p3: [f64; 2]) -> f64 {
    let mut length = 0.0;
    let mut px = p0[0];
    let mut py = p0[1];
    for step in 1..=TRIM_LENGTH_STEPS {
        let t = (step as f64) / (TRIM_LENGTH_STEPS as f64);
        let x = cubic_value(p0[0], c1[0], c2[0], p3[0], t);
        let y = cubic_value(p0[1], c1[1], c2[1], p3[1], t);
        length += (x - px).hypot(y - py);
        px = x;
        py = y;
    }
    length
}

/// Measures each contour of an SVG path string, matching `strokeTrim.js` `contourLengths`.
pub fn contour_lengths(d: &str) -> Result<Vec<ContourLength>, GeomError> {
    let contours = parse_path(d)?;
    let mut measured = Vec::with_capacity(contours.len());
    for contour in &contours {
        let mut length = 0.0;
        let mut pt = contour.start;
        for seg in &contour.segments {
            length += cubic_arc_length(pt, seg.c1, seg.c2, seg.end);
            pt = seg.end;
        }
        if contour.closed {
            length += (contour.start[0] - pt[0]).hypot(contour.start[1] - pt[1]);
        }
        measured.push(length);
    }
    if contours.len() == 1 {
        return Ok(vec![ContourLength {
            d: d.to_string(),
            length: measured[0],
        }]);
    }
    let mut out = Vec::with_capacity(contours.len());
    for (contour, len) in contours.into_iter().zip(measured) {
        out.push(ContourLength {
            d: serialize_path(&[contour])?,
            length: len,
        });
    }
    Ok(out)
}

/// Kept `[from, to]` intervals in pixels along a contour of `length`, matching `strokeTrim.js` `trimIntervals`.
pub fn trim_intervals(length: f64, trim: &StrokeTrim) -> Vec<(f64, f64)> {
    let t = trim.normalized();
    let low = t.start.min(t.end);
    let span = (t.end - t.start).abs();
    if span >= 1.0 {
        return vec![(0.0, length)];
    }
    if span <= 0.0 || length <= 0.0 {
        return Vec::new();
    }
    let wrapped = (((low + t.offset) % 1.0) + 1.0) % 1.0;
    let from = wrapped * length;
    let to = from + span * length;
    if to <= length {
        vec![(from, to)]
    } else {
        let mut out = Vec::new();
        if length > from {
            out.push((from, length));
        }
        if to - length > 0.0 {
            out.push((0.0, to - length));
        }
        out
    }
}

fn dash_intervals(length: f64, dash: &[f64], dash_offset: f64) -> Vec<(f64, f64)> {
    let mut pattern = Vec::with_capacity(if dash.len() % 2 == 1 {
        dash.len() * 2
    } else {
        dash.len()
    });
    pattern.extend_from_slice(dash);
    if dash.len() % 2 == 1 {
        pattern.extend_from_slice(dash);
    }
    let period: f64 = pattern.iter().sum();
    if period <= 0.0 {
        return Vec::new();
    }
    let mut intervals = Vec::new();
    let mut position = -(((dash_offset % period) + period) % period);
    let mut index = 0;
    let mut count = 0;
    while position < length && count < 20_000 {
        let size = pattern[index];
        if index % 2 == 0 && size > 0.0 {
            let from = position.max(0.0);
            let to = (position + size).min(length);
            if to > from {
                intervals.push((from, to));
            }
        }
        position += size;
        index = (index + 1) % pattern.len();
        count += 1;
    }
    intervals
}

/// Computes the SVG `stroke-dasharray` and `stroke-dashoffset` for a trimmed/dashed contour,
/// matching `strokeTrim.js` `trimDash`.
pub fn trim_dash(length: f64, trim: &StrokeTrim) -> Option<TrimDashResult> {
    let t = trim.normalized();
    let trimmed = (t.end - t.start).abs() < 1.0;
    if !trimmed && t.dash.is_empty() {
        return None;
    }
    if !trimmed {
        return Some(TrimDashResult {
            array: t.dash,
            offset: t.dash_offset,
        });
    }
    let mut kept = trim_intervals(length, &t);
    if !t.dash.is_empty() {
        let mut along = 0.0;
        let mut dashed = Vec::new();
        for (a, b) in kept {
            let seg_len = b - a;
            for (c, d) in dash_intervals(along + seg_len, &t.dash, t.dash_offset) {
                let c_clamped = c.max(along);
                if d > c_clamped {
                    dashed.push((a + c_clamped - along, a + d - along));
                }
            }
            along += seg_len;
        }
        kept = dashed;
    }
    kept.sort_by(|l, r| l.0.total_cmp(&r.0));
    if kept.is_empty() {
        return Some(TrimDashResult {
            array: Vec::new(),
            offset: 0.0,
        });
    }
    let mut array = Vec::new();
    let mut cursor = 0.0;
    for (from, to) in kept {
        if array.is_empty() {
            if from > 0.0 {
                array.push(0.0);
                array.push(from);
            }
        } else {
            array.push(from - cursor);
        }
        array.push(to - from);
        cursor = to;
    }
    array.push(length - cursor + length + 1.0);
    Some(TrimDashResult { array, offset: 0.0 })
}

fn split_cubic_at_t(p0: [f64; 2], seg: CubicSegment, t: f64) -> (CubicSegment, CubicSegment) {
    let a = lerp_pt2(p0, seg.c1, t);
    let b = lerp_pt2(seg.c1, seg.c2, t);
    let c = lerp_pt2(seg.c2, seg.end, t);
    let d = lerp_pt2(a, b, t);
    let e = lerp_pt2(b, c, t);
    let f = lerp_pt2(d, e, t);
    (
        CubicSegment {
            c1: a,
            c2: d,
            end: f,
        },
        CubicSegment {
            c1: e,
            c2: c,
            end: seg.end,
        },
    )
}

fn sub_cubic_range(p0: [f64; 2], seg: CubicSegment, t0: f64, t1: f64) -> ([f64; 2], CubicSegment) {
    let left = if t1 < 1.0 {
        split_cubic_at_t(p0, seg, t1).0
    } else {
        seg
    };
    if t0 <= 0.0 {
        return (p0, left);
    }
    let (head, tail) = split_cubic_at_t(p0, left, (t0 / t1).clamp(0.0, 1.0));
    (head.end, tail)
}

fn segment_t_at_distance(p0: [f64; 2], seg: CubicSegment, dist: f64) -> f64 {
    let mut total = 0.0;
    let mut prev = p0;
    let mut prev_t = 0.0;
    for step in 1..=TRIM_LENGTH_STEPS {
        let t = (step as f64) / (TRIM_LENGTH_STEPS as f64);
        let pt = [
            cubic_value(p0[0], seg.c1[0], seg.c2[0], seg.end[0], t),
            cubic_value(p0[1], seg.c1[1], seg.c2[1], seg.end[1], t),
        ];
        let step_len = (pt[0] - prev[0]).hypot(pt[1] - prev[1]);
        if total + step_len >= dist {
            return if step_len > 0.0 {
                prev_t + ((dist - total) / step_len) * (t - prev_t)
            } else {
                t
            };
        }
        total += step_len;
        prev = pt;
        prev_t = t;
    }
    1.0
}

/// Geometrically trims cubic contours to the intervals defined by `(start, end, offset)`.
pub fn stroke_trim(contours: &[Contour], start: f64, end: f64, offset: f64) -> Vec<Contour> {
    let trim = StrokeTrim {
        start,
        end,
        offset,
        ..Default::default()
    }
    .normalized();
    if !trim.is_trimmed() {
        return contours.to_vec();
    }
    let mut out = Vec::new();
    for contour in contours {
        let mut full_segs: Vec<([f64; 2], CubicSegment, f64)> = Vec::new();
        let mut pt = contour.start;
        let mut total_len = 0.0;
        for &seg in &contour.segments {
            let len = cubic_arc_length(pt, seg.c1, seg.c2, seg.end);
            full_segs.push((pt, seg, len));
            total_len += len;
            pt = seg.end;
        }
        if contour.closed && (contour.start[0] - pt[0]).hypot(contour.start[1] - pt[1]) > 1e-9 {
            let close_seg = line_segment(pt, contour.start);
            let len = (contour.start[0] - pt[0]).hypot(contour.start[1] - pt[1]);
            full_segs.push((pt, close_seg, len));
            total_len += len;
        }
        if total_len <= 0.0 {
            continue;
        }
        for (a, b) in trim_intervals(total_len, &trim) {
            let mut acc = 0.0;
            let mut piece_start: Option<[f64; 2]> = None;
            let mut piece_segs = Vec::new();
            for &(from, seg, len) in &full_segs {
                let seg_end = acc + len;
                if seg_end > a && acc < b && len > 0.0 {
                    let lo = (a - acc).max(0.0);
                    let hi = (b - acc).min(len);
                    let t0 = if lo <= 0.0 {
                        0.0
                    } else {
                        segment_t_at_distance(from, seg, lo)
                    };
                    let t1 = if hi >= len {
                        1.0
                    } else {
                        segment_t_at_distance(from, seg, hi)
                    };
                    if t1 > t0 {
                        let (sub_start, sub_seg) = sub_cubic_range(from, seg, t0, t1);
                        if piece_start.is_none() {
                            piece_start = Some(sub_start);
                        }
                        piece_segs.push(sub_seg);
                    }
                }
                acc = seg_end;
            }
            if let Some(st) = piece_start
                && !piece_segs.is_empty()
            {
                out.push(Contour {
                    start: st,
                    segments: piece_segs,
                    closed: false,
                });
            }
        }
    }
    out
}

// --- Motion Path (motionPath.js) ---

/// An intermediate node along a motion path with incoming/outgoing handle offsets.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MotionPathNode {
    pub x: f64,
    pub y: f64,
    pub handle_in: Point,
    pub handle_out: Point,
}

/// Stored motion path definition matching `motionPath.js`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MotionPath {
    pub points: Vec<MotionPathNode>,
    pub bezier_controls: bool,
    pub align_to_path: bool,
    pub alignment_offset: Option<f64>,
}

impl Default for MotionPath {
    fn default() -> Self {
        Self {
            points: Vec::new(),
            bezier_controls: true,
            align_to_path: false,
            alignment_offset: None,
        }
    }
}

/// A cubic segment in parent coordinates for motion-path evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MotionCubic {
    pub start: Point,
    pub c1: Point,
    pub c2: Point,
    pub end: Point,
}

/// Evaluated position and tangent angle (in degrees) along a motion path.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MotionSample {
    pub x: f64,
    pub y: f64,
    pub angle: f64,
}

fn check_coord(value: f64, label: &str, limit: f64) -> Result<f64, GeomError> {
    if !value.is_finite() {
        return Err(GeomError::InvalidPath(format!(
            "{label} must be a finite number."
        )));
    }
    if value.abs() > limit {
        return Err(GeomError::InvalidRange(format!(
            "{label} is outside the supported range."
        )));
    }
    Ok(value)
}

/// Validates a `MotionPath` against kino's limits.
pub fn validate_motion_path(path: &MotionPath) -> Result<(), GeomError> {
    if path.points.len() > MAX_MOTION_PATH_POINTS {
        return Err(GeomError::InvalidRange(format!(
            "motionPath can have at most {MAX_MOTION_PATH_POINTS} points."
        )));
    }
    for (i, pt) in path.points.iter().enumerate() {
        check_coord(
            pt.x,
            &format!("motionPath.points[{i}].x"),
            MAX_STORED_COORDINATE,
        )?;
        check_coord(
            pt.y,
            &format!("motionPath.points[{i}].y"),
            MAX_STORED_COORDINATE,
        )?;
        check_coord(
            pt.handle_in.x,
            &format!("motionPath.points[{i}].in.x"),
            MAX_STORED_COORDINATE,
        )?;
        check_coord(
            pt.handle_in.y,
            &format!("motionPath.points[{i}].in.y"),
            MAX_STORED_COORDINATE,
        )?;
        check_coord(
            pt.handle_out.x,
            &format!("motionPath.points[{i}].out.x"),
            MAX_STORED_COORDINATE,
        )?;
        check_coord(
            pt.handle_out.y,
            &format!("motionPath.points[{i}].out.y"),
            MAX_STORED_COORDINATE,
        )?;
    }
    if let Some(offset) = path.alignment_offset {
        check_coord(offset, "motionPath.alignmentOffset", 360_000.0)?;
    }
    Ok(())
}

/// Builds cubic segments from `start` through intermediate `path` nodes to `end`,
/// matching `motionPath.js` `motionPathSegments`.
pub fn motion_path_segments(
    start: Point,
    end: Point,
    path: Option<&MotionPath>,
) -> Result<Vec<MotionCubic>, GeomError> {
    check_coord(start.x, "motion start.x", f64::INFINITY)?;
    check_coord(start.y, "motion start.y", f64::INFINITY)?;
    check_coord(end.x, "motion end.x", f64::INFINITY)?;
    check_coord(end.y, "motion end.y", f64::INFINITY)?;

    let default_path = MotionPath::default();
    let checked = path.unwrap_or(&default_path);
    validate_motion_path(checked)?;

    let mut nodes: Vec<(Point, Point, Point)> = Vec::with_capacity(checked.points.len() + 2);
    nodes.push((start, Point::ZERO, Point::ZERO));
    for item in &checked.points {
        nodes.push((Point::new(item.x, item.y), item.handle_in, item.handle_out));
    }
    nodes.push((end, Point::ZERO, Point::ZERO));

    let mut segments = Vec::with_capacity(nodes.len() - 1);
    for index in 0..nodes.len() - 1 {
        let (from_pos, _, from_out) = nodes[index];
        let (to_pos, to_in, _) = nodes[index + 1];
        let (c1, c2) = if !checked.bezier_controls {
            (
                from_pos.lerp(to_pos, 1.0 / 3.0),
                from_pos.lerp(to_pos, 2.0 / 3.0),
            )
        } else {
            let c1 = if index == 0 {
                from_pos.lerp(to_pos, 1.0 / 3.0)
            } else {
                from_pos.add(from_out)
            };
            let c2 = if index + 1 == nodes.len() - 1 {
                to_pos.lerp(from_pos, 1.0 / 3.0)
            } else {
                to_pos.add(to_in)
            };
            (c1, c2)
        };
        segments.push(MotionCubic {
            start: from_pos,
            c1,
            c2,
            end: to_pos,
        });
    }
    Ok(segments)
}

fn motion_cubic_point(seg: MotionCubic, t: f64) -> Point {
    let inv = 1.0 - t;
    let aa = inv * inv * inv;
    let bb = 3.0 * inv * inv * t;
    let cc = 3.0 * inv * t * t;
    let dd = t * t * t;
    Point::new(
        aa * seg.start.x + bb * seg.c1.x + cc * seg.c2.x + dd * seg.end.x,
        aa * seg.start.y + bb * seg.c1.y + cc * seg.c2.y + dd * seg.end.y,
    )
}

fn motion_cubic_derivative(seg: MotionCubic, t: f64) -> Point {
    let inv = 1.0 - t;
    Point::new(
        3.0 * inv * inv * (seg.c1.x - seg.start.x)
            + 6.0 * inv * t * (seg.c2.x - seg.c1.x)
            + 3.0 * t * t * (seg.end.x - seg.c2.x),
        3.0 * inv * inv * (seg.c1.y - seg.start.y)
            + 6.0 * inv * t * (seg.c2.y - seg.c1.y)
            + 3.0 * t * t * (seg.end.y - seg.c2.y),
    )
}

fn split_motion_cubic(seg: MotionCubic) -> (MotionCubic, MotionCubic) {
    let p01 = seg.start.lerp(seg.c1, 0.5);
    let p12 = seg.c1.lerp(seg.c2, 0.5);
    let p23 = seg.c2.lerp(seg.end, 0.5);
    let p012 = p01.lerp(p12, 0.5);
    let p123 = p12.lerp(p23, 0.5);
    let mid = p012.lerp(p123, 0.5);
    (
        MotionCubic {
            start: seg.start,
            c1: p01,
            c2: p012,
            end: mid,
        },
        MotionCubic {
            start: mid,
            c1: p123,
            c2: p23,
            end: seg.end,
        },
    )
}

fn is_motion_flat(seg: MotionCubic, tolerance: f64) -> bool {
    let chord = seg.start.distance(seg.end);
    let polygon = seg.start.distance(seg.c1) + seg.c1.distance(seg.c2) + seg.c2.distance(seg.end);
    let uniform_c1 = seg.start.lerp(seg.end, 1.0 / 3.0);
    let uniform_c2 = seg.start.lerp(seg.end, 2.0 / 3.0);
    polygon - chord <= tolerance
        && seg.c1.distance(uniform_c1) <= tolerance
        && seg.c2.distance(uniform_c2) <= tolerance
}

struct FlatSample {
    t: f64,
    point: Point,
}

fn flatten_motion_segment(seg: MotionCubic) -> Vec<FlatSample> {
    let initial_poly =
        seg.start.distance(seg.c1) + seg.c1.distance(seg.c2) + seg.c2.distance(seg.end);
    let tolerance =
        0.01_f64.min(FLATTEN_ABSOLUTE_TOLERANCE.max(initial_poly * FLATTEN_RELATIVE_TOLERANCE));
    let mut samples = vec![FlatSample {
        t: 0.0,
        point: seg.start,
    }];
    fn visit(
        part: MotionCubic,
        t0: f64,
        t1: f64,
        depth: usize,
        tolerance: f64,
        out: &mut Vec<FlatSample>,
    ) {
        if depth >= MAX_FLATTEN_DEPTH || is_motion_flat(part, tolerance) {
            out.push(FlatSample {
                t: t1,
                point: part.end,
            });
            return;
        }
        let (left, right) = split_motion_cubic(part);
        let mid = (t0 + t1) / 2.0;
        visit(left, t0, mid, depth + 1, tolerance, out);
        visit(right, mid, t1, depth + 1, tolerance, out);
    }
    visit(seg, 0.0, 1.0, 0, tolerance, &mut samples);
    samples
}

fn raw_motion_angle(
    seg: MotionCubic,
    t: f64,
    local_samples: &[FlatSample],
    local_index: usize,
) -> Option<f64> {
    let mut tangent = motion_cubic_derivative(seg, t);
    if tangent.length() <= MOTION_EPSILON {
        let before = local_samples[local_index.saturating_sub(1)].point;
        let after = local_samples[(local_index + 1).min(local_samples.len() - 1)].point;
        tangent = after.sub(before);
    }
    if tangent.length() <= MOTION_EPSILON {
        return None;
    }
    Some(tangent.y.atan2(tangent.x) * 180.0 / std::f64::consts::PI)
}

#[inline]
fn unwrap_angle(angle: f64, reference: f64) -> f64 {
    angle + 360.0 * ((reference - angle) / 360.0).round()
}

struct MeasuredSample {
    segment_index: usize,
    t: f64,
    length: f64,
    angle: f64,
}

struct MotionMeasure {
    segments: Vec<MotionCubic>,
    segment_samples: Vec<Vec<FlatSample>>,
    samples: Vec<MeasuredSample>,
    length: f64,
    start: Point,
    end: Point,
}

fn build_motion_measure(segments: Vec<MotionCubic>) -> Result<MotionMeasure, GeomError> {
    let segment_samples: Vec<Vec<FlatSample>> = segments
        .iter()
        .copied()
        .map(flatten_motion_segment)
        .collect();
    let mut raw_samples: Vec<(usize, f64, Point, f64, Option<f64>)> = Vec::new();
    let mut length = 0.0;
    for (seg_idx, local) in segment_samples.iter().enumerate() {
        for (idx, item) in local.iter().enumerate() {
            if let Some(prev) = raw_samples.last() {
                length += prev.2.distance(item.point);
            }
            let ang = raw_motion_angle(segments[seg_idx], item.t, local, idx);
            raw_samples.push((seg_idx, item.t, item.point, length, ang));
        }
    }

    let mut next_angles = vec![None; raw_samples.len()];
    let mut next_angle = None;
    for i in (0..raw_samples.len()).rev() {
        if raw_samples[i].4.is_some() {
            next_angle = raw_samples[i].4;
        }
        next_angles[i] = next_angle;
    }

    let mut samples = Vec::with_capacity(raw_samples.len());
    let mut prev_angle: Option<f64> = None;
    for (i, (segment_index, t, _point, len, raw_ang)) in raw_samples.into_iter().enumerate() {
        let base_angle = raw_ang.or(prev_angle).or(next_angles[i]).unwrap_or(0.0);
        let angle = match prev_angle {
            None => base_angle,
            Some(prev) => unwrap_angle(base_angle, prev),
        };
        prev_angle = Some(angle);
        samples.push(MeasuredSample {
            segment_index,
            t,
            length: len,
            angle,
        });
    }

    if !length.is_finite() {
        return Err(GeomError::InvalidRange(
            "motion path length is outside the supported numeric range.".to_string(),
        ));
    }

    let start = segments[0].start;
    let end = segments.last().unwrap().end;
    Ok(MotionMeasure {
        segments,
        segment_samples,
        samples,
        length,
        start,
        end,
    })
}

fn angle_at_segment_t(
    measure: &MotionMeasure,
    segment_index: usize,
    t: f64,
    reference: Option<f64>,
) -> f64 {
    let seg = measure.segments[segment_index];
    let mut tangent = motion_cubic_derivative(seg, t);
    if tangent.length() <= MOTION_EPSILON {
        let local = &measure.segment_samples[segment_index];
        let mut nearest = 0;
        for i in 1..local.len() {
            if (local[i].t - t).abs() < (local[nearest].t - t).abs() {
                nearest = i;
            }
        }
        let before = local[nearest.saturating_sub(1)].point;
        let after = local[(nearest + 1).min(local.len() - 1)].point;
        tangent = after.sub(before);
    }
    if tangent.length() <= MOTION_EPSILON {
        return reference.unwrap_or(0.0);
    }
    let angle = tangent.y.atan2(tangent.x) * 180.0 / std::f64::consts::PI;
    match reference {
        None => angle,
        Some(r) => unwrap_angle(angle, r),
    }
}

fn evaluate_measure(measure: &MotionMeasure, progress: f64) -> MotionSample {
    if measure.length <= MOTION_EPSILON {
        return MotionSample {
            x: measure.start.x,
            y: measure.start.y,
            angle: 0.0,
        };
    }
    let start_angle = measure.samples.first().map(|s| s.angle).unwrap_or(0.0);
    let end_angle = measure
        .samples
        .last()
        .map(|s| s.angle)
        .unwrap_or(start_angle);
    if progress == 0.0 {
        return MotionSample {
            x: measure.start.x,
            y: measure.start.y,
            angle: start_angle,
        };
    }
    if progress == 1.0 {
        return MotionSample {
            x: measure.end.x,
            y: measure.end.y,
            angle: end_angle,
        };
    }
    if progress < 0.0 {
        let rad = start_angle.to_radians();
        let pt = measure
            .start
            .add(Point::new(rad.cos(), rad.sin()).scale(progress * measure.length));
        return MotionSample {
            x: pt.x,
            y: pt.y,
            angle: start_angle,
        };
    }
    if progress > 1.0 {
        let rad = end_angle.to_radians();
        let pt = measure
            .end
            .add(Point::new(rad.cos(), rad.sin()).scale((progress - 1.0) * measure.length));
        return MotionSample {
            x: pt.x,
            y: pt.y,
            angle: end_angle,
        };
    }

    let target_length = progress * measure.length;
    for idx in 1..measure.samples.len() {
        let before = &measure.samples[idx - 1];
        let after = &measure.samples[idx];
        let span = after.length - before.length;
        if span <= MOTION_EPSILON || target_length > after.length {
            continue;
        }
        if before.segment_index != after.segment_index {
            continue;
        }
        let amount = ((target_length - before.length) / span).clamp(0.0, 1.0);
        let t = before.t + (after.t - before.t) * amount;
        let reference = before.angle + (after.angle - before.angle) * amount;
        let pt = motion_cubic_point(measure.segments[after.segment_index], t);
        let angle = angle_at_segment_t(measure, after.segment_index, t, Some(reference));
        return MotionSample {
            x: pt.x,
            y: pt.y,
            angle,
        };
    }
    MotionSample {
        x: measure.end.x,
        y: measure.end.y,
        angle: end_angle,
    }
}

/// Evaluates a motion path at `progress` by arc length, preserving easing overshoot.
///
/// Matches `motionPath.js` `motionPathAt`.
pub fn motion_path_at(
    start: Point,
    end: Point,
    path: Option<&MotionPath>,
    progress: f64,
) -> Result<MotionSample, GeomError> {
    check_coord(progress, "motion progress", f64::INFINITY)?;
    let segments = motion_path_segments(start, end, path)?;
    let measure = build_motion_measure(segments)?;
    Ok(evaluate_measure(&measure, progress))
}

/// Maps stored motion path positions and handle vectors separately, matching `motionPath.js` `mapMotionPath`.
pub fn map_motion_path(
    path: &MotionPath,
    map_position: impl Fn(Point) -> Point,
    map_vector: impl Fn(Point) -> Point,
) -> Result<MotionPath, GeomError> {
    validate_motion_path(path)?;
    let points = path
        .points
        .iter()
        .map(|item| {
            let pos = map_position(Point::new(item.x, item.y));
            MotionPathNode {
                x: pos.x,
                y: pos.y,
                handle_in: map_vector(item.handle_in),
                handle_out: map_vector(item.handle_out),
            }
        })
        .collect();
    let mapped = MotionPath {
        points,
        bezier_controls: path.bezier_controls,
        align_to_path: path.align_to_path,
        alignment_offset: path.alignment_offset,
    };
    validate_motion_path(&mapped)?;
    Ok(mapped)
}

/// Converts `kino-geom` cubic contours into a `kurbo::BezPath` for downstream vector/GPU pipelines.
pub fn contours_to_kurbo(contours: &[Contour]) -> kurbo::BezPath {
    let mut bez = kurbo::BezPath::new();
    for contour in contours {
        bez.move_to(kurbo::Point::new(contour.start[0], contour.start[1]));
        for seg in &contour.segments {
            bez.curve_to(
                kurbo::Point::new(seg.c1[0], seg.c1[1]),
                kurbo::Point::new(seg.c2[0], seg.c2[1]),
                kurbo::Point::new(seg.end[0], seg.end[1]),
            );
        }
        if contour.closed {
            bez.close_path();
        }
    }
    bez
}

/// Evaluates point and tangent angle (degrees) at arc-length fraction `t` along parsed SVG contours.
pub fn path_point_and_tangent_at(
    contours: &[Contour],
    t: f64,
) -> Result<Option<MotionSample>, GeomError> {
    check_coord(t, "path progress", f64::INFINITY)?;
    let mut segments = Vec::new();
    for contour in contours {
        let mut pt = Point::from_array(contour.start);
        for seg in &contour.segments {
            segments.push(MotionCubic {
                start: pt,
                c1: Point::from_array(seg.c1),
                c2: Point::from_array(seg.c2),
                end: Point::from_array(seg.end),
            });
            pt = Point::from_array(seg.end);
        }
        if contour.closed {
            let start_pt = Point::from_array(contour.start);
            if pt.distance(start_pt) > 1e-9 {
                let close = line_segment(pt.to_array(), start_pt.to_array());
                segments.push(MotionCubic {
                    start: pt,
                    c1: Point::from_array(close.c1),
                    c2: Point::from_array(close.c2),
                    end: start_pt,
                });
            }
        }
    }
    if segments.is_empty() {
        return Ok(None);
    }
    let measure = build_motion_measure(segments)?;
    Ok(Some(evaluate_measure(&measure, t)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_all_svg_commands_and_arcs() {
        let d = "M0 0 L10 0 H20 V10 C25 10 30 15 30 20 S35 30 40 30 Q45 30 50 25 T60 20 A10 10 0 0170 30 Z";
        let contours = parse_path(d).unwrap();
        assert_eq!(contours.len(), 1);
        assert!(contours[0].closed);
        assert!(contours[0].segments.len() >= 8);
        let serialized = serialize_path(&contours).unwrap();
        assert!(serialized.starts_with("M0 0 C"));
        assert!(serialized.ends_with(" Z"));
    }

    #[test]
    fn format_number_normalizes_negative_zero() {
        assert_eq!(format_number(-0.0).unwrap(), "0");
        assert_eq!(format_number(0.0).unwrap(), "0");
        assert_eq!(format_number(12.5).unwrap(), "12.5");
        assert!(format_number(f64::NAN).is_err());
    }

    #[test]
    fn exact_cubic_bounds_captures_curve_extrema() {
        let b = path_bounds("M0 0 C0 100 100 100 100 0").unwrap();
        assert!((b.x - 0.0).abs() < 1e-6);
        assert!((b.y - 0.0).abs() < 1e-6);
        assert!((b.width - 100.0).abs() < 1e-6);
        assert!((b.height - 75.0).abs() < 1e-6);
    }

    #[test]
    fn interpolate_path_equalizes_and_morphs() {
        let from = "M0 0 L100 0 L100 100 Z";
        let to = "M0 0 L100 0 L100 100 L0 100 Z";
        let mid = interpolate_path(from, to, 0.5).unwrap();
        let contours = parse_path(&mid).unwrap();
        assert_eq!(contours.len(), 1);
        assert_eq!(contours[0].segments.len(), 3);
        assert!((contours[0].segments[0].end[0] - 75.0).abs() < 1e-9);
        assert!((contours[0].segments[1].end[1] - 50.0).abs() < 1e-9);
        assert!((contours[0].segments[2].end[0] - 50.0).abs() < 1e-9);
    }

    #[test]
    fn js_parity_arc_bounds_contour_lengths_trim_and_motion_path() {
        let ab = path_bounds("M10 10 A20 30 45 1 0 60 50").unwrap();
        assert!((ab.x - (-5.675426341286892)).abs() < 1e-9);
        assert!((ab.y - 10.0).abs() < 1e-9);
        assert!((ab.width - 65.6754263412869).abs() < 1e-9);
        assert!((ab.height - 60.68073310493902).abs() < 1e-9);

        let cl = contour_lengths("M0 0 C0 100 100 100 100 0").unwrap();
        assert_eq!(cl.len(), 1);
        assert!((cl[0].length - 199.92329613520477).abs() < 1e-9);

        let td = trim_dash(
            100.0,
            &StrokeTrim {
                start: 0.1,
                end: 0.6,
                offset: 0.7,
                dash: vec![10.0, 5.0],
                dash_offset: 3.0,
            },
        )
        .unwrap();
        let expected_dash = [2.0, 5.0, 10.0, 5.0, 8.0, 50.0, 7.0, 5.0, 8.0, 101.0];
        assert_eq!(td.array.len(), expected_dash.len());
        for (a, b) in td.array.iter().zip(expected_dash.iter()) {
            assert!((a - b).abs() < 1e-9, "{a} != {b}");
        }

        let mp = MotionPath {
            points: vec![MotionPathNode {
                x: 100.0,
                y: -50.0,
                handle_in: Point::new(-30.0, 0.0),
                handle_out: Point::new(30.0, 0.0),
            }],
            bezier_controls: true,
            align_to_path: true,
            alignment_offset: None,
        };
        let sample = motion_path_at(
            Point::new(0.0, 0.0),
            Point::new(200.0, 100.0),
            Some(&mp),
            0.35,
        )
        .unwrap();
        assert!((sample.x - 90.96430217927876).abs() < 1e-9);
        assert!((sample.y - (-49.080243459626494)).abs() < 1e-9);
        assert!((sample.angle - (-11.010037758780738)).abs() < 1e-9);

        let kurbo_path = contours_to_kurbo(&parse_path("M0 0 L10 10 Z").unwrap());
        assert!(!kurbo_path.elements().is_empty());
    }

    #[test]
    fn stroke_trim_intervals_wrap_and_dash() {
        let trim = StrokeTrim {
            start: 0.0,
            end: 0.5,
            offset: 0.75,
            ..Default::default()
        };
        let ivs = trim_intervals(100.0, &trim);
        assert_eq!(ivs, vec![(75.0, 100.0), (0.0, 25.0)]);
        let dash = trim_dash(100.0, &trim).unwrap();
        assert_eq!(dash.offset, 0.0);
        assert_eq!(dash.array[0], 25.0);
        assert_eq!(dash.array[1], 50.0);
        assert_eq!(dash.array[2], 25.0);
    }

    #[test]
    fn motion_path_at_evaluates_arc_length_and_tangent() {
        let start = Point::new(0.0, 0.0);
        let end = Point::new(100.0, 0.0);
        let mid = motion_path_at(start, end, None, 0.5).unwrap();
        assert!((mid.x - 50.0).abs() < 1e-6);
        assert!((mid.y - 0.0).abs() < 1e-6);
        assert!((mid.angle - 0.0).abs() < 1e-6);

        let over = motion_path_at(start, end, None, 1.2).unwrap();
        assert!((over.x - 120.0).abs() < 1e-6);
        assert!((over.y - 0.0).abs() < 1e-6);
    }
}
