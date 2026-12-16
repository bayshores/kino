//! ui-plane: real UI on a plane tilted in perspective, floating in a dark void, the look of a
//! calm, premium launch film. The plane lies back 25 to 35 degrees with its far edges falling off
//! into the void, a vignette closes the frame, and the camera drifts slowly over it. `flat` swings
//! the plane flat to the frame for the hero moment (about 0.45 s, fast then soft). 2.5D only.
use super::fields::Input;
use super::kit::{Curve, DRIFT, FADE, hide, leaving, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Part, Place};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, round_to, whole};
use kino_anim::visible_by_operations;
use kino_geom::tilt::{TiltState, tilt_project};
use kino_schema::LayerType;
use serde_json::{Value, json};

/// One angle: the plane's turn (degrees), its eye distance at 1080p (px) and how big it is (a
/// share of the frame it would cover flat). The film plane is bigger than the frame, so it runs
/// off two sides and its far corner fades out in the void; soft is a gentler lean.
#[derive(Clone, Copy)]
struct Angle {
    rotate_x: f64,
    rotate_y: f64,
    rotation: f64,
    perspective: f64,
    size: f64,
}

const LINEAR_ANGLE: Angle = Angle {
    rotate_x: 32.0,
    rotate_y: 18.0,
    rotation: -8.0,
    perspective: 1500.0,
    size: 1.5,
};
const SOFT_ANGLE: Angle = Angle {
    rotate_x: 18.0,
    rotate_y: 10.0,
    rotation: -3.0,
    perspective: 2200.0,
    size: 1.15,
};
const FLAT_ANGLE: Angle = Angle {
    rotate_x: 0.0,
    rotate_y: 0.0,
    rotation: 0.0,
    perspective: 2600.0,
    size: 0.86,
};

// The drift: a share of the frame diagonal a second (a calm film moves 2 to 4% a second), never
// more than DRIFT_MOST of the diagonal in all, a push of 1.5% a second and the plane easing 2
// degrees flatter over the hold, so the light on it changes too.
const DRIFT_SPEED: f64 = 0.02;
const DRIFT_MOST: f64 = 0.1;
const PUSH: f64 = 0.015;
const EASE_FLATTER: f64 = 2.0;
// The swing flat and what it ends at: the plane fills this share of the frame, then pushes 2% a
// second.
const SWING: f64 = 0.45;
const FLAT_SIZE: f64 = 0.9;
const FLAT_PUSH: f64 = 0.02;
// The swing starts from rest, is fastest a third of the way and lands soft; a blur rides its fast
// part, none in reduced motion.
const SWING_CURVE: Curve = Curve::Bezier([0.5, 0.0, 0.1, 1.0]);
const SWING_BLUR: f64 = 8.0;
const REST: f64 = 0.04;
const FADE_SECONDS: f64 = 0.3;
const SHARP: f64 = 1.3;
/// The void is near black, never pure black.
const VOID: &str = "#060708";

/// A turn of the plane: its angles and eye distance.
#[derive(Clone, Copy)]
struct Turn {
    rotate_x: f64,
    rotate_y: f64,
    rotation: f64,
    perspective: f64,
}

/// The pixels behind the plane, as one file the size of its box, and why.
struct Source {
    width: f64,
    height: f64,
    why: String,
}

/// The uploaded file behind a picture or clip layer (its pixel size), when it is known.
fn file_of(ctx: &Ctx, layer: &Object) -> Option<(f64, f64)> {
    let src = layer.string("src");
    if layer.string("type") == "image"
        && let Ok(picture) = ctx.picture(src)
    {
        return Some((picture.width, picture.height));
    }
    let size = ctx.facts.sizes.get(src).copied()?;
    (size.0 > 0.0 && size.1 > 0.0).then_some(size)
}

/// The pixels behind the plane: a picture or clip is its own file; a group (split_image pieces)
/// takes its most magnified picture or clip inside, so the plane is never drawn so big that a
/// piece's pixels look soft.
fn source_of(ctx: &Ctx, layer: &Object, area: (f64, f64)) -> Result<Option<Source>, BlocksError> {
    let id = layer.string("id");
    let mut worst: Option<(f64, (f64, f64), &Object)> = None;
    for part in ctx.media_of(id) {
        let Some(file) = file_of(ctx, part) else {
            continue;
        };
        // The part's size in the plane's own box: its own scale and that of every group between.
        let (mut width, mut height) = area;
        if part.string("id") != id {
            let state = ctx.state_at(part.string("id"), ctx.start)?;
            width = state.width * state.scale_x.abs();
            height = state.height * state.scale_y.abs();
            for group in ctx.parents(part.string("id")) {
                if group.string("id") == id {
                    continue;
                }
                let scale = ctx.state_at(group.string("id"), ctx.start)?;
                width *= scale.scale_x.abs();
                height *= scale.scale_y.abs();
            }
        }
        let inside = (width / file.0).min(height / file.1);
        if inside > 0.0 && worst.is_none_or(|(most, _, _)| inside > most) {
            worst = Some((inside, file, part));
        }
    }
    let Some((inside, file, part)) = worst else {
        return Ok(None);
    };
    let why = if part.string("id") == id {
        format!("{id}'s file is {}x{} px", file.0, file.1)
    } else {
        format!(
            "{} in {id} shows its {}x{} px file at {}x",
            part.string("id"),
            file.0,
            file.1,
            round_to(inside, 2)
        )
    };
    Ok(Some(Source {
        width: area.0 / inside,
        height: area.1 / inside,
        why,
    }))
}

/// How many screen pixels per file pixel the plane is drawn at: the bounds of its turned, scaled
/// and tilted box over the file's size.
fn magnified(area: (f64, f64), file: &Source, turn: Turn, scale: f64) -> f64 {
    let angle = turn.rotation.to_radians();
    let (cos, sin) = (angle.cos(), angle.sin());
    let tilt = TiltState {
        rotate_x: turn.rotate_x,
        rotate_y: turn.rotate_y,
        perspective: turn.perspective,
    };
    let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(u, v)| {
        let x = u * area.0 * scale / 2.0;
        let y = v * area.1 * scale / 2.0;
        tilt_project(&tilt, x * cos - y * sin, x * sin + y * cos)
    });
    let span_of = |values: [f64; 4]| {
        let most = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let least = values.iter().copied().fold(f64::INFINITY, f64::min);
        most - least
    };
    let wide = span_of(corners.map(|point| point.x));
    let high = span_of(corners.map(|point| point.y));
    (wide / file.width).min(high / file.height)
}

/// The largest scale, at most `scale`, at which `turn` stays at or under SHARP times the file's
/// pixels when the scale has grown by `grow` (a push).
fn sharp_scale(area: (f64, f64), file: Option<&Source>, turn: Turn, scale: f64, grow: f64) -> f64 {
    let Some(file) = file.filter(|file| file.width > 0.0 && file.height > 0.0) else {
        return scale;
    };
    let mut fitted = scale;
    for _ in 0..6 {
        let drawn = magnified(area, file, turn, fitted * grow);
        if drawn <= SHARP {
            break;
        }
        fitted *= (SHARP / drawn) * 0.998;
    }
    fitted
}

fn is_short_or_long_hex(color: &str) -> bool {
    (color.len() == 4 || color.len() == 7)
        && color.starts_with('#')
        && color[1..].chars().all(|digit| digit.is_ascii_hexdigit())
}

fn six_digits(hex: &str) -> String {
    let long = if hex.len() == 4 {
        let doubled: String = hex[1..].chars().flat_map(|digit| [digit, digit]).collect();
        format!("#{doubled}")
    } else {
        hex.to_string()
    };
    long.to_uppercase()
}

fn alpha(amount: f64) -> String {
    format!("{:02X}", whole(amount * 255.0) as u32)
}

/// The direction (degrees, in the plane's own coordinates, 0 = right, 90 = down) in which the
/// tilted plane goes away from the eye: positive rotateX tips the top away, positive rotateY the
/// right side, and the plane's own rotation turns its coordinates first.
pub fn far_angle(rotate_x: f64, rotate_y: f64, rotation: f64) -> f64 {
    let screen = (-rotate_x.to_radians().sin())
        .atan2(rotate_y.to_radians().sin())
        .to_degrees();
    round_to(((screen - rotation) % 360.0 + 360.0) % 360.0, 2)
}

pub const UI_PLANE: Behavior = Behavior::new(ui_plane);

fn ui_plane(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let id = layer.string("id");
    let color = input.text("void").unwrap_or(VOID);
    if !is_short_or_long_hex(color) {
        return ctx.refuse(format!(
            "void must be a #hex color such as \"#000\" or \"#0B0C0E\", not \"{color}\"."
        ));
    }
    let dark = six_digits(color);
    let angle = match input.text("angle") {
        Some("soft") => SOFT_ANGLE,
        Some("flat") => FLAT_ANGLE,
        _ => LINEAR_ANGLE,
    };
    let (start, end) = (ctx.start, ctx.end);
    let swing_at = input.amount("flat");
    if swing_at.is_some_and(|at| at < start + 0.5 || at > end - SWING) {
        return ctx.refuse(format!(
            "flat must be from {} to {} s (at least 0.5 s after the move starts and {SWING} s before it ends).",
            round_to(start + 0.5, 2),
            round_to(end - SWING, 2)
        ));
    }
    let state = ctx.state_at(id, start)?;
    let area = (state.width, state.height);
    let (w, h) = (ctx.frame.width, ctx.frame.height);
    let fit = |share: f64| (w * share / area.0).min(h * share / area.1);
    let middle = (w / 2.0, h / 2.0);
    let perspective = whole(angle.perspective * ctx.style.scale);
    // Before a swing the drift comes to rest a frame early: the swing then starts from still.
    let hold_end = swing_at.map_or(end, |at| at - REST);
    let hold = hold_end - start;
    // A picture or clip is never drawn past SHARP times its file's pixels, at the drift's start
    // or at its end (pushed in, 2 degrees flatter), whichever is bigger on screen.
    let file = source_of(ctx, layer, area)?;
    let wanted = fit(angle.size);
    let turn_of = |angle: Angle| Turn {
        rotate_x: angle.rotate_x,
        rotate_y: angle.rotate_y,
        rotation: angle.rotation,
        perspective,
    };
    let mut flatter = turn_of(angle);
    if angle.rotate_x != 0.0 {
        flatter.rotate_x = angle.rotate_x - EASE_FLATTER;
    }
    let size = sharp_scale(area, file.as_ref(), turn_of(angle), wanted, 1.0).min(sharp_scale(
        area,
        file.as_ref(),
        flatter,
        wanted,
        1.0 + PUSH * hold,
    ));
    let why = file
        .as_ref()
        .map(|file| file.why.clone())
        .unwrap_or_default();
    if size < wanted - 1e-4 {
        ctx.note(format!(
            "the plane is {}x, not {}x: {why} and would look soft bigger",
            round_to(size, 2),
            round_to(wanted, 2)
        ));
    }
    let pose = |center: (f64, f64), scale: f64, turn: Turn| {
        let scale = round_to(scale, 4);
        json!({ "x": round_to(center.0 - area.0 / 2.0, 1), "y": round_to(center.1 - area.1 / 2.0, 1),
            "scaleX": scale, "scaleY": scale, "rotateX": turn.rotate_x, "rotateY": turn.rotate_y,
            "rotation": turn.rotation, "perspective": turn.perspective })
    };
    let first = pose(middle, size, turn_of(angle));
    let diagonal = w.hypot(h);
    let travel = (DRIFT_SPEED * hold).min(DRIFT_MOST) * diagonal;
    let moved = (middle.0 - 0.6 * travel, middle.1 - 0.8 * travel);
    let first_scale = first["scaleX"].as_f64().unwrap_or(1.0);
    let last = pose(moved, first_scale * (1.0 + PUSH * hold), flatter);
    // The void: the frame's dark, under the plane, while the move plays.
    let void = ctx.add_at(
        "void",
        create_layer(
            LayerType::Rectangle,
            json!({ "name": "Void", "x": 0.0, "y": 0.0, "width": w, "height": h, "fill": dark,
                "role": "decor", "allowOverlap": true }),
        ),
        Place::below(layer),
        None,
    );
    // The light falls off toward the plane's far edges: a gradient on a copy of the plane's box,
    // moved and tilted with it, from clear on the near half to the void's dark at the far edge.
    let tilted = angle.rotate_x != 0.0 || angle.rotate_y != 0.0;
    let falloff = tilted.then(|| {
        let far = far_angle(angle.rotate_x, angle.rotate_y, angle.rotation);
        let fill = json!({ "type": "linear", "angle": far, "stops": [
            { "offset": 0, "color": format!("{dark}00") }, { "offset": 0.42, "color": format!("{dark}00") },
            { "offset": 1, "color": format!("{dark}{}", alpha(0.92)) }] });
        let made = create_layer(
            LayerType::Rectangle,
            json!({ "name": "Falloff", "x": layer.number("x"), "y": layer.number("y"),
                "width": layer.number("width"), "height": layer.number("height"),
                "role": "decor", "allowOverlap": true, "fill": fill }),
        );
        ctx.add_at("falloff", made, Place::Above(id.into()), None)
    });
    // The vignette: an ellipse the frame's shape, clear in the middle, dark at the corners.
    let side = whole(w * 1.2);
    let fill = json!({ "type": "radial", "angle": 0, "stops": [
        { "offset": 0, "color": format!("{dark}00") }, { "offset": 0.5, "color": format!("{dark}00") },
        { "offset": 0.85, "color": format!("{dark}{}", alpha(0.55)) },
        { "offset": 1, "color": format!("{dark}{}", alpha(0.85)) }] });
    let above = match falloff {
        Some(part) => ctx.id_of(part),
        None => id.to_string(),
    };
    let vignette = ctx.add_at(
        "vignette",
        create_layer(
            LayerType::Rectangle,
            json!({ "name": "Vignette", "x": round_to((w - side) / 2.0, 1), "y": round_to((h - side) / 2.0, 1),
                "width": side, "height": side, "scaleY": round_to(h / w, 4), "role": "decor",
                "allowOverlap": true, "fill": fill }),
        ),
        Place::Above(above),
        None,
    );
    let animate_both = |ctx: &mut Ctx, name: &str, animation: Object| {
        ctx.animate_layer(layer, "plane", name, animation.clone());
        if let Some(part) = falloff {
            ctx.animate(part, name, animation);
        }
    };
    let drift = motion("Plane drift", span(start, hold), DRIFT, first, last.clone());
    animate_both(ctx, "drift", drift);
    // The swing flat: tilt and turn go to 0 as the plane grows to fill the frame, the falloff
    // fades with it (a flat plane has no far edge), then a slow push to the end.
    if let Some(swing_at) = swing_at {
        let swing = if ctx.reduced { 0.001 } else { SWING };
        let after = end - swing_at - swing;
        let pushing = !ctx.reduced && after >= 0.5;
        // Flat and pushed in to the end, still sharp.
        let flat_turn = turn_of(FLAT_ANGLE);
        let grow = if pushing {
            1.0 + FLAT_PUSH * after
        } else {
            1.0
        };
        let flat_size = sharp_scale(area, file.as_ref(), flat_turn, fit(FLAT_SIZE), grow);
        let share = whole(flat_size / fit(1.0) * 100.0);
        let most = FLAT_SIZE * 100.0;
        let short = if share < most {
            format!(" (not {most}%: {why} and would pass {SHARP}x)")
        } else {
            String::new()
        };
        ctx.note(format!(
            "flat at {swing_at} s: the plane lands at {}x, {share}% of the frame{short}",
            round_to(flat_size, 2)
        ));
        let flat = pose(middle, flat_size, flat_turn);
        let swung = motion(
            "Swing flat",
            span(swing_at, swing),
            SWING_CURVE,
            last,
            flat.clone(),
        );
        let flat_scale = flat["scaleX"].as_f64().unwrap_or(1.0);
        let pushed = round_to(flat_scale * (1.0 + FLAT_PUSH * after), 4);
        let push = motion(
            "Slow push",
            span(swing_at + swing, after),
            DRIFT,
            json!({ "scaleX": flat_scale, "scaleY": flat_scale }),
            json!({ "scaleX": pushed, "scaleY": pushed }),
        );
        ctx.animate_layer(layer, "plane", "flat", swung.clone());
        if pushing {
            ctx.animate_layer(layer, "plane", "push", push.clone());
        }
        if let Some(part) = falloff {
            ctx.animate(part, "flat", swung);
            if pushing {
                ctx.animate(part, "push", push);
            }
            let even = span(swing_at, FADE_SECONDS.max(swing));
            let fade = motion(
                "Light even",
                even,
                FADE,
                json!({ "opacity": 1 }),
                json!({ "opacity": 0 }),
            );
            ctx.animate(part, "fade", fade);
        }
        if !ctx.reduced {
            let rest = layer.get("blur").and_then(Value::as_f64).unwrap_or(0.0);
            let smear = rest + whole(SWING_BLUR * ctx.style.scale);
            let blur = |value: f64| json!({ "blur": value });
            let on = motion(
                "Swing blur",
                span(swing_at, swing * 0.3),
                FADE,
                blur(rest),
                blur(smear),
            );
            ctx.animate_layer(layer, "plane", "smear", on);
            let sharp = span(swing_at + swing * 0.3, swing * 0.5);
            let off = motion("Swing sharp", sharp, FADE, blur(smear), blur(rest));
            ctx.animate_layer(layer, "plane", "sharpen", off);
        }
    }
    // The parts show while the move plays and the plane does: on with the shot, cut with the
    // plane's own hides and shows, faded out (never popped) when the move ends before the scene.
    let typed = ctx
        .typed(id)
        .map(|layer| layer.animations.clone())
        .unwrap_or_default();
    let raw = layer.get("animations").and_then(Value::as_array);
    let mut times: Vec<f64> = raw
        .into_iter()
        .flatten()
        .filter(|animation| matches!(animation["kind"].as_str(), Some("hide" | "show")))
        .filter_map(|animation| animation["start"].as_f64())
        .filter(|at| *at > start + 1e-3 && *at < end - 1e-3)
        .collect();
    times.sort_by(f64::total_cmp);
    times.dedup();
    let mut cuts: Vec<Object> = Vec::new();
    let mut shown = true;
    for time in std::iter::once(start).chain(times) {
        if visible_by_operations(&typed, time) == shown {
            continue;
        }
        shown = !shown;
        cuts.push(if shown { show(time) } else { hide(time) });
    }
    if !cuts.is_empty() {
        let plural = if cuts.len() == 1 { "" } else { "s" };
        ctx.note(format!(
            "the void and vignette hide and show with {id} ({} cut{plural})",
            cuts.len()
        ));
    }
    let parts: Vec<Part> = [Some(void), falloff, Some(vignette)]
        .into_iter()
        .flatten()
        .collect();
    for part in parts {
        if start > 0.001 {
            ctx.animate(part, "show", show(start));
        }
        for (index, cut) in cuts.iter().enumerate() {
            ctx.animate(part, &format!("cut{}", index + 1), cut.clone());
        }
        if end >= ctx.scene_duration - 0.001 {
            continue;
        }
        if !(Some(part) == falloff && swing_at.is_some()) {
            let out = span(end - FADE_SECONDS, FADE_SECONDS);
            let fade = leaving(
                "Fade out",
                out,
                FADE,
                json!({ "opacity": 1 }),
                json!({ "opacity": 0 }),
            );
            ctx.animate(part, "out", fade);
        }
        ctx.animate(part, "hide", hide(end));
    }
    if ctx.reduced && swing_at.is_some() {
        ctx.note("reduced motion: the plane cuts flat instead of swinging");
    }
    let tags = if angle.rotate_x != 0.0 {
        vec!["orbit-3d".to_string(), "drift".to_string()]
    } else {
        vec!["drift".to_string()]
    };
    Ok(Finish {
        tags: Some(tags),
        ..Finish::at(end)
    })
}
