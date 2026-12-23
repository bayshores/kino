//! Moves that hand one shot to the next: zoom-through, whip-pan and mask-through-shape. Each
//! works on two of the scene's own layers: `from` leaves and `to` arrives. `to` stays hidden until
//! the move reveals it, so it can sit anywhere in the stack.
use super::fields::Input;
use super::kit::{
    ACCELERATE, Curve, FADE, FLY, Point, SETTLE, Span, WHIP, box_of, effect, entering, hide,
    motion, point, point_in, scaled_about, show, span, with,
};
use super::runner::{Align, Behavior, Ctx, Finish, Pace, Part, Place, Timing};
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::values::{Fields, Object, create_layer, round, round_to, whole};
use kino_anim::{constant_speed, effective_media_duration, is_reversed, speed_animations};
use kino_schema::{Layer, LayerType};
use serde_json::{Value, json};

type Built = Result<Finish, BlocksError>;

/// The push through to the next shot: an ease-in that moves from its first frames, not one that
/// holds near 1x and jumps in the last ones.
const PUSH: Curve = Curve::Bezier([0.4, 0.0, 0.7, 0.2]);
/// A whip's smear rising to the fastest moment, and falling after it.
const SMEAR_UP: Curve = Curve::Bezier([0.5, 0.0, 1.0, 1.0]);
const SMEAR_DOWN: Curve = Curve::Bezier([0.0, 0.0, 0.5, 1.0]);
const DRIFT: Curve = super::kit::DRIFT;
/// Under reduced motion every transition is a plain cross-fade of this length, or the move's.
const CROSS_FADE: f64 = 0.5;
const WHITE: &str = "#FFFFFF";

fn opacity(value: f64) -> Value {
    json!({ "opacity": value })
}

/// The scale a layer rests at.
pub fn scales(layer: &Object) -> (f64, f64) {
    (layer.number("scaleX"), layer.number("scaleY"))
}

fn id_of(layer: &Object) -> &str {
    layer.string("id")
}

/// A clip in `to` that would start after the move shows it starts there instead, so the frame is
/// never black between the shots. Its in-point moves back by the same amount when the file
/// allows, so every scene moment shows the same file frame as before.
pub fn start_clips(ctx: &mut Ctx, to: &str, at: f64) {
    let when = round(at.max(0.0));
    for clip in ctx.clips_of(to) {
        let id = id_of(clip);
        let begins = clip.number("mediaStart");
        if begins <= when + 1e-6 {
            continue;
        }
        let Some(typed) = ctx.typed(id) else {
            continue;
        };
        let shift = begins - when;
        // A reversed or ramped clip keeps its in-point.
        let steady = !is_reversed(typed) && speed_animations(typed).is_empty();
        let speed = constant_speed(typed);
        let offset = typed.media_offset.max(0.0);
        let from = if steady {
            (offset - shift * speed).max(0.0)
        } else {
            offset
        };
        let mut change = json!({ "mediaStart": when });
        if from != offset {
            change["mediaOffset"] = json!(round(from));
        }
        if typed.media_duration > 0.0 {
            let room = if steady && typed.media_source_duration > 0.0 {
                (typed.media_source_duration - from) / speed
            } else {
                f64::INFINITY
            };
            change["mediaDuration"] = json!(round((typed.media_duration + shift).min(room)));
        }
        ctx.set(id, change);
        ctx.note(format!(
            "{id} starts at {when} s (was {begins} s), so it is on screen when {to} appears"
        ));
    }
}

/// A clip the move carries whose play ends before the whip does (or starts after it begins) would
/// draw nothing there. It holds its edge frame instead, unless holdEnds is false: then the note
/// names the gap and the fix.
fn hold_clip_edges(
    ctx: &mut Ctx,
    input: &Object,
    layer: &str,
    since: Option<f64>,
    until: Option<f64>,
) {
    for clip in ctx.clips_of(layer) {
        let id = id_of(clip);
        let Some(typed) = ctx.typed(id) else {
            continue;
        };
        let begins = typed.media_start;
        let ends = begins + effective_media_duration(typed);
        let freeze = match clip.string("mediaFreeze") {
            "" => "both",
            freeze => freeze,
        };
        let mut gaps = Vec::new();
        if let Some(since) = since.filter(|since| begins > since + 1e-3)
            && matches!(freeze, "none" | "last")
        {
            gaps.push(("first", since, begins, "starts after", "whip starts"));
        }
        if let Some(until) = until.filter(|until| ends < until - 1e-3)
            && matches!(freeze, "none" | "first")
        {
            gaps.push(("last", ends, until, "ends before", "whip ends"));
        }
        let mut held = freeze;
        for (edge, from, to, how, whip) in gaps {
            let (from, to) = (round(from), round(to));
            if input.flag("holdEnds") == Some(false) {
                let name = ctx.name();
                let edge_of = if how == "ends before" {
                    "ends"
                } else {
                    "starts"
                };
                ctx.note(format!(
                    "black {from}-{to} s: {id} {how} {name} {edge_of}; fix: leave out holdEnds (holds its {edge} frame)"
                ));
                continue;
            }
            held = if held == "none" { edge } else { "both" };
            // What leaves is measured against the whip's end, what arrives against its start.
            ctx.note(format!(
                "{id} holds its {edge} frame {from}-{to} s (its play {how} the {whip})"
            ));
        }
        if held != freeze {
            ctx.set(id, json!({ "mediaFreeze": held }));
        }
    }
}

pub fn cross_fade(ctx: &mut Ctx, from: Option<&Object>, to: &Object) {
    let length = CROSS_FADE.min(ctx.duration);
    let middle = ctx.start + ctx.duration / 2.0;
    let start = (middle - length / 2.0).max(0.0);
    // The new shot is full before the old one starts to fade, so one of them always covers the
    // frame and the picture never dips toward the background.
    let half = length / 2.0;
    start_clips(ctx, id_of(to), start);
    let arrives = entering(
        "Fade in",
        span(start, half),
        FADE,
        opacity(0.0),
        opacity(1.0),
    );
    ctx.animate_layer(to, "to", "in", arrives);
    if let Some(from) = from {
        let goes = motion(
            "Fade",
            span(start + half, half),
            FADE,
            opacity(1.0),
            opacity(0.0),
        );
        ctx.animate_layer(from, "from", "fade", goes);
        ctx.hide_from(from, start + length);
    }
}

// ---- zoom-through --------------------------------------------------------------------------

pub const ZOOM_THROUGH: Behavior = Behavior::new(zoom_through)
    .timing(|input, _| {
        // A pull back is quick by default, and a push to a target can be a fast snap; a push
        // through to another shot needs room for the cut and the settle.
        let (length, shortest) = if input.has("reverse") {
            (Some(0.4), 0.2)
        } else {
            (None, if input.has("target") { 0.2 } else { 0.3 })
        };
        Timing {
            length,
            shortest: Some(shortest),
        }
    })
    .lands(|input, pacing| {
        if input.has("reverse") {
            0.0
        } else if input.has("target") {
            if input.has("to") { 0.8 } else { 1.0 }
        } else if pacing.reduced {
            0.5
        } else {
            0.62 * 0.9
        }
    });

/// Where a layer must be for its target to fill the frame.
struct Pose {
    x: f64,
    y: f64,
    scale: f64,
    /// The target's middle in the layer's own box.
    middle: Point,
}

/// Where `layer` (its box `width` by `height`) must be for its target (a layer inside it, itself,
/// or a part of it) to fill the frame exactly, so no bezel or background shows at the sides.
fn fill_pose(
    ctx: &Ctx,
    layer: &str,
    width: f64,
    height: f64,
    target: &Value,
) -> Result<Pose, BlocksError> {
    let name = target["layer"].as_str().unwrap_or_default();
    let found = ctx.inside(name, "target")?;
    if found.top != layer {
        return ctx.refuse(format!(
            "target: {name} is not {layer} or a part of it; give a layer inside {layer}."
        ));
    }
    let part = target.as_object().and_then(|target| target.rect("rect"));
    let [x, y, w, h] = part.unwrap_or([0.0, 0.0, 100.0, 100.0]);
    let area = found.area;
    let local = RectBox::new(
        area.x + (area.width * x) / 100.0,
        area.y + (area.height * y) / 100.0,
        (area.width * w) / 100.0,
        (area.height * h) / 100.0,
    );
    // A layer scales about its middle: a point p of it lands at x + width/2 + (p - width/2) x scale.
    let frame = ctx.frame;
    let scale = round_to(
        (frame.width / local.width).max(frame.height / local.height),
        4,
    );
    let middle = super::kit::center_of(local);
    let at = |frame: f64, size: f64, middle: f64| {
        round_to(frame / 2.0 - size / 2.0 - (middle - size / 2.0) * scale, 1)
    };
    Ok(Pose {
        x: at(frame.width, width, middle.x),
        y: at(frame.height, height, middle.y),
        scale,
        middle,
    })
}

/// zoom-through flashes when flash is white, or when color is given and flash is not none.
fn flashes(input: &Object) -> bool {
    match input.text("flash") {
        Some(flash) => flash == "white",
        None => input.has("color"),
    }
}

/// A flash over everything: up fast to full at `peak`, then fading for 0.25 s, so a cut under it
/// is never seen. Skipped under reduced motion. Returns when it is gone (0 when skipped), so a
/// move near the scene's end is asked to start earlier.
fn flash_at(ctx: &mut Ctx, peak: f64, pace: Pace) -> f64 {
    if ctx.reduced {
        return 0.0;
    }
    let color = ctx.color("color", WHITE);
    let flash = ctx.add(
        "flash",
        create_layer(
            LayerType::Rectangle,
            json!({ "x": 0.0, "y": 0.0, "width": ctx.frame.width, "height": ctx.frame.height,
                "fill": color, "opacity": 0.0, "role": "decor", "allowOverlap": true }),
        ),
    );
    let mut rise = (peak - ctx.start).clamp(0.001, 0.06);
    let mut from = peak - rise;
    // A flash at the very top of a scene cannot start before 0 s: it peaks a hair late.
    if from < 0.0 {
        (from, rise) = (0.0, peak.max(0.001));
    }
    let top = from + rise;
    let up = motion(
        "Flash",
        pace.span(from, rise),
        ACCELERATE,
        opacity(0.0),
        opacity(1.0),
    );
    ctx.animate(flash, "up", up);
    let down = motion(
        "Flash fades",
        pace.span(top, 0.25),
        SETTLE,
        opacity(1.0),
        opacity(0.0),
    );
    ctx.animate(flash, "down", down);
    let gone = pace.at(top + 0.26);
    ctx.animate(flash, "hide", hide(gone));
    round(gone)
}

fn blur(amount: f64, at: Option<Point>) -> Value {
    match at {
        Some(at) => json!({ "amount": amount, "centerX": at.x, "centerY": at.y }),
        None => json!({ "amount": amount }),
    }
}

fn edge_fill(when: Span) -> Object {
    with(
        effect(
            "Edge mirror",
            "edge-fill",
            when,
            super::kit::LINEAR,
            json!({ "mode": "mirror", "extend": 0.5 }),
            json!({ "mode": "mirror", "extend": 0.5 }),
        ),
        "keepStill",
        "off",
    )
}

fn chromatic_fringe(
    name: &str,
    when: Span,
    easing: Curve,
    from_amount: f64,
    to_amount: f64,
    direction: f64,
) -> Object {
    with(
        effect(
            name,
            "rgb-shift",
            when,
            easing,
            json!({ "amount": round(from_amount), "direction": direction, "overflow": false }),
            json!({ "amount": round(to_amount), "direction": direction, "overflow": false }),
        ),
        "keepStill",
        "off",
    )
}

fn zoom_blur(name: &str, when: Span, easing: Curve, from: Value, to: Value) -> Object {
    effect(name, "zoom-blur", when, easing, from, to)
}

fn spin_blur(name: &str, when: Span, easing: Curve, from: Value, to: Value) -> Object {
    effect(name, "spin-blur", when, easing, from, to)
}

fn pose(x: f64, y: f64, scales: (f64, f64), rotation: f64) -> Value {
    json!({ "x": x, "y": y, "scaleX": scales.0, "scaleY": scales.1, "rotation": rotation })
}

fn scaled(scales: (f64, f64), by: f64) -> Value {
    json!({ "scaleX": by * scales.0, "scaleY": by * scales.1 })
}

/// The other shot of a zoom-through, when one is given.
fn other_shot<'a>(
    ctx: &mut Ctx<'a>,
    input: &Object,
    from: &Object,
) -> Result<Option<&'a Object>, BlocksError> {
    if !input.has("to") {
        return Ok(None);
    }
    let to = ctx.named("to")?;
    if id_of(to) == id_of(from) {
        return ctx.refuse("needs two different layers.");
    }
    Ok(Some(to))
}

/// Pushes `from` until the target fills the frame exactly. The zoom blur plays only while the push
/// is fast and is back at 0 when it lands. With `to`, the move cuts to it once the target fills
/// the frame; without, `from` stays there.
fn push_to_target(ctx: &mut Ctx, from: &Object, input: &Object) -> Built {
    let to = other_shot(ctx, input, from)?;
    let state = ctx.state_at(id_of(from), ctx.start)?;
    let target = &input["target"];
    let landed = fill_pose(ctx, id_of(from), state.width, state.height, target)?;
    let push = if to.is_some() {
        ctx.duration * 0.8
    } else {
        ctx.duration
    };
    let start = ctx.start;
    let pace = ctx.pace(start + push);
    let begin = pose(
        state.x,
        state.y,
        (state.scale_x, state.scale_y),
        state.rotation,
    );
    let end = pose(landed.x, landed.y, (landed.scale, landed.scale), 0.0);
    let easing = if ctx.reduced {
        DRIFT
    } else {
        ctx.ease(ACCELERATE)
    };
    let pushes = motion(
        "Push into the target",
        pace.span(start, push),
        easing,
        begin,
        end,
    );
    ctx.animate_layer(from, "from", "push", pushes);
    if !ctx.reduced && input.flag("blur") != Some(false) {
        let at = point(
            round(landed.middle.x / state.width),
            round(landed.middle.y / state.height),
        );
        // The push is fastest at its end, so the blur rises late; it is 0 again on the landing
        // frame, or (with to) still up when the cut hides it.
        let peak = 0.6;
        let (rise, top, fall) = if to.is_some() {
            (0.45, 0.92, 1.0)
        } else {
            (0.45, 0.75, 1.0)
        };
        let up = zoom_blur(
            "Zoom blur",
            pace.span(start + push * rise, push * (top - rise)),
            ACCELERATE,
            blur(0.0, None),
            blur(peak, Some(at)),
        );
        ctx.animate_layer(from, "from", "blur", up);
        let down = zoom_blur(
            "Zoom blur ends",
            pace.span(start + push * top, (push * (fall - top)).max(0.04)),
            SETTLE,
            blur(peak, None),
            blur(0.0, Some(at)),
        );
        ctx.animate_layer(from, "from", "unblur", down);
    }
    let part = match target.get("rect").and_then(Value::as_array) {
        Some(rect) => {
            let sides: Vec<String> = rect.iter().map(Value::to_string).collect();
            format!(" [{}]", sides.join(", "))
        }
        None => String::new(),
    };
    ctx.note(format!(
        "{}{part} fills the frame at scale {}",
        target["layer"].as_str().unwrap_or_default(),
        landed.scale
    ));
    let flash_end = if flashes(input) {
        flash_at(ctx, start + push, pace)
    } else {
        0.0
    };
    let finish = round(ctx.end.max(flash_end));
    let Some(to) = to else {
        return Ok(Finish::at(finish));
    };
    let cut = start + push;
    ctx.hide_from(from, pace.at(cut + 0.06));
    start_clips(ctx, id_of(to), pace.at(cut - 0.06));
    appear(ctx, to, pace.span(cut - 0.06, 0.12));
    let rest = scales(to);
    let settle = motion(
        "Settle",
        pace.span(cut, ctx.end - cut),
        SETTLE,
        scaled(rest, 1.08),
        scaled(rest, 1.0),
    );
    ctx.animate_layer(to, "to", "settle", settle);
    Ok(Finish::at(finish))
}

fn appear(ctx: &mut Ctx, to: &Object, when: Span) {
    let arrives = entering("Appear", when, FADE, opacity(0.0), opacity(1.0));
    ctx.animate_layer(to, "to", "in", arrives);
}

/// The camera pulls back from inside a shot to the whole shot, fast then a long settle. It starts
/// from target, else from a push of `amount` into `point`, else from where an earlier push left
/// the layer. With `to`, `from` is cut at the start and `to` is the shot pulled back on.
fn pull_back(ctx: &mut Ctx, from: &Object, input: &Object) -> Built {
    let to = other_shot(ctx, input, from)?;
    let shot = to.unwrap_or(from);
    let role = if to.is_some() { "to" } else { "from" };
    let start = ctx.start;
    let pace = ctx.pace(start);
    let rest_scales = scales(shot);
    let turn = shot.number("rotation");
    let rest = pose(shot.number("x"), shot.number("y"), rest_scales, turn);
    let now = ctx.state_at(id_of(shot), start)?;
    let area = box_of(shot);
    let frame = ctx.frame;
    let rested = |scale: f64| {
        (
            round_to(scale * rest_scales.0, 4),
            round_to(scale * rest_scales.1, 4),
        )
    };
    let inside = |value: f64| value.clamp(0.0, 1.0);
    // `aim` is the point the camera pulls back from, 0 to 1 in the shot's own box.
    let (mut begin, aim) = if let Some(target) = input.get("target") {
        let found = fill_pose(ctx, id_of(shot), area.width, area.height, target)?;
        (
            pose(found.x, found.y, (found.scale, found.scale), 0.0),
            point(found.middle.x / area.width, found.middle.y / area.height),
        )
    } else if to.is_none()
        && !input.has("point")
        && !input.has("amount")
        && now.scale_x > rest_scales.0 * 1.05
    {
        // An earlier push (a zoom-through with a target) left it close: pull back from there.
        let (x, y) = (round_to(now.x, 1), round_to(now.y, 1));
        let (wide, high) = (round_to(now.scale_x, 4), round_to(now.scale_y, 4));
        let aim = point(
            0.5 + (frame.width / 2.0 - x - area.width / 2.0) / (area.width * wide),
            0.5 + (frame.height / 2.0 - y - area.height / 2.0) / (area.height * high),
        );
        (pose(x, y, (wide, high), now.rotation), aim)
    } else {
        let amount = input.amount("amount").unwrap_or(3.0);
        let at = point_in(area, input.pair("point"));
        let corner = scaled_about(area, at, amount);
        let aim = point((at.x - area.x) / area.width, (at.y - area.y) / area.height);
        (pose(corner.x, corner.y, rested(amount), turn), aim)
    };
    let aim = point(inside(aim.x), inside(aim.y));
    let reduced = ctx.reduced;
    match to {
        // Reduced motion: no big zoom; the shots cross-fade (the title still lands).
        Some(to) if reduced => cross_fade(ctx, Some(from), to),
        _ => {
            if reduced {
                // Reduced motion: a gentle drift of at most 5% about the same point.
                let at = point(area.x + area.width * aim.x, area.y + area.height * aim.y);
                let corner = scaled_about(area, at, 1.05);
                begin = pose(corner.x, corner.y, rested(1.05), turn);
            }
            let easing = if reduced { DRIFT } else { ctx.ease(SETTLE) };
            let pulls = motion(
                "Pull back",
                pace.span(start, ctx.duration),
                easing,
                begin,
                rest,
            );
            ctx.animate_layer(shot, role, "pull", pulls);
        }
    }
    if let Some(to) = to.filter(|_| !reduced) {
        ctx.hide_from(from, pace.at(start + 0.02));
        start_clips(ctx, id_of(to), pace.at(start - 0.02));
        appear(ctx, to, pace.span((start - 0.02).max(0.0), 0.04));
    }
    if !reduced && input.flag("blur") != Some(false) {
        // The pull is fastest at its start: the blur is there at once and gone before the settle.
        let peak = 0.4;
        let at = Some(point(round(aim.x), round(aim.y)));
        let up = zoom_blur(
            "Zoom blur",
            pace.span(start, 0.03),
            FADE,
            blur(0.0, None),
            blur(peak, at),
        );
        ctx.animate_layer(shot, role, "blur", up);
        let down = zoom_blur(
            "Zoom blur ends",
            pace.span(start + 0.03, (ctx.duration * 0.4).max(0.06)),
            SETTLE,
            blur(peak, None),
            blur(0.0, at),
        );
        ctx.animate_layer(shot, role, "unblur", down);
    }
    let flash_end = if flashes(input) {
        flash_at(ctx, start, pace)
    } else {
        0.0
    };
    let finish = ctx.end.max(flash_end);
    if !input.has("title") {
        return Ok(Finish::at(round(finish)));
    }
    let title = ctx.named("title")?;
    if [id_of(shot), id_of(from)].contains(&id_of(title)) {
        return ctx.refuse("title: give a layer other than the shots, such as a title over them.");
    }
    // It lands while the pull settles: up a little and in, finishing after the pull.
    let lands = pace.span(start + ctx.duration * 0.4, ctx.duration.max(0.4));
    let rise = if reduced {
        0.0
    } else {
        whole(24.0 * ctx.frame.scale())
    };
    let y = title.number("y");
    let arrives = entering(
        "Title lands",
        lands,
        SETTLE,
        json!({ "opacity": 0.0, "y": y + rise }),
        json!({ "opacity": 1.0, "y": y }),
    );
    ctx.animate_layer(title, "title", "in", arrives);
    Ok(Finish::at(round(finish.max(lands.end()))))
}

fn zoom_through(ctx: &mut Ctx, input: &Object) -> Built {
    let from = ctx.named("from")?;
    if input.has("title") && !input.has("reverse") {
        return ctx.refuse("title goes with reverse:true (a title landing as the pull settles).");
    }
    if input.has("reverse") {
        return pull_back(ctx, from, input);
    }
    if input.has("target") {
        return push_to_target(ctx, from, input);
    }
    let to = ctx.named("to")?;
    if id_of(from) == id_of(to) {
        return ctx.refuse("needs two different layers.");
    }
    if ctx.reduced {
        cross_fade(ctx, Some(from), to);
        return Ok(Finish::default());
    }
    let sharp = input.flag("blur") == Some(false);
    let area = box_of(from);
    let aim = point_in(area, input.pair("point"));
    let amount = input.amount("amount").unwrap_or(5.0);
    let start = ctx.start;
    let push = ctx.duration * 0.62;
    // The cut point: near the end of the push, when the blur hides everything.
    let cut = start + push * 0.9;
    let pace = ctx.pace(cut);
    let landed = scaled_about(area, aim, amount);
    let center = Some(point(
        round((aim.x - area.x) / area.width),
        round((aim.y - area.y) / area.height),
    ));
    // The push starts where the shot is drawn at that moment, its own drift included.
    let now = ctx.state_at(id_of(from), start)?;
    let pushes = motion(
        "Push through",
        pace.span(start, push),
        ctx.ease(PUSH),
        drawn(&now),
        json!({ "x": landed.x, "y": landed.y, "scaleX": amount, "scaleY": amount }),
    );
    ctx.animate_layer(from, "from", "push", pushes);
    ctx.animate_layer(
        from,
        "from",
        "edge-fill",
        edge_fill(pace.span(start, (push + 0.04).max(0.08))),
    );
    if !sharp {
        let blurs = zoom_blur(
            "Zoom blur",
            pace.span(start + push * 0.3, push * 0.7),
            ACCELERATE,
            blur(0.0, None),
            blur(0.9, center),
        );
        ctx.animate_layer(from, "from", "blur", blurs);
        ctx.animate_layer(
            from,
            "from",
            "fringe",
            chromatic_fringe(
                "Chromatic fringe",
                pace.span(start + push * 0.35, push * 0.65),
                ACCELERATE,
                0.0,
                0.16,
                0.0,
            ),
        );
    }
    let fades = motion(
        "Fade",
        pace.span(cut - 0.06, 0.12),
        FADE,
        opacity(1.0),
        opacity(0.0),
    );
    ctx.animate_layer(from, "from", "fade", fades);
    let hidden = pace.at(start + push + 0.02);
    ctx.hide_from(from, hidden);
    if !sharp {
        // Once hidden, its blur goes back to 0, so the shot is sharp if it is shown again later.
        let rests = zoom_blur(
            "Zoom blur rests",
            span(hidden, 0.04),
            FADE,
            blur(0.9, None),
            blur(0.0, center),
        );
        ctx.animate_layer(from, "from", "unblur", rests);
    }
    // The next shot is full before the pushed one fades, so the frame never dips between them. It
    // comes out of the same blur, a little too big, and settles.
    let arrive = ctx.end - cut;
    start_clips(ctx, id_of(to), pace.at(cut - 0.12));
    appear(ctx, to, pace.span(cut - 0.12, 0.06));
    let rest = scales(to);
    let settles = motion(
        "Settle",
        pace.span(cut, arrive),
        SETTLE,
        scaled(rest, 1.45),
        scaled(rest, 1.0),
    );
    ctx.animate_layer(to, "to", "settle", settles);
    ctx.animate_layer(
        to,
        "to",
        "edge-fill",
        edge_fill(pace.span((cut - 0.12).max(0.0), (arrive + 0.14).max(0.1))),
    );
    if !sharp {
        let clears = zoom_blur(
            "Zoom blur",
            pace.span(cut, arrive * 0.8),
            SETTLE,
            blur(0.55, None),
            blur(0.0, Some(point(0.5, 0.5))),
        );
        ctx.animate_layer(to, "to", "blur", clears);
        ctx.animate_layer(
            to,
            "to",
            "fringe",
            chromatic_fringe(
                "Chromatic fringe clears",
                pace.span(cut, (arrive * 0.75).max(0.06)),
                SETTLE,
                0.16,
                0.0,
                0.0,
            ),
        );
    }
    let flash_end = if flashes(input) {
        flash_at(ctx, cut, pace)
    } else {
        0.0
    };
    Ok(Finish::at(round(ctx.end.max(flash_end))))
}

/// Where a layer is drawn, as the start of a push.
fn drawn(state: &Layer) -> Value {
    json!({
        "x": round_to(state.x, 1), "y": round_to(state.y, 1),
        "scaleX": round_to(state.scale_x, 4), "scaleY": round_to(state.scale_y, 4),
    })
}

// ---- whip-pan ------------------------------------------------------------------------------

pub const WHIP_PAN: Behavior = Behavior::new(whip_pan).timing(|input, pacing| Timing {
    // Down to one frame of the project's rate.
    shortest: Some(1.0 / pacing.fps),
    length: input.amount("frames").map(|frames| frames / pacing.fps),
});

/// A whip shorter than this many frames smears every frame.
const SHORT_WHIP: f64 = 4.0;

/// A direction's name and unit step, x right and y down.
const STEPS: [(&str, f64, f64); 4] = [
    ("right", 1.0, 0.0),
    ("left", -1.0, 0.0),
    ("down", 0.0, 1.0),
    ("up", 0.0, -1.0),
];

/// A whip's path and timing, shared by the shots and the copies that fill the corners.
struct Whip {
    ux: f64,
    uy: f64,
    distance: f64,
    smear: f64,
    /// The smear's angle; the same both ways (0 to 180).
    angle: f64,
    /// It runs along an axis.
    straight: bool,
    /// Too few frames for a rise and fall: every one is smeared.
    short: bool,
    easing: Curve,
    pace: Pace,
    begin: f64,
    finish: f64,
}

impl Whip {
    /// The x and y (only those that move) of a spot `lead` travels along the pan.
    fn spot(&self, from: Point, lead: f64, shift: Point) -> Value {
        let mut place = Object::new();
        for (key, at, step, shift) in [
            ("x", from.x, self.ux, shift.x),
            ("y", from.y, self.uy, shift.y),
        ] {
            if step != 0.0 {
                place.put(key, round(at + lead * step * self.distance + shift));
            }
        }
        Value::Object(place)
    }

    /// The pan from one spot to the next and its smear, each with its name.
    fn steps(&self, path: (Value, Value), enters: bool) -> [(&'static str, Object); 3] {
        let length = self.finish - self.begin;
        let half = length / 2.0;
        let make = if enters { entering } else { motion };
        let pan = make(
            "Whip",
            self.pace.span(self.begin, length),
            self.easing,
            path.0,
            path.1,
        );
        let blur = |length: f64| json!({ "length": length, "angle": self.angle });
        let smears = |name: &str, when: Span, easing: Curve, from: Value, to: Value| {
            effect(name, "directional-blur", when, easing, from, to)
        };
        if self.short {
            // Full smear on every frame of the whip, gone on the frame after it.
            let full = blur(self.smear);
            return [
                ("whip", pan),
                (
                    "smear",
                    smears(
                        "Smear",
                        span(self.begin, length),
                        SMEAR_UP,
                        full.clone(),
                        full,
                    ),
                ),
                (
                    "unsmear",
                    smears(
                        "Unsmear",
                        span(self.finish, 0.001),
                        SMEAR_DOWN,
                        Value::Null,
                        blur(0.0),
                    ),
                ),
            ];
        }
        // The blur peaks at the fastest moment. An angled whip holds its angle from the start.
        let clear = if self.straight {
            json!({ "length": 0.0 })
        } else {
            blur(0.0)
        };
        let up = self.pace.span(self.begin, half);
        let down = self.pace.span(self.begin + half, half);
        [
            ("whip", pan),
            (
                "smear",
                smears("Smear", up, SMEAR_UP, clear, blur(self.smear)),
            ),
            (
                "unsmear",
                smears("Unsmear", down, SMEAR_DOWN, Value::Null, blur(0.0)),
            ),
        ]
    }
}

fn whip_pan(ctx: &mut Ctx, input: &Object) -> Built {
    let from = ctx.named("from")?;
    let to = ctx.named("to")?;
    if id_of(from) == id_of(to) {
        return ctx.refuse("needs two different layers.");
    }
    let angle = input.amount("angle");
    if input.has("direction") && angle.is_some() {
        return ctx.refuse("takes direction or angle, not both.");
    }
    if ctx.reduced {
        cross_fade(ctx, Some(from), to);
        return Ok(Finish::default());
    }
    let direction = match angle {
        None => Some(match input.text("direction") {
            Some(direction) => direction,
            None => ctx.rng.pick(&["left", "right"]),
        }),
        Some(0.0) => Some("right"),
        Some(90.0) => Some("down"),
        Some(180.0 | -180.0) => Some("left"),
        Some(-90.0) => Some("up"),
        Some(_) => None,
    };
    let turn = angle.unwrap_or(0.0);
    let (ux, uy) = STEPS
        .iter()
        .find(|(name, ..)| Some(*name) == direction)
        .map_or_else(
            || {
                let turn = (turn * std::f64::consts::PI) / 180.0;
                (turn.cos(), turn.sin())
            },
            |(_, x, y)| (*x, *y),
        );
    // How far each shot travels: the frame's width (or height) on an axis, so the two stay side
    // by side like one strip of film; off the axes, until they meet along an edge.
    let frame = ctx.frame;
    let reach = |size: f64, step: f64| {
        if step == 0.0 {
            f64::INFINITY
        } else {
            size / step.abs()
        }
    };
    let distance = reach(frame.width, ux).min(reach(frame.height, uy));
    // A whip of a few frames runs half a frame early, so each of its frames samples the middle of
    // its slice of the pan.
    let one = 1.0 / ctx.fps;
    let short = ctx.duration < SHORT_WHIP * one - 1e-6;
    let (begin, finish) = if short {
        (
            round((ctx.start - one / 2.0).max(0.0)),
            round(ctx.end - one / 2.0),
        )
    } else {
        (ctx.start, ctx.end)
    };
    // speed gathers the pan toward the moment `at` names: its start, middle or end.
    let pace = ctx.pace(match ctx.align {
        Align::End => finish,
        Align::Center | Align::Land => begin + (finish - begin) / 2.0,
        Align::Start => begin,
    });
    let whip = Whip {
        ux,
        uy,
        distance,
        smear: whole(distance * input.amount("smear").unwrap_or(0.24)),
        angle: match direction {
            Some(_) if ux != 0.0 => 0.0,
            Some(_) => 90.0,
            None => round_to(turn.rem_euclid(180.0), 2),
        },
        straight: direction.is_some(),
        short,
        easing: ctx.ease(WHIP),
        pace,
        begin,
        finish,
    };
    hold_clip_edges(ctx, input, id_of(from), None, Some(pace.at(finish)));
    hold_clip_edges(ctx, input, id_of(to), Some(begin), None);
    // The leaving shot starts where it is drawn at that moment, its own drift included.
    let now = ctx.state_at(id_of(from), begin)?;
    let leaves = point(now.x, now.y);
    let arrives = point(to.number("x"), to.number("y"));
    let path = |at: Point, lead: f64, shift: Point| {
        (whip.spot(at, lead, shift), whip.spot(at, lead + 1.0, shift))
    };
    let none = point(0.0, 0.0);
    let whip_span = whip
        .pace
        .span(whip.begin, (whip.finish - whip.begin).max(0.02));
    let half = ((whip.finish - whip.begin) / 2.0).max(0.01);
    for (name, step) in whip.steps(path(leaves, 0.0, none), false) {
        ctx.animate_layer(from, "from", name, step);
    }
    ctx.animate_layer(from, "from", "edge-fill", edge_fill(whip_span));
    ctx.animate_layer(
        from,
        "from",
        "fringe-up",
        chromatic_fringe(
            "Chromatic fringe",
            whip.pace.span(whip.begin, half),
            SMEAR_UP,
            0.0,
            0.14,
            whip.angle,
        ),
    );
    for (name, step) in whip.steps(path(arrives, -1.0, none), true) {
        ctx.animate_layer(to, "to", name, step);
    }
    ctx.animate_layer(to, "to", "edge-fill", edge_fill(whip_span));
    ctx.animate_layer(
        to,
        "to",
        "fringe-down",
        chromatic_fringe(
            "Chromatic fringe clears",
            whip.pace.span(whip.begin + half, half),
            SMEAR_DOWN,
            0.14,
            0.0,
            whip.angle,
        ),
    );
    if !whip.short {
        let inertia_px = round(distance * 0.018);
        let overshoot = whip.spot(
            arrives,
            0.0,
            point(whip.ux * inertia_px, whip.uy * inertia_px),
        );
        let settled = whip.spot(arrives, 0.0, none);
        let carry = motion(
            "Camera inertia settle",
            span(whip.pace.at(whip.finish), 0.14),
            SETTLE,
            overshoot,
            settled,
        );
        ctx.animate_layer(to, "to", "inertia", carry);
    }
    if direction.is_none() {
        if [from, to].iter().any(|shot| shot.string("type") == "group") {
            ctx.note("whip-pan angle: a shot is a group, so its corners are not filled (give pictures or clips)");
        } else {
            // Rows stacked along y when the height bounds the travel, else columns along x.
            let along = if frame.height / uy.abs() <= frame.width / ux.abs() {
                point(ux.signum() * frame.width, 0.0)
            } else {
                point(0.0, uy.signum() * frame.height)
            };
            let back = point(-along.x, -along.y);
            fill_corner(ctx, &whip, "fill-to", to, from, path(leaves, 0.0, back));
            fill_corner(
                ctx,
                &whip,
                "fill-from",
                from,
                to,
                path(arrives, -1.0, along),
            );
        }
    }
    ctx.hide_from(from, pace.at(finish));
    Ok(Finish::default())
}

/// An off-axis whip: the two shots meet along one edge, so beside each there is a gap. A copy of
/// `source` rides beside `beside`, one frame along that edge, shown only during the whip.
fn fill_corner(
    ctx: &mut Ctx,
    whip: &Whip,
    part: &str,
    source: &Object,
    beside: &Object,
    path: (Value, Value),
) {
    let mut copy = source.clone();
    if let Value::Object(spot) = &path.0 {
        copy.extend(spot.clone());
    }
    copy.put("role", "decor");
    copy.put("allowOverlap", true);
    if source.string("type") == "video" {
        copy.put("volume", 0.0);
    }
    let copy = ctx.add_at(part, copy, Place::above(beside), None);
    for (name, step) in whip.steps(path, false) {
        ctx.animate(copy, name, step);
    }
    ctx.animate(
        copy,
        "edge-fill",
        edge_fill(
            whip.pace
                .span(whip.begin, (whip.finish - whip.begin).max(0.02)),
        ),
    );
    ctx.animate(copy, "show", show(whip.pace.at(whip.begin)));
    ctx.animate(copy, "hide", hide(whip.pace.at(whip.finish)));
}

// ---- whip-zoom -----------------------------------------------------------------------------

pub const WHIP_ZOOM: Behavior = Behavior::new(whip_zoom).lands(|_, _| 0.5);

fn whip_zoom(ctx: &mut Ctx, input: &Object) -> Built {
    let from = ctx.named("from")?;
    let to = ctx.named("to")?;
    if id_of(from) == id_of(to) {
        return ctx.refuse("needs two different layers.");
    }
    if ctx.reduced {
        cross_fade(ctx, Some(from), to);
        return Ok(Finish::default());
    }
    let area = box_of(from);
    let aim = point_in(area, input.pair("point"));
    let punch = input.amount("amount").unwrap_or(2.1);
    let peak_blur = input.amount("blur").unwrap_or(0.72);
    let (start, duration, end) = (ctx.start, ctx.duration, ctx.end);
    let cut = start + duration * 0.5;
    let overlap = (duration * 0.18).clamp(0.05, 0.12);
    let pace = ctx.pace(cut);
    let in_start = (cut - overlap).max(start);
    let out_end = (cut + overlap).min(end);
    let center = Some(point(
        round((aim.x - area.x) / area.width.max(1.0)),
        round((aim.y - area.y) / area.height.max(1.0)),
    ));

    let now = ctx.state_at(id_of(from), start)?;
    let landed = scaled_about(area, aim, punch);
    let out_span = pace.span(start, (out_end - start).max(0.08));
    let push_out = motion(
        "Whip zoom out",
        out_span,
        ctx.ease(ACCELERATE),
        drawn(&now),
        json!({
            "x": landed.x, "y": landed.y,
            "scaleX": round_to(now.scale_x * punch, 4),
            "scaleY": round_to(now.scale_y * punch, 4),
        }),
    );
    ctx.animate_layer(from, "from", "push", push_out);
    ctx.animate_layer(from, "from", "edge-fill", edge_fill(out_span));
    ctx.animate_layer(
        from,
        "from",
        "blur",
        zoom_blur(
            "Whip zoom blur",
            pace.span(start, (cut - start).max(0.06)),
            ACCELERATE,
            blur(0.0, center),
            blur(peak_blur, center),
        ),
    );
    ctx.animate_layer(
        from,
        "from",
        "fringe",
        chromatic_fringe(
            "Chromatic fringe",
            pace.span(start, (cut - start).max(0.06)),
            ACCELERATE,
            0.0,
            0.18,
            0.0,
        ),
    );
    let fade_out = motion(
        "Whip zoom fade out",
        pace.span((cut - overlap * 0.4).max(start), (overlap * 1.4).max(0.04)),
        FADE,
        opacity(1.0),
        opacity(0.0),
    );
    ctx.animate_layer(from, "from", "fade", fade_out);
    let hidden = pace.at(out_end) + 0.02;
    ctx.hide_from(from, hidden);
    ctx.animate_layer(
        from,
        "from",
        "unblur",
        zoom_blur(
            "Whip zoom blur rests",
            span(hidden, 0.04),
            FADE,
            blur(peak_blur, center),
            blur(0.0, center),
        ),
    );

    start_clips(ctx, id_of(to), pace.at(in_start));
    appear(ctx, to, pace.span(in_start, (overlap * 1.4).max(0.05)));
    let in_span = pace.span(in_start, (end - in_start).max(0.12));
    let rest = scales(to);
    let settle_scale = input.amount("settle").unwrap_or(1.32);
    let settles = motion(
        "Whip zoom inertia settle",
        in_span,
        ctx.ease(SETTLE),
        scaled(rest, settle_scale),
        scaled(rest, 1.0),
    );
    ctx.animate_layer(to, "to", "settle", settles);
    ctx.animate_layer(to, "to", "edge-fill", edge_fill(in_span));
    ctx.animate_layer(
        to,
        "to",
        "blur",
        zoom_blur(
            "Whip zoom blur clears",
            pace.span(in_start, ((end - in_start) * 0.85).max(0.08)),
            SETTLE,
            blur(round(peak_blur * 0.78), Some(point(0.5, 0.5))),
            blur(0.0, Some(point(0.5, 0.5))),
        ),
    );
    ctx.animate_layer(
        to,
        "to",
        "fringe",
        chromatic_fringe(
            "Chromatic fringe clears",
            pace.span(in_start, ((end - in_start) * 0.75).max(0.06)),
            SETTLE,
            0.18,
            0.0,
            0.0,
        ),
    );
    Ok(Finish::at(round(end)))
}

// ---- whip-spin -----------------------------------------------------------------------------

pub const WHIP_SPIN: Behavior = Behavior::new(whip_spin).lands(|_, _| 0.5);

fn whip_spin(ctx: &mut Ctx, input: &Object) -> Built {
    let from = ctx.named("from")?;
    let to = ctx.named("to")?;
    if id_of(from) == id_of(to) {
        return ctx.refuse("needs two different layers.");
    }
    if ctx.reduced {
        cross_fade(ctx, Some(from), to);
        return Ok(Finish::default());
    }
    let dir = match input.text("direction") {
        Some("ccw") | Some("left") => -1.0,
        _ => 1.0,
    };
    let turn = input.amount("angle").unwrap_or(42.0) * dir;
    let peak_blur = input.amount("blur").unwrap_or(32.0);
    let (start, duration, end) = (ctx.start, ctx.duration, ctx.end);
    let cut = start + duration * 0.5;
    let overlap = (duration * 0.18).clamp(0.05, 0.12);
    let pace = ctx.pace(cut);
    let in_start = (cut - overlap).max(start);
    let out_end = (cut + overlap).min(end);

    let now = ctx.state_at(id_of(from), start)?;
    let out_span = pace.span(start, (out_end - start).max(0.08));
    let spin_out = motion(
        "Whip spin out",
        out_span,
        ctx.ease(ACCELERATE),
        json!({
            "rotation": round_to(now.rotation, 2),
            "scaleX": round_to(now.scale_x, 4),
            "scaleY": round_to(now.scale_y, 4),
        }),
        json!({
            "rotation": round_to(now.rotation + turn, 2),
            "scaleX": round_to(now.scale_x * 1.14, 4),
            "scaleY": round_to(now.scale_y * 1.14, 4),
        }),
    );
    ctx.animate_layer(from, "from", "spin", spin_out);
    ctx.animate_layer(from, "from", "edge-fill", edge_fill(out_span));
    ctx.animate_layer(
        from,
        "from",
        "blur",
        spin_blur(
            "Whip spin blur",
            pace.span(start, (cut - start).max(0.06)),
            ACCELERATE,
            json!({ "angle": 0.0, "centerX": 0.5, "centerY": 0.5 }),
            json!({ "angle": peak_blur, "centerX": 0.5, "centerY": 0.5 }),
        ),
    );
    ctx.animate_layer(
        from,
        "from",
        "fringe",
        chromatic_fringe(
            "Chromatic fringe",
            pace.span(start, (cut - start).max(0.06)),
            ACCELERATE,
            0.0,
            0.15,
            0.0,
        ),
    );
    let fade_out = motion(
        "Whip spin fade out",
        pace.span((cut - overlap * 0.4).max(start), (overlap * 1.4).max(0.04)),
        FADE,
        opacity(1.0),
        opacity(0.0),
    );
    ctx.animate_layer(from, "from", "fade", fade_out);
    let hidden = pace.at(out_end) + 0.02;
    ctx.hide_from(from, hidden);
    ctx.animate_layer(
        from,
        "from",
        "unblur",
        spin_blur(
            "Whip spin blur rests",
            span(hidden, 0.04),
            FADE,
            json!({ "angle": peak_blur, "centerX": 0.5, "centerY": 0.5 }),
            json!({ "angle": 0.0, "centerX": 0.5, "centerY": 0.5 }),
        ),
    );

    start_clips(ctx, id_of(to), pace.at(in_start));
    appear(ctx, to, pace.span(in_start, (overlap * 1.4).max(0.05)));
    let in_span = pace.span(in_start, (end - in_start).max(0.12));
    let rest = scales(to);
    let rest_rot = to.number("rotation");
    let spin_in = motion(
        "Whip spin inertia settle",
        in_span,
        ctx.ease(SETTLE),
        json!({
            "rotation": round_to(rest_rot - turn * 0.82, 2),
            "scaleX": round_to(rest.0 * 1.14, 4),
            "scaleY": round_to(rest.1 * 1.14, 4),
        }),
        json!({
            "rotation": rest_rot,
            "scaleX": rest.0,
            "scaleY": rest.1,
        }),
    );
    ctx.animate_layer(to, "to", "settle", spin_in);
    ctx.animate_layer(to, "to", "edge-fill", edge_fill(in_span));
    ctx.animate_layer(
        to,
        "to",
        "blur",
        spin_blur(
            "Whip spin blur clears",
            pace.span(in_start, ((end - in_start) * 0.85).max(0.08)),
            SETTLE,
            json!({ "angle": round(peak_blur * 0.8), "centerX": 0.5, "centerY": 0.5 }),
            json!({ "angle": 0.0, "centerX": 0.5, "centerY": 0.5 }),
        ),
    );
    ctx.animate_layer(
        to,
        "to",
        "fringe",
        chromatic_fringe(
            "Chromatic fringe clears",
            pace.span(in_start, ((end - in_start) * 0.75).max(0.06)),
            SETTLE,
            0.15,
            0.0,
            0.0,
        ),
    );
    Ok(Finish::at(round(end)))
}

// ---- match-motion --------------------------------------------------------------------------

pub const MATCH_MOTION: Behavior = Behavior::new(match_motion).lands(|_, _| 0.45);

fn match_motion(ctx: &mut Ctx, input: &Object) -> Built {
    let from = ctx.named("from")?;
    let to = ctx.named("to")?;
    if id_of(from) == id_of(to) {
        return ctx.refuse("needs two different layers.");
    }
    if ctx.reduced {
        cross_fade(ctx, Some(from), to);
        return Ok(Finish::default());
    }
    let direction = input.text("direction").unwrap_or("up");
    let (ux, uy) = STEPS
        .iter()
        .find(|(name, ..)| *name == direction)
        .map_or((0.0, -1.0), |(_, x, y)| (*x, *y));
    let scale_delta = input.amount("scale").unwrap_or(0.08);
    let (start, duration, end) = (ctx.start, ctx.duration, ctx.end);
    let cut = start + duration * 0.45;
    let pace = ctx.pace(cut);
    let shift_x = whole(ctx.frame.width * 0.06 * ux);
    let shift_y = whole(ctx.frame.height * 0.06 * uy);

    let now = ctx.state_at(id_of(from), start)?;
    let out_span = pace.span(start, (cut - start).max(0.06));
    let carry_out = motion(
        "Match motion out",
        out_span,
        ctx.ease(ACCELERATE),
        drawn(&now),
        json!({
            "x": round_to(now.x + shift_x, 1),
            "y": round_to(now.y + shift_y, 1),
            "scaleX": round_to(now.scale_x * (1.0 + scale_delta), 4),
            "scaleY": round_to(now.scale_y * (1.0 + scale_delta), 4),
        }),
    );
    ctx.animate_layer(from, "from", "carry", carry_out);
    ctx.animate_layer(from, "from", "edge-fill", edge_fill(out_span));
    // Zero-frame invisible cut: outgoing holds full opacity until `cut`, then hides cleanly.
    ctx.hide_from(from, pace.at(cut));

    let in_start = pace.at(cut);
    start_clips(ctx, id_of(to), in_start);
    ctx.animate_layer(to, "to", "show", show(in_start));
    let rest = scales(to);
    let in_span = pace.span(cut, (end - cut).max(0.1));
    let carry_in = motion(
        "Match motion settle",
        in_span,
        ctx.ease(SETTLE),
        json!({
            "x": round_to(to.number("x") - shift_x, 1),
            "y": round_to(to.number("y") - shift_y, 1),
            "scaleX": round_to(rest.0 * (1.0 - scale_delta * 0.85), 4),
            "scaleY": round_to(rest.1 * (1.0 - scale_delta * 0.85), 4),
        }),
        json!({
            "x": to.number("x"),
            "y": to.number("y"),
            "scaleX": rest.0,
            "scaleY": rest.1,
        }),
    );
    ctx.animate_layer(to, "to", "settle", carry_in);
    ctx.animate_layer(to, "to", "edge-fill", edge_fill(in_span));
    Ok(Finish::at(round(end)))
}

// ---- mask-through-shape --------------------------------------------------------------------

pub const MASK_THROUGH_SHAPE: Behavior = Behavior::new(mask_through_shape);

fn mask_through_shape(ctx: &mut Ctx, input: &Object) -> Built {
    let to = ctx.named("to")?;
    let from = if input.has("from") {
        Some(ctx.named("from")?)
    } else {
        None
    };
    if from.is_some_and(|from| id_of(from) == id_of(to)) {
        return ctx.refuse("needs two different layers.");
    }
    if ctx.reduced {
        cross_fade(ctx, from, to);
        return Ok(Finish::default());
    }
    let shape = match input.text("shape") {
        Some(shape) => shape,
        None => ctx.rng.pick(&["circle", "rounded"]),
    };
    let area = box_of(to);
    let origin = point_in(area, input.pair("point"));
    let (start, duration, end) = (ctx.start, ctx.duration, ctx.end);
    // speed gathers the growth toward the start: the shape opens sooner, then holds.
    let pace = ctx.pace(start);
    // The shape's full size covers every corner of `to` from the origin, with a little room.
    let across = (origin.x - area.x)
        .abs()
        .max((area.x + area.width - origin.x).abs());
    let down = (origin.y - area.y)
        .abs()
        .max((area.y + area.height - origin.y).abs());
    let room = match shape {
        "circle" => 2.04,
        "diamond" => 2.1,
        _ => 2.3,
    };
    let size = (across.hypot(down) * room).ceil();
    let kind = if shape == "circle" {
        LayerType::Ellipse
    } else {
        LayerType::Rectangle
    };
    let outline = json!({
        "x": whole(origin.x - size / 2.0), "y": whole(origin.y - size / 2.0),
        "width": size, "height": size, "role": "decor",
        "radius": if shape == "rounded" { whole(size * 0.22) } else { 0.0 },
        "rotation": if shape == "diamond" { 45.0 } else { 0.0 },
    });
    // The shape grows by its size (not its scale), from its center, so a stroke keeps its width.
    let grow = with(
        entering(
            "Grow",
            pace.span(start, duration),
            ctx.ease(FLY),
            json!({ "width": 1.0, "height": 1.0 }),
            json!({ "width": size, "height": size }),
        ),
        "anchor",
        "center",
    );
    // A mask shows the layer just above it where the mask is white, so `to` must be drawn above
    // `from`; the move puts it there.
    if let Some(from) = from
        && ctx.order(id_of(to)) < ctx.order(id_of(from))
    {
        ctx.raise(id_of(to), id_of(from));
    }
    let shape_layer = |fields: Value| {
        let mut layer = create_layer(kind, outline.clone());
        layer.extend(crate::scene::values::object(fields));
        layer
    };
    let white = shape_layer(json!({ "fill": WHITE, "isMask": true }));
    let mask = ctx.add_at("mask", white, Place::below(to), None);
    let starts_at = pace.at(start);
    if starts_at > 0.0 {
        ctx.animate(mask, "show", show(starts_at));
        ctx.animate_layer(to, "to", "show", show(starts_at));
    }
    ctx.animate(mask, "grow", grow.clone());
    // A thin ring rides the edge, above `to`, gone by the time the shape fills the frame.
    let scale = ctx.frame.scale();
    let width = match input.amount("ring") {
        Some(ring) => round_to(ring * scale, 1),
        None => whole(5.0 * scale).max(2.0),
    };
    let color = ctx.color("accent", "accent");
    let ring: Option<Part> = (width > 0.0).then(|| {
        let layer = shape_layer(json!({
            "fillEnabled": false, "stroke": color, "strokeWidth": width, "strokeAlign": "center",
            "allowOverlap": true,
        }));
        let ring = ctx.add_at("ring", layer, Place::above(to), None);
        ctx.animate(ring, "grow", grow);
        ring
    });
    // Inside the shape the new shot is a little too close and eases back, so it has depth.
    let inside = scaled_about(area, origin, 1.12);
    let (wide, high) = scales(to);
    let settles = motion(
        "Settle",
        pace.span(start, duration * 1.15),
        SETTLE,
        json!({ "x": inside.x, "y": inside.y, "scaleX": 1.12 * wide, "scaleY": 1.12 * high }),
        json!({ "x": area.x, "y": area.y, "scaleX": wide, "scaleY": high }),
    );
    ctx.animate_layer(to, "to", "settle", settles);
    if let Some(ring) = ring {
        let fades = motion(
            "Fade",
            pace.span(start + duration * 0.45, duration * 0.4),
            FADE,
            opacity(1.0),
            opacity(0.0),
        );
        ctx.animate(ring, "fade", fades);
        ctx.animate(ring, "hide", hide(pace.at(end)));
    }
    if let Some(from) = from {
        let pushed = scaled_about(box_of(from), origin, 1.08);
        let now = ctx.state_at(id_of(from), start)?;
        let closer = |scale: f64| round_to(scale * 1.04, 4).max(1.08);
        let pushes = motion(
            "Push",
            pace.span(start, duration),
            ACCELERATE,
            drawn(&now),
            json!({ "x": pushed.x, "y": pushed.y,
                "scaleX": closer(now.scale_x), "scaleY": closer(now.scale_y) }),
        );
        ctx.animate_layer(from, "from", "push", pushes);
        ctx.hide_from(from, pace.at(end));
    }
    Ok(Finish::default())
}
