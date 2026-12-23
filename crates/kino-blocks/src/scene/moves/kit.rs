//! Small pieces every move builds with: named curves, animation records, and the math for
//! scaling a layer about a point. Times are seconds on the scene's clock, positions are scene
//! pixels, and a layer scales and turns about the center of its box.
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::style::Frame;
use crate::scene::values::{Fields, Object, object, round, round_to, whole};
use kino_anim::{EffectParamType, effect_definition};
use serde_json::{Value, json};

/// How an animation moves through its time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Curve {
    Bezier([f64; 4]),
    /// This many held poses.
    Steps(u32),
}

/// Speeds up all the way: a camera pushing into something it will pass through.
pub const ACCELERATE: Curve = Curve::Bezier([0.7, 0.0, 0.84, 0.0]);
/// Starts fast, lands soft: a shot arriving after a fast move.
pub const SETTLE: Curve = Curve::Bezier([0.16, 1.0, 0.3, 1.0]);
/// Slow, fast, slow, quickest in the middle: a whip or a flight across the frame.
pub const WHIP: Curve = Curve::Bezier([0.65, 0.0, 0.35, 1.0]);
/// A strong in-and-out for a layer flying to its place.
pub const FLY: Curve = Curve::Bezier([0.76, 0.0, 0.24, 1.0]);
/// A quick, soft arrival for small things (words, labels).
pub const ARRIVE: Curve = Curve::Bezier([0.22, 1.0, 0.36, 1.0]);
/// A gentle drift that never looks mechanical.
pub const DRIFT: Curve = Curve::Bezier([0.37, 0.0, 0.63, 1.0]);
/// Leaving: slow start, gone fast.
pub const LEAVE: Curve = Curve::Bezier([0.55, 0.0, 1.0, 0.45]);
/// A fade that is neither linear nor bouncy.
pub const FADE: Curve = Curve::Bezier([0.33, 0.0, 0.67, 1.0]);
pub const LINEAR: Curve = Curve::Bezier([0.0, 0.0, 1.0, 1.0]);

const NAMED: [(&str, Curve); 9] = [
    ("linear", LINEAR),
    ("accelerate", ACCELERATE),
    ("settle", SETTLE),
    ("whip", WHIP),
    ("fly", FLY),
    ("arrive", ARRIVE),
    ("drift", DRIFT),
    ("leave", LEAVE),
    ("fade", FADE),
];

/// Curve names a move's ease field takes.
pub const EASE_NAMES: [&str; 9] = [
    "linear",
    "accelerate",
    "settle",
    "whip",
    "fly",
    "arrive",
    "drift",
    "leave",
    "fade",
];

/// A curve by name ("accelerate"), as four bezier numbers, or "steps-4".
pub fn curve_of(value: &Value, label: &str) -> Result<Curve, BlocksError> {
    let refuse = |message: String| Err(BlocksError::Recipe(message));
    if let Some(count) = value
        .as_str()
        .and_then(|name| name.strip_prefix("steps-"))
        .filter(|count| count.len() <= 3)
        .and_then(|count| count.parse::<u32>().ok())
    {
        if !(1..=100).contains(&count) {
            return refuse(format!("{label} steps-n takes n from 1 to 100."));
        }
        return Ok(Curve::Steps(count));
    }
    if let Some(list) = value.as_array() {
        let numbers: Vec<f64> = list.iter().filter_map(Value::as_f64).collect();
        let share = |number: f64| (0.0..=1.0).contains(&number);
        if let Ok(curve) = <[f64; 4]>::try_from(numbers)
            && list.len() == 4
            && share(curve[0])
            && share(curve[2])
            && curve[1].abs() <= 3.0
            && curve[3].abs() <= 3.0
        {
            return Ok(Curve::Bezier(curve));
        }
        return refuse(format!(
            "{label} as a bezier is [x1, y1, x2, y2] with x1 and x2 from 0 to 1, such as [0.5, 0, 0, 1]."
        ));
    }
    let named = NAMED
        .iter()
        .find(|(name, _)| value.as_str() == Some(*name))
        .map(|(_, curve)| *curve);
    match named {
        Some(curve) => Ok(curve),
        None => refuse(format!("{label} is {}.", super::fields::curve_hint())),
    }
}

/// When a beat starts and how long it lasts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub start: f64,
    pub duration: f64,
}

pub const fn span(start: f64, duration: f64) -> Span {
    Span { start, duration }
}

impl Span {
    pub fn end(self) -> f64 {
        self.start + self.duration
    }
}

fn record(name: &str, kind: &str, span: Span, easing: Curve) -> Object {
    let mut made = object(json!({
        "name": name, "kind": kind,
        "start": round(span.start), "duration": round(span.duration.max(0.001)),
    }));
    match easing {
        Curve::Bezier(curve) => made.put("easing", json!(curve)),
        Curve::Steps(count) => {
            made.put("easing", "steps");
            made.put("intensity", count);
        }
    }
    made
}

fn moving(name: &str, kind: &str, span: Span, easing: Curve, from: Value, to: Value) -> Object {
    let mut made = record(name, kind, span, easing);
    made.extend(object(json!({
        "unit": "layer", "stagger": 0.0, "order": "forward", "from": from, "to": to,
    })));
    made
}

/// A change of the layer while it stays on screen.
pub fn motion(name: &str, span: Span, easing: Curve, from: Value, to: Value) -> Object {
    moving(name, "custom", span, easing, from, to)
}

/// An entrance: the layer is hidden before it starts.
pub fn entering(name: &str, span: Span, easing: Curve, from: Value, to: Value) -> Object {
    moving(name, "in", span, easing, from, to)
}

/// An exit: the layer is hidden after it ends.
pub fn leaving(name: &str, span: Span, easing: Curve, from: Value, to: Value) -> Object {
    moving(name, "out", span, easing, from, to)
}

/// Stops a test or debug build that gives an effect a setting, or a choice, its catalog entry does
/// not have. The renderer would leave it out without a word, so the look would not be what the
/// code says.
pub(crate) fn assert_effect_has(key: &str, sides: [&Value; 2]) {
    if !cfg!(debug_assertions) {
        return;
    }
    let known = effect_definition(key).expect("the effect is in the catalog");
    for (name, value) in sides.into_iter().filter_map(Value::as_object).flatten() {
        let Some(setting) = known.param(name) else {
            panic!("{key} has no setting {name}");
        };
        if setting.param_type == EffectParamType::Enum {
            let listed = |choice: &str| setting.options.iter().any(|(option, _)| option == choice);
            assert!(
                value.as_str().is_some_and(listed),
                "{key} {name} cannot be {value}"
            );
        }
    }
}

/// An effect (zoom-blur, rgb-shift, sparks, ...); `to` holds its settings, `from` (or null)
/// the ones it starts at.
pub fn effect(name: &str, key: &str, span: Span, easing: Curve, from: Value, to: Value) -> Object {
    assert_effect_has(key, [&from, &to]);
    let mut made = record(name, "effect", span, easing);
    made.put("effect", key);
    if !from.is_null() {
        made.put("from", from);
    }
    made.put("to", to);
    made
}

/// A color written as #RRGGBB, in either case.
pub fn is_hex(color: &str) -> bool {
    color.len() == 7
        && color.starts_with('#')
        && color[1..].chars().all(|digit| digit.is_ascii_hexdigit())
}

/// The same record with one more field, such as keepStill on an effect.
pub fn with(record: Object, key: &str, value: impl Into<Value>) -> Object {
    let mut record = record;
    record.put(key, value);
    record
}

/// An instant hide at `start`.
pub fn hide(start: f64) -> Object {
    object(json!({ "name": "Hide", "kind": "hide", "start": round(start) }))
}

/// An instant show at `start`.
pub fn show(start: f64) -> Object {
    object(json!({ "name": "Show", "kind": "show", "start": round(start) }))
}

/// How a text layer's words change.
#[derive(Debug, Clone, Copy)]
pub struct TextChange {
    pub out_seconds: f64,
    pub in_seconds: f64,
    pub distance: f64,
}

impl Default for TextChange {
    fn default() -> Self {
        Self {
            out_seconds: 0.14,
            in_seconds: 0.24,
            distance: 14.0,
        }
    }
}

/// New words on a text layer at `start`: the old ones blur out, the new ones slide up.
pub fn change_text(start: f64, text: &str, change: TextChange) -> Object {
    let bezier = |curve: Curve| match curve {
        Curve::Bezier(numbers) => json!(numbers),
        Curve::Steps(count) => json!(count),
    };
    object(json!({
        "name": "Change text", "kind": "change-text", "start": round(start), "text": text, "overlap": false,
        "out": {"preset": "blur-out", "duration": round(change.out_seconds), "easing": bezier(LEAVE),
            "unit": "layer", "stagger": 0.0, "order": "forward"},
        "in": {"preset": "slide-up", "duration": round(change.in_seconds), "easing": bezier(ARRIVE),
            "unit": "layer", "stagger": 0.0, "order": "forward", "distance": whole(change.distance)},
    }))
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

pub const fn point(x: f64, y: f64) -> Point {
    Point { x, y }
}

/// A layer's box.
pub fn box_of(layer: &Object) -> RectBox {
    RectBox {
        x: layer.number("x"),
        y: layer.number("y"),
        width: layer.number("width"),
        height: layer.number("height"),
    }
}

pub fn center_of(area: RectBox) -> Point {
    point(area.x + area.width / 2.0, area.y + area.height / 2.0)
}

/// Where a layer's corner must be when it is scaled by `scale` about its center, so that `at`
/// stays where it is: the camera pushes into that point.
pub fn scaled_about(area: RectBox, at: Point, scale: f64) -> Point {
    let center = center_of(area);
    point(
        round_to(area.x + (at.x - center.x) * (1.0 - scale), 1),
        round_to(area.y + (at.y - center.y) * (1.0 - scale), 1),
    )
}

/// A point in percent of a box, in scene pixels; the box's center when left out.
pub fn point_in(area: RectBox, percent: Option<[f64; 2]>) -> Point {
    match percent {
        Some([x, y]) => point(
            area.x + (area.width * x) / 100.0,
            area.y + (area.height * y) / 100.0,
        ),
        None => center_of(area),
    }
}

/// How much of the frame a box covers (0 to 1), counting only the part inside the frame.
pub fn frame_share(area: RectBox, frame: Frame) -> f64 {
    let width = ((area.x + area.width).min(frame.width) - area.x.max(0.0)).max(0.0);
    let height = ((area.y + area.height).min(frame.height) - area.y.max(0.0)).max(0.0);
    (width * height) / (frame.width * frame.height)
}

fn channels(color: &str) -> [f64; 3] {
    std::array::from_fn(|index| {
        let part = color.get(1 + index * 2..3 + index * 2).unwrap_or("00");
        f64::from(u8::from_str_radix(part, 16).unwrap_or(0))
    })
}

/// A color mixed toward another by `amount` (0 keeps the first).
pub fn mix(color: &str, other: &str, amount: f64) -> String {
    let (from, to) = (channels(color), channels(other));
    let part = |index: usize| whole(from[index] + (to[index] - from[index]) * amount) as u8;
    format!("#{:02X}{:02X}{:02X}", part(0), part(1), part(2))
}

/// Relative luminance of a color (0 black to 1 white).
pub fn luminance(color: &str) -> f64 {
    let [r, g, b] = channels(color).map(|value| {
        let share = value / 255.0;
        if share <= 0.03928 {
            share / 12.92
        } else {
            ((share + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The contrast ratio of two colors (1 to 21).
pub fn contrast(a: &str, b: &str) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
