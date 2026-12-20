//! All 17 bespoke easing curves, cubic-bezier solver, bounce breakpoints, and bell curve.
//!
//! Ported 1:1 from `engine/easing.js`.

use std::f64::consts::PI;

use kino_schema::{EasingSpec, SpringPhysicsSpec};

use crate::AnimError;

/// Display entry `(id, name)` for each of kino's 17 built-in easings.
pub const EASINGS: [(&str, &str); 17] = [
    ("custom", "Custom"),
    ("smooth", "Smooth"),
    ("natural", "Natural"),
    ("expo-out", "Expo out"),
    ("quart-out", "Quart out"),
    ("in-out", "In and out"),
    ("ease-out", "Slow down"),
    ("ease-in", "Accelerate"),
    ("elastic", "Elastic"),
    ("bounce", "Bounce"),
    ("overshoot", "Overshoot"),
    ("impulse", "Impulse"),
    ("swing", "Swing"),
    ("spring", "Spring"),
    ("back-out", "Back out"),
    ("steps", "Steps"),
    ("linear", "None"),
];

/// Default cubic-bezier control points for `"custom"` easing.
pub const DEFAULT_CUSTOM: [f64; 4] = [0.5, 0.0, 0.5, 1.0];

const EXPO_OUT_CURVE: [f64; 4] = [0.16, 1.0, 0.3, 1.0];
const QUART_OUT_CURVE: [f64; 4] = [0.25, 1.0, 0.5, 1.0];
const IN_OUT_CURVE: [f64; 4] = [0.65, 0.0, 0.35, 1.0];

const ELASTIC_PERIODS: [f64; 3] = [0.63810572, 0.36260465, 0.17135067];
const ELASTIC_DAMPING: f64 = 10.0;

const OVERSHOOT_PARAMETERS: [[f64; 8]; 3] = [
    [
        0.4491, 0.0502, 0.9011, 1.6952, 1.0387, 1.8669, 1.3147, 1.5638,
    ],
    [
        0.2507, 0.2019, 0.8923, 1.7813, 1.0372, 1.6810, 1.3978, 1.5798,
    ],
    [
        0.1645, 1.0096, 0.8609, 2.1073, 1.0259, 1.1163, 1.6777, 1.2529,
    ],
];

const IMPULSE_PARAMETERS: [[f64; 12]; 3] = [
    [
        0.16323196003298587,
        0.04950733103799979,
        1.8613950176327305,
        1.489720613507659,
        0.8125282282525637,
        -1.622872501565249,
        0.2574447299913048,
        2.485803035268712,
        2.09932575165326,
        2.8461659977987703,
        -3.122602148382637,
        0.40839188340357774,
    ],
    [
        0.2904405145008717,
        0.19815622259487967,
        1.9394270953345083,
        1.4222251045894587,
        0.7248779876097317,
        -1.465974853106988,
        0.3243549813117646,
        3.144658920319716,
        2.1321249358967003,
        4.555483695754239,
        -5.662402674990657,
        1.4628188316707147,
    ],
    [
        0.4539208948868705,
        0.996166912889895,
        2.160803353010393,
        1.3162171413579178,
        0.6407731804471366,
        -2.0223500975274638,
        1.0747404296655603,
        6.098583235946713,
        0.19114577977905017,
        12.737262536996196,
        -20.576649123616424,
        13.942935446334236,
    ],
];

const SWING_DIP_TIME: [f64; 3] = [0.17, 0.2, 0.27];
const SWING_PEAK_TIME: [f64; 3] = [0.67, 0.6, 0.47];
const SWING_DEPTH: [f64; 3] = [0.1, 0.2, 1.0];
const SWING_RISE: [[f64; 6]; 3] = [
    [1.439011, 2.686646, 1.031098, 4.150343, -4.489936, -0.342248],
    [0.466433, 2.395648, 4.47299, 15.539843, -17.493119, 5.808173],
    [
        0.010022, 26.481129, 5.248207, -21.25424, 29.733771, -68.673419,
    ],
];
const SWING_TAIL: [[f64; 3]; 3] = [
    [2.470351, 2.362796, -2.054728],
    [2.478512, 2.38117, -2.072288],
    [2.436858, 1.946087, -1.757999],
];

/// Validates that an easing intensity is an integer in `0..=100`.
pub fn normalize_intensity(value: u32) -> Result<u32, AnimError> {
    if value > 100 {
        return Err(AnimError::InvalidParameter(
            "easing intensity must be an integer in the supported range 0 to 100".to_string(),
        ));
    }
    Ok(value)
}

/// Validates and canonicalizes an easing name or four-number cubic bezier curve.
pub fn normalize_easing(value: &EasingSpec) -> Result<EasingSpec, AnimError> {
    value.normalize().map_err(AnimError::InvalidParameter)
}

#[inline]
fn interpolate_intensity_anchors(first: f64, middle: f64, last: f64, intensity: u32) -> f64 {
    let s = intensity as f64;
    if intensity <= 50 {
        first + (middle - first) * (s / 50.0)
    } else {
        middle + (last - middle) * ((s - 50.0) / 50.0)
    }
}

/// Returns the cubic-bezier control points `[x1, y1, x2, y2]` for curves representable
/// as a single cubic bezier, or `None` for analytical/piecewise curves (`elastic`, `bounce`,
/// `overshoot`, `impulse`, `swing`, `spring`, `back-out`, `steps`).
pub fn easing_bezier(easing: &EasingSpec, intensity: u32) -> Result<Option<[f64; 4]>, AnimError> {
    let value = normalize_easing(easing)?;
    let strength = normalize_intensity(intensity)?;
    match value {
        EasingSpec::CubicBezier(curve) => Ok(Some(curve)),
        EasingSpec::Named(name) => match name.as_str() {
            "expo-out" => Ok(Some(EXPO_OUT_CURVE)),
            "quart-out" => Ok(Some(QUART_OUT_CURVE)),
            "in-out" => Ok(Some(IN_OUT_CURVE)),
            "linear" => Ok(Some([0.0, 0.0, 1.0, 1.0])),
            "custom" => Ok(Some(DEFAULT_CUSTOM)),
            "smooth" => Ok(Some([
                interpolate_intensity_anchors(0.3, 0.5, 0.9, strength),
                0.0,
                0.0,
                1.0,
            ])),
            "natural" => {
                let first = interpolate_intensity_anchors(0.5, 0.8, 1.0, strength);
                Ok(Some([first, 0.0, 1.0 - first, 1.0]))
            }
            "ease-out" => {
                if strength <= 50 {
                    let part = strength as f64 / 50.0;
                    Ok(Some([0.0, 0.0, 0.3 * (1.0 - part), 1.0]))
                } else {
                    Ok(Some([
                        0.0,
                        0.9 * ((strength as f64 - 50.0) / 50.0),
                        0.0,
                        1.0,
                    ]))
                }
            }
            "ease-in" => {
                if strength <= 50 {
                    let part = strength as f64 / 50.0;
                    Ok(Some([0.7 + 0.3 * part, 0.0, 1.0, 1.0]))
                } else {
                    let raw = 1.0 - 0.9 * ((strength as f64 - 50.0) / 50.0);
                    // Match JS `Number(raw.toFixed(8))`.
                    let y2 = format!("{raw:.8}").parse::<f64>().unwrap_or(raw);
                    Ok(Some([1.0, 0.0, 1.0, y2]))
                }
            }
            _ => Ok(None),
        },
    }
}

#[inline]
fn cubic_coordinate(t: f64, first: f64, second: f64) -> f64 {
    let inverse = 1.0 - t;
    3.0 * inverse * inverse * t * first + 3.0 * inverse * t * t * second + t * t * t
}

#[inline]
fn cubic_derivative(t: f64, first: f64, second: f64) -> f64 {
    let inverse = 1.0 - t;
    3.0 * inverse * inverse * first
        + 6.0 * inverse * t * (second - first)
        + 3.0 * t * t * (1.0 - second)
}

/// Evaluates a cubic-bezier timing function `[x1, y1, x2, y2]` at `time` in `[0, 1]`.
pub fn cubic_bezier_at(curve: [f64; 4], time: f64) -> f64 {
    let [x1, y1, x2, y2] = curve;
    // Diagonal curves are exactly linear. Inverting them numerically can round a
    // counter's whole-step boundary down into the preceding value.
    if x1 == y1 && x2 == y2 {
        return time;
    }
    let mut parameter = time;
    for _ in 0..8 {
        let difference = cubic_coordinate(parameter, x1, x2) - time;
        let derivative = cubic_derivative(parameter, x1, x2);
        if difference.abs() < 1e-8 {
            return cubic_coordinate(parameter, y1, y2);
        }
        if derivative.abs() < 1e-7 {
            break;
        }
        let next = parameter - difference / derivative;
        if !(0.0..=1.0).contains(&next) {
            break;
        }
        parameter = next;
    }
    let mut low = 0.0;
    let mut high = 1.0;
    for _ in 0..32 {
        parameter = (low + high) / 2.0;
        let x = cubic_coordinate(parameter, x1, x2);
        if (x - time).abs() < 1e-8 {
            break;
        }
        if x < time {
            low = parameter;
        } else {
            high = parameter;
        }
    }
    cubic_coordinate(parameter, y1, y2)
}

fn elastic_period(intensity: u32) -> f64 {
    let s = intensity as f64;
    if intensity <= 50 {
        ELASTIC_PERIODS[0] + (ELASTIC_PERIODS[1] - ELASTIC_PERIODS[0]) * s / 50.0
    } else {
        ELASTIC_PERIODS[1] + (ELASTIC_PERIODS[2] - ELASTIC_PERIODS[1]) * (s - 50.0) / 50.0
    }
}

fn bounce_parameters(intensity: u32) -> (f64, f64) {
    let s = intensity as f64;
    let restitution = if intensity <= 50 {
        0.2 + 0.3 * (s / 50.0)
    } else {
        0.5 + 0.2 * ((s - 50.0) / 50.0)
    };
    let first_duration = (1.0 - restitution) / (1.0 + restitution);
    (restitution, first_duration)
}

fn bounce_at(time: f64, intensity: u32) -> f64 {
    let (restitution, first_duration) = bounce_parameters(intensity);
    if time <= first_duration {
        return (time / first_duration).powi(2);
    }
    let mut duration = (1.0 - first_duration) * (1.0 - restitution);
    let mut start = first_duration;
    let mut bounce: i32 = 0;
    while bounce < 64 && time > start + duration {
        start += duration;
        duration *= restitution;
        bounce += 1;
    }
    let progress = ((time - start) / duration).clamp(0.0, 1.0);
    let depth = restitution.powi(2 * (bounce + 1));
    1.0 - depth * 4.0 * progress * (1.0 - progress)
}

/// Exact interval boundaries where known curves change direction; `None` otherwise.
///
/// Only `"bounce"` returns breakpoints, mirroring `engine/easing.js` `easingBreakpoints`.
pub fn easing_breakpoints(
    easing: &EasingSpec,
    intensity: u32,
) -> Result<Option<Vec<f64>>, AnimError> {
    let value = normalize_easing(easing)?;
    let strength = normalize_intensity(intensity)?;
    match value {
        EasingSpec::Named(name) if name == "bounce" => {
            let (restitution, first_duration) = bounce_parameters(strength);
            let mut points = vec![0.0, first_duration];
            let mut start = first_duration;
            let mut duration = (1.0 - first_duration) * (1.0 - restitution);
            for _ in 0..=64 {
                let end = (start + duration).min(1.0);
                for point in [start + duration / 2.0, end] {
                    if point > *points.last().unwrap() && point < 1.0 {
                        points.push(point);
                    }
                }
                if end >= 1.0 || end <= start {
                    break;
                }
                start = end;
                duration *= restitution;
            }
            points.push(1.0);
            Ok(Some(points))
        }
        _ => Ok(None),
    }
}

fn interpolated_parameters<const N: usize>(knots: &[[f64; N]; 3], intensity: u32) -> [f64; N] {
    let mut out = [0.0; N];
    for i in 0..N {
        out[i] = interpolate_intensity_anchors(knots[0][i], knots[1][i], knots[2][i], intensity);
    }
    out
}

fn logistic_segment(
    progress: f64,
    rise: f64,
    fall: f64,
    shift: f64,
    linear: f64,
    quadratic: f64,
) -> f64 {
    if progress <= 0.0 {
        return 0.0;
    }
    if progress >= 1.0 {
        return 1.0;
    }
    let logit = shift + rise * progress.ln() - fall * (-progress).ln_1p()
        + linear * progress
        + quadratic * progress * progress;
    1.0 / (1.0 + (-logit).exp())
}

fn overshoot_at(time: f64, intensity: u32) -> f64 {
    let [
        middle,
        amount,
        rise_left,
        fall_left,
        shift_left,
        rise_right,
        fall_right,
        shift_right,
    ] = interpolated_parameters(&OVERSHOOT_PARAMETERS, intensity);
    if time <= middle {
        return (1.0 + amount)
            * logistic_segment(time / middle, rise_left, fall_left, shift_left, 0.0, 0.0);
    }
    let progress = (time - middle) / (1.0 - middle);
    1.0 + amount * (1.0 - logistic_segment(progress, rise_right, fall_right, shift_right, 0.0, 0.0))
}

fn impulse_at(time: f64, intensity: u32) -> f64 {
    let [
        middle,
        amount,
        rise_left,
        fall_left,
        shift_left,
        linear_left,
        quadratic_left,
        rise_right,
        fall_right,
        shift_right,
        linear_right,
        quadratic_right,
    ] = interpolated_parameters(&IMPULSE_PARAMETERS, intensity);
    if time <= middle {
        return -amount
            * logistic_segment(
                time / middle,
                rise_left,
                fall_left,
                shift_left,
                linear_left,
                quadratic_left,
            );
    }
    let progress = (time - middle) / (1.0 - middle);
    -amount
        + (1.0 + amount)
            * logistic_segment(
                progress,
                rise_right,
                fall_right,
                shift_right,
                linear_right,
                quadratic_right,
            )
}

fn swing_at(time: f64, intensity: u32) -> f64 {
    let dip_time = interpolate_intensity_anchors(
        SWING_DIP_TIME[0],
        SWING_DIP_TIME[1],
        SWING_DIP_TIME[2],
        intensity,
    );
    let peak_time = interpolate_intensity_anchors(
        SWING_PEAK_TIME[0],
        SWING_PEAK_TIME[1],
        SWING_PEAK_TIME[2],
        intensity,
    );
    let depth =
        interpolate_intensity_anchors(SWING_DEPTH[0], SWING_DEPTH[1], SWING_DEPTH[2], intensity);
    let smooth = |progress: f64| progress * progress * (3.0 - 2.0 * progress);
    if time <= dip_time {
        return -depth * smooth(time / dip_time);
    }
    if time <= peak_time {
        let [rise, fall, shift, linear, quadratic, cubic] =
            interpolated_parameters(&SWING_RISE, intensity);
        let progress = (time - dip_time) / (peak_time - dip_time);
        let logit = rise * progress.ln() - fall * (-progress).ln_1p() - shift
            + linear * progress
            + quadratic * progress * progress
            + cubic * progress.powi(3);
        let normalized = 1.0 / (1.0 + (-logit).exp());
        return -depth + (1.0 + 1.5 * depth) * normalized;
    }
    let [power, linear, quadratic] = interpolated_parameters(&SWING_TAIL, intensity);
    let progress = (time - peak_time) / (1.0 - peak_time);
    1.0 + (depth / 2.0)
        * (1.0 - progress).powf(power)
        * (1.0 + linear * progress + quadratic * progress * progress)
}

// Spring and back-out, ported from ArtCraft FilmCraft (`spring`, `back_out`;
// MIT OR Apache-2.0, (c) the ArtCraft authors), matching `engine/easing.js`.
fn spring_at(time: f64, intensity: u32) -> f64 {
    let bounce = interpolate_intensity_anchors(0.0, 0.4, 0.8, intensity);
    let wave = (2.0 + 4.0 * bounce) * PI;
    let damping = 4.0 + 6.0 * (1.0 - bounce);
    let settle = |u: f64| 1.0 - (-damping * u).exp() * (wave * u).cos();
    let u = time.powf(1.6);
    settle(u) + u * (1.0 - settle(1.0))
}

fn back_out_at(time: f64, intensity: u32) -> f64 {
    let s = interpolate_intensity_anchors(0.6, 1.70158, 3.0, intensity);
    let x = time - 1.0;
    1.0 + (s + 1.0) * x * x * x + s * x * x
}

/// Number of steps for the `"steps"` easing (intensity 0 counts as 1).
pub fn steps_count(intensity: u32) -> Result<u32, AnimError> {
    Ok(normalize_intensity(intensity)?.max(1))
}

fn steps_at(time: f64, intensity: u32) -> Result<f64, AnimError> {
    let count = steps_count(intensity)?;
    if count == 1 {
        return Ok(0.0);
    }
    let c = count as f64;
    Ok(((time * c + 1e-9).floor() / (c - 1.0)).min(1.0))
}

/// Smooth bell curve: `0` at both ends (`0` and `1`), `1` in the middle (`0.5`).
pub fn bell(progress: f64) -> f64 {
    let t = 4.0 * progress * (1.0 - progress);
    t * t * (3.0 - 2.0 * t)
}

/// Evaluates any kino easing curve at normalized `time` with integer `intensity` in `0..=100`.
pub fn easing_at(easing: &EasingSpec, time: f64, intensity: u32) -> Result<f64, AnimError> {
    let value = normalize_easing(easing)?;
    let strength = normalize_intensity(intensity)?;
    if !time.is_finite() {
        return Err(AnimError::InvalidParameter(
            "easing time must be a finite number".to_string(),
        ));
    }
    if time <= 0.0 {
        return Ok(0.0);
    }
    if time >= 1.0 {
        return Ok(1.0);
    }
    if let EasingSpec::CubicBezier(curve) = value {
        return Ok(cubic_bezier_at(curve, time));
    }
    if let Some(bezier) = easing_bezier(&value, strength)? {
        return Ok(cubic_bezier_at(bezier, time));
    }
    match value {
        EasingSpec::Named(name) => match name.as_str() {
            "elastic" => {
                let damping = ELASTIC_DAMPING;
                let frequency = (2.0 * PI) / elastic_period(strength);
                Ok(1.0
                    - (-damping * time).exp()
                        * ((frequency * time).cos()
                            + (damping / frequency) * (frequency * time).sin()))
            }
            "bounce" => Ok(bounce_at(time, strength)),
            "overshoot" => Ok(overshoot_at(time, strength)),
            "impulse" => Ok(impulse_at(time, strength)),
            "swing" => Ok(swing_at(time, strength)),
            "spring" => Ok(spring_at(time, strength)),
            "back-out" => Ok(back_out_at(time, strength)),
            "steps" => steps_at(time, strength),
            other => Err(AnimError::InvalidParameter(format!(
                "unsupported easing \"{other}\""
            ))),
        },
        EasingSpec::CubicBezier(_) => unreachable!(),
    }
}

/// Convenience helper for evaluating an optional easing spec with optional intensity
/// (defaults to `"linear"` and intensity `50`, falling back to `time` if invalid).
pub fn easing_at_or_linear(easing: Option<&EasingSpec>, time: f64, intensity: Option<u32>) -> f64 {
    let default = EasingSpec::Named("linear".to_string());
    let spec = easing.unwrap_or(&default);
    let strength = intensity.unwrap_or(50).min(100);
    easing_at(spec, time, strength).unwrap_or_else(|_| time.clamp(0.0, 1.0))
}

/// Instantaneous position and velocity produced by the analytical spring physics solver.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringSample {
    pub value: f64,
    pub velocity: f64,
}

/// Exact analytical damped harmonic oscillator solving
/// `m * u''(t) + c * u'(t) + k * u(t) = 0` for `u(t) = value(t) - to` with
/// `u(0) = from - to` and `u'(0) = initial_velocity`.
///
/// Handles all three physical regimes smoothly:
/// - Underdamped (`zeta < 1`): oscillatory decay with natural overshoot
/// - Critically damped (`zeta ~= 1`): fastest non-oscillating settle
/// - Overdamped (`zeta > 1`): dual-exponential sluggish decay
pub fn solve_spring(
    spec: SpringPhysicsSpec,
    from: f64,
    to: f64,
    t_secs: f64,
    initial_velocity: f64,
) -> SpringSample {
    let from = if from.is_finite() { from } else { 0.0 };
    let to = if to.is_finite() { to } else { from };
    let v0 = if initial_velocity.is_finite() {
        initial_velocity
    } else {
        0.0
    };
    if !t_secs.is_finite() || t_secs <= 0.0 {
        return SpringSample {
            value: from,
            velocity: v0,
        };
    }

    let k = if spec.stiffness.is_finite() {
        spec.stiffness.clamp(1.0, 10_000.0)
    } else {
        180.0
    };
    let c = if spec.damping.is_finite() {
        spec.damping.clamp(0.1, 1_000.0)
    } else {
        22.0
    };
    let m = if spec.mass.is_finite() {
        spec.mass.clamp(0.05, 100.0)
    } else {
        1.0
    };

    let u0 = from - to;
    if u0.abs() <= 1e-12 && v0.abs() <= 1e-12 {
        return SpringSample {
            value: to,
            velocity: 0.0,
        };
    }

    let omega0 = (k / m).sqrt();
    let zeta = c / (2.0 * (k * m).sqrt());
    let t = t_secs.min(60.0);

    let (u, v) = if zeta < 1.0 - 1e-6 {
        // Underdamped oscillator
        let gamma = zeta * omega0;
        let omega_d = omega0 * (1.0 - zeta * zeta).sqrt();
        let a = u0;
        let b = (v0 + gamma * u0) / omega_d;
        let decay = (-gamma * t).exp();
        let (sin_t, cos_t) = (omega_d * t).sin_cos();
        let disp = decay * (a * cos_t + b * sin_t);
        let vel = decay * ((-gamma * a + omega_d * b) * cos_t + (-gamma * b - omega_d * a) * sin_t);
        (disp, vel)
    } else if (zeta - 1.0).abs() <= 1e-6 {
        // Critically damped oscillator
        let a = u0;
        let b = v0 + omega0 * u0;
        let decay = (-omega0 * t).exp();
        let disp = decay * (a + b * t);
        let vel = decay * (b - omega0 * (a + b * t));
        (disp, vel)
    } else {
        // Overdamped oscillator
        let s = omega0 * (zeta * zeta - 1.0).sqrt();
        let r1 = -zeta * omega0 + s;
        let r2 = -zeta * omega0 - s;
        let denom = (r1 - r2).max(1e-12);
        let c1 = (v0 - r2 * u0) / denom;
        let c2 = u0 - c1;
        let e1 = (r1 * t).exp();
        let e2 = (r2 * t).exp();
        let disp = c1 * e1 + c2 * e2;
        let vel = c1 * r1 * e1 + c2 * r2 * e2;
        (disp, vel)
    };

    if u.abs() < 1e-6 && v.abs() < 1e-6 {
        SpringSample {
            value: to,
            velocity: 0.0,
        }
    } else {
        SpringSample {
            value: to + u,
            velocity: v,
        }
    }
}

/// Evaluates a normalized `[0 -> 1]` spring progress and velocity at elapsed time `t_secs`.
pub fn spring_progress(
    spec: SpringPhysicsSpec,
    t_secs: f64,
    normalized_initial_velocity: f64,
) -> SpringSample {
    solve_spring(spec, 0.0, 1.0, t_secs, normalized_initial_velocity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_17_easings_endpoints_and_midpoints() {
        for &(id, _) in &EASINGS {
            let spec = EasingSpec::Named(id.to_string());
            for intensity in [0, 50, 100] {
                let v0 = easing_at(&spec, 0.0, intensity).unwrap();
                let v1 = easing_at(&spec, 1.0, intensity).unwrap();
                let vm = easing_at(&spec, 0.5, intensity).unwrap();
                assert_eq!(v0, 0.0, "easing {id} at t=0 intensity={intensity}");
                assert_eq!(v1, 1.0, "easing {id} at t=1 intensity={intensity}");
                assert!(vm.is_finite(), "easing {id} at t=0.5 intensity={intensity}");
            }
        }
    }

    #[test]
    fn diagonal_cubic_bezier_short_circuits_exact() {
        for t in [0.1, 0.25, 0.3, 0.5, 0.7, 0.9] {
            let v = cubic_bezier_at([0.2, 0.2, 0.8, 0.8], t);
            assert_eq!(v, t);
            let lin = easing_at(&EasingSpec::Named("linear".to_string()), t, 50).unwrap();
            assert_eq!(lin, t);
        }
    }

    #[test]
    fn bounce_breakpoints_monotone_and_bounded() {
        let bp = easing_breakpoints(&EasingSpec::Named("bounce".to_string()), 50)
            .unwrap()
            .expect("bounce has breakpoints");
        assert_eq!(bp[0], 0.0);
        assert_eq!(*bp.last().unwrap(), 1.0);
        assert!(bp.len() > 10);
        for w in bp.windows(2) {
            assert!(w[1] > w[0]);
        }
        assert!(
            easing_breakpoints(&EasingSpec::Named("smooth".to_string()), 50)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn steps_and_bell_behavior() {
        let steps = EasingSpec::Named("steps".to_string());
        assert_eq!(steps_count(0).unwrap(), 1);
        assert_eq!(easing_at(&steps, 0.5, 0).unwrap(), 0.0);
        assert_eq!(easing_at(&steps, 0.5, 5).unwrap(), 0.5);
        assert_eq!(bell(0.0), 0.0);
        assert_eq!(bell(0.5), 1.0);
        assert_eq!(bell(1.0), 0.0);
    }

    #[test]
    fn intensity_validation_rejects_above_100() {
        assert!(normalize_intensity(101).is_err());
        assert!(easing_at(&EasingSpec::Named("smooth".to_string()), 0.5, 101).is_err());
    }

    #[test]
    fn spring_solver_covers_underdamped_critical_and_overdamped_regimes() {
        // Underdamped (zeta < 1): overshoots target 100.0
        let under = SpringPhysicsSpec {
            stiffness: 200.0,
            damping: 10.0,
            mass: 1.0,
            initial_velocity: 0.0,
        };
        let mut max_under = 0.0_f64;
        for step in 1..=100 {
            let s = solve_spring(under, 0.0, 100.0, step as f64 * 0.01, 0.0);
            max_under = max_under.max(s.value);
        }
        assert!(
            max_under > 110.0,
            "underdamped spring should overshoot target, max={max_under}"
        );
        let settled = solve_spring(under, 0.0, 100.0, 3.0, 0.0);
        assert!((settled.value - 100.0).abs() < 0.1);

        // Critically damped (zeta == 1): approaches 100 without overshoot
        let critical = SpringPhysicsSpec {
            stiffness: 100.0,
            damping: 20.0,
            mass: 1.0,
            initial_velocity: 0.0,
        };
        for step in 1..=100 {
            let s = solve_spring(critical, 0.0, 100.0, step as f64 * 0.01, 0.0);
            assert!(
                s.value <= 100.001,
                "critically damped should not overshoot: {}",
                s.value
            );
        }

        // Overdamped (zeta > 1): approaches more slowly than critically damped
        let over = SpringPhysicsSpec {
            stiffness: 100.0,
            damping: 40.0,
            mass: 1.0,
            initial_velocity: 0.0,
        };
        let s_crit = solve_spring(critical, 0.0, 100.0, 0.25, 0.0);
        let s_over = solve_spring(over, 0.0, 100.0, 0.25, 0.0);
        assert!(s_over.value < s_crit.value && s_over.value > 0.0);

        // Non-zero initial velocity preserves initial momentum even when target reverses
        let rev = solve_spring(critical, 100.0, 0.0, 0.02, 800.0);
        assert!(
            rev.value > 100.0,
            "positive incoming velocity should carry past 100 before reversing, got {}",
            rev.value
        );
    }
}
