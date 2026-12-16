//! backdrop-flash: for a few frames the shot behind the subject becomes a flat color field, with
//! falling streaks, a rim light on the subject and a small punch-in. The edit passes the shot's
//! cut-out as `subject`; without one the field tints the shot instead, and a note says so.
//!
//! The default numbers come from a frame by frame study of flashes; `engine/blocks/moves/backdrop.js`
//! says where each one was measured. Also here: the hue of a shot, for every move that takes its
//! color from the picture.
use super::fields::Input;
use super::kit::{LINEAR, box_of, center_of, effect, hide, mix, motion, scaled_about, show, span};
use super::runner::{Behavior, Ctx, Finish, Place, Timing};
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::values::{Fields, Object, create_layer, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

/// The flash runs on frames of 1/30 s, whatever the project's rate.
pub const FRAME: f64 = 1.0 / 30.0;
/// On, on, off, on.
const PATTERN: [bool; 4] = [true, true, false, true];
/// The field's hue from the shot's, and the rim light's from the field's, in degrees.
const TURN: f64 = -35.0;
const RIM_TURN: f64 = -25.0;
const FALLBACK: &str = "#36E01C";

/// A color as hue (degrees), saturation and lightness (0 to 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hsl {
    pub h: f64,
    pub s: f64,
    pub l: f64,
}

pub const fn hsl(h: f64, s: f64, l: f64) -> Hsl {
    Hsl { h, s, l }
}

/// #RRGGBB as hue, saturation and lightness.
pub fn hex_to_hsl(hex: &str) -> Hsl {
    let [r, g, b] = [0, 1, 2].map(|index| {
        let channel = hex.get(1 + index * 2..3 + index * 2);
        let value = channel.and_then(|channel| u8::from_str_radix(channel, 16).ok());
        f64::from(value.unwrap_or(0)) / 255.0
    });
    let (high, low) = (r.max(g).max(b), r.min(g).min(b));
    let (l, spread) = ((high + low) / 2.0, high - low);
    if spread == 0.0 {
        return hsl(0.0, 0.0, l);
    }
    let h = if high == r {
        60.0 * (((g - b) / spread) % 6.0)
    } else if high == g {
        60.0 * ((b - r) / spread + 2.0)
    } else {
        60.0 * ((r - g) / spread + 4.0)
    };
    let s = spread / (1.0 - (2.0 * l - 1.0).abs());
    hsl((h + 360.0) % 360.0, s, l)
}

/// Hue, saturation and lightness as #RRGGBB.
pub fn hsl_to_hex(color: Hsl) -> String {
    let Hsl { h, s, l } = color;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hue = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - ((hue % 2.0) - 1.0).abs());
    let parts = match hue {
        hue if hue < 1.0 => [c, x, 0.0],
        hue if hue < 2.0 => [x, c, 0.0],
        hue if hue < 3.0 => [0.0, c, x],
        hue if hue < 4.0 => [0.0, x, c],
        hue if hue < 5.0 => [x, 0.0, c],
        _ => [c, 0.0, x],
    };
    let channels = parts.map(|part| whole((part + l - c / 2.0) * 255.0) as u8);
    let hex: String = channels.iter().map(|part| format!("{part:02X}")).collect();
    format!("#{hex}")
}

/// A shot's hue in degrees and where it was read: "its tritone grade" or "its picture".
#[derive(Debug, Clone, PartialEq)]
pub struct ShotHue {
    pub hue: f64,
    pub from: String,
}

/// The hue of a shot: its own grade (a tritone's midtone, a duotone's highlight), else its
/// measured picture.
pub fn shot_hue(ctx: &Ctx, layer: &Object) -> Option<ShotHue> {
    let animations = layer.get("animations").and_then(Value::as_array);
    for animation in animations.into_iter().flatten().rev() {
        if animation["kind"] != "effect" || animation["enabled"] == false {
            continue;
        }
        let grade = animation["effect"].as_str().unwrap_or_default();
        let key = match grade {
            "tritone" => "midtoneColor",
            "duotone" => "highlightColor",
            _ => continue,
        };
        let color = ["parameters", "to", "from"]
            .iter()
            .find_map(|place| animation[*place].get(key))
            .and_then(Value::as_str)
            .filter(|color| color.len() == 7 && color.starts_with('#'));
        if let Some(found) = color.map(hex_to_hsl)
            && found.s > 0.15
        {
            return Some(ShotHue {
                hue: found.h,
                from: format!("its {grade} grade"),
            });
        }
    }
    let measured = ctx.facts.shot_colors.get(layer.string("id"))?;
    (measured["s"].as_f64()? > 0.12).then_some(ShotHue {
        hue: measured["h"].as_f64()?,
        from: "its picture".into(),
    })
}

/// A pale tint of a shot's own hue for a flat frame on a cut, with the hue it came from; None when
/// no hue is measured, so the caller keeps its own default.
pub fn shot_tint(ctx: &Ctx, layer: &Object) -> Option<(String, ShotHue)> {
    shot_tint_of(ctx, layer, 0.6, 0.9)
}

pub fn shot_tint_of(
    ctx: &Ctx,
    layer: &Object,
    saturation: f64,
    lightness: f64,
) -> Option<(String, ShotHue)> {
    let found = shot_hue(ctx, layer)?;
    Some((hsl_to_hex(hsl(found.hue, saturation, lightness)), found))
}

pub const BACKDROP_FLASH: Behavior = Behavior::new(backdrop_flash).timing(|input, _| Timing {
    length: Some(round_to(pattern_of(input).len() as f64 * FRAME, 4)),
    shortest: None,
});

fn pattern_of(input: &Object) -> Vec<bool> {
    match input.get("frames").and_then(Value::as_array) {
        Some(frames) => frames
            .iter()
            .map(|on| on.as_bool().unwrap_or(on.as_f64().unwrap_or(0.0) != 0.0))
            .collect(),
        None => PATTERN.to_vec(),
    }
}

/// The runs of on frames, each as its first frame and how many follow.
fn on_runs(pattern: &[bool]) -> Vec<(f64, f64)> {
    let mut runs: Vec<(f64, f64)> = Vec::new();
    for (index, _) in pattern.iter().enumerate().filter(|(_, on)| **on) {
        match runs.last_mut() {
            Some((start, frames)) if *start + *frames == index as f64 => *frames += 1.0,
            _ => runs.push((index as f64, 1.0)),
        }
    }
    runs
}

fn backdrop_flash(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let cut_of = layer.string("cutoutOf");
    let footage = if cut_of.is_empty() {
        layer
    } else {
        ctx.layer(cut_of, "layer")?
    };
    // A subject the edit could not make is not in the scene: the field tints instead.
    let subject = match input.text("subject") {
        Some(id) if ctx.order(id) >= 0 => Some(ctx.layer(id, "subject")?),
        _ if !cut_of.is_empty() => Some(layer),
        _ => None,
    };
    let footage_id = footage.string("id");
    if let Some(subject) = subject.map(|subject| subject.string("id"))
        && ctx.order(subject) < ctx.order(footage_id)
    {
        return ctx.refuse(format!(
            "subject: {subject} is under {footage_id}; the cut-out must be above the clip."
        ));
    }
    let pattern = pattern_of(input);
    let runs = on_runs(&pattern);
    if runs.is_empty() {
        return ctx.refuse("frames: give at least one 1 (an on frame).");
    }
    let start = ctx.start;
    let end = round_to(start + pattern.len() as f64 * FRAME, 4);
    let base = field_color(ctx, input, footage);
    let hue = hex_to_hsl(&base).h;

    let frame = ctx.frame;
    let size = whole(frame.width.max(frame.height) * 1.25);
    let mut field = create_layer(
        LayerType::Rectangle,
        json!({
            "x": whole((frame.width - size) / 2.0), "y": whole((frame.height - size) / 2.0),
            "width": size, "height": size, "role": "decor", "allowOverlap": true,
            "fill": { "type": "radial", "stops": [
                { "offset": 0.0, "color": mix(&base, "#FFFFFF", 0.2) },
                { "offset": 0.45, "color": base },
                { "offset": 1.0, "color": mix(&base, "#000000", 0.32) },
            ] },
        }),
    );
    let place = match subject {
        Some(subject) => Place::below(subject),
        None => {
            field.put("blendMode", "color");
            Place::above(footage)
        }
    };
    let field = ctx.add_at("field", field, place, None);
    if subject.is_none() {
        ctx.note(format!("no subject cut-out of {footage_id}: the field tints the shot (blend color) instead of replacing what is behind the subject"));
    }
    // A cut-out kino made for this flash shows on the same frames only, so the shot around the
    // flash renders exactly as before the move.
    let own = subject.filter(|subject| subject.string("cutoutFor") == ctx.name());
    for (index, (first, frames)) in runs.iter().enumerate() {
        let (on, off) = (format!("on-{}", index + 1), format!("off-{}", index + 1));
        let appears = show(start + first * FRAME);
        let goes = hide(start + (first + frames) * FRAME);
        ctx.animate(field, &on, appears.clone());
        ctx.animate(field, &off, goes.clone());
        if let Some(own) = own {
            ctx.animate_layer(own, "subject", &on, appears);
            ctx.animate_layer(own, "subject", &off, goes);
        }
    }
    if input.text("texture") != Some("none") {
        // From the scene's start, so the falling field is full (not just born) when it shows.
        let streaks = effect(
            "Streaks",
            "streaks",
            span(0.0, end.max(FRAME)),
            LINEAR,
            Value::Null,
            json!({ "count": 600.0, "color": mix(&base, "#FFFFFF", 0.35), "color2": mix(&base, "#FFFFFF", 0.8),
                "opacity": 0.35, "direction": 180.0, "haze": 0.0 }),
        );
        ctx.animate(field, "streaks", streaks);
    }
    let when = |(first, frames): (f64, f64)| span(start + first * FRAME, frames * FRAME);
    if let Some(subject) = subject {
        if input.text("tone") != Some("own") {
            // The subject toned in the field's own colors, kept as turns from its hue.
            let tone = json!({
                "shadowColor": hsl_to_hex(hsl(hue + 30.0, 0.44, 0.07)),
                "midtoneColor": hsl_to_hex(hsl(hue - 26.0, 0.49, 0.52)),
                "highlightColor": hsl_to_hex(hsl(hue - 44.0, 0.99, 0.86)),
                "threshold1": 0.18, "threshold2": 0.48, "softness": 0.5, "contrast": 1.1, "normalize": false,
            });
            for (index, run) in runs.iter().enumerate() {
                let toned = effect(
                    "Flash tone",
                    "tritone",
                    when(*run),
                    LINEAR,
                    Value::Null,
                    tone.clone(),
                );
                ctx.animate_layer(subject, "subject", &format!("tone-{}", index + 1), toned);
            }
        } else if own.is_some() {
            keep_grades(ctx, footage, subject, &runs);
        }
        if input.flag("rim") != Some(false) && !ctx.reduced {
            let rim = json!({ "color": hsl_to_hex(hsl(hue + RIM_TURN, 1.0, 0.68)), "width": 8.0,
                "spread": 12.0, "core": 0.0, "edge": "outside", "intensity": 0.6 });
            for (index, run) in runs.iter().enumerate() {
                let lit = effect(
                    "Flash rim",
                    "rim-light",
                    when(*run),
                    LINEAR,
                    Value::Null,
                    rim.clone(),
                );
                ctx.animate_layer(subject, "subject", &format!("rim-{}", index + 1), lit);
            }
        }
    }
    let punch = if ctx.reduced {
        1.0
    } else {
        input.amount("punch").unwrap_or(1.06)
    };
    if punch <= 1.0 {
        return Ok(Finish {
            tags: Some(vec!["flash".into()]),
            ..Finish::at(end)
        });
    }
    // The clip and its cut-out snap closer together (the same box, so they stay on each other) and
    // cut back.
    let here = ctx.state_at(footage_id, start)?;
    let still = box_of(footage);
    let area = RectBox::new(here.x, here.y, still.width, still.height);
    let moved = scaled_about(area, center_of(area), punch);
    let pose = |x: f64, y: f64, by: f64| {
        json!({ "x": round_to(x, 2), "y": round_to(y, 2),
            "scaleX": round_to(here.scale_x * by, 4), "scaleY": round_to(here.scale_y * by, 4) })
    };
    let (rest, close) = (pose(area.x, area.y, 1.0), pose(moved.x, moved.y, punch));
    let mut targets = vec![(footage, "layer")];
    targets.extend(subject.map(|subject| (subject, "subject")));
    for (target, role) in targets {
        let snaps = motion(
            &format!("Flash punch x{}", round_to(punch, 2)),
            span((start - 0.001).max(0.0), 0.001),
            LINEAR,
            rest.clone(),
            close.clone(),
        );
        ctx.animate_layer(target, role, "punch", snaps);
        let back = motion(
            "Flash punch back",
            span(end - 0.001, 0.001),
            LINEAR,
            close.clone(),
            rest.clone(),
        );
        ctx.animate_layer(target, role, "back", back);
    }
    Ok(Finish::at(end))
}

/// The field's color: the one given, else the shot's hue turned, else the study's green.
fn field_color(ctx: &mut Ctx, input: &Object, footage: &Object) -> String {
    if let Some(color) = input.text("color").filter(|color| *color != "auto") {
        return color.to_string();
    }
    let id = footage.string("id");
    match shot_hue(ctx, footage) {
        Some(found) => {
            let color = hsl_to_hex(hsl(found.hue + TURN, 0.78, 0.49));
            let hue = whole(found.hue);
            ctx.note(format!(
                "color {color}: {id}'s hue from {} ({hue}°) turned {TURN}°",
                found.from
            ));
            color
        }
        None => {
            ctx.note(format!(
                "color {FALLBACK}: no hue measured on {id}, the default green"
            ));
            FALLBACK.to_string()
        }
    }
}

/// The clip's own one-hue grades on its cut-out, for the flash's on frames.
fn keep_grades(ctx: &mut Ctx, footage: &Object, subject: &Object, runs: &[(f64, f64)]) {
    let animations = footage.get("animations").and_then(Value::as_array);
    let grades: Vec<&Object> = animations
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|grade| {
            grade.string("kind") == "effect"
                && grade.get("enabled") != Some(&Value::Bool(false))
                && matches!(grade.string("effect"), "tritone" | "duotone")
        })
        .collect();
    for (index, (first, frames)) in runs.iter().enumerate() {
        for (number, grade) in grades.iter().enumerate() {
            let mut copy = (*grade).clone();
            copy.put("start", ctx.start + first * FRAME);
            copy.put("duration", frames * FRAME);
            let name = format!("grade-{}-{}", index + 1, number + 1);
            ctx.animate_layer(subject, "subject", &name, copy);
        }
    }
}
