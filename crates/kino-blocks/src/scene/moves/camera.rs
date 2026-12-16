//! The two camera accents any layer can take: punch-in and shake.
//!
//! A punch-in snaps the frame closer on a point in a few frames, holds, then eases back, cuts back
//! or stays. A shake is random (noise that dies down), impact (a jolt that swings back and settles)
//! or handheld (slow drift for a long stretch of a shot). Both hold the keys they move for their
//! whole length, so a layer that moves those keys itself meanwhile is refused.
use super::fields::Input;
use super::kit::{
    Curve, DRIFT, FADE, SETTLE, box_of, effect, motion, point_in, scaled_about, span, with,
};
use super::runner::{Behavior, Ctx, Finish, Pacing, Timing, refuse};
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::values::{Fields, Object, round, round_to, whole};
use kino_schema::Layer;
use serde_json::{Value, json};
use std::f64::consts::PI;

pub const PUNCH_IN: Behavior = Behavior::new(punch_in)
    .timing(punch_timing)
    .lands(punch_lands);
pub const SHAKE: Behavior = Behavior::new(shake).timing(shake_timing);

/// One frame at 30 fps.
const FRAME: f64 = 1.0 / 30.0;
/// The slow breath of scale a handheld shake adds: one swing about every 2.5 s.
const BREATH_RATE: f64 = 0.4;
/// Jumps to the end value at once; the move's own easing shapes a ramp or a wiggle.
const SNAP: Curve = Curve::Bezier([0.0, 1.0, 0.0, 1.0]);
/// The seeds a shake's noise draws from.
const SEEDS: [f64; 6] = [5.0, 11.0, 23.0, 37.0, 61.0, 97.0];

/// A shake style's defaults (strength in px at 1080p).
struct Style {
    strength: f64,
    frequency: f64,
    rotation: f64,
    decay: f64,
    length: f64,
    kick: f64,
}

fn style_of(name: &str) -> Style {
    match name {
        "impact" => Style {
            strength: 36.0,
            frequency: 10.0,
            rotation: 0.8,
            decay: 0.99,
            length: 0.4,
            kick: 0.03,
        },
        "handheld" => Style {
            strength: 10.0,
            frequency: 0.7,
            rotation: 0.3,
            decay: 0.0,
            length: 3.0,
            kick: 0.006,
        },
        _ => Style {
            strength: 18.0,
            frequency: 8.0,
            rotation: 0.8,
            decay: 0.85,
            length: 0.5,
            kick: 0.0,
        },
    }
}

fn back_time(snap: f64) -> f64 {
    (snap * 2.5).max(0.18)
}

/// A layer's own move of one of `keys` that plays inside [from, to] seconds.
fn moves_inside(ctx: &Ctx, id: &str, keys: &[&str], from: f64, to: f64) -> Option<Object> {
    let inside = |animation: &Object| {
        let start = animation.number("start");
        let by_layer = animation.get("unit").is_none_or(|unit| unit == "layer");
        let named = ["from", "to"]
            .iter()
            .filter_map(|end| animation.get(*end)?.as_object())
            .flat_map(|pose| pose.keys())
            .any(|key| keys.contains(&key.as_str()));
        matches!(animation.string("kind"), "in" | "out" | "custom")
            && by_layer
            && named
            && start < to - 1e-6
            && start + animation.number("duration") > from + 1e-6
    };
    ctx.enabled_on(id).into_iter().find(inside)
}

fn refuse_own_move(
    ctx: &Ctx,
    name: &str,
    layer: &Object,
    keys: &[&str],
    (from, to): (f64, f64),
) -> Result<(), BlocksError> {
    let id = layer.string("id");
    let Some(own) = moves_inside(ctx, id, keys, from, to) else {
        return Ok(());
    };
    let start = own.number("start");
    refuse(format!(
        "{name}: {id} already moves its place or size from {} to {} s, inside the {name} ({} to {} s); put the {name} before or after that move, or on another layer.",
        round(start),
        round(start + own.number("duration")),
        round(from),
        round(to)
    ))
}

fn punch_length(input: &Object) -> f64 {
    let snap = input.amount("in").unwrap_or(0.1);
    let hold = input.amount("hold").unwrap_or(0.5);
    let tail = match input.text("out").unwrap_or("back") {
        "back" => back_time(snap),
        "cut" => FRAME,
        _ => 0.0,
    };
    snap + hold + tail
}

fn punch_timing(input: &Object, _: Pacing) -> Timing {
    Timing {
        length: Some(round(punch_length(input))),
        shortest: None,
    }
}

/// The snap ends on the hit.
fn punch_lands(input: &Object, pacing: Pacing) -> f64 {
    if pacing.reduced {
        return 0.0;
    }
    input.amount("in").unwrap_or(0.1).min(pacing.duration) / pacing.duration
}

fn punch_in(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let id = layer.string("id");
    let t = ctx.start;
    let here = ctx.state_at(id, t)?;
    let area = RectBox {
        x: here.x,
        y: here.y,
        ..box_of(layer)
    };
    let scale = input.amount("scale").unwrap_or(1.2);
    let factor = if ctx.reduced {
        1.0 + (scale - 1.0) / 2.0
    } else {
        scale
    };
    let moved = scaled_about(area, point_in(area, input.pair("point")), factor);
    let rest = json!({
        "x": round_to(area.x, 2), "y": round_to(area.y, 2),
        "scaleX": round_to(here.scale_x, 4), "scaleY": round_to(here.scale_y, 4),
    });
    let close = json!({
        "x": round_to(moved.x, 2), "y": round_to(moved.y, 2),
        "scaleX": round_to(here.scale_x * factor, 4), "scaleY": round_to(here.scale_y * factor, 4),
    });
    let snap = if ctx.reduced {
        0.001
    } else {
        input.amount("in").unwrap_or(0.1)
    };
    let hold = input.amount("hold").unwrap_or(0.5);
    let out = input.text("out").unwrap_or("back");
    let back = if out == "cut" { 0.001 } else { back_time(snap) };
    let all = t + snap + hold + if out == "stay" { 0.0 } else { back };
    refuse_own_move(
        ctx,
        "punch-in",
        layer,
        &["x", "y", "scaleX", "scaleY"],
        (t, all),
    )?;
    let name = format!("Punch in x{}", round_to(factor, 2));
    let snaps = motion(&name, span(t, snap), SETTLE, rest.clone(), close.clone());
    ctx.animate_layer(layer, id, "in", snaps);
    let blur = input.amount("blur").unwrap_or(0.12);
    if !ctx.reduced && blur > 0.0 {
        let blurs = effect(
            "Punch blur",
            "zoom-blur",
            span(t, snap),
            SETTLE,
            json!({ "amount": blur }),
            json!({ "amount": 0.0 }),
        );
        ctx.animate_layer(layer, id, "blur", blurs);
    }
    let mut end = t + snap + hold;
    if out != "stay" {
        let name = if out == "cut" {
            "Punch cut back"
        } else {
            "Punch back"
        };
        let eases = motion(name, span(end, back), FADE, close, rest);
        ctx.animate_layer(layer, id, "out", eases);
        end += if out == "cut" { FRAME } else { back };
    }
    Ok(Finish::at(round(end)))
}

fn shake_timing(input: &Object, _: Pacing) -> Timing {
    Timing {
        length: Some(style_of(input.text("style").unwrap_or("random")).length),
        shortest: Some(0.1),
    }
}

/// A layer's own value of a key a shake moves.
fn at_rest(here: &Layer, key: &str) -> f64 {
    match key {
        "x" => here.x,
        "y" => here.y,
        _ => here.rotation,
    }
}

/// The layer's rest values of the keys in `amount`.
fn rest_of(here: &Layer, amount: &Object) -> Value {
    let rest = amount
        .keys()
        .map(|key| (key.clone(), json!(round_to(at_rest(here, key), 2))));
    Value::Object(rest.collect())
}

/// How far a shake offsets and turns a layer: x and y in px, rotation in degrees.
fn offsets(axis: &str, size: f64, turn: f64) -> Object {
    let mut amount = Object::new();
    if axis != "y" {
        amount.insert("x".into(), json!(round_to(size, 1)));
    }
    if axis != "x" {
        amount.insert("y".into(), json!(round_to(size, 1)));
    }
    if turn > 0.0 {
        amount.insert("rotation".into(), json!(round_to(turn, 2)));
    }
    amount
}

fn keys_of(amount: &Object) -> Vec<&str> {
    amount.keys().map(String::as_str).collect()
}

fn shake(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let t = ctx.start;
    let style = input.text("style").unwrap_or("random");
    let defaults = style_of(style);
    if ctx.reduced && style != "handheld" {
        ctx.note("shake: none in reduced motion");
        return Ok(Finish {
            start: Some(t),
            end: Some(round(t + FRAME)),
            tags: Some(Vec::new()),
            ..Finish::default()
        });
    }
    match style {
        "impact" => return impact_shake(ctx, layer, input, &defaults),
        "handheld" => return handheld_shake(ctx, layer, input, &defaults),
        _ => {}
    }
    let id = layer.string("id");
    let axis = input.text("axis").unwrap_or("both");
    let size = input.amount("strength").unwrap_or(defaults.strength) * ctx.frame.scale();
    let turn = input.amount("rotation").unwrap_or(defaults.rotation);
    let decay = input.amount("decay").unwrap_or(defaults.decay);
    let length = ctx.duration;
    let seed = ctx.rng.pick(&SEEDS);
    let here = ctx.state_at(id, t)?;
    let amount = offsets(axis, size, turn);
    let covers = ctx.covers_frame_at(id, t)?;
    let mut held = keys_of(&amount);
    if covers {
        held.extend(["scaleX", "scaleY"]);
    }
    refuse_own_move(ctx, "shake", layer, &held, (t, t + length))?;
    // It dies down to (1 - decay) of its size by the end: e^(-rate * length) = 1 - decay.
    let dying = if decay > 0.0 {
        round(-(1.0 - decay * 0.999).ln() / length)
    } else {
        0.0
    };
    let rest = rest_of(&here, &amount);
    let mut wiggle = json!({
        "amount": amount, "rate": input.amount("frequency").unwrap_or(8.0), "seed": seed,
    });
    if dying > 0.0 {
        wiggle["decay"] = json!(dying);
    }
    let shakes = with(
        motion("Shake", span(t, length), SNAP, rest.clone(), rest),
        "behavior",
        json!({ "wiggle": wiggle }),
    );
    ctx.animate_layer(layer, id, "shake", shakes);
    // A layer that fills the frame grows just enough to cover its edges at the largest offset and
    // turn, then eases back while the shake dies down.
    if covers {
        let (wide, tall) = (here.width * here.scale_x, here.height * here.scale_y);
        let turned = (turn * PI / 180.0) * wide.max(tall) / wide.min(tall);
        let across = if axis != "y" { 2.0 * size / wide } else { 0.0 };
        let down = if axis != "x" { 2.0 * size / tall } else { 0.0 };
        let grow = round_to((across.max(down) + turned) * 1.1, 4);
        let base =
            json!({ "scaleX": round_to(here.scale_x, 4), "scaleY": round_to(here.scale_y, 4) });
        let peak = json!({
            "scaleX": round_to(here.scale_x * (1.0 + grow), 4),
            "scaleY": round_to(here.scale_y * (1.0 + grow), 4),
        });
        let up = (length * 0.2).min(0.08);
        let back = if decay > 0.0 { 0.4 } else { 0.15 };
        let grows = motion(
            "Shake cover",
            span(t, up),
            SETTLE,
            base.clone(),
            peak.clone(),
        );
        ctx.animate_layer(layer, id, "grow", grows);
        let settles = motion(
            "Shake cover back",
            span(t + length * (1.0 - back), length * back),
            DRIFT,
            peak,
            base,
        );
        ctx.animate_layer(layer, id, "settle", settles);
    }
    Ok(Finish::at(round(t + length)))
}

/// The layer's size now and the extra scale that keeps a frame-filling layer covered.
struct Cover {
    scale_x: f64,
    scale_y: f64,
    grow: f64,
    covers: bool,
}

impl Cover {
    /// The scales times `factor`, rounded, as the two keys of a pose.
    fn scaled(&self, factor: f64) -> Value {
        json!({
            "scaleX": round_to(self.scale_x * factor, 4),
            "scaleY": round_to(self.scale_y * factor, 4),
        })
    }
}

/// The extra scale that keeps a frame-filling layer covered at an offset of `(x, y)` px and a turn
/// of `turn` degrees (nothing when the layer does not fill the frame).
fn cover_of(
    ctx: &Ctx,
    layer: &Object,
    here: &Layer,
    (x, y): (f64, f64),
    turn: f64,
) -> Result<Cover, BlocksError> {
    let (scale_x, scale_y) = (here.scale_x, here.scale_y);
    if !ctx.covers_frame_at(layer.string("id"), ctx.start)? {
        return Ok(Cover {
            scale_x,
            scale_y,
            grow: 0.0,
            covers: false,
        });
    }
    let (wide, tall) = (here.width * scale_x, here.height * scale_y);
    let turned = (turn * PI / 180.0) * wide.max(tall) / wide.min(tall);
    let need = (2.0 * x / wide).max(2.0 * y / tall) + turned;
    Ok(Cover {
        scale_x,
        scale_y,
        grow: need * 1.1,
        covers: true,
    })
}

/// A sine of `frequency` along the direction (phase 0, so the hit's frame is at rest) decaying to
/// (1 - decay) of its size by the end, with noise at a third of its size over it; the turn swings
/// with it. The scale kicks up over one frame and eases back over the whole length.
fn impact_shake(
    ctx: &mut Ctx,
    layer: &Object,
    input: &Object,
    defaults: &Style,
) -> Result<Finish, BlocksError> {
    let id = layer.string("id");
    let (t, length) = (ctx.start, ctx.duration);
    let axis = input.text("axis").unwrap_or("both");
    let size = input.amount("strength").unwrap_or(defaults.strength) * ctx.frame.scale();
    let turn = input.amount("rotation").unwrap_or(defaults.rotation);
    let rate = input.amount("frequency").unwrap_or(defaults.frequency);
    let decay = input.amount("decay").unwrap_or(defaults.decay).min(0.999);
    let kick = input.amount("kick").unwrap_or(defaults.kick);
    let angle = input.amount("direction").unwrap_or(90.0) * PI / 180.0;
    let jolt = [
        ("x", if axis == "y" { 0.0 } else { angle.cos() * size }),
        ("y", if axis == "x" { 0.0 } else { angle.sin() * size }),
    ];
    let jolts: Vec<(&str, f64)> = jolt
        .iter()
        .copied()
        .filter(|(_, jolt)| jolt.abs() >= 0.05)
        .collect();
    let here = ctx.state_at(id, t)?;
    // The jolt itself bounds each axis's offset.
    let cover = cover_of(ctx, layer, &here, (jolt[0].1.abs(), jolt[1].1.abs()), turn)?;
    let mut held: Vec<&str> = jolts.iter().map(|(key, _)| *key).collect();
    if turn > 0.0 {
        held.push("rotation");
    }
    if cover.covers || kick > 0.0 {
        held.extend(["scaleX", "scaleY"]);
    }
    refuse_own_move(ctx, "shake", layer, &held, (t, t + length))?;
    // e^(-rate * length) = 1 - decay: the swing is that share of its size at the end.
    let dying = round(-(1.0 - decay).ln() / length);
    // The turn leans with the jolt's side (a hit to the right turns clockwise).
    let lean = if jolt[0].1 < 0.0 { -1.0 } else { 1.0 };
    let mut swing = Object::new();
    for (key, jolt) in &jolts {
        swing.insert((*key).into(), json!(round_to(*jolt, 1)));
    }
    if turn > 0.0 {
        swing.insert("rotation".into(), json!(round_to(lean * turn, 2)));
    }
    let noise: Object = swing
        .iter()
        .map(|(key, value)| {
            let third = round_to(value.as_f64().unwrap_or(0.0).abs() / 3.0, 2);
            (key.clone(), json!(third))
        })
        .collect();
    let rest = rest_of(&here, &swing);
    let seed = ctx.rng.pick(&SEEDS);
    // A whole number of half swings, so the sine is at 0 at the end and nothing is held after it.
    // The noise runs at half the swing's rate, so its faster octaves stay clear of jitter.
    let halves = whole(2.0 * rate * length).max(1.0);
    let shakes = with(
        motion("Impact shake", span(t, length), SNAP, rest.clone(), rest),
        "behavior",
        json!({
            "oscillate": { "amount": swing, "period": round_to(2.0 * length / halves, 4),
                "phase": 0.0, "wave": "sine", "decay": dying },
            "wiggle": { "amount": noise, "rate": round_to(rate / 2.0, 2), "seed": seed, "decay": dying },
        }),
    );
    ctx.animate_layer(layer, id, "shake", shakes);
    // Up over one frame after the hit's frame (kick plus cover), then back over the rest.
    let top = 1.0 + kick + cover.grow;
    if top > 1.0001 {
        let (base, peak) = (cover.scaled(1.0), cover.scaled(top));
        let kicks = motion(
            "Impact kick",
            span(t, FRAME),
            SETTLE,
            base.clone(),
            peak.clone(),
        );
        ctx.animate_layer(layer, id, "kick", kicks);
        let settles = motion(
            "Impact kick back",
            span(t + FRAME, length - FRAME),
            FADE,
            peak,
            base,
        );
        ctx.animate_layer(layer, id, "kick-back", settles);
    }
    Ok(Finish::at(round(t + length)))
}

/// A slow wiggle of place and turn (fractal noise, so it never repeats like a sine) at full size
/// from one drift in until one drift before the end, and a breath of scale over the whole length,
/// so the layer is its own size again at the end. A frame-filling layer grows over the first drift
/// and shrinks back over the last.
fn handheld_shake(
    ctx: &mut Ctx,
    layer: &Object,
    input: &Object,
    defaults: &Style,
) -> Result<Finish, BlocksError> {
    let id = layer.string("id");
    let (t, length) = (ctx.start, ctx.duration);
    let axis = input.text("axis").unwrap_or("both");
    let calm = ctx.reduced;
    let strength = input.amount("strength").unwrap_or(defaults.strength);
    let size = strength * ctx.frame.scale() * if calm { 0.25 } else { 1.0 };
    let turn = if calm {
        0.0
    } else {
        input.amount("rotation").unwrap_or(defaults.rotation)
    };
    let rate = input.amount("frequency").unwrap_or(defaults.frequency);
    let breath = if calm {
        0.0
    } else {
        input.amount("kick").unwrap_or(defaults.kick)
    };
    if calm {
        ctx.note("shake handheld: a quarter of its drift in reduced motion, no turn or scale");
    }
    let here = ctx.state_at(id, t)?;
    let amount = offsets(axis, size, turn);
    let reach = (
        if axis != "y" { size } else { 0.0 },
        if axis != "x" { size } else { 0.0 },
    );
    let cover = cover_of(ctx, layer, &here, reach, turn)?;
    let mut held = keys_of(&amount);
    if cover.covers || breath > 0.0 {
        held.extend(["scaleX", "scaleY"]);
    }
    refuse_own_move(ctx, "shake", layer, &held, (t, t + length))?;
    let rest = rest_of(&here, &amount);
    let seed = ctx.rng.pick(&SEEDS);
    let shakes = with(
        motion("Handheld drift", span(t, length), SNAP, rest.clone(), rest),
        "behavior",
        json!({ "wiggle": { "amount": amount, "rate": rate, "seed": seed } }),
    );
    ctx.animate_layer(layer, id, "shake", shakes);
    // The breath runs the whole length in whole swings plus a half, so it rises from 0 at the
    // start and falls back to 0 from above at the end (never under the cover there); each part
    // takes its phase from the shake's start, so the swing carries on across them.
    let swings = whole(length * BREATH_RATE - 0.5).max(0.0);
    let period = length / (swings + 0.5);
    let base = cover.scaled(1.0);
    let peak = cover.scaled(1.0 + cover.grow + breath);
    let part = |ctx: &mut Ctx,
                key: &str,
                name: &str,
                when: (f64, f64),
                curve: Curve,
                pose: (&Value, &Value)| {
        let (start, duration) = when;
        let mut step = motion(
            name,
            span(start, duration),
            curve,
            pose.0.clone(),
            pose.1.clone(),
        );
        if breath > 0.0 {
            let (wide, tall) = (
                base["scaleX"].as_f64().unwrap_or(1.0),
                base["scaleY"].as_f64().unwrap_or(1.0),
            );
            step = with(
                step,
                "behavior",
                json!({ "oscillate": {
                    "amount": { "scaleX": round_to(wide * breath, 4), "scaleY": round_to(tall * breath, 4) },
                    "period": round_to(period, 4),
                    "phase": round_to(((start - t) / period) % 1.0, 4),
                    "wave": "sine",
                } }),
            );
        }
        ctx.animate_layer(layer, id, key, step);
    };
    if cover.covers {
        let edge = (1.0 / rate).min(length / 2.0);
        let middle = length - 2.0 * edge;
        part(
            ctx,
            "grow",
            "Handheld cover",
            (t, edge),
            DRIFT,
            (&base, &peak),
        );
        if middle > 0.001 {
            part(
                ctx,
                "hold",
                "Handheld breath",
                (t + edge, middle),
                SNAP,
                (&peak, &peak),
            );
        }
        part(
            ctx,
            "settle",
            "Handheld cover back",
            (t + length - edge, edge),
            DRIFT,
            (&peak, &base),
        );
    } else if breath > 0.0 {
        part(
            ctx,
            "breath",
            "Handheld breath",
            (t, length),
            SNAP,
            (&base, &base),
        );
    }
    Ok(Finish::at(round(t + length)))
}
