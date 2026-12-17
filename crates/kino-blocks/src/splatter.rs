//! Paint splatter and ink splash shapes as plain path data (`engine/splatter.js`): the
//! `splatter` layer shorthand. The same options and seed draw the same path the original draws.
//!
//! style "splat" (round blot, arms all around), "splash" (thrown along angle), "drip" (blot with
//! runs downward) or "spray" (a small blot in a mist of fine dots); seed 0..9999; count 0..80
//! satellite drops; spread 0..1; angle in degrees; streaks 0..12; drips 0..12. The shape fills a
//! width x height box. Arm counts, drop sizes and taper were tuned by eye on reference frames.

use serde_json::{Map, Value};
use std::f64::consts::{PI, TAU};

pub const SPLATTER_STYLES: [&str; 4] = ["splat", "splash", "drip", "spray"];
/// A splat with no size given is this square.
pub const SPLATTER_SIZE: f64 = 360.0;
const KEYS: [&str; 7] = [
    "style", "seed", "count", "spread", "angle", "streaks", "drips",
];
const BODY: f64 = 0.42;

#[derive(Clone, Debug, PartialEq)]
pub struct SplatterShape {
    pub style: String,
    pub seed: f64,
    pub count: f64,
    pub spread: f64,
    pub angle: f64,
    pub streaks: f64,
    pub drips: f64,
}

/// The checked options of a `splatter` shorthand: true, a style name or an object of [`KEYS`].
pub fn splatter_options(given: &Value) -> Result<SplatterShape, String> {
    let empty = Map::new();
    let named;
    let map = match given {
        Value::Bool(true) => &empty,
        Value::String(style) => {
            named = Map::from_iter([("style".to_string(), Value::String(style.clone()))]);
            &named
        }
        Value::Object(map) => map,
        _ => {
            return Err(format!(
                "splatter is true, a style ({}) or {{{}}}.",
                SPLATTER_STYLES.join(", "),
                KEYS.join(", ")
            ));
        }
    };
    let extra: Vec<&str> = map
        .keys()
        .map(String::as_str)
        .filter(|k| !KEYS.contains(k))
        .collect();
    if !extra.is_empty() {
        return Err(format!(
            "splatter has no {}; it takes {} (color is the layer's fill).",
            extra.join(", "),
            KEYS.join(", ")
        ));
    }
    let style = match map.get("style") {
        None => "splat",
        Some(Value::String(s)) if SPLATTER_STYLES.contains(&s.as_str()) => s.as_str(),
        Some(_) => {
            let quoted: Vec<String> = SPLATTER_STYLES.iter().map(|s| format!("\"{s}\"")).collect();
            return Err(format!("splatter style is {}.", quoted.join(", ")));
        }
    };
    // `true` is the plain defaults: the original adds a style's streaks and drips only when
    // the shorthand names a style or fields.
    let (streaks, drips) = match style {
        _ if given == &Value::Bool(true) => (0.0, 0.0),
        "splat" => (2.0, 0.0),
        "splash" => (6.0, 0.0),
        "drip" => (0.0, 4.0),
        _ => (0.0, 0.0),
    };
    let mut shape = SplatterShape {
        style: style.to_string(),
        seed: 0.0,
        count: 12.0,
        spread: 0.6,
        angle: 0.0,
        streaks,
        drips,
    };
    let ranges: [(&str, f64, f64, &mut f64); 6] = [
        ("seed", 0.0, 9999.0, &mut shape.seed),
        ("count", 0.0, 80.0, &mut shape.count),
        ("spread", 0.0, 1.0, &mut shape.spread),
        ("angle", -360.0, 360.0, &mut shape.angle),
        ("streaks", 0.0, 12.0, &mut shape.streaks),
        ("drips", 0.0, 12.0, &mut shape.drips),
    ];
    for (key, min, max, slot) in ranges {
        let Some(value) = map.get(key) else { continue };
        match value.as_f64() {
            Some(n) if n.is_finite() && n >= min && n <= max => *slot = n,
            _ => return Err(format!("splatter {key} is a number from {min} to {max}.")),
        }
    }
    Ok(shape)
}

/// mulberry32, the original's seeded random source.
struct Rand(u32);

impl Rand {
    fn new(seed: u32) -> Self {
        Rand(seed.wrapping_mul(2_654_435_761).wrapping_add(0x6d2b_79f5))
    }
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
}

type Pt = [f64; 2];

struct Contour {
    start: Pt,
    segments: Vec<[Pt; 3]>,
}

/// A closed Catmull-Rom outline through `points`, all turning the same way.
fn smooth(points: Vec<Pt>) -> Contour {
    let n = points.len();
    let area: f64 = (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum();
    let list: Vec<Pt> = if area < 0.0 {
        points.into_iter().rev().collect()
    } else {
        points
    };
    let at = |i: isize| list[i.rem_euclid(n as isize) as usize];
    let segments = (0..n as isize)
        .map(|i| {
            let (p0, p1, p2, p3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
            [
                [p1[0] + (p2[0] - p0[0]) / 6.0, p1[1] + (p2[1] - p0[1]) / 6.0],
                [p2[0] - (p3[0] - p1[0]) / 6.0, p2[1] - (p3[1] - p1[1]) / 6.0],
                p2,
            ]
        })
        .collect();
    Contour {
        start: list[0],
        segments,
    }
}

/// A wavy round edge from a few seeded sine waves, -1..1.
fn wobble(rand: &mut Rand, waves: &[(f64, f64)]) -> impl Fn(f64) -> f64 + use<> {
    let parts: Vec<(f64, f64, f64)> = waves
        .iter()
        .map(|(k, amount)| (*k, *amount, rand.next() * TAU))
        .collect();
    let total: f64 = parts.iter().map(|p| p.1).sum();
    let total = if total == 0.0 { 1.0 } else { total };
    move |theta| {
        parts.iter().fold(0.0, |sum, (k, amount, phase)| {
            sum + amount * (k * theta + phase).sin()
        }) / total
    }
}

fn drop(rand: &mut Rand, center: Pt, radius: f64, direction: f64, stretch: f64) -> Contour {
    let edge = wobble(rand, &[(2.0, 1.0), (3.0, 0.6), (5.0, 0.3)]);
    let along = [direction.cos(), direction.sin()];
    let across = [-along[1], along[0]];
    let points = (0..18)
        .map(|i| {
            let theta = (f64::from(i) / 18.0) * TAU;
            let r = radius * (1.0 + 0.12 * edge(theta));
            let (a, b) = (theta.cos() * r * stretch, theta.sin() * r);
            [
                center[0] + along[0] * a + across[0] * b,
                center[1] + along[1] * a + across[1] * b,
            ]
        })
        .collect();
    smooth(points)
}

fn streak(from: Pt, direction: f64, length: f64, width: f64) -> Contour {
    let along = [direction.cos(), direction.sin()];
    let across = [-along[1], along[0]];
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for i in 0..=6 {
        let t = f64::from(i) / 6.0;
        let half = width * (1.0 - t).powf(1.3) + width * 0.06;
        let c = [
            from[0] + along[0] * length * t,
            from[1] + along[1] * length * t,
        ];
        left.push([c[0] + across[0] * half, c[1] + across[1] * half]);
        right.push([c[0] - across[0] * half, c[1] - across[1] * half]);
    }
    left.extend(right.into_iter().rev());
    smooth(left)
}

struct Arm {
    angle: f64,
    length: f64,
    width: f64,
}

fn body_outline(
    rand: &mut Rand,
    style: &str,
    radius: f64,
    angle: f64,
    arms: &[Arm],
    stretch: f64,
) -> Contour {
    let edge = wobble(
        rand,
        &[
            (2.0, 0.5),
            (3.0, 1.0),
            (4.0, 0.6),
            (6.0, 0.5),
            (9.0, 0.3),
            (13.0, 0.2),
        ],
    );
    let along = [angle.cos(), angle.sin()];
    let across = [-along[1], along[0]];
    let points = (0..240)
        .map(|i| {
            let theta = (f64::from(i) / 240.0) * TAU;
            let mut r = radius * (1.0 + 0.1 * edge(theta));
            for arm in arms {
                let gap = (((theta - arm.angle + PI * 3.0) % TAU) - PI).abs();
                if gap < arm.width {
                    r += arm.length
                        * if style == "splash" {
                            (1.0 - gap / arm.width).powf(2.2)
                        } else {
                            (0.5 + 0.5 * ((PI * gap) / arm.width).cos()).powf(1.6)
                        };
                }
            }
            let a = (theta - angle).cos() * r * stretch;
            let b = (theta - angle).sin() * r / stretch.sqrt();
            [along[0] * a + across[0] * b, along[1] * a + across[1] * b]
        })
        .collect();
    smooth(points)
}

/// A number written the way the original writes path numbers.
fn clean(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// SVG path data for a splatter that fills a `width` x `height` box.
pub fn splatter_shape_path(shape: &SplatterShape, width: f64, height: f64) -> String {
    let mut rand = Rand::new(shape.seed.round() as u32 + 1);
    let style = shape.style.as_str();
    let angle = shape.angle * PI / 180.0;
    let thrown = style == "splash";
    let spread = shape.spread;
    let radius = match style {
        "spray" => BODY * 0.35,
        "drip" => BODY * 0.9,
        _ if thrown => BODY * 0.55,
        _ => BODY,
    };
    let reach = radius + spread * (1.0 - radius) * 0.95;
    let aim = |rand: &mut Rand| {
        if thrown {
            angle + (rand.next() + rand.next() + rand.next() - 1.5) * 0.7
        } else {
            rand.next() * TAU
        }
    };
    let arm_count = if style == "spray" {
        0
    } else if thrown {
        7
    } else {
        5 + (rand.next() * 4.0).floor() as usize
    };
    let arms: Vec<Arm> = (0..arm_count)
        .map(|_| {
            let angle = aim(&mut rand);
            let length = radius
                * if thrown {
                    0.3 + 0.8 * rand.next()
                } else {
                    0.12 + 0.45 * rand.next().powf(1.5)
                };
            let width = if thrown {
                0.12 + 0.18 * rand.next()
            } else {
                0.24 + 0.26 * rand.next()
            };
            Arm {
                angle,
                length,
                width,
            }
        })
        .collect();
    let stretch = if thrown { 2.4 } else { 1.0 };
    let mut contours = vec![body_outline(
        &mut rand, style, radius, angle, &arms, stretch,
    )];
    let tip_of = |theta: f64, distance: f64| -> Pt {
        let a = (theta - angle).cos() * distance * stretch;
        let b = (theta - angle).sin() * distance / stretch.sqrt();
        [
            angle.cos() * a - angle.sin() * b,
            angle.sin() * a + angle.cos() * b,
        ]
    };
    // The original picks the arms first, then draws their drops: the order of draws is kept.
    let tipped: Vec<&Arm> = arms
        .iter()
        .filter(|arm| arm.length > radius * 0.3 && rand.next() < 0.6)
        .collect();
    for arm in tipped {
        let tip = tip_of(arm.angle, radius + arm.length * 0.95 + radius * 0.06);
        let size = radius * (0.06 + 0.05 * rand.next());
        contours.push(drop(&mut rand, tip, size, arm.angle, 1.2));
    }
    let dots = if style == "spray" {
        shape.count * 6.0
    } else {
        shape.count
    };
    let mut i = 0.0;
    while i < dots {
        let theta = aim(&mut rand);
        let t = rand.next().powf(if style == "spray" { 0.7 } else { 0.85 });
        let near = if thrown {
            radius * stretch * 1.05
        } else {
            radius * 1.15
        };
        let far = if thrown {
            radius * stretch + spread * 1.1
        } else {
            reach
        };
        let distance = near + (far - near) * t;
        let size = if style == "spray" {
            0.006 + 0.022 * (1.0 - t) * rand.next()
        } else {
            (0.075 - 0.05 * t) * (0.45 + 0.55 * rand.next())
        };
        let center = [theta.cos() * distance, theta.sin() * distance];
        contours.push(drop(
            &mut rand,
            center,
            size,
            theta,
            1.0 + if thrown { 1.2 } else { 0.4 } * t,
        ));
        i += 1.0;
    }
    let mut i = 0.0;
    while i < shape.streaks {
        let theta = if thrown {
            angle + (rand.next() - 0.5) * 0.5
        } else {
            aim(&mut rand)
        };
        let from = tip_of(theta, radius * 0.7);
        let length =
            (reach - radius * 0.4) * (0.5 + 0.5 * rand.next()) * if thrown { 1.25 } else { 1.0 };
        contours.push(streak(
            from,
            theta,
            length,
            radius * (0.05 + 0.05 * rand.next()),
        ));
        i += 1.0;
    }
    let mut i = 0.0;
    while i < shape.drips {
        let x = (rand.next() * 2.0 - 1.0) * radius * 0.7;
        let top = (radius * radius - x * x).max(0.0).sqrt() * 0.8;
        let run = (1.0 - top) * (0.35 + 0.6 * rand.next());
        let half = radius * (0.05 + 0.05 * rand.next());
        let mut points = vec![
            [x - half, top - radius * 0.2],
            [x - half * 0.9, top + run * 0.6],
            [x - half * 1.3, top + run],
        ];
        for k in 1..8 {
            let a = PI - (f64::from(k) / 8.0) * PI;
            points.push([x + a.cos() * half * 1.3, top + run + a.sin() * half * 1.3]);
        }
        points.extend([
            [x + half * 1.3, top + run],
            [x + half * 0.9, top + run * 0.6],
            [x + half, top - radius * 0.2],
        ]);
        contours.push(smooth(points));
        i += 1.0;
    }
    // Moved and shrunk (never stretched) so a thrown splash stays inside the box.
    let all = contours
        .iter()
        .flat_map(|c| std::iter::once(c.start).chain(c.segments.iter().flatten().copied()));
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in all {
        for k in 0..2 {
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    let fit = (1.96 / (high[0] - low[0]).max(high[1] - low[1])).min(1.0);
    let shift: [f64; 2] = std::array::from_fn(|k| {
        let middle = (high[k] + low[k]) / 2.0;
        let span = (high[k] - low[k]) * fit;
        if span > 1.96 || middle.abs() * fit + span / 2.0 > 0.98 {
            middle
        } else {
            0.0
        }
    });
    let size = [width, height];
    let point = |p: Pt| -> String {
        let v: [f64; 2] = std::array::from_fn(|k| {
            ((size[k] / 2.0 + (p[k] - shift[k]) * fit * size[k] / 2.0) * 100.0).round() / 100.0
        });
        format!("{} {}", clean(v[0]), clean(v[1]))
    };
    contours
        .iter()
        .map(|c| {
            let mut pieces = vec![format!("M{}", point(c.start))];
            for [c1, c2, end] in &c.segments {
                pieces.push(format!("C{} {} {}", point(*c1), point(*c2), point(*end)));
            }
            pieces.push("Z".into());
            pieces.join(" ")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Layer properties with a `splatter` shorthand replaced by the path it draws. The box is the
/// properties' width and height, else `size` (the layer's own on an update), else a
/// [`SPLATTER_SIZE`] square. A new splat with no paint given is ink black.
pub fn with_splatter(
    props: &mut Map<String, Value>,
    size: Option<(f64, f64)>,
    is_new: bool,
) -> Result<(), String> {
    let Some(given) = props.remove("splatter") else {
        return Ok(());
    };
    if matches!(given, Value::Null | Value::Bool(false)) {
        return Ok(());
    }
    let shape = splatter_options(&given)?;
    let own = |key: &str| props.get(key).and_then(Value::as_f64).filter(|n| *n > 0.0);
    let width = own("width").or(size.map(|s| s.0)).unwrap_or(SPLATTER_SIZE);
    let height = own("height")
        .or(size.map(|s| s.1))
        .unwrap_or(if size.is_some() { SPLATTER_SIZE } else { width });
    let painted = ["fill", "color", "colour", "fillColor"]
        .iter()
        .any(|k| props.contains_key(*k));
    if is_new {
        props.entry("width").or_insert(width.into());
        props.entry("height").or_insert(height.into());
        if !painted {
            props.insert("fill".into(), "#111111".into());
        }
    }
    props.insert(
        "path".into(),
        Value::String(splatter_shape_path(&shape, width, height)),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn splatter_draws_the_originals_paths_and_checks_its_fields() {
        // Lengths and ends of `engine/splatter.js` splatterPath(given, 200, 100).
        for (given, length, end) in [
            (
                json!({ "style": "splash", "seed": 7, "count": 3 }),
                16461,
                "C93.94 50.83 94.07 49.71 95.33 49.51 Z",
            ),
            (json!(true), 17583, "C92.48 11.89 92.74 11.86 92.96 11.87 Z"),
            (
                json!({ "style": "drip", "seed": 42 }),
                21419,
                "C93.83 50.32 98.31 50.32 99.35 53.07 Z",
            ),
            (
                json!({ "style": "spray", "seed": 3, "count": 10 }),
                50760,
                "C69.06 54.95 68.91 54.83 68.86 54.71 Z",
            ),
        ] {
            let path =
                splatter_shape_path(&splatter_options(&given).expect("options"), 200.0, 100.0);
            if let Ok(dump) = std::env::var("SPLAT_DUMP") {
                std::fs::write(
                    format!("{dump}-{}.txt", given["style"].as_str().unwrap_or("true")),
                    &path,
                )
                .ok();
            }
            assert_eq!((path.len(), path.ends_with(end)), (length, true), "{given}");
        }
        assert!(
            splatter_options(&json!({ "size": 2 }))
                .unwrap_err()
                .contains("no size")
        );
        assert!(
            splatter_options(&json!({ "count": 99 }))
                .unwrap_err()
                .contains("0 to 80")
        );
        let mut props = json!({ "splatter": "drip" })
            .as_object()
            .cloned()
            .expect("map");
        with_splatter(&mut props, None, true).expect("draws");
        assert_eq!(
            (
                props["width"].clone(),
                props["height"].clone(),
                props["fill"].clone()
            ),
            (json!(360.0), json!(360.0), json!("#111111"))
        );
        assert!(props["path"].as_str().is_some_and(|p| p.starts_with('M')));
    }
}
