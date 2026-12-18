//! energy-aura: colored energy (flame, smoke or electric) that starts at the subject's outline,
//! rises and breaks up, sits behind the subject with a little spill on it, and steps on twos like
//! drawn effects. The energy is copies of the subject's cut-out in one group, each drawing only a
//! rim-light ring broken up by a noise warp; the copies after the first rise and fade in staggered
//! cycles. Embers or sparks ride an add-blended carrier in front.
use super::backdrop::{hex_to_hsl, hsl, hsl_to_hex, shot_hue};
use super::fields::Input;
use super::kit::{Curve, LINEAR, effect, hide, mix, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Part, Place};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, object, round, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

/// The color when the shot has no measurable hue, picked by eye from the reference stills.
const FALLBACK: &str = "#3CF06A";

pub const ENERGY_AURA: Behavior = Behavior::new(energy_aura);

/// How rising energy moves: out fast, then slowing as it thins.
const RISE: Curve = Curve::Bezier([0.3, 0.2, 0.7, 0.9]);

/// What one energy style draws, in pixels at 1080 tall.
struct Style {
    cycle: f64,
    copies: usize,
    fps: f64,
    width: f64,
    spread: f64,
    haze: f64,
    lobe: f64,
    core: f64,
    warp: f64,
    warp_scale: f64,
    warp_speed: f64,
    rise: f64,
    grow: f64,
    particles: Option<&'static str>,
}

const FLAME: Style = Style {
    cycle: 0.5,
    copies: 3,
    fps: 12.0,
    width: 36.0,
    spread: 60.0,
    haze: 0.5,
    lobe: 90.0,
    core: 0.25,
    warp: 40.0,
    warp_scale: 3.0,
    warp_speed: 2.0,
    rise: 1.0,
    grow: 1.12,
    particles: Some("embers"),
};

const SMOKE: Style = Style {
    cycle: 1.1,
    copies: 3,
    fps: 8.0,
    width: 26.0,
    spread: 70.0,
    haze: 1.1,
    lobe: 220.0,
    core: 0.0,
    warp: 52.0,
    warp_scale: 1.5,
    warp_speed: 0.6,
    rise: 1.0,
    grow: 1.25,
    particles: None,
};

const ELECTRIC: Style = Style {
    cycle: 0.35,
    copies: 2,
    fps: 12.0,
    width: 4.0,
    spread: 18.0,
    haze: 0.5,
    lobe: 60.0,
    core: 0.6,
    warp: 6.0,
    warp_scale: 4.0,
    warp_speed: 3.0,
    rise: 0.35,
    grow: 1.04,
    particles: Some("sparks"),
};

/// What every part of the move shares: when it runs, its color and its look.
struct Aura<'a> {
    start: f64,
    end: f64,
    color: String,
    style_name: &'a str,
    look: &'static Style,
    strength: f64,
    fps: f64,
    seed: f64,
    /// Pixels at 1080 tall, scaled to the frame.
    scale: f64,
}

impl Aura<'_> {
    fn px(&self, value: f64) -> f64 {
        round_to(value * self.scale, 1)
    }

    fn span(&self) -> super::kit::Span {
        span(self.start, self.end - self.start)
    }
}

fn energy_aura(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let cut_of = layer.string("cutoutOf");
    let footage = if cut_of.is_empty() {
        layer
    } else {
        ctx.layer(cut_of, "layer")?
    };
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
    let style_name = input.text("style").unwrap_or("flame");
    let look = match style_name {
        "smoke" => &SMOKE,
        "electric" => &ELECTRIC,
        _ => &FLAME,
    };
    let color = energy_color(ctx, input, footage, style_name);
    let fps = input.amount("frameRate").unwrap_or(look.fps);
    let seed = match input.amount("seed") {
        Some(seed) => seed,
        None => (ctx.rng.roll() * 1000.0).floor(),
    };
    let aura = Aura {
        start: ctx.start,
        end: ctx.end,
        color,
        style_name,
        look,
        strength: input.amount("strength").unwrap_or(1.0),
        fps,
        seed,
        scale: ctx.frame.scale(),
    };
    let mut parts = Vec::new();
    match subject {
        Some(subject) => parts.push(around_subject(ctx, input, subject, footage, &aura)?),
        None => ctx.note(format!(
            "no subject cut-out of {footage_id}: only the {} rise over the shot",
            look.particles.unwrap_or("embers")
        )),
    }
    // Particles in front: embers or sparks in the energy's color, more of them with strength.
    let kind = look.particles.or(if subject.is_none() {
        Some("embers")
    } else {
        None
    });
    if let Some(kind) = kind {
        parts.push(particles(ctx, &aura, kind, subject.unwrap_or(footage)));
    }
    for part in parts {
        ctx.animate(part, "on", show(aura.start));
        ctx.animate(part, "off", hide(aura.end));
    }
    Ok(Finish::at(ctx.end))
}

/// The energy's color: the one given, else the shot's hue bright, else green. Smoke is grayed
/// toward its own lightness.
fn energy_color(ctx: &mut Ctx, input: &Object, footage: &Object, style: &str) -> String {
    let id = footage.string("id");
    let mut color = match input.text("color").filter(|color| *color != "auto") {
        Some(color) => color.to_string(),
        None => match shot_hue(ctx, footage) {
            Some(found) => {
                let color = hsl_to_hex(hsl(found.hue, 0.9, 0.55));
                ctx.note(format!(
                    "color {color}: {id}'s hue from {} ({}°)",
                    found.from,
                    whole(found.hue)
                ));
                color
            }
            None => {
                ctx.note(format!(
                    "color {FALLBACK}: no hue measured on {id}, the default green"
                ));
                FALLBACK.to_string()
            }
        },
    };
    if style == "smoke" {
        let gray = hsl_to_hex(hsl(0.0, 0.0, hex_to_hsl(&color).l));
        color = mix(&color, &gray, 0.45);
    }
    color
}

/// The energy group behind the subject and the spill on it. Returns the group, which the caller
/// shows and hides with the move.
fn around_subject(
    ctx: &mut Ctx,
    input: &Object,
    subject: &Object,
    footage: &Object,
    aura: &Aura,
) -> Result<Part, BlocksError> {
    let subject_id = subject.string("id");
    let frame = ctx.frame;
    let group = ctx.add_at(
        "energy",
        create_layer(
            LayerType::Group,
            json!({ "x": 0.0, "y": 0.0, "width": frame.width, "height": frame.height,
                "blendMode": "add", "frameRate": aura.fps, "role": "decor", "allowOverlap": true }),
        ),
        Place::Below(subject_id.to_string()),
        None,
    );
    let here = ctx.state_at(subject_id, aura.start)?;
    let base = json!({
        "x": round_to(here.x, 2), "y": round_to(here.y, 2),
        "scaleX": round_to(here.scale_x, 4), "scaleY": round_to(here.scale_y, 4),
    });
    // The default climb is a share of the frame's shorter side, so the flame is the same size
    // beside its subject in a tall frame as in a wide one.
    let climb = if ctx.reduced {
        0.0
    } else {
        match input.amount("height") {
            Some(height) => height * frame.height,
            None => 0.22 * frame.width.min(frame.height),
        }
    } * aura.look.rise;
    let copies = if ctx.reduced || climb == 0.0 {
        1
    } else {
        1 + aura.look.copies
    };
    let Some(kind) = LayerType::from_str_name(subject.string("type")) else {
        return ctx.refuse(format!("subject: {subject_id} has no layer type to copy."));
    };
    let mut picture = subject.clone();
    for key in [
        "id",
        "name",
        "animations",
        "move",
        "parentId",
        "cutoutFor",
        "isMask",
    ] {
        picture.remove(key);
    }
    picture.extend(object(base.clone()));
    // Silent: the clip under it already plays the sound.
    if kind == LayerType::Video {
        picture.put("volume", 0.0);
    }
    picture.extend(object(json!({
        "cutoutFor": ctx.name(), "cutoutOutput": "energy", "role": "decor",
        "allowOverlap": true, "perpetual": true, "opacity": 1.0,
    })));
    let mut below = ctx.id_of(group);
    for index in 0..copies {
        let tongue = ctx.add_at(
            &format!("tongue-{}", index + 1),
            create_layer(kind, Value::Object(picture.clone())),
            Place::Above(below),
            Some(group),
        );
        below = ctx.id_of(tongue);
        let rising = index > 0;
        glow(ctx, aura, tongue, index, rising);
        if rising {
            climbs(ctx, aura, tongue, index, climb, &base);
        }
    }
    // Spill: the energy's light on the subject's own edge, inside.
    let spill = effect(
        "Energy spill",
        "rim-light",
        aura.span(),
        LINEAR,
        Value::Null,
        json!({ "color": aura.color, "edge": "inside", "width": aura.px(10.0), "spread": aura.px(16.0),
            "haze": 0.0, "core": 0.0, "intensity": round((0.55 * aura.strength).min(4.0)) }),
    );
    ctx.animate_layer(subject, "subject", "spill", spill);
    if subject.string("cutoutFor") == ctx.name() {
        // kino's own cut-out shows only during the aura, with the clip's one-hue grade put back.
        ctx.animate_layer(subject, "subject", "on", show(aura.start));
        ctx.animate_layer(subject, "subject", "off", hide(aura.end));
        keep_grades(ctx, aura, footage, subject);
    }
    Ok(group)
}

/// One tongue's ring of light and the warp that breaks it up.
fn glow(ctx: &mut Ctx, aura: &Aura, tongue: Part, index: usize, rising: bool) {
    let look = aura.look;
    let electric = aura.style_name == "electric";
    let step = index as f64;
    // Intensity 0.55 rising and 0.9 on the outline: more adds up to one blown-out wall.
    let intensity = (if rising { 0.55 } else { 0.9 }) * aura.strength;
    let ring = effect(
        "Energy ring",
        "rim-light",
        aura.span(),
        LINEAR,
        Value::Null,
        json!({
            "color": aura.color, "lightOnly": true, "edge": "outside", "style": "lobes",
            "openEdges": "box", "width": aura.px(look.width * if rising { 1.3 } else { 1.0 }),
            "spread": aura.px(look.spread), "haze": look.haze, "hazeSpread": aura.px(140.0),
            "lobeSize": aura.px(look.lobe), "crawl": aura.px(-60.0),
            "lobeRate": if electric { aura.fps } else { 0.0 },
            "flicker": if electric { 1.2 } else { 0.0 },
            "seed": aura.seed + step * 17.0, "core": look.core,
            "intensity": round(intensity.min(4.0)),
        }),
    );
    ctx.animate(tongue, "ring", ring);
    let warp = effect(
        "Energy break-up",
        "noise-warp",
        aura.span(),
        LINEAR,
        Value::Null,
        json!({
            "amount": aura.px(look.warp * if rising { 1.4 } else { 1.0 }).min(128.0),
            "noiseScale": look.warp_scale, "speed": look.warp_speed, "contain": false,
            "seed": aura.seed + step * 31.0,
        }),
    );
    ctx.animate(tongue, "break", warp);
}

/// A rising copy climbs `climb` px and fades in one cycle, then starts again at the outline; the
/// copies start a cycle apart divided by their number, so a tongue leaves every few frames.
fn climbs(ctx: &mut Ctx, aura: &Aura, tongue: Part, index: usize, climb: f64, base: &Value) {
    let look = aura.look;
    let (base_y, base_scale) = (
        base["y"].as_f64().unwrap_or(0.0),
        base["scaleY"].as_f64().unwrap_or(1.0),
    );
    let state = |share: f64| {
        json!({
            "y": round_to(base_y - climb * share, 2),
            "scaleY": round_to(base_scale * (1.0 + (look.grow - 1.0) * share), 4),
            "opacity": round((1.0 - share).max(0.0).powf(1.5)),
        })
    };
    let offset = ((index - 1) as f64 / look.copies as f64) * look.cycle;
    let mut begin = aura.start - offset;
    let mut cycle = 0;
    while begin < aura.end - 1e-6 {
        let from = aura.start.max(begin);
        let share = (from - begin) / look.cycle;
        let until = aura.end.min(begin + look.cycle);
        let last = (until - begin) / look.cycle;
        let rise = motion(
            "Energy rise",
            span(from, until - from),
            RISE,
            state(share),
            state(last),
        );
        ctx.animate(tongue, &format!("rise-{}", cycle + 1), rise);
        begin += look.cycle;
        cycle += 1;
    }
}

/// The clip's own one-hue grades on the subject, so it keeps the shot's look while it shows.
fn keep_grades(ctx: &mut Ctx, aura: &Aura, footage: &Object, subject: &Object) {
    let animations = footage.get("animations").and_then(Value::as_array);
    let grades = animations
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|grade| {
            grade.string("kind") == "effect"
                && grade.get("enabled") != Some(&Value::Bool(false))
                && matches!(grade.string("effect"), "tritone" | "duotone" | "glow")
        });
    for (number, grade) in grades.enumerate() {
        let mut copy = grade.clone();
        copy.remove("id");
        copy.put("start", aura.start);
        copy.put("duration", round_to(aura.end - aura.start, 4));
        ctx.animate_layer(subject, "subject", &format!("grade-{}", number + 1), copy);
    }
}

/// The carrier of embers or sparks, in front of the subject (or the shot without one).
fn particles(ctx: &mut Ctx, aura: &Aura, kind: &str, above: &Object) -> Part {
    let frame = ctx.frame;
    let carrier = ctx.add_at(
        "particles",
        create_layer(
            LayerType::Rectangle,
            json!({ "x": 0.0, "y": 0.0, "width": frame.width, "height": frame.height, "radius": 0.0,
                "fillEnabled": false, "strokeWidth": 0.0, "blendMode": "add", "role": "decor",
                "allowOverlap": true, "frameRate": aura.fps }),
        ),
        Place::above(above),
        None,
    );
    let (color, strength) = (&aura.color, aura.strength);
    // Embers: short streaks drifting up and sideways. Sparks: a burst from the bottom, fewer.
    let (name, to) = if kind == "embers" {
        (
            "Embers",
            json!({ "count": whole(70.0 * strength).max(1.0), "size": aura.px(5.0),
                "speed": aura.px(260.0), "wind": aura.px(40.0), "turbulence": 40.0, "lifetime": 2.5,
                "trail": 0.06, "color": mix(color, "#FFFFFF", 0.5), "color2": color,
                "opacity": (0.8 * strength).min(1.0), "seed": aura.seed % 1000.0 }),
        )
    } else {
        (
            "Sparks",
            json!({ "count": whole(60.0 * strength).max(1.0), "size": aura.px(2.5),
                "color": mix(color, "#FFFFFF", 0.6), "color2": color,
                "opacity": (0.9 * strength).min(1.0), "emitter": "bottom", "gravity": 200.0,
                "seed": aura.seed % 1000.0 }),
        )
    };
    ctx.animate(
        carrier,
        kind,
        effect(name, kind, aura.span(), LINEAR, Value::Null, to),
    );
    carrier
}
