//! Color only as meaning: one accent color, on one word or shape, for a moment, with light around
//! it.
//!
//! Both moves draw on a copy of your layer laid exactly over it (the "overlay"), so your layer
//! keeps its own color, gradient and styled words, and taking the move away leaves it as it was.
//! The overlay follows your layer's moves of place, size and turn (light-sweep's also its fades;
//! accent-hit refuses a layer that fades during it), keeps the sizes and fonts of its styled words
//! so the letters line up, is hidden outside the move and glows only where it has color (glow
//! threshold 0 lights every opaque pixel, and the rest of the overlay is transparent).
//!
//! - accent-hit: the overlay flashes in the color (2 frames) while its glow blooms, holds, and
//!   decays back to your layer's own color in `decay` seconds (4 to 8 frames by default).
//! - light-sweep: the overlay's fill is a gradient that is transparent except one band of the
//!   color; the band travels across the layer once and the glow is its soft halo.
//!
//! Reduced motion: no glow and no sweep, the layer just turns the color and back.
//!
//! Pictures, clips and groups (and a sweep at a slant on text or a shape): the overlay is a mask
//! group holding a white copy of your layer (its own alpha) under a rectangle of the color or the
//! band, so the color lands only where your layer draws; the glow is on the group, so its halo
//! spreads past the edges as it does on text.
use super::fields::Input;
use super::kit::{ARRIVE, Curve, FADE, LINEAR, effect, hide, is_hex, motion, show, span, with};
use super::runner::{Behavior, Ctx, Finish, Part, Place, Timing, refuse};
use super::text::{lay_out, resized, typed_layer};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, round, round_to, whole};
use kino_anim::easing_at_or_linear;
use kino_schema::{EasingSpec, LayerType};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const COLORED: [&str; 5] = ["text", "rectangle", "ellipse", "star", "path"];
/// Drawn through a white copy of the layer: the color takes the layer's own alpha.
const CLIPPED: [&str; 3] = ["image", "video", "group"];
/// The overlay copies the moves of these: your layer's place, size and turn.
const FOLLOW: [&str; 9] = [
    "x", "y", "scaleX", "scaleY", "rotation", "skewX", "skewY", "width", "height",
];
/// Two frames at 30 fps: the color is on before the eye sees it change.
const FLASH: f64 = 0.067;
const REDUCED_FLASH: f64 = 0.15;

fn color_of(ctx: &Ctx, input: &Object) -> Result<String, BlocksError> {
    let color = match input.text("color") {
        Some(color) => color.to_string(),
        None => ctx.style.paint("accent").to_string(),
    };
    if !is_hex(&color) {
        return ctx.refuse("color is a hex color such as \"#FF4F9A\" (default the brand accent).");
    }
    Ok(color.to_uppercase())
}

/// Where `word` (whole words, case ignored) first is in `text`, in UTF-16 units: (start, end).
pub fn word_range(text: &str, word: &str) -> Option<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let wanted: Vec<char> = word.chars().collect();
    let letter = |found: char| found.is_alphabetic() || found.is_numeric();
    let same = |left: char, right: char| left.to_lowercase().eq(right.to_lowercase());
    let units = |part: &[char]| part.iter().map(|found| found.len_utf16()).sum::<usize>();
    (0..=chars.len().saturating_sub(wanted.len())).find_map(|at| {
        let ends = at + wanted.len();
        let fits = ends <= chars.len()
            && (at == 0 || !letter(chars[at - 1]))
            && chars[at..ends]
                .iter()
                .zip(&wanted)
                .all(|(left, right)| same(*left, *right))
            && (ends == chars.len() || !letter(chars[ends]));
        fits.then(|| {
            let start = units(&chars[..at]);
            (start, start + units(&wanted))
        })
    })
}

/// The values of `values` whose keys are in `keep`.
fn pick(values: Option<&Value>, keep: &HashSet<&str>) -> Map<String, Value> {
    let entries = values.and_then(Value::as_object).into_iter().flatten();
    entries
        .filter(|(key, _)| keep.contains(key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// The layer's own animations that move it (in order), each cut down to the `keep` keys.
fn motions_of(ctx: &Ctx, layer: &Object, keep: &HashSet<&str>) -> Vec<Object> {
    let mut found = Vec::new();
    for animation in ctx.enabled_on(layer.string("id")) {
        let unit = animation.get("unit").and_then(Value::as_str);
        if !matches!(animation.string("kind"), "in" | "out" | "custom")
            || unit.is_some_and(|unit| unit != "layer")
        {
            continue;
        }
        let from = pick(animation.get("from"), keep);
        let to = pick(animation.get("to"), keep);
        if from.is_empty() && to.is_empty() {
            continue;
        }
        let mut rest = animation.clone();
        for key in ["id", "shadowChannels", "discrete", "behavior"] {
            rest.remove(key);
        }
        // A behavior or a stepped track may name keys that were cut: they go too.
        let behavior = animation.get("behavior").filter(|value| !value.is_null());
        let wiggle = behavior.and_then(|behavior| {
            let spec = serde_json::from_value(behavior.clone()).ok()?;
            let keys = kino_anim::behavior::behavior_keys(Some(&spec));
            keys.iter()
                .all(|key| keep.contains(key.as_str()))
                .then(|| behavior.clone())
        });
        rest.insert("from".into(), Value::Object(from));
        rest.insert("to".into(), Value::Object(to));
        if let Some(Value::Array(keys)) = animation.get("keys") {
            let cut = keys.iter().map(|key| {
                let mut key = key.clone();
                key["value"] = Value::Object(pick(key.get("value"), keep));
                key
            });
            rest.insert("keys".into(), Value::Array(cut.collect()));
        }
        if let Some(behavior) = wiggle {
            rest.insert("behavior".into(), behavior);
        }
        found.push(rest);
    }
    found
}

/// Text style ranges sorted and with neighbors of the same style joined.
fn joined(
    ranges: Vec<(usize, usize, Map<String, Value>)>,
) -> Vec<(usize, usize, Map<String, Value>)> {
    let mut merged: Vec<(usize, usize, Map<String, Value>)> = Vec::new();
    for (start, end, style) in ranges {
        if start == end || style.is_empty() {
            continue;
        }
        match merged.last_mut() {
            Some(previous) if previous.1 == start && previous.2 == style => previous.1 = end,
            _ => merged.push((start, end, style)),
        }
    }
    merged
}

/// `ranges` with the fill `color` on [start, end).
fn with_fill(
    ranges: Vec<(usize, usize, Map<String, Value>)>,
    start: usize,
    end: usize,
    color: &str,
) -> Vec<(usize, usize, Map<String, Value>)> {
    let mut output = Vec::new();
    let mut cuts = vec![start, end];
    for (from, to, style) in &ranges {
        if *to <= start || *from >= end {
            output.push((*from, *to, style.clone()));
            continue;
        }
        if *from < start {
            output.push((*from, start, style.clone()));
        }
        if *to > end {
            output.push((end, *to, style.clone()));
        }
        cuts.push(start.max(*from));
        cuts.push(end.min(*to));
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut index = 0;
    for pair in cuts.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        while index < ranges.len() && ranges[index].1 <= from {
            index += 1;
        }
        let mut style = match ranges.get(index) {
            Some(range) if range.0 <= from && range.1 >= to => range.2.clone(),
            _ => Map::new(),
        };
        style.insert("fill".into(), json!(color));
        output.push((from, to, style));
    }
    output.sort_by_key(|range| range.0);
    joined(output)
}

/// The text style ranges the overlay keeps: your layer's own (size, weight, font, spacing) so its
/// letters lay out exactly as yours, without their colors, and `hit` (start, end, color) on top.
fn overlay_ranges(layer: &Object, hit: Option<(usize, usize, &str)>) -> Option<Value> {
    if layer.string("type") != "text" {
        return None;
    }
    let own = layer.get("textStyleRanges").and_then(Value::as_array);
    let mut ranges: Vec<_> = own
        .into_iter()
        .flatten()
        .map(|range| {
            let mut style = range["style"].as_object().cloned().unwrap_or_default();
            style.remove("fill");
            let at = |key: &str| range[key].as_u64().unwrap_or(0) as usize;
            (at("start"), at("end"), style)
        })
        .filter(|(_, _, style)| !style.is_empty())
        .collect();
    if let Some((start, end, color)) = hit {
        ranges.sort_by_key(|range| range.0);
        ranges = with_fill(joined(ranges), start, end, color);
    }
    let written: Vec<Value> = ranges
        .into_iter()
        .map(|(start, end, style)| json!({ "start": start, "end": end, "style": style }))
        .collect();
    (!written.is_empty()).then_some(Value::Array(written))
}

fn on_screen(ctx: &Ctx, name: &str, layer: &Object) -> Result<(), BlocksError> {
    if !ctx.shown_at(layer.string("id"), ctx.start) {
        return refuse(format!(
            "{name}: {} is not on screen at {} s; start the move while it shows.",
            layer.string("id"),
            ctx.start
        ));
    }
    Ok(())
}

fn not_colored(name: &str, layer: &Object) -> Result<Part, BlocksError> {
    refuse(format!(
        "{name} colors a text, shape, picture, clip or group layer; {} is a {}.",
        layer.string("id"),
        layer.string("type")
    ))
}

fn follow_set(fades: bool) -> HashSet<&'static str> {
    let mut keep: HashSet<&str> = FOLLOW.into_iter().collect();
    if fades {
        keep.insert("opacity");
    }
    keep
}

/// The overlay: your layer copied over it, hidden, with no shadow and no animations of its own
/// except your layer's moves of place, size and turn (and of opacity when `fades`), so the color
/// stays on your letters while they slide, rise or drift. `hit` colors one word only.
fn overlay(
    ctx: &mut Ctx,
    name: &str,
    layer: &Object,
    props: Value,
    hit: Option<(usize, usize, &str)>,
    fades: bool,
) -> Result<Part, BlocksError> {
    if !COLORED.contains(&layer.string("type")) {
        return not_colored(name, layer);
    }
    on_screen(ctx, name, layer)?;
    let mut rest = layer.clone();
    for key in [
        "id",
        "name",
        "animations",
        "parentId",
        "move",
        "textStyleRanges",
        "shadow",
    ] {
        rest.remove(key);
    }
    if let Value::Object(props) = props {
        rest.extend(props);
    }
    if let Some(ranges) = overlay_ranges(layer, hit) {
        rest.insert("textStyleRanges".into(), ranges);
    }
    rest.insert("role".into(), json!("decor"));
    rest.insert("allowOverlap".into(), json!(true));
    let kind: LayerType = serde_json::from_value(json!(layer.string("type")))
        .map_err(|_| BlocksError::Recipe(format!("{name}: unknown layer type")))?;
    let made = create_layer(kind, Value::Object(rest));
    let copy = ctx.add_at(
        "overlay",
        made,
        Place::Above(layer.string("id").into()),
        None,
    );
    for (index, animation) in motions_of(ctx, layer, &follow_set(fades))
        .into_iter()
        .enumerate()
    {
        ctx.animate(copy, &format!("follow-{}", index + 1), animation);
    }
    Ok(copy)
}

/// The overlay for a layer drawn through its own alpha: a mask group (in your layer's group, just
/// above it) holding a white copy of your layer that follows its moves of place, size and turn,
/// and `paint` (a layer of the color, in the group's coordinates) over it. The group follows your
/// layer's fades when `fades`.
fn clipped_overlay<'a>(
    ctx: &mut Ctx<'a>,
    name: &str,
    layer: &'a Object,
    paint: Value,
    fades: bool,
    opacity: Option<f64>,
) -> Result<(Part, Part), BlocksError> {
    let kind = layer.string("type");
    if !COLORED.contains(&kind) && !CLIPPED.contains(&kind) {
        return not_colored(name, layer).map(|part| (part, part));
    }
    if layer.get("isMask") == Some(&Value::Bool(true)) {
        return refuse(format!(
            "{name}: {} is a mask; give the layer it masks or its group.",
            layer.string("id")
        ));
    }
    on_screen(ctx, name, layer)?;
    let seen = ctx.seen(layer, "layer", ctx.start)?;
    let holder = layer
        .get("parentId")
        .and_then(Value::as_str)
        .and_then(|parent| {
            ctx.scene_layers()
                .iter()
                .find(|entry| entry.string("id") == parent)
        });
    let (wide, high) = match holder {
        Some(holder) => (holder.number("width"), holder.number("height")),
        None => (ctx.frame.width, ctx.frame.height),
    };
    let own = layer.get("opacity").and_then(Value::as_f64).unwrap_or(1.0);
    let shown = opacity.unwrap_or(if fades { own } else { 1.0 });
    let made = create_layer(
        LayerType::Group,
        json!({ "name": "Overlay", "x": 0.0, "y": 0.0, "width": wide, "height": high,
            "opacity": shown, "isMaskGroup": true, "role": "decor", "allowOverlap": true }),
    );
    let group = ctx.add_at(
        "overlay",
        made,
        Place::Above(layer.string("id").into()),
        None,
    );
    let mask = ctx.mask_of(&seen, "overlay-mask", Place::Top, Some(group))?;
    for (index, animation) in motions_of(ctx, layer, &follow_set(false))
        .into_iter()
        .enumerate()
    {
        ctx.animate(mask, &format!("follow-{}", index + 1), animation);
    }
    if fades {
        let keep: HashSet<&str> = ["opacity"].into_iter().collect();
        for (index, animation) in motions_of(ctx, layer, &keep).into_iter().enumerate() {
            ctx.animate(group, &format!("fade-{}", index + 1), animation);
        }
    }
    let mut look = Map::new();
    look.insert("name".into(), json!("Overlay paint"));
    if let Value::Object(paint) = paint {
        look.extend(paint);
    }
    look.insert("role".into(), json!("decor"));
    look.insert("allowOverlap".into(), json!(true));
    let made = create_layer(LayerType::Rectangle, Value::Object(look));
    let painted = ctx.add_at("overlay-paint", made, Place::Top, Some(group));
    Ok((group, painted))
}

/// Refuses a move whose own opacity steps would fight a fade of the layer during [start, end].
fn steady_opacity(ctx: &Ctx, layer: &Object, start: f64, end: f64) -> Result<(), BlocksError> {
    let keep: HashSet<&str> = ["opacity"].into_iter().collect();
    let fading = motions_of(ctx, layer, &keep).into_iter().find(|animation| {
        let begins = animation.number("start");
        begins < end && begins + animation.number("duration") > start
    });
    if let Some(fading) = fading {
        let begins = fading.number("start");
        return refuse(format!(
            "accent-hit: {} fades during the move ({} to {} s); start it after the entrance and end it before the exit.",
            layer.string("id"),
            round(begins),
            round(begins + fading.number("duration"))
        ));
    }
    Ok(())
}

/// The glow effect's largest radius in px.
const HALO_MOST: f64 = 400.0;

fn glow_to(color: &str, radius: f64, strength: f64) -> Value {
    json!({ "strength": strength, "radius": round_to(radius, 1), "threshold": 0, "softness": 0,
        "color": color, "colorMix": 1, "passes": 2 })
}

fn off_outside(animation: Object) -> Object {
    with(animation, "keepStill", "off")
}

pub const ACCENT_HIT: Behavior = Behavior::new(accent_hit).timing(|input, pacing| {
    // Reduced, each flash is gentler, so the span is timed with it.
    let flash = if pacing.reduced { REDUCED_FLASH } else { FLASH };
    let hold = input.amount("hold").unwrap_or(0.1);
    let decay = input.amount("decay").unwrap_or(0.2);
    Timing {
        length: Some((flash + hold + decay) * input.amount("repeat").unwrap_or(1.0)),
        shortest: None,
    }
});

fn accent_hit(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let color = color_of(ctx, input)?;
    let is_text = layer.string("type") == "text";
    if input.has("word") && !is_text {
        return ctx.refuse(format!(
            "word: {} is a {}, not text.",
            layer.string("id"),
            layer.string("type")
        ));
    }
    let range = match input.text("word") {
        Some(word) => match word_range(layer.string("text"), word) {
            Some(range) => Some(range),
            None => {
                return ctx.refuse(format!(
                    "word: \"{word}\" is not in \"{}\".",
                    layer.string("text")
                ));
            }
        },
        None => None,
    };
    let hold = input.amount("hold").unwrap_or(0.1);
    let decay = input.amount("decay").unwrap_or(0.2);
    let flash = if ctx.reduced { REDUCED_FLASH } else { FLASH };
    let repeat = input.amount("repeat").unwrap_or(1.0) as usize;
    let easing = ctx.ease(ARRIVE);
    let each = flash + hold + decay;
    let t = ctx.start;
    // The hit steps the copy's opacity on and off, so it cannot also follow a fade of the layer.
    steady_opacity(ctx, layer, t, t + each * repeat as f64)?;
    let full = layer.get("opacity").and_then(Value::as_f64).unwrap_or(1.0);
    // The paint covers far past the frame (a group inside a group may be offset): the mask shapes it.
    let (w, h) = (ctx.frame.width, ctx.frame.height);
    let copy = if CLIPPED.contains(&layer.string("type")) {
        let cover = json!({ "x": -w * 1.5, "y": -h * 1.5, "width": w * 4.0, "height": h * 4.0, "fill": color });
        clipped_overlay(ctx, "accent-hit", layer, cover, false, Some(0.0))?.0
    } else {
        let props = match range {
            Some(_) => json!({ "fill": "#00000000", "opacity": 0 }),
            None => json!({ "fill": color, "opacity": 0 }),
        };
        let hit = range.map(|(start, end)| (start, end, color.as_str()));
        overlay(ctx, "accent-hit", layer, props, hit, false)?
    };
    let radius = input.amount("glow").unwrap_or(30.0) * ctx.style.scale;
    for index in 0..repeat {
        let at = t + each * index as f64;
        let key = |name: &str| match index {
            0 => name.to_string(),
            _ => format!("{name}-{}", index + 1),
        };
        let on = motion(
            "Accent on",
            span(at, flash),
            easing,
            json!({ "opacity": 0 }),
            json!({ "opacity": full }),
        );
        ctx.animate(copy, &key("flash"), on);
        let off = span(at + flash + hold, decay);
        let fall = motion(
            "Accent decay",
            off,
            easing,
            json!({ "opacity": full }),
            json!({ "opacity": 0 }),
        );
        ctx.animate(copy, &key("decay"), fall);
        if !ctx.reduced && radius > 0.0 {
            // The glow blooms while the color is on and decays with it (no glow outside).
            let rise = span(at, flash + hold);
            let bloom = effect(
                "Bloom",
                "glow",
                rise,
                easing,
                json!({ "strength": 0 }),
                glow_to(&color, radius, 1.6),
            );
            ctx.animate(copy, &key("bloom"), off_outside(bloom));
            let fade = effect(
                "Bloom decay",
                "glow",
                off,
                easing,
                json!({ "strength": 1.6 }),
                glow_to(&color, radius, 0.0),
            );
            ctx.animate(copy, &key("fade"), off_outside(fade));
        }
    }
    let end = t + each * repeat as f64;
    ctx.animate(copy, "hide", hide(end));
    Ok(Finish::at(round(end)))
}

/// "2ch", "40%" or "120px" (or a number of px) as px across a layer `width` px wide set in `size`
/// px type.
pub fn band_width(value: &str, width: f64, size: f64) -> Option<f64> {
    let value = value.trim();
    let unit_at = value
        .find(|found: char| !(found.is_ascii_digit() || found == '.'))
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(unit_at);
    let mut parts = number.split('.');
    let whole_part = parts.next().unwrap_or_default();
    let fraction = parts.next();
    let digits = |part: &str| !part.is_empty() && part.chars().all(|found| found.is_ascii_digit());
    if !digits(whole_part) || fraction.is_some_and(|part| !digits(part)) || parts.next().is_some() {
        return None;
    }
    let amount: f64 = number.parse().ok()?;
    // A character is about 0.6 of the type size wide.
    match unit {
        "%" => Some(width * amount / 100.0),
        "px" | "" => Some(amount),
        "ch" => Some(amount * 0.6 * size),
        _ => None,
    }
}

/// The overlay's fill with the band's middle at `middle` (0 the layer's left edge, 1 its right)
/// and `share` wide: transparent, rising to `color` at the middle and back. A band partly past an
/// edge is cut there (its stop at the edge takes the color the band has there), not squeezed.
pub fn band(color: &str, middle: f64, share: f64, angle: f64) -> Value {
    let half = share / 2.0;
    let alpha = |x: f64| (1.0 - (x - middle).abs() / half).max(0.0);
    let at = |x: f64| x.clamp(0.0, 1.0);
    let stop = |x: f64| {
        let x = at(x);
        json!({ "offset": round(x), "color": format!("{color}{:02X}", whole(alpha(x) * 255.0) as u32) })
    };
    let stops = [0.0, middle - half, middle, middle + half, 1.0].map(stop);
    json!({ "type": "linear", "angle": angle, "stops": stops })
}

/// A layer's box length along the light and the part its letters fill, as shares of it.
struct Ink {
    length: f64,
    lo: f64,
    hi: f64,
}

/// A layer's box width and the part its letters fill, as shares of it.
fn ink_span(ctx: &Ctx, layer: &Object) -> Result<Ink, BlocksError> {
    if layer.string("type") != "text" {
        return Ok(Ink {
            length: layer.number("width"),
            lo: 0.0,
            hi: 1.0,
        });
    }
    let measured = resized(&typed_layer(layer)?, ctx.fonts);
    let width = measured.width.max(1.0);
    let lines = lay_out(&measured, ctx.fonts)?.lines;
    let widest = lines
        .iter()
        .map(|line| line.width)
        .fold(1.0, f64::max)
        .min(width);
    let left = match layer.string("textAlign") {
        "center" => (width - widest) / 2.0,
        "right" => width - widest,
        _ => 0.0,
    };
    Ok(Ink {
        length: width,
        lo: left / width,
        hi: (left + widest) / width,
    })
}

/// A layer's box height and the part its lines fill top to bottom, as shares of it.
fn ink_rows(ctx: &Ctx, layer: &Object) -> Result<Ink, BlocksError> {
    if layer.string("type") != "text" {
        return Ok(Ink {
            length: layer.number("height"),
            lo: 0.0,
            hi: 1.0,
        });
    }
    let measured = resized(&typed_layer(layer)?, ctx.fonts);
    let height = measured.height.max(1.0);
    let lines = lay_out(&measured, ctx.fonts)?.lines;
    let whole_box = Ink {
        length: height,
        lo: 0.0,
        hi: 1.0,
    };
    if lines.is_empty() {
        return Ok(whole_box);
    }
    let top = lines
        .iter()
        .map(|line| line.y - line.ascent)
        .fold(f64::INFINITY, f64::min)
        .max(0.0);
    let bottom = lines
        .iter()
        .map(|line| line.y + line.descent)
        .fold(f64::NEG_INFINITY, f64::max)
        .min(height);
    Ok(if bottom > top {
        Ink {
            length: height,
            lo: top / height,
            hi: bottom / height,
        }
    } else {
        whole_box
    })
}

/// Keyframes of the band's crossing: between them its stops move in straight lines.
const SWEEP_STEPS: usize = 10;
const SWEEP_LENGTH: f64 = 1.2;

/// The way the light travels, as the angle of its path (0: to the right, 90: down).
fn heading_of(direction: &str) -> f64 {
    match direction {
        "down" => 90.0,
        "left" => 180.0,
        "up" => 270.0,
        _ => 0.0,
    }
}

/// The band's rectangle for a sweep through the layer's alpha: centered on the layer's box, turned
/// to the light's path (`heading` degrees) and long and wide enough that the band, crossing it
/// from end to end, crosses every corner of the box. In the layer's own group's coordinates.
pub fn sweep_rect(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    heading: f64,
    rotation: f64,
) -> [f64; 5] {
    let turn = heading.to_radians();
    let (cos, sin) = (turn.cos().abs(), turn.sin().abs());
    // 4% more each way: a layer scaled unevenly at a slant stays covered.
    let long = ((width * cos + height * sin) * 1.04).ceil() + 2.0;
    let high = ((width * sin + height * cos) * 1.04).ceil() + 2.0;
    let (cx, cy) = (x + width / 2.0, y + height / 2.0);
    [
        round(cx - long / 2.0),
        round(cy - high / 2.0),
        long,
        high,
        round(heading + rotation),
    ]
}

pub const LIGHT_SWEEP: Behavior = Behavior::new(light_sweep).timing(|input, _| Timing {
    length: Some(round(SWEEP_LENGTH * input.amount("repeat").unwrap_or(1.0))),
    shortest: None,
});

fn light_sweep<'a>(ctx: &mut Ctx<'a>, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let color = color_of(ctx, input)?;
    let direction = input.text("direction").unwrap_or("right");
    let lean = input.amount("angle").unwrap_or(0.0);
    let repeat = input.amount("repeat").unwrap_or(1.0) as usize;
    let curve = ctx.ease(LINEAR);
    let kind = layer.string("type");
    let is_text = kind == "text";
    // Text and shapes with an upright band: the copy's own fill is the band. Pictures, clips,
    // groups and a leaning band: the band is a turned rectangle through the layer's alpha.
    let clipped = CLIPPED.contains(&kind) || lean != 0.0;
    let size = if is_text {
        layer
            .get("fontSize")
            .and_then(Value::as_f64)
            .unwrap_or(40.0)
    } else {
        layer.number("height")
    };
    let across = direction == "down" || direction == "up";
    let rotation = layer.get("rotation").and_then(Value::as_f64).unwrap_or(0.0);
    let rect = if clipped {
        let (x, y, w, h) = if is_text {
            let sized = resized(&typed_layer(layer)?, ctx.fonts);
            (sized.x, sized.y, sized.width, sized.height)
        } else {
            let at = |key: &str| layer.number(key);
            (at("x"), at("y"), at("width"), at("height"))
        };
        Some(sweep_rect(
            x,
            y,
            w,
            h,
            heading_of(direction) + lean,
            rotation,
        ))
    } else {
        None
    };
    // The gradient spans the layer's box; the light crosses only the letters in it.
    let ink = match (clipped, across) {
        (true, _) => None,
        (false, true) => Some(ink_rows(ctx, layer)?),
        (false, false) => Some(ink_span(ctx, layer)?),
    };
    let length = match (&rect, &ink) {
        (Some(rect), _) => rect[2],
        (None, Some(ink)) => ink.length,
        (None, None) => 1.0,
    };
    // Going left or up the gradient runs backwards (offset 0 at the far edge), so the ink flips.
    let (lo, hi) = match &ink {
        None => (0.0, 1.0),
        Some(ink) if direction == "left" || direction == "up" => (1.0 - ink.hi, 1.0 - ink.lo),
        Some(ink) => (ink.lo, ink.hi),
    };
    // A picture, clip or group has no characters: its band is a quarter of its width by default.
    // Up or down, an upright band is a quarter of the lines' (or shape's) height.
    let asked = match input.text("width") {
        Some(width) => width.to_string(),
        None if CLIPPED.contains(&kind) => "25%".into(),
        None if across && !clipped => format!("{}%", round(25.0 * (hi - lo))),
        None => "2ch".into(),
    };
    let Some(band_px) = band_width(&asked, length, size) else {
        return ctx
            .refuse("width is like \"2ch\" (characters), \"30%\" (of the layer) or \"120px\".");
    };
    let share = (band_px / length.max(1.0))
        .max(0.04 * (hi - lo))
        .min(0.8 * (hi - lo));
    let t = ctx.start;
    let duration = ctx.duration;
    let end = round(t + duration);
    // An upright band runs the copy's gradient the light's way (left and up: from the far edge).
    let angle = if clipped { 0.0 } else { heading_of(direction) };
    let band_at = |middle: f64| band(&color, middle, share, angle);
    let make_copy = |ctx: &mut Ctx<'a>, fill: Value| -> Result<(Part, Option<Part>), BlocksError> {
        let Some([x, y, long, high, turned]) = rect else {
            let copy = overlay(
                ctx,
                "light-sweep",
                layer,
                json!({ "fill": fill }),
                None,
                true,
            )?;
            return Ok((copy, None));
        };
        let paint = json!({ "x": x, "y": y, "width": long, "height": high, "rotation": turned, "fill": fill });
        let (group, painted) = clipped_overlay(ctx, "light-sweep", layer, paint, true, None)?;
        // The band follows the layer's moves too, about the same middle (its own turn added).
        let (dx, dy, dr) = (
            x - layer.number("x"),
            y - layer.number("y"),
            turned - rotation,
        );
        let shift = |values: &Value| {
            let entries = values.as_object().into_iter().flatten();
            let moved = entries.map(|(key, value)| {
                let number = value.as_f64();
                let value = match (key.as_str(), number) {
                    ("x", Some(number)) => json!(number + dx),
                    ("y", Some(number)) => json!(number + dy),
                    ("rotation", Some(number)) => json!(number + dr),
                    _ => value.clone(),
                };
                (key.clone(), value)
            });
            Value::Object(moved.collect())
        };
        let keep: HashSet<&str> = ["x", "y", "scaleX", "scaleY", "rotation"]
            .into_iter()
            .collect();
        for (index, mut animation) in motions_of(ctx, layer, &keep).into_iter().enumerate() {
            for key in ["from", "to"] {
                let moved = shift(animation.get(key).unwrap_or(&Value::Null));
                animation.insert(key.into(), moved);
            }
            if let Some(Value::Array(keys)) = animation.get_mut("keys") {
                for key in keys {
                    key["value"] = shift(&key["value"]);
                }
            }
            ctx.animate(painted, &format!("follow-{}", index + 1), animation);
        }
        Ok((group, Some(painted)))
    };
    if ctx.reduced {
        // No sweep: the layer turns the color and back (by its fill, so the copy can follow a
        // fade of your layer); on and off never overlap, however short the move.
        let clear = format!("{color}00");
        let on = (duration / 2.0).min(0.2);
        let off = (end - 0.3).max(t + on);
        let (copy, paint) = make_copy(ctx, json!(clear))?;
        let target = paint.unwrap_or(copy);
        let turn_on = motion(
            "Color on",
            span(t, on),
            FADE,
            json!({ "fill": clear }),
            json!({ "fill": color }),
        );
        ctx.animate(target, "on", turn_on);
        let back = span(off, round(end - off));
        ctx.animate(
            target,
            "off",
            motion(
                "Color off",
                back,
                FADE,
                json!({ "fill": color }),
                json!({ "fill": clear }),
            ),
        );
        ctx.animate(copy, "show", show(t));
        ctx.animate(copy, "hide", hide(end));
        return Ok(Finish {
            tags: Some(Vec::new()),
            ..Finish::at(end)
        });
    }
    // The band's middle crosses from just outside one edge to just outside the other, linear by
    // default (a light passing never slows), so it never stops or jumps.
    let from = lo - share / 2.0;
    let travel = hi - lo + share;
    let steps = SWEEP_STEPS as f64;
    let middle_at = |step: usize| match curve {
        Curve::Bezier(points) if curve != LINEAR => {
            let easing = EasingSpec::CubicBezier(points);
            from + travel * easing_at_or_linear(Some(&easing), step as f64 / steps, None)
        }
        _ => from + travel * step as f64 / steps,
    };
    // The copy follows a fade of your layer too: a sign-off that fades takes its light with it.
    let (copy, paint) = make_copy(ctx, band_at(from))?;
    let target = paint.unwrap_or(copy);
    let pass = duration / repeat as f64;
    let step_length = pass / steps;
    for crossing in 0..repeat {
        for step in 0..SWEEP_STEPS {
            let name = match crossing {
                0 => format!("sweep-{}", step + 1),
                _ => format!("sweep-{}-{}", crossing + 1, step + 1),
            };
            let at = span(
                t + crossing as f64 * pass + step as f64 * step_length,
                step_length,
            );
            let from = json!({ "fill": band_at(middle_at(step)) });
            let to = json!({ "fill": band_at(middle_at(step + 1)) });
            ctx.animate(target, &name, motion("Light sweep", at, LINEAR, from, to));
        }
    }
    // The halo: the band glows (only it has color), wide and soft. A tall picture would ask for
    // more than the glow's largest radius, so it takes that.
    let glow = glow_to(&color, HALO_MOST.min(size * 0.35), 1.2);
    let halo = effect("Halo", "glow", span(t, duration), FADE, Value::Null, glow);
    ctx.animate(copy, "halo", off_outside(halo));
    ctx.animate(copy, "show", show(t));
    ctx.animate(copy, "hide", hide(end));
    Ok(Finish::at(end))
}
