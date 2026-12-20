//! Easing curves, exact bounce breakpoints, and text-unit timing / range selectors.
//!
//! Text range selector math is ported from ArtCraft EffectCraft
//! (`effectcraft/crates/text/src/selectors.rs`), and spring and back-out easings are ported from
//! ArtCraft FilmCraft (`filmcraft/crates/render/src/transitions/motion.rs`: `spring`, `back_out`),
//! <https://github.com/storytold>, MIT OR Apache-2.0, Copyright (c) the ArtCraft authors
//! (`assets/licenses/artcraft-LICENSE-MIT.txt`).

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

/// Supported easing curves, mirroring `engine/easing.js`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Easing {
    Named(NamedEasing),
    CubicBezier([f64; 4]),
}

impl Default for Easing {
    fn default() -> Self {
        Self::Named(NamedEasing::Smooth)
    }
}

/// Named easing presets in kino.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NamedEasing {
    Linear,
    Smooth,
    Natural,
    ExpoOut,
    QuartOut,
    InOut,
    EaseOut,
    EaseIn,
    Elastic,
    Bounce,
    Overshoot,
    Impulse,
    Swing,
    Spring,
    BackOut,
    Steps,
    Custom,
}

impl Easing {
    /// Parses a named easing string (case-insensitive, ignoring punctuation) into `Easing`.
    pub fn from_name(name: &str) -> Option<Self> {
        let token: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let named = match token.as_str() {
            "none" | "linear" => NamedEasing::Linear,
            "custom" => return Some(Self::CubicBezier([0.5, 0.0, 0.5, 1.0])),
            "smooth" => NamedEasing::Smooth,
            "natural" => NamedEasing::Natural,
            "expoout" | "snap" | "easeoutexpo" | "outexpo" => NamedEasing::ExpoOut,
            "quartout" | "easeoutquart" | "outquart" => NamedEasing::QuartOut,
            "inout" | "easeinout" | "easeinoutcubic" => NamedEasing::InOut,
            "easeout" | "slowdown" => NamedEasing::EaseOut,
            "easein" | "accelerate" => NamedEasing::EaseIn,
            "elastic" => NamedEasing::Elastic,
            "bounce" => NamedEasing::Bounce,
            "overshoot" => NamedEasing::Overshoot,
            "impulse" => NamedEasing::Impulse,
            "swing" => NamedEasing::Swing,
            "spring" => NamedEasing::Spring,
            "steps" | "stepped" => NamedEasing::Steps,
            "backout" | "easeoutback" | "outback" => NamedEasing::BackOut,
            _ => return None,
        };
        Some(Self::Named(named))
    }

    /// True if the easing clamped to `[0, 1]` is guaranteed to be monotonically non-decreasing.
    pub fn is_monotone_rising(&self) -> bool {
        match self {
            Self::Named(n) => matches!(
                n,
                NamedEasing::Linear
                    | NamedEasing::Smooth
                    | NamedEasing::Natural
                    | NamedEasing::ExpoOut
                    | NamedEasing::QuartOut
                    | NamedEasing::InOut
                    | NamedEasing::EaseOut
                    | NamedEasing::EaseIn
                    | NamedEasing::Steps
                    | NamedEasing::Custom
            ),
            Self::CubicBezier([_, y1, _, y2]) => {
                (0.0..=1.0).contains(y1) && (0.0..=1.0).contains(y2)
            }
        }
    }
}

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

fn clamp_intensity(intensity: u8) -> f64 {
    f64::from(intensity.min(100))
}

fn interpolate_anchors(first: f64, middle: f64, last: f64, intensity: f64) -> f64 {
    if intensity <= 50.0 {
        first + (middle - first) * (intensity / 50.0)
    } else {
        middle + (last - middle) * ((intensity - 50.0) / 50.0)
    }
}

fn cubic_coordinate(t: f64, first: f64, second: f64) -> f64 {
    let inv = 1.0 - t;
    3.0 * inv * inv * t * first + 3.0 * inv * t * t * second + t * t * t
}

fn cubic_derivative(t: f64, first: f64, second: f64) -> f64 {
    let inv = 1.0 - t;
    3.0 * inv * inv * first + 6.0 * inv * t * (second - first) + 3.0 * t * t * (1.0 - second)
}

fn cubic_bezier_at(curve: [f64; 4], time: f64) -> f64 {
    let [x1, y1, x2, y2] = curve;
    if x1 == y1 && x2 == y2 {
        return time;
    }
    let mut parameter = time;
    for _ in 0..8 {
        let diff = cubic_coordinate(parameter, x1, x2) - time;
        let deriv = cubic_derivative(parameter, x1, x2);
        if diff.abs() < 1e-8 {
            return cubic_coordinate(parameter, y1, y2);
        }
        if deriv.abs() < 1e-7 {
            break;
        }
        let next = parameter - diff / deriv;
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

fn easing_bezier(easing: &Easing, intensity: f64) -> Option<[f64; 4]> {
    match easing {
        Easing::CubicBezier(c) => Some(*c),
        Easing::Named(NamedEasing::Linear) => Some([0.0, 0.0, 1.0, 1.0]),
        Easing::Named(NamedEasing::Custom) => Some([0.5, 0.0, 0.5, 1.0]),
        Easing::Named(NamedEasing::ExpoOut) => Some([0.16, 1.0, 0.3, 1.0]),
        Easing::Named(NamedEasing::QuartOut) => Some([0.25, 1.0, 0.5, 1.0]),
        Easing::Named(NamedEasing::InOut) => Some([0.65, 0.0, 0.35, 1.0]),
        Easing::Named(NamedEasing::Smooth) => {
            Some([interpolate_anchors(0.3, 0.5, 0.9, intensity), 0.0, 0.0, 1.0])
        }
        Easing::Named(NamedEasing::Natural) => {
            let first = interpolate_anchors(0.5, 0.8, 1.0, intensity);
            Some([first, 0.0, 1.0 - first, 1.0])
        }
        Easing::Named(NamedEasing::EaseOut) => {
            if intensity <= 50.0 {
                let part = intensity / 50.0;
                Some([0.0, 0.0, 0.3 * (1.0 - part), 1.0])
            } else {
                Some([0.0, 0.9 * ((intensity - 50.0) / 50.0), 0.0, 1.0])
            }
        }
        Easing::Named(NamedEasing::EaseIn) => {
            if intensity <= 50.0 {
                let part = intensity / 50.0;
                Some([0.7 + 0.3 * part, 0.0, 1.0, 1.0])
            } else {
                let y2 = ((1.0 - 0.9 * ((intensity - 50.0) / 50.0)) * 1e8).round() / 1e8;
                Some([1.0, 0.0, 1.0, y2])
            }
        }
        _ => None,
    }
}

fn bounce_parameters(intensity: f64) -> (f64, f64) {
    let restitution = if intensity <= 50.0 {
        0.2 + 0.3 * (intensity / 50.0)
    } else {
        0.5 + 0.2 * ((intensity - 50.0) / 50.0)
    };
    let first_duration = (1.0 - restitution) / (1.0 + restitution);
    (restitution, first_duration)
}

fn bounce_at(time: f64, intensity: f64) -> f64 {
    let (restitution, first_duration) = bounce_parameters(intensity);
    if time <= first_duration {
        return (time / first_duration).powi(2);
    }
    let mut duration = (1.0 - first_duration) * (1.0 - restitution);
    let mut start = first_duration;
    let mut bounce = 0i32;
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
/// Mirrors `easingBreakpoints` in `engine/easing.js` (exact bounce breakpoints).
pub fn easing_breakpoints(easing: &Easing, intensity: u8) -> Option<Vec<f64>> {
    if !matches!(easing, Easing::Named(NamedEasing::Bounce)) {
        return None;
    }
    let strength = clamp_intensity(intensity);
    let (restitution, first_duration) = bounce_parameters(strength);
    let mut points = vec![0.0, first_duration];
    let mut start = first_duration;
    let mut duration = (1.0 - first_duration) * (1.0 - restitution);
    for _ in 0..=64 {
        let end = (start + duration).min(1.0);
        for pt in [start + duration / 2.0, end] {
            if pt > *points.last().unwrap_or(&0.0) && pt < 1.0 {
                points.push(pt);
            }
        }
        if end >= 1.0 || end <= start {
            break;
        }
        start = end;
        duration *= restitution;
    }
    points.push(1.0);
    Some(points)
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

fn overshoot_at(time: f64, intensity: f64) -> f64 {
    let p = |i: usize| {
        interpolate_anchors(
            OVERSHOOT_PARAMETERS[0][i],
            OVERSHOOT_PARAMETERS[1][i],
            OVERSHOOT_PARAMETERS[2][i],
            intensity,
        )
    };
    let middle = p(0);
    let amount = p(1);
    if time <= middle {
        (1.0 + amount) * logistic_segment(time / middle, p(2), p(3), p(4), 0.0, 0.0)
    } else {
        let progress = (time - middle) / (1.0 - middle);
        1.0 + amount * (1.0 - logistic_segment(progress, p(5), p(6), p(7), 0.0, 0.0))
    }
}

fn impulse_at(time: f64, intensity: f64) -> f64 {
    let p = |i: usize| {
        interpolate_anchors(
            IMPULSE_PARAMETERS[0][i],
            IMPULSE_PARAMETERS[1][i],
            IMPULSE_PARAMETERS[2][i],
            intensity,
        )
    };
    let middle = p(0);
    let amount = p(1);
    if time <= middle {
        -amount * logistic_segment(time / middle, p(2), p(3), p(4), p(5), p(6))
    } else {
        let progress = (time - middle) / (1.0 - middle);
        -amount + (1.0 + amount) * logistic_segment(progress, p(7), p(8), p(9), p(10), p(11))
    }
}

fn swing_at(time: f64, intensity: f64) -> f64 {
    let dip_time = interpolate_anchors(
        SWING_DIP_TIME[0],
        SWING_DIP_TIME[1],
        SWING_DIP_TIME[2],
        intensity,
    );
    let peak_time = interpolate_anchors(
        SWING_PEAK_TIME[0],
        SWING_PEAK_TIME[1],
        SWING_PEAK_TIME[2],
        intensity,
    );
    let depth = interpolate_anchors(SWING_DEPTH[0], SWING_DEPTH[1], SWING_DEPTH[2], intensity);
    if time <= dip_time {
        let t = time / dip_time;
        return -depth * t * t * (3.0 - 2.0 * t);
    }
    if time <= peak_time {
        let r = |i: usize| {
            interpolate_anchors(
                SWING_RISE[0][i],
                SWING_RISE[1][i],
                SWING_RISE[2][i],
                intensity,
            )
        };
        let progress = (time - dip_time) / (peak_time - dip_time);
        let logit = r(0) * progress.ln() - r(1) * (-progress).ln_1p() - r(2)
            + r(3) * progress
            + r(4) * progress * progress
            + r(5) * progress.powi(3);
        let normalized = 1.0 / (1.0 + (-logit).exp());
        return -depth + (1.0 + 1.5 * depth) * normalized;
    }
    let tl = |i: usize| {
        interpolate_anchors(
            SWING_TAIL[0][i],
            SWING_TAIL[1][i],
            SWING_TAIL[2][i],
            intensity,
        )
    };
    let progress = (time - peak_time) / (1.0 - peak_time);
    1.0 + (depth / 2.0)
        * (1.0 - progress).powf(tl(0))
        * (1.0 + tl(1) * progress + tl(2) * progress * progress)
}

fn spring_at(time: f64, intensity: f64) -> f64 {
    let bounce = interpolate_anchors(0.0, 0.4, 0.8, intensity);
    let wave = (2.0 + 4.0 * bounce) * PI;
    let damping = 4.0 + 6.0 * (1.0 - bounce);
    let settle = |u: f64| 1.0 - (-damping * u).exp() * (wave * u).cos();
    let u = time.powf(1.6);
    settle(u) + u * (1.0 - settle(1.0))
}

fn back_out_at(time: f64, intensity: f64) -> f64 {
    let s = interpolate_anchors(0.6, 1.70158, 3.0, intensity);
    let x = time - 1.0;
    1.0 + (s + 1.0) * x * x * x + s * x * x
}

fn steps_at(time: f64, intensity: u8) -> f64 {
    let count = intensity.clamp(1, 100) as f64;
    if count <= 1.0 {
        return 0.0;
    }
    ((time * count + 1e-9).floor() / (count - 1.0)).min(1.0)
}

/// Evaluates `easing` at `time` (0..=1) with `intensity` (0..=100, default 50).
pub fn easing_at(easing: &Easing, time: f64, intensity: u8) -> f64 {
    if !time.is_finite() || time <= 0.0 {
        return 0.0;
    }
    if time >= 1.0 {
        return 1.0;
    }
    let strength = clamp_intensity(intensity);
    if let Some(bezier) = easing_bezier(easing, strength) {
        return cubic_bezier_at(bezier, time);
    }
    match easing {
        Easing::Named(NamedEasing::Elastic) => {
            let period = interpolate_anchors(
                ELASTIC_PERIODS[0],
                ELASTIC_PERIODS[1],
                ELASTIC_PERIODS[2],
                strength,
            );
            let freq = (2.0 * PI) / period;
            1.0 - (-ELASTIC_DAMPING * time).exp()
                * ((freq * time).cos() + (ELASTIC_DAMPING / freq) * (freq * time).sin())
        }
        Easing::Named(NamedEasing::Bounce) => bounce_at(time, strength),
        Easing::Named(NamedEasing::Overshoot) => overshoot_at(time, strength),
        Easing::Named(NamedEasing::Impulse) => impulse_at(time, strength),
        Easing::Named(NamedEasing::Swing) => swing_at(time, strength),
        Easing::Named(NamedEasing::Spring) => spring_at(time, strength),
        Easing::Named(NamedEasing::BackOut) => back_out_at(time, strength),
        Easing::Named(NamedEasing::Steps) => steps_at(time, intensity),
        _ => time,
    }
}

// ---------------------------------------------------------------------------
// Text unit timing & range selectors (ported from engine/textTiming.js)
// ---------------------------------------------------------------------------

/// Unit reveal/stagger order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextUnitOrder {
    #[default]
    Forward,
    Reverse,
    CenterOut,
    EdgesIn,
    Random,
}

/// Shape profile of a range selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RangeShape {
    #[default]
    Square,
    RampUp,
    RampDown,
    Triangle,
    Round,
    Smooth,
    Wiggly,
}

/// Combination mode for stacked range selectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RangeMode {
    #[default]
    Add,
    Subtract,
    Intersect,
    Min,
    Max,
    Difference,
}

/// Static value or `[from, to]` sweep for range selector `start`/`end`/`offset`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SweepValue {
    Fixed(f64),
    Sweep([f64; 2]),
}

impl SweepValue {
    pub fn at(self, progress: f64) -> f64 {
        match self {
            Self::Fixed(v) => v,
            Self::Sweep([a, b]) => a + (b - a) * progress,
        }
    }
}

/// Range selector specification, mirroring `engine/textTiming.js`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextRangeSelector {
    #[serde(default)]
    pub shape: RangeShape,
    #[serde(default)]
    pub start: Option<SweepValue>,
    #[serde(default)]
    pub end: Option<SweepValue>,
    #[serde(default)]
    pub offset: Option<SweepValue>,
    #[serde(default)]
    pub smoothness: Option<f64>,
    #[serde(default)]
    pub ease_high: Option<f64>,
    #[serde(default)]
    pub ease_low: Option<f64>,
    #[serde(default)]
    pub amount: Option<f64>,
    #[serde(default)]
    pub order: TextUnitOrder,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub mode: RangeMode,
    #[serde(default)]
    pub wiggles: Option<f64>,
    #[serde(default)]
    pub correlation: Option<f64>,
}

impl Default for TextRangeSelector {
    fn default() -> Self {
        Self {
            shape: RangeShape::Square,
            start: Some(SweepValue::Fixed(0.0)),
            end: Some(SweepValue::Fixed(1.0)),
            offset: Some(SweepValue::Fixed(0.0)),
            smoothness: Some(1.0),
            ease_high: None,
            ease_low: None,
            amount: Some(1.0),
            order: TextUnitOrder::Forward,
            seed: None,
            mode: RangeMode::Add,
            wiggles: None,
            correlation: None,
        }
    }
}

/// SplitMix64 step, matching `textTiming.js` `splitmix`.
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn hash3(a: u64, b: u64, c: u64) -> u64 {
    splitmix64(
        splitmix64(splitmix64(a) ^ b.wrapping_mul(0x632b_e59b_d9b4_e019))
            ^ c.wrapping_mul(0x8cb9_2ba7_2f3d_8dd7),
    )
}

/// Smooth 1D value noise in `[-1.0, 1.0]`, matching `textTiming.js` `noise1`.
pub fn noise1(x: f64, seed: u64, channel: u64) -> f64 {
    let i = x.floor() as i64;
    let f = x - (i as f64);
    let lattice = |k: i64| -> f64 {
        let h = hash3(seed, channel, k as u64) >> 11;
        (h as f64) / ((1u64 << 53) as f64) * 2.0 - 1.0
    };
    let a = lattice(i);
    let b = lattice(i + 1);
    a + (b - a) * (f * f * f * (f * (f * 6.0 - 15.0) + 10.0))
}

/// Wiggly selector value in `[-1.0, 1.0]`, matching `textTiming.js` `wigglyValue`.
pub fn wiggly_value(tau: f64, i: usize, correlation: f64, seed: u64) -> f64 {
    let shared = noise1(tau, seed, 0);
    let along = (i as f64) * 0.61;
    let own = 0.5 * noise1(tau + along, seed ^ 0xa5a5, 1)
        + 0.5
            * noise1(
                tau * 1.37 + along * 1.7,
                seed ^ ((i as u64 + 1).wrapping_mul(0x9e37)),
                0,
            );
    let c = correlation.clamp(0.0, 1.0);
    (c * shared + (1.0 - c) * own.clamp(-1.0, 1.0)).clamp(-1.0, 1.0)
}

/// Seeded permutation of `0..n`, matching `textTiming.js` `randomOrder`.
pub fn random_order(n: usize, seed: u64) -> Vec<usize> {
    let mut p: Vec<usize> = (0..n).collect();
    if n <= 1 {
        return p;
    }
    let mut s = splitmix64(seed ^ 0x5eed);
    for i in (1..n).rev() {
        s = splitmix64(s);
        let j = (s % ((i + 1) as u64)) as usize;
        p.swap(i, j);
    }
    p
}

/// Number of stagger steps for `order` across `units`.
pub fn order_span(order: TextUnitOrder, units: usize) -> usize {
    if units <= 1 {
        return 0;
    }
    match order {
        TextUnitOrder::CenterOut | TextUnitOrder::EdgesIn => (units - 1) / 2,
        TextUnitOrder::Forward | TextUnitOrder::Reverse | TextUnitOrder::Random => units - 1,
    }
}

/// Position of `index` within `units` for `order`.
pub fn order_position(order: TextUnitOrder, seed: u64, index: usize, units: usize) -> f64 {
    if units <= 1 {
        return 0.0;
    }
    let idx = index.min(units - 1);
    match order {
        TextUnitOrder::Forward => idx as f64,
        TextUnitOrder::Reverse => (units - 1 - idx) as f64,
        TextUnitOrder::Random => random_order(units, seed)[idx] as f64,
        TextUnitOrder::CenterOut | TextUnitOrder::EdgesIn => {
            let far = ((idx as f64) - ((units - 1) as f64) / 2.0).abs()
                - if units % 2 == 1 { 0.0 } else { 0.5 };
            if order == TextUnitOrder::CenterOut {
                far
            } else {
                (order_span(order, units) as f64) - far
            }
        }
    }
}

/// Delay before unit `index` of `count`, mirroring `unitDelay` in `textTiming.js`.
#[allow(clippy::too_many_arguments)]
pub fn unit_delay(
    stagger: f64,
    order: TextUnitOrder,
    order_seed: u64,
    smoothing: Option<&Easing>,
    smoothing_intensity: u8,
    has_range: bool,
    index: usize,
    count: usize,
) -> f64 {
    if has_range {
        return 0.0;
    }
    let units = count.max(1);
    let stag = if stagger.is_finite() {
        stagger.max(0.0)
    } else {
        0.0
    };
    if units <= 1 || stag <= 0.0 {
        return 0.0;
    }
    let pos = order_position(order, order_seed, index, units);
    let span = order_span(order, units);
    if span == 0 {
        return 0.0;
    }
    match smoothing {
        None | Some(Easing::Named(NamedEasing::Linear)) => stag * pos,
        Some(curve) => {
            let normalized = pos / (span as f64);
            let eased = easing_at(curve, normalized, smoothing_intensity).clamp(0.0, 1.0);
            eased * stag * (span as f64)
        }
    }
}

/// Maximum delay before the last unit, mirroring `totalUnitDelay` in `textTiming.js`.
pub fn total_unit_delay(stagger: f64, order: TextUnitOrder, has_range: bool, count: usize) -> f64 {
    if has_range {
        return 0.0;
    }
    let units = count.max(1);
    let stag = if stagger.is_finite() {
        stagger.max(0.0)
    } else {
        0.0
    };
    if units <= 1 || stag <= 0.0 {
        return 0.0;
    }
    stag * (order_span(order, units) as f64)
}

/// Shape profile value over `[0, 1]`, matching `shapeValue` in `textTiming.js`.
pub fn shape_value(shape: RangeShape, f: f64) -> f64 {
    match shape {
        RangeShape::RampUp => f.clamp(0.0, 1.0),
        RangeShape::RampDown => 1.0 - f.clamp(0.0, 1.0),
        _ => {
            if !(0.0..=1.0).contains(&f) {
                return 0.0;
            }
            match shape {
                RangeShape::Triangle => 1.0 - (2.0 * f - 1.0).abs(),
                RangeShape::Round => (1.0 - (2.0 * f - 1.0).powi(2)).max(0.0).sqrt(),
                RangeShape::Smooth => {
                    let t = 1.0 - (2.0 * f - 1.0).abs();
                    t * t * (3.0 - 2.0 * t)
                }
                _ => 1.0,
            }
        }
    }
}

/// Ease High/Low cubic Bezier remap, matching `easeSelection` in `textTiming.js`.
pub fn ease_selection(value: f64, high: f64, low: f64) -> f64 {
    if high == 0.0 && low == 0.0 {
        return value;
    }
    let t = value.clamp(0.0, 1.0);
    let p1 = (1.0 - low.clamp(-1.0, 1.0)) / 3.0;
    let p2 = 1.0 - (1.0 - high.clamp(-1.0, 1.0)) / 3.0;
    let u = 1.0 - t;
    3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
}

/// Evaluates a list of range selectors for unit `index` of `count` at eased `progress`.
pub fn text_range_progress(
    selectors: &[TextRangeSelector],
    progress: f64,
    index: usize,
    count: usize,
) -> f64 {
    if selectors.is_empty() {
        return progress;
    }
    let n = count.max(1);
    let i = index.min(n - 1);
    let mut acc: Option<f64> = None;

    for sel in selectors {
        let initial = match sel.mode {
            RangeMode::Subtract | RangeMode::Intersect | RangeMode::Min => 1.0,
            _ => 0.0,
        };
        let cur = acc.unwrap_or(initial);
        let pos = match sel.order {
            TextUnitOrder::Random => random_order(n, sel.seed.unwrap_or(1))[i],
            TextUnitOrder::Reverse => n - 1 - i,
            _ => i,
        };
        let amount = sel.amount.unwrap_or(1.0);
        let value = if sel.shape == RangeShape::Wiggly {
            wiggly_value(
                progress * sel.wiggles.unwrap_or(4.0),
                pos,
                sel.correlation.unwrap_or(0.5),
                sel.seed.unwrap_or(0),
            ) * amount
        } else {
            let mut s = sel.start.unwrap_or(SweepValue::Fixed(0.0)).at(progress);
            let mut e = sel.end.unwrap_or(SweepValue::Fixed(1.0)).at(progress);
            if s > e {
                std::mem::swap(&mut s, &mut e);
            }
            let off = sel.offset.unwrap_or(SweepValue::Fixed(0.0)).at(progress);
            s += off;
            e += off;
            let unit = 1.0 / (n as f64);
            let c = ((pos as f64) + 0.5) * unit;
            let raw_val = if sel.shape == RangeShape::Square {
                let w = sel.smoothness.unwrap_or(1.0).clamp(0.0, 1.0) * unit;
                let edge = |d: f64| {
                    if w > 1e-12 {
                        (d / w + 0.5).clamp(0.0, 1.0)
                    } else if d >= 0.0 {
                        1.0
                    } else {
                        0.0
                    }
                };
                if e - s <= 1e-12 {
                    0.0
                } else {
                    edge(c - s).min(edge(e - c))
                }
            } else if e - s <= 1e-12 {
                match sel.shape {
                    RangeShape::RampUp => {
                        if c >= s {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    RangeShape::RampDown if c < s => 1.0,
                    _ => 0.0,
                }
            } else {
                ease_selection(
                    shape_value(sel.shape, (c - s) / (e - s)),
                    sel.ease_high.unwrap_or(0.0),
                    sel.ease_low.unwrap_or(0.0),
                )
            };
            raw_val * amount
        };

        let combined = match sel.mode {
            RangeMode::Subtract => {
                if cur >= 0.0 {
                    (cur - value).max(0.0)
                } else {
                    cur - value
                }
            }
            RangeMode::Intersect => cur * value,
            RangeMode::Min => cur.min(value),
            RangeMode::Max => cur.max(value),
            RangeMode::Difference => (cur - value).abs(),
            RangeMode::Add => cur + value,
        };
        acc = Some(combined.clamp(-1.0, 1.0));
    }

    acc.unwrap_or(progress)
}
