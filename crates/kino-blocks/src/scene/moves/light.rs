//! Made light on a shot: overexpose (the shot's own exposure burns out to a soft near-white wash and
//! settles back, or hands off to the next shot on its peak) and light-shape (a lit plate, a light
//! streak or a halo ring, added onto the picture).
//!
//! overexpose: 2 stops in linear light at the peak, rolled off with shoulder 1, a bloom of 0.3 that
//! only lightens what is darker than it, and saturation lifted to 1.4 so the wash does not read
//! milky; all tuned on studied washes, where 3 stops whited out a face. The peak sits at 0.3 of the
//! span alone (a short rise and a longer settle), 0.5 with into (the studied hand-off peaks in the
//! middle). Reduced motion: half the stops and bloom.
//!
//! light-shape: a few soft shapes in one group added onto the picture, so its falloff stays soft. A
//! streak is 0.03 of the frame high with a bloom 0.45 of the height at its middle, a plate 0.5 x
//! 0.08 with an edge line 0.005 of the height, a ring 0.3 of the height across with a line 0.006
//! of it: measured on reference frames, or guesses near them. Reduced motion: no growth or
//! widening, the light only fades in and out.
use super::fields::Input;
use super::kit::{
    ACCELERATE, ARRIVE, FADE, SETTLE, effect, hide, is_hex, mix, motion, show, span, with,
};
use super::runner::{Behavior, Ctx, Finish, Part, refuse};
use super::transitions::start_clips;
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, round, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

const FRAME: f64 = 1.0 / 30.0;
const PEAK_STOPS: f64 = 2.0;
const SHOULDER: f64 = 1.0;
const BLOOM: f64 = 0.3;
const SATURATION: f64 = 1.4;

/// Where the peak sits in the span: the field, else 0.5 with into and 0.3 alone.
fn peak_share(input: &Object) -> f64 {
    let usual = if input.has("into") { 0.5 } else { 0.3 };
    input.amount("peak").unwrap_or(usual)
}

pub const OVEREXPOSE: Behavior = Behavior::new(overexpose).lands(|input, _| peak_share(input));

/// The exposure and bloom of one burn: up to the peak and down after it.
struct Burn {
    stops: f64,
    shoulder: f64,
    bloom: f64,
    saturation: f64,
    glow: Value,
    start: f64,
    top: f64,
    end: f64,
}

impl Burn {
    fn grade(&self, stops: f64, saturation: f64) -> Value {
        json!({ "stops": stops, "shoulder": self.shoulder, "saturation": saturation })
    }

    fn glowing(&self, strength: f64) -> Value {
        let mut glow = self.glow.clone();
        glow["strength"] = json!(strength);
        glow
    }

    fn up(&self, ctx: &mut Ctx, target: &Object, role: &str) {
        let rise = self.top - self.start;
        if rise < 0.001 {
            return;
        }
        let at = span(self.start, rise);
        let from = self.grade(0.0, 1.0);
        let to = self.grade(self.stops, self.saturation);
        let up = effect("Overexpose up", "color-grade", at, ACCELERATE, from, to);
        ctx.animate_layer(target, role, "up", with(up, "keepStill", "off"));
        if self.bloom > 0.0 {
            let to = self.glowing(round(self.bloom));
            let from = json!({ "strength": 0.0 });
            let bloom = effect("Overexpose bloom", "glow", at, ACCELERATE, from, to);
            ctx.animate_layer(target, role, "bloom-up", with(bloom, "keepStill", "off"));
        }
    }

    fn down(&self, ctx: &mut Ctx, target: &Object, role: &str) {
        let fall = self.end - self.top;
        if fall < 0.001 {
            return;
        }
        let at = span(self.top, fall);
        let from = self.grade(self.stops, self.saturation);
        let to = self.grade(0.0, 1.0);
        let down = effect("Overexpose settles", "color-grade", at, SETTLE, from, to);
        ctx.animate_layer(target, role, "down", with(down, "keepStill", "off"));
        if self.bloom > 0.0 {
            let from = json!({ "strength": round(self.bloom) });
            let to = self.glowing(0.0);
            let fade = effect("Overexpose bloom fades", "glow", at, SETTLE, from, to);
            ctx.animate_layer(target, role, "bloom-down", with(fade, "keepStill", "off"));
        }
    }
}

fn overexpose(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let into = match input.text("into") {
        Some(id) => Some(ctx.layer(id, "into")?),
        None => None,
    };
    if into.is_some_and(|into| into.string("id") == layer.string("id")) {
        return refuse(
            "overexpose: into is the shot after layer; give another layer, or leave into out."
                .into(),
        );
    }
    if input.text("color").is_some_and(|color| !is_hex(color)) {
        return ctx.refuse("color is a hex color such as \"#FFF4E0\".");
    }
    let strength = if ctx.reduced { 0.5 } else { 1.0 };
    let amount = input.amount("amount").unwrap_or(1.0);
    let saturation = input.amount("saturation").unwrap_or(SATURATION);
    // mode spill: the bloom only lightens what is darker than it, so a brow or an eye line inside
    // the washed face keeps its tone.
    let mut glow = json!({ "radius": whole(ctx.frame.height * 0.02).max(4.0), "passes": 2,
        "threshold": 0.75, "softness": 0.4, "mode": "spill" });
    if let Some(color) = input.text("color") {
        glow["color"] = json!(color);
        glow["colorMix"] = json!(0.6);
    }
    let burn = Burn {
        stops: round_to(PEAK_STOPS * amount * strength, 2),
        shoulder: input.amount("shoulder").unwrap_or(SHOULDER),
        bloom: input.amount("bloom").unwrap_or(BLOOM) * amount * strength,
        saturation: round(1.0 + (saturation - 1.0) * amount * strength),
        glow,
        start: ctx.start,
        top: round(ctx.start + ctx.duration * peak_share(input)),
        end: ctx.end,
    };
    burn.up(ctx, layer, "layer");
    match into {
        Some(into) => {
            // The cut on the peak: the first shot goes, the next appears (a clip starts then).
            ctx.animate_layer(layer, "layer", "hide", hide(burn.top + FRAME / 2.0));
            start_clips(ctx, into.string("id"), burn.top);
            ctx.animate_layer(into, "into", "show", show(burn.top));
            burn.down(ctx, into, "into");
        }
        None => burn.down(ctx, layer, "layer"),
    }
    let handed = into.map(|into| format!(" into {}", into.string("id")));
    ctx.note(format!(
        "overexpose {}{}: {} stops at {} s, shoulder {}",
        layer.string("id"),
        handed.unwrap_or_default(),
        burn.stops,
        burn.top,
        burn.shoulder
    ));
    Ok(Finish::at(round(ctx.end)))
}

pub const LIGHT_SHAPE: Behavior = Behavior::new(light_shape);

/// A shape's size as shares of the frame (a ring's width is its height) and what it usually does.
struct Shape {
    width: Option<f64>,
    height: f64,
    motion: &'static str,
}

fn shape_named(name: &str) -> Shape {
    match name {
        "plate" => Shape {
            width: Some(0.5),
            height: 0.08,
            motion: "hold",
        },
        "ring" => Shape {
            width: None,
            height: 0.3,
            motion: "pulse",
        },
        _ => Shape {
            width: Some(1.2),
            height: 0.03,
            motion: "sweep",
        },
    }
}

/// The parts of one light, all centered on the same point and turned the same way.
struct Light {
    group: Part,
    parts: Vec<Part>,
    center: (f64, f64),
    angle: f64,
    intensity: f64,
    softness: f64,
}

impl Light {
    fn part(&mut self, ctx: &mut Ctx, name: &str, kind: LayerType, size: (f64, f64), look: Value) {
        let (cx, cy) = self.center;
        let (width, height) = size;
        let mut made = create_layer(
            kind,
            json!({ "x": round_to(cx - width / 2.0, 1), "y": round_to(cy - height / 2.0, 1),
                "width": round_to(width.max(1.0), 1), "height": round_to(height.max(1.0), 1),
                "rotation": self.angle, "strokeWidth": 0.0, "role": "decor", "allowOverlap": true }),
        );
        if let Value::Object(look) = look {
            made.extend(look);
        }
        let part = ctx.add_in(self.group, name, made);
        self.parts.push(part);
    }

    /// An opacity scaled by the intensity, at most 1.
    fn alpha(&self, value: f64) -> f64 {
        round((value * self.intensity).min(1.0))
    }

    /// A blur scaled by the softness.
    fn blur(&self, value: f64) -> f64 {
        round_to((value * self.softness).max(0.0), 1)
    }
}

fn light_shape(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    // "halo" is the word agents searched with, so it draws the ring.
    let shape = match input.text("shape") {
        Some("halo") => "ring",
        Some(shape) => shape,
        None => "streak",
    };
    let own = shape_named(shape);
    if input.text("color").is_some_and(|color| !is_hex(color)) {
        return ctx.refuse("color is a hex color such as \"#FFE2B0\".");
    }
    let color = input.text("color").unwrap_or("#FFFFFF");
    let (w, h) = (ctx.frame.width, ctx.frame.height);
    let tall = input.amount("height").unwrap_or(own.height) * h;
    let long = match (input.amount("width"), own.width) {
        (Some(width), _) | (None, Some(width)) => width * w,
        (None, None) => tall,
    };
    let center = (
        input.amount("x").unwrap_or(0.5) * w,
        input.amount("y").unwrap_or(0.5) * h,
    );
    let kind = if ctx.reduced {
        "hold"
    } else {
        input.text("motion").unwrap_or(own.motion)
    };
    let group = ctx.add(
        "light",
        create_layer(
            LayerType::Group,
            json!({ "x": 0.0, "y": 0.0, "width": w, "height": h,
                "blendMode": input.text("blend").unwrap_or("add"), "opacity": 0.0,
                "role": "decor", "allowOverlap": true }),
        ),
    );
    let mut light = Light {
        group,
        parts: Vec::new(),
        center,
        angle: input.amount("angle").unwrap_or(0.0),
        intensity: input.amount("intensity").unwrap_or(1.0),
        softness: input.amount("softness").unwrap_or(0.6),
    };
    let toward_white = |amount: f64| mix(color, "#FFFFFF", amount);
    match shape {
        "streak" => {
            // Halo, core, then the bloom at the middle: concentric tapered ellipses, the core 0.9
            // of the thickness and blurred by about half its size, so the cross-section is one
            // smooth hump.
            let look = json!({ "fill": color, "opacity": light.alpha(0.12), "blur": light.blur(tall * 1.2) });
            light.part(ctx, "halo", LayerType::Ellipse, (long, tall * 2.2), look);
            let look = json!({ "fill": toward_white(0.7), "opacity": light.alpha(0.45), "blur": light.blur(tall * 0.55) });
            let core = (long * 0.92, (tall * 0.9).max(1.5));
            light.part(ctx, "core", LayerType::Ellipse, core, look);
            let across = h * 0.45;
            let look = json!({ "fill": toward_white(0.3), "opacity": light.alpha(0.5), "blur": light.blur(h * 0.12) });
            let bloom = (across, across * (tall * 12.0 / h).clamp(0.35, 1.0));
            light.part(ctx, "bloom", LayerType::Ellipse, bloom, look);
        }
        "plate" => {
            let line = (h * 0.005).max(1.5);
            let look = json!({ "fill": color, "opacity": light.alpha(0.3), "blur": light.blur(tall * 0.8) });
            light.part(
                ctx,
                "glow",
                LayerType::Rectangle,
                (long * 1.04, tall * 2.0),
                look,
            );
            let look = json!({ "fill": color, "opacity": light.alpha(0.22) });
            light.part(ctx, "fill", LayerType::Rectangle, (long, tall), look);
            // The inner glow fades out along the plate (blur from its length too), so it reads as
            // light from the middle rather than a separate oval.
            let soft = light.blur((tall * 0.6).max(long * 0.1));
            let look =
                json!({ "fill": toward_white(0.15), "opacity": light.alpha(0.7), "blur": soft });
            light.part(
                ctx,
                "inner",
                LayerType::Ellipse,
                (long * 0.8, tall * 0.7),
                look,
            );
            let look = json!({ "fillEnabled": false, "stroke": color, "strokeWidth": round_to(line * 3.0, 1),
                "opacity": light.alpha(0.45), "blur": light.blur(line * 2.5) });
            light.part(ctx, "edge-glow", LayerType::Rectangle, (long, tall), look);
            let look = json!({ "fillEnabled": false, "stroke": toward_white(0.3), "strokeWidth": round_to(line, 1),
                "opacity": light.alpha(1.0) });
            light.part(ctx, "edge", LayerType::Rectangle, (long, tall), look);
        }
        _ => {
            let line = (h * 0.006).max(1.5);
            // The haze is a wide soft band just outside the ring, not a filled disc, so the inside
            // keeps the picture.
            let look = json!({ "fillEnabled": false, "stroke": color,
                "strokeWidth": round_to(line.max(tall * 0.14), 1), "opacity": light.alpha(0.16),
                "blur": light.blur(line.max(tall * 0.1)) });
            light.part(
                ctx,
                "haze",
                LayerType::Ellipse,
                (long * 1.12, tall * 1.12),
                look,
            );
            let look = json!({ "fillEnabled": false, "stroke": color,
                "strokeWidth": round_to((line * 1.2).max(tall * 0.06), 1), "opacity": light.alpha(0.4),
                "blur": light.blur(line.max(tall * 0.06)) });
            light.part(ctx, "glow", LayerType::Ellipse, (long, tall), look);
            let look = json!({ "fillEnabled": false, "stroke": toward_white(0.6),
                "strokeWidth": round_to(line, 1), "opacity": light.alpha(1.0),
                "blur": round_to(line * 0.3, 1) });
            light.part(ctx, "ring", LayerType::Ellipse, (long, tall), look);
        }
    }
    let (start, end, length) = (ctx.start, ctx.end, ctx.duration);
    // Sweep and pulse rise in the first quarter and fall over the rest; hold fades in and out over
    // a fifth each (at most 0.2 s).
    let (fade_in, fade_out) = if kind == "hold" {
        let fade = (length * 0.2).min(0.2);
        (fade, fade)
    } else {
        (length * 0.25, length * 0.75)
    };
    ctx.animate(group, "on", show(start));
    let lit = json!({ "opacity": 1.0 });
    let dark = json!({ "opacity": 0.0 });
    let rise = motion(
        "Light in",
        span(start, fade_in),
        ARRIVE,
        dark.clone(),
        lit.clone(),
    );
    ctx.animate(group, "in", rise);
    let fall = motion("Light out", span(end - fade_out, fade_out), FADE, lit, dark);
    ctx.animate(group, "out", fall);
    ctx.animate(group, "off", hide(end));
    if kind == "sweep" || kind == "pulse" {
        let (name, seconds, from, to) = if kind == "sweep" {
            (
                "Light sweep",
                length * 0.45,
                json!({ "scaleX": 0.15 }),
                json!({ "scaleX": 1.0 }),
            )
        } else {
            let (low, high) = (0.85, 1.12);
            let pulse = |scale: f64| json!({ "scaleX": scale, "scaleY": scale });
            ("Light pulse", length, pulse(low), pulse(high))
        };
        for part in light.parts.clone() {
            let grow = motion(name, span(start, seconds), SETTLE, from.clone(), to.clone());
            ctx.animate(part, "grow", grow);
        }
    }
    ctx.note(format!(
        "light-shape {shape} at {}, {}: {} x {} px, {kind}",
        round(center.0),
        round(center.1),
        round(long),
        round(tall)
    ));
    Ok(Finish::at(round(end)))
}
