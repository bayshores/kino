//! Footage set pieces: freeze-shutter and masked-type. Both work on a video layer and are chosen
//! by name only (an idea that needs a frozen moment or a title inside the shot); compose never
//! deals them.
//!
//! freeze-shutter: one shutter frame, then the captured moment held sharp with a line of text,
//! or a white blink between shots. masked-type: the type-as-window title of launch films, the shot
//! falls away around one big word that keeps playing the footage, or the word stands behind the
//! subject.
use super::fields::Input;
use super::kit::{
    ARRIVE, Curve, DRIFT, FADE, LEAVE, LINEAR, SETTLE, center_of, contrast, entering, frame_share,
    hide, leaving, motion, point_in, scaled_about, show, span, with,
};
use super::runner::{Behavior, Ctx, Finish, Place, refuse};
use super::text::{plain_layer, resized, typed_layer};
use crate::BlocksError;
use crate::formats::{RectBox, safe_area};
use crate::scene::build::{TextSpec, read_seconds, text_layer};
use crate::scene::values::{Fields, Object, create_layer, round, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

const TRANSFORM_KEYS: [&str; 4] = ["x", "y", "scaleX", "scaleY"];

/// The shutter: a white blink fades out in 0.12 s (one or two frames above half), a black one is
/// fully dark for a frame or two and gone by 0.1 s. One blink is two brightness changes, under
/// the flashing gate's three flashes a second.
struct Blink {
    color: &'static str,
    peak: f64,
    length: f64,
    easing: Curve,
}

fn blink_of(shutter: &str) -> Option<Blink> {
    match shutter {
        "white" => Some(Blink {
            color: "#FFFFFF",
            peak: 0.9,
            length: 0.12,
            easing: SETTLE,
        }),
        "black" => Some(Blink {
            color: "#0B0B0C",
            peak: 1.0,
            length: 0.1,
            easing: LEAVE,
        }),
        _ => None,
    }
}

/// The speed comes back over this long when release is "ramp" (slow at first, like a tape
/// starting).
const RAMP: f64 = 0.5;
const RAMP_CURVE: Curve = Curve::Bezier([0.55, 0.0, 0.75, 0.45]);
const KICK_CURVE: Curve = Curve::Bezier([0.2, 0.7, 0.4, 1.0]);
/// The shot leans in this much while it is held, so the held frame never sits dead still.
const HOLD_PUSH: f64 = 0.04;
const KICK: f64 = 0.045;

pub(super) fn video_of<'a>(
    ctx: &mut Ctx<'a>,
    id: &str,
    field: &str,
) -> Result<&'a Object, BlocksError> {
    let layer = ctx.layer(id, field)?;
    match layer.string("type") {
        "video" => Ok(layer),
        "image" => ctx.refuse(format!(
            "{field}: {id} is a picture; give a video layer (footage)."
        )),
        other => ctx.refuse(format!(
            "{field}: {id} is a {other} layer; give a video layer (footage)."
        )),
    }
}

/// A slow push on `layer` from `from` to `to` about `point`, starting with `kick` (a quick scale
/// bump) when given. Left out when the layer moves by its own animations then.
fn lean_in(
    ctx: &mut Ctx,
    layer: &Object,
    from: f64,
    to: f64,
    point: super::kit::Point,
    grow: f64,
    kick: f64,
) -> Result<bool, BlocksError> {
    let id = layer.string("id");
    let at = ctx.settled_at(id, &TRANSFORM_KEYS, from, to);
    if at > from + 1e-6 {
        ctx.note(format!(
            "no push: {id} moves by its own animations until {at} s"
        ));
        return Ok(false);
    }
    let state = ctx.state_at(id, from)?;
    let area = RectBox::new(state.x, state.y, state.width, state.height);
    let (sx, sy) = (state.scale_x, state.scale_y);
    let place = |scale: f64| {
        let corner = scaled_about(area, point, scale);
        json!({ "x": corner.x, "y": corner.y, "scaleX": round_to(sx * scale, 4), "scaleY": round_to(sy * scale, 4) })
    };
    let rest = json!({ "x": state.x, "y": state.y, "scaleX": sx, "scaleY": sy });
    let mut start = from;
    if kick != 0.0 {
        let kicked = place(1.0 + kick);
        let bump = motion(
            "Shutter kick",
            span(from, 0.07),
            KICK_CURVE,
            rest.clone(),
            kicked,
        );
        ctx.animate_layer(layer, "layer", "kick", bump);
        start = from + 0.07;
    }
    let before = if kick != 0.0 { place(1.0 + kick) } else { rest };
    let lean = motion(
        "Lean in",
        span(start, to - start),
        SETTLE,
        before,
        place(1.0 + kick + grow),
    );
    ctx.animate_layer(layer, "layer", "lean", lean);
    Ok(true)
}

pub const FREEZE_SHUTTER: Behavior = Behavior::new(freeze_shutter);

fn freeze_shutter(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = video_of(ctx, input.string("layer"), "layer")?;
    let id = layer.string("id");
    let hold = input.amount("hold").unwrap_or(1.0);
    let shutter = input.text("shutter").unwrap_or("white");
    let t = ctx.start;
    let release_at = round(t + hold);
    let ramp = if input.text("release").unwrap_or("ramp") == "ramp" {
        RAMP
    } else {
        0.0
    };
    let end = round(release_at + ramp);
    if !ctx.shown_at(id, t) {
        return refuse(format!(
            "freeze-shutter: {id} is not playing on screen at {t} s; start it while the clip shows."
        ));
    }
    let label = input.text("label");
    if let Some(label) = label
        && hold + 1e-6 < read_seconds(label) + 0.3
    {
        return refuse(format!(
            "freeze-shutter: \"{label}\" needs a hold of at least {} s to be read; raise hold or shorten the label.",
            round_to(read_seconds(label) + 0.3, 2)
        ));
    }
    // 1. The clip stops on the beat's frame and starts again at release. Its own speed is what it
    // comes back to.
    let state = ctx.state_at(id, t)?;
    let speed = state
        .extra
        .get("speed")
        .and_then(Value::as_f64)
        .or_else(|| layer.get("mediaSpeed").and_then(Value::as_f64))
        .unwrap_or(1.0);
    let stop = motion(
        "Freeze",
        span(t, 0.001),
        FADE,
        json!({ "speed": speed }),
        json!({ "speed": 0 }),
    );
    ctx.animate_layer(layer, "layer", "stop", stop);
    let go = motion(
        if ramp > 0.0 {
            "Ramp back"
        } else {
            "Play again"
        },
        span(release_at, if ramp > 0.0 { ramp } else { 0.001 }),
        RAMP_CURVE,
        json!({ "speed": 0 }),
        json!({ "speed": speed }),
    );
    ctx.animate_layer(layer, "layer", "go", go);
    let mut tags = vec!["freeze-frame".to_string()];
    // 2. The shutter: a blink over the frame, or a scale kick that the lean carries on from.
    if let Some(blink) = blink_of(shutter).filter(|_| !ctx.reduced) {
        let frame = ctx.frame;
        let cover = ctx.add_at(
            "shutter",
            create_layer(
                LayerType::Rectangle,
                json!({ "name": "Shutter", "x": 0, "y": 0, "width": frame.width, "height": frame.height,
                    "fill": blink.color, "opacity": 0, "role": "decor", "allowOverlap": true }),
            ),
            Place::above(layer),
            None,
        );
        let flash = motion(
            "Blink",
            span(t, blink.length),
            blink.easing,
            json!({ "opacity": blink.peak }),
            json!({ "opacity": 0 }),
        );
        ctx.animate(cover, "blink", flash);
        ctx.animate(cover, "hide", hide(t + blink.length));
        tags.push("flash".to_string());
    }
    // 3. While it is held the shot leans in a little (a kick first for "kick"); it keeps the
    // closer framing after release, so nothing snaps back.
    if !ctx.reduced {
        let area = RectBox::new(state.x, state.y, state.width, state.height);
        let point = point_in(area, input.pair("point"));
        let kick = if shutter == "kick" { KICK } else { 0.0 };
        let kicked = lean_in(ctx, layer, t, end, point, HOLD_PUSH, kick)?;
        if kicked && shutter == "kick" {
            tags.push("beat-kick".to_string());
        }
    }
    // 4. The label: an accent bar draws on from the left, the words slide in on it after the
    // shutter, and both go just before release.
    if let Some(label) = label {
        let frame = ctx.frame;
        let scale = ctx.style.scale;
        let safe = safe_area(frame.width, frame.height);
        let pad = whole(18.0 * scale);
        let wide = if frame.portrait() { 0.9 } else { 0.55 };
        let area = RectBox::new(safe.x + pad, safe.y, safe.width * wide, safe.height * 0.2);
        let mut spec = TextSpec::new("label", label, "label", "h2", area);
        spec.max_lines = 2;
        spec.name = Some(label);
        let text = text_layer(ctx, spec)?;
        let dark = ctx.style.paint("bg").to_string();
        let light = ctx.style.paint("text").to_string();
        let accent = ctx.style.paint("accent").to_string();
        let ink = if contrast(&dark, &accent) >= contrast(&light, &accent) {
            dark
        } else {
            light
        };
        let bar_box = RectBox::new(
            safe.x,
            whole(safe.y + safe.height - text.number("height") - 2.0 * pad),
            text.number("width") + 2.0 * pad,
            text.number("height") + 2.0 * pad,
        );
        let bar = ctx.add(
            "bar",
            create_layer(
                LayerType::Rectangle,
                json!({ "name": "Label bar", "x": bar_box.x, "y": bar_box.y, "width": bar_box.width,
                    "height": bar_box.height, "fill": accent, "radius": whole(6.0 * scale), "role": "decor" }),
            ),
        );
        let mut words = text;
        let words_x = bar_box.x + pad;
        words.put("x", words_x);
        words.put("y", bar_box.y + pad);
        words.put("fill", ink);
        let words = ctx.add("label", words);
        let draw_at = round(t + 0.12);
        let go_at = round(release_at - 0.18);
        let draw = entering(
            "Draw on",
            span(draw_at, 0.28),
            ARRIVE,
            json!({ "width": 1 }),
            json!({ "width": bar_box.width }),
        );
        ctx.animate(bar, "draw", with(draw, "anchor", "left"));
        let slide = entering(
            "Slide in",
            span(draw_at + 0.1, 0.26),
            ARRIVE,
            json!({ "opacity": 0, "x": words_x - whole(16.0 * scale) }),
            json!({ "opacity": 1, "x": words_x }),
        );
        ctx.animate(words, "in", slide);
        for part in [bar, words] {
            let out = leaving(
                "Fade out",
                span(go_at, 0.18),
                LEAVE,
                json!({ "opacity": 1 }),
                json!({ "opacity": 0 }),
            );
            ctx.animate(part, "out", out);
            ctx.animate(part, "hide", hide(release_at));
        }
    }
    Ok(Finish {
        tags: Some(tags),
        ..Finish::at(end)
    })
}

// ---- masked-type ------------------------------------------------------------------------------
const OPEN: f64 = 1.8;
const TYPE_IN: f64 = 0.9;
const TYPE_OUT: f64 = 0.45;
/// Behind the subject: the wash over the footage. Near-black at 0.55 keeps light type at 3:1 or
/// more over any picture, white included.
const SHADE: &str = "#0B0B0C";
const WASH: f64 = 0.55;

pub const MASKED_TYPE: Behavior = Behavior::new(masked_type);

fn without(mut layer: Object, keys: &[&str]) -> Object {
    for key in keys {
        layer.remove(*key);
    }
    layer
}

fn masked_type(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = video_of(ctx, input.string("layer"), "layer")?;
    let layer_id = layer.string("id");
    let subject = match input.text("subject") {
        Some(id) => Some(ctx.layer(id, "subject")?),
        None => None,
    };
    if let Some(subject) = subject
        && ctx.order(subject.string("id")) < ctx.order(layer_id)
    {
        return ctx.refuse(format!(
            "subject: {} is under {layer_id}; the cut-out must be above the footage (cut_out puts it there).",
            subject.string("id")
        ));
    }
    let frame = ctx.frame;
    let layer_box = RectBox::new(
        layer.number("x"),
        layer.number("y"),
        layer.number("width"),
        layer.number("height"),
    );
    if frame_share(layer_box, frame) < 0.6 {
        return ctx.refuse(format!(
            "layer: {layer_id} covers under 60% of the frame; give a full-frame shot."
        ));
    }
    // Your text layer: the move draws a copy of it (its font, size, place) and hides yours
    // meanwhile.
    let yours = match input.text("textLayer") {
        Some(id) => Some(ctx.layer(id, "textLayer")?),
        None => None,
    };
    if let Some(yours) = yours
        && yours.string("type") != "text"
    {
        return ctx.refuse(format!(
            "textLayer: {} is a {}; give a text layer.",
            yours.string("id"),
            yours.string("type")
        ));
    }
    let (mut word, font_size, spacing, text) = match yours {
        Some(yours) => {
            let look = plain_layer(&resized(&typed_layer(yours)?, ctx.fonts));
            let mut word = without(look, &["id", "name", "animations", "move", "parentId"]);
            let name = yours
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(yours.string("id"));
            word.put("name", name);
            word.put("role", "headline");
            let font_size = word.get("fontSize").and_then(Value::as_f64).unwrap_or(40.0);
            let spacing = word
                .get("letterSpacing")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            (word, font_size, spacing, yours.string("text").to_string())
        }
        None => {
            let text = input.string("text").to_string();
            let safe = safe_area(frame.width, frame.height);
            // The word fills most of the safe width, on one line, in the look's display face.
            let sized_at = |ctx: &Ctx, size: f64, width: f64| {
                let area = RectBox::new(safe.x, safe.y, width, safe.height);
                let mut spec = TextSpec::new("word", &text, "headline", "display", area);
                spec.size = Some(size);
                spec.align = "center";
                spec.max_lines = 1;
                spec.uppercase = true;
                spec.name = Some(&text);
                text_layer(ctx, spec)
            };
            let probe = sized_at(ctx, 100.0, frame.width * 6.0)?;
            let tall = if subject.is_some() { 0.42 } else { 0.6 };
            let font_size = whole(
                (100.0 * (safe.width * 0.92) / probe.number("width"))
                    .min(100.0 * (safe.height * tall) / probe.number("height")),
            );
            let mut sized = sized_at(ctx, font_size, frame.width * 2.0)?;
            let spacing = round(font_size * 0.02);
            let letters = text.encode_utf16().count() as f64;
            let width =
                (sized.number("width") + font_size * OPEN * 0.02 * letters + font_size * 0.4)
                    .ceil();
            let top = if input.text("place").unwrap_or("middle") == "top" {
                safe.y + safe.height * 0.06
            } else {
                frame.height / 2.0 - sized.number("height") / 2.0
            };
            sized.put("width", width);
            sized.put("x", whole((frame.width - width) / 2.0));
            sized.put("y", whole(top));
            sized.put("textAlign", "center");
            sized.put("letterSpacing", spacing);
            (sized, font_size, spacing, text)
        }
    };
    let (t, end) = (ctx.start, ctx.end);
    if let Some(yours) = yours {
        // Yours is hidden while the move draws it, and back after if it showed then.
        let back = ctx.shown_at(yours.string("id"), end);
        ctx.animate_layer(yours, "textLayer", "hide", hide(t));
        if back {
            ctx.animate_layer(yours, "textLayer", "show", show(end));
        }
    }
    let needs = TYPE_IN + read_seconds(&text) + TYPE_OUT;
    if ctx.duration < needs - 1e-6 {
        return ctx.refuse(format!(
            "needs dur of at least {} s for \"{text}\" to be read.",
            round_to(needs, 2)
        ));
    }
    let out_at = round(end - TYPE_OUT);
    let word_box = RectBox::new(
        word.number("x"),
        word.number("y"),
        word.number("width"),
        word.number("height"),
    );
    let center = center_of(word_box);
    // The word drifts a little closer the whole time it shows (it never sits still).
    let drift = |ctx: &mut Ctx, target| {
        let grown = scaled_about(word_box, center, 1.05);
        let drift = motion(
            "Drift",
            span(t + TYPE_IN, out_at - t - TYPE_IN),
            DRIFT,
            json!({ "x": word_box.x, "y": word_box.y, "scaleX": 1, "scaleY": 1 }),
            json!({ "x": grown.x, "y": grown.y, "scaleX": 1.05, "scaleY": 1.05 }),
        );
        ctx.animate(target, "drift", drift);
    };
    if let Some(subject) = subject {
        // Behind the subject: a soft dark wash on the footage so the word reads, then the word
        // rises (or cuts on, `reveal`), standing between the footage and the cut-out. The wash
        // is down before the word reads and lifts after it goes.
        let wash = ctx.add_at(
            "wash",
            create_layer(
                LayerType::Rectangle,
                json!({ "name": "Wash", "x": 0, "y": 0, "width": frame.width, "height": frame.height,
                    "fill": SHADE, "opacity": 0, "role": "decor", "allowOverlap": true }),
            ),
            Place::below(subject),
            None,
        );
        let dim = motion(
            "Dim",
            span(t, TYPE_IN / 3.0),
            FADE,
            json!({ "opacity": 0 }),
            json!({ "opacity": WASH }),
        );
        ctx.animate(wash, "in", dim);
        let undim = motion(
            "Undim",
            span(round(out_at + TYPE_OUT / 3.0), round(TYPE_OUT * 2.0 / 3.0)),
            FADE,
            json!({ "opacity": WASH }),
            json!({ "opacity": 0 }),
        );
        ctx.animate(wash, "out", undim);
        ctx.animate(wash, "hide", hide(end));
        // Light ink whatever the look (a light look's text color is dark).
        if yours.is_none() {
            let ink = ctx.style.paint("text").to_string();
            let bg = ctx.style.paint("bg").to_string();
            let fill = if contrast(&ink, SHADE) >= contrast(&bg, SHADE) {
                ink
            } else {
                bg
            };
            word.put("fill", fill);
        }
        let made = ctx.add_at("word", word, Place::below(subject), None);
        // No blur and no closing letters: a plain rise (opacity and a short lift), or a cut-on.
        if ctx.reduced {
            let fade = entering(
                "Fade in",
                span(t, TYPE_IN),
                FADE,
                json!({ "opacity": 0 }),
                json!({ "opacity": 1 }),
            );
            ctx.animate(made, "in", fade);
        } else {
            let arrive = if input.text("reveal") == Some("cut") {
                entering(
                    "Cut on",
                    span(t, 0.04),
                    LINEAR,
                    json!({ "opacity": 0 }),
                    json!({ "opacity": 1 }),
                )
            } else {
                entering(
                    "Rise",
                    span(t, TYPE_IN),
                    SETTLE,
                    json!({ "opacity": 0, "y": word_box.y + whole(word_box.height * 0.35) }),
                    json!({ "opacity": 1, "y": word_box.y }),
                )
            };
            ctx.animate(made, "in", arrive);
            drift(ctx, made);
        }
        // The word goes before the wash lifts, so it never sits on the bright shot.
        let out = leaving(
            "Fade out",
            span(out_at, round(TYPE_OUT * 2.0 / 3.0)),
            LEAVE,
            json!({ "opacity": 1 }),
            json!({ "opacity": 0 }),
        );
        ctx.animate(made, "out", out);
        ctx.animate(made, "hide", hide(end));
        return Ok(Finish {
            tags: Some(vec![
                "type-giant".to_string(),
                "parallax".to_string(),
                "type-behind".to_string(),
            ]),
            ..Finish::at(end)
        });
    }
    // Inside the word: a plate in the background color covers the shot, and a copy of the shot
    // (same file, place, speed and moves, no sound) shows only through the word's letters.
    let plate = ctx.add_at(
        "plate",
        create_layer(
            LayerType::Rectangle,
            json!({ "name": "Plate", "x": 0, "y": 0, "width": frame.width, "height": frame.height,
                "fill": ctx.style.paint("bg"), "opacity": 0, "role": "decor", "allowOverlap": true }),
        ),
        Place::above(layer),
        None,
    );
    let fall = motion(
        "Fall away",
        span(t, TYPE_IN * 0.8),
        FADE,
        json!({ "opacity": 0 }),
        json!({ "opacity": 1 }),
    );
    ctx.animate(plate, "in", fall);
    let back = motion(
        "Come back",
        span(out_at, TYPE_OUT),
        FADE,
        json!({ "opacity": 1 }),
        json!({ "opacity": 0 }),
    );
    ctx.animate(plate, "out", back);
    ctx.animate(plate, "hide", hide(end));
    // A mask is white all over: your layer's styled words keep their sizes, not their colors.
    let ranges = word
        .get("textStyleRanges")
        .and_then(Value::as_array)
        .map(|ranges| {
            ranges
                .iter()
                .map(|range| {
                    let mut range = range.clone();
                    if let Some(style) = range.get_mut("style").and_then(Value::as_object_mut) {
                        style.remove("fill");
                    }
                    range
                })
                .collect::<Vec<_>>()
        });
    let mut mask = word.clone();
    mask.put("fill", "#FFFFFF");
    if let Some(ranges) = ranges {
        mask.put("textStyleRanges", ranges);
    }
    mask.put("isMask", true);
    mask.put("role", "decor");
    let plate_id = ctx.id_of(plate);
    let mask = ctx.add_at("word", mask, Place::Above(plate_id), None);
    let copy = without(layer.clone(), &["id", "name", "move", "animations"]);
    let mut copy = copy;
    copy.put("volume", 0);
    let mask_id = ctx.id_of(mask);
    let fill = ctx.add_at("fill", copy, Place::Above(mask_id), None);
    let own = layer
        .get("animations")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for (index, animation) in own.into_iter().enumerate() {
        let Value::Object(mut animation) = animation else {
            continue;
        };
        animation.remove("id");
        ctx.animate(fill, &format!("own-{}", index + 1), animation);
    }
    // In reduced motion the letters only close up; the slow drift stays (it is small and keeps
    // the footage in the letters from reading as a still).
    let open = round(font_size * 0.02 * OPEN * 3.0);
    let close = if ctx.reduced {
        entering(
            "Close up",
            span(t, TYPE_IN),
            SETTLE,
            json!({ "letterSpacing": open }),
            json!({ "letterSpacing": spacing }),
        )
    } else {
        let big = scaled_about(word_box, center, 1.25);
        entering(
            "Close up",
            span(t, TYPE_IN),
            SETTLE,
            json!({ "x": big.x, "y": big.y, "scaleX": 1.25, "scaleY": 1.25, "letterSpacing": open }),
            json!({ "x": word_box.x, "y": word_box.y, "scaleX": 1, "scaleY": 1, "letterSpacing": spacing }),
        )
    };
    ctx.animate(mask, "in", close);
    drift(ctx, mask);
    for part in [mask, fill] {
        ctx.animate(part, "hide", hide(end));
    }
    Ok(Finish {
        tags: Some(vec!["type-giant".to_string()]),
        ..Finish::at(end)
    })
}
