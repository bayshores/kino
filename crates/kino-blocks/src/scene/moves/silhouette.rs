//! impact-silhouette: a made impact frame from a shot in one call. For a frame or two the
//! subject's cut-out is a flat (or two-tone) silhouette on a plate, with optional made parts:
//! rays from the subject's center, a tick ring around its box and speed lines along its measured
//! motion. Then the shot's own frame comes back (the move ends inside the shot's bounds).
//!
//! Before it draws, the receipt prints the matte's shape facts at the cue: the share of the frame
//! it covers, whether a head box is inside its box, and how much of its outline is the frame edge
//! or a straight line. When those say it is not a figure, the receipt names the nearest sampled
//! time inside the shot that reads as one: a fact and an offer, it still draws.
use super::backdrop::{Hsl, hsl_to_hex, shot_hue};
use super::crop::{boxes_of, samples_near};
use super::fields::Input;
use super::kit::{FADE, LINEAR, effect, hide, mix, motion, show, span, with};
use super::runner::{Behavior, Ctx, Finish, Part, Place, Timing};
use super::text::typed_layer;
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, object, round_to, whole};
use kino_anim::{effects_at, visible_by_operations};
use kino_schema::LayerType;
use serde_json::{Value, json};
use std::f64::consts::PI;

const NAME: &str = "impact-silhouette";
const FRAME: f64 = 1.0 / 30.0;
/// A matte reads as a figure when it covers 2% to 60% of the frame, at most 20% of its outline is
/// the frame edge or a straight line, and no head box found near it sits outside it.
const LEAST: f64 = 0.02;
const MOST: f64 = 0.6;
const STRAIGHT: f64 = 0.2;
/// A face counts from this share of the picture.
const FACE_AREA: f64 = 0.004;

/// The file second a clip shows at scene time `time`.
pub fn file_second(layer: &Object, time: f64) -> f64 {
    let read =
        |key: &str, fallback: f64| layer.get(key).and_then(Value::as_f64).unwrap_or(fallback);
    read("mediaOffset", 0.0) + (time - read("mediaStart", 0.0)) * read("mediaSpeed", 1.0)
}

/// The shot's own span on the scene's clock: where it shows (a clip from mediaStart for
/// mediaDuration).
fn shot_span(layer: &Object, scene_duration: f64) -> (f64, f64) {
    if layer.string("type") != "video" {
        return (0.0, scene_duration);
    }
    let from = layer
        .get("mediaStart")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let length = layer
        .get("mediaDuration")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let to = if length > 0.0 {
        scene_duration.min(from + length)
    } else {
        scene_duration
    };
    (from, to)
}

fn four(value: &Value) -> Option<[f64; 4]> {
    let sides: Vec<f64> = value.as_array()?.iter().filter_map(Value::as_f64).collect();
    sides.try_into().ok()
}

/// Head boxes near a file second ([x, y, w, h] fractions) and where they came from.
pub struct Heads {
    pub boxes: Vec<[f64; 4]>,
    pub from: &'static str,
}

/// The head boxes near file second `second`: the agent's face or head marks, else the faces and
/// the people pose heads the scan saved (a pose head often stands in on drawn footage).
pub fn heads_near(footage: &Object, samples: &[Value], second: f64) -> Option<Heads> {
    let marks = footage.get("subjectBoxes");
    let same = marks
        .and_then(|marks| marks.get("src"))
        .and_then(Value::as_str)
        == Some(footage.string("src"));
    let boxes = marks
        .filter(|_| same)
        .and_then(|marks| marks["boxes"].as_array());
    let marked: Vec<[f64; 4]> = boxes
        .into_iter()
        .flatten()
        .filter(|entry| entry["box"].is_array())
        .filter(|entry| {
            let part = entry["part"].as_str().unwrap_or("").to_lowercase();
            part == "face" || part == "head"
        })
        .filter(|entry| {
            entry["at"]
                .as_f64()
                .is_some_and(|at| (at - second).abs() <= 0.5 + 1e-6)
        })
        .filter_map(|entry| four(&entry["box"]).map(|area| area.map(|value| value / 100.0)))
        .collect();
    if !marked.is_empty() {
        return Some(Heads {
            boxes: marked,
            from: "your mark",
        });
    }
    let faces: Vec<[f64; 4]> = samples_near(samples, second - 0.25, second + 0.25)
        .into_iter()
        .flat_map(boxes_of)
        .filter(|(area, face)| *face && area[2] * area[3] >= FACE_AREA)
        .map(|(area, _)| area)
        .collect();
    let face = (!faces.is_empty()).then(|| {
        let least = |of: fn(&[f64; 4]) -> f64| faces.iter().map(of).fold(f64::INFINITY, f64::min);
        let most =
            |of: fn(&[f64; 4]) -> f64| faces.iter().map(of).fold(f64::NEG_INFINITY, f64::max);
        let (left, top) = (least(|area| area[0]), least(|area| area[1]));
        let right = most(|area| area[0] + area[2]);
        let bottom = most(|area| area[1] + area[3]);
        [left, top, right - left, bottom - top]
    });
    let poses: Vec<[f64; 4]> = samples
        .iter()
        .filter(|sample| {
            sample["t"]
                .as_f64()
                .is_some_and(|at| at.is_finite() && (at - second).abs() <= 0.25 + 1e-6)
        })
        .flat_map(|sample| sample["people"].as_array().cloned().unwrap_or_default())
        .filter_map(|person| four(&person["headBox"]))
        .collect();
    let from = match (face.is_some(), poses.is_empty()) {
        (true, false) => "face and pose scan",
        (true, true) => "face scan",
        _ => "pose scan",
    };
    let boxes: Vec<[f64; 4]> = face.into_iter().chain(poses).collect();
    (!boxes.is_empty()).then_some(Heads { boxes, from })
}

/// The cut-out's measured shape nearest a time.
struct Reading {
    at: f64,
    cover: f64,
    straight: f64,
    head: Option<bool>,
    from: Option<&'static str>,
    area: Option<[f64; 4]>,
    figure: bool,
}

/// The cut-out's measured shape and box nearest `time` (within 0.25 s; a picture's one row at
/// any time), and whether a head box is inside the matte's box.
fn reads_at(subject: &Object, footage: &Object, samples: &[Value], time: f64) -> Option<Reading> {
    let still = subject.string("type") == "image";
    let nearest = |key: &str| -> Option<Vec<f64>> {
        let rows = subject.get(key).and_then(Value::as_array)?;
        rows.iter()
            .filter_map(|row| {
                let values: Vec<f64> = row.as_array()?.iter().filter_map(Value::as_f64).collect();
                (!values.is_empty()).then_some(values)
            })
            .filter(|row| still || (row[0] - time).abs() <= 0.25 + 1e-6)
            .min_by(|a, b| (a[0] - time).abs().total_cmp(&(b[0] - time).abs()))
    };
    let shape = nearest("subjectShapes")?;
    let area = nearest("subjectPath")
        .and_then(|row| row.get(1..5).and_then(|sides| sides.try_into().ok()))
        .or_else(|| subject.get("subjectBox").and_then(four));
    let heads = area
        .filter(|_| footage.string("type") == "video")
        .and_then(|_| heads_near(footage, samples, file_second(footage, time)));
    let head = heads.as_ref().map(|heads| {
        let area = area.unwrap_or_default();
        heads.boxes.iter().any(|head| {
            let (x, y) = (head[0] + head[2] / 2.0, head[1] + head[3] / 2.0);
            x >= area[0] && x <= area[2] && y >= area[1] && y <= area[3]
        })
    });
    let (cover, straight) = (shape[1], shape[2]);
    // No head found is not "no head": drawn faces are mostly missed, so only a head outside the
    // box counts against it.
    let figure = (LEAST..=MOST).contains(&cover) && straight <= STRAIGHT && head != Some(false);
    Some(Reading {
        at: round_to(if still { time } else { shape[0] }, 3),
        cover,
        straight,
        head,
        from: heads.map(|heads| heads.from),
        area,
        figure,
    })
}

fn said(facts: &Reading) -> String {
    let head = match facts.head {
        None => "none marked or found near (drawn faces are mostly missed: mark_subject part \"face\" adds one)".to_string(),
        Some(inside) => format!(
            "{} ({})",
            if inside { "yes" } else { "no" },
            facts.from.unwrap_or_default()
        ),
    };
    format!(
        "covers {}% of the frame, head box inside: {head}, outline on the frame edge or a straight line: {}%",
        whole(100.0 * facts.cover),
        whole(100.0 * facts.straight)
    )
}

/// A small seeded random source (mulberry32) seeded directly, so a seed gives the same rays
/// every time.
struct Random(u32);

impl Random {
    fn new(seed: f64) -> Self {
        let state = seed as u32;
        Self(if state == 0 { 1 } else { state })
    }

    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut value = self.0;
        value = (value ^ (value >> 15)).wrapping_mul(value | 1);
        value ^= value.wrapping_add((value ^ (value >> 7)).wrapping_mul(value | 61));
        f64::from(value ^ (value >> 14)) / 4_294_967_296.0
    }
}

/// The scene time export frame `index` samples at a whole `fps`.
fn export_frame_time(index: i64, fps: i64) -> f64 {
    let step = (((1000.0 / fps as f64) + f64::EPSILON) * 1e4).round() / 1e4 / 1000.0;
    let block = 120 * fps;
    let anchors = index.div_euclid(block);
    anchors as f64 * 120.0 + (index - anchors * block) as f64 * step
}

/// On the export's own frame times, how many frames at `fps` show the silhouette (its Show and
/// Hide) and on how many of them its ink effect is drawn.
fn inked_frames(ink: &Object, on: &Object, off: &Object, fps: i64) -> (usize, usize) {
    let named = |record: &Object, id: &str| with(record.clone(), "id", id);
    let layer = create_layer(
        LayerType::Rectangle,
        json!({ "animations": [named(ink, "ink"), named(on, "on"), named(off, "off")] }),
    );
    let Ok(layer) = typed_layer(&layer) else {
        return (0, 0);
    };
    let at = |record: &Object| record.number("start") * fps as f64;
    let (mut shown, mut inked) = (0, 0);
    let first = (at(on).floor() as i64 - 1).max(0);
    for index in first..=(at(off).ceil() as i64 + 1) {
        let time = export_frame_time(index, fps);
        if !visible_by_operations(&layer.animations, time) {
            continue;
        }
        shown += 1;
        if effects_at(&layer, time).is_ok_and(|effects| !effects.is_empty()) {
            inked += 1;
        }
    }
    (shown, inked)
}

/// A number as JS prints it rounded to one place (never "-0").
fn place(value: f64) -> f64 {
    round_to(value, 1) + 0.0
}

fn point(cx: f64, cy: f64, angle: f64, radius: f64) -> String {
    format!(
        "{} {}",
        place(cx + angle.cos() * radius),
        place(cy + angle.sin() * radius)
    )
}

pub const IMPACT_SILHOUETTE: Behavior = Behavior::new(impact_silhouette).timing(|input, _| {
    let frames = input.amount("frames").unwrap_or(2.0);
    Timing {
        length: Some(round_to(frames * FRAME, 4)),
        shortest: None,
    }
});

fn impact_silhouette<'a>(ctx: &mut Ctx<'a>, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let cut_of = layer.string("cutoutOf");
    let footage = if cut_of.is_empty() {
        layer
    } else {
        ctx.layer(cut_of, "layer")?
    };
    let given = input.text("subject").filter(|id| {
        ctx.scene_layers()
            .iter()
            .any(|entry| entry.string("id") == *id)
    });
    let subject = match given {
        Some(id) => Some(ctx.layer(id, "subject")?),
        None if !cut_of.is_empty() => Some(layer),
        None => None,
    };
    let footage_id = footage.string("id");
    if let Some(subject) = subject.map(|subject| subject.string("id"))
        && ctx.order(subject) < ctx.order(footage_id)
    {
        return ctx.refuse(format!(
            "subject: {subject} is under {footage_id}; the cut-out must be above the clip."
        ));
    }
    let t = ctx.start;
    // A cut-out kino made for this move is drawn only by its silhouette copy, never as itself.
    if let Some(subject) = subject.filter(|subject| subject.string("cutoutFor") == NAME) {
        ctx.animate_layer(subject, "subject", "off", hide(0.0));
    }
    // The shot's bounds: the frames end on or before its cut, so the next frame is its own.
    let (_, shot_end) = shot_span(footage, ctx.scene_duration);
    let asked = input.amount("frames").unwrap_or(2.0);
    let fit = ((shot_end - t) / FRAME + 1e-6).floor();
    let frames = asked.min(fit).max(1.0);
    if frames < asked {
        ctx.note(format!(
            "frames {frames} (asked {asked}): {footage_id} cuts at {} s, so the impact ends inside it",
            round_to(shot_end, 3)
        ));
    }
    let end = round_to(t + frames * FRAME, 4);
    // The matte's shape facts at the cue, before anything is drawn.
    let samples: Vec<Value> = ctx
        .facts
        .subjects
        .get(footage_id)
        .cloned()
        .unwrap_or_default();
    let mut area: Option<[f64; 4]> = None;
    if let Some(subject) = subject {
        match reads_at(subject, footage, &samples, t) {
            None => ctx.note(format!(
                "matte at {} s: no shape measured (cut_out again to measure cover and straight edges)",
                round_to(t, 3)
            )),
            Some(facts) => {
                area = facts.area;
                let verdict = if facts.figure {
                    "reads as a figure".to_string()
                } else {
                    let why = if facts.cover > MOST {
                        "it fills most of the frame"
                    } else if facts.cover < LEAST {
                        "it is a speck"
                    } else if facts.straight > STRAIGHT {
                        "a straight edge: a floor, stairs or the frame is in it"
                    } else {
                        "the head is outside it"
                    };
                    format!("does not read as a figure ({why})")
                };
                let offer = if facts.figure {
                    String::new()
                } else if subject.string("type") == "image" {
                    "; a picture's matte is the same at every time".to_string()
                } else {
                    let (shot_start, _) = shot_span(footage, ctx.scene_duration);
                    let rows = subject.get("subjectShapes").and_then(Value::as_array);
                    let better = rows
                        .into_iter()
                        .flatten()
                        .filter_map(|row| row[0].as_f64())
                        .filter_map(|at| reads_at(subject, footage, &samples, at))
                        .filter(|entry| {
                            entry.figure
                                && entry.at >= shot_start - 1e-6
                                && entry.at + frames * FRAME <= shot_end + 1e-6
                        })
                        .min_by(|a, b| (a.at - t).abs().total_cmp(&(b.at - t).abs()));
                    match better {
                        Some(better) => format!(
                            "; the nearest time in this shot that reads as a figure: {} s ({}): at:{}",
                            better.at,
                            said(&better),
                            better.at
                        ),
                        None => "; no sampled time in this shot reads as a figure".to_string(),
                    }
                };
                ctx.note(format!(
                    "matte at {} s: {}: {verdict}{offer}",
                    facts.at,
                    said(&facts)
                ));
            }
        }
        area = area.or_else(|| subject.get("subjectBox").and_then(four));
    }
    let center = area.map(|area| {
        let shot = subject.unwrap_or(footage);
        (
            shot.number("x") + (area[0] + area[2]) / 2.0 * shot.number("width"),
            shot.number("y") + (area[1] + area[3]) / 2.0 * shot.number("height"),
        )
    });
    // Colors: given, else the shot's hue (light ink, near-black plate), else white on black.
    let given_color = |key: &str| input.text(key).filter(|color| *color != "auto");
    let needs_hue = given_color("ink").is_none() || given_color("plate").is_none();
    let hue = if needs_hue {
        shot_hue(ctx, footage)
    } else {
        None
    };
    let tint = |s: f64, l: f64, fallback: &str| match &hue {
        Some(hue) => hsl_to_hex(Hsl { h: hue.hue, s, l }),
        None => fallback.to_string(),
    };
    let ink = given_color("ink").map_or_else(|| tint(0.9, 0.85, "#FFFFFF"), str::to_string);
    let plate = given_color("plate").map_or_else(|| tint(0.6, 0.06, "#000000"), str::to_string);
    if let Some(hue) = &hue {
        ctx.note(format!(
            "ink {ink} and plate {plate}: {footage_id}'s hue from {} ({}°)",
            hue.from,
            whole(hue.hue)
        ));
    } else if !input.has("ink") || !input.has("plate") {
        ctx.note(format!(
            "ink {ink} on plate {plate}: no hue measured on {footage_id}, white on black as in the studied impact frame"
        ));
    }
    if ctx.reduced {
        // Reduced motion: the shot holds its frame for the same frames, no plate jump. A cut-out
        // of it that shows (one the agent made, not this move's own) holds with it.
        let mut held: Vec<(&Object, &str)> = vec![(footage, "layer")];
        if let Some(subject) = subject.filter(|subject| {
            subject.string("type") == "video" && subject.string("cutoutFor") != NAME
        }) {
            held.push((subject, "subject"));
        }
        held.retain(|(entry, _)| entry.string("type") == "video");
        for (entry, role) in &held {
            let state = ctx.state_at(entry.string("id"), t)?;
            let rate = entry.get("mediaSpeed").and_then(Value::as_f64);
            let animated = state.extra.get("speed").and_then(Value::as_f64);
            let speed = animated.or(rate).unwrap_or(1.0);
            let hold = motion(
                "Impact hold",
                span(t, 0.001),
                FADE,
                json!({ "speed": speed }),
                json!({ "speed": 0 }),
            );
            let go = motion(
                "Impact play",
                span(end, 0.001),
                FADE,
                json!({ "speed": 0 }),
                json!({ "speed": speed }),
            );
            ctx.animate_layer(entry, role, "hold", hold);
            ctx.animate_layer(entry, role, "go", go);
        }
        ctx.note(if held.is_empty() {
            "reduced motion: a picture already holds, so nothing is drawn (no plate, silhouette or parts)"
        } else {
            "reduced motion: the shot holds its frame, no plate, silhouette or parts"
        });
        let tags = if held.is_empty() {
            vec![]
        } else {
            vec!["freeze-frame".to_string()]
        };
        return Ok(Finish {
            tags: Some(tags),
            ..Finish::at(end)
        });
    }
    let flash = || Some(vec!["flash".to_string()]);
    let (w, h) = (ctx.frame.width, ctx.frame.height);
    let short = w.min(h);
    let Some(subject) = subject else {
        // No cut-out: the shot itself in two inks for the frames.
        ctx.note(format!(
            "no subject cut-out of {footage_id}: the shot turns to {ink} on {plate} by its own light and dark"
        ));
        let duotone = effect(
            "Impact ink",
            "duotone",
            span(t, end - t),
            LINEAR,
            Value::Null,
            json!({ "shadowColor": plate, "highlightColor": ink, "midpoint": 0.5, "contrast": 4, "normalize": true }),
        );
        ctx.animate_layer(footage, "layer", "ink", with(duotone, "keepStill", "off"));
        return Ok(Finish {
            tags: flash(),
            ..Finish::at(end)
        });
    };
    let subject_id = subject.string("id");
    let plate_layer = ctx.add_at(
        "plate",
        create_layer(
            LayerType::Rectangle,
            json!({ "name": "Impact plate", "x": 0, "y": 0, "width": w, "height": h, "fill": plate,
                "strokeWidth": 0, "role": "decor", "allowOverlap": true }),
        ),
        Place::Above(subject_id.into()),
        None,
    );
    let mut parts: Vec<Part> = vec![plate_layer];
    let mut below = ctx.id_of(plate_layer);
    let seed = match input.amount("seed") {
        Some(seed) => seed,
        None => (ctx.rng.roll() * 100_000.0).floor(),
    };
    let mut random = Random::new(seed);
    let (cx, cy) = center.unwrap_or((w / 2.0, h / 2.0));
    if center.is_none() {
        ctx.note("no subject box measured: rays and ticks center on the frame");
    }
    let (box_w, box_h) = match area {
        Some(area) => (
            (area[2] - area[0]) * subject.number("width"),
            (area[3] - area[1]) * subject.number("height"),
        ),
        None => (short * 0.4, short * 0.6),
    };
    let mut path_layer = |ctx: &mut Ctx<'a>,
                          part: &str,
                          name: &str,
                          path: String,
                          stroke: Option<f64>| {
        let mut fields =
            object(json!({ "name": name, "x": 0, "y": 0, "width": w, "height": h, "path": path }));
        let look = match stroke {
            Some(stroke) => json!({ "fillEnabled": false, "stroke": ink, "strokeWidth": stroke }),
            None => json!({ "fill": ink, "fillEnabled": true, "strokeWidth": 0 }),
        };
        fields.extend(object(look));
        fields.extend(object(json!({ "role": "decor", "allowOverlap": true })));
        let made = ctx.add_at(
            part,
            create_layer(LayerType::Path, Value::Object(fields)),
            Place::Above(below.clone()),
            None,
        );
        below = ctx.id_of(made);
        parts.push(made);
    };
    let mut drawn: Vec<String> = Vec::new();
    let rays = input.amount("rays").unwrap_or(12.0);
    if rays > 0.0 {
        // Spikes from inside the subject's box out past it: evenly turned, each jittered.
        let inner = 0.3 * box_w.min(box_h);
        let ray_length = input.amount("rayLength").unwrap_or(0.45);
        let reach = ray_length * short;
        let mut shapes = Vec::new();
        for index in 0..rays as usize {
            let angle = 2.0 * PI * (index as f64 + 0.5 * random.next()) / rays;
            let spread = (PI / rays) * (0.25 + 0.2 * random.next());
            let outer = inner + reach * (0.65 + 0.7 * random.next());
            shapes.push(format!(
                "M{} L{} L{} Z",
                point(cx, cy, angle - spread, inner),
                point(cx, cy, angle, outer),
                point(cx, cy, angle + spread, inner)
            ));
        }
        path_layer(ctx, "rays", "Impact rays", shapes.join(" "), None);
        let guess = if input.has("rays") && input.has("rayLength") {
            ""
        } else {
            " (default count and length: starting guesses)"
        };
        drawn.push(format!(
            "{rays} rays to {} of the shorter side{guess}",
            round_to(ray_length, 2)
        ));
    }
    let ticks = input.amount("ticks").unwrap_or(0.0);
    if ticks > 0.0 {
        let radius = 0.6 * box_w.max(box_h);
        let length = input.amount("tickLength").unwrap_or(0.04) * short;
        let turn = random.next() * 2.0 * PI / ticks;
        let shapes: Vec<String> = (0..ticks as usize)
            .map(|index| {
                let angle = turn + 2.0 * PI * index as f64 / ticks;
                format!(
                    "M{} L{}",
                    point(cx, cy, angle, radius),
                    point(cx, cy, angle, radius + length)
                )
            })
            .collect();
        let stroke = round_to((4.0 * ctx.style.scale).max(2.0), 1);
        path_layer(ctx, "ticks", "Impact ticks", shapes.join(" "), Some(stroke));
        drawn.push(format!(
            "{ticks} ticks at {} px from the center",
            whole(radius)
        ));
    }
    let lines = input.amount("lines").unwrap_or(0.0);
    if lines > 0.0 {
        // Along the subject's motion: its box center over 0.25 s each side of the cue.
        let rows = subject.get("subjectPath").and_then(Value::as_array);
        let centers: Vec<(f64, f64)> = rows
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let values: Vec<f64> = row.as_array()?.iter().filter_map(Value::as_f64).collect();
                ((values.first()? - t).abs() <= 0.25 + 1e-6 && values.len() >= 5).then_some(values)
            })
            .map(|row| {
                (
                    (row[1] + row[3]) / 2.0 * subject.number("width"),
                    (row[2] + row[4]) / 2.0 * subject.number("height"),
                )
            })
            .collect();
        let (dx, dy) = match (centers.first(), centers.last()) {
            (Some(first), Some(last)) if centers.len() > 1 => (last.0 - first.0, last.1 - first.1),
            _ => (0.0, 0.0),
        };
        let moved = dx.hypot(dy) >= 0.005 * w;
        let angle = if moved { dy.atan2(dx) } else { 0.0 };
        ctx.note(if moved {
            format!(
                "speed lines at {}°: the subject's box moved {} px around the cue",
                whole(angle.to_degrees()),
                whole(dx.hypot(dy))
            )
        } else {
            "speed lines horizontal: a starting guess, the subject's box did not move around the cue".to_string()
        });
        let length = input.amount("lineLength").unwrap_or(0.35) * w;
        let across = w.hypot(h);
        let (sin, cos) = angle.sin_cos();
        let mut shapes = Vec::new();
        for _ in 0..lines as usize {
            let offset = (random.next() - 0.5) * across;
            let along = (random.next() - 0.5) * (across - length);
            let thick = ((2.0 + 6.0 * random.next()) * ctx.style.scale).max(1.5);
            let ox = w / 2.0 - sin * offset + cos * along;
            let oy = h / 2.0 + cos * offset + sin * along;
            let (nx, ny) = (-sin * thick / 2.0, cos * thick / 2.0);
            let (ex, ey) = (ox + cos * length, oy + sin * length);
            shapes.push(format!(
                "M{} {} L{} {} L{} {} Z",
                place(ox),
                place(oy),
                place(ex + nx),
                place(ey + ny),
                place(ex - nx),
                place(ey - ny)
            ));
        }
        path_layer(ctx, "lines", "Impact speed lines", shapes.join(" "), None);
        drawn.push(format!("{lines} speed lines"));
    }
    // The silhouette: a copy of the cut-out in the ink (flat) or ink and a darker ink (two-tone).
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
    let here = ctx.state_at(subject_id, t)?;
    picture.put("x", round_to(here.x, 2));
    picture.put("y", round_to(here.y, 2));
    if kind == LayerType::Video {
        picture.put("volume", 0.0);
    }
    picture.extend(object(json!({
        "name": "Impact silhouette", "cutoutFor": NAME, "cutoutOutput": "impact", "role": "decor",
        "allowOverlap": true, "opacity": 1,
    })));
    let figure = ctx.add_at(
        "silhouette",
        create_layer(kind, Value::Object(picture)),
        Place::Above(below),
        None,
    );
    parts.push(figure);
    let tone = input.text("tone").unwrap_or("flat");
    let dark = mix(&ink, &plate, 0.6);
    let settings = if tone == "flat" {
        json!({ "shadowColor": ink, "highlightColor": ink, "midpoint": 0.5, "contrast": 1, "normalize": false })
    } else {
        json!({ "shadowColor": dark, "highlightColor": ink, "midpoint": 0.5, "contrast": 4, "normalize": true })
    };
    let duotone = effect(
        &format!("Impact {tone}"),
        "duotone",
        span(t, end - t),
        LINEAR,
        Value::Null,
        settings,
    );
    let ink_animation = with(duotone, "keepStill", "off");
    ctx.animate(figure, "ink", ink_animation.clone());
    for part in parts {
        ctx.animate(part, "on", show(t));
        ctx.animate(part, "off", hide(end));
    }
    // Measured on the render's own frame times: the frames that show the silhouette in the ink.
    let counted: Vec<String> = [30, 25, 24]
        .iter()
        .map(|fps| {
            let (shown, inked) = inked_frames(&ink_animation, &show(t), &hide(end), *fps);
            format!("{inked} of {shown} frames at {fps} fps")
        })
        .collect();
    ctx.note(format!(
        "silhouette in the ink on {} (render frame times)",
        counted.join(", ")
    ));
    let why = if !input.has("frames") && frames == asked {
        ", the default: the studied hits hold 1 frame at 24 to 25 fps (0.04 s), and 2 at 30 fps (0.067 s) keep one in a render at 15 fps or more"
    } else {
        ""
    };
    let plural = if frames == 1.0 { "" } else { "s" };
    let extra = if drawn.is_empty() {
        String::new()
    } else {
        format!(", {}", drawn.join(", "))
    };
    ctx.note(format!(
        "impact frame {} to {end} s ({frames} frame{plural}{why}): {tone} silhouette {ink} on {plate}{extra}; then {footage_id}'s own frame",
        round_to(t, 3)
    ));
    Ok(Finish {
        tags: flash(),
        ..Finish::at(end)
    })
}
