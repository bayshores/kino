//! Text that streams and settles, is rewritten, decodes or assembles: four moves on any of your
//! text layers, in any font.
//!
//! stream: words (or letters) arrive one after another, soft and in a hot color; the newest two
//! settle to the text's own color after them. rewrite: the old words blur out and the new ones
//! stream in where they stood. decode: the letters show as random letters that settle left to
//! right (or switch off into random letters). assemble: the letters fly together from scattered
//! places.
use super::fields::Input;
use super::kit::{ARRIVE, FADE, LEAVE, SETTLE, entering, hide, leaving, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Part, Place};
use super::text::{lay_out, plain_layer, resized};
use crate::BlocksError;
use crate::scene::build::{Seeded, read_seconds};
use crate::scene::values::{Fields, Object, object, round, round_to, whole};
use kino_schema::{Layer, Paint};
use kino_text::{TextUnitMode, text_units};
use serde_json::{Value, json};

/// A unit arrives over this long: from clear and soft to sharp.
const ARRIVE_SECONDS: f64 = 0.18;
/// How many units keep the hot color after they arrive before they settle.
const HOT_UNITS: f64 = 2.0;
/// A dim stream arrives at this opacity, like gray over any background.
const DIM: f64 = 0.4;
/// The old text blurs out over this long; the new starts this far into it.
const BLUR_OUT: f64 = 0.25;
const OVERLAP: f64 = 0.12;
/// The fastest a dur may squeeze a stream: past this the words cannot be read.
const MOST_WORDS: f64 = 12.0;
const MOST_LETTERS: f64 = 80.0;

/// Seconds the words of `text` need to be read, at least 20 frames at 30 fps.
fn read_time(text: &str) -> f64 {
    read_seconds(text).max(20.0 / 30.0)
}

/// Where a move's animation goes: one of the scene's text layers, or a layer the move added.
#[derive(Clone, Copy)]
pub(super) enum Target<'a> {
    Scene(&'a Object),
    Made(Part),
}

/// Puts an animation on a target; `role` names it when the target is one of the scene's layers.
pub(super) fn animate_on(ctx: &mut Ctx, target: Target, role: &str, name: &str, animation: Object) {
    match target {
        Target::Scene(layer) => ctx.animate_layer(layer, role, name, animation),
        Target::Made(part) => ctx.animate(part, name, animation),
    }
}

/// A text layer as it stands at `time`, without its animations, to copy or measure.
fn standing(ctx: &Ctx, id: &str, time: f64) -> Result<Layer, BlocksError> {
    let mut state = ctx.state_at(id, time)?;
    state.animations.clear();
    state.move_ref = None;
    Ok(resized(&state, ctx.fonts))
}

/// The text layer a field names, or a refusal that says what it is.
fn text_layer<'a>(ctx: &mut Ctx<'a>, input: &Object) -> Result<&'a Object, BlocksError> {
    let layer = ctx.named("layer")?;
    if layer.string("type") != "text" {
        return ctx.refuse(format!(
            "layer: {} is a {}; give a text layer.",
            input.text("layer").unwrap_or_default(),
            layer.string("type")
        ));
    }
    Ok(layer)
}

/// The first time, at most `back` seconds before `time`, from which a layer shows without a break
/// (checked each frame); `time` itself when it does not show then.
fn visible_since(ctx: &Ctx, id: &str, time: f64, back: f64) -> Result<f64, BlocksError> {
    let shows = |at: f64| -> Result<bool, BlocksError> {
        let state = ctx.state_at(id, at)?;
        Ok(state.visible && state.opacity > 0.0)
    };
    if !shows(time)? {
        return Ok(time);
    }
    let floor = (time - back).max(0.0);
    let mut since = time;
    while since > floor && shows(floor.max(since - 1.0 / 30.0))? {
        since = floor.max(since - 1.0 / 30.0);
    }
    Ok(since)
}

/// The hot color for `from`, or None for a dim stream (opacity, not color).
fn hot_color(ctx: &Ctx, from: Option<&str>) -> Result<Option<String>, BlocksError> {
    let value = from.unwrap_or("accent");
    let hex = value.len() == 7
        && value.starts_with('#')
        && value[1..].bytes().all(|digit| digit.is_ascii_hexdigit());
    match value {
        "dim" => Ok(None),
        "accent" | "accent2" => Ok(Some(ctx.style.paint(value).to_string())),
        _ if hex => Ok(Some(value.to_uppercase())),
        _ => ctx.refuse(format!(
            "from: \"{value}\" is not accent, accent2, dim or a #RRGGBB color."
        )),
    }
}

/// How a stream runs.
struct Stream<'a> {
    from: Option<&'a str>,
    unit: &'a str,
    rate: Option<f64>,
    start: f64,
    /// The time the last unit must have settled by, when a dur was given.
    until: Option<f64>,
    role: &'static str,
}

impl<'a> Stream<'a> {
    fn of(input: &'a Object, start: f64, until: Option<f64>) -> Self {
        Self {
            from: input.text("from"),
            unit: input.text("unit").unwrap_or("words"),
            rate: input.amount("rate"),
            start,
            until,
            role: "text",
        }
    }
}

fn settle_seconds(step: f64) -> f64 {
    (step * 1.5).max(0.2)
}

fn stream_length(step: f64, count: f64) -> f64 {
    step * (count - 1.0 + HOT_UNITS) + settle_seconds(step)
}

/// The animations of a stream carry its unit and the step between units.
fn shared(mut animation: Object, unit: &str, every: f64) -> Object {
    animation.put("unit", unit);
    animation.put("stagger", round_to(every, 4));
    animation.put("order", "forward");
    animation
}

/// The step that makes the stream end by `until`, refusing when the words would flicker.
fn fitted_step(
    ctx: &mut Ctx,
    how: &Stream,
    until: f64,
    count: f64,
    every: f64,
) -> Result<f64, BlocksError> {
    // Solved for the step, the settle's 0.2 s floor included; rounded down so it never runs over.
    let room = until - how.start;
    let turns = count - 1.0 + HOT_UNITS;
    let linear = room / (turns + 1.5);
    let step = if linear * 1.5 >= 0.2 {
        linear
    } else {
        (room - 0.2) / turns
    };
    let fitted = 0.01_f64.max((step * 1e4).floor() / 1e4);
    let most = if how.unit == "letters" {
        MOST_LETTERS
    } else {
        MOST_WORDS
    };
    let dur = ctx.dur.unwrap_or_default();
    let rate = round_to(1.0 / fitted, 1);
    if 1.0 / fitted > most {
        let needs = |per_second: f64| {
            ((how.start + stream_length(1.0 / per_second, count) - ctx.start) * 10.0).ceil() / 10.0
        };
        return ctx.refuse(format!(
            "would stream {rate} {} a second to fit dur {dur} s (at most {most} read); give dur {} s or more ({} s at {} a second), or start it earlier.",
            how.unit,
            needs(most),
            needs(1.0 / every),
            round_to(1.0 / every, 1)
        ));
    }
    ctx.note(format!(
        "streamed {rate} {} a second to fit dur {dur} s",
        how.unit
    ));
    Ok(fitted)
}

/// Streams `target` in unit by unit from `how.start`. `state` is the layer as it stands (to count
/// its units and read its color). Each unit arrives soft in the hot color, keeps it while a few
/// more arrive, then settles to the layer's own fill. Returns when the last unit has settled.
fn stream_on(
    ctx: &mut Ctx,
    target: Target,
    state: &Layer,
    how: &Stream,
) -> Result<f64, BlocksError> {
    let mode = if how.unit == "letters" {
        TextUnitMode::Letters
    } else {
        TextUnitMode::Words
    };
    // Counted the way the renderer indexes them: with letters, every space has its own turn too.
    let count = text_units(&lay_out(state, ctx.fonts)?, mode).len().max(1) as f64;
    let mut every = 1.0
        / how
            .rate
            .unwrap_or(if how.unit == "letters" { 30.0 } else { 4.0 });
    if let Some(until) = how.until
        && how.start + stream_length(every, count) > until
    {
        every = fitted_step(ctx, how, until, count, every)?;
    }
    let own = match &state.fill {
        Paint::Solid(color) => Some(color.clone()),
        Paint::Gradient(_) => None,
    };
    let mut hot = hot_color(ctx, how.from)?;
    if hot.is_some() && own.is_none() {
        ctx.note(format!(
            "{} has a gradient fill, so it streams dim instead of from a color",
            state.name
        ));
        hot = None;
    }
    let soft = whole(6.0 * ctx.style.scale).max(2.0);
    if ctx.reduced {
        let fade = entering(
            "Fade in",
            span(how.start, 0.3),
            FADE,
            json!({ "opacity": 0.0 }),
            json!({ "opacity": 1.0 }),
        );
        animate_on(ctx, target, how.role, "in", fade);
        return Ok(round(how.start + 0.3));
    }
    // The layer's own opacity is where it settles (a secondary line at 0.6 stays at 0.6).
    let full = state.opacity;
    let arrive_to = match &hot {
        Some(color) => json!({ "opacity": full, "blur": 0.0, "fill": color }),
        None => json!({ "opacity": round_to(DIM * full, 3), "blur": 0.0 }),
    };
    let mut from = object(arrive_to.clone());
    from.put("opacity", 0.0);
    from.put("blur", soft);
    let arrive = entering(
        "Stream in",
        span(how.start, ARRIVE_SECONDS),
        ARRIVE,
        Value::Object(from),
        arrive_to.clone(),
    );
    animate_on(
        ctx,
        target,
        how.role,
        "arrive",
        shared(arrive, how.unit, every),
    );
    let (from, to) = match (&hot, &own) {
        (Some(color), Some(own)) => (json!({ "fill": color }), json!({ "fill": own })),
        _ => (
            json!({ "opacity": arrive_to["opacity"] }),
            json!({ "opacity": full }),
        ),
    };
    let settle = motion(
        "Settle",
        span(how.start + every * HOT_UNITS, settle_seconds(every)),
        FADE,
        from,
        to,
    );
    animate_on(
        ctx,
        target,
        how.role,
        "settle",
        shared(settle, how.unit, every),
    );
    Ok(round(how.start + stream_length(every, count)))
}

/// The same record, as an entrance or exit.
fn with_kind(mut animation: Object, kind: &str) -> Object {
    animation.put("kind", kind);
    animation
}

/// Where a stream ends: the dur when one was given, else when its last unit has settled.
fn stream_end(ctx: &Ctx, done: f64) -> f64 {
    if ctx.dur.is_some() { ctx.end } else { done }
}

pub const STREAM: Behavior = Behavior::new(stream);

fn stream(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = text_layer(ctx, input)?;
    let state = standing(ctx, layer.string("id"), ctx.start)?;
    let until = ctx.dur.map(|_| ctx.end);
    let how = Stream::of(input, ctx.start, until);
    let done = stream_on(ctx, Target::Scene(layer), &state, &how)?;
    Ok(Finish::at(stream_end(ctx, done)))
}

// ---- rewrite ------------------------------------------------------------------------------

pub const REWRITE: Behavior = Behavior::new(rewrite);

/// The copy of the old words' layer that carries the new words.
fn new_words(ctx: &mut Ctx, layer: &Object, state: &Layer, words: &str) -> (Part, Layer) {
    let mut copy = state.clone();
    copy.visible = true;
    copy.opacity = layer.get("opacity").and_then(Value::as_f64).unwrap_or(1.0);
    copy.text = words.to_string();
    let copy = resized(&copy, ctx.fonts);
    let mut made = plain_layer(&copy);
    made.put("allowOverlap", true);
    (ctx.add_at("new", made, Place::above(layer), None), copy)
}

fn rewrite(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = text_layer(ctx, input)?;
    let id = layer.string("id");
    let mut state = standing(ctx, id, ctx.start)?;
    // The new words always draw, at the layer's own opacity, even when the old ones are hidden now.
    let words = input
        .text("new")
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let until = ctx.dur.map(|_| ctx.end);
    if !ctx.shown_at(id, ctx.start) {
        // The old words are gone already: nothing blurs out, the new words stream from the start.
        ctx.note(format!(
            "{} is not showing at {} s, so the new words stream in at once; to blur the old words out, start rewrite while they show (type-on until)",
            input.text("layer").unwrap_or_default(),
            ctx.start
        ));
        let (made, copy) = new_words(ctx, layer, &state, &words);
        let how = Stream::of(input, ctx.start, until);
        let done = stream_on(ctx, Target::Made(made), &copy, &how)?;
        return Ok(Finish::at(stream_end(ctx, done)));
    }
    // The old words stay long enough to read before they go, counted from when they first show.
    let own_read = read_time(&state.text);
    let since = visible_since(ctx, id, ctx.start, own_read)?;
    let mut out_at = round(ctx.start.max(since + own_read));
    if let Some(old) = input
        .text("old")
        .filter(|old| !old.is_empty() && *old != state.text)
    {
        let change = json!({ "name": "Old words", "kind": "change-text", "start": ctx.start,
            "text": old, "overlap": false, "out": null, "in": null });
        ctx.animate_layer(layer, "text", "old", object(change));
        state.text = old.to_string();
        state = resized(&state, ctx.fonts);
        out_at = round(ctx.start + read_time(old));
    }
    blur_out(ctx, layer, &state, out_at);
    let (made, copy) = new_words(ctx, layer, &state, &words);
    let begins = round(out_at + if ctx.reduced { BLUR_OUT } else { OVERLAP });
    let how = Stream::of(input, begins, until);
    let done = stream_on(ctx, Target::Made(made), &copy, &how)?;
    Ok(Finish::at(stream_end(ctx, done)))
}

/// The old words blur out (fade out under reduced motion) and are hidden.
fn blur_out(ctx: &mut Ctx, layer: &Object, state: &Layer, out_at: f64) {
    let soft = whole(14.0 * ctx.style.scale).max(4.0);
    let span = span(out_at, BLUR_OUT);
    let out = if ctx.reduced {
        leaving(
            "Fade out",
            span,
            FADE,
            json!({ "opacity": state.opacity }),
            json!({ "opacity": 0.0 }),
        )
    } else {
        leaving(
            "Blur out",
            span,
            LEAVE,
            json!({ "opacity": state.opacity, "blur": 0.0 }),
            json!({ "opacity": 0.0, "blur": soft }),
        )
    };
    ctx.animate_layer(layer, "text", "out", out);
    ctx.animate_layer(layer, "text", "hide", hide(out_at + BLUR_OUT));
}

// ---- decode -------------------------------------------------------------------------------

const UPPER: &str = "ABCDEFGHJKLMNPQRSTUVWXYZ";
const LOWER: &str = "abcdefghijkmnopqrstuvwxyz";
const DIGITS: &str = "0123456789";

/// A random stand-in for `character`: same case, a digit for a digit, else one of the text's own
/// letters.
fn stand_in(character: char, own: &[char], rng: &mut Seeded) -> char {
    let from = |letters: &str, rng: &mut Seeded| {
        let list: Vec<char> = letters.chars().collect();
        rng.pick(&list)
    };
    if character.is_whitespace() {
        character
    } else if character.is_ascii_uppercase() {
        from(UPPER, rng)
    } else if character.is_ascii_lowercase() {
        from(LOWER, rng)
    } else if character.is_ascii_digit() {
        from(DIGITS, rng)
    } else {
        rng.pick(own)
    }
}

/// `text` with its first `settled` letters as they are and the rest random (in), or its first
/// `settled` random and the rest as they are (out).
pub fn scrambled_text(text: &str, settled: usize, rng: &mut Seeded, leaving: bool) -> String {
    let characters: Vec<char> = text.chars().collect();
    let own: Vec<char> = characters
        .iter()
        .copied()
        .filter(|character| !character.is_whitespace())
        .collect();
    let mut made = String::new();
    for (index, character) in characters.iter().enumerate() {
        let real = if leaving {
            index >= settled
        } else {
            index < settled
        };
        made.push(if real {
            *character
        } else {
            stand_in(*character, &own, rng)
        });
    }
    made
}

/// Like `scrambled_text`, but the letters that are not settled are blank, a dot or a dash. `wakes`
/// gives each position a fixed number in [0, 1): a position wakes (shows a dot, or a dash for about
/// a third of them) once `progress` has passed its wake.
pub fn dotted_text(
    text: &str,
    settled: usize,
    progress: f64,
    wakes: &[f64],
    leaving: bool,
) -> String {
    let mut made = String::new();
    for (index, character) in text.chars().enumerate() {
        let real = if leaving {
            index >= settled
        } else {
            index < settled
        };
        made.push(if character.is_whitespace() || real {
            character
        } else if !leaving && wakes[index] > 0.15 + 0.85 * progress {
            ' '
        } else if (wakes[index] * 7.0) % 1.0 < 0.35 {
            '-'
        } else {
            '.'
        });
    }
    made
}

/// The real text goes full just before the random letters hide at `end`, so no frame shows
/// neither (the decode move hands over this way).
pub fn settle_under(ctx: &mut Ctx, layer: &Object, end: f64, opacity: f64, role: &str) {
    let settled = entering(
        "Settled",
        span(end - 0.002, 0.001),
        FADE,
        json!({ "opacity": 0.0 }),
        json!({ "opacity": opacity }),
    );
    ctx.animate_layer(layer, role, "in", settled);
}

pub const DECODE: Behavior = Behavior::new(decode);

/// What a decode shows at each step: random letters, or dots and dashes (when `wakes` is given).
struct Unsettled<'a> {
    text: &'a str,
    steps: f64,
    wakes: Option<&'a [f64]>,
    out: bool,
}

impl Unsettled<'_> {
    fn at(&self, rng: &mut Seeded, settled: usize, step: f64) -> String {
        match self.wakes {
            Some(wakes) => dotted_text(self.text, settled, step / self.steps, wakes, self.out),
            None => scrambled_text(self.text, settled, rng, self.out),
        }
    }
}

fn fade_text(ctx: &mut Ctx, layer: &Object, out: bool, opacity: f64, seconds: f64) {
    let (name, kind) = if out {
        ("Fade out", "out")
    } else {
        ("Fade in", "in")
    };
    let (from, to) = if out { (opacity, 0.0) } else { (0.0, opacity) };
    let fade = motion(
        name,
        span(ctx.start, seconds),
        FADE,
        json!({ "opacity": from }),
        json!({ "opacity": to }),
    );
    ctx.animate_layer(layer, "text", kind, with_kind(fade, kind));
}

fn decode(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = text_layer(ctx, input)?;
    let state = standing(ctx, layer.string("id"), ctx.start)?;
    let text = state.text.clone();
    let letters = text.chars().count();
    if text.trim().is_empty() {
        return ctx.refuse(format!(
            "layer: {} has no letters.",
            input.text("layer").unwrap_or_default()
        ));
    }
    let out = input.text("mode") == Some("out");
    // 0.4 s for a short label, up to 1 s for a long line; a step every 0.05 s.
    let length = ctx
        .dur
        .unwrap_or_else(|| round((letters as f64 * 0.025).clamp(0.4, 1.0)));
    let end = round(ctx.start + length);
    if ctx.reduced {
        fade_text(ctx, layer, out, state.opacity, length.min(0.3));
        if out {
            ctx.animate_layer(layer, "text", "hide", hide(end));
        }
        return Ok(Finish::at(end));
    }
    let steps = whole(length / 0.05).clamp(4.0, 20.0);
    // The random letters are decoration, not copy: a decor copy of the layer shows them and hands
    // over to the layer itself the moment the last one settles (in), or takes over from it at
    // the start (out).
    let dots = input.text("from") == Some("dots");
    let wakes: Vec<f64> = if dots {
        text.chars().map(|_| ctx.rng.roll()).collect()
    } else {
        Vec::new()
    };
    let unsettled = Unsettled {
        text: &text,
        steps,
        wakes: dots.then_some(wakes.as_slice()),
        out,
    };
    let mut copy = plain_layer(&state);
    copy.put("role", "decor");
    copy.put("text", unsettled.at(&mut ctx.rng, 0, 0.0));
    copy.put("allowOverlap", true);
    let noise = ctx.add_at("noise", copy, Place::above(layer), None);
    for step in 1..steps as usize {
        let settled = ((letters as f64 * step as f64) / steps).floor() as usize;
        let change = json!({ "name": "Decode", "kind": "change-text",
            "start": round(ctx.start + (length * step as f64) / steps),
            "text": unsettled.at(&mut ctx.rng, settled, step as f64),
            "overlap": false, "out": null, "in": null });
        ctx.animate(noise, &format!("step{step}"), object(change));
    }
    if out {
        ctx.animate_layer(layer, "text", "hide", hide(ctx.start));
        ctx.animate(noise, "show", show(ctx.start));
        let fade = leaving(
            "Fade out",
            span(end - 0.1, 0.1),
            FADE,
            json!({ "opacity": state.opacity }),
            json!({ "opacity": 0.0 }),
        );
        ctx.animate(noise, "out", fade);
        ctx.animate(noise, "hide", hide(end));
    } else {
        let fade = entering(
            "Fade in",
            span(ctx.start, 0.08),
            FADE,
            json!({ "opacity": 0.0 }),
            json!({ "opacity": state.opacity }),
        );
        ctx.animate(noise, "in", fade);
        ctx.animate(noise, "hide", hide(end));
        settle_under(ctx, layer, end, state.opacity, "text");
    }
    Ok(Finish::at(end))
}

// ---- assemble -----------------------------------------------------------------------------

pub const ASSEMBLE: Behavior = Behavior::new(assemble);

/// Each letter travels this long; the stagger spreads the letters over at most MOST_SPREAD seconds.
const LETTER_SECONDS: f64 = 0.7;
const LETTER_STEP: f64 = 0.03;
const FADE_SECONDS: f64 = 0.06;
const MOST_SPREAD: f64 = 0.45;

/// One key of the spread field, or its usual value.
fn spread_of(input: &Object, key: &str, usual: f64) -> f64 {
    input
        .get("spread")
        .and_then(|spread| spread.get(key))
        .and_then(Value::as_f64)
        .unwrap_or(usual)
}

/// The letter-by-letter settings the assemble animations share.
fn per_letter(mut animation: Object, step: f64) -> Object {
    animation.put("unit", "letters");
    animation.put("textAnchor", "letters");
    animation.put("stagger", step);
    animation.put("order", "forward");
    animation
}

fn assemble(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = text_layer(ctx, input)?;
    let state = standing(ctx, layer.string("id"), ctx.start)?;
    if state.text.trim().is_empty() {
        return ctx.refuse(format!(
            "layer: {} has no letters.",
            input.text("layer").unwrap_or_default()
        ));
    }
    let out = input.text("mode") == Some("out");
    let count = text_units(&lay_out(&state, ctx.fonts)?, TextUnitMode::Letters)
        .len()
        .max(1) as f64;
    // Fitted to dur when given: each letter keeps most of it, the stagger the rest.
    let each = match ctx.dur {
        None => LETTER_SECONDS,
        Some(dur) => (dur * 0.65).clamp(0.2, LETTER_SECONDS),
    };
    let room = match ctx.dur {
        None => MOST_SPREAD,
        Some(dur) => (dur - each).max(0.0),
    };
    let step = if count > 1.0 {
        ((LETTER_STEP.min(room / (count - 1.0))) * 1e4).floor() / 1e4
    } else {
        0.0
    };
    let end = round(ctx.start + each + step * (count - 1.0));
    let opacity = state.opacity;
    if ctx.reduced {
        fade_text(ctx, layer, out, opacity, 0.3);
        if out {
            ctx.animate_layer(layer, "text", "hide", hide(round(ctx.start + 0.3)));
        }
        return Ok(Finish::at(round(ctx.start + 0.3)));
    }
    let size = state.font_size * state.scale_y.abs();
    let spread = [
        spread_of(input, "x", size * 0.9),
        spread_of(input, "y", size),
        spread_of(input, "angle", 25.0),
        spread_of(input, "scale", 0.5),
    ];
    let soft = whole((size * 0.12).min(12.0)).max(2.0);
    let rest = json!({ "x": state.x, "y": state.y, "rotation": state.rotation,
        "scaleX": state.scale_x, "scaleY": state.scale_y, "blur": 0.0 });
    let mut away = object(rest.clone());
    away.put("blur", soft);
    let away = Value::Object(away);
    // The move's seed picks the scatter, so another seed gives another one.
    let scatter = json!({ "x": round_to(spread[0], 1), "y": round_to(spread[1], 1),
        "rotation": round_to(spread[2], 1), "scale": round_to(spread[3], 3),
        "seed": (ctx.rng.roll() * 1e6).floor() });
    let (name, kind, curve) = if out {
        ("Fly apart", "out", LEAVE)
    } else {
        ("Assemble", "in", SETTLE)
    };
    let (from, to) = if out { (rest, away) } else { (away, rest) };
    let mut flight = per_letter(
        with_kind(motion(name, span(ctx.start, each), curve, from, to), kind),
        step,
    );
    flight.put("scatter", scatter);
    ctx.animate_layer(layer, "text", kind, flight);
    // Each letter shows in its first FADE seconds, so the scatter is seen (the letters are all
    // there, apart, on the first frame); out fades it in its last FADE seconds.
    let (name, from, to) = if out {
        ("Fade out", opacity, 0.0)
    } else {
        ("Fade in", 0.0, opacity)
    };
    let fade_at = if out {
        ctx.start + each - FADE_SECONDS
    } else {
        ctx.start
    };
    let fade = motion(
        name,
        span(fade_at, FADE_SECONDS),
        FADE,
        json!({ "opacity": from }),
        json!({ "opacity": to }),
    );
    let fade = per_letter(with_kind(fade, kind), step);
    ctx.animate_layer(layer, "text", &format!("fade-{kind}"), fade);
    if out {
        ctx.animate_layer(layer, "text", "hide", hide(end));
    }
    Ok(Finish::at(if ctx.dur.is_some() { ctx.end } else { end }))
}
