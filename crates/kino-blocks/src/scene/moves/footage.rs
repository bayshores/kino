//! Moves for footage edits: perceive-insert (when the product says what it sees, the edit cuts to
//! that detail of the footage, then back) and voice-type (a key spoken line set big, word by word
//! as it is said, the way trailers set one line). Neither is dealt: an agent names them when the
//! idea calls for them.
use super::fields::Input;
use super::kit::{
    ACCELERATE, ARRIVE, FADE, SETTLE, effect, entering, hide, motion, show, span, with,
};
use super::runner::{Behavior, Ctx, Finish, Place, refuse};
use super::text::{lay_out, plain_layer, resized, typed_layer};
use crate::BlocksError;
use crate::formats::{RectBox, safe_area};
use crate::scene::build::{TextSpec, text_layer};
use crate::scene::style::Frame;
use crate::scene::values::{Fields, Object, create_layer, round, round_to, whole};
use kino_schema::LayerType;
use kino_text::{TextUnitMode, text_units};
use serde_json::{Value, json};

// ---- perceive-insert --------------------------------------------------------------------------
// The voice names a thing and the edit hard-cuts to a tight shot of it, no frame, no label, then
// hard-cuts back. Here the tight shot is a region of the footage, so it is kept short (a crop is
// softer than a real close-up): 1 s by default, 0.6 to 1.4 s. "push" gets there by a fast push
// from the wide shot (0.24 s, fast then soft) instead of a cut, as a phone camera snapping to a
// detail.
const INSERT_DEFAULT: f64 = 1.0;
const INSERT_RANGE: [f64; 2] = [0.6, 1.4];
const PUSH_SECONDS: f64 = 0.24;
/// Past this zoom 1080p footage looks soft; the region grows to keep it.
const MOST_ZOOM: f64 = 3.2;
/// A subject box is used when it was marked within this many seconds of the insert.
const BOX_NEAR: f64 = 4.0;
/// The soft_upscale gate: screen pixels for each pixel of the file.
const UPSCALE_GATE: f64 = 2.0;

struct Inset {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    zoom: f64,
}

/// The insert's box: `area` (the clip on screen) scaled so `region` (% of it) fills the frame.
fn insert_box(area: RectBox, region: [f64; 4], frame: Frame, most: f64) -> Inset {
    let [rx, ry, rw, rh] = region;
    let width = (rw / 100.0) * area.width;
    let height = (rh / 100.0) * area.height;
    let zoom = most.min((frame.width / width).max(frame.height / height));
    let center = (
        area.x + ((rx + rw / 2.0) / 100.0) * area.width,
        area.y + ((ry + rh / 2.0) / 100.0) * area.height,
    );
    let out = (area.width * zoom, area.height * zoom);
    // The region's center goes to the frame's center, kept so the clip still covers the frame.
    let mut x = frame.width / 2.0 - (center.0 - area.x) * zoom;
    let mut y = frame.height / 2.0 - (center.1 - area.y) * zoom;
    if out.0 >= frame.width {
        x = (frame.width - out.0).max(x).min(0.0);
    }
    if out.1 >= frame.height {
        y = (frame.height - out.1).max(y).min(0.0);
    }
    Inset {
        x: round_to(x, 1),
        y: round_to(y, 1),
        width: round_to(out.0, 1),
        height: round_to(out.1, 1),
        zoom: round_to(zoom, 2),
    }
}

fn number_or(layer: &Object, key: &str, fallback: f64) -> f64 {
    layer.get(key).and_then(Value::as_f64).unwrap_or(fallback)
}

/// The file second a clip shows at scene time `time`.
fn file_second(layer: &Object, time: f64) -> f64 {
    number_or(layer, "mediaOffset", 0.0)
        + (time - number_or(layer, "mediaStart", 0.0)) * number_or(layer, "mediaSpeed", 1.0)
}

fn four(value: &Value) -> Option<[f64; 4]> {
    let list = value.as_array()?;
    if list.len() != 4 {
        return None;
    }
    let mut out = [0.0; 4];
    for (slot, item) in out.iter_mut().zip(list) {
        *slot = item.as_f64()?;
    }
    Some(out)
}

/// The subject box marked on the clip nearest `second`, when one is within BOX_NEAR.
fn nearest_box(layer: &Object, second: f64) -> Option<[f64; 4]> {
    let set = layer.get("subjectBoxes")?;
    if set.get("src").and_then(Value::as_str) != Some(layer.string("src")) {
        return None;
    }
    let boxes = set.get("boxes")?.as_array()?;
    let away = |entry: &Value| (entry["at"].as_f64().unwrap_or(f64::NAN) - second).abs();
    let mut best = boxes.first()?;
    for entry in boxes {
        if away(entry) < away(best) {
            best = entry;
        }
    }
    if away(best) <= BOX_NEAR {
        four(&best["box"])
    } else {
        None
    }
}

/// A clip's box when it is not on screen: the frame, at the file's shape when the layer has one.
fn fit(layer: &Object, frame: Frame) -> (f64, f64) {
    let (width, height) = (layer.number("width"), layer.number("height"));
    let aspect = if width > 0.0 && height > 0.0 {
        width / height
    } else {
        frame.width / frame.height
    };
    let wide = frame.width.max(frame.height * aspect);
    (wide, wide / aspect)
}

fn layer_type(name: &str) -> Result<LayerType, BlocksError> {
    serde_json::from_value(json!(name))
        .map_err(|_| BlocksError::Recipe(format!("unknown layer type {name}")))
}

pub const PERCEIVE_INSERT: Behavior = Behavior::new(perceive_insert);

fn perceive_insert(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let dur = ctx.dur.unwrap_or(INSERT_DEFAULT);
    if dur > INSERT_RANGE[1] {
        return ctx.refuse(format!(
            "lasts {} to {} s; give dur in that range (a longer detail is its own shot).",
            INSERT_RANGE[0], INSERT_RANGE[1]
        ));
    }
    let base = ctx.layer(input.string("layer"), "layer")?;
    let from = match input.text("of") {
        Some(id) => ctx.layer(id, "of")?,
        None => base,
    };
    if ![base, from]
        .iter()
        .all(|layer| matches!(layer.string("type"), "video" | "image"))
    {
        return refuse(
            "perceive-insert: layer and of must be video (or picture) layers.".to_string(),
        );
    }
    let same = from.string("id") == base.string("id");
    let video = from.string("type") == "video";
    let start = ctx.start;
    let end = round(start + dur);
    let begins = number_or(from, "mediaStart", 0.0);
    let length = number_or(from, "mediaDuration", 0.0);
    let playing = !video || (start >= begins && (length <= 0.0 || start < begins + length));
    if same && !playing {
        return refuse(format!(
            "perceive-insert: {} does not play at {start} s.",
            base.string("id")
        ));
    }
    let second = round(if playing {
        file_second(from, start)
    } else {
        number_or(from, "mediaOffset", 0.0)
    });
    let region = match input.get("region").and_then(four) {
        Some(region) => Some(region),
        None => nearest_box(from, second),
    };
    let Some(region) = region else {
        return refuse("perceive-insert: give region [x, y, width, height] in % of the clip, or mark its subject first (mark_subject; look {mode:\"source\"} shows the grid).".to_string());
    };
    let wide = ctx.box_at(base.string("id"), start)?;
    let frame = ctx.frame;
    let area = if same {
        wide
    } else {
        let (width, height) = fit(from, frame);
        RectBox::new(0.0, 0.0, width, height)
    };
    // Never past the soft_upscale gate: at most 1.9 screen pixels for each pixel of the file.
    let file = ctx.facts.sizes.get(from.string("src")).copied();
    let most = match file {
        Some((fw, fh)) => UPSCALE_GATE * 0.95 * (fw / area.width).min(fh / area.height),
        None => MOST_ZOOM,
    }
    .clamp(1.0, MOST_ZOOM);
    let target = insert_box(area, region, frame, most);
    if target.zoom >= most - 0.01 {
        let sharper = match file {
            Some((fw, fh)) => {
                // The file's pixels across the frame at the held zoom.
                let across = whole(frame.width / (target.width / fw).min(target.height / fh));
                format!(
                    "; a sharper file allows a tighter detail; {across} of its {fw} px across the {} px frame there",
                    frame.width
                )
            }
            None => String::new(),
        };
        ctx.note(format!(
            "perceive-insert zoom held at {}x so the footage stays sharp (the region shows more around it{sharper})",
            round_to(most, 2)
        ));
    }
    // The same footage, muted, from this moment of the file, shown only for the insert.
    let mut media = from.clone();
    for key in ["id", "name", "animations", "subjectBoxes", "move", "recipe"] {
        media.remove(key);
    }
    media.extend(
        json!({ "x": target.x, "y": target.y, "width": target.width, "height": target.height,
            "opacity": 1, "rotation": 0, "scaleX": 1, "scaleY": 1 })
        .as_object()
        .cloned()
        .unwrap_or_default(),
    );
    if video {
        // The detail is the clip's subject, so the framing checks read the crop as chosen.
        media.put("mediaStart", start);
        media.put("mediaOffset", second);
        media.put("mediaDuration", round(dur + 0.04));
        media.put("volume", 0);
        media.put(
            "subjectBoxes",
            json!({ "src": from.string("src"), "boxes": [{ "at": second, "box": region, "by": "agent" }] }),
        );
    }
    let shot = ctx.add(
        "shot",
        create_layer(layer_type(from.string("type"))?, Value::Object(media)),
    );
    let push = input.text("entry") == Some("push") && !ctx.reduced && same;
    if push {
        let push_in = motion(
            "Push in",
            span(start, PUSH_SECONDS),
            SETTLE,
            json!({ "x": wide.x, "y": wide.y, "width": wide.width, "height": wide.height }),
            json!({ "x": target.x, "y": target.y, "width": target.width, "height": target.height }),
        );
        ctx.animate(shot, "push", push_in);
        // A zoom blur on the fast part of the push, so it does not judder.
        let center_x = round((region[0] + region[2] / 2.0) / 100.0);
        let center_y = round((region[1] + region[3] / 2.0) / 100.0);
        let blur = effect(
            "Zoom blur",
            "zoom-blur",
            span(start, round(PUSH_SECONDS * 0.3)),
            ACCELERATE,
            json!({ "amount": 0 }),
            json!({ "amount": 0.35, "centerX": center_x, "centerY": center_y }),
        );
        ctx.animate(shot, "blur", blur);
        let unblur = effect(
            "Zoom blur ends",
            "zoom-blur",
            span(round(start + PUSH_SECONDS * 0.3), round(PUSH_SECONDS * 0.7)),
            SETTLE,
            json!({ "amount": 0.35 }),
            json!({ "amount": 0, "centerX": center_x, "centerY": center_y }),
        );
        ctx.animate(shot, "unblur", unblur);
    }
    if start > 0.0 {
        ctx.animate(shot, "show", show(start));
    }
    ctx.animate(shot, "hide", hide(end));
    if let Some(label) = input.text("label") {
        let safe = safe_area(frame.width, frame.height);
        let size = whole((frame.height * 0.034).min(frame.width * 0.034));
        let area = RectBox::new(safe.x, safe.y, safe.width * 0.6, size * 2.0);
        let mut spec = TextSpec::new("label", label, "label", "body", area);
        spec.size = Some(size);
        spec.weight = Some(500.0);
        spec.max_lines = 1;
        spec.uppercase = true;
        let mut text = text_layer(ctx, spec)?;
        text.put("letterSpacing", round_to(size * 0.12, 1));
        let text_y = whole(safe.y + safe.height - text.number("height"));
        text.put("y", text_y);
        let (text_x, text_w, text_h) = (
            text.number("x"),
            text.number("width"),
            text.number("height"),
        );
        let words = ctx.add("label", text);
        // A dark chip keeps the thin label readable on bright footage.
        let pad = whole(size * 0.45);
        let words_id = ctx.id_of(words);
        let chip = ctx.add_at(
            "chip",
            create_layer(
                LayerType::Rectangle,
                json!({ "x": text_x - pad, "y": text_y - pad * 0.6, "width": text_w + pad * 2.0,
                    "height": text_h + pad * 1.2, "fill": "#000000B8", "radius": whole(size * 0.2),
                    "role": "decor", "allowOverlap": true }),
            ),
            Place::Below(words_id),
            None,
        );
        let label_at = round(start + if push { PUSH_SECONDS } else { 0.08 });
        for part in [chip, words] {
            ctx.animate(part, "show", show(label_at));
            ctx.animate(part, "hide", hide(end));
        }
    }
    Ok(Finish::at(end))
}

// ---- voice-type -------------------------------------------------------------------------------
// A trailer setting its key line: each word cuts on as it is said, building the line in place
// (centered, up to 3 lines), the last word held and, by default on a plate, in the accent color.
const VOICE_HOLD: f64 = 0.8;
const WORD_IN: f64 = 0.12;

struct Said {
    text: String,
    at: f64,
    end: Option<f64>,
}

struct Item {
    index: usize,
    layer: Object,
    space: f64,
}

struct Row {
    items: Vec<Item>,
    width: f64,
}

/// Each word as its own text layer at `size`, flowed into centered lines that fit `room`.
fn lay_words(ctx: &Ctx, words: &[Said], size: f64, room: f64) -> Result<Vec<Row>, BlocksError> {
    let mut lines = Vec::new();
    let mut line = Row {
        items: Vec::new(),
        width: 0.0,
    };
    for (index, entry) in words.iter().enumerate() {
        let part = format!("w{}", index + 1);
        let area = RectBox::new(0.0, 0.0, ctx.frame.width * 2.0, size * 2.0);
        let mut spec = TextSpec::new(&part, &entry.text, "headline", "display", area);
        spec.size = Some(size);
        spec.weight = Some(700.0);
        spec.max_lines = 1;
        spec.line_height = Some(1.05);
        spec.name = Some(&entry.text);
        let mut layer = text_layer(ctx, spec)?;
        let mut probe = layer.clone();
        probe.put("id", "probe");
        probe.put("name", "probe");
        let layout = lay_out(&typed_layer(&probe)?, ctx.fonts)?;
        let drawn = layout
            .lines
            .iter()
            .map(|item| item.width)
            .fold(f64::NEG_INFINITY, f64::max)
            .ceil();
        let width = drawn + (size * 0.06).ceil();
        layer.put("width", width);
        let space = whole(size * 0.26);
        if !line.items.is_empty() && line.width + space + width > room {
            lines.push(std::mem::replace(
                &mut line,
                Row {
                    items: Vec::new(),
                    width: 0.0,
                },
            ));
        }
        if let Some(previous) = line.items.last_mut() {
            previous.space = space;
        }
        line.width += if line.items.is_empty() { 0.0 } else { space } + width;
        line.items.push(Item {
            index,
            layer,
            space: 0.0,
        });
    }
    lines.push(line);
    Ok(lines)
}

/// The shade (over footage) or plate behind the line, shown from just before its first word.
fn back_of(
    ctx: &mut Ctx,
    area: RectBox,
    size: f64,
    plate: bool,
    place: Place,
    first: f64,
    end: f64,
) {
    let mut fields = json!({ "x": area.x, "y": area.y, "width": area.width, "height": area.height,
        "fill": if plate { ctx.style.paint("bg") } else { "#000000A6" },
        "role": "decor", "allowOverlap": true });
    if !plate {
        fields["radius"] = json!(whole(size * 0.4));
        fields["blur"] = json!(whole(size * 0.26));
    }
    let back = ctx.add_at(
        "back",
        create_layer(LayerType::Rectangle, fields),
        place,
        None,
    );
    let dim_at = if plate {
        first
    } else {
        round((first - 0.3).max(0.0))
    };
    if dim_at > 0.0 {
        ctx.animate(back, "show", show(dim_at));
    }
    if !plate && !ctx.reduced {
        let shade = entering(
            "Shade in",
            span(dim_at, 0.3),
            FADE,
            json!({ "opacity": 0 }),
            json!({ "opacity": 1 }),
        );
        ctx.animate(back, "in", shade);
    }
    ctx.animate(back, "hide", hide(end));
}

pub const VOICE_TYPE: Behavior = Behavior::new(voice_type);

fn voice_type(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let Some(given) = input.get("words").and_then(Value::as_array) else {
        return refuse("voice-type: speech and line go through edit, which reads the voice's transcript; give speech and line together.".to_string());
    };
    let words: Vec<Said> = given
        .iter()
        .map(|word| Said {
            text: word["text"].as_str().unwrap_or_default().to_string(),
            at: word["at"].as_f64().unwrap_or(0.0),
            end: word.get("end").and_then(Value::as_f64),
        })
        .collect();
    if words.windows(2).any(|pair| pair[1].at < pair[0].at) {
        return refuse("voice-type: words must be in time order.".to_string());
    }
    let Some(last) = words.last() else {
        return refuse("voice-type: give at least one word.".to_string());
    };
    let hold = input.amount("hold").unwrap_or(VOICE_HOLD);
    let end = round(last.end.unwrap_or(last.at + 0.5) + hold);
    if end > ctx.scene_duration + 1e-6 {
        return refuse(format!(
            "voice-type: the line ends at {end} s, after the scene ends ({} s).",
            ctx.scene_duration
        ));
    }
    let first = words[0].at;
    let plate = input.text("over") == Some("plate");
    if input.text("layer").is_some() {
        return voice_on(ctx, input, &words, first, plate, end);
    }
    let frame = ctx.frame;
    let safe = safe_area(frame.width, frame.height);
    let (room_x, room_w) = (safe.x + safe.width * 0.06, safe.width * 0.88);
    // Big: capitals about 11% of a wide frame's height; smaller until the line takes 3 lines or
    // fewer.
    let mut size = whole((frame.height * 0.14).min(frame.width * 0.12));
    let mut laid = Vec::new();
    for _ in 0..12 {
        laid = lay_words(ctx, &words, size, room_w)?;
        if laid.len() <= 3 && laid.iter().all(|line| line.width <= room_w) {
            break;
        }
        size = whole(size * 0.9);
    }
    let line_height = whole(size * 1.05);
    let rows = laid.len() as f64;
    let top = whole(safe.y + (safe.height - line_height * rows) / 2.0);
    let widest = laid
        .iter()
        .map(|line| line.width)
        .fold(f64::NEG_INFINITY, f64::max);
    let (pad_x, pad_y) = (whole(size * 0.5), whole(size * 0.3));
    let area = if plate {
        RectBox::new(0.0, 0.0, frame.width, frame.height)
    } else {
        RectBox::new(
            whole(room_x + (room_w - widest) / 2.0 - pad_x),
            top - pad_y,
            whole(widest + pad_x * 2.0),
            line_height * rows + pad_y * 2.0,
        )
    };
    back_of(ctx, area, size, plate, Place::Top, first, end);
    let accent = input
        .get("accent")
        .and_then(Value::as_bool)
        .unwrap_or(plate);
    let count = words.len();
    let line_count = laid.len();
    for (row, line) in laid.into_iter().enumerate() {
        let mut x = room_x + (room_w - line.width) / 2.0;
        for item in line.items {
            let index = item.index;
            let last_word = index == count - 1;
            let fill = if last_word && accent {
                ctx.style.paint("accent").to_string()
            } else {
                ctx.style.paint("text").to_string()
            };
            let y = top + row as f64 * line_height;
            let width = item.layer.number("width");
            let mut layer = item.layer;
            layer.put("x", whole(x));
            layer.put("y", y);
            layer.put("fill", fill);
            let word = ctx.add(&format!("w{}", index + 1), layer);
            x += width + item.space;
            let at = words[index].at;
            if at > 0.0 {
                ctx.animate(word, "show", show(at));
            }
            // A small settle so a word lands rather than blinks (none with reduced motion).
            if !ctx.reduced {
                let land = entering(
                    "Land",
                    span(at, WORD_IN),
                    ARRIVE,
                    json!({ "y": y + whole(size * 0.08), "opacity": 0.4 }),
                    json!({ "y": y, "opacity": 1 }),
                );
                ctx.animate(word, "in", land);
            }
            ctx.animate(word, "hide", hide(end));
        }
    }
    let plural = if line_count == 1 { "" } else { "s" };
    ctx.note(format!(
        "voice-type: {count} words on {line_count} line{plural} at {size}px, {} to {end} s",
        round(first)
    ));
    Ok(Finish {
        start: Some(first),
        ..Finish::at(end)
    })
}

/// voice-type on your text layer: each of its words shows as it is said (one animation with a
/// delay per word), the shade or plate goes under it, and it hides with them at the end.
fn voice_on(
    ctx: &mut Ctx,
    input: &Object,
    words: &[Said],
    first: f64,
    plate: bool,
    end: f64,
) -> Result<Finish, BlocksError> {
    let own = ctx.layer(input.string("layer"), "layer")?;
    let own_id = own.string("id");
    if own.string("type") != "text" {
        return ctx.refuse(format!(
            "layer: {own_id} is a {}; give a text layer.",
            own.string("type")
        ));
    }
    let typed = resized(&typed_layer(own)?, ctx.fonts);
    let count = text_units(&lay_out(&typed, ctx.fonts)?, TextUnitMode::Words).len();
    if count != words.len() {
        return ctx.refuse(format!(
            "layer: {own_id} has {count} words and the line has {}; they must match one for one.",
            words.len()
        ));
    }
    if input.get("accent") == Some(&Value::Bool(true)) {
        ctx.note("accent left out: your layer keeps its own colors (color its last word yourself)");
    }
    let layer = plain_layer(&typed);
    let size = layer
        .get("fontSize")
        .and_then(Value::as_f64)
        .unwrap_or(40.0);
    let (pad_x, pad_y) = (whole(size * 0.5), whole(size * 0.3));
    let frame = ctx.frame;
    let (x, y) = (layer.number("x"), layer.number("y"));
    let area = if plate {
        RectBox::new(0.0, 0.0, frame.width, frame.height)
    } else {
        RectBox::new(
            whole(x - pad_x),
            whole(y - pad_y),
            whole(layer.number("width") + pad_x * 2.0),
            whole(layer.number("height") + pad_y * 2.0),
        )
    };
    back_of(ctx, area, size, plate, Place::below(own), first, end);
    let full = layer.get("opacity").and_then(Value::as_f64).unwrap_or(1.0);
    let delays: Vec<f64> = words.iter().map(|word| round(word.at - first)).collect();
    let (from, to) = if ctx.reduced {
        (json!({ "opacity": 0 }), json!({ "opacity": full }))
    } else {
        (
            json!({ "y": y + whole(size * 0.08), "opacity": round(0.4 * full) }),
            json!({ "y": y, "opacity": full }),
        )
    };
    let length = if ctx.reduced { 0.001 } else { WORD_IN };
    let land = entering("Land", span(first, length), ARRIVE, from, to);
    let land = with(with(land, "unit", "words"), "delays", delays);
    ctx.animate_layer(own, "layer", "in", land);
    ctx.animate_layer(own, "layer", "hide", hide(end));
    ctx.note(format!(
        "voice-type: {} words of {own_id}, {} to {end} s",
        words.len(),
        round(first)
    ));
    Ok(Finish {
        start: Some(first),
        ..Finish::at(end)
    })
}
