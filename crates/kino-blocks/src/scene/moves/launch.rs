//! Type moves from a study of pro launch videos: a section title whose headline writes on gray to
//! ink (headline-write), a logo mark that lands from 2.6x while its name types on beside it
//! (logo-settle), and a stat that counts up to its number with a label writing on under it
//! (count-up).
//!
//! "Gray" is the word at part opacity: it mixes toward whatever is behind it, so the same move
//! reads on a dark or a light background. Timings are the study's measurements.
use super::fields::Input;
use super::kit::{
    Curve, DRIFT, FADE, box_of, center_of, entering, hide, leaving, motion, scaled_about, span,
    with,
};
use super::runner::{Behavior, Ctx, Finish, Part, refuse};
use super::text::{lay_out, plain_layer, resized, typed_layer};
use crate::BlocksError;
use crate::formats::{RectBox, safe_area};
use crate::scene::build::{TextSpec, read_seconds, text_layer};
use crate::scene::values::{Fields, Object, create_layer, round, whole};
use kino_schema::LayerType;
use kino_text::parse_counter_text;
use serde_json::{Value, json};

// expo-out and quart-out (study: "Easing names").
const EXPO_OUT: Curve = Curve::Bezier([0.16, 1.0, 0.3, 1.0]);
const QUART_OUT: [f64; 4] = [0.25, 1.0, 0.5, 1.0];

fn read_time(text: &str) -> f64 {
    read_seconds(text).max(20.0 / 30.0)
}

/// Where a move's animation goes: one of its own parts, or your layer under a role.
#[derive(Clone, Copy)]
enum Target<'a> {
    Made(Part),
    Yours(&'a Object, &'static str),
}

fn put(ctx: &mut Ctx, target: Target, key: &str, animation: Object) {
    match target {
        Target::Made(part) => ctx.animate(part, key, animation),
        Target::Yours(layer, role) => ctx.animate_layer(layer, role, key, animation),
    }
}

struct Write {
    words: bool,
    start: f64,
    every: f64,
    gray: f64,
    darken: f64,
    full: f64,
}

/// A text written on unit by unit (words or letters): each unit shows at `gray` opacity at its
/// turn, `every` seconds apart, then darkens to full in `darken` seconds. Returns when the last
/// unit is full.
fn write_on(ctx: &mut Ctx, target: Target, text: &str, write: Write) -> f64 {
    let unit = if write.words { "words" } else { "letters" };
    let shared = |animation: Object| {
        with(
            with(with(animation, "unit", unit), "stagger", write.every),
            "order",
            "forward",
        )
    };
    let gray = round(write.gray * write.full);
    let arrive = entering(
        "Arrive gray",
        span(write.start, 0.03),
        FADE,
        json!({ "opacity": 0 }),
        json!({ "opacity": gray }),
    );
    put(ctx, target, "arrive", shared(arrive));
    let ink = motion(
        "Darken",
        span(write.start + 0.03, write.darken),
        Curve::Bezier(QUART_OUT),
        json!({ "opacity": gray }),
        json!({ "opacity": write.full }),
    );
    put(ctx, target, "ink", shared(ink));
    let count = if write.words {
        text.split_whitespace().count()
    } else {
        text.chars()
            .filter(|character| !character.is_whitespace())
            .count()
    };
    round(write.start + 0.03 + write.every * count.saturating_sub(1) as f64 + write.darken)
}

/// A slow push (up to 3% bigger) on `layers` together, about the middle of their boxes, from
/// `from` to `until`: the study's holds always drift (1 to 3% a second), so a held title never
/// reads as a slide.
fn hold_push(ctx: &mut Ctx, layers: &[(Target, &Object)], from: f64, until: f64) {
    if ctx.reduced || until - from < 0.4 {
        return;
    }
    let boxes: Vec<RectBox> = layers.iter().map(|(_, layer)| box_of(layer)).collect();
    let left = boxes
        .iter()
        .map(|area| area.x)
        .fold(f64::INFINITY, f64::min);
    let top = boxes
        .iter()
        .map(|area| area.y)
        .fold(f64::INFINITY, f64::min);
    let right = boxes
        .iter()
        .map(|area| area.x + area.width)
        .fold(f64::NEG_INFINITY, f64::max);
    let bottom = boxes
        .iter()
        .map(|area| area.y + area.height)
        .fold(f64::NEG_INFINITY, f64::max);
    let pivot = center_of(RectBox::new(left, top, right - left, bottom - top));
    let grow = round(1.0 + (0.015 * (until - from)).min(0.03));
    for ((target, layer), area) in layers.iter().zip(boxes) {
        let pushed = scaled_about(area, pivot, grow);
        let (sx, sy) = scales(layer);
        let push = motion(
            "Slow push",
            span(from, round(until - from)),
            DRIFT,
            json!({ "x": area.x, "y": area.y, "scaleX": sx, "scaleY": sy }),
            json!({ "x": pushed.x, "y": pushed.y, "scaleX": round_4(grow * sx),
                "scaleY": round_4(grow * sy) }),
        );
        put(ctx, *target, "push", push);
    }
}

fn round_4(value: f64) -> f64 {
    crate::scene::values::round_to(value, 4)
}

fn scales(layer: &Object) -> (f64, f64) {
    let read = |key: &str| layer.get(key).and_then(Value::as_f64).unwrap_or(1.0);
    (read("scaleX"), read("scaleY"))
}

/// Your own text layer for a move's field (it keeps its font, size, color and place), resized
/// to its text, beside the layer itself.
fn your_text<'a>(
    ctx: &mut Ctx<'a>,
    id: &str,
    field: &str,
) -> Result<(&'a Object, Object), BlocksError> {
    let own = ctx.layer(id, field)?;
    if own.string("type") != "text" {
        return ctx.refuse(format!(
            "{field}: {} is a {}; give a text layer.",
            own.string("id"),
            own.string("type")
        ));
    }
    let typed = resized(&typed_layer(own)?, ctx.fonts);
    Ok((own, plain_layer(&typed)))
}

/// The widths of `layer`'s lines as laid out at its width.
fn line_widths(ctx: &Ctx, layer: &Object) -> Result<Vec<f64>, BlocksError> {
    let mut probe = layer.clone();
    probe.put("id", "probe");
    probe.put("name", "probe");
    let layout = lay_out(&typed_layer(&probe)?, ctx.fonts)?;
    Ok(layout.lines.iter().map(|line| line.width).collect())
}

/// The exit at `end`: dim to 20%, or fade out and hide; none for "stay".
fn exit_of(input: &Object) -> Option<bool> {
    match input.text("exit") {
        Some("dim") => Some(true),
        Some("fade") => Some(false),
        _ => None,
    }
}

fn leave(ctx: &mut Ctx, target: Target, dim: bool, end: f64, full: f64) {
    let at = span(end - 0.3, 0.3);
    if dim {
        let dims = motion(
            "Dim",
            at,
            FADE,
            json!({ "opacity": full }),
            json!({ "opacity": round(0.2 * full) }),
        );
        put(ctx, target, "dim", dims);
    } else {
        let out = leaving(
            "Fade out",
            at,
            FADE,
            json!({ "opacity": full }),
            json!({ "opacity": 0 }),
        );
        put(ctx, target, "out", out);
        put(ctx, target, "hide", hide(end));
    }
}

// ---- headline-write ---------------------------------------------------------------------------
// The headline: a word every 0.25 s (4 a second), each from 40% to full in 0.2 s. A label
// stacked over a headline reads as a template, so the retired kicker is left out.
const WORD_EVERY: f64 = 0.25;
const WORD_GRAY: f64 = 0.4;
const WORD_DARKEN: f64 = 0.2;
const KICKER_NOTE: &str =
    "kicker left out: a small label stacked over a headline reads as a template";

fn words_at(start: f64, full: f64) -> Write {
    Write {
        words: true,
        start,
        every: WORD_EVERY,
        gray: WORD_GRAY,
        darken: WORD_DARKEN,
        full,
    }
}

pub const HEADLINE_WRITE: Behavior = Behavior::new(headline_write);

fn headline_write(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    if input.has("kicker") {
        ctx.note(KICKER_NOTE);
    }
    let exit = exit_of(input);
    let exit_for = if exit.is_some() { 0.3 } else { 0.0 };
    if let Some(id) = input.text("layer") {
        // On your text layer: the same write-on, hold and exit, on it as it is.
        let (own, layer) = your_text(ctx, id, "layer")?;
        let full = layer.get("opacity").and_then(Value::as_f64).unwrap_or(1.0);
        let target = Target::Yours(own, "layer");
        let text = layer.string("text");
        let written = write_on(ctx, target, text, words_at(ctx.start, full));
        let end = round(ctx.end.max(written + read_time(text).max(0.8) + exit_for));
        hold_push(ctx, &[(target, &layer)], written, end - exit_for);
        if let Some(dim) = exit {
            leave(ctx, target, dim, end, full);
        }
        return Ok(Finish::at(end));
    }
    let headline = input.string("headline");
    let frame = ctx.frame;
    let safe = safe_area(frame.width, frame.height);
    let width = whole(safe.width * if frame.portrait() { 1.0 } else { 0.8 });
    let area = RectBox::new(
        whole(frame.width / 2.0 - width / 2.0),
        safe.y,
        width,
        safe.height,
    );
    // Sized to the reference frames: the headline's capitals about 5% of the frame's height (a
    // 7.5% font size).
    let mut spec = TextSpec::new("headline", headline, "headline", "h2", area);
    spec.size = Some(whole((frame.height * 0.075).min(frame.width * 0.085)));
    spec.align = "center";
    spec.face = Some("body");
    spec.max_lines = 2;
    spec.weight = (!ctx.brand_fonts).then_some(600.0);
    let mut line = text_layer(ctx, spec)?;
    let top = whole(frame.height / 2.0 - line.number("height") / 2.0);
    line.put("y", top);
    line.put("name", headline);
    // Two lines of about the same length, never one long line and a lone word under it: the
    // narrowest width that still takes two lines.
    if line_widths(ctx, &line)?.len() == 2 {
        let (mut low, mut high) = ((line.number("width") / 2.0).ceil(), line.number("width"));
        while high - low > 2.0 {
            let middle = whole((low + high) / 2.0);
            let mut narrow = line.clone();
            narrow.put("width", middle);
            if line_widths(ctx, &narrow)?.len() > 2 {
                low = middle;
            } else {
                high = middle;
            }
        }
        let balanced = area
            .width
            .min(high + (line.number("fontSize") * 0.2).ceil());
        line.put("width", balanced);
        line.put("x", whole(frame.width / 2.0 - balanced / 2.0));
    }
    let made = ctx.add("headline", line.clone());
    let target = Target::Made(made);
    let written = write_on(ctx, target, headline, words_at(ctx.start, 1.0));
    let end = round(
        ctx.end
            .max(written + read_time(headline).max(0.8) + exit_for),
    );
    hold_push(ctx, &[(target, &line)], written, end - exit_for);
    if let Some(dim) = exit {
        leave(ctx, target, dim, end, 1.0);
    }
    Ok(Finish::at(end))
}

// ---- logo-settle ------------------------------------------------------------------------------
const LOGO_FROM: f64 = 2.6;
const LOGO_SETTLE: f64 = 0.45;
const LETTER_EVERY: f64 = 0.06;
const LETTER_GRAY: f64 = 0.35;
const LETTER_DARKEN: f64 = 0.1;

pub const LOGO_SETTLE_MOVE: Behavior = Behavior::new(logo_settle);

fn logo_settle(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let given = match input.text("logo") {
        Some(id) => Some(ctx.layer(id, "logo")?),
        None => None,
    };
    let picture = match (given, input.text("picture")) {
        (Some(_), _) => None,
        (None, Some(name)) => Some(ctx.picture(name)?),
        (None, None) => ctx.logo.as_ref().and_then(|logo| logo.media.clone()),
    };
    if given.is_none() && picture.is_none() {
        return refuse("logo-settle needs logo (your mark layer), picture (an uploaded picture), or a brand with a logo picture.".to_string());
    }
    let name = input
        .text("wordmark")
        .map(str::to_string)
        .or_else(|| ctx.logo.as_ref().and_then(|logo| logo.text.clone()));
    let frame = ctx.frame;
    // The mark about 15% of the frame's height (a wide frame) and the name about as tall.
    let (mark_width, mark_height) = match (given, &picture) {
        (Some(layer), _) => (layer.number("width"), layer.number("height")),
        (None, Some(picture)) => {
            let height = whole((frame.height * 0.15).min(frame.width * 0.13));
            (whole(height * picture.width / picture.height), height)
        }
        (None, None) => unreachable!("refused above"),
    };
    let gap = whole(mark_height * 0.22);
    let label = match &name {
        Some(name) => {
            let area = RectBox::new(0.0, 0.0, frame.width * 4.0, frame.height);
            let mut spec = TextSpec::new("name", name, "logo", "h2", area);
            spec.size = Some(whole(mark_height * 0.85));
            spec.face = Some("display");
            spec.max_lines = 1;
            Some(text_layer(ctx, spec)?)
        }
        None => None,
    };
    let lockup_width = mark_width
        + label
            .as_ref()
            .map_or(0.0, |label| gap + label.number("width"));
    // The lockup is centered in the frame; your own mark stays where it is.
    let mark: Object = match (given, &picture) {
        (Some(layer), _) => layer.clone(),
        (None, Some(picture)) => create_layer(
            LayerType::Image,
            json!({ "name": "Logo", "src": picture.src,
                "x": whole(frame.width / 2.0 - lockup_width / 2.0),
                "y": whole(frame.height / 2.0 - mark_height / 2.0),
                "width": mark_width, "height": mark_height, "role": "logo" }),
        ),
        (None, None) => unreachable!("refused above"),
    };
    let target = match given {
        Some(layer) => Target::Yours(layer, "logo"),
        None => Target::Made(ctx.add("mark", mark.clone())),
    };
    // The mark lands centered on its own, then the lockup slides left as the name types on (made
    // mark only; your own mark keeps its place).
    let (mark_x, mark_y) = (mark.number("x"), mark.number("y"));
    let shift = if given.is_some() || label.is_none() {
        0.0
    } else {
        whole(frame.width / 2.0 - (mark_x + mark_width / 2.0))
    };
    let (sx, sy) = scales(&mark);
    let start = ctx.start;
    let reduced = ctx.reduced;
    let fade_for = if reduced { 0.3 } else { 0.1 };
    let fade = entering(
        "Fade in",
        span(start, fade_for),
        FADE,
        json!({ "opacity": 0 }),
        json!({ "opacity": 1 }),
    );
    put(ctx, target, "in", fade);
    if !reduced {
        let land = entering(
            "Land",
            span(start, LOGO_SETTLE),
            EXPO_OUT,
            json!({ "scaleX": LOGO_FROM * sx, "scaleY": LOGO_FROM * sy, "x": mark_x + shift }),
            json!({ "scaleX": sx, "scaleY": sy, "x": mark_x + shift }),
        );
        put(ctx, target, "land", land);
    }
    let mut done = round(start + if reduced { 0.3 } else { LOGO_SETTLE });
    let mut typed: Option<(Part, Object)> = None;
    if let (Some(mut label), Some(name)) = (label, &name) {
        let type_at = round(start + LOGO_SETTLE + 0.1);
        let label_y = whole(mark_y + mark_height / 2.0 - label.number("height") / 2.0);
        label.put("x", mark_x + mark_width + gap);
        label.put("y", label_y);
        label.put("fill", ctx.style.paint("text"));
        label.put("name", name.as_str());
        let part = ctx.add("name", label.clone());
        let letters = Write {
            words: false,
            start: type_at,
            every: LETTER_EVERY,
            gray: LETTER_GRAY,
            darken: LETTER_DARKEN,
            full: 1.0,
        };
        done = write_on(ctx, Target::Made(part), name, letters);
        if shift != 0.0 && !reduced {
            let slide = span(type_at, round(done - type_at));
            let center = motion(
                "Stay centered",
                slide,
                DRIFT,
                json!({ "x": mark_x + shift }),
                json!({ "x": mark_x }),
            );
            put(ctx, target, "center", center);
            let label_x = label.number("x");
            let follow = entering(
                "Stay centered",
                slide,
                DRIFT,
                json!({ "x": label_x + shift }),
                json!({ "x": label_x }),
            );
            ctx.animate(part, "center", follow);
        }
        typed = Some((part, label));
    }
    let mut end = round(
        ctx.end
            .max(done + read_time(name.as_deref().unwrap_or("")).max(0.8)),
    );
    let mut lockup: Vec<(Target, &Object)> = vec![(target, &mark)];
    if let Some((part, label)) = &typed {
        lockup.push((Target::Made(*part), label));
    }
    let header = input.get("header") == Some(&Value::Bool(true));
    if !header && given.is_none() {
        hold_push(ctx, &lockup, done, end);
    }
    if header {
        // Shrink to 40% about the lockup's middle and rise 12% of the frame: a header.
        let at = round(done + 0.5);
        let pivot = center_of(RectBox::new(mark_x, mark_y, lockup_width, mark_height));
        let rise = whole(frame.height * 0.12);
        for (target, layer) in lockup {
            let small = scaled_about(box_of(layer), pivot, 0.4);
            let (sx, sy) = scales(layer);
            let become_header = motion(
                "Become a header",
                span(at, 0.6),
                EXPO_OUT,
                json!({ "x": layer.number("x"), "y": layer.number("y"), "scaleX": sx, "scaleY": sy }),
                json!({ "x": small.x, "y": small.y - rise, "scaleX": 0.4 * sx, "scaleY": 0.4 * sy }),
            );
            put(ctx, target, "header", become_header);
        }
        end = round(ctx.end.max(at + 0.6 + 0.3));
    }
    Ok(Finish::at(end))
}

// ---- count-up ---------------------------------------------------------------------------------
const COUNT_SECONDS: f64 = 1.0;

/// The digits after the first decimal point that sits between digits ("1.25M" has 2).
fn decimals(text: &str) -> i32 {
    let chars: Vec<char> = text.chars().collect();
    for (index, character) in chars.iter().enumerate() {
        if *character == '.'
            && index > 0
            && chars[index - 1].is_ascii_digit()
            && chars.get(index + 1).is_some_and(char::is_ascii_digit)
        {
            let after = chars[index + 1..].iter().take_while(|c| c.is_ascii_digit());
            return after.count() as i32;
        }
    }
    0
}

fn counter(ctx: &Ctx, input: &Object, to: f64, text: &str) -> Object {
    let seconds = input.amount("count").unwrap_or(COUNT_SECONDS);
    let step = 10f64.powi(-decimals(text));
    crate::scene::values::object(json!({
        "name": "Count up", "kind": "counter", "start": round(ctx.start),
        "duration": round(seconds), "easing": QUART_OUT,
        "from": input.amount("from").unwrap_or(0.0), "to": to, "step": step,
        "out": null, "in": null,
    }))
}

pub const COUNT_UP: Behavior = Behavior::new(count_up);

fn count_up(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    if let Some(id) = input.text("layer") {
        return count_on(ctx, input, id);
    }
    let value = input.string("value");
    let Some(parsed) = parse_counter_text(value) else {
        return refuse(format!(
            "count-up: value \"{value}\" has no number in it; give one such as 98%, $1.2M or 3x."
        ));
    };
    let frame = ctx.frame;
    let safe = safe_area(frame.width, frame.height);
    let area = RectBox::new(safe.x, safe.y, safe.width, safe.height);
    // The number 14% of the frame's height (the study's 8 to 15%), the label 5%.
    let mut spec = TextSpec::new("number", value, "headline", "display", area);
    spec.size = Some(whole((frame.height * 0.14).min(frame.width * 0.18)));
    spec.align = "center";
    spec.color = "accent";
    spec.max_lines = 1;
    let number = text_layer(ctx, spec)?;
    let label_text = input.text("label");
    let label = match label_text {
        Some(text) => {
            let mut spec = TextSpec::new("label", text, "body", "body", area);
            spec.size = Some(whole((frame.height * 0.05).min(frame.width * 0.06)));
            spec.align = "center";
            spec.face = Some("body");
            spec.max_lines = 2;
            Some(text_layer(ctx, spec)?)
        }
        None => None,
    };
    let gap = label
        .as_ref()
        .map_or(0.0, |label| whole(label.number("fontSize") * 0.2));
    let below = label
        .as_ref()
        .map_or(0.0, |label| gap + label.number("height"));
    let top = whole(frame.height / 2.0 - (number.number("height") + below) / 2.0);
    // Left-aligned where the final number is centered, so a shorter number early in the count
    // never shifts the place the digits grow from.
    let mut made = number.clone();
    made.put("y", top);
    made.put("tabularNumbers", true);
    made.put("textAlign", "left");
    made.put("name", value);
    let mut wide = made.clone();
    wide.put("width", frame.width * 4.0);
    let inked = line_widths(ctx, &wide)?
        .first()
        .copied()
        .unwrap_or(made.number("width"));
    made.put("width", (inked + made.number("fontSize") * 0.3).ceil());
    made.put("x", whole(frame.width / 2.0 - inked / 2.0));
    let seconds = input.amount("count").unwrap_or(COUNT_SECONDS);
    let part = ctx.add("number", made.clone());
    let fade = entering(
        "Fade in",
        span(ctx.start, 0.12),
        FADE,
        json!({ "opacity": 0 }),
        json!({ "opacity": 1 }),
    );
    ctx.animate(part, "in", fade);
    let count = counter(ctx, input, parsed.value, value);
    ctx.animate(part, "count", count);
    let mut done = round(ctx.start + seconds);
    let mut parts = vec![(Target::Made(part), made)];
    if let (Some(mut label), Some(text)) = (label, label_text) {
        label.put("y", top + number.number("height") + gap);
        label.put("name", text);
        let words = ctx.add("label", label.clone());
        done = write_on(
            ctx,
            Target::Made(words),
            text,
            words_at(round(ctx.start + seconds + 0.2), 1.0),
        );
        parts.push((Target::Made(words), label));
    }
    let read = format!("{value} {}", label_text.unwrap_or(""));
    let end = round(ctx.end.max(done + read_time(&read).max(0.8)));
    let pushed: Vec<(Target, &Object)> = parts
        .iter()
        .map(|(target, layer)| (*target, layer))
        .collect();
    hold_push(ctx, &pushed, done, end);
    Ok(Finish::at(end))
}

/// count-up on your text layer: it counts to its own text; a label (if given) writes on under
/// it, centered on it, in the move's own body style.
fn count_on(ctx: &mut Ctx, input: &Object, id: &str) -> Result<Finish, BlocksError> {
    let (own, layer) = your_text(ctx, id, "layer")?;
    let text = layer.string("text");
    let Some(parsed) = parse_counter_text(text) else {
        return refuse(format!(
            "count-up layer: {} reads \"{text}\", with no number in it; its text is the stat, such as 98%.",
            own.string("id")
        ));
    };
    let seconds = input.amount("count").unwrap_or(COUNT_SECONDS);
    let full = layer.get("opacity").and_then(Value::as_f64).unwrap_or(1.0);
    let target = Target::Yours(own, "layer");
    let fade = entering(
        "Fade in",
        span(ctx.start, 0.12),
        FADE,
        json!({ "opacity": 0 }),
        json!({ "opacity": full }),
    );
    put(ctx, target, "in", fade);
    let count = counter(ctx, input, parsed.value, text);
    put(ctx, target, "count", count);
    if layer.get("tabularNumbers") != Some(&Value::Bool(true)) {
        ctx.note(format!(
            "{} has no tabularNumbers: its digits may shift while it counts (set tabularNumbers true on it)",
            own.string("id")
        ));
    }
    let mut done = round(ctx.start + seconds);
    let mut parts = vec![(target, layer.clone())];
    let label_text = input.text("label");
    if let Some(words_text) = label_text {
        let frame = ctx.frame;
        let size = whole(
            (frame.height * 0.05)
                .min(frame.width * 0.06)
                .min(layer.number("fontSize") * 0.4),
        );
        let area = RectBox::new(
            0.0,
            0.0,
            layer.number("width").max(size * 12.0),
            frame.height,
        );
        let mut spec = TextSpec::new("label", words_text, "body", "body", area);
        spec.size = Some(size);
        spec.align = "center";
        spec.face = Some("body");
        spec.max_lines = 2;
        let mut label = text_layer(ctx, spec)?;
        let label_x =
            whole(layer.number("x") + layer.number("width") / 2.0 - label.number("width") / 2.0);
        let label_y =
            whole(layer.number("y") + layer.number("height") + label.number("fontSize") * 0.2);
        label.put("x", label_x);
        label.put("y", label_y);
        label.put("name", words_text);
        let words = ctx.add("label", label.clone());
        done = write_on(
            ctx,
            Target::Made(words),
            words_text,
            words_at(round(ctx.start + seconds + 0.2), 1.0),
        );
        parts.push((Target::Made(words), label));
    }
    let read = format!("{text} {}", label_text.unwrap_or(""));
    let end = round(ctx.end.max(done + read_time(&read).max(0.8)));
    let pushed: Vec<(Target, &Object)> = parts
        .iter()
        .map(|(target, layer)| (*target, layer))
        .collect();
    hold_push(ctx, &pushed, done, end);
    Ok(Finish::at(end))
}
