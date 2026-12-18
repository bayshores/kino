//! Set pieces from an app trailer reference: rgb-split-hit, parallax-stack, logo-match-move,
//! speed-lines-phone, swipe-cards and tile-ring.
use super::fields::Input;
use super::kit::{
    Curve, DRIFT, FADE, FLY, LEAVE, SETTLE, box_of, center_of, contrast, effect, entering, hide,
    leaving, mix, motion, scaled_about, span, with,
};
use super::roll::ramp_times;
use super::runner::{Behavior, Ctx, Finish, Part, Place, refuse};
use crate::BlocksError;
use crate::formats::{RectBox, safe_area};
use crate::scene::build::{Media, TextSpec, text_layer};
use crate::scene::values::{Fields, Object, create_layer, object, round, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};
use std::f64::consts::PI;

fn rad(degrees: f64) -> f64 {
    degrees * PI / 180.0
}

/// The values a long push or drift sets on your layer, and the least time left for one: it waits
/// for the layer's own moves of these values to finish (settled_at), or is left out.
const TRANSFORM_KEYS: [&str; 4] = ["x", "y", "scaleX", "scaleY"];
const MIN_PUSH: f64 = 0.8;

/// A number field of a layer, or `or` when it has none.
fn num(layer: &Object, key: &str, or: f64) -> f64 {
    layer.get(key).and_then(Value::as_f64).unwrap_or(or)
}

/// `base` with the keys of `more` written over it.
fn merged(base: Value, more: Value) -> Value {
    let mut made = object(base);
    made.extend(object(more));
    Value::Object(made)
}

/// Where a move's animation goes: one of its own parts, or your layer under a role.
enum On<'a> {
    Made(Part),
    Yours(&'a Object, String),
}

fn put(ctx: &mut Ctx, on: &On, key: &str, animation: Object) {
    match on {
        On::Made(part) => ctx.animate(*part, key, animation),
        On::Yours(layer, role) => ctx.animate_layer(layer, role, key, animation),
    }
}

// ---- rgb-split-hit ----------------------------------------------------------------------------
// A hit on a beat: the colors split apart and snap back while the layer kicks a few percent
// larger and settles. Hits at least this far apart, so the flashing gate (3 a second) holds.
const HIT_GAP: f64 = 0.36;
const HIT_TAGS: [&str; 3] = ["rgb-split", "beat-kick", "glitch-hit"];

pub const RGB_SPLIT_HIT: Behavior = Behavior::new(rgb_split_hit);

fn rgb_split_hit(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.layer(input.string("layer"), "layer")?;
    let mut hits = vec![ctx.start];
    hits.extend(input.amounts("beats").unwrap_or_default());
    hits.sort_by(f64::total_cmp);
    for pair in hits.windows(2) {
        if pair[1] - pair[0] < HIT_GAP - 1e-6 {
            return refuse(format!(
                "rgb-split-hit: hits at {} and {} s are closer than {HIT_GAP} s (more than 3 a second flashes).",
                pair[0], pair[1]
            ));
        }
    }
    let strength = input.amount("strength").unwrap_or(0.5);
    let kick_share = input.amount("kick").unwrap_or(strength);
    let kicks = kick_share > 0.0;
    let kick = 1.0 + 0.06 * kick_share;
    let many = hits.len() > 1;
    for (index, &time) in hits.iter().enumerate() {
        let name = if many {
            format!("-{}", index + 1)
        } else {
            String::new()
        };
        // The colors split along a seeded side each time, so a run of hits is not one stamp.
        let direction = ctx.rng.pick(&[0, 180, 20, 200]);
        let split = effect(
            "RGB split",
            "rgb-shift",
            span(time, 0.28),
            SETTLE,
            json!({ "amount": round(0.75 * strength) }),
            json!({ "amount": 0, "direction": direction }),
        );
        ctx.animate_layer(
            layer,
            "layer",
            &format!("split{name}"),
            with(split, "keepStill", "off"),
        );
        if ctx.reduced {
            continue;
        }
        // The kick sets only the scale (about the layer's center), so the layer's own moves of x
        // and y go on.
        if kicks {
            let state = ctx.state_at(layer.string("id"), time)?;
            let (sx, sy) = (state.scale_x, state.scale_y);
            let big = json!({ "scaleX": round(sx * kick), "scaleY": round(sy * kick) });
            let rest = json!({ "scaleX": sx, "scaleY": sy });
            let up = motion(
                "Kick",
                span(time, 0.08),
                Curve::Bezier([0.2, 0.7, 0.4, 1.0]),
                rest.clone(),
                big.clone(),
            );
            ctx.animate_layer(layer, "layer", &format!("kick{name}"), up);
            let down = motion("Settle", span(time + 0.08, 0.34), SETTLE, big, rest);
            ctx.animate_layer(layer, "layer", &format!("settle{name}"), down);
        }
        let blur = effect(
            "Zoom blur",
            "zoom-blur",
            span(time, 0.3),
            SETTLE,
            json!({ "amount": round(0.18 * strength) }),
            json!({ "amount": 0, "centerX": 0.5, "centerY": 0.5 }),
        );
        ctx.animate_layer(layer, "layer", &format!("blur{name}"), blur);
    }
    // A beat-kick only when the layer kicks (in reduced motion it does not).
    let kicked = kicks && !ctx.reduced;
    let tags = HIT_TAGS.iter().filter(|tag| kicked || **tag != "beat-kick");
    let last = hits.last().copied().unwrap_or(ctx.start);
    Ok(Finish {
        end: Some(round(last + 0.42)),
        tags: Some(tags.map(|tag| tag.to_string()).collect()),
        ..Finish::default()
    })
}

// ---- parallax-stack ---------------------------------------------------------------------------
/// The drift time (seconds) at which the distances are the full ones.
const FULL_DRIFT: f64 = 1.5;

pub const PARALLAX_STACK: Behavior = Behavior::new(parallax_stack);

fn parallax_stack(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layers = ctx.all_named("layers")?;
    let ids = input.texts("layers");
    if ids
        .iter()
        .enumerate()
        .any(|(index, id)| ids[..index].contains(id))
    {
        return refuse("parallax-stack: each layer once.".into());
    }
    let direction = match input.text("direction") {
        Some(side) => side.to_string(),
        None => ctx.rng.pick(&["left", "right"]).to_string(),
    };
    let across = direction == "left" || direction == "right";
    let sign = if direction == "left" || direction == "up" {
        -1.0
    } else {
        1.0
    };
    let reach = if across {
        ctx.frame.width
    } else {
        ctx.frame.height
    };
    let amount = input.amount("amount").unwrap_or(1.0);
    // Under 1.5 s the distances shrink with the time (a 0.76 s drift moves half as far), so the
    // speed stays that of a 1.5 s drift and the move never reads as a jump.
    let fit = (ctx.duration / FULL_DRIFT).min(1.0);
    let scale = ctx.frame.scale();
    let count = layers.len();
    for (index, layer) in layers.into_iter().enumerate() {
        let id = layer.string("id");
        // depth 1 is the nearest layer, smaller numbers are farther away.
        let depth = (index + 1) as f64 / count as f64;
        let near = index == count - 1;
        let role = format!("layer{}", index + 1);
        // Far layers fall out of focus in the first moment, like a lens racking to the near one.
        let softness = if near {
            0.0
        } else {
            whole(9.0 * scale * (1.0 - depth) + 2.0 * scale)
        };
        if softness != 0.0 {
            let focus = motion(
                "Rack focus",
                span(ctx.start, (ctx.duration * 0.4).min(0.8)),
                SETTLE,
                json!({ "blur": num(layer, "blur", 0.0) }),
                json!({ "blur": softness }),
            );
            ctx.animate_layer(layer, &role, "focus", focus);
        }
        if ctx.reduced {
            continue;
        }
        let travel = whole(reach * 0.07 * amount * depth * fit);
        let grow = round(1.0 + 0.05 * amount * depth * depth * fit);
        // A plate that fills the frame mirrors its picture past its edges, so the drift never
        // shows a gap.
        if ctx.covers_frame_at(id, ctx.start)? {
            let edges = effect(
                "Edge fill",
                "edge-fill",
                span(ctx.start, ctx.duration),
                DRIFT,
                Value::Null,
                json!({ "mode": "mirror", "extend": 0.25 }),
            );
            ctx.animate_layer(layer, &role, "edges", with(edges, "keepStill", "end"));
        }
        // It drifts from where the layer is once its own moves are done (from the start when it
        // has none).
        let drift_at = ctx.settled_at(id, &TRANSFORM_KEYS, ctx.start, ctx.end);
        if ctx.end - drift_at < MIN_PUSH.min(ctx.duration * 0.6) {
            ctx.note(format!(
                "no drift: {id} moves by its own animations until {drift_at} s"
            ));
            continue;
        }
        let state = ctx.state_at(id, drift_at)?;
        let now = RectBox::new(state.x, state.y, state.width, state.height);
        let grown = scaled_about(now, center_of(now), grow);
        let (mut x, mut y) = (grown.x, grown.y);
        if across {
            x = round(x + sign * travel);
        } else {
            y = round(y + sign * travel);
        }
        let drift = motion(
            "Drift",
            span(drift_at, ctx.end - drift_at),
            DRIFT,
            json!({ "x": state.x, "y": state.y, "scaleX": state.scale_x, "scaleY": state.scale_y }),
            json!({ "x": x, "y": y, "scaleX": grow * state.scale_x, "scaleY": grow * state.scale_y }),
        );
        ctx.animate_layer(layer, &role, "drift", drift);
    }
    Ok(Finish::at(ctx.end))
}

// ---- logo-match-move --------------------------------------------------------------------------
pub const LOGO_MATCH_MOVE: Behavior = Behavior::new(logo_match_move);

fn logo_match_move(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let into = ctx.layer(input.string("into"), "into")?;
    let given = match input.text("logo") {
        Some(id) => Some(ctx.layer(id, "logo")?),
        None => None,
    };
    if given.is_some_and(|logo| logo.string("id") == into.string("id")) {
        return refuse("logo-match-move: logo and into must be two layers.".into());
    }
    let spot_share = input.rect("spot");
    if given.is_none() && spot_share.is_none() {
        return refuse(
            "logo-match-move needs spot (where the logo sits in into) when it makes the logo itself."
                .into(),
        );
    }
    let area = box_of(into);
    let spot = match (spot_share, given) {
        (Some([x, y, width, height]), _) => RectBox::new(
            area.x + area.width * x / 100.0,
            area.y + area.height * y / 100.0,
            area.width * width / 100.0,
            area.height * height / 100.0,
        ),
        (None, Some(logo)) => box_of(logo),
        (None, None) => unreachable!("refused above"),
    };
    let (on, logo) = match given {
        Some(logo) => (On::Yours(logo, "logo".into()), logo.clone()),
        None => {
            let picture: Media = match input.text("picture") {
                Some(name) => ctx.picture(name)?,
                None => match ctx.logo.as_ref().and_then(|logo| logo.media.clone()) {
                    Some(media) => media,
                    None => {
                        return refuse("logo-match-move needs logo (a layer), picture (an uploaded picture), or a brand with a logo picture.".into());
                    }
                },
            };
            let fit = (spot.width / picture.width).min(spot.height / picture.height);
            let width = whole(picture.width * fit);
            let height = whole(picture.height * fit);
            let made = create_layer(
                LayerType::Image,
                json!({
                    "name": "Logo", "src": picture.src,
                    "x": whole(spot.x + (spot.width - width) / 2.0),
                    "y": whole(spot.y + (spot.height - height) / 2.0),
                    "width": width, "height": height, "role": "logo",
                }),
            );
            let part = ctx.add_at("logo", made, Place::above(into), None);
            (On::Made(part), ctx.made(part).clone())
        }
    };
    let (lx, ly) = (logo.number("x"), logo.number("y"));
    let (lw, lh) = (logo.number("width"), logo.number("height"));
    // Where the logo lands: its own box scaled to fit the spot.
    let fit = (spot.width / lw).min(spot.height / lh);
    let landed = center_of(spot);
    let rest = center_of(box_of(&logo));
    // How big it starts: about 40% of the frame's short side and bigger than where it lands, in
    // the middle of the safe area and never past its edges (phone apps cover the rest).
    let frame = ctx.frame;
    let safe = safe_area(frame.width, frame.height);
    let roomy = 0.85 * (safe.width / lw).min(safe.height / lh);
    let big = roomy.min(1.3_f64.max(frame.width.min(frame.height) * 0.42 / lw.max(lh)));
    let middle = center_of(safe);
    let at = |x: f64, y: f64, scale: f64| {
        json!({
            "x": round_to(lx + x - rest.x, 1), "y": round_to(ly + y - rest.y, 1),
            "scaleX": round(scale), "scaleY": round(scale),
        })
    };
    let appear = 0.4;
    let hold = (ctx.duration - 1.35).max(0.15);
    let flight = 0.65;
    let fly_at = ctx.start + appear + hold;
    let land_at = fly_at + flight;
    let into_on = On::Yours(into, "into".into());
    if ctx.reduced {
        let still = at(landed.x, landed.y, fit);
        let shown = entering(
            "Fade in",
            span(ctx.start, 0.5),
            FADE,
            merged(json!({ "opacity": 0 }), still.clone()),
            merged(json!({ "opacity": 1 }), still),
        );
        put(ctx, &on, "in", shown);
        let page = entering(
            "Fade in",
            span(ctx.start, 0.5),
            FADE,
            json!({ "opacity": 0 }),
            json!({ "opacity": 1 }),
        );
        put(ctx, &into_on, "in", page);
        return Ok(Finish::at(ctx.start + 0.6));
    }
    let scale = frame.scale();
    // 1. Big in the middle, sharpening out of a blur.
    let arrive = entering(
        "Arrive",
        span(ctx.start, appear),
        SETTLE,
        merged(
            json!({ "opacity": 0, "blur": whole(14.0 * scale) }),
            at(middle.x, middle.y, big * 0.86),
        ),
        merged(
            json!({ "opacity": 1, "blur": 0 }),
            at(middle.x, middle.y, big),
        ),
    );
    put(ctx, &on, "in", arrive);
    // 2. The flight: it shrinks into its spot, a little past its size, smeared along the way.
    let overshoot = 1.07;
    let fly = motion(
        "Fly to place",
        span(fly_at, flight),
        FLY,
        at(middle.x, middle.y, big),
        at(landed.x, landed.y, fit * overshoot),
    );
    put(ctx, &on, "fly", fly);
    let angle = round((landed.y - middle.y).atan2(landed.x - middle.x) * 180.0 / PI);
    let smear = whole((landed.x - middle.x).hypot(landed.y - middle.y) * 0.18 / fit.max(0.2));
    let smeared = effect(
        "Smear",
        "directional-blur",
        span(fly_at, flight / 2.0),
        Curve::Bezier([0.5, 0.0, 1.0, 1.0]),
        json!({ "length": 0 }),
        json!({ "length": smear, "angle": angle }),
    );
    put(ctx, &on, "smear", smeared);
    let unsmeared = effect(
        "Unsmear",
        "directional-blur",
        span(fly_at + flight / 2.0, flight / 2.0),
        Curve::Bezier([0.0, 0.0, 0.5, 1.0]),
        Value::Null,
        json!({ "length": 0, "angle": angle }),
    );
    put(ctx, &on, "unsmear", unsmeared);
    // 3. It lands and settles to its size.
    let settle = motion(
        "Settle",
        span(land_at, 0.4),
        SETTLE,
        json!({ "scaleX": round(fit * overshoot), "scaleY": round(fit * overshoot) }),
        json!({ "scaleX": round(fit), "scaleY": round(fit) }),
    );
    put(ctx, &on, "settle", settle);
    // The page waits dim and soft behind the big logo, then comes forward into focus as the logo
    // lands.
    let page = scaled_about(area, landed, 1.12);
    let (sx, sy) = (num(into, "scaleX", 1.0), num(into, "scaleY", 1.0));
    let soft = whole(18.0 * scale);
    let pushed = json!({ "blur": soft, "x": page.x, "y": page.y, "scaleX": 1.12 * sx,
        "scaleY": 1.12 * sy });
    let dim = entering(
        "Dim",
        span(ctx.start, appear),
        FADE,
        json!({ "opacity": 0 }),
        json!({ "opacity": 0.35 }),
    );
    put(ctx, &into_on, "in", dim);
    let focus = motion(
        "Into focus",
        span(fly_at, flight + 0.35),
        SETTLE,
        merged(json!({ "opacity": 0.35 }), pushed.clone()),
        json!({ "opacity": 1, "blur": 0, "x": into.get("x"), "y": into.get("y"),
            "scaleX": sx, "scaleY": sy }),
    );
    put(ctx, &into_on, "focus", focus);
    let held = motion(
        "Soft",
        span(ctx.start, appear),
        FADE,
        pushed.clone(),
        pushed,
    );
    put(ctx, &into_on, "hold", held);
    Ok(Finish::at(round(ctx.end.max(land_at + 0.4))))
}

// ---- speed-lines-phone ------------------------------------------------------------------------
pub const SPEED_LINES_PHONE: Behavior = Behavior::new(speed_lines_phone);

struct Depth {
    part: &'static str,
    name: &'static str,
    blur: f64,
    count: f64,
    size: f64,
    speed: f64,
    opacity: f64,
    color2: String,
    trail: f64,
}

fn speed_lines_phone(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let device = ctx.layer(input.string("layer"), "layer")?;
    let id = device.string("id");
    let center = center_of(box_of(device));
    let end = ctx.end;
    if ctx.reduced {
        ctx.note("reduced motion: no streaks");
        return Ok(Finish::at(end));
    }
    // Two depths of streaks: far ones fat, dim and out of focus, near ones thin and bright.
    let count = match input.text("density") {
        Some("low") => 90.0,
        Some("high") => 260.0,
        _ => 160.0,
    };
    let frame = ctx.frame;
    let scale = frame.scale();
    let (origin_x, origin_y) = (
        round(center.x / frame.width),
        round(center.y / frame.height),
    );
    let depths = [
        Depth {
            part: "far-lines",
            name: "Far streaks",
            blur: whole(11.0 * scale),
            count: whole(count * 0.55),
            size: round_to(8.0 * scale, 1),
            speed: whole(1500.0 * scale),
            opacity: 0.5,
            color2: ctx.style.paint("accent").to_string(),
            trail: 0.45,
        },
        Depth {
            part: "near-lines",
            name: "Near streaks",
            blur: 0.0,
            count: whole(count * 0.45),
            size: round_to((2.2 * scale).max(1.5), 1),
            speed: whole(3000.0 * scale),
            opacity: 0.9,
            color2: ctx.style.paint("accent2").to_string(),
            trail: 0.5,
        },
    ];
    for (index, depth) in depths.iter().enumerate() {
        let rectangle = create_layer(
            LayerType::Rectangle,
            json!({
                "name": depth.name, "x": 0, "y": 0, "width": frame.width, "height": frame.height,
                "fillEnabled": false, "strokeWidth": 0, "blendMode": "add", "blur": depth.blur,
                "role": "decor", "allowOverlap": true,
            }),
        );
        let lines = ctx.add_at(depth.part, rectangle, Place::below(device), None);
        let seed = ctx.rng.pick(&[3.0, 7.0, 11.0, 19.0, 23.0]) + index as f64 * 101.0;
        let streaks = json!({
            "count": depth.count, "size": depth.size, "speed": depth.speed, "direction": 0,
            "spread": 360, "gravity": 0, "wind": 0, "turbulence": 0, "lifetime": 0.7,
            "color": "#FFFFFF", "color2": depth.color2, "opacity": depth.opacity,
            "softness": 0.5, "glow": 0.1, "flicker": 0, "trail": depth.trail,
            "emitter": "point", "originX": origin_x, "originY": origin_y, "prewarm": true,
            "seed": seed, "loop": 0,
        });
        let streaked = effect(
            "Streaks",
            "sparks",
            span(ctx.start, ctx.duration),
            FADE,
            Value::Null,
            streaks,
        );
        ctx.animate(lines, "streaks", with(streaked, "keepStill", "off"));
        let fade_in = entering(
            "Fade in",
            span(ctx.start, 0.4 + index as f64 * 0.15),
            FADE,
            json!({ "opacity": 0 }),
            json!({ "opacity": 1 }),
        );
        ctx.animate(lines, "in", fade_in);
        let fade_out = leaving(
            "Fade out",
            span(end - 0.3, 0.3),
            FADE,
            json!({ "opacity": 1 }),
            json!({ "opacity": 0 }),
        );
        ctx.animate(lines, "out", fade_out);
        ctx.animate(lines, "hide", hide(end));
    }
    // The device eases a little closer the whole time, once its own moves (a rise in) are done.
    let push_at = ctx.settled_at(id, &TRANSFORM_KEYS, ctx.start, end);
    if end - push_at >= MIN_PUSH {
        let state = ctx.state_at(id, push_at)?;
        let now = RectBox::new(state.x, state.y, state.width, state.height);
        let closer = scaled_about(now, center_of(now), 1.05);
        let push = motion(
            "Push in",
            span(push_at, end - push_at),
            DRIFT,
            json!({ "x": state.x, "y": state.y, "scaleX": state.scale_x, "scaleY": state.scale_y }),
            json!({ "x": closer.x, "y": closer.y, "scaleX": round(state.scale_x * 1.05),
                "scaleY": round(state.scale_y * 1.05) }),
        );
        ctx.animate_layer(device, "layer", "push", push);
    } else {
        ctx.note(format!(
            "no push in: {id} moves by its own animations until {push_at} s"
        ));
    }
    Ok(Finish::at(end))
}

// ---- swipe-cards ------------------------------------------------------------------------------
// The cards sit in a stack. The top card is dragged a little to the side and tilts (its turn
// follows how far it has moved), a fill of the brand color rises over it with YES or NO on it,
// then it flies off that way while the card under it settles up to the top. One object the whole
// time: the color and the answer ride on the card.
const CARD_DRAG: f64 = 0.35;
const CARD_EXIT: f64 = 0.4;
const CARD_SETTLE: f64 = 0.4;
/// The answer stays readable on the card at least 20 frames (plus its arrival) before it flies.
const LABEL_HOLD: f64 = 0.8;
/// A fast card (ramp) still shows its answer this long, so the reading-time gate passes.
const ANSWER_HOLD_FAST: f64 = 0.75;
/// Each card further down the stack is a little smaller and lower, so its edge shows.
const STACK_SCALE: f64 = 0.05;
const STACK_DROP: f64 = 0.028;

pub const SWIPE_CARDS: Behavior = Behavior::new(swipe_cards);

struct Step {
    drag_at: f64,
    exit_at: f64,
    drag: f64,
    exit: f64,
    settle: f64,
    pace: f64,
}

fn swipe_cards(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let frame = ctx.frame;
    let scale = frame.scale();
    let given = input.has("cards");
    // Each card: where its animations go and the layer as it is now.
    let mut cards: Vec<(On, Object)> = Vec::new();
    if given {
        for (index, card) in ctx.all_named("cards")?.into_iter().enumerate() {
            cards.push((On::Yours(card, format!("card{}", index + 1)), card.clone()));
        }
    } else {
        let mut pictures = Vec::new();
        for name in input.texts("pictures") {
            pictures.push(ctx.picture(name)?);
        }
        let height = whole(frame.height * if frame.portrait() { 0.5 } else { 0.7 });
        // Made in reverse, so the first card is drawn on top.
        let mut made = Vec::new();
        for (index, picture) in pictures.iter().enumerate().rev() {
            let width = whole(height * picture.width / picture.height);
            let layer = create_layer(
                LayerType::Image,
                json!({
                    "name": format!("Card {}", index + 1), "src": picture.src,
                    "x": whole((frame.width - width) / 2.0),
                    "y": whole((frame.height - height) / 2.0),
                    "width": width, "height": height,
                    "radius": whole(width.min(height) * 0.06),
                }),
            );
            let part = ctx.add(&format!("card{}", index + 1), layer);
            made.push((On::Made(part), ctx.made(part).clone()));
        }
        made.reverse();
        cards = made;
    }
    let count = cards.len();
    let ids: Vec<String> = cards
        .iter()
        .map(|(_, card)| card.string("id").to_string())
        .collect();
    if ids
        .iter()
        .enumerate()
        .any(|(index, id)| ids[..index].contains(id))
    {
        return refuse("swipe-cards: each card once.".into());
    }
    // Your own cards are put in order: the first one on top.
    if given {
        for index in (0..count.saturating_sub(1)).rev() {
            if ctx.order(&ids[index]) < ctx.order(&ids[index + 1]) {
                ctx.raise(&ids[index], &ids[index + 1]);
            }
        }
    }
    let answers: Vec<String> = match input.entries("answers") {
        Some(list) => list
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        None => (0..count - 1)
            .map(|index| {
                let odd = (index + ctx.rng.pick(&[0, 1])) % 2 == 1;
                (if odd { "yes" } else { "no" }).to_string()
            })
            .collect(),
    };
    if answers.len() > count {
        return refuse(format!(
            "swipe-cards: {} answers for {count} cards.",
            answers.len()
        ));
    }
    let labels = input.texts("labels");
    let (yes, no) = match labels.as_slice() {
        [yes, no] => (yes.to_string(), no.to_string()),
        _ => ("YES".to_string(), "NO".to_string()),
    };
    let every = input.amount("every").unwrap_or(2.0);
    // The gap before each card flies: the same every time, or shrinking along the ramp.
    let ramp = input.text("ramp");
    let ramped = ramp.is_some_and(|ramp| ramp != "none");
    let last = if ramped {
        input.amount("last").unwrap_or(1.0)
    } else {
        every
    };
    let gaps = ramp_times(answers.len(), every, last, ramp.unwrap_or("none"));
    let accent = ctx.style.paint("accent").to_string();
    // The answer is a deep shade of the brand color (pink on pink), or the background color when
    // that shade would not read (the contrast gate needs 3:1 for large type).
    let deep = mix(&accent, "#000000", 0.62);
    let ink = if contrast(&deep, &accent) >= 3.2 {
        deep
    } else {
        ctx.style.paint("bg").to_string()
    };
    // How far the card is dragged before it flies, and how much it turns per pixel moved.
    let drag = frame.width * 0.1;
    let fling = frame.width * 0.95;
    let turn = 20.0 / frame.width;

    // When each card reaches the top, is dragged, shows its answer and flies.
    let mut steps: Vec<Step> = Vec::new();
    let mut ready = ctx.start + 0.5;
    for gap in &gaps {
        // A gap shorter than the full swipe (2 s) shrinks its drag, fling and settle alike; the
        // answer shrinks only down to ANSWER_HOLD_FAST, so the word stays readable.
        let hold = ANSWER_HOLD_FAST.max(round(
            LABEL_HOLD * (gap / (0.45 + CARD_DRAG + LABEL_HOLD + CARD_SETTLE)).min(1.0),
        ));
        let pace = ((gap - hold).max(0.0) / (0.45 + CARD_DRAG + CARD_SETTLE)).min(1.0);
        let (drag_seconds, exit_seconds, settle_seconds) = (
            round(CARD_DRAG * pace),
            round(CARD_EXIT * pace),
            round(CARD_SETTLE * pace),
        );
        let drag_at = ready + (0.45 * pace).max(gap - drag_seconds - hold - settle_seconds);
        let exit_at = drag_at + drag_seconds + hold;
        steps.push(Step {
            drag_at,
            exit_at,
            drag: drag_seconds,
            exit: exit_seconds,
            settle: settle_seconds,
            pace,
        });
        ready = exit_at + settle_seconds;
    }
    // A card's place in the stack: `depth` cards above it (only three show).
    let stacked = |card: &Object, depth: usize| {
        let shown = depth.min(2) as f64;
        let size = 1.0 - STACK_SCALE * shown;
        json!({
            "x": card.get("x"),
            "y": round(card.number("y") + frame.height * STACK_DROP * shown),
            "scaleX": round(size * num(card, "scaleX", 1.0)),
            "scaleY": round(size * num(card, "scaleY", 1.0)),
            "rotation": num(card, "rotation", 0.0),
        })
    };
    let mut end = ready;
    for (index, (target, card)) in cards.iter().enumerate() {
        // In: the top card rises in, the ones under it fade in at their place in the stack; cards
        // deeper than three fade in when they reach the third place.
        let first_shown = if index <= 2 {
            ctx.start
        } else if let Some(step) = steps.get(index - 3) {
            step.exit_at
        } else {
            continue;
        };
        let depth_then = index.min(2);
        let arrival = if ctx.reduced || index > 0 {
            entering(
                "Fade in",
                span(first_shown, 0.4),
                FADE,
                merged(json!({ "opacity": 0 }), stacked(card, depth_then)),
                merged(json!({ "opacity": 1 }), stacked(card, depth_then)),
            )
        } else {
            let low = card.number("y") + whole(60.0 * scale);
            entering(
                "Rise in",
                span(ctx.start, 0.5),
                SETTLE,
                merged(
                    merged(json!({ "opacity": 0 }), stacked(card, 0)),
                    json!({ "y": low }),
                ),
                merged(json!({ "opacity": 1 }), stacked(card, 0)),
            )
        };
        put(ctx, target, "in", arrival);
        // It settles up one place each time a card above it flies.
        for (above, step) in steps.iter().enumerate() {
            if above >= index || index - above > 2 {
                continue;
            }
            let up = motion(
                "Settle up",
                span(step.exit_at, step.settle),
                SETTLE,
                stacked(card, index - above),
                stacked(card, index - above - 1),
            );
            put(ctx, target, &format!("up{}", above + 1), up);
        }
        let Some(step) = steps.get(index) else {
            continue;
        };
        let away = if answers[index] == "yes" { 1.0 } else { -1.0 };
        let top = stacked(card, 0);
        let (cx, cy) = (card.number("x"), card.number("y"));
        let rotation = num(card, "rotation", 0.0);
        let dragged = (
            round(cx + away * drag),
            cy,
            round_to(rotation + away * drag * turn, 1),
        );
        let flown = (
            round(cx + away * fling),
            round(cy + 50.0 * scale),
            round_to(rotation + away * fling * turn, 1),
        );
        // The color and the answer: the card's own size and place, so they turn with it.
        let area = box_of(card);
        let clear = format!("{accent}00");
        let solid = format!("{accent}EB");
        let rise = |edge: f64| {
            json!({ "type": "linear", "angle": 90, "stops": [
                { "offset": 0, "color": clear }, { "offset": edge, "color": clear },
                { "offset": edge, "color": solid }, { "offset": 1, "color": solid },
            ] })
        };
        let fill_layer = create_layer(
            LayerType::Rectangle,
            json!({
                "name": format!("Answer color {}", index + 1), "x": area.x, "y": area.y,
                "width": area.width, "height": area.height, "radius": num(card, "radius", 0.0),
                "fill": rise(0.0), "role": "decor", "allowOverlap": true,
            }),
        );
        let fill = ctx.add(&format!("fill{}", index + 1), fill_layer);
        let word = if away > 0.0 { &yes } else { &no };
        let part = format!("answer{}", index + 1);
        let mut spec = TextSpec::new(&part, word, "headline", "display", area);
        spec.size = Some(whole(area.width * 0.34));
        spec.weight = if ctx.brand_fonts { None } else { Some(700.0) };
        spec.align = "center";
        spec.valign = "middle";
        spec.max_lines = 1;
        spec.name = Some(word.as_str());
        let mut label = text_layer(ctx, spec)?;
        // Centered on the card, so it turns about the same point as the card.
        let (lw, lh) = (label.number("width"), label.number("height"));
        label.put("x", whole(area.x + (area.width - lw) / 2.0));
        label.put("y", whole(area.y + (area.height - lh) / 2.0));
        label.put("fill", ink.as_str());
        let answer = ctx.add(&part, label);
        let fill_layer = ctx.made(fill).clone();
        let answer_layer = ctx.made(answer).clone();
        let riders = [
            (target, top),
            (&On::Made(fill), Value::Object(fill_layer)),
            (&On::Made(answer), Value::Object(answer_layer)),
        ];
        if ctx.reduced {
            for rider in [fill, answer] {
                let shown = entering(
                    "Fade in",
                    span(step.drag_at, round(0.3 * step.pace)),
                    FADE,
                    json!({ "opacity": 0 }),
                    json!({ "opacity": 1 }),
                );
                ctx.animate(rider, "in", shown);
            }
            for (on, _) in &riders {
                let out = leaving(
                    "Fade out",
                    span(step.exit_at, step.exit),
                    FADE,
                    json!({ "opacity": 1 }),
                    json!({ "opacity": 0 }),
                );
                put(ctx, on, "out", out);
            }
        } else {
            // The drag and the fling move the card, its color and its answer the same way.
            let exit_curve = Curve::Bezier([0.45, 0.0, 0.85, 0.5]);
            let fling_name = if away > 0.0 {
                "Swipe right"
            } else {
                "Swipe left"
            };
            for (on, base) in &riders {
                let (bx, by) = (
                    base["x"].as_f64().unwrap_or(0.0),
                    base["y"].as_f64().unwrap_or(0.0),
                );
                let at = |(x, y, turned): (f64, f64, f64)| json!({ "x": round(bx + x - cx), "y": round(by + y - cy), "rotation": turned });
                let dragging = motion(
                    "Drag",
                    span(step.drag_at, step.drag),
                    SETTLE,
                    json!({ "x": base["x"], "y": base["y"], "rotation": rotation }),
                    at(dragged),
                );
                put(ctx, on, "drag", dragging);
                let flinging = motion(
                    fling_name,
                    span(step.exit_at, step.exit),
                    exit_curve,
                    at(dragged),
                    at(flown),
                );
                put(ctx, on, "fling", flinging);
            }
            let rises = motion(
                "Color rises",
                span(step.drag_at, step.drag + 0.1 * step.pace),
                SETTLE,
                json!({ "fill": rise(1.0) }),
                json!({ "fill": rise(0.0) }),
            );
            ctx.animate(fill, "rise", rises);
            let stamp = entering(
                "Stamp",
                span(step.drag_at + 0.1 * step.pace, 0.3 * step.pace),
                SETTLE,
                json!({ "opacity": 0, "scaleX": 1.25, "scaleY": 1.25 }),
                json!({ "opacity": 1, "scaleX": 1, "scaleY": 1 }),
            );
            ctx.animate(answer, "in", stamp);
            let show = entering(
                "Show",
                span(step.drag_at, 0.05),
                FADE,
                json!({ "opacity": 0 }),
                json!({ "opacity": 1 }),
            );
            ctx.animate(fill, "show", show);
        }
        for (on, _) in &riders {
            put(ctx, on, "hide", hide(step.exit_at + step.exit));
        }
        end = end.max(step.exit_at + step.exit);
    }
    Ok(Finish::at(round(ctx.end.max(end + 0.2))))
}

// ---- tile-ring --------------------------------------------------------------------------------
// The shot shrinks to the middle and breaks into tiles (of itself and of other pictures) that fly
// out into a ring seen a little from above: tiles at the back are smaller and soft, at the front
// bigger and sharp. The ring turns, then breaks outward into a field of tiles across the frame (or
// the tiles scatter and fade).
pub const TILE_RING: Behavior = Behavior::new(tile_ring);

/// A tile's look at an angle of the ring.
#[derive(Clone, Copy)]
struct Pose {
    x: f64,
    y: f64,
    scale: f64,
    blur: f64,
    rotation: f64,
}

impl Pose {
    fn json(self) -> Value {
        json!({ "x": self.x, "y": self.y, "scaleX": self.scale, "scaleY": self.scale,
            "blur": self.blur, "rotation": self.rotation })
    }
}

#[derive(Clone, Copy)]
struct Cell {
    row: usize,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// What a tile shows: its layer type, the media fields and the picture's shape.
struct TileMedia {
    kind: LayerType,
    fields: Object,
    aspect: f64,
}

fn tile_ring(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let source = ctx.layer(input.string("layer"), "layer")?;
    let video = source.string("type") == "video";
    if !video && source.string("type") != "image" {
        return refuse("tile-ring needs a picture or video layer.".into());
    }
    let count = input.amount("count").unwrap_or(18.0) as usize;
    let spin = input.amount("spin").unwrap_or(30.0);
    let ending = input.text("ending").unwrap_or("field").to_string();
    let field = ending == "field";
    let frame = ctx.frame;
    let (fw, fh) = (frame.width, frame.height);
    let portrait = frame.portrait();
    let scale = frame.scale();
    // The ring is an oval (seen from a little above) that reaches most of the way to the frame's
    // edges. Its tiles are as wide as their share of the oval's length and a third more, so they
    // overlap into a dense donut: fewer tiles are bigger (at least 15% of a wide frame, 30% of a
    // tall one).
    let across = fw * if portrait { 0.34 } else { 0.36 };
    let deep = fh * if portrait { 0.3 } else { 0.34 };
    let around = PI * (across + deep);
    let box_width = whole(
        (fw * if portrait { 0.42 } else { 0.26 })
            .min((fw * if portrait { 0.3 } else { 0.15 }).max(around * 1.3 / count as f64)),
    );
    let box_height = whole(box_width * 0.75);
    let (cx, cy) = (fw / 2.0, fh / 2.0);
    let fly_base = 0.6;
    let out_base = if field { 0.7 } else { 0.5 };
    let spread = 0.03;
    let break_at = ctx.end - out_base - spread * count as f64 - if field { 0.6 } else { 0.0 };
    // The media each tile shows: the layer's own first, then the pictures, in turn.
    let mut pictures: Vec<Media> = Vec::new();
    for name in input.texts("pictures") {
        pictures.push(ctx.picture(name)?);
    }
    let sources = 1 + pictures.len();
    let (start, end) = (ctx.start, ctx.end);
    let media_for = |index: usize| -> TileMedia {
        let pick = index % sources;
        if pick > 0 {
            let picture = &pictures[pick - 1];
            let length = picture.duration;
            let mut fields = object(json!({ "src": picture.src }));
            // A clip tile plays from the move's start (a clip that started at 0 would have ended
            // by a ring late in a long video), each from another moment, and holds its last frame.
            if length != 0.0 {
                let room = length - (end - start);
                let offset = if room > 0.05 {
                    round((index as f64 * 0.37) % room)
                } else {
                    0.0
                };
                fields.extend(object(json!({
                    "mediaSourceDuration": length, "volume": 0, "mediaStart": round(start),
                    "mediaOffset": offset, "mediaFreeze": "last",
                })));
            }
            let kind = if length != 0.0 {
                LayerType::Video
            } else {
                LayerType::Image
            };
            return TileMedia {
                kind,
                fields,
                aspect: picture.width / picture.height,
            };
        }
        let keep = [
            "src",
            "mediaStart",
            "mediaOffset",
            "mediaDuration",
            "mediaSourceDuration",
            "mediaFreeze",
            "mediaInterpolation",
        ];
        let mut fields = Object::new();
        for key in keep {
            if let Some(value) = source.get(key) {
                fields.insert(key.into(), value.clone());
            }
        }
        // Each video tile starts at another moment of the clip, so the ring is many moments, as
        // far as the file has room left after the part the layer plays (a tile never runs out of
        // picture).
        let offset = num(source, "mediaOffset", 0.0);
        let room =
            num(source, "mediaSourceDuration", 0.0) - offset - num(source, "mediaDuration", 0.0);
        if video && room > 0.05 {
            fields.put("mediaOffset", round(offset + (index as f64 * 0.37) % room));
        }
        if video {
            fields.put("volume", 0);
        }
        TileMedia {
            kind: if video {
                LayerType::Video
            } else {
                LayerType::Image
            },
            fields,
            aspect: source.number("width") / source.number("height"),
        }
    };
    // A tile's look at an angle of the ring: place, size and softness from how near it is.
    let blur_most = whole(6.0 * scale);
    let pose_at = |angle: f64, width: f64, height: f64, tilt: f64| {
        let near = rad(angle).sin();
        Pose {
            x: round(cx + across * rad(angle).cos() - width / 2.0),
            y: round(cy + deep * near - height / 2.0),
            scale: round(1.0 + 0.2 * near),
            blur: whole((-near).max(0.0) * blur_most),
            rotation: tilt,
        }
    };
    // The shot shrinks into the middle as its tiles fly out of it.
    let source_box = box_of(source);
    let source_center = center_of(source_box);
    let small = box_width / source_box.width;
    let shrunk = scaled_about(source_box, source_center, small);
    let shrink = motion(
        "Shrink",
        span(start, 0.45),
        FLY,
        json!({ "x": source.get("x"), "y": source.get("y"), "scaleX": num(source, "scaleX", 1.0),
            "scaleY": num(source, "scaleY", 1.0) }),
        json!({ "x": round(shrunk.x + cx - source_center.x),
            "y": round(shrunk.y + cy - source_center.y), "scaleX": round(small),
            "scaleY": round(small) }),
    );
    ctx.animate_layer(source, "layer", "shrink", shrink);
    let fade = motion(
        "Fade",
        span(start + 0.35, 0.25),
        FADE,
        json!({ "opacity": 1 }),
        json!({ "opacity": 0 }),
    );
    ctx.animate_layer(source, "layer", "fade", fade);
    ctx.animate_layer(source, "layer", "hide", hide(start + 0.6));
    // Behind the ring, a soft dim copy of the shot fills the frame, so the tiles never float on
    // an empty background.
    let backdrop_media = media_for(0);
    let mut backdrop_fields = backdrop_media.fields;
    if video {
        backdrop_fields.put("mediaOffset", num(source, "mediaOffset", 0.0));
    }
    backdrop_fields.extend(object(json!({
        "x": source_box.x, "y": source_box.y, "width": source_box.width,
        "height": source_box.height, "blur": whole(40.0 * scale), "opacity": 0,
        "role": "decor", "allowOverlap": true,
    })));
    let backdrop_layer = create_layer(backdrop_media.kind, Value::Object(backdrop_fields));
    let backdrop = ctx.add_at("backdrop", backdrop_layer, Place::below(source), None);
    let backdrop_in = entering(
        "Fade in",
        span(start + 0.15, 0.5),
        FADE,
        json!({ "opacity": 0 }),
        json!({ "opacity": 0.4 }),
    );
    ctx.animate(backdrop, "in", backdrop_in);
    // When the tiles fade or scatter away at the end, the backdrop fades with them instead of
    // popping off (a field of tiles covers it to the end, so it can simply hide).
    if !field || ctx.reduced {
        let out = leaving(
            "Fade out",
            span(end - 0.4, 0.4),
            FADE,
            json!({ "opacity": 0.4 }),
            json!({ "opacity": 0 }),
        );
        ctx.animate(backdrop, "out", out);
    }
    ctx.animate(backdrop, "hide", hide(end));
    let group = create_layer(
        LayerType::Group,
        json!({ "name": "Tile ring", "x": 0, "y": 0, "width": fw, "height": fh }),
    );
    let ring = ctx.add_at("ring", group, Place::above(source), None);
    // Each tile's size: the picture fits inside the tile's box, uncropped; a tall one (a phone
    // screen) gets a taller box, so it stays big enough to see.
    let shapes: Vec<(f64, f64)> = (0..count)
        .map(|index| {
            let aspect = media_for(index).aspect;
            let reach = if aspect < 1.0 {
                box_width * 1.25
            } else {
                box_height
            };
            let width = whole(box_width.min(reach * aspect));
            (width, whole(width / aspect))
        })
        .collect();
    // The field's cells: rows across the frame (fewer rows when the tiles are tall), the tiles
    // shared out among them. A tile goes to the free cell in the direction it flies out to (the
    // break reads as outward); then each row's cells get widths in proportion to their tiles'
    // shapes, so every row is covered end to end without blowing a tall tile up.
    let aspects = shapes
        .iter()
        .map(|(width, height)| width / height)
        .sum::<f64>()
        / count as f64;
    let rows = 2.max(whole((count as f64 * fh * aspects / fw).sqrt()) as usize);
    let mut cells: Vec<Cell> = Vec::new();
    for row in 0..rows {
        let in_row = count / rows + usize::from(row < count % rows);
        for column in 0..in_row {
            cells.push(Cell {
                row,
                x: fw / in_row as f64 * column as f64,
                y: fh / rows as f64 * row as f64,
                width: fw / in_row as f64,
                height: fh / rows as f64,
            });
        }
    }
    let mut places: Vec<Cell> = Vec::with_capacity(count);
    for index in 0..count {
        let heading = rad(360.0 / count as f64 * index as f64 - 90.0 + spin);
        let turn = |cell: &Cell| {
            let toward = (cell.y + cell.height / 2.0 - cy).atan2(cell.x + cell.width / 2.0 - cx);
            (toward - heading)
                .sin()
                .atan2((toward - heading).cos())
                .abs()
        };
        let mut best = 0;
        for (at, cell) in cells.iter().enumerate() {
            if turn(cell) < turn(&cells[best]) {
                best = at;
            }
        }
        places.push(cells.remove(best));
    }
    for row in 0..rows {
        let mut in_row: Vec<usize> = (0..count)
            .filter(|index| places[*index].row == row)
            .collect();
        in_row.sort_by(|a, b| places[*a].x.total_cmp(&places[*b].x));
        let total: f64 = in_row
            .iter()
            .map(|index| shapes[*index].0 / shapes[*index].1)
            .sum();
        let mut x = 0.0;
        for index in in_row {
            let width = fw * shapes[index].0 / shapes[index].1 / total;
            places[index].x = x;
            places[index].width = width;
            x += width;
        }
    }
    // Tiles at the back are added first, so the front ones are drawn over them.
    let mut plan: Vec<(usize, f64)> = (0..count)
        .map(|index| (index, 360.0 / count as f64 * index as f64 - 90.0))
        .collect();
    plan.sort_by(|a, b| rad(a.1).sin().total_cmp(&rad(b.1).sin()));
    for (index, angle) in plan {
        let media = media_for(index);
        let (width, height) = shapes[index];
        let tilt = round_to(ctx.rng.between(-6.0, 6.0), 1);
        let first = pose_at(angle, width, height, tilt);
        let last = pose_at(angle + spin, width, height, tilt);
        let mut fields = media.fields;
        fields.extend(object(json!({
            "name": format!("Tile {}", index + 1), "x": first.x, "y": first.y,
            "width": width, "height": height, "rotation": tilt,
            "radius": whole(width.min(height) * 0.06), "role": "decor", "allowOverlap": true,
        })));
        let made = create_layer(media.kind, Value::Object(fields));
        let tile = ctx.add_at(&format!("tile{}", index + 1), made, Place::Top, Some(ring));
        let begin = start + 0.2 + index as f64 * spread;
        // Each tile takes its own time, a little more or less, so the ring never moves as one
        // machine.
        let fly = round(fly_base + ctx.rng.between(-0.1, 0.1));
        let out = round(out_base + ctx.rng.between(-0.15, 0.0));
        let arrive = if ctx.reduced {
            entering(
                "Fade in",
                span(begin, 0.4),
                FADE,
                merged(json!({ "opacity": 0 }), first.json()),
                merged(json!({ "opacity": 1 }), first.json()),
            )
        } else {
            entering(
                "Fly out",
                span(begin, fly),
                SETTLE,
                json!({ "opacity": 0, "x": round(cx - width / 2.0), "y": round(cy - height / 2.0),
                    "rotation": 0, "scaleX": 0.5, "scaleY": 0.5, "blur": 0 }),
                merged(json!({ "opacity": 1 }), first.json()),
            )
        };
        ctx.animate(tile, "in", arrive);
        // The ring turns: each tile moves along the oval, growing and sharpening as it comes
        // forward.
        let settled = begin + fly;
        let leave = break_at + index as f64 * spread;
        let turns = !ctx.reduced && leave - settled > 0.2;
        if turns {
            let turning = motion(
                "Turn",
                span(round(settled), round(leave - settled)),
                DRIFT,
                first.json(),
                last.json(),
            );
            ctx.animate(tile, "turn", turning);
        }
        let held = if turns { last } else { first };
        if field {
            // The ring breaks outward into a field that covers the frame: each tile flies to its
            // own cell of rows across the whole frame (the middle too), big enough to overlap its
            // neighbors.
            let cell = places[index];
            let size = round(
                (cell.width * 1.12 / width).max(cell.height * 1.1 / height)
                    * ctx.rng.between(1.0, 1.08),
            );
            let spot_x = round(
                cell.x + cell.width / 2.0 + ctx.rng.between(-0.05, 0.05) * cell.width - width / 2.0,
            );
            let spot_y = round(
                cell.y + cell.height / 2.0 + ctx.rng.between(-0.05, 0.05) * cell.height
                    - height / 2.0,
            );
            let spot = Pose {
                x: spot_x,
                y: spot_y,
                scale: size,
                blur: 0.0,
                rotation: round_to(tilt * 0.4 + ctx.rng.between(-2.0, 2.0), 1),
            };
            if ctx.reduced {
                let fade_out = leaving(
                    "Fade out",
                    span(end - 0.4, 0.4),
                    FADE,
                    json!({ "opacity": 1 }),
                    json!({ "opacity": 0 }),
                );
                ctx.animate(tile, "out", fade_out);
            } else {
                let breaking = motion(
                    "Break out",
                    span(round(leave), out),
                    FLY,
                    held.json(),
                    spot.json(),
                );
                ctx.animate(tile, "break", breaking);
                let drift = Pose {
                    x: round(spot.x + (spot.x + width / 2.0 - cx) * 0.06),
                    y: round(spot.y + (spot.y + height / 2.0 - cy) * 0.06),
                    ..spot
                };
                if end - (leave + out) > 0.2 {
                    let drifting = motion(
                        "Drift",
                        span(round(leave + out), round(end - leave - out)),
                        DRIFT,
                        spot.json(),
                        drift.json(),
                    );
                    ctx.animate(tile, "drift", drifting);
                }
            }
            ctx.animate(tile, "hide", hide(end));
        } else {
            if ctx.reduced {
                let fade_out = leaving(
                    "Fade out",
                    span(leave, out),
                    FADE,
                    json!({ "opacity": 1 }),
                    json!({ "opacity": 0 }),
                );
                ctx.animate(tile, "out", fade_out);
            } else {
                let push = 1.4 + ctx.rng.between(0.0, 0.3);
                let away_x = round(cx + across * push * rad(angle + spin).cos() - width / 2.0);
                let away_y = round(cy + deep * push * rad(angle + spin).sin() - height / 2.0);
                let scatter = leaving(
                    "Scatter",
                    span(round(leave), out),
                    LEAVE,
                    merged(json!({ "opacity": 1 }), held.json()),
                    merged(
                        merged(json!({ "opacity": 0 }), held.json()),
                        json!({ "x": away_x, "y": away_y, "scaleX": round(held.scale * 0.7),
                            "scaleY": round(held.scale * 0.7) }),
                    ),
                );
                ctx.animate(tile, "out", scatter);
            }
            ctx.animate(tile, "hide", hide(leave + out));
        }
    }
    ctx.animate(ring, "hide", hide(end));
    let plural = if sources == 1 { "" } else { "s" };
    ctx.note(format!(
        "{count} tiles from {sources} picture{plural}; ending {ending}"
    ));
    Ok(Finish::at(end))
}
