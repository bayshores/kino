//! impact-accent: one flash, shake, impact frame, dip or strobe on a shot, at a cue that motivates
//! it (`motives` finds the reason or refuses), or a hit: several small parts one frame apart.
//!
//! The size follows the cue's weight. A flash lifts the shot's own exposure, so its colors carry
//! the light and it is never a white card. A shake adds to wherever the shot is, so a pan before it
//! or a drift through it keeps going. Reduced motion has no shake and no strobe, and its flashes
//! and dips are half as strong.
use super::backdrop::{FRAME, ShotHue, hsl, hsl_to_hex, shot_hue, shot_tint_of};
use super::crop::{file_second, subject_in};
use super::fields::Input;
use super::kit::{
    ACCELERATE, Curve, FADE, LINEAR, SETTLE, box_of, effect, hide, is_hex, motion, show, span, with,
};
use super::motives::{Accent, Found, Measured, Motive, Reason};
use super::runner::{Behavior, Ctx, Finish, Place, refuse};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, object, round, round_to, whole};
use kino_anim::{easing_at_or_linear, effect_definition};
use kino_schema::{EasingSpec, LayerType};
use serde_json::{Value, json};

pub const IMPACT_ACCENT: Behavior = Behavior::new(impact_accent);

/// The least time between two strobe flashes: 3 a second at most, the limit against seizures.
const STROBE_GAP: f64 = 0.34;
/// The shake's way from the shot's place at the cue to its place now: there at once.
const AT_ONCE: Curve = Curve::Bezier([0.0, 1.0, 0.0, 1.0]);
/// The burst's count falls fast: 96% gone by the window's middle.
const BURST: Curve = Curve::Bezier([0.3, 1.0, 0.3, 1.0]);
/// The least blend between two tones: one level of 255.
const LEAST_SOFTNESS: f64 = 0.004;

/// What an accent made: its span, its techniques and, for a hit, what it says.
struct Made {
    start: f64,
    end: f64,
    tags: Vec<&'static str>,
    said: Vec<String>,
}

impl Made {
    fn new(start: f64, end: f64, tags: &[&'static str]) -> Self {
        Self {
            start,
            end,
            tags: tags.to_vec(),
            said: Vec::new(),
        }
    }

    fn saying(self, said: String) -> Self {
        Self {
            said: vec![said],
            ..self
        }
    }
}

/// What an accent made, or why it cannot be made on this shot.
type Tried = Result<Made, String>;

fn impact_accent(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let kind = input.text("kind").unwrap_or_default();
    let measured = Measured::read(ctx.facts.cue.as_ref(), ctx.start);
    let accent = Accent::named(kind);
    let found = match accent {
        Some(accent) => measured.reason_for(accent, ctx.start)?,
        None => measured.reason_for_hit(ctx.start, input.amount("weight"))?,
    };
    if ctx.dur.is_some() || (!found.snapped && (ctx.start - found.at).abs() > 1e-3) {
        let at = match &found.cue {
            Some(cue) => format!("\"cue:{}\"", cue.name),
            None => "the time".into(),
        };
        return refuse(format!(
            "impact-accent {kind}: it starts on its cue (at most 2 frames early, never late), so it takes no align or dur; send at {at} alone."
        ));
    }
    let shot = shot_of(ctx, input, &found.reason)?;
    if input.text("color").is_some_and(|color| !is_hex(color)) {
        return ctx.refuse("color is a hex color such as \"#0A0A0C\".");
    }
    let at = if found.snapped { found.at } else { ctx.start };
    let made = match accent {
        Some(accent) => one_accent(ctx, shot, accent, &found, at, &measured)
            .or_else(|why| refuse(format!("impact-accent {kind}: {why}")))?,
        None => hit(ctx, shot, &found, at, &measured, input),
    };
    say(ctx, shot, kind, &found, &made);
    Ok(Finish {
        start: Some(round(made.start)),
        end: Some(round(made.end)),
        tags: Some(made.tags.iter().map(|tag| tag.to_string()).collect()),
        trigger: found.cue.as_ref().map(|cue| {
            json!({ "cue": cue.name, "at": round(found.at), "motive": found.reason.motive.word(),
                "weight": round_to(found.reason.weight, 2), "kind": kind })
        }),
        ..Finish::default()
    })
}

/// The shot to accent: the layer given, else the clip the impact or light is in, else the top
/// picture or clip on screen at the cue.
fn shot_of<'a>(
    ctx: &mut Ctx<'a>,
    input: &Object,
    reason: &Reason,
) -> Result<&'a Object, BlocksError> {
    if let Some(id) = input.text("layer") {
        return ctx.layer(id, "layer");
    }
    let pictures = ctx.scene_layers().iter().filter(|layer| {
        matches!(layer.string("type"), "video" | "image") && layer.string("parentId").is_empty()
    });
    let ids: Vec<&str> = pictures.map(|layer| layer.string("id")).collect();
    let own = ids.iter().find(|id| Some(**id) == reason.layer());
    let top = || ids.iter().rev().find(|id| ctx.shown_at(id, ctx.start));
    match own.or_else(top).copied() {
        Some(id) => ctx.layer(id, "layer"),
        None => refuse(
            "impact-accent: no picture or clip is on screen at the cue; give layer.".to_string(),
        ),
    }
}

/// The receipt: where the accent is, why, and how strong.
fn say(ctx: &mut Ctx, shot: &Object, kind: &str, found: &Found, made: &Made) {
    let weight = round_to(found.reason.weight, 2);
    let sized = if found.reason.weight != found.measured {
        format!(
            "weight {weight} given, {} measured",
            round_to(found.measured, 2)
        )
    } else {
        format!("weight {weight}")
    };
    let head = format!(
        "impact-accent {kind} on {}: {} ({}, {sized})",
        shot.string("id"),
        found.place(),
        found.reason.motive.phrase()
    );
    if kind != "hit" {
        let more = found.note.as_ref().map(|note| format!("; {note}"));
        ctx.note(head + &more.unwrap_or_default());
        return;
    }
    let count = made.said.len();
    let parts = if count == 1 { "part" } else { "parts" };
    let apart = if count > 1 { ", one frame apart" } else { "" };
    ctx.note(format!(
        "{head}: {count} {parts}{apart}: {}. parts:[...] picks them, weight sets the size; a flat frame is the move flash {{frames:1}} at the same cue",
        made.said.join(", ")
    ));
    if let Some(note) = &found.note {
        ctx.note(note.as_str());
    }
}

// ---- the accents -----------------------------------------------------------------------------

fn one_accent(
    ctx: &mut Ctx,
    shot: &Object,
    accent: Accent,
    found: &Found,
    at: f64,
    measured: &Measured,
) -> Tried {
    let reason = &found.reason;
    match accent {
        Accent::Flash => Ok(flash(ctx, shot, reason, at)),
        Accent::Shake => shake(ctx, shot, reason, at, Swing::Full),
        Accent::ImpactFrame => impact_frame(ctx, shot, reason, at),
        Accent::Dip => Ok(dip(ctx, shot, found, at, measured)),
        Accent::Strobe => Ok(strobe(ctx, shot, reason, at)),
    }
}

/// A change of the shot's color for part of the accent; reduced motion keeps its own rules here, so
/// nothing is held still in its place.
fn colored(
    name: &str,
    key: &str,
    (start, seconds): (f64, f64),
    easing: Curve,
    from: Value,
    to: Value,
) -> Object {
    let made = effect(name, key, span(start, seconds), easing, from, to);
    with(made, "keepStill", "off")
}

fn stops(value: f64) -> Value {
    json!({ "stops": value })
}

/// Light on the shot: its exposure up to `peak` stops by `at`, and back down after it.
struct Lift {
    from: f64,
    at: f64,
    down: f64,
    peak: f64,
}

impl Lift {
    fn put(&self, ctx: &mut Ctx, shot: &Object, name: &str, label: &str) {
        let rise = (self.from, (self.at - self.from).max(0.001));
        let up = colored(
            &format!("{label} up"),
            "color-grade",
            rise,
            ACCELERATE,
            stops(0.0),
            stops(self.peak),
        );
        ctx.animate_layer(shot, "impact", &format!("{name}-up"), up);
        let down = colored(
            &format!("{label} down"),
            "color-grade",
            (self.at, self.down),
            SETTLE,
            stops(self.peak),
            stops(0.0),
        );
        ctx.animate_layer(shot, "impact", &format!("{name}-down"), down);
    }
}

/// How many stops a flash of `weight` lifts the shot.
fn flash_peak(ctx: &Ctx, weight: f64) -> f64 {
    let strength = if ctx.reduced { 0.5 } else { 1.0 };
    round_to(0.6 + 1.4 * weight * strength, 2)
}

fn flash(ctx: &mut Ctx, shot: &Object, reason: &Reason, at: f64) -> Made {
    // Light in the shot rises 1 to 3 frames before its peak; anything else comes up 1 frame early.
    let rising = reason.event.as_ref().and_then(|event| event.from);
    let lead = match rising.filter(|_| reason.motive == Motive::Light) {
        Some(from) => (at - from).clamp(FRAME, 3.0 * FRAME),
        None => FRAME,
    };
    let lift = Lift {
        from: (at - lead).max(0.0),
        at,
        down: (3.0 + 5.0 * reason.weight) * FRAME,
        peak: flash_peak(ctx, reason.weight),
    };
    let label = format!(
        "Flash ({} {})",
        reason.motive.word(),
        round_to(reason.weight, 2)
    );
    lift.put(ctx, shot, "flash", &label);
    Made::new(lift.from, at + lift.down, &["flash"])
}

/// How a shake starts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Swing {
    /// At its widest on the cue's frame.
    Full,
    /// At the shot's place on the cue's frame, so that frame does not jump.
    FromRest,
}

/// Which way a hit goes. A seam or an accent has no direction, so it bumps down.
fn direction(reason: &Reason) -> &str {
    let usual = if reason.motive == Motive::Impact {
        "right"
    } else {
        "down"
    };
    reason.dir().unwrap_or(usual)
}

/// The axes a direction such as "up" or "down-left" moves along.
fn axes_of(dir: &str) -> Vec<&'static str> {
    let has = |one: &str, other: &str| dir.contains(one) || dir.contains(other);
    let across = has("left", "right").then_some("x");
    let along = has("up", "down").then_some("y");
    across.into_iter().chain(along).collect()
}

/// A decaying wave, 0.1 s a cycle, along the hit's direction: under 30% by the 4th frame, and over
/// when the wave is at rest, so nothing is held.
fn shake(ctx: &mut Ctx, shot: &Object, reason: &Reason, at: f64, swing: Swing) -> Tried {
    if ctx.reduced {
        ctx.note("impact-accent shake: none in reduced motion");
        return Ok(Made::new(at, at + FRAME, &[]));
    }
    let dir = direction(reason);
    let axes = axes_of(dir);
    let share = 0.01 + 0.01 * reason.weight;
    let spread = if axes.len() > 1 {
        std::f64::consts::SQRT_2
    } else {
        1.0
    };
    let size = ctx.frame.width * share / spread;
    let (length, phase) = match swing {
        Swing::Full => (0.125, 0.25),
        Swing::FromRest => (0.1, 0.0),
    };
    if let Some(start) = cut_short(shot, &axes, at, length) {
        return Err(format!(
            "{} starts a move of {} at {} s, inside the shake ({} to {} s); shake on another hit, or give it a flash.",
            shot.string("id"),
            axes.join(" and "),
            round(start),
            round(at),
            round(at + length)
        ));
    }
    let back = dir.contains("left") || dir.contains("up");
    let amount = round_to(if back { -size } else { size }, 1);
    let here = ctx
        .state_at(shot.string("id"), at)
        .map_err(|error| error.to_string())?;
    let (mut amounts, mut rest) = (Object::new(), Object::new());
    for axis in axes {
        amounts.put(axis, amount);
        let place = if axis == "x" { here.x } else { here.y };
        rest.put(axis, round_to(place, 2));
    }
    let name = format!(
        "Shake ({} {} {dir})",
        reason.motive.word(),
        round_to(reason.weight, 2)
    );
    // It starts from the shot's place at the cue and has no end of its own, so the shot's own moves
    // go on under it.
    let from = Value::Object(rest);
    let moved = motion(&name, span(at, length), AT_ONCE, from, json!({}));
    let wave = json!({ "oscillate": { "amount": amounts, "period": 0.1, "phase": phase,
        "wave": "sine", "decay": 14.0 } });
    let moved = with(with(moved, "fromCurrent", true), "behavior", wave);
    ctx.animate_layer(shot, "impact", "shake", moved);
    Ok(Made::new(at, at + length, &["shake"]))
}

/// When a move of the same axes starts inside the shake: it would cut the shake short.
fn cut_short(shot: &Object, axes: &[&str], at: f64, length: f64) -> Option<f64> {
    let animations = shot.get("animations").and_then(Value::as_array)?;
    let moves_axis = |animation: &Value| {
        ["from", "to"]
            .iter()
            .any(|pose| axes.iter().any(|axis| animation[pose].get(axis).is_some()))
    };
    animations
        .iter()
        .filter(|animation| animation["kind"] != "effect" && moves_axis(animation))
        .map(|animation| animation["start"].as_f64().unwrap_or(0.0))
        .find(|start| *start > at + 1e-6 && *start < at + length)
}

/// The shot turns to a hard black and white silhouette for 1 to 3 frames.
fn impact_frame(ctx: &mut Ctx, shot: &Object, reason: &Reason, at: f64) -> Tried {
    let event = reason.event.as_ref();
    if event.is_some_and(|event| event.how.as_deref() == Some("frame")) {
        let frames = event.and_then(|event| event.frames).unwrap_or(1);
        return Err(format!(
            "the clip already cuts to its own impact frame here ({frames} frames); add nothing, or shake on a contact."
        ));
    }
    let length = whole(1.0 + 2.0 * reason.weight).clamp(1.0, 3.0) * FRAME;
    let hard = json!({ "saturation": 0.0, "contrast": 3.0, "stops": 0.5 });
    let name = format!("Impact frame (impact {})", round_to(reason.weight, 2));
    let grade = colored(&name, "color-grade", (at, length), FADE, hard.clone(), hard);
    ctx.animate_layer(shot, "impact", "frame-grade", grade);
    let ink = json!({ "contrast": 2.0, "colorThreshold": 0.5, "softness": 0.0,
        "defaultColor": ctx.color("color", "#0A0A0C"), "invertLuma": false });
    let inked = colored(
        "Impact frame ink",
        "threshold-color",
        (at, length),
        FADE,
        ink.clone(),
        ink,
    );
    ctx.animate_layer(shot, "impact", "frame-ink", inked);
    Ok(Made::new(at, at + length, &["flash"]))
}

/// The shot darkens over 2 frames and comes back on the song's next seam.
fn dip(ctx: &mut Ctx, shot: &Object, found: &Found, at: f64, measured: &Measured) -> Made {
    let next = measured
        .cues
        .iter()
        .filter(|cue| cue.time > at + 0.1 && cue.name.starts_with("song-"))
        .map(|cue| cue.time)
        .min_by(f64::total_cmp);
    let back = next
        .unwrap_or(at + 1.0)
        .min(ctx.scene_duration)
        .min(at + 8.0);
    let strength = if ctx.reduced { 0.5 } else { 1.0 };
    let depth = round_to(-(1.0 + 2.0 * found.reason.weight) * strength, 2);
    let cue = found.cue.as_ref().map(|cue| cue.name.as_str());
    let fall = 2.0 * FRAME;
    let down = colored(
        &format!("Dip ({})", cue.unwrap_or_default()),
        "color-grade",
        (at, fall),
        SETTLE,
        stops(0.0),
        stops(depth),
    );
    ctx.animate_layer(shot, "impact", "dip-down", down);
    let held = colored(
        "Dip hold",
        "color-grade",
        (at + fall, (back - at - fall).max(0.001)),
        FADE,
        stops(depth),
        stops(depth),
    );
    ctx.animate_layer(shot, "impact", "dip-hold", held);
    Made::new(at, back, &[])
}

/// One frame of light on the fill's onsets, the last and strongest on the cue.
fn strobe(ctx: &mut Ctx, shot: &Object, fill: &Reason, at: f64) -> Made {
    if ctx.reduced {
        ctx.note("impact-accent strobe: none in reduced motion");
        return Made::new(at, at + FRAME, &[]);
    }
    // Counting back from the cue, only onsets far enough before the next one lit.
    let mut lit = vec![at];
    for onset in fill.onsets.iter().rev() {
        if lit[lit.len() - 1] - onset >= STROBE_GAP - 1e-6 {
            lit.push(*onset);
        }
    }
    lit.reverse();
    let count = lit.len();
    for (index, onset) in lit.iter().enumerate() {
        let peak = if index == count - 1 {
            1.6
        } else {
            round_to(0.6 + 0.6 * (index as f64 / count as f64), 2)
        };
        let lift = Lift {
            from: (onset - 0.001).max(0.0),
            at: *onset,
            down: FRAME,
            peak,
        };
        lift.put(ctx, shot, &format!("strobe-{}", index + 1), "Strobe");
    }
    Made::new(lit[0], at + FRAME, &["flash"])
}

// ---- hit -------------------------------------------------------------------------------------

/// The parts of a hit in the order its reason asks for them: an impact moves the camera first,
/// light lights first.
fn hit_order(motive: Motive) -> [&'static str; 5] {
    match motive {
        Motive::Impact => ["shake", "blur", "light", "particles", "recolor"],
        Motive::Light => ["light", "recolor", "particles", "blur", "shake"],
        _ => ["light", "blur", "recolor", "particles", "shake"],
    }
}

/// How many parts a hit of `weight` gets: 1 to 5.
fn hit_count(weight: f64) -> usize {
    (1.0 + 4.0 * weight + 1e-9).floor().clamp(1.0, 5.0) as usize
}

/// Where the shot's subject is, as a share of the shot and of the frame.
struct Spot {
    on: &'static str,
    in_shot: [f64; 2],
    in_frame: [f64; 2],
}

/// What the parts of a hit share.
struct Hit<'a> {
    reason: Reason,
    fill: Option<&'a Reason>,
    /// The cue's time; each part starts a frame after the one before it.
    cue_at: f64,
    hue: Option<ShotHue>,
    subject: Option<Spot>,
    /// The light part's lift, so the recolor after it splits the lifted picture.
    lit: Option<Lift>,
    /// The particle look asked for.
    look: Option<&'a str>,
}

fn hit(
    ctx: &mut Ctx,
    shot: &Object,
    found: &Found,
    at: f64,
    measured: &Measured,
    input: &Object,
) -> Made {
    // A rest asks for less, not more: the dip alone.
    if found.rest {
        return dip(ctx, shot, found, at, measured).saying("dip (a rest in the song)".into());
    }
    let chosen = input.has("parts").then(|| input.texts("parts"));
    let count = match &chosen {
        Some(parts) => parts.len(),
        None => hit_count(found.reason.weight),
    };
    let usual = hit_order(found.reason.motive).map(|part| match part {
        // A fill before the cue makes the strobe take the light's place.
        "light" if found.fill.is_some() => "strobe",
        part => part,
    });
    let order = chosen.unwrap_or_else(|| usual.to_vec());
    let mut hit = Hit {
        reason: found.reason.clone(),
        fill: found.fill.as_ref(),
        cue_at: at,
        hue: shot_hue(ctx, shot),
        subject: subject_at(ctx, shot, at),
        lit: None,
        look: input.text("particles"),
    };
    let mut made = Made::new(at, at + FRAME, &[]);
    let mut skipped = Vec::new();
    for part in order {
        if made.said.len() >= count {
            break;
        }
        let begins = at + made.said.len() as f64 * FRAME;
        let tried = match hit.missing(ctx, shot, part) {
            Some(why) => Err(why),
            None => hit.put(ctx, shot, part, begins),
        };
        match tried {
            Ok(more) => {
                made.start = made.start.min(more.start);
                made.end = made.end.max(more.end);
                made.said.extend(more.said);
                for tag in more.tags {
                    if !made.tags.contains(&tag) {
                        made.tags.push(tag);
                    }
                }
            }
            Err(why) => skipped.push(format!("{part} ({why})")),
        }
    }
    if !skipped.is_empty() {
        ctx.note(format!("skipped: {}", skipped.join(", ")));
    }
    made
}

/// The marked or measured subject of the shot's file around `time`, never the frame's middle.
fn subject_at(ctx: &Ctx, shot: &Object, time: f64) -> Option<Spot> {
    let second = file_second(shot, time);
    let samples = ctx.facts.subjects.get(shot.string("id"));
    let samples = samples.map(Vec::as_slice).unwrap_or_default();
    let found = subject_in(shot, samples, second - 0.5, second + 0.5)?;
    let (area, center) = (box_of(shot), found.center);
    Some(Spot {
        on: found.found.phrase(),
        in_shot: [center.x, center.y],
        in_frame: [
            round((area.x + center.x * area.width) / ctx.frame.width),
            round((area.y + center.y * area.height) / ctx.frame.height),
        ],
    })
}

impl Hit<'_> {
    /// Why this shot or this moment cannot take a part.
    fn missing(&self, ctx: &Ctx, shot: &Object, part: &str) -> Option<String> {
        let id = shot.string("id");
        match part {
            "recolor" if self.hue.is_none() => Some(format!("no hue measured on {id}")),
            "particles" if self.subject.is_none() => {
                Some(format!("no subject found in {id} (mark_subject marks one)"))
            }
            "shake" | "strobe" | "blur" if ctx.reduced => Some("reduced motion".into()),
            "strobe" if self.fill.is_none() => Some("no fill measured before the cue".into()),
            _ => None,
        }
    }

    fn put(&mut self, ctx: &mut Ctx, shot: &Object, part: &str, at: f64) -> Tried {
        match part {
            "light" => Ok(self.light(ctx, shot, at)),
            "strobe" => Ok(self.strobe(ctx, shot, at)),
            "shake" => self.shake(ctx, shot),
            "blur" => Ok(self.blur(ctx, shot, at)),
            "recolor" => Ok(self.recolor(ctx, shot, at)),
            _ => Ok(self.particles(ctx, shot, at)),
        }
    }

    fn light(&mut self, ctx: &mut Ctx, shot: &Object, at: f64) -> Made {
        let made = flash(ctx, shot, &self.reason, at);
        let peak = flash_peak(ctx, self.reason.weight);
        self.lit = Some(Lift {
            from: made.start,
            at,
            down: made.end - at,
            peak,
        });
        made.saying(format!("light {peak} stops"))
    }

    fn strobe(&mut self, ctx: &mut Ctx, shot: &Object, at: f64) -> Made {
        let Some(fill) = self.fill else {
            return Made::new(at, at, &[]);
        };
        self.lit = Some(Lift {
            from: at,
            at,
            down: FRAME,
            peak: 1.6,
        });
        let said = format!("strobe on the fill ({} onsets)", fill.onsets.len());
        strobe(ctx, shot, fill, at).saying(said)
    }

    /// A camera hit is felt on the beat: whatever its place in the order, it starts on the cue's
    /// frame.
    fn shake(&self, ctx: &mut Ctx, shot: &Object) -> Tried {
        let made = shake(ctx, shot, &self.reason, self.cue_at, Swing::FromRest)?;
        let percent = round_to(100.0 * (0.01 + 0.01 * self.reason.weight), 1);
        let dir = direction(&self.reason);
        Ok(made.saying(format!("shake {percent}% {dir} from the cue's frame")))
    }

    /// A blur that falls off over 2 to 5 frames: along an impact's direction, else out of the
    /// subject (the shot's middle without one).
    fn blur(&self, ctx: &mut Ctx, shot: &Object, at: f64) -> Made {
        let weight = self.reason.weight;
        let frames = whole(2.0 + 3.0 * weight);
        let length = frames * FRAME;
        let (made, said) = match self.reason.dir() {
            Some(dir) if self.reason.motive == Motive::Impact => {
                let pixels = whole((20.0 + 60.0 * weight) * ctx.style.scale);
                let upright = dir.contains("up") || dir.contains("down");
                let angle = if upright { 90.0 } else { 0.0 };
                let blurred = |length: f64| json!({ "length": length, "angle": angle });
                let blur = effect(
                    &format!("Hit blur {dir}"),
                    "directional-blur",
                    span(at, length),
                    SETTLE,
                    blurred(pixels),
                    blurred(0.0),
                );
                let said = format!("directional blur {pixels} px {dir} ({frames} frames)");
                (blur, said)
            }
            _ => {
                let [x, y] = self
                    .subject
                    .as_ref()
                    .map_or([0.5, 0.5], |spot| spot.in_shot);
                let amount = round_to(0.15 + 0.5 * weight, 2);
                let blurred = |amount: f64| json!({ "amount": amount, "centerX": x, "centerY": y });
                let blur = effect(
                    "Hit zoom blur",
                    "zoom-blur",
                    span(at, length),
                    SETTLE,
                    blurred(amount),
                    blurred(0.0),
                );
                let from = self.subject.as_ref();
                let from = from.map(|spot| format!(", from the {}", spot.on));
                let from = from.unwrap_or_default();
                (blur, format!("zoom blur {amount} ({frames} frames{from})"))
            }
        };
        ctx.animate_layer(shot, "impact", "hit-blur", made);
        Made::new(at, at + length, &[]).saying(said)
    }

    /// The shot in three tones of its own hue for 1 to 4 frames, split where the shot's own
    /// brightness has its thirds.
    fn recolor(&self, ctx: &mut Ctx, shot: &Object, at: f64) -> Made {
        let frames = whole(1.0 + 3.0 * self.reason.weight);
        let length = frames * FRAME;
        let Some(hue) = &self.hue else {
            return Made::new(at, at, &[]);
        };
        // The light part is still coming down here: the split reads the picture as lifted at the
        // recolor's middle frame.
        let lift = self.lift_at(at + (frames - 1.0) / 2.0 * FRAME);
        let id = shot.string("id");
        let tones = ctx.facts.shot_colors.get(id).map(|color| &color["tones"]);
        let measured = tones.and_then(|tones| Split::measured(tones, lift));
        let split = measured.unwrap_or(Split::GUESSED);
        let tone = |turn: f64, s: f64, l: f64| hsl_to_hex(hsl(hue.hue + turn, s, l));
        let midtone = tone(-26.0, 0.49, 0.52);
        let to = json!({
            "shadowColor": tone(30.0, 0.44, 0.07), "midtoneColor": midtone,
            "highlightColor": tone(-44.0, 0.99, 0.86),
            "threshold1": split.low, "threshold2": split.high,
            "softness": split.softness, "contrast": split.contrast,
        });
        let recolored = colored(
            "Hit recolor",
            "tritone",
            (at, length),
            LINEAR,
            Value::Null,
            to,
        );
        ctx.animate_layer(shot, "impact", "hit-recolor", recolored);
        let lifted = if lift > 0.05 {
            format!(" lifted {} stops by the light", round_to(lift, 2))
        } else {
            String::new()
        };
        let place = if measured.is_some() {
            format!(
                "tones split at luma {} and {}, nearest the thirds of {id}'s picture{lifted}",
                split.low, split.high
            )
        } else {
            format!("no brightness measured on {id}: tones split at luma 0.18 and 0.48")
        };
        Made::new(at, at + length, &[]).saying(format!(
            "recolor tritone {midtone} ({frames} frames, {id}'s hue from {}; {place})",
            hue.from
        ))
    }

    /// How many stops the hit's light still lifts the shot at `time`.
    fn lift_at(&self, time: f64) -> f64 {
        let Some(lit) = &self.lit else {
            return 0.0;
        };
        let gone = ((time - lit.at) / lit.down.max(1e-6)).clamp(0.0, 1.0);
        let Curve::Bezier(settle) = SETTLE else {
            return 0.0;
        };
        let easing = EasingSpec::CubicBezier(settle);
        lit.peak * (1.0 - easing_at_or_linear(Some(&easing), gone, None))
    }

    /// A burst out of the subject, most of it born in the first frames.
    fn particles(&self, ctx: &mut Ctx, shot: &Object, at: f64) -> Made {
        let weight = self.reason.weight;
        let look = match self.look {
            Some(look) => look,
            None => ctx.rng.pick(&["sparks", "dust", "embers"]),
        };
        let Some(spot) = &self.subject else {
            return Made::new(at, at, &[]);
        };
        let window = round(0.4 + 0.6 * weight);
        let count = whole(60.0 + 340.0 * weight);
        let strength = if ctx.reduced { 0.5 } else { 1.0 };
        let speed = whole((400.0 + 600.0 * weight) * ctx.style.scale * strength);
        let size = round_to(particle_size(look) * (1.0 + weight) * ctx.style.scale, 1);
        let frame = ctx.frame;
        let layer = create_layer(
            LayerType::Rectangle,
            json!({ "name": "Hit particles", "x": 0.0, "y": 0.0, "width": frame.width,
                "height": frame.height, "fillEnabled": false, "strokeWidth": 0.0,
                "blendMode": "add", "role": "decor", "allowOverlap": true }),
        );
        let layer = ctx.add_at("hit-particles", layer, Place::above(shot), None);
        ctx.animate(layer, "show", show(at));
        let [x, y] = spot.in_frame;
        let mut settings = object(json!({
            "count": 0.0, "size": size, "speed": speed, "spread": 360.0, "direction": 0.0,
            "lifetime": round(window / 2.0), "emitter": "point", "originX": x, "originY": y,
            "prewarm": false, "seed": ctx.rng.pick(&[3, 7, 11, 19]), "loop": 0,
        }));
        // Embers and bokeh fill the whole box: they have no point to leave from.
        if let Ok(known) = effect_definition(look) {
            settings.retain(|name, _| known.param(name).is_some());
        }
        if let Some((tint, _)) = shot_tint_of(ctx, shot, 0.6, 0.75) {
            settings.put("color", tint);
            settings.put("color2", "#FFFFFF");
        }
        let burst = colored(
            &format!("Hit {look}"),
            look,
            (at, window),
            BURST,
            json!({ "count": count }),
            Value::Object(settings),
        );
        ctx.animate(layer, "burst", burst);
        let fade = motion(
            "Burst fades",
            span(at + window * 0.6, window * 0.4),
            SETTLE,
            json!({ "opacity": 1.0 }),
            json!({ "opacity": 0.0 }),
        );
        ctx.animate(layer, "fade", fade);
        ctx.animate(layer, "hide", hide(at + window));
        let said = format!("{look} {count} from the {} at [{x}, {y}]", spot.on);
        Made::new(at, at + window, &[]).saying(said)
    }
}

/// How big a look's particles are by default, in pixels of a 1080p frame.
fn particle_size(look: &str) -> f64 {
    match look {
        "sparks" => 3.0,
        "dust" => 5.0,
        "embers" => 8.0,
        "snow" => 9.0,
        _ => 90.0,
    }
}

// ---- where the recolor splits its tones ------------------------------------------------------

fn to_linear(value: f64) -> f64 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(value: f64) -> f64 {
    if value <= 0.0031308 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// The two brightnesses where the recolor changes from shadow to midtone to highlight.
#[derive(Clone, Copy)]
struct Split {
    low: f64,
    high: f64,
    softness: f64,
    contrast: f64,
}

impl Split {
    /// For a shot whose brightness was not measured.
    const GUESSED: Self = Self {
        low: 0.18,
        high: 0.48,
        softness: 0.5,
        contrast: 1.1,
    };

    /// The splits nearest the shot's darkest and lightest thirds (`tones`: {at, gaps}, each split
    /// in the middle of an empty range this wide), seen through an exposure lift of `stops`. The
    /// blend fits inside the narrower empty range, so no flat area is drawn in two tones; footage
    /// has no empty range and blends all the way between the splits.
    fn measured(tones: &Value, stops: f64) -> Option<Self> {
        let two = |key: &str| -> Option<[f64; 2]> {
            let list = tones.get(key)?.as_array()?;
            Some([list.first()?.as_f64()?, list.get(1)?.as_f64()?])
        };
        let at = two("at")?;
        let gaps = match tones.get("gaps") {
            Some(_) => two("gaps")?,
            None => [0.0, 0.0],
        };
        let gain = stops.exp2();
        let lift = |value: f64| {
            to_srgb((gain * to_linear(value.clamp(0.0, 1.0))).min(1.0)).clamp(0.0, 1.0)
        };
        let lifted = |index: usize| {
            let half = gaps[index] / 2.0;
            let gap = lift(at[index] + half) - lift(at[index] - half);
            (lift(at[index]), gap)
        };
        let (mut low, mut high) = (lifted(0), lifted(1));
        if high.0 < low.0 {
            std::mem::swap(&mut low, &mut high);
        }
        let apart = high.0 - low.0;
        let softness = if gaps[0].max(gaps[1]) <= 0.009 {
            apart
        } else {
            low.1.min(high.1).min(apart / 2.0).max(LEAST_SOFTNESS)
        };
        Some(Self {
            low: round(low.0),
            high: round(high.0),
            softness: round(softness),
            contrast: 1.0,
        })
    }
}
