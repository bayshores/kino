//! word-panel: a word set on a made object instead of over the picture as a caption.
//!
//! Reference edits place the hook word as a thing in the shot: a road sign, a rotated serif word on
//! a black editorial panel, a poster word behind the subject. This move builds the panel part: a
//! made shape (a box, a sign with a border, a strip across the frame) sized from the word's own
//! laid-out box plus a printed padding, word and panel in one group turned together. With subject
//! the group stands between the clip and its cut-out, and the receipt gives the share of each
//! letter the subject's box covers, as facts.
//!
//! Every value kino picks is printed with where it came from: the panel color from the shot's
//! measured hue (or its grade), else the look's accent; the turn and padding are starting guesses.
use super::backdrop::{Hsl, hsl_to_hex, shot_hue};
use super::fields::Input;
use super::kit::{ARRIVE, FADE, contrast, entering, hide, show, span};
use super::runner::{Behavior, Ctx, Finish, Place};
use super::silhouette::{file_second, heads_near};
use super::text::{lay_out, plain_layer, resized, typed_layer};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, round_to, whole};
use kino_schema::{Layer, LayerType, TextResize};
use kino_text::{ShapedText, TextUnitMode, text_units};
use serde_json::{Value, json};

const SHAPES: [&str; 3] = ["box", "sign", "strip"];
// Starting guesses (not measured): padding in font sizes across and up/down, and the turn range.
const PAD_X: f64 = 0.3;
const PAD_Y: f64 = 0.18;
const TURN: [f64; 2] = [3.0, 9.0];
const COVERED: f64 = 0.6;
// The eye band of a face or head box: 25% to 50% down it (a proportion guess, not measured).
const EYES: [f64; 2] = [0.25, 0.5];
const STEP: f64 = 1.0 / 30.0;

/// A box in scene pixels.
#[derive(Clone, Copy)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// A cut_out copy's subject at scene second `t` in shares of its box ([x0, y0, x1, y1]): its
/// subjectPath then (straight between samples), else its subjectBox.
fn cutout_shares(layer: &Object, t: f64) -> Option<Vec<f64>> {
    let rows: Vec<Vec<f64>> = layer
        .get("subjectPath")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| Some(row.as_array()?.iter().filter_map(Value::as_f64).collect()))
        .collect();
    let along = match (rows.first(), rows.last()) {
        (Some(first), _) if t <= first[0] => Some(first[1..].to_vec()),
        (_, Some(last)) if t >= last[0] => Some(last[1..].to_vec()),
        (Some(_), Some(_)) => {
            let index = rows
                .iter()
                .position(|row| row[0] > t)
                .unwrap_or(rows.len() - 1);
            let (a, b) = (&rows[index - 1], &rows[index]);
            let share = (t - a[0]) / (b[0] - a[0]);
            Some(
                a[1..]
                    .iter()
                    .enumerate()
                    .map(|(at, value)| {
                        value + (b.get(at + 1).copied().unwrap_or(f64::NAN) - value) * share
                    })
                    .collect(),
            )
        }
        _ => None,
    };
    let shares = along.or_else(|| {
        let area = layer.get("subjectBox")?.as_array()?;
        Some(area.iter().filter_map(Value::as_f64).collect())
    })?;
    (shares.len() == 4).then_some(shares)
}

/// A letter as text and its box ([x, y, w, h]) in scene pixels.
struct Letter {
    text: String,
    area: [f64; 4],
}

/// The share of each letter's box the subject's box covers, worst over [from, to]: read at from,
/// at to and at each sample between, else its subjectBox. None when it has neither.
fn letter_cover(
    letters: &[Letter],
    layer: &Object,
    from: f64,
    to: f64,
) -> Option<Vec<(String, f64, f64)>> {
    let path = layer.get("subjectPath").and_then(Value::as_array);
    let inner = path
        .into_iter()
        .flatten()
        .filter_map(|row| row.get(0).and_then(Value::as_f64))
        .filter(|t| *t > from && *t < to);
    let times: Vec<f64> = std::iter::once(from)
        .chain(inner)
        .chain(std::iter::once(to))
        .collect();
    let samples: Vec<(f64, Vec<f64>)> = times
        .into_iter()
        .filter_map(|t| cutout_shares(layer, t).map(|shares| (t, shares)))
        .collect();
    let first = samples.first()?.0;
    let (lx, ly) = (layer.number("x"), layer.number("y"));
    let (lw, lh) = (layer.number("width"), layer.number("height"));
    Some(
        letters
            .iter()
            .map(|letter| {
                let [x, y, w, h] = letter.area;
                let (mut share, mut at) = (0.0, first);
                for (t, shares) in &samples {
                    let (sx0, sx1) = (lx + shares[0] * lw, lx + shares[2] * lw);
                    let (sy0, sy1) = (ly + shares[1] * lh, ly + shares[3] * lh);
                    let across = ((x + w).min(sx1) - x.max(sx0)).max(0.0);
                    let down = ((y + h).min(sy1) - y.max(sy0)).max(0.0);
                    let covered = if w * h > 0.0 {
                        across * down / (w * h)
                    } else {
                        0.0
                    };
                    if covered > share {
                        share = covered;
                        at = *t;
                    }
                }
                (letter.text.clone(), round_to(share, 2), round_to(at, 2))
            })
            .collect(),
    )
}

/// Each drawn letter of a laid-out text layer, turned `turn` degrees about `pivot`.
fn letter_boxes(word: &Layer, layout: &ShapedText, turn: f64, pivot: (f64, f64)) -> Vec<Letter> {
    let (sin, cos) = turn.to_radians().sin_cos();
    text_units(layout, TextUnitMode::Letters)
        .into_iter()
        .filter(|unit| !unit.text.trim().is_empty() && !unit.glyphs.is_empty())
        .filter_map(|unit| {
            let line = layout.lines.get(unit.line_index?)?;
            let left = unit
                .glyphs
                .iter()
                .map(|glyph| glyph.x)
                .fold(f64::INFINITY, f64::min);
            let right = unit
                .glyphs
                .iter()
                .map(|glyph| glyph.x + glyph.advance)
                .fold(f64::NEG_INFINITY, f64::max);
            let top = line.y - line.ascent;
            let height = line.ascent + line.descent;
            // The letter's center turned with the group; its size kept.
            let cx = word.x + (left + right) / 2.0 - pivot.0;
            let cy = word.y + top + height / 2.0 - pivot.1;
            let tx = pivot.0 + cx * cos - cy * sin;
            let ty = pivot.1 + cx * sin + cy * cos;
            let w = right - left;
            Some(Letter {
                text: unit.text,
                area: [tx - w / 2.0, ty - height / 2.0, w, height],
            })
        })
        .collect()
}

/// A laid-out text layer's drawn box in scene px: from its leftmost to its rightmost line, top
/// line to bottom (not its text box).
fn drawn_box(word: &Layer, look: &Object, layout: &ShapedText) -> Area {
    if layout.lines.is_empty() {
        return Area {
            x: word.x,
            y: word.y,
            width: word.width,
            height: word.height,
        };
    }
    let left = layout
        .lines
        .iter()
        .map(|line| line.x)
        .fold(f64::INFINITY, f64::min);
    let right = layout
        .lines
        .iter()
        .map(|line| line.x + line.width)
        .fold(f64::NEG_INFINITY, f64::max);
    let room = layout.height - layout.natural_height;
    let top = match look.string("verticalAlign") {
        "bottom" => room,
        "middle" => room / 2.0,
        _ => 0.0,
    };
    Area {
        x: word.x + left,
        y: word.y + top,
        width: right - left,
        height: layout.natural_height,
    }
}

/// The widest single word of a text layer as drawn on one line, so a text box narrower than one
/// of its words can be widened to keep it whole.
fn widest_word(word: &Layer, ctx: &Ctx) -> Result<(String, f64), BlocksError> {
    let mut best = (String::new(), 0.0);
    for text in word.text.split_whitespace() {
        let mut alone = word.clone();
        alone.text = text.to_string();
        alone.text_style_ranges = None;
        alone.text_resize = TextResize::WidthHeight;
        let width = lay_out(&alone, ctx.fonts)?.natural_width;
        if width > best.1 {
            best = (text.to_string(), width);
        }
    }
    Ok(best)
}

/// The worst share of a face or head box a panel covers, from one source of boxes.
struct Worst {
    from: &'static str,
    share: f64,
    at: f64,
    eyes: f64,
    eyes_at: f64,
}

/// The largest share of a face or head box on `clip` that the panel `area` turned `turn` degrees
/// about its center covers, every 1/6 s over [from, to], with the share of its eye band: the
/// worst for each source of boxes, your mark first.
fn face_cover(ctx: &Ctx, clip: &Object, area: Area, turn: f64, from: f64, to: f64) -> Vec<Worst> {
    let samples = ctx
        .facts
        .subjects
        .get(clip.string("id"))
        .cloned()
        .unwrap_or_default();
    let (sin, cos) = (-turn).to_radians().sin_cos();
    let (cx, cy) = (area.x + area.width / 2.0, area.y + area.height / 2.0);
    let inside = |x: f64, y: f64| {
        let (dx, dy) = (x - cx, y - cy);
        (dx * cos - dy * sin).abs() <= area.width / 2.0
            && (dx * sin + dy * cos).abs() <= area.height / 2.0
    };
    let (clip_x, clip_y) = (clip.number("x"), clip.number("y"));
    let (clip_w, clip_h) = (clip.number("width"), clip.number("height"));
    let mut by_source: Vec<Worst> = Vec::new();
    let mut time = from;
    while time <= to + 1e-6 {
        if let Some(heads) = heads_near(clip, &samples, file_second(clip, time)) {
            for [hx, hy, hw, hh] in heads.boxes {
                let (x0, y0) = (clip_x + hx * clip_w, clip_y + hy * clip_h);
                let (w, h) = (hw * clip_w, hh * clip_h);
                let (mut hits, mut eye_hits) = (0.0, 0.0);
                for i in 0..12 {
                    for j in 0..12 {
                        let x = x0 + (f64::from(i) + 0.5) / 12.0 * w;
                        let y = y0 + (f64::from(j) + 0.5) / 12.0 * h;
                        if !inside(x, y) {
                            continue;
                        }
                        hits += 1.0;
                        let row = f64::from(j);
                        if (EYES[0] * 12.0..EYES[1] * 12.0).contains(&row) {
                            eye_hits += 1.0;
                        }
                    }
                }
                let share = hits / 144.0;
                let eye_share = eye_hits / (144.0 * (EYES[1] - EYES[0]));
                let index = match by_source.iter().position(|worst| worst.from == heads.from) {
                    Some(index) => index,
                    None => {
                        by_source.push(Worst {
                            from: heads.from,
                            share: -1.0,
                            at: 0.0,
                            eyes: -1.0,
                            eyes_at: 0.0,
                        });
                        by_source.len() - 1
                    }
                };
                let worst = &mut by_source[index];
                if share > worst.share {
                    worst.share = share;
                    worst.at = round_to(time, 2);
                }
                if eye_share > worst.eyes {
                    worst.eyes = eye_share;
                    worst.eyes_at = round_to(time, 2);
                }
            }
        }
        time += 1.0 / 6.0;
    }
    by_source.sort_by_key(|worst| worst.from != "your mark");
    by_source
}

/// The first time after `start` a layer stops showing (checked a frame at a time), or the
/// scene's end.
fn shown_until(ctx: &Ctx, id: &str, start: f64) -> f64 {
    let mut time = start + STEP;
    while time < ctx.scene_duration {
        if !ctx.shown_at(id, time) {
            return round_to(time, 3);
        }
        time += STEP;
    }
    round_to(ctx.scene_duration, 3)
}

fn side_of(x: f64, width: f64, frame: f64) -> &'static str {
    let middle = (x + width / 2.0) / frame;
    if middle < 0.4 {
        "left"
    } else if middle > 0.6 {
        "right"
    } else {
        "center"
    }
}

fn is_six_hex(color: &str) -> bool {
    color.len() >= 7
        && color.starts_with('#')
        && color[1..7].chars().all(|digit| digit.is_ascii_hexdigit())
}

pub const WORD_PANEL: Behavior = Behavior::new(word_panel);

fn word_panel(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let yours = ctx.named("textLayer")?;
    let yours_id = yours.string("id");
    if yours.string("type") != "text" {
        return ctx.refuse(format!(
            "textLayer: {yours_id} is a {}; give a text layer.",
            yours.string("type")
        ));
    }
    let shot = match input.text("layer") {
        Some(id) => Some(ctx.layer(id, "layer")?),
        None => None,
    };
    let subject = match input.text("subject") {
        Some(id) => Some(ctx.layer(id, "subject")?),
        None => None,
    };
    if let (Some(subject), Some(shot)) = (subject, shot)
        && ctx.order(subject.string("id")) < ctx.order(shot.string("id"))
    {
        return ctx.refuse(format!(
            "subject: {} is under {}; the cut-out must be above the clip (cut_out puts it there).",
            subject.string("id"),
            shot.string("id")
        ));
    }
    let t = ctx.start;
    let end = match shot {
        Some(shot) if ctx.dur.is_none() && ctx.shown_at(shot.string("id"), t) => {
            shown_until(ctx, shot.string("id"), t)
        }
        _ => ctx.end,
    };
    if let Some(shot) = shot.filter(|_| ctx.dur.is_none()) {
        ctx.note(format!(
            "leaves at {end} s, where {} stops showing (send dur to choose)",
            shot.string("id")
        ));
    }

    // The word as laid out: its drawn box is what the panel is sized from.
    let strip = |mut made: Object| {
        for key in ["id", "name", "animations", "move", "parentId", "pin"] {
            made.remove(key);
        }
        made
    };
    let laid_typed = resized(&typed_layer(yours)?, ctx.fonts);
    let laid = strip(plain_layer(&laid_typed));
    // A text box narrower than one of its words breaks inside that word: the panel's copy is
    // widened to the widest word as drawn, keeping its alignment's anchor.
    let (widest, widest_width) = widest_word(&laid_typed, ctx)?;
    let wide = widest_width.ceil() + 2.0;
    let laid_width = laid.number("width");
    let (look, look_typed) = if wide > laid_width {
        let anchor = match laid.string("textAlign") {
            "right" => 1.0,
            "center" => 0.5,
            _ => 0.0,
        };
        let mut wider = laid_typed.clone();
        wider.width = wide;
        wider.x = round_to(laid.number("x") - (wide - laid_width) * anchor, 1);
        let wider = resized(&wider, ctx.fonts);
        ctx.note(format!(
            "your text box {} px is narrower than its word \"{widest}\" ({} px drawn), which broke inside it: the panel's word box is {wide} px wide, so the word stays whole",
            whole(laid_width),
            whole(widest_width)
        ));
        (strip(plain_layer(&wider)), wider)
    } else {
        (laid.clone(), laid_typed.clone())
    };
    let font_size = look.get("fontSize").and_then(Value::as_f64).unwrap_or(40.0);
    let others: Vec<String> = ctx
        .scene_moves()
        .filter(|entry| entry["name"] == "word-panel")
        .map(|entry| entry["id"].as_str().unwrap_or_default().to_string())
        .collect();
    // Each placement in a scene gets its own seed pick.
    let placement = others.len();
    let picked = ctx.rng.pick(&SHAPES);
    let shape_index = SHAPES
        .iter()
        .position(|shape| *shape == picked)
        .unwrap_or(0);
    let shape_pick = SHAPES[(shape_index + placement) % SHAPES.len()];
    let spread = (ctx.rng.roll() + placement as f64 * 0.618) % 1.0;
    let sign = if ctx.rng.roll() < 0.5 { -1.0 } else { 1.0 };
    let flip = if placement % 2 == 1 { -1.0 } else { 1.0 };
    let turn_pick = round_to((TURN[0] + spread * (TURN[1] - TURN[0])) * sign * flip, 1);
    let shape = input.text("shape").unwrap_or(shape_pick);
    let turn = input.amount("turn").unwrap_or(turn_pick);
    let pad_share = input.amount("pad").unwrap_or(PAD_X);
    let pad_x = whole(font_size * pad_share);
    let pad_y = whole(font_size * pad_share * (PAD_Y / PAD_X));
    let layout = lay_out(&look_typed, ctx.fonts)?;
    let word_box = drawn_box(&look_typed, &look, &layout);
    let center = (
        word_box.x + word_box.width / 2.0,
        word_box.y + word_box.height / 2.0,
    );
    let (frame_w, frame_h) = (ctx.frame.width, ctx.frame.height);
    // A strip runs past both edges of the frame however it turns.
    let reach = (frame_w.hypot(frame_h) * 1.1).ceil();
    let panel_box = if shape == "strip" {
        Area {
            x: whole(frame_w / 2.0 - reach / 2.0),
            y: whole(word_box.y - pad_y),
            width: reach,
            height: whole(word_box.height + 2.0 * pad_y),
        }
    } else {
        Area {
            x: whole(word_box.x - pad_x),
            y: whole(word_box.y - pad_y),
            width: whole(word_box.width + 2.0 * pad_x),
            height: whole(word_box.height + 2.0 * pad_y),
        }
    };
    // The word's own text box, fitted to its lines and centered.
    let fitted_width = word_box.width.ceil() + 2.0;
    let mut fitted = look.clone();
    fitted.put("x", round_to(center.0 - fitted_width / 2.0, 1));
    fitted.put("y", round_to(word_box.y, 1));
    fitted.put("width", fitted_width);
    fitted.put("height", word_box.height.ceil());
    fitted.put("textAlign", "center");
    fitted.put("verticalAlign", "top");
    fitted.put("textResize", "height");

    // Colors: measured from the shot when it has a hue, else the look's accent.
    let (panel_color, color_from) = match input.text("color").filter(|color| *color != "auto") {
        Some(color) => (color.to_string(), "your color".to_string()),
        None => {
            let found = shot.and_then(|shot| shot_hue(ctx, shot));
            match (&found, shot) {
                (Some(found), Some(shot)) => (
                    hsl_to_hex(Hsl {
                        h: found.hue,
                        s: 0.7,
                        l: 0.5,
                    }),
                    format!(
                        "{}'s hue from {} ({}°) at saturation 0.7, lightness 0.5 (a guess)",
                        shot.string("id"),
                        found.from,
                        whole(found.hue)
                    ),
                ),
                _ => {
                    let missing = match shot {
                        Some(shot) => format!(" (no hue measured on {})", shot.string("id")),
                        None => String::new(),
                    };
                    (
                        ctx.color("panel", "accent"),
                        format!("the look's accent{missing}"),
                    )
                }
            }
        }
    };
    let fill = look.get("fill").and_then(Value::as_str);
    let inks: Vec<String> = [
        input.text("ink"),
        fill,
        Some(ctx.style.paint("text")),
        Some(ctx.style.paint("bg")),
    ]
    .into_iter()
    .flatten()
    .filter(|color| is_six_hex(color))
    .map(str::to_string)
    .collect();
    let ink = match input.text("ink") {
        Some(ink) => ink.to_string(),
        None => {
            let mut best = inks.first().cloned().unwrap_or_default();
            for color in &inks {
                if contrast(color, &panel_color) > contrast(&best, &panel_color) {
                    best = color.clone();
                }
            }
            best
        }
    };
    let guess = if input.has("pad") {
        ""
    } else {
        ", a starting guess"
    };
    let pad_said = format!("pad {pad_share} of the {font_size} px font{guess}");
    let (drawn_w, drawn_h) = (whole(word_box.width), whole(word_box.height));
    let (yours_w, yours_h) = (whole(laid_width), whole(laid.number("height")));
    ctx.note(if shape == "strip" {
        format!(
            "panel strip {}x{} px across the frame; word centered up and down on it where you placed it, its drawn box {drawn_w}x{drawn_h} px (your text box {yours_w}x{yours_h}), {pad_y} px above and below ({pad_said})",
            panel_box.width, panel_box.height
        )
    } else {
        format!(
            "panel {shape} {}x{} px; word centered in it, its drawn box {drawn_w}x{drawn_h} px (your text box {yours_w}x{yours_h}), inset {pad_x} px left and right, {pad_y} px top and bottom ({pad_said})",
            panel_box.width, panel_box.height
        )
    });
    ctx.note(format!(
        "panel color {panel_color}: {color_from}; word {ink} at {}:1 on it",
        round_to(contrast(&ink, &panel_color), 2)
    ));
    let why = if input.has("turn") {
        String::new()
    } else {
        format!(
            " (seed pick for placement {} in this scene, a starting guess: nothing in the shot measured for it)",
            placement + 1
        )
    };
    ctx.note(format!("turned {turn}°{why}"));
    let panel_side = side_of(panel_box.x, panel_box.width, frame_w);
    if !others.is_empty() {
        // How many placements already share this one's turn, size and side.
        let layers = ctx.scene_layers();
        let alike: Vec<String> = others
            .iter()
            .filter_map(|id| {
                let group_id = format!("{id}-group");
                layers.iter().find(|layer| layer.string("id") == group_id)
            })
            .filter(|group| {
                let rotation = group.get("rotation").and_then(Value::as_f64).unwrap_or(0.0);
                (rotation - turn).abs() < 1.0
                    && (group.number("width") / panel_box.width - 1.0).abs() < 0.1
                    && (group.number("height") / panel_box.height - 1.0).abs() < 0.1
                    && side_of(group.number("x"), group.number("width"), frame_w) == panel_side
            })
            .map(|group| {
                let id = group.string("id");
                id.strip_suffix("-group").unwrap_or(id).to_string()
            })
            .collect();
        let list = if alike.is_empty() {
            String::new()
        } else {
            format!(": {}", alike.join(", "))
        };
        ctx.note(format!(
            "word-panel placements in this scene: {}; {} already share this one's turn {turn}°, size {}x{} px and side ({panel_side}){list}",
            others.len() + 1,
            alike.len(),
            panel_box.width,
            panel_box.height
        ));
    }

    // One group, turned about its own center, holding the panel and the word.
    let place = match subject {
        Some(subject) => Place::Below(subject.string("id").into()),
        None => Place::Above(yours_id.into()),
    };
    let group = ctx.add_at(
        "group",
        create_layer(
            LayerType::Group,
            json!({ "name": "Word panel", "x": panel_box.x, "y": panel_box.y, "width": panel_box.width,
                "height": panel_box.height, "rotation": turn, "role": "decor", "allowOverlap": true }),
        ),
        place,
        None,
    );
    let border = if shape == "sign" {
        whole(font_size * 0.07).max(2.0)
    } else {
        0.0
    };
    let radius = if shape == "sign" {
        whole(font_size * 0.12)
    } else {
        0.0
    };
    let panel = create_layer(
        LayerType::Rectangle,
        json!({ "name": "Panel", "x": 0, "y": 0, "width": panel_box.width, "height": panel_box.height,
            "fill": panel_color, "radius": radius, "stroke": ink, "strokeWidth": border,
            "role": "decor", "allowOverlap": true }),
    );
    ctx.add_in(group, "panel", panel);
    let mut word = fitted.clone();
    word.put("x", round_to(fitted.number("x") - panel_box.x, 1));
    word.put("y", round_to(fitted.number("y") - panel_box.y, 1));
    word.put("fill", ink.clone());
    word.put("rotation", 0);
    let role = yours.get("role").cloned().unwrap_or(json!("headline"));
    word.insert("role".into(), role);
    word.put("allowOverlap", true);
    ctx.add_in(group, "word", word);

    // Yours is the word's source. With no show or hide steps of its own it is hidden from 0 s, so
    // the word shows only with its panel. With steps of its own it is hidden while the move draws
    // it, and back after if it showed then.
    let steps = ctx
        .enabled_on(yours_id)
        .iter()
        .filter(|step| matches!(step.string("kind"), "show" | "hide"))
        .count();
    if steps == 0 {
        ctx.animate_layer(yours, "textLayer", "hide", hide(0.0));
        ctx.note(format!(
            "{yours_id} (the word's source) hidden from 0 s: the word shows only with the panel, {t} to {end} s"
        ));
    } else {
        let back = ctx.shown_at(yours_id, end);
        ctx.animate_layer(yours, "textLayer", "hide", hide(t));
        if back {
            ctx.animate_layer(yours, "textLayer", "show", show(end));
            ctx.note(format!(
                "{yours_id} shows again at {end} s (its own show and hide steps)"
            ));
        }
    }

    let mut tags = vec!["type-cut".to_string()];
    let opacity = |value: f64| json!({ "opacity": value });
    let enter = if ctx.reduced {
        let length = 0.2_f64.min((end - t) / 3.0);
        entering("Fade in", span(t, length), FADE, opacity(0.0), opacity(1.0))
    } else if input.text("enter") == Some("slam") {
        // A group scales about its own center, so the box stays put while it lands.
        tags[0] = "type-pop".to_string();
        let length = 0.18_f64.min((end - t) / 2.0);
        entering(
            "Slam",
            span(t, length),
            ARRIVE,
            json!({ "opacity": 0, "scaleX": 1.25, "scaleY": 1.25 }),
            json!({ "opacity": 1, "scaleX": 1, "scaleY": 1 }),
        )
    } else {
        entering("Cut on", span(t, 0.001), FADE, opacity(0.0), opacity(1.0))
    };
    ctx.animate(group, "in", enter);
    ctx.animate(group, "hide", hide(end));

    // The face or head box on the shot under the panel, worst moment.
    let clip = match shot {
        Some(shot) if shot.string("type") == "video" => Some(shot),
        Some(shot) => ctx.clips_of(shot.string("id")).into_iter().next(),
        None => subject.and_then(|subject| {
            let of = subject.string("cutoutOf");
            (!of.is_empty())
                .then(|| {
                    ctx.scene_layers()
                        .iter()
                        .find(|layer| layer.string("id") == of)
                })
                .flatten()
        }),
    };
    if let Some(clip) = clip.filter(|clip| clip.string("type") == "video") {
        let face = face_cover(ctx, clip, panel_box, turn, t, end);
        if face.is_empty() {
            ctx.note(format!(
                "no face or head box marked or scanned on {} from {t} to {end} s (mark_subject part \"face\" adds one)",
                clip.string("id")
            ));
        } else {
            let said: Vec<String> = face
                .iter()
                .map(|worst| {
                    format!(
                        "{}% of the face or head box ({}) at {} s and {}% of its eye band at {} s",
                        whole(worst.share * 100.0),
                        worst.from,
                        worst.at,
                        whole(worst.eyes * 100.0),
                        worst.eyes_at
                    )
                })
                .collect();
            let behind = match subject {
                Some(subject) => format!(" (behind {})", subject.string("id")),
                None => String::new(),
            };
            ctx.note(format!(
                "covers {} (eye band: {} to {}% down the box, a proportion guess){behind}",
                said.join("; "),
                EYES[0] * 100.0,
                EYES[1] * 100.0
            ));
        }
    }

    if let Some(subject) = subject {
        tags.push("type-behind".to_string());
        let mut measured = fitted.clone();
        measured.put("id", "word");
        measured.put("name", "word");
        let fitted_typed = typed_layer(&measured)?;
        let fitted_layout = lay_out(&fitted_typed, ctx.fonts)?;
        let pivot = (
            panel_box.x + panel_box.width / 2.0,
            panel_box.y + panel_box.height / 2.0,
        );
        let letters = letter_boxes(&fitted_typed, &fitted_layout, turn, pivot);
        match letter_cover(&letters, subject, t, end) {
            Some(covered) => {
                let all: Vec<String> = covered
                    .iter()
                    .map(|(text, share, _)| format!("{text} {}%", whole(share * 100.0)))
                    .collect();
                ctx.note(format!(
                    "covered by {}'s box (worst moment per letter): {}",
                    subject.string("id"),
                    all.join(", ")
                ));
                let hidden: Vec<String> = covered
                    .iter()
                    .filter(|(_, share, _)| *share > COVERED)
                    .map(|(text, _, at)| format!("{text} at {at} s"))
                    .collect();
                if !hidden.is_empty() {
                    ctx.note(format!(
                        "over {}% covered: {}",
                        COVERED * 100.0,
                        hidden.join(", ")
                    ));
                }
            }
            None => ctx.note(format!(
                "{} has no measured subject box, so the covered share is not known (look at the frames)",
                subject.string("id")
            )),
        }
    }
    Ok(Finish {
        tags: Some(tags),
        ..Finish::at(end)
    })
}
