//! cursor: a macOS-style pointer drawn by kino travels to a real button in your screenshot and
//! clicks it, or grabs a card and drags it.
//!
//! The pointer is vector paths in a group (arrow, pointing hand, closed hand), so it is crisp at
//! any size. Each leg eases out on an arc: x and y travel on two different curves, so the path
//! bows a little and never overshoots, and a longer leg takes longer (about the square root of
//! the distance, as a hand moves). A click squishes the pointer 3% and presses the target 2.5%.
//! A drag grabs the layer (the hand closes) and the layer follows the pointer a beat behind.
use super::fields::Input;
use super::kit::{ARRIVE, Curve, FADE, SETTLE, entering, hide, leaving, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Part, refuse};
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::values::{Fields, Object, create_layer, round, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

pub const CURSOR: Behavior = Behavior::new(cursor);

/// One pointer shape in a 24-unit-tall box (y down), with the point that clicks (the hotspot).
pub struct Shape {
    pub path: &'static str,
    pub fill: &'static str,
    pub stroke: &'static str,
    pub hot: [f64; 2],
}

/// The pointer's shapes: the classic arrow, the pointing hand (the fingertip clicks), the closed
/// hand that holds what it drags (the palm's middle holds the point) and the text I-beam.
pub static SHAPES: [(&str, Shape); 4] = [
    (
        "arrow",
        Shape {
            path: "M1 1L1 18.6L5.2 14.6L8.1 21.3L11 20L8.2 13.6L13.9 13.6Z",
            fill: "#000000",
            stroke: "#FFFFFF",
            hot: [1.0, 1.0],
        },
    ),
    (
        "hand",
        Shape {
            path: "M7.75 1C8.7 1 9.5 1.8 9.5 2.75L9.5 9.5C9.5 8.6 10.2 8 11 8C11.8 8 12.5 8.6 12.5 9.5L12.5 10.5C12.5 9.6 13.2 9 14 9C14.8 9 15.5 9.6 15.5 10.5L15.5 11.5C15.5 10.6 16.2 10 17 10C17.8 10 18.5 10.6 18.5 11.5L18.5 17C18.5 20.5 16.5 23 13 23L10.5 23C8.5 23 7.2 22.2 6 20.8L1.8 15.8C1.2 15.1 1.3 14.1 2 13.6C2.7 13.1 3.7 13.2 4.3 13.9L6 15.8L6 2.75C6 1.8 6.8 1 7.75 1Z",
            fill: "#FFFFFF",
            stroke: "#000000",
            hot: [7.75, 1.0],
        },
    ),
    (
        "grab",
        Shape {
            path: "M6 9C6 6.8 9.5 6.8 9.5 9C9.5 6.8 12.5 6.8 12.5 9C12.5 6.8 15.5 6.8 15.5 9.5C15.5 7.6 18.5 7.6 18.5 10.5L18.5 17C18.5 20.5 16.5 23 13 23L10.5 23C8.5 23 7.2 22.2 6 20.8L2.5 16.5C1.9 15.8 2 14.8 2.7 14.3C3.4 13.8 4.4 13.9 5 14.6L6 15.8Z",
            fill: "#FFFFFF",
            stroke: "#000000",
            hot: [12.0, 13.0],
        },
    ),
    (
        "text",
        Shape {
            path: "M5.5 1L10.5 1L10.5 2.6L8.8 2.6L8.8 21.4L10.5 21.4L10.5 23L5.5 23L5.5 21.4L7.2 21.4L7.2 2.6L5.5 2.6Z",
            fill: "#000000",
            stroke: "#FFFFFF",
            hot: [8.0, 12.0],
        },
    ),
];

/// The shape called `name`; the arrow when there is none of that name.
pub fn shape_named(name: &str) -> &'static Shape {
    let found = SHAPES.iter().find(|(shape, _)| *shape == name);
    &found.unwrap_or(&SHAPES[0]).1
}

/// Units tall every shape is drawn in.
pub const UNITS: f64 = 24.0;
/// Where every shape's hotspot sits in the group's own box (in units), so a change of shape never
/// jumps.
const HOT: [f64; 2] = [7.75, 1.0];
const BOX: [f64; 2] = [20.0, 24.0];

/// The x travel eases out hard (expo-out); the y travel a little softer: the path bows, no
/// overshoot.
const LEAD: Curve = Curve::Bezier([0.16, 1.0, 0.3, 1.0]);
const TRAIL: Curve = Curve::Bezier([0.33, 0.62, 0.24, 1.0]);
/// Seconds: a beat on the target before the press, the press, the spring back.
const HOVER: f64 = 0.1;
const PRESS: f64 = 0.07;
const RELEASE: f64 = 0.14;
/// The pointer squishes 3%, the target presses 2.5%, a dragged layer lifts 3% and lags this far.
const SQUISH: f64 = 0.97;
const PUSH: f64 = 0.975;
const LIFT: f64 = 1.03;
const LAG: f64 = 0.07;
/// A layer or group turned more than this many degrees is refused: the pointer's flat sums would
/// land beside the real pixels.
const TURN: f64 = 0.5;
/// Seconds the pointer takes to fade in.
const APPEAR: f64 = 0.15;

/// Seconds a leg of `distance` px takes in a frame whose shorter side is `side`: 0.35 to 1.1.
pub fn travel_seconds(distance: f64, side: f64) -> f64 {
    round((0.3 + 0.55 * (distance.max(0.0) / side).sqrt()).clamp(0.35, 1.1))
}

/// The pointer's shape `name` as path data scaled to a pointer `size` px tall: every number
/// scaled and rounded to two places.
pub fn cursor_path(name: &str, size: f64) -> String {
    let scale = size / UNITS;
    let path = shape_named(name).path;
    let mut scaled = String::new();
    let mut rest = path;
    while let Some(start) = rest.find(|letter: char| letter.is_ascii_digit() || letter == '-') {
        scaled.push_str(&rest[..start]);
        let tail = &rest[start..];
        let end = number_length(tail);
        let value: f64 = tail[..end].parse().unwrap_or(0.0);
        scaled.push_str(&round_to(value * scale, 2).to_string());
        rest = &tail[end..];
    }
    scaled.push_str(rest);
    scaled
}

/// How many characters a number at the start of `text` takes: an optional minus, digits, and a
/// decimal point with digits.
fn number_length(text: &str) -> usize {
    let digits = |from: usize| {
        text[from..]
            .find(|letter: char| !letter.is_ascii_digit())
            .unwrap_or(text.len() - from)
    };
    let mut end = usize::from(text.starts_with('-'));
    end += digits(end);
    if text[end..].starts_with('.') && digits(end + 1) > 0 {
        end += 1 + digits(end + 1);
    }
    end
}

/// A point in scene pixels.
#[derive(Debug, Clone, Copy)]
struct Spot {
    x: f64,
    y: f64,
}

/// A layer's box on screen, and the scale of the groups around it alone (which turns a scene
/// pixel move into the layer's own units).
struct Screen {
    area: RectBox,
    scale: [f64; 2],
}

/// A layer's box on screen at `time`: its own scale about its center, then each group around it,
/// nearest first (its place, then its scale about its center).
fn screen_box(ctx: &Ctx, layer: &str, time: f64) -> Result<Screen, BlocksError> {
    let own = ctx.state_at(layer, time)?;
    let mut groups = Vec::new();
    for parent in ctx.parents(layer) {
        groups.push(ctx.state_at(parent.string("id"), time)?);
    }
    let turned = |state: &kino_schema::Layer| {
        [Some(state.rotation), state.rotate_x, state.rotate_y]
            .iter()
            .flatten()
            .any(|degrees| degrees.abs() > TURN)
    };
    if turned(&own) || groups.iter().any(turned) {
        return ctx.refuse(format!(
            "cannot aim at {layer}: it or a group around it is turned at {} s; give to:[x, y] in scene pixels instead.",
            round(time)
        ));
    }
    let (sx, sy) = (own.scale_x.abs(), own.scale_y.abs());
    let mut area = RectBox::new(
        own.x + (own.width * (1.0 - sx)) / 2.0,
        own.y + (own.height * (1.0 - sy)) / 2.0,
        own.width * sx,
        own.height * sy,
    );
    let mut scale = [1.0, 1.0];
    for state in &groups {
        let (gx, gy) = (state.scale_x.abs(), state.scale_y.abs());
        area = RectBox::new(
            state.x + state.width / 2.0 + (area.x - state.width / 2.0) * gx,
            state.y + state.height / 2.0 + (area.y - state.height / 2.0) * gy,
            area.width * gx,
            area.height * gy,
        );
        scale[0] *= gx;
        scale[1] *= gy;
    }
    Ok(Screen { area, scale })
}

/// Whether a layer and every group around it are on screen at `time`.
fn on_screen(ctx: &Ctx, layer: &str, time: f64) -> bool {
    ctx.shown_at(layer, time)
        && ctx
            .parents(layer)
            .iter()
            .all(|parent| ctx.shown_at(parent.string("id"), time))
}

/// Whether two boxes overlap.
fn overlaps(a: RectBox, b: RectBox) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

/// A stop's layer.
fn layer_of(stop: &Value) -> Option<&str> {
    stop.get("layer").and_then(Value::as_str)
}

/// [x, y] from a stop's or a field's point.
fn point_of(value: Option<&Value>) -> Option<[f64; 2]> {
    let pair = value?.as_array()?;
    Some([pair.first()?.as_f64()?, pair.get(1)?.as_f64()?])
}

/// The scene point a stop names at `time`: [x, y] in scene pixels, or a point in a layer's box
/// ([x, y] in percent, the center when missing).
fn spot_of(
    ctx: &Ctx,
    stop: &Value,
    point: Option<[f64; 2]>,
    time: f64,
) -> Result<Spot, BlocksError> {
    let given = point_of(stop.get("point"));
    let Some(layer) = layer_of(stop) else {
        let [x, y] = given.unwrap_or([0.0, 0.0]);
        return Ok(Spot { x, y });
    };
    let area = screen_box(ctx, layer, time)?.area;
    let [across, down] = given.or(point).unwrap_or([50.0, 50.0]);
    Ok(Spot {
        x: round_to(area.x + (area.width * across) / 100.0, 1),
        y: round_to(area.y + (area.height * down) / 100.0, 1),
    })
}

/// One stretch of the pointer's trip: a glide to a stop, and the press there when there is one.
struct Leg<'a> {
    stop: &'a Value,
    from: Spot,
    to: Spot,
    start: f64,
    travel: f64,
    arrive: f64,
    press: Option<f64>,
}

/// The timeline: each leg starts where the last ended, its length set by its distance. Returns
/// the legs and when the last one is over.
fn plan_legs<'a>(
    ctx: &Ctx,
    stops: &'a [Value],
    input: &Object,
    start: Spot,
    side: f64,
) -> Result<(Vec<Leg<'a>>, f64), BlocksError> {
    let point = point_of(input.get("point"));
    let dragging = input.has("drag");
    let clicks = input.flag("click") != Some(false);
    let mut time = ctx.start + APPEAR;
    let mut at = start;
    let mut legs = Vec::new();
    for (index, stop) in stops.iter().enumerate() {
        // Aim at where the target will be when the pointer gets there.
        let mut to = spot_of(ctx, stop, point, time + 0.6)?;
        let travel = travel_seconds((to.x - at.x).hypot(to.y - at.y), side);
        if layer_of(stop).is_some() {
            to = spot_of(ctx, stop, point, time + travel)?;
        }
        let arrive = round(time + travel);
        let grabs = dragging && index == 0;
        let pressed = layer_of(stop).is_some() && (grabs || (clicks && !dragging));
        let press = pressed.then(|| round(arrive + HOVER));
        legs.push(Leg {
            stop,
            from: at,
            to,
            start: time,
            travel,
            arrive,
            press,
        });
        time = match press {
            Some(press) => press + PRESS + RELEASE + 0.12,
            None => arrive + 0.18,
        };
        at = to;
    }
    Ok((legs, time))
}

/// Where the pointer comes in: the `from` stop, or below and right of the first stop (kept inside
/// the frame, so the pointer is seen arriving).
fn entry_spot(
    ctx: &Ctx,
    input: &Object,
    stops: &[Value],
    size: f64,
    side: f64,
) -> Result<Spot, BlocksError> {
    let point = point_of(input.get("point"));
    let Some(first) = stops.first() else {
        return Ok(Spot { x: 0.0, y: 0.0 });
    };
    let guess = spot_of(ctx, first, point, ctx.start + 0.6)?;
    if let Some(from) = input.entries("from").and_then(<[Value]>::first) {
        return spot_of(ctx, from, point, ctx.start);
    }
    let (x, y) = (
        round_to(guess.x + side * 0.22, 1),
        round_to(guess.y + side * 0.3, 1),
    );
    Ok(Spot {
        x: x.max(size).min(ctx.frame.width - size),
        y: y.max(size).min(ctx.frame.height - size),
    })
}

/// The group the pointer rides in and its shapes: one at a time shows.
struct Pointer {
    group: Part,
    travel: Part,
    /// The closed hand, when the pointer drags.
    grab: Part,
    size: f64,
}

impl Pointer {
    /// Where the group's corner sits for a hotspot at `spot`.
    fn place(&self, spot: Spot) -> Spot {
        let scale = self.size / UNITS;
        Spot {
            x: round_to(spot.x - HOT[0] * scale, 1),
            y: round_to(spot.y - HOT[1] * scale, 1),
        }
    }
}

/// One shape of the pointer, a path inside the group.
fn shape_layer(name: &str, size: f64) -> Object {
    let scale = size / UNITS;
    let shape = shape_named(name);
    let width = round_to(BOX[0] * scale + 2.0 * scale, 1);
    let height = round_to(size, 1);
    create_layer(
        LayerType::Path,
        json!({
            "x": round_to((HOT[0] - shape.hot[0]) * scale, 1),
            "y": round_to((HOT[1] - shape.hot[1]) * scale, 1),
            "width": width, "height": height,
            "path": cursor_path(name, size),
            "pathBounds": { "x": 0, "y": 0, "width": width, "height": height },
            "fill": shape.fill, "stroke": shape.stroke,
            "strokeWidth": round_to((1.25 * scale).max(1.0), 2),
            "role": "ui", "allowOverlap": true,
            "shadow": { "color": "#00000066", "x": 0,
                "y": round_to(size * 0.05, 1), "blur": round_to(size * 0.16, 1) },
        }),
    )
}

/// The pointer: a group whose hotspot rides the legs, one path per shape used. Only one shape
/// shows at a time.
fn add_pointer(ctx: &mut Ctx, start: Spot, size: f64, shape: &str, dragging: bool) -> Pointer {
    let scale = size / UNITS;
    let corner = Spot {
        x: round_to(start.x - HOT[0] * scale, 1),
        y: round_to(start.y - HOT[1] * scale, 1),
    };
    let group = create_layer(
        LayerType::Group,
        json!({
            "x": corner.x, "y": corner.y,
            "width": round_to(BOX[0] * scale, 1), "height": round_to(BOX[1] * scale, 1),
            "role": "ui", "allowOverlap": true,
        }),
    );
    let group = ctx.add("pointer", group);
    let travel = ctx.add_in(group, shape, shape_layer(shape, size));
    let grab = if dragging && shape != "grab" {
        let grab = ctx.add_in(group, "grab", shape_layer("grab", size));
        ctx.animate(grab, "start-hidden", hide(ctx.start));
        grab
    } else {
        travel
    };
    let fade = entering(
        "Pointer in",
        span(ctx.start, APPEAR),
        FADE,
        json!({ "opacity": 0.0 }),
        json!({ "opacity": 1.0 }),
    );
    ctx.animate(group, "in", fade);
    Pointer {
        group,
        travel,
        grab,
        size,
    }
}

/// The scale of a layer's own state, [x, y].
fn scale_of(state: &kino_schema::Layer) -> [f64; 2] {
    [state.scale_x, state.scale_y]
}

/// The glide of a leg: x and y on two different curves, so the path bows instead of running
/// straight.
fn glide(ctx: &mut Ctx, pointer: &Pointer, leg: &Leg, number: usize) {
    let from = pointer.place(leg.from);
    let to = pointer.place(leg.to);
    for (axis, from, to, curve) in [("x", from.x, to.x, LEAD), ("y", from.y, to.y, TRAIL)] {
        if to != from {
            let glide = motion(
                "Glide",
                span(leg.start, leg.travel),
                curve,
                json!({ axis: from }),
                json!({ axis: to }),
            );
            ctx.animate(pointer.group, &format!("leg{number}-{axis}"), glide);
        }
    }
}

/// The pointer squishes at a press and springs back (a grab holds it squished until the drop).
fn squish(ctx: &mut Ctx, pointer: &Pointer, press: f64, count: usize, grabs: bool) {
    let flat = json!({ "scaleX": 1.0, "scaleY": 1.0 });
    let squished = json!({ "scaleX": SQUISH, "scaleY": SQUISH });
    let down = motion(
        "Press",
        span(press, PRESS),
        ARRIVE,
        flat.clone(),
        squished.clone(),
    );
    ctx.animate(pointer.group, &format!("press{count}"), down);
    if !grabs {
        let up = motion(
            "Release",
            span(press + PRESS, RELEASE),
            SETTLE,
            squished,
            flat,
        );
        ctx.animate(pointer.group, &format!("release{count}"), up);
    }
}

/// The button presses in and springs back, about its own center.
fn press_target(ctx: &mut Ctx, layer: &str, press: f64, count: usize) -> Result<(), BlocksError> {
    let state = ctx.state_at(layer, press)?;
    let [sx, sy] = scale_of(&state);
    let target = ctx.inside(layer, "layer")?.layer;
    let pushed = json!({ "scaleX": round_to(sx * PUSH, 4), "scaleY": round_to(sy * PUSH, 4) });
    let rest = json!({ "scaleX": sx, "scaleY": sy });
    let down = motion(
        "Pressed",
        span(press, PRESS),
        ARRIVE,
        rest.clone(),
        pushed.clone(),
    );
    ctx.animate_layer(target, "target", &format!("press{count}"), down);
    let up = motion("Released", span(press + PRESS, RELEASE), FADE, pushed, rest);
    ctx.animate_layer(target, "target", &format!("release{count}"), up);
    Ok(())
}

/// The legs' glides, presses and the cues of each press.
fn run_legs(
    ctx: &mut Ctx,
    pointer: &Pointer,
    legs: &[Leg],
    dragging: bool,
) -> Result<Vec<Value>, BlocksError> {
    let mut cues = Vec::new();
    let mut count = 0;
    for (index, leg) in legs.iter().enumerate() {
        glide(ctx, pointer, leg, index + 1);
        let (Some(press), Some(layer)) = (leg.press, layer_of(leg.stop)) else {
            continue;
        };
        count += 1;
        let grabs = dragging && index == 0;
        if !ctx.reduced {
            squish(ctx, pointer, press, count, grabs);
        }
        if grabs {
            ctx.animate(pointer.travel, "grab-hide", hide(press));
            ctx.animate(pointer.grab, "grab-show", show(press));
        } else if !ctx.reduced {
            press_target(ctx, layer, press, count)?;
        }
        let name = match (count, grabs) {
            (1, true) => format!("{}.grab", ctx.id),
            (1, false) => format!("{}.click", ctx.id),
            _ => format!("{}.click{count}", ctx.id),
        };
        cues.push(json!({ "name": name, "time": press }));
    }
    Ok(cues)
}

/// The dragged layer lifts 3%, follows each leg a beat behind, and settles at the drop. Returns
/// the drop time.
fn drag(ctx: &mut Ctx, pointer: &Pointer, legs: &[Leg]) -> Result<Option<f64>, BlocksError> {
    let (Some(first), Some(last)) = (legs.first(), legs.last()) else {
        return Ok(None);
    };
    let (Some(layer_id), Some(press)) = (layer_of(first.stop), first.press) else {
        return Ok(None);
    };
    let grabbed = ctx.state_at(layer_id, press)?;
    let layer = ctx.inside(layer_id, "drag")?.layer;
    let [sx, sy] = scale_of(&grabbed);
    let rest = json!({ "scaleX": sx, "scaleY": sy });
    let lifted = json!({ "scaleX": round_to(sx * LIFT, 4), "scaleY": round_to(sy * LIFT, 4) });
    let lift = motion(
        "Lift",
        span(press, PRESS + RELEASE),
        SETTLE,
        rest.clone(),
        lifted.clone(),
    );
    ctx.animate_layer(layer, "drag", "lift", lift);
    let mut offset = Spot {
        x: grabbed.x,
        y: grabbed.y,
    };
    for (index, leg) in legs.iter().skip(1).enumerate() {
        // The pointer moves in scene pixels; inside a scaled group the layer moves in its
        // group's units.
        let scale = screen_box(ctx, layer_id, leg.arrive)?.scale;
        let next = Spot {
            x: round_to(offset.x + (leg.to.x - leg.from.x) / scale[0], 1),
            y: round_to(offset.y + (leg.to.y - leg.from.y) / scale[1], 1),
        };
        for (axis, from, to, curve) in [
            ("x", offset.x, next.x, LEAD),
            ("y", offset.y, next.y, TRAIL),
        ] {
            if to != from {
                let follow = motion(
                    "Follow",
                    span(leg.start + LAG, leg.travel),
                    curve,
                    json!({ axis: from }),
                    json!({ axis: to }),
                );
                ctx.animate_layer(
                    layer,
                    "drag",
                    &format!("follow{}-{axis}", index + 1),
                    follow,
                );
            }
        }
        offset = next;
    }
    raise_over_crossed(ctx, layer_id, &grabbed, offset, press)?;
    let drop = round(last.arrive + LAG + 0.05);
    let land = motion("Drop", span(drop, RELEASE), SETTLE, lifted, rest);
    ctx.animate_layer(layer, "drag", "drop", land);
    if !ctx.reduced {
        let squished = json!({ "scaleX": SQUISH, "scaleY": SQUISH });
        let flat = json!({ "scaleX": 1.0, "scaleY": 1.0 });
        let let_go = motion("Let go", span(drop, RELEASE), SETTLE, squished, flat);
        ctx.animate(pointer.group, "drop", let_go);
    }
    ctx.animate(pointer.grab, "drop-hide", hide(drop));
    ctx.animate(pointer.travel, "drop-show", show(drop));
    Ok(Some(drop))
}

/// The lifted layer rides above what it crosses: the highest neighbor in its group that overlaps
/// its way from grab to drop (a full-size backdrop or overlay is left where it is).
fn raise_over_crossed(
    ctx: &mut Ctx,
    layer: &str,
    grabbed: &kino_schema::Layer,
    dropped: Spot,
    press: f64,
) -> Result<(), BlocksError> {
    let sweep = RectBox::new(
        grabbed.x.min(dropped.x),
        grabbed.y.min(dropped.y),
        (dropped.x - grabbed.x).abs() + grabbed.width,
        (dropped.y - grabbed.y).abs() + grabbed.height,
    );
    let room = match ctx.parents(layer).first() {
        Some(parent) => {
            let state = ctx.state_at(parent.string("id"), press)?;
            (state.width, state.height)
        }
        None => (ctx.frame.width, ctx.frame.height),
    };
    let mut crossed = None;
    for other in ctx.siblings(layer) {
        let id = other.string("id");
        let state = ctx.state_at(id, press)?;
        let backdrop = state.width >= room.0 * 0.9 && state.height >= room.1 * 0.9;
        let area = RectBox::new(state.x, state.y, state.width, state.height);
        if !backdrop && overlaps(sweep, area) {
            crossed = Some(id);
        }
    }
    if let Some(crossed) = crossed.filter(|crossed| ctx.order(crossed) > ctx.order(layer)) {
        ctx.raise(layer, crossed);
    }
    Ok(())
}

fn cursor(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let side = ctx.frame.width.min(ctx.frame.height);
    let size = input.amount("size").unwrap_or(whole(side * 0.06));
    let dragging = input.has("drag");
    let mut stops: Vec<Value> = Vec::new();
    if let Some(layer) = input.text("drag") {
        stops.push(json!({ "layer": layer }));
    }
    stops.extend(input.entries("to").unwrap_or_default().iter().cloned());
    if dragging && stops.len() < 2 {
        return ctx.refuse("drag needs to: where the layer is dropped.");
    }
    let shape = input
        .text("state")
        .unwrap_or(if dragging { "hand" } else { "arrow" });
    let start = entry_spot(ctx, input, &stops, size, side)?;
    let (legs, time) = plan_legs(ctx, &stops, input, start, side)?;
    check_legs(ctx, &legs)?;
    let Some(last) = legs.last() else {
        return ctx.refuse("needs somewhere to go.");
    };
    let fade_at = round(time + input.amount("hold").unwrap_or(0.6));
    let end = round(ctx.scene_duration.min(fade_at + 0.2));

    let pointer = add_pointer(ctx, start, size, shape, dragging);
    let mut cues = run_legs(ctx, &pointer, &legs, dragging)?;
    if dragging && let Some(drop) = drag(ctx, &pointer, &legs)? {
        cues.push(json!({ "name": format!("{}.drop", ctx.id), "time": drop }));
        let layer = layer_of(legs[0].stop).unwrap_or_default();
        ctx.note(format!(
            "{layer} is dragged to {}, {} and dropped at {drop} s",
            last.to.x, last.to.y
        ));
    }
    if end < ctx.scene_duration - 1e-6 {
        let out = leaving(
            "Pointer out",
            span(fade_at, 0.2),
            FADE,
            json!({ "opacity": 1.0 }),
            json!({ "opacity": 0.0 }),
        );
        ctx.animate(pointer.group, "out", out);
        ctx.animate(pointer.group, "gone", hide(end));
    }
    let reaches = match layer_of(last.stop) {
        Some(layer) => layer.to_string(),
        None => format!("{}, {}", last.to.x, last.to.y),
    };
    ctx.note(format!(
        "the pointer reaches {reaches} at {} s",
        last.arrive
    ));
    Ok(Finish {
        end: Some(end),
        cues,
        ..Finish::default()
    })
}

/// A click or grab on a layer that is not on screen would press empty pixels, and the last click
/// or drop must finish inside the scene.
fn check_legs(ctx: &Ctx, legs: &[Leg]) -> Result<(), BlocksError> {
    for leg in legs {
        if let (Some(press), Some(layer)) = (leg.press, layer_of(leg.stop))
            && !on_screen(ctx, layer, press)
        {
            return refuse(format!(
                "cursor: {layer} is not on screen at {press} s; start the cursor after it appears."
            ));
        }
    }
    let Some(last) = legs.last() else {
        return Ok(());
    };
    let done = round(last.press.unwrap_or(last.arrive) + LAG + 0.05 + RELEASE);
    if done > ctx.scene_duration {
        return ctx.refuse(format!(
            "needs the scene to last to {done} s (it ends at {} s); start it earlier, use fewer stops, or retime the scene.",
            ctx.scene_duration
        ));
    }
    Ok(())
}
