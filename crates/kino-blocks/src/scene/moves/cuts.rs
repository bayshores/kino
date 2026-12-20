//! Short transitions between two shots, the kinds social editors offer first: zoom-blur, flash,
//! light-leak, slice, glitch, blur-dissolve, card-tilt and shape-wipe. Each works on two of the
//! scene's own layers, `from` (leaves) and `to` (arrives), and lasts 0.3 to 0.6 s. Under reduced
//! motion each is a plain cross-fade.
use super::backdrop::shot_tint;
use super::fields::Input;
use super::kit::{
    ACCELERATE, Curve, DRIFT, FADE, LEAVE, LINEAR, Point, SETTLE, Span, box_of, effect, entering,
    hide, motion, point_in, scaled_about, show, span, with,
};
use super::runner::{Behavior, Ctx, Finish, Part, Place, Timing};
use super::transitions::{cross_fade, scales, start_clips};
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::values::{Fields, Object, create_layer, object, round, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

type Built = Result<Finish, BlocksError>;

const FLASH: &str = "#FFFFFF";
const LEAK: &str = "#FFA04D";
const WASH: &str = "#FFF3E0";
const MASK: &str = "#FFFFFF";
/// The most used curve in motion templates: a strong ease-out with a soft start.
const SMOOTH: Curve = Curve::Bezier([0.5, 0.0, 0.0, 1.0]);
/// A band leaving: slow start, out fast.
const CLEAR: Curve = Curve::Bezier([0.5, 0.0, 0.75, 0.0]);
/// Two frames off register: nearly a jump.
const JOLT: Curve = Curve::Bezier([0.9, 0.0, 1.0, 0.1]);
/// A flat flash lasts up to this many frames (12 covers a half-second black hold).
const FLAT_FRAMES: i64 = 12;
/// The flashing check allows 3 flashes a second over 2.8% of the frame.
const FLASHES_A_SECOND: usize = 3;

// ---- what the moves share ------------------------------------------------------------------

fn opacity(value: f64) -> Value {
    json!({ "opacity": value })
}

/// The two different shots a transition works on.
fn pair<'a>(ctx: &mut Ctx<'a>) -> Result<(&'a Object, &'a Object), BlocksError> {
    let from = ctx.named("from")?;
    let to = ctx.named("to")?;
    if from.string("id") == to.string("id") {
        return ctx.refuse("needs two different layers.");
    }
    Ok((from, to))
}

/// Under reduced motion every cut is a plain cross-fade.
fn fade_only(ctx: &mut Ctx, from: &Object, to: &Object) -> Built {
    cross_fade(ctx, Some(from), to);
    Ok(Finish::default())
}

/// `to` shows at `at` (a 0.04 s appear, so a clip starts there too); `from` hides a frame later.
/// The new shot is whole a moment before the cut, so a shot whose own hide or clip end falls on the
/// cut never leaves a half-faded frame over the background.
fn cut_at(ctx: &mut Ctx, from: &Object, to: &Object, at: f64) {
    start_clips(ctx, to.string("id"), at - 0.04);
    let appears = entering(
        "Appear",
        span((at - 0.04).max(0.0), 0.02),
        FADE,
        opacity(0.0),
        opacity(1.0),
    );
    ctx.animate_layer(to, "to", "in", appears);
    ctx.hide_from(from, at + 0.02);
}

/// Where a layer is drawn at the move's start, with its scale: the position to a tenth of a
/// pixel and the scale to four places.
struct Now {
    x: f64,
    y: f64,
    scale_x: f64,
    scale_y: f64,
}

impl Now {
    fn of(ctx: &Ctx, layer: &Object) -> Result<Self, BlocksError> {
        let state = ctx.state_at(layer.string("id"), ctx.start)?;
        Ok(Self {
            x: round_to(state.x, 1),
            y: round_to(state.y, 1),
            scale_x: round_to(state.scale_x, 4),
            scale_y: round_to(state.scale_y, 4),
        })
    }

    fn pose(&self) -> Value {
        json!({ "x": self.x, "y": self.y, "scaleX": self.scale_x, "scaleY": self.scale_y })
    }
}

/// A scale pose: both axes of `rest` times `by`.
fn grown(rest: (f64, f64), by: f64) -> Value {
    json!({ "scaleX": round_to(by * rest.0, 4), "scaleY": round_to(by * rest.1, 4) })
}

/// A scale pose at rest.
fn resting(rest: (f64, f64)) -> Value {
    json!({ "scaleX": rest.0, "scaleY": rest.1 })
}

/// A full-frame rectangle over everything (a flash or a color), clear until the move shows it.
fn cover(ctx: &mut Ctx, part: &str, fill: &str, extra: Value) -> Part {
    let frame = ctx.frame;
    let mut fields = object(json!({
        "x": 0.0, "y": 0.0, "width": frame.width, "height": frame.height,
        "fill": fill, "opacity": 0.0, "role": "decor", "allowOverlap": true,
    }));
    fields.extend(object(extra));
    ctx.add(
        part,
        create_layer(LayerType::Rectangle, Value::Object(fields)),
    )
}

// ---- zoom-blur -----------------------------------------------------------------------------

pub const ZOOM_BLUR: Behavior = Behavior::new(zoom_blur);

fn zoom_blur(ctx: &mut Ctx, input: &Object) -> Built {
    let (from, to) = pair(ctx)?;
    if ctx.reduced {
        return fade_only(ctx, from, to);
    }
    let box_ = box_of(from);
    let aim = point_in(box_, input.pair("point"));
    let (start, half) = (ctx.start, ctx.duration / 2.0);
    let middle = start + half;
    let pace = ctx.pace(middle);
    let now = Now::of(ctx, from)?;
    let punch = input.amount("punch").unwrap_or(1.25);
    let peak = input.amount("blur").unwrap_or(0.75);
    let lands = match input.amount("blur") {
        Some(blur) => round(blur * 11.0 / 15.0),
        None => 0.55,
    };
    let into = ctx.ease(ACCELERATE);
    let out = ctx.ease(SMOOTH);
    let landed = scaled_about(box_, aim, punch);
    let center = json!({
        "centerX": round((aim.x - box_.x) / box_.width),
        "centerY": round((aim.y - box_.y) / box_.height),
    });
    let with_center = |amount: f64| {
        let mut blur = object(json!({ "amount": amount }));
        blur.extend(object(center.clone()));
        Value::Object(blur)
    };
    let pushes = motion(
        "Punch in",
        pace.span(start, half),
        into,
        now.pose(),
        json!({ "x": landed.x, "y": landed.y,
            "scaleX": round_to(now.scale_x * punch, 4), "scaleY": round_to(now.scale_y * punch, 4) }),
    );
    ctx.animate_layer(from, "from", "push", pushes);
    let blurs = effect(
        "Zoom blur",
        "zoom-blur",
        pace.span(start, half),
        into,
        json!({ "amount": 0.0 }),
        with_center(peak),
    );
    ctx.animate_layer(from, "from", "blur", blurs);
    cut_at(ctx, from, to, middle);
    let rests = effect(
        "Zoom blur rests",
        "zoom-blur",
        pace.span(middle + 0.02, 0.04),
        FADE,
        json!({ "amount": peak }),
        with_center(0.0),
    );
    ctx.animate_layer(from, "from", "unblur", rests);
    let rest = scales(to);
    let settles = motion(
        "Settle",
        pace.span(middle, half),
        out,
        grown(rest, input.amount("settle").unwrap_or(1.15)),
        resting(rest),
    );
    ctx.animate_layer(to, "to", "settle", settles);
    let clears = effect(
        "Zoom blur",
        "zoom-blur",
        pace.span(middle, half),
        out,
        json!({ "amount": lands }),
        json!({ "amount": 0.0, "centerX": 0.5, "centerY": 0.5 }),
    );
    ctx.animate_layer(to, "to", "blur", clears);
    Ok(Finish::at(ctx.end))
}

// ---- flash ---------------------------------------------------------------------------------

pub const FLASH_CUT: Behavior = Behavior::new(flash)
    .timing(|input, pacing| match input.amount("frames") {
        Some(frames) => Timing {
            length: Some(frames / pacing.fps),
            shortest: Some(1.0 / pacing.fps),
        },
        None => Timing::default(),
    })
    // The peak, a third of the way in, with the cut under it; flat frames start on the hit.
    .lands(|input, _| if input.has("frames") { 0.0 } else { 0.35 });

/// The flash color: the field's hex, "auto" (a pale tint of the next shot's hue), else white.
fn flash_color(ctx: &mut Ctx, input: &Object, to: &Object) -> String {
    if input.text("color") != Some("auto") {
        return ctx.color("color", FLASH);
    }
    let id = to.string("id");
    match shot_tint(ctx, to) {
        Some((color, found)) => {
            ctx.note(format!(
                "color {color}: {id}'s hue from {} ({}°), pale",
                found.from,
                whole(found.hue)
            ));
            color
        }
        None => {
            ctx.note(format!("color {FLASH}: no hue measured on {id}"));
            FLASH.to_string()
        }
    }
}

/// Whether a full-frame layer that is not a clip or picture is on screen at frame `index`.
fn plate_at(ctx: &Ctx, id: &str, index: i64) -> Result<bool, BlocksError> {
    let time = index as f64 / ctx.fps;
    let area = ctx.box_at(id, time)?;
    let whole_frame = ctx.frame.width * ctx.frame.height;
    Ok(area.width * area.height >= 0.97 * whole_frame
        && ctx.shown_at(id, time)
        && ctx.state_at(id, time)?.opacity >= 0.5)
}

/// Flash onsets near the move's span: the full-frame layers that are not clips or pictures (flat
/// plates, other flashes) shown for at most FLAT_FRAMES, sampled every frame from 1 s before to
/// 1 s after, plus this one at `start`. Returns the times, in the best 1 s window holding this
/// flash, of the most onsets.
fn flash_onsets(ctx: &Ctx, start: f64, end: f64) -> Result<Vec<f64>, BlocksError> {
    let plates = ctx
        .top_layers()
        .into_iter()
        .filter(|layer| !matches!(layer.string("type"), "video" | "image" | "group"));
    let mut onsets = vec![start];
    let first = ((start - 1.0) * ctx.fps).floor().max(0.0) as i64;
    let last = ((end + 1.0) * ctx.fps).ceil() as i64;
    for layer in plates {
        let id = layer.string("id");
        let mut was = false;
        for index in first..=last {
            let is = plate_at(ctx, id, index)?;
            // A flash is gone within FLAT_FRAMES; a plate held longer (a backdrop) is not one.
            let mut held = 1;
            if is && !was {
                while held <= FLAT_FRAMES && plate_at(ctx, id, index + held)? {
                    held += 1;
                }
            }
            if is && !was && held <= FLAT_FRAMES {
                onsets.push(round(index as f64 / ctx.fps));
            }
            was = is;
        }
    }
    onsets.sort_by(f64::total_cmp);
    let mut best = vec![start];
    for first in &onsets {
        let window: Vec<f64> = onsets
            .iter()
            .copied()
            .filter(|time| time >= first && time - first < 1.0)
            .collect();
        if window.contains(&start) && window.len() > best.len() {
            best = window;
        }
    }
    Ok(best)
}

/// frames:n, a flat frame: full opacity for n frames, the cut under the first, nothing eased.
fn flat_flash(ctx: &mut Ctx, input: &Object, from: &Object, to: &Object, frames: f64) -> Built {
    let fill = flash_color(ctx, input, to);
    if input.has("ease") || input.has("speed") {
        ctx.note("flash frames: ease and speed are ignored (a flat frame has no ramp)");
    }
    let start = ctx.start;
    start_clips(ctx, to.string("id"), start);
    ctx.animate_layer(to, "to", "show", show(start));
    if ctx.reduced {
        ctx.hide_from(from, start);
        ctx.note("flash: reduced motion, a plain cut");
        return Ok(Finish::at(start));
    }
    // Ends a hair before the last frame boundary, so a rounded time never keeps one frame too many.
    let end = start + frames / ctx.fps - 0.0005;
    let layer = cover(ctx, "flash", &fill, json!({ "opacity": 1.0 }));
    ctx.animate(layer, "show", show(start));
    ctx.animate(layer, "hide", hide(end));
    ctx.hide_from(from, end);
    let times = flash_onsets(ctx, start, end)?;
    let text = |time: f64| round(time).to_string();
    let plural = if frames == 1.0 { "" } else { "s" };
    let under = if frames == 1.0 { "it" } else { "the first" };
    ctx.note(format!(
        "{frames} flat frame{plural} at {} s ({fill}), the cut under {under}",
        text(start)
    ));
    let list = times
        .iter()
        .map(|time| text(*time))
        .collect::<Vec<_>>()
        .join(", ");
    let count = times.len();
    ctx.note(if count > FLASHES_A_SECOND {
        format!(
            "flash frames within 1 s: {count} ({list}), more than the {FLASHES_A_SECOND} a second the flashing check allows over 2.8% of the frame; check judges the rendered frames"
        )
    } else {
        let listed = if count > 1 { format!("{list}; ") } else { String::new() };
        format!(
            "flash frames within 1 s: {count} ({listed}the flashing check allows {FLASHES_A_SECOND} a second)"
        )
    });
    Ok(Finish::at(round(start + frames / ctx.fps)))
}

fn flash(ctx: &mut Ctx, input: &Object) -> Built {
    let (from, to) = pair(ctx)?;
    if let Some(frames) = input.amount("frames") {
        return flat_flash(ctx, input, from, to, frames);
    }
    let fill = flash_color(ctx, input, to);
    if ctx.reduced {
        return fade_only(ctx, from, to);
    }
    // Up fast to full (a third of the move), the cut at the peak, then a longer fall.
    let (start, end) = (ctx.start, ctx.end);
    let peak = start + ctx.duration * 0.35;
    let pace = ctx.pace(peak);
    let fall = ctx.ease(SMOOTH);
    let layer = cover(ctx, "flash", &fill, json!({}));
    let up = motion(
        "Flash",
        pace.span(start, peak - start),
        ACCELERATE,
        opacity(0.0),
        opacity(1.0),
    );
    ctx.animate(layer, "up", up);
    let down = motion(
        "Flash fades",
        pace.span(peak, end - peak),
        fall,
        opacity(1.0),
        opacity(0.0),
    );
    ctx.animate(layer, "down", down);
    ctx.animate(layer, "hide", hide(pace.at(end) + 0.01));
    cut_at(ctx, from, to, peak);
    let rest = scales(to);
    let settles = motion(
        "Settle",
        pace.span(peak, (end - peak).max(0.3)),
        fall,
        grown(rest, 1.04),
        resting(rest),
    );
    ctx.animate_layer(to, "to", "settle", settles);
    Ok(Finish::at(round((end + 0.01).max(peak + 0.3))))
}

// ---- light-leak & film-burn ----------------------------------------------------------------

pub const LIGHT_LEAK: Behavior = Behavior::new(light_leak).lands(|_, _| 0.45);
pub const FILM_BURN: Behavior = Behavior::new(film_burn).lands(|_, _| 0.45);

fn optical_bloom_transition(ctx: &mut Ctx, input: &Object, burn: bool) -> Built {
    let (from, to) = pair(ctx)?;
    let fill = ctx.color("color", if burn { "#FF6A13" } else { LEAK });
    let wash_color = ctx.color("accent", WASH);
    if ctx.reduced {
        return fade_only(ctx, from, to);
    }
    let side = match input.text("side") {
        Some(side) => side,
        None => ctx.rng.pick(&["left", "right"]),
    };
    let opposite = if side == "left" { "right" } else { "left" };
    let direction = if side == "left" { 90.0 } else { 270.0 };
    let opp_direction = if side == "left" { 270.0 } else { 90.0 };
    let frame = ctx.frame;
    let big = frame.width.max(frame.height);
    let (start, end) = (ctx.start, ctx.end);
    let peak = start + ctx.duration * 0.45;
    let overlap = (ctx.duration * 0.22).clamp(0.06, 0.16);
    let pace = ctx.pace(peak);
    let in_start = (peak - overlap).max(start);
    let out_end = (peak + overlap).min(end);
    let glow_radius = whole(frame.height * 0.024).max(8.0);
    let stops = if burn { 1.7 } else { 1.5 };
    let sat = if burn { 1.32 } else { 1.28 };
    let bloom_strength = if burn { 0.6 } else { 0.52 };
    let leak_size = whole(big * 0.62).max(480.0);

    // Outgoing ramps into optical bloom (zero flat colored rectangle layers).
    let rise_span = pace.span(start, (out_end - start).max(0.08));
    let out_fx = if burn {
        with(
            effect(
                "Film burn up",
                "film-burn",
                rise_span,
                ctx.ease(ACCELERATE),
                json!({
                    "amount": 0.0, "edge": side, "reach": 0.5, "scale": 1.0,
                    "speed": 0.65, "deep": "#8C1406", "mid": fill, "hot": wash_color, "blend": "screen"
                }),
                json!({
                    "amount": 0.9, "edge": side, "reach": 0.68, "scale": 1.0,
                    "speed": 0.65, "deep": "#8C1406", "mid": fill, "hot": wash_color, "blend": "screen"
                }),
            ),
            "keepStill",
            "off",
        )
    } else {
        with(
            effect(
                "Light leak up",
                "light-leaks",
                rise_span,
                ctx.ease(DRIFT),
                json!({
                    "count": 4, "size": leak_size, "speed": 65, "direction": direction,
                    "turbulence": 65, "color": fill, "color2": wash_color, "opacity": 0.0, "flicker": 0.25
                }),
                json!({
                    "count": 4, "size": leak_size, "speed": 65, "direction": direction,
                    "turbulence": 65, "color": fill, "color2": wash_color, "opacity": 0.85, "flicker": 0.25
                }),
            ),
            "keepStill",
            "off",
        )
    };
    ctx.animate_layer(from, "from", "bloom-fx", out_fx);

    let grade_up = with(
        effect(
            "Exposure bloom up",
            "color-grade",
            pace.span(start, (peak - start).max(0.06)),
            ACCELERATE,
            json!({ "stops": 0.0, "shoulder": 1.0, "saturation": 1.0 }),
            json!({ "stops": stops, "shoulder": 1.0, "saturation": sat }),
        ),
        "keepStill",
        "off",
    );
    ctx.animate_layer(from, "from", "exposure-up", grade_up);

    let halation_up = with(
        effect(
            "Halation bloom up",
            "glow",
            pace.span(start, (peak - start).max(0.06)),
            ACCELERATE,
            json!({
                "strength": 0.0, "radius": glow_radius, "passes": 2,
                "threshold": 0.65, "softness": 0.4, "color": fill, "colorMix": 0.55, "mode": "spill"
            }),
            json!({
                "strength": bloom_strength, "radius": glow_radius, "passes": 2,
                "threshold": 0.65, "softness": 0.4, "color": fill, "colorMix": 0.55, "mode": "spill"
            }),
        ),
        "keepStill",
        "off",
    );
    ctx.animate_layer(from, "from", "halation-up", halation_up);

    // Overlapping cross-blend across the peak: `to` enters before `from` hides so there is zero
    // black dip and physical light continuity carries across the cut.
    start_clips(ctx, to.string("id"), pace.at(in_start));
    let dissolve_in = entering(
        "Bloom dissolve in",
        pace.span(in_start, (out_end - in_start).max(0.08)),
        FADE,
        opacity(0.0),
        opacity(1.0),
    );
    ctx.animate_layer(to, "to", "in", dissolve_in);

    let fade_start = (peak - overlap * 0.35).max(start);
    let dissolve_out = motion(
        "Bloom dissolve out",
        pace.span(fade_start, (out_end - fade_start).max(0.06)),
        FADE,
        opacity(1.0),
        opacity(0.0),
    );
    ctx.animate_layer(from, "from", "fade", dissolve_out);
    ctx.hide_from(from, pace.at(out_end) + 0.02);

    // Incoming settles out of the optical bloom.
    let fall_span = pace.span(in_start, (end - in_start).max(0.1));
    let in_fx = if burn {
        with(
            effect(
                "Film burn settles",
                "film-burn",
                fall_span,
                ctx.ease(SMOOTH),
                json!({
                    "amount": 0.85, "edge": opposite, "reach": 0.62, "scale": 1.0,
                    "speed": 0.65, "deep": "#8C1406", "mid": fill, "hot": wash_color, "blend": "screen"
                }),
                json!({
                    "amount": 0.0, "edge": opposite, "reach": 0.35, "scale": 1.0,
                    "speed": 0.65, "deep": "#8C1406", "mid": fill, "hot": wash_color, "blend": "screen"
                }),
            ),
            "keepStill",
            "off",
        )
    } else {
        with(
            effect(
                "Light leak settles",
                "light-leaks",
                fall_span,
                ctx.ease(SMOOTH),
                json!({
                    "count": 4, "size": leak_size, "speed": 65, "direction": opp_direction,
                    "turbulence": 65, "color": fill, "color2": wash_color, "opacity": 0.82, "flicker": 0.25
                }),
                json!({
                    "count": 4, "size": leak_size, "speed": 65, "direction": opp_direction,
                    "turbulence": 65, "color": fill, "color2": wash_color, "opacity": 0.0, "flicker": 0.25
                }),
            ),
            "keepStill",
            "off",
        )
    };
    ctx.animate_layer(to, "to", "bloom-fx", in_fx);

    let grade_down = with(
        effect(
            "Exposure bloom settles",
            "color-grade",
            fall_span,
            SETTLE,
            json!({ "stops": stops, "shoulder": 1.0, "saturation": sat }),
            json!({ "stops": 0.0, "shoulder": 1.0, "saturation": 1.0 }),
        ),
        "keepStill",
        "off",
    );
    ctx.animate_layer(to, "to", "exposure-down", grade_down);

    let halation_down = with(
        effect(
            "Halation bloom settles",
            "glow",
            fall_span,
            SETTLE,
            json!({
                "strength": bloom_strength, "radius": glow_radius, "passes": 2,
                "threshold": 0.65, "softness": 0.4, "color": fill, "colorMix": 0.55, "mode": "spill"
            }),
            json!({
                "strength": 0.0, "radius": glow_radius, "passes": 2,
                "threshold": 0.65, "softness": 0.4, "color": fill, "colorMix": 0.55, "mode": "spill"
            }),
        ),
        "keepStill",
        "off",
    );
    ctx.animate_layer(to, "to", "halation-down", halation_down);

    Ok(Finish::at(round(end + 0.02)))
}

fn light_leak(ctx: &mut Ctx, input: &Object) -> Built {
    optical_bloom_transition(ctx, input, false)
}

fn film_burn(ctx: &mut Ctx, input: &Object) -> Built {
    optical_bloom_transition(ctx, input, true)
}

// ---- slice ---------------------------------------------------------------------------------

pub const SLICE: Behavior = Behavior::new(slice);

fn slice(ctx: &mut Ctx, input: &Object) -> Built {
    let (from, to) = pair(ctx)?;
    if ctx.reduced {
        return fade_only(ctx, from, to);
    }
    let fill = ctx.color("color", "surface");
    let other = ctx.color("accent", &fill);
    let count = input.amount("count").unwrap_or(4.0);
    let across = input.text("axis").unwrap_or("across") == "across";
    let frame = ctx.frame;
    let (start, duration) = (ctx.start, ctx.duration);
    let middle = start + duration / 2.0;
    let pace = ctx.pace(middle);
    let covering = ctx.ease(SMOOTH);
    // Each band starts a little after the one before; all cover the frame at the middle.
    let stagger = (0.04_f64).min((duration / 2.0) * 0.4 / (count - 1.0).max(1.0));
    let run = duration / 2.0 - stagger * (count - 1.0);
    let (key, travel) = if across {
        ("x", frame.width)
    } else {
        ("y", frame.height)
    };
    let along = if across { frame.height } else { frame.width };
    for index in 0..count as usize {
        let step = index as f64;
        let sign = if index % 2 == 0 { 1.0 } else { -1.0 };
        // Bands overlap by a pixel so no hairline of the picture shows between them.
        let low = (step * along / count).floor();
        let high = ((step + 1.0) * along / count).ceil() + 1.0;
        let place = if across {
            json!({ "x": -sign * travel, "y": low, "width": frame.width, "height": high - low })
        } else {
            json!({ "x": low, "y": -sign * travel, "width": high - low, "height": frame.height })
        };
        let mut fields = object(json!({
            "fill": if index % 2 == 1 { &other } else { &fill },
            "role": "decor", "allowOverlap": true,
        }));
        fields.extend(object(place));
        let layer = create_layer(LayerType::Rectangle, Value::Object(fields));
        let band = ctx.add(&format!("band-{}", index + 1), layer);
        let begin = start + step * stagger;
        let covers = motion(
            "Cover",
            pace.span(begin, run),
            covering,
            json!({ key: -sign * travel }),
            json!({ key: 0.0 }),
        );
        ctx.animate(band, "cover", covers);
        let leaves = motion(
            "Clear",
            pace.span(middle + step * stagger, run),
            CLEAR,
            json!({ key: 0.0 }),
            json!({ key: sign * travel }),
        );
        ctx.animate(band, "clear", leaves);
        ctx.animate(
            band,
            "hide",
            hide(pace.at(middle + step * stagger + run) + 0.01),
        );
    }
    cut_at(ctx, from, to, middle);
    Ok(Finish::at(round(
        pace.at(middle + stagger * (count - 1.0) + run) + 0.01,
    )))
}

// ---- glitch --------------------------------------------------------------------------------

pub const GLITCH: Behavior = Behavior::new(glitch);

/// Math.sign: 0 stays 0.
fn sign(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value.signum() }
}

/// The way the picture jumps: along the angle, y only moving when the angle is not sideways.
#[derive(Clone, Copy)]
struct Jump {
    x: f64,
    y: f64,
    sideways: bool,
}

impl Jump {
    fn at(angle: f64) -> Self {
        let turn = angle * std::f64::consts::PI / 180.0;
        Self {
            x: turn.cos(),
            y: turn.sin(),
            sideways: angle % 180.0 == 0.0,
        }
    }

    /// `x` and `y` moved `by` pixels along the jump.
    fn shifted(self, x: f64, y: f64, by: f64) -> Object {
        let step = if self.sideways { sign(self.x) } else { self.x };
        let mut moved = object(json!({ "x": round_to(x + by * step, 1) }));
        if !self.sideways {
            moved.put("y", round_to(y + by * self.y, 1));
        }
        moved
    }
}

/// A pose from a shifted position and a scale.
fn posed(position: Object, scale: (f64, f64)) -> Value {
    let mut pose = position;
    pose.put("scaleX", scale.0);
    pose.put("scaleY", scale.1);
    Value::Object(pose)
}

fn glitch(ctx: &mut Ctx, input: &Object) -> Built {
    let (from, to) = pair(ctx)?;
    if ctx.reduced {
        return fade_only(ctx, from, to);
    }
    let strength = input.amount("strength").unwrap_or(0.5);
    let angle = input.amount("angle").unwrap_or(0.0);
    let (start, end) = (ctx.start, ctx.end);
    let middle = start + ctx.duration / 2.0;
    let pace = ctx.pace(middle);
    let width = ctx.frame.width;
    let jump = whole(width * 0.02 * strength).max(2.0);
    let split = round(input.amount("split").unwrap_or(0.9 * strength));
    let close = 1.0 + (jump * 2.4) / width;
    let now = Now::of(ctx, from)?;
    let drawn = ctx.state_at(from.string("id"), start)?;
    let way = Jump::at(angle);
    let jolt = pace.span(middle - 0.07, 0.034);
    let splits = effect(
        "RGB split",
        "rgb-shift",
        pace.span(start, middle - start),
        ctx.ease(ACCELERATE),
        json!({ "amount": 0.0 }),
        json!({ "amount": split, "direction": angle }),
    );
    ctx.animate_layer(from, "from", "split", splits);
    // Two frames off register just before the cut.
    let closer = (
        round_to(now.scale_x * close, 4),
        round_to(now.scale_y * close, 4),
    );
    let jumps = motion(
        "Jump",
        jolt,
        JOLT,
        posed(
            way.shifted(drawn.x, drawn.y, 0.0),
            (now.scale_x, now.scale_y),
        ),
        posed(way.shifted(drawn.x, drawn.y, jump), closer),
    );
    ctx.animate_layer(from, "from", "jump", jumps);
    let torn = Tear {
        count: input.amount("blocks").unwrap_or(0.0),
        jolt,
        end: pace.at(middle) + 0.02,
        way,
        jump,
        at: way.shifted(drawn.x, drawn.y, jump),
        y: drawn.y,
        scale: closer,
    };
    tear(ctx, from, &torn)?;
    cut_at(ctx, from, to, middle);
    // The outgoing shot is hidden from the cut: its split goes back to 0 there, so it never stays on.
    let off = effect(
        "RGB split off",
        "rgb-shift",
        pace.span(middle, 0.034),
        LINEAR,
        json!({ "amount": split }),
        json!({ "amount": 0.0, "direction": angle }),
    );
    ctx.animate_layer(from, "from", "split-off", off);
    let (rest_x, rest_y) = scales(to);
    let back = (round_to(rest_x * close, 4), round_to(rest_y * close, 4));
    let mut settled = object(json!({ "x": to.number("x") }));
    if !way.sideways {
        settled.put("y", to.number("y"));
    }
    let snaps = motion(
        "Snap back",
        pace.span(middle, (end - middle).min(0.1)),
        SETTLE,
        posed(
            way.shifted(to.number("x"), to.number("y"), -jump * 0.7),
            back,
        ),
        posed(settled, (rest_x, rest_y)),
    );
    ctx.animate_layer(to, "to", "snap", snaps);
    let ends = effect(
        "RGB split",
        "rgb-shift",
        pace.span(middle, end - middle),
        SETTLE,
        json!({ "amount": split }),
        json!({ "amount": 0.0, "direction": angle }),
    );
    ctx.animate_layer(to, "to", "split", ends);
    Ok(Finish::at(end))
}

/// What glitch's torn bands need: how many, when they show, and where the jump put the picture.
struct Tear {
    count: f64,
    jolt: Span,
    end: f64,
    way: Jump,
    jump: f64,
    at: Object,
    y: f64,
    scale: (f64, f64),
}

/// Glitch's torn bands: each is a copy of `from` seen through a thin mask band across the jump,
/// shoved further along it, on screen only from the jump to the cut. Placed by the move's seed.
fn tear(ctx: &mut Ctx, from: &Object, torn: &Tear) -> Result<(), BlocksError> {
    if torn.count == 0.0 {
        return Ok(());
    }
    if from.string("type") == "group" {
        ctx.note("glitch blocks: from is a group, so no bands are torn (give a picture or clip)");
        return Ok(());
    }
    let Some(kind) = LayerType::from_str_name(from.string("type")) else {
        return ctx.refuse("blocks: from has no layer type to copy.");
    };
    let frame = ctx.frame;
    let way = torn.way;
    // Bands run across the jump: horizontal bands for a sideways jump, vertical ones for an up or down one.
    let rows = way.x.abs() >= way.y.abs();
    let span_of = if rows { frame.height } else { frame.width };
    let mut look = from.clone();
    for key in ["id", "name", "animations", "move", "parentId"] {
        look.remove(key);
    }
    for index in 0..torn.count as usize {
        let thick = whole(span_of * (0.03 + ctx.rng.roll() * 0.1));
        let spot = whole(ctx.rng.roll() * (span_of - thick));
        let reach = torn.jump * (1.5 + ctx.rng.roll() * 3.0);
        let push = reach * if ctx.rng.roll() < 0.5 { -1.0 } else { 1.0 };
        let band = if rows {
            json!({ "x": 0.0, "y": spot, "width": frame.width, "height": thick })
        } else {
            json!({ "x": spot, "y": 0.0, "width": thick, "height": frame.height })
        };
        let mut fields = object(band);
        fields.extend(object(json!({
            "fill": ctx.color("mask", MASK), "isMask": true, "role": "decor",
        })));
        let mask = ctx.add_at(
            &format!("block-mask-{}", index + 1),
            create_layer(LayerType::Rectangle, Value::Object(fields)),
            Place::above(from),
            None,
        );
        let place = if way.sideways {
            json!({ "x": round_to(torn.at.number("x") + push * sign(if way.x == 0.0 { 1.0 } else { way.x }), 1), "y": torn.y })
        } else {
            json!({ "x": round_to(torn.at.number("x") + push * way.x, 1),
                "y": round_to(torn.at.number("y") + push * way.y, 1) })
        };
        let mut copy = look.clone();
        copy.extend(object(place));
        copy.extend(object(json!({
            "scaleX": torn.scale.0, "scaleY": torn.scale.1,
            "opacity": 1.0, "role": "decor", "allowOverlap": true,
        })));
        if kind == LayerType::Video {
            copy.put("volume", 0.0);
        }
        let above = Place::Above(ctx.id_of(mask));
        let copy = ctx.add_at(
            &format!("block-{}", index + 1),
            create_layer(kind, Value::Object(copy)),
            above,
            None,
        );
        for part in [mask, copy] {
            ctx.animate(part, "show", show(torn.jolt.start));
            ctx.animate(part, "hide", hide(torn.end));
        }
    }
    Ok(())
}

// ---- blur-dissolve -------------------------------------------------------------------------

pub const BLUR_DISSOLVE: Behavior = Behavior::new(blur_dissolve);

fn blur_dissolve(ctx: &mut Ctx, input: &Object) -> Built {
    let (from, to) = pair(ctx)?;
    if ctx.reduced {
        return fade_only(ctx, from, to);
    }
    let scale = ctx.frame.scale();
    let soft = match input.amount("blur") {
        Some(blur) => whole(blur * scale),
        None => whole(28.0 * scale).max(6.0),
    };
    // The new shot is full before the old one fades, so the frame never dips toward the background.
    let (start, end) = (ctx.start, ctx.end);
    let meet = start + ctx.duration * input.amount("overlap").unwrap_or(0.55);
    let pace = ctx.pace(meet);
    let ends = pace.at(end);
    start_clips(ctx, to.string("id"), pace.at(start));
    let dissolves = entering(
        "Dissolve in",
        pace.span(start, meet - start),
        FADE,
        opacity(0.0),
        opacity(1.0),
    );
    ctx.animate_layer(to, "to", "in", dissolves);
    let focus = motion(
        "Sharpen",
        pace.span(start, ctx.duration),
        ctx.ease(SMOOTH),
        json!({ "blur": soft }),
        json!({ "blur": to.number("blur") }),
    );
    ctx.animate_layer(to, "to", "focus", focus);
    let soften = motion(
        "Soften",
        pace.span(start, meet - start),
        ACCELERATE,
        json!({ "blur": from.number("blur") }),
        json!({ "blur": soft }),
    );
    ctx.animate_layer(from, "from", "soften", soften);
    let fades = motion(
        "Dissolve out",
        pace.span(meet, end - meet),
        FADE,
        opacity(1.0),
        opacity(0.0),
    );
    ctx.animate_layer(from, "from", "fade", fades);
    ctx.hide_from(from, ends);
    // Once hidden its blur goes back, so the shot is sharp if it is shown again later.
    let sharp = motion(
        "Sharp again",
        span(ends, 0.02),
        FADE,
        json!({ "blur": soft }),
        json!({ "blur": from.number("blur") }),
    );
    ctx.animate_layer(from, "from", "unsoften", sharp);
    Ok(Finish::at(round(end + 0.02)))
}

// ---- card-tilt -----------------------------------------------------------------------------

pub const CARD_TILT: Behavior = Behavior::new(card_tilt);

/// A pose of a card along one axis: where it is, its scale, its turn and its perspective.
fn card(key: &str, spin: &str, at: f64, scale: (f64, f64), turn: f64, perspective: f64) -> Value {
    json!({ key: at, "scaleX": scale.0, "scaleY": scale.1, spin: turn, "perspective": perspective })
}

fn card_tilt(ctx: &mut Ctx, input: &Object) -> Built {
    let (from, to) = pair(ctx)?;
    if ctx.reduced {
        return fade_only(ctx, from, to);
    }
    let direction = match input.text("direction") {
        Some(direction) => direction,
        None => ctx.rng.pick(&["left", "right"]),
    };
    let sign = if matches!(direction, "left" | "up") {
        -1.0
    } else {
        1.0
    };
    let flat = matches!(direction, "left" | "right");
    // Sideways cards turn about their vertical axis and slide in x; up or down, about the horizontal one in y.
    let (key, spin) = if flat {
        ("x", "rotateY")
    } else {
        ("y", "rotateX")
    };
    let frame = ctx.frame;
    let shift = whole(
        (if flat { frame.width } else { frame.height }) * input.amount("shift").unwrap_or(0.32),
    );
    let turn = input.amount("turn").unwrap_or(50.0);
    let small = input.amount("scale").unwrap_or(0.82);
    // Moving up, the top edge goes back (positive rotateX); moving left, the left edge (negative rotateY).
    let lean = if flat { sign } else { -sign };
    let perspective = whole(frame.width.max(frame.height) * 1.1);
    let (start, end, duration) = (ctx.start, ctx.end, ctx.duration);
    let leave = duration * 0.55;
    let arrive = start + duration * 0.4;
    let pace = ctx.pace(start + duration / 2.0);
    let now = Now::of(ctx, from)?;
    let here = if flat { now.x } else { now.y };
    // The leading edge turns away: moving left, the left edge goes back (negative rotateY).
    let tilts = motion(
        "Tilt away",
        pace.span(start, leave),
        ctx.ease(LEAVE),
        card(
            key,
            spin,
            here,
            (now.scale_x, now.scale_y),
            0.0,
            perspective,
        ),
        card(
            key,
            spin,
            round_to(here + sign * shift, 1),
            (
                round_to(now.scale_x * small, 4),
                round_to(now.scale_y * small, 4),
            ),
            lean * turn,
            perspective,
        ),
    );
    ctx.animate_layer(from, "from", "tilt", tilts);
    let fades = motion(
        "Fade",
        pace.span(start + leave * 0.6, leave * 0.4),
        FADE,
        opacity(1.0),
        opacity(0.0),
    );
    ctx.animate_layer(from, "from", "fade", fades);
    ctx.hide_from(from, pace.at(start + leave));
    start_clips(ctx, to.string("id"), pace.at(arrive));
    let land = end - arrive;
    let arrives = entering(
        "Fade in",
        pace.span(arrive, land * 0.35),
        FADE,
        opacity(0.0),
        opacity(1.0),
    );
    ctx.animate_layer(to, "to", "in", arrives);
    // The landing springs a touch past flat, so the card has weight.
    let (rest_x, rest_y) = scales(to);
    let there = to.number(key);
    let tilt_in = motion(
        "Tilt in",
        pace.span(arrive, land),
        ctx.ease(SMOOTH),
        card(
            key,
            spin,
            round_to(there - sign * shift, 1),
            (round_to(rest_x * small, 4), round_to(rest_y * small, 4)),
            -lean * turn,
            perspective,
        ),
        card(key, spin, there, (rest_x, rest_y), 0.0, perspective),
    );
    let tilt_in = if input.has("ease") {
        tilt_in
    } else {
        with(with(tilt_in, "easing", "back-out"), "intensity", 20.0)
    };
    ctx.animate_layer(to, "to", "tilt", tilt_in);
    Ok(Finish::at(end))
}

// ---- shape-wipe & subject-matte-wipe -------------------------------------------------------

pub const SHAPE_WIPE: Behavior = Behavior::new(shape_wipe);
pub const SUBJECT_MATTE_WIPE: Behavior = Behavior::new(subject_matte_wipe);

struct OpticalWipeSpec<'a> {
    shape: &'a str,
    edge_color: &'a str,
    area: RectBox,
    origin: Point,
    angle: Option<f64>,
    softness: f64,
    depth_handoff: bool,
}

/// Feathered GPU general-reveal wipe (`clock`, `diamond`, `barn`, `iris`/`circle`) with a glowing
/// optical edge and overlapping depth handoff, emitting zero flat opaque cover rectangles.
fn optical_general_wipe(
    ctx: &mut Ctx,
    from: &Object,
    to: &Object,
    spec: OpticalWipeSpec<'_>,
) -> Built {
    let OpticalWipeSpec {
        shape,
        edge_color,
        area,
        origin,
        angle,
        softness,
        depth_handoff,
    } = spec;
    raise_over(ctx, from, to);
    let (start, duration, end) = (ctx.start, ctx.duration, ctx.end);
    let pace = ctx.pace(start);
    let curve = ctx.ease(SMOOTH);
    let within = |value: f64| round_to(value.clamp(0.0, 1.0), 4);
    let cx = within((origin.x - area.x) / area.width.max(1.0));
    let cy = within((origin.y - area.y) / area.height.max(1.0));
    let edge_width = whole(ctx.frame.width * 0.014).max(10.0);
    let gpu_shape = match shape {
        "circle" | "rounded" => "iris",
        other => other,
    };
    let reveal_at = |progress: f64| {
        let mut obj = json!({
            "progress": progress,
            "direction": "right",
            "shape": gpu_shape,
            "softness": softness,
            "centerX": cx,
            "centerY": cy,
            "edgeColor": edge_color,
            "edgeWidth": edge_width,
        });
        if let Some(deg) = angle {
            obj["angle"] = json!(deg);
        }
        json!({ "reveal": obj })
    };

    start_clips(ctx, to.string("id"), pace.at(start));
    let wipes = entering(
        "Optical wipe",
        pace.span(start, duration),
        curve,
        reveal_at(0.0),
        reveal_at(1.0),
    );
    ctx.animate_layer(to, "to", "sweep", wipes);

    if depth_handoff {
        let rest_to = scales(to);
        let settle = motion(
            "Matte depth settle",
            pace.span(start, duration),
            SETTLE,
            grown(rest_to, 1.06),
            resting(rest_to),
        );
        ctx.animate_layer(to, "to", "settle", settle);
        let now = Now::of(ctx, from)?;
        let push = motion(
            "Matte handoff push",
            pace.span(start, duration),
            ACCELERATE,
            now.pose(),
            json!({
                "x": now.x,
                "y": now.y,
                "scaleX": round_to(now.scale_x * 1.04, 4),
                "scaleY": round_to(now.scale_y * 1.04, 4),
            }),
        );
        ctx.animate_layer(from, "from", "push", push);
    }

    // Outgoing remains live underneath while the feathered wipe completes, then hides cleanly.
    ctx.hide_from(from, pace.at(end));
    Ok(Finish::at(end))
}

fn subject_matte_wipe(ctx: &mut Ctx, input: &Object) -> Built {
    let (from, to) = pair(ctx)?;
    let edge_color = ctx.color("color", "accent");
    if ctx.reduced {
        return fade_only(ctx, from, to);
    }
    let shape = input.text("shape").unwrap_or("iris");
    let softness = input.amount("softness").unwrap_or(18.0);
    let angle = (shape == "clock").then(|| input.amount("angle").unwrap_or(-90.0));
    let area = box_of(to);
    let origin = point_in(area, input.pair("point"));
    optical_general_wipe(
        ctx,
        from,
        to,
        OpticalWipeSpec {
            shape,
            edge_color: &edge_color,
            area,
            origin,
            angle,
            softness,
            depth_handoff: true,
        },
    )
}

fn shape_wipe(ctx: &mut Ctx, input: &Object) -> Built {
    let (from, to) = pair(ctx)?;
    let fill = ctx.color("color", "accent");
    if ctx.reduced {
        return fade_only(ctx, from, to);
    }
    let shape = input.text("shape").unwrap_or("circle");
    let area = box_of(to);
    let origin = point_in(area, input.pair("point"));
    if matches!(shape, "clock" | "diamond" | "barn" | "iris") || input.text("edge") == Some("glow")
    {
        let angle = (shape == "clock").then(|| input.amount("angle").unwrap_or(-90.0));
        let softness = input.amount("softness").unwrap_or(14.0);
        return optical_general_wipe(
            ctx,
            from,
            to,
            OpticalWipeSpec {
                shape,
                edge_color: &fill,
                area,
                origin,
                angle,
                softness,
                depth_handoff: false,
            },
        );
    }
    let (start, duration, end) = (ctx.start, ctx.duration, ctx.end);
    let pace = ctx.pace(start);
    let curve = ctx.ease(SMOOTH);
    let frame = ctx.frame;
    let reach = [
        (0.0, 0.0),
        (frame.width, 0.0),
        (0.0, frame.height),
        (frame.width, frame.height),
    ]
    .iter()
    .map(|(x, y)| (x - origin.x).hypot(y - origin.y))
    .fold(0.0_f64, f64::max);
    let room = match shape {
        "circle" => 2.04,
        "diamond" => 2.1,
        _ => 2.3,
    };
    let size = (reach * room).ceil();
    let mut outline = object(json!({
        "x": whole(origin.x - size / 2.0), "y": whole(origin.y - size / 2.0),
        "width": size, "height": size,
        "radius": if shape == "rounded" { whole(size * 0.22) } else { 0.0 },
        "rotation": if shape == "diamond" { 45.0 } else { 0.0 },
    }));
    // A brush edge: the same roughen as split-fields, its size a guess.
    if input.text("edge") == Some("brush") {
        outline.extend(object(json!({
            "roughenSize": round_to(44.0 * frame.scale(), 1), "roughenDetail": 0.7,
            "roughenSeed": ctx.rng.pick(&[3.0, 7.0, 11.0, 19.0]), "roughenBoil": 12.0,
        })));
    }
    let kind = if shape == "circle" {
        LayerType::Ellipse
    } else {
        LayerType::Rectangle
    };
    let shaped = |fields: Value| {
        let mut layer = outline.clone();
        layer.extend(object(fields));
        create_layer(kind, Value::Object(layer))
    };
    let grow = |from: f64, length: f64| {
        with(
            entering(
                "Grow",
                pace.span(from, length),
                curve,
                json!({ "width": 1.0, "height": 1.0 }),
                json!({ "width": size, "height": size }),
            ),
            "anchor",
            "center",
        )
    };
    // Drawn bottom to top: from, the color shape, the mask, to (a mask shows the layer just above it).
    raise_over(ctx, from, to);
    let color = ctx.add_at(
        "shape",
        shaped(json!({ "fill": fill, "opacity": 0.0, "role": "decor", "allowOverlap": true })),
        Place::below(to),
        None,
    );
    ctx.animate(color, "show", show_fast(start));
    ctx.animate(color, "grow", grow(start, duration * 0.6));
    let mask = ctx.add_at(
        "mask",
        shaped(json!({ "fill": ctx.color("mask", MASK), "isMask": true, "role": "decor" })),
        Place::below(to),
        None,
    );
    let opens = start + duration * 0.3;
    let opens_at = pace.at(opens);
    if opens_at > 0.0 {
        ctx.animate(mask, "show", show(opens_at));
        ctx.animate_layer(to, "to", "show", show(opens_at));
    }
    ctx.animate(mask, "grow", grow(opens, end - opens));
    start_clips(ctx, to.string("id"), opens_at);
    ctx.animate(color, "hide", hide(pace.at(end)));
    ctx.hide_from(from, pace.at(end));
    Ok(Finish::at(end))
}

/// The color shape's quick fade in at the start.
fn show_fast(start: f64) -> Object {
    motion("Show", span(start, 0.02), FADE, opacity(0.0), opacity(1.0))
}

/// `to` is drawn above `from`, which a mask needs.
fn raise_over(ctx: &mut Ctx, from: &Object, to: &Object) {
    if ctx.order(to.string("id")) < ctx.order(from.string("id")) {
        ctx.raise(to.string("id"), from.string("id"));
    }
}
