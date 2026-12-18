//! type-on: your text layer is typed into place letter by letter with a caret after the last
//! letter, and an input box that grows with the text.
//!
//! The letters share one animation on your layer (unit letters, a delay per letter). The caret is
//! a thin bar placed with the text layout's glyph advances: it jumps to the right edge of each
//! letter as it appears, and to the next line when the text wraps. `field` (your box under the
//! text) widens and deepens so the text keeps the room it had on the left. A cue per word
//! (`<id>.1`, `<id>.2`, ...) and `<id>.typed` give a key sound a place to sit.
use super::fields::Input;
use super::kit::{ARRIVE, FADE, entering, hide, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Place};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, round, round_to, whole};
use kino_schema::{Layer, LayerType};
use kino_text::{ShapedText, TextUnitBox, TextUnitMode, text_units};
use serde_json::{Value, json};

pub const TYPE_ON: Behavior = Behavior::new(type_on);

/// macOS blinks a caret about every 0.53 s; it stays solid while keys are pressed.
const BLINK: f64 = 0.53;
/// Most letters a single type-on takes (each letter is a caret step).
const MOST_LETTERS: usize = 120;
/// Each keystroke takes 1/cps, nudged up to 25% either way so the typing never ticks like a clock.
const JITTER: f64 = 0.25;
/// A letter cuts on over this long (a soft edge on the cut, like a screen redraw).
const LETTER_IN: f64 = 0.03;
/// The caret jumps to the next letter at once, as a text field moves it.
const CARET_STEP: f64 = 0.0;
/// The newest letter keeps the highlight color about this long before it turns to its own fill,
/// then settles over `HIGHLIGHT_SETTLE`.
const HIGHLIGHT_FOR: f64 = 0.07;
const HIGHLIGHT_SETTLE: f64 = 0.05;

/// Whether a unit of text is only white space.
fn is_space(text: &str) -> bool {
    !text.is_empty() && text.chars().all(char::is_whitespace)
}

/// When each letter appears, in seconds after the first, and when the last one does.
pub struct KeyTimes {
    pub times: Vec<f64>,
    pub length: f64,
}

/// When each letter unit of `units` appears: one keystroke (1/cps, jittered by `next`) per letter
/// or space, and `word_pause` more after each space. The jitter moves single keystrokes but never
/// the total: the gaps are scaled so they add up to exactly (letters - 1) / cps.
pub fn key_times(
    units: &[TextUnitBox],
    cps: f64,
    word_pause: f64,
    mut next: impl FnMut() -> f64,
) -> KeyTimes {
    let jitters: Vec<f64> = (1..units.len())
        .map(|_| 1.0 + JITTER * (next() * 2.0 - 1.0))
        .collect();
    let total: f64 = jitters.iter().sum();
    let scale = if total > 0.0 {
        jitters.len() as f64 / total
    } else {
        1.0
    };
    let mut times = Vec::new();
    let mut time = 0.0;
    for (index, jitter) in std::iter::once(&0.0).chain(&jitters).enumerate() {
        if index > 0 {
            time += (1.0 / cps) * jitter * scale;
            if is_space(&units[index - 1].text) {
                time += word_pause;
            }
        }
        times.push(round(time));
    }
    let length = times.last().copied().unwrap_or(0.0);
    KeyTimes { times, length }
}

/// Where the caret stands: the right edge of a letter, on its line's baseline, in the text box's
/// own pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stop {
    pub x: f64,
    pub baseline: f64,
}

/// The caret before the first letter, and after each letter unit.
pub struct CaretStops {
    pub before: Stop,
    pub stops: Vec<Stop>,
}

/// Where the caret stands after each letter unit: the right edge of the unit's glyphs (their x
/// plus advance), on its line. A unit with no glyph (a space at a wrap) keeps the last place moved
/// by a quarter of the font size.
pub fn caret_stops(layout: &ShapedText, units: &[TextUnitBox]) -> CaretStops {
    let font_size = layout.font_size;
    let line_of = |unit: &TextUnitBox| {
        let found = unit.line_index.and_then(|index| layout.lines.get(index));
        found.or(layout.lines.first())
    };
    let (line_x, line_y) = units
        .first()
        .and_then(line_of)
        .map_or((0.0, 0.0), |line| (line.x, line.y));
    let left = units
        .first()
        .filter(|unit| !unit.glyphs.is_empty())
        .map_or(line_x, |unit| {
            unit.glyphs
                .iter()
                .map(|glyph| glyph.x)
                .fold(f64::INFINITY, f64::min)
        });
    let before = Stop {
        x: left,
        baseline: line_y,
    };
    let mut last = before;
    let mut stops = Vec::new();
    for unit in units {
        let (line_x, line_y) = line_of(unit).map_or((0.0, 0.0), |line| (line.x, line.y));
        let stop = if unit.glyphs.is_empty() {
            let x = if last.baseline == line_y {
                last.x + font_size * 0.25
            } else {
                line_x
            };
            Stop {
                x,
                baseline: line_y,
            }
        } else {
            let right = unit.glyphs.iter().map(|glyph| glyph.x + glyph.advance);
            Stop {
                x: right.fold(f64::NEG_INFINITY, f64::max),
                baseline: line_y,
            }
        };
        last = stop;
        stops.push(stop);
    }
    CaretStops { before, stops }
}

/// A point in scene pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct At {
    x: f64,
    y: f64,
}

/// The caret bar: its size and where a stop puts it.
struct Caret {
    width: f64,
    height: f64,
    gap: f64,
    font_size: f64,
    /// The text layer's own corner in the scene.
    corner: At,
}

impl Caret {
    /// Where the caret's corner stands for a stop.
    fn at(&self, stop: Stop) -> At {
        At {
            x: round_to(self.corner.x + stop.x + self.gap, 1),
            y: round_to(self.corner.y + stop.baseline - self.font_size * 0.92, 1),
        }
    }
}

/// The text and where each letter shows.
struct Typing {
    units: Vec<TextUnitBox>,
    keys: KeyTimes,
    /// When the first letter appears, and when the last one does.
    type_at: f64,
    typed_at: f64,
}

/// Whether a text layer is only letters worth typing, and not too many.
fn check_text(ctx: &Ctx, id: &str, units: &[TextUnitBox]) -> Result<(), BlocksError> {
    if units.iter().all(|unit| is_space(&unit.text)) {
        return ctx.refuse(format!("layer: {id} has no letters to type."));
    }
    if units.len() > MOST_LETTERS {
        return ctx.refuse(format!(
            "types at most {MOST_LETTERS} letters; {id} has {}. Split the text, or show the rest at once.",
            units.len()
        ));
    }
    Ok(())
}

/// The caret blinks while it waits for the first key and after the last, solid in between.
/// Only whole blinks: a caret never flashes on for a moment just before it goes.
fn blink(ctx: &mut Ctx, caret: super::runner::Part, from: f64, until: f64, name: &str) {
    let mut count = 0;
    let mut off = from + BLINK;
    while off + BLINK * 2.0 <= until + 0.02 {
        count += 1;
        ctx.animate(caret, &format!("{name}-off{count}"), hide(off));
        ctx.animate(caret, &format!("{name}-on{count}"), show(off + BLINK));
        off += BLINK * 2.0;
    }
}

/// The color of a layer's fill: a gradient gives the caret its first stop's color.
fn caret_color(ctx: &Ctx, layer: &Object) -> String {
    let fill = layer.get("fill");
    let paint = match fill {
        Some(Value::String(color)) => color.clone(),
        _ => fill
            .and_then(|fill| fill.pointer("/stops/0/color"))
            .and_then(Value::as_str)
            .map_or_else(|| ctx.style.paint("text").to_string(), str::to_string),
    };
    paint.chars().take(7).collect()
}

/// The caret: a bar from the ascender to below the baseline, the text's own color, on its way
/// letter by letter.
fn add_caret(
    ctx: &mut Ctx,
    layer: &Object,
    shape: &Caret,
    stops: &CaretStops,
    typing: &Typing,
    end: f64,
) {
    let start = shape.at(stops.before);
    let bar = create_layer(
        LayerType::Rectangle,
        json!({
            "x": start.x, "y": start.y, "width": shape.width, "height": shape.height,
            "radius": whole(shape.width / 2.0), "fill": caret_color(ctx, layer),
            "role": "ui", "allowOverlap": true,
        }),
    );
    let caret = ctx.add_at("caret", bar, Place::above(layer), None);
    ctx.animate(caret, "show", show(ctx.start));
    let mut from = start;
    for (index, stop) in stops.stops.iter().enumerate() {
        let to = shape.at(*stop);
        if to == from {
            continue;
        }
        let step = motion(
            "Caret",
            span(typing.type_at + typing.keys.times[index], CARET_STEP),
            ARRIVE,
            json!({ "x": from.x, "y": from.y }),
            json!({ "x": to.x, "y": to.y }),
        );
        ctx.animate(caret, &format!("k{}", index + 1), step);
        from = to;
    }
    blink(ctx, caret, ctx.start, typing.type_at, "wait");
    blink(ctx, caret, typing.typed_at, end, "idle");
    ctx.animate(caret, "hide", hide(end));
}

/// The field keeps the room it gives the text on the left on the right and below as well: it
/// grows a step at each letter that needs more room. Returns the size it ends at, when it grew.
fn grow_field(
    ctx: &mut Ctx,
    field: &Object,
    shape: &Caret,
    stops: &CaretStops,
    typing: &Typing,
) -> Result<Option<(f64, f64)>, BlocksError> {
    let state = ctx.state_at(field.string("id"), ctx.start)?;
    let start = shape.at(stops.before);
    let inset = (shape.font_size * 0.5).max(start.x - shape.gap - state.x);
    let below = (shape.font_size * 0.3).max(state.y + state.height - (start.y + shape.height));
    let mut size = (state.width, state.height);
    let mut steps = Vec::new();
    for (index, stop) in stops.stops.iter().enumerate() {
        let point = shape.at(*stop);
        let next = (
            round_to(state.width.max(point.x + shape.width + inset - state.x), 1),
            round_to(
                state.height.max(point.y + shape.height + below - state.y),
                1,
            ),
        );
        if next == size {
            continue;
        }
        steps.push((typing.type_at + typing.keys.times[index], size, next));
        size = next;
    }
    for (index, (time, from, to)) in steps.iter().enumerate() {
        // Each step eases out before the next one starts, so two never pull at the box at once.
        let room = steps.get(index + 1).map_or(time + 0.3, |next| next.0) - time;
        let grow = motion(
            "Grow",
            span(*time, room.clamp(0.02, 0.18)),
            ARRIVE,
            json!({ "width": from.0, "height": from.1 }),
            json!({ "width": to.0, "height": to.1 }),
        );
        ctx.animate_layer(field, "field", &format!("grow{}", index + 1), grow);
    }
    Ok((!steps.is_empty()).then_some(size))
}

/// The first caption that comes on after the line is typed (the next thing said) and when.
fn caption_after<'a>(ctx: &Ctx<'a>, layer: &Object, typed_at: f64, end: f64) -> Option<&'a Object> {
    let count = ((end - typed_at) / 0.1).ceil().max(0.0) as usize;
    ctx.top_layers().into_iter().find(|other| {
        let id = other.string("id");
        id != layer.string("id")
            && other.string("type") == "text"
            && other.string("role") == "caption"
            && !ctx.shown_at(id, typed_at)
            && (0..count).any(|index| {
                let time = typed_at + 0.1 * (index + 1) as f64;
                time < end && ctx.shown_at(id, time)
            })
    })
}

/// When the typed line goes: at `until`, when a caption comes on after it is typed, or never (it
/// stays to the scene's end). Returns the new end and the time it goes.
fn goes_at(
    ctx: &mut Ctx,
    input: &Object,
    layer: &Object,
    typed_at: f64,
    end: f64,
) -> Result<(f64, Option<f64>), BlocksError> {
    if let Some(until) = input.amount("until") {
        if until <= typed_at + LETTER_IN {
            return ctx.refuse(format!(
                "until: {until} s is before the last letter is typed ({} s).",
                round(typed_at + LETTER_IN)
            ));
        }
        let gone = round(until.min(ctx.scene_duration));
        return Ok((gone, Some(gone)));
    }
    let Some(caption) = caption_after(ctx, layer, typed_at, end) else {
        return Ok((end, None));
    };
    let caption_id = caption.string("id");
    let mut end = end;
    let mut goes = None;
    let mut time = typed_at;
    while time < end {
        if ctx.shown_at(caption_id, time) {
            end = round(typed_at + LETTER_IN + 0.3).max(time);
            goes = Some(end);
            break;
        }
        time = round(time + 0.05);
    }
    ctx.note(format!(
        "the typed line goes at {end} s, when {caption_id} comes on"
    ));
    Ok((end, goes))
}

/// Cues: the first letter of each word, and the last letter.
fn key_cues(ctx: &Ctx, typing: &Typing) -> Vec<Value> {
    let mut cues = Vec::new();
    let units = &typing.units;
    for (index, unit) in units.iter().enumerate() {
        if is_space(&unit.text) || (index > 0 && !is_space(&units[index - 1].text)) {
            continue;
        }
        cues.push(json!({
            "name": format!("{}.{}", ctx.id, cues.len() + 1),
            "time": round(typing.type_at + typing.keys.times[index]),
        }));
    }
    cues.push(json!({ "name": format!("{}.typed", ctx.id), "time": typing.typed_at }));
    cues
}

/// When the letters appear, sped up to fit a `dur` shorter than the typing.
fn time_keys(ctx: &mut Ctx, input: &Object, units: &[TextUnitBox], wait: f64) -> KeyTimes {
    let cps = input.amount("cps").unwrap_or(12.0);
    // A pause after a space is two keystrokes at most: at 100 a second 0.08 s would be eight.
    let pause = input.amount("wordPause").unwrap_or((2.0 / cps).min(0.08));
    let mut keys = key_times(units, cps, pause, || ctx.rng.roll());
    // The last letter's cut ends on the asked end.
    let room = ctx.dur.map_or(f64::INFINITY, |dur| dur - wait - LETTER_IN);
    if keys.length > room {
        // The pauses scale too, so the same words still read as words.
        let share = room.max(0.05) / keys.length;
        keys = KeyTimes {
            times: keys.times.iter().map(|time| round(time * share)).collect(),
            length: round(keys.length * share),
        };
        let dur = ctx.dur.unwrap_or_default();
        ctx.note(format!(
            "typed at about {} letters a second to fit dur {dur} s",
            round_to(cps / share, 1)
        ));
    }
    keys
}

/// The letters: hidden until typed, each cutting on at its keystroke, and the highlight the
/// newest one holds before it turns to its own fill.
fn animate_letters(ctx: &mut Ctx, input: &Object, layer: &Object, typing: &Typing) {
    let delays = json!(typing.keys.times);
    let letters = |mut record: Object| {
        record.insert("unit".into(), json!("letters"));
        record.insert("textAnchor".into(), json!("letters"));
        record.insert("delays".into(), delays.clone());
        record
    };
    let cut = entering(
        "Type on",
        span(typing.type_at, LETTER_IN),
        FADE,
        json!({ "opacity": 0.0 }),
        json!({ "opacity": 1.0 }),
    );
    ctx.animate_layer(layer, "text", "letters", letters(cut));
    if let Some(color) = input.text("highlight") {
        let hold = input.amount("highlightFor").unwrap_or(HIGHLIGHT_FOR);
        let settle = entering(
            "Type highlight",
            span(typing.type_at + hold, HIGHLIGHT_SETTLE),
            FADE,
            json!({ "fill": color }),
            json!({ "fill": layer.get("fill").cloned().unwrap_or_default() }),
        );
        ctx.animate_layer(layer, "text", "highlight", letters(settle));
    }
}

fn type_on(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let id = layer.string("id");
    if layer.string("type") != "text" {
        return ctx.refuse(format!(
            "layer: {id} is a {}; give a text layer.",
            layer.string("type")
        ));
    }
    let state: Layer = ctx.drawn_at(id, ctx.start)?;
    let layout = super::text::lay_out(&state, ctx.fonts)?;
    let units = text_units(&layout, TextUnitMode::Letters);
    check_text(ctx, id, &units)?;
    // plain is caret off, wait 0, hold 0 and no key cues in one field; a field beside it wins.
    let plain = input.flag("plain") == Some(true);
    let caret_on = input.flag("caret").unwrap_or(!plain);
    // A dur too short for the wait shortens the wait, so the letters still type before the end.
    let wait = if caret_on {
        let asked = input
            .amount("wait")
            .unwrap_or(if plain { 0.0 } else { 0.5 });
        asked.min(ctx.dur.map_or(f64::INFINITY, |dur| dur * 0.25))
    } else {
        0.0
    };
    let hold = if caret_on {
        input
            .amount("hold")
            .unwrap_or(if plain { 0.0 } else { 1.6 })
    } else {
        0.0
    };
    let keys = time_keys(ctx, input, &units, wait);
    let type_at = round(ctx.start + wait);
    let typed_at = round(type_at + keys.length);
    let typing = Typing {
        units,
        keys,
        type_at,
        typed_at,
    };
    let end = match ctx.dur {
        Some(_) => ctx.end,
        None => round(typed_at + LETTER_IN + hold),
    };
    let (end, gone_at) = goes_at(ctx, input, layer, typed_at, end)?;

    animate_letters(ctx, input, layer, &typing);
    let font_size = layout.font_size;
    let width = (whole(font_size * 0.07)).max(2.0);
    let shape = Caret {
        width,
        height: whole(font_size * 1.18),
        gap: (font_size * 0.04).max(1.0),
        font_size,
        corner: At {
            x: state.x,
            y: state.y,
        },
    };
    let stops = caret_stops(&layout, &typing.units);
    if caret_on {
        add_caret(ctx, layer, &shape, &stops, &typing, end);
    }
    // The typed line goes with the caret (until keeps it longer; the scene's length keeps it on),
    // and the field with them: an emptied box left on screen reads as a glitch.
    let field = match input.has("field") {
        true => Some(ctx.layer(input.text("field").unwrap_or_default(), "field")?),
        false => None,
    };
    if let Some(gone) = gone_at.filter(|gone| *gone < ctx.scene_duration - 1e-6) {
        ctx.animate_layer(layer, "text", "gone", hide(gone));
        if let Some(field) = field {
            ctx.animate_layer(field, "field", "gone", hide(gone));
        }
    }
    if let Some(field) = field
        && let Some((width, height)) = grow_field(ctx, field, &shape, &stops, &typing)?
    {
        ctx.note(format!(
            "{} grows to {width} x {height}",
            field.string("id")
        ));
    }
    let cues = if input.flag("keyCues").unwrap_or(!plain) {
        key_cues(ctx, &typing)
    } else {
        Vec::new()
    };
    Ok(Finish {
        end: Some(end),
        cues,
        ..Finish::default()
    })
}
