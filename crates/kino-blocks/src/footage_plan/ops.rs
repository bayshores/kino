//! The edit ops for a footage plan (`engine/footage/ops.js`): plain kino ops (add_layer,
//! group_layers, add_animation, duck_audio) and building blocks (move, recipe), in the order they
//! stack: shots, transitions, hits, title, captions, end card, sound. compose {footage} runs them
//! as one edit, so every layer is a normal layer an agent can change afterwards.
//!
//! Names: shot-N is a shot (a video, or a group of its parts: shot-N-clip, shot-N-blur,
//! shot-N-behind); sound-N a shot's sound when it lives in its own file; music, voice; said-N the
//! captions of shot N; title; end-card; flash-N and hit-N on the beats.

use super::{jmax, jmin, round, whole};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// A number as the original's JSON carries it: whole numbers as integers, NaN and infinities as null.
pub fn num(value: f64) -> Value {
    if !value.is_finite() {
        return Value::Null;
    }
    if value.fract() == 0.0 && value.abs() < 9e15 {
        return json!(value as i64);
    }
    json!(value)
}

/// `value.key` as a number (NaN when it is not one, as JS arithmetic on `undefined` gives).
fn f(value: &Value, key: &str) -> f64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(f64::NAN)
}

/// JS truthiness.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// `a ?? b` on a JSON field: the field unless it is missing or null.
fn present<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|v| !v.is_null())
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// JS `${n}` of a shot number.
fn n_of(shot: &Value) -> String {
    super::js_num(f(shot, "n"))
}

fn show(start: f64) -> Value {
    json!({"kind": "show", "start": num(round(jmax(0.0, start)))})
}

fn hide(start: f64) -> Value {
    json!({"kind": "hide", "start": num(round(start))})
}

fn custom(name: &str, start: f64, duration: f64, from: Value, to: Value, easing: &str) -> Value {
    json!({
        "kind": "custom", "name": name, "start": num(round(jmax(0.0, start))),
        "duration": num(round(jmax(0.02, duration))), "easing": easing, "from": from, "to": to,
    })
}

fn scale_by(value: f64) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("scaleX".into(), num(round(value)));
    map.insert("scaleY".into(), num(round(value)));
    map
}

fn with_x(x: Value, scale: f64) -> Value {
    let mut map = Map::new();
    map.insert("x".into(), x);
    map.extend(scale_by(scale));
    Value::Object(map)
}

/// When a transition's move starts, before the cut at `at` (the moves' own timing).
fn move_lead(name: &str) -> f64 {
    match name {
        "zoom-through" => 0.5,
        "whip-pan" => 0.25,
        "whip-zoom" | "whip-spin" => 0.28,
        "mask-through-shape" => 0.2,
        "subject-matte-wipe" => 0.32,
        "shape-wipe" => 0.3,
        "film-burn" | "light-leak" => 0.3,
        "match-motion" => 0.2,
        _ => f64::NAN,
    }
}

fn kind_is_song(kind: &str) -> bool {
    let mut parts = kind.split('-');
    let ok = |part: Option<&str>| {
        part.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase()))
    };
    let first = parts.next();
    let second = parts.next();
    ok(first) && (second.is_none() || ok(second)) && parts.next().is_none()
}

/// `footageCues(plan, {suffix, endCardStart})`: the song's seams and rests as fitted markers
/// song-<kind>-<n>, and a marker where the end card's text starts.
pub fn footage_cues(plan: &Value, suffix: &str, end_card_start: Option<f64>) -> Vec<Value> {
    let mut cues = Vec::new();
    if let Some(song) = present(plan, "song")
        && suffix.is_empty()
    {
        let mut marks: Vec<(f64, String, Option<f64>)> = song
            .get("seams")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|seam| {
                (
                    f(seam, "at"),
                    text(seam, "kind"),
                    seam.get("weight").and_then(Value::as_f64),
                )
            })
            .collect();
        for rest in song
            .get("rests")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let (from, to) = (f(rest, "from"), f(rest, "to"));
            if from > 0.0
                && marks.iter().any(|mark| (mark.0 - to).abs() < 1e-3)
                && !marks.iter().any(|mark| (mark.0 - from).abs() < 1e-3)
            {
                marks.push((from, "dropout".into(), None));
            }
        }
        let mut sorted: Vec<&(f64, String, Option<f64>)> =
            marks.iter().filter(|mark| kind_is_song(&mark.1)).collect();
        sorted.sort_by(|a, b| super::order(a.0 - b.0));
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (at, kind, weight) in sorted {
            let count = counts.entry(kind.as_str()).or_insert(0);
            *count += 1;
            let mut cue = json!({"name": format!("song-{kind}-{count}"), "time": num(round(*at)), "kind": "marker", "fitted": true});
            if let Some(weight) = weight.filter(|w| (0.0..=1.0).contains(w)) {
                cue["weight"] = num(weight);
            }
            cues.push(cue);
        }
    }
    let end = plan.get("endCard").cloned().unwrap_or(Value::Null);
    if truthy(end.get("text")) {
        let at = end_card_start.unwrap_or(f(&end, "at") + 0.2);
        cues.push(json!({"name": format!("end-card{suffix}"), "time": num(round(jmin(f(plan, "duration"), at))), "kind": "marker"}));
    }
    cues
}

/// `suffixFootageOps(ops, suffix)`: the names a footage edit makes, with `suffix` added, so a
/// second footage scene's layers do not clash with the first one's.
pub fn suffix_footage_ops(ops: &[Value], suffix: &str) -> Vec<Value> {
    let naming = |op: &Value| {
        matches!(
            op.get("op").and_then(Value::as_str),
            Some("add_layer" | "group_layers")
        )
    };
    let mut made: HashSet<String> = HashSet::new();
    for op in ops {
        let kind = op.get("op").and_then(Value::as_str);
        let key = if naming(op) {
            "name"
        } else if matches!(kind, Some("move" | "recipe")) {
            "id"
        } else {
            continue;
        };
        if let Some(name) = op
            .get(key)
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
        {
            made.insert(name.to_string());
        }
    }
    fn rename(value: &Value, made: &HashSet<String>, suffix: &str) -> Value {
        match value {
            Value::String(text) if made.contains(text) => Value::String(format!("{text}{suffix}")),
            Value::Array(list) => {
                Value::Array(list.iter().map(|v| rename(v, made, suffix)).collect())
            }
            other => other.clone(),
        }
    }
    ops.iter()
        .map(|op| {
            let mut copy = op.clone();
            let names = naming(op);
            if let Value::Object(map) = &mut copy {
                for key in [
                    "name", "id", "layer", "layers", "under", "next", "from", "to", "into",
                ] {
                    if key == "name" && !names {
                        continue;
                    }
                    if let Some(value) = map.get(key).filter(|v| !v.is_null()) {
                        let renamed = rename(value, &made, suffix);
                        map.insert(key.into(), renamed);
                    }
                }
            }
            copy
        })
        .collect()
}

struct Handles {
    before: HashMap<String, f64>,
    after: HashMap<String, f64>,
}

/// How far a shot's picture shows before its start and after its end, for the transitions.
fn handles(shots: &[Value]) -> Handles {
    let (mut before, mut after) = (HashMap::new(), HashMap::new());
    for (index, shot) in shots.iter().enumerate() {
        let Some(into) = present(shot, "transition") else {
            continue;
        };
        if index == 0 {
            continue;
        }
        let previous = &shots[index - 1];
        let (mut lead, mut tail) = (0.0, 0.0);
        let length = f(into, "length");
        if truthy(into.get("move")) {
            lead = move_lead(&text(into, "move"));
            tail = length - lead;
        } else if matches!(text(into, "kind").as_str(), "dissolve" | "push-transition") {
            lead = length / 2.0;
            tail = length / 2.0;
        }
        before.insert(n_of(shot), lead);
        after.insert(n_of(previous), tail);
    }
    Handles { before, after }
}

/// A shot's layout box field (`layout.main`, `.backdrop`, `.partner.box`).
fn box_x(layout: &Value, which: &str) -> f64 {
    layout.get(which).map_or(f64::NAN, |b| f(b, "x"))
}

/// `footageOps(plan, clips, {scene})`: the ops for a plan. `clips` maps clip keys to
/// `{src, duration, name, mediaId, sound:{src, own, duration}}`; `scene` goes on every op when the
/// project has more than one scene.
pub fn footage_ops(plan: &Value, clips: &Map<String, Value>, scene: Option<&str>) -> Vec<Value> {
    let mut ops: Vec<Value> = Vec::new();
    let push = |ops: &mut Vec<Value>, mut op: Value| {
        if let Some(scene) = scene {
            op["scene"] = json!(scene);
        }
        ops.push(op);
    };
    let frame = plan.get("frame").cloned().unwrap_or(Value::Null);
    let (w, h) = (f(&frame, "width"), f(&frame, "height"));
    let empty = Vec::new();
    let shots: &Vec<Value> = plan
        .get("shots")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let duration = f(plan, "duration");
    let handle = handles(shots);
    let mut speech_layers: Vec<String> = Vec::new();
    let shot_name = |shot: &Value| format!("shot-{}", n_of(shot));
    let layout_of = |shot: &Value| shot.get("layout").cloned().unwrap_or(Value::Null);
    let loose = |shot: &Value| truthy(layout_of(shot).get("loose"));
    let parts_of = |shot: &Value| -> Vec<String> {
        if loose(shot) {
            vec![format!("shot-{}-blur", n_of(shot)), shot_name(shot)]
        } else {
            vec![shot_name(shot)]
        }
    };
    let null = Value::Null;
    let clip_of = |key: &str| clips.get(key).unwrap_or(&null);
    let title = present(plan, "title");
    let palette = super::treatments::resolve_palette(Some(plan), 1.0);

    for shot in shots {
        let clip = clip_of(&text(shot, "clip"));
        let n = f(shot, "n");
        let lead = handle.before.get(&n_of(shot)).copied().unwrap_or(0.0);
        let tail = handle.after.get(&n_of(shot)).copied().unwrap_or(0.0);
        let (start, end, file_in) = (f(shot, "start"), f(shot, "end"), f(shot, "in"));
        let visible_from = round(jmax(0.0, start - lead));
        let visible_to = round(jmin(duration, end + tail));
        let offset = round(jmax(0.0, file_in - (start - visible_from)));
        let play = round(visible_to - visible_from);
        let media = |of: &Value, file_in: f64| -> Map<String, Value> {
            let mut map = Map::new();
            if let Some(src) = of.get("src") {
                map.insert("src".into(), src.clone());
            }
            if let Some(length) = of.get("duration") {
                map.insert("mediaSourceDuration".into(), length.clone());
            }
            let length = f(of, "duration");
            map.insert("mediaStart".into(), num(visible_from));
            map.insert(
                "mediaOffset".into(),
                num(round(jmin(file_in, jmax(0.0, length - 0.05)))),
            );
            map.insert("mediaDuration".into(), num(play));
            map.insert("mediaFreeze".into(), json!("both"));
            map
        };
        let speech = truthy(shot.get("speech"));
        let moment_out = shot.get("moment").map_or(f64::NAN, |m| f(m, "out"));
        let speech_end = round(start + (moment_out - file_in));
        let sound = present(clip, "sound");
        let own_sound = speech && sound.is_some_and(|s| truthy(s.get("own")));
        let volume = present(shot, "volume").cloned().unwrap_or(json!(1));
        let fade_sound = || {
            vec![
                custom(
                    "Sound in",
                    start,
                    0.03,
                    json!({"volume": 0}),
                    json!({"volume": volume}),
                    "linear",
                ),
                custom(
                    "Sound out",
                    speech_end - 0.03,
                    0.03,
                    json!({"volume": volume}),
                    json!({"volume": 0}),
                    "linear",
                ),
            ]
        };
        let sound_animations = if own_sound { fade_sound() } else { Vec::new() };
        let layout = layout_of(shot);
        let layout_kind = text(&layout, "kind");
        let is_loose = loose(shot);
        let id = shot_name(shot);
        let transition = present(shot, "transition");
        let starts_late = transition.is_some_and(|t| {
            truthy(t.get("move")) || t.get("kind").and_then(Value::as_str) == Some("title")
        });
        let cam_from = round(start + if starts_late { 0.45 } else { 0.0 });
        let next = shots.get(n as usize);
        let move_out = next
            .and_then(|s| present(s, "transition"))
            .filter(|t| truthy(t.get("move")))
            .map_or(0.0, |t| move_lead(&text(t, "move")));
        let cam_to = round(jmax(cam_from + 0.5, end - move_out));
        let cam = present(shot, "camera")
            .cloned()
            .unwrap_or_else(|| json!({"kind": "slow-push", "amount": 0.04, "direction": 1}));
        let cam_kind = text(&cam, "kind");
        let cam_direction = f(&cam, "direction");
        let ramp = present(shot, "ramp").filter(|r| truthy(Some(r)));
        let mut speed_keys = Vec::new();
        if let Some(ramp) = ramp {
            speed_keys.push(custom(
                "Slow motion",
                f(ramp, "at"),
                0.4,
                json!({"speed": 1}),
                json!({"speed": ramp.get("to").cloned().unwrap_or(Value::Null)}),
                "smooth",
            ));
        }
        if let Some(freeze) = shot.get("freezeAt") {
            let from_speed = ramp
                .and_then(|r| present(r, "to"))
                .cloned()
                .unwrap_or(json!(1));
            speed_keys.push(custom(
                "Freeze",
                freeze.as_f64().unwrap_or(f64::NAN) - 0.05,
                0.1,
                json!({"speed": from_speed}),
                json!({"speed": 0}),
                "smooth",
            ));
        }
        // A shot too short to hold still gets no camera move.
        let still = cam_to - cam_from < 1.5;
        let span = cam_to - cam_from;
        let camera_on = |main: &Value| -> Vec<Value> {
            if still || cam_kind == "hold" {
                return Vec::new();
            }
            let x = f(main, "x");
            if cam_kind == "drift" {
                let dx = round(cam_direction * 0.025 * w);
                return vec![custom(
                    "Drift",
                    cam_from,
                    span,
                    with_x(num(x), 1.06),
                    with_x(num(round(x + dx)), 1.06),
                    "smooth",
                )];
            }
            vec![custom(
                "Slow push",
                cam_from,
                span,
                Value::Object(scale_by(1.0)),
                Value::Object(scale_by(1.0 + f(&cam, "amount"))),
                "smooth",
            )]
        };
        if n == 2.0
            && let Some(title) = title
            && title.get("kind").and_then(Value::as_str) == Some("push-through-type")
        {
            let at = f(title, "at");
            let skip_card = palette.as_ref().is_some_and(|p| p.transparent_title_card);
            if !skip_card {
                let card_fill = palette.as_ref().map(|p| p.bg.as_str()).unwrap_or("#0A0A0C");
                push(
                    &mut ops,
                    json!({"op": "add_layer", "layerType": "rectangle", "name": "title-card",
                           "properties": {"x": 0, "y": 0, "width": num(w), "height": num(h), "fill": card_fill},
                           "animations": [show(at), hide(at + f(title, "dur"))]}),
                );
            }
        }
        let accents: Vec<f64> = shot
            .get("accents")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|a| a.as_f64().unwrap_or(f64::NAN))
            .collect();
        let accents_from = |base: f64| -> Vec<Value> {
            accents
                .iter()
                .flat_map(|at| {
                    [
                        custom(
                            "Accent",
                            at - 0.04,
                            0.08,
                            Value::Object(scale_by(base)),
                            Value::Object(scale_by(base * 1.06)),
                            "ease-out",
                        ),
                        custom(
                            "Accent settles",
                            at + 0.04,
                            0.3,
                            Value::Object(scale_by(base * 1.06)),
                            Value::Object(scale_by(base)),
                            "ease-out",
                        ),
                    ]
                })
                .collect()
        };
        let main = layout.get("main").cloned().unwrap_or(Value::Null);
        let spread = |object: &Value| -> Map<String, Value> {
            object.as_object().cloned().unwrap_or_default()
        };
        if layout_kind == "fill" {
            let mut properties = spread(&main);
            properties.extend(media(clip, offset));
            properties.insert("volume".into(), json!(0));
            if ramp.is_some_and(|r| truthy(r.get("blend"))) {
                properties.insert("mediaInterpolation".into(), json!("blend"));
            }
            let mut animations = vec![show(visible_from), hide(visible_to)];
            animations.extend(camera_on(&main));
            animations.extend(sound_animations.clone());
            animations.extend(speed_keys.clone());
            animations.extend(accents_from(if !still && cam_kind == "drift" {
                1.06
            } else {
                1.0
            }));
            push(
                &mut ops,
                json!({"op": "add_layer", "layerType": "video", "name": id, "properties": properties, "animations": animations}),
            );
        } else {
            let mut parts: Vec<String> = Vec::new();
            if layout_kind == "blur-fill" {
                let back = layout.get("backdrop").cloned().unwrap_or(Value::Null);
                let mut properties = Map::new();
                for key in ["x", "y", "width", "height"] {
                    properties.insert(key.into(), back.get(key).cloned().unwrap_or(Value::Null));
                }
                properties.extend(media(clip, offset));
                properties.insert("volume".into(), json!(0));
                properties.insert(
                    "blur".into(),
                    back.get("blur").cloned().unwrap_or(Value::Null),
                );
                properties.insert(
                    "opacity".into(),
                    back.get("opacity").cloned().unwrap_or(Value::Null),
                );
                let mut animations = Vec::new();
                if is_loose {
                    animations.extend([show(visible_from), hide(visible_to)]);
                }
                animations.extend(speed_keys.clone());
                if !still {
                    let x = f(&back, "x");
                    animations.push(custom(
                        "Drift",
                        cam_from,
                        span,
                        json!({"x": num(x)}),
                        json!({"x": num(round(x + cam_direction * 0.012 * w))}),
                        "smooth",
                    ));
                }
                push(
                    &mut ops,
                    json!({"op": "add_layer", "layerType": "video", "name": format!("{id}-blur"), "properties": properties, "animations": animations}),
                );
                parts.push(format!("{id}-blur"));
            } else {
                let partner = layout.get("partner").cloned().unwrap_or(Value::Null);
                let behind = clip_of(&text(&partner, "clip"));
                let partner_box = partner.get("box").cloned().unwrap_or(Value::Null);
                let partner_in = round(f(&partner, "in"));
                let mut properties = spread(&partner_box);
                properties.extend(media(behind, partner_in));
                properties.insert("volume".into(), json!(0));
                properties.insert("blur".into(), num(whole(0.004 * jmax(w, h))));
                properties.insert("opacity".into(), json!(0.75));
                let animations = if still {
                    Vec::new()
                } else {
                    vec![custom(
                        "Push in",
                        cam_from,
                        span,
                        Value::Object(scale_by(1.0)),
                        Value::Object(scale_by(1.05)),
                        "smooth",
                    )]
                };
                push(
                    &mut ops,
                    json!({"op": "add_layer", "layerType": "video", "name": format!("{id}-behind"), "properties": properties, "animations": animations}),
                );
                parts.push(format!("{id}-behind"));
            }
            let card = &main;
            let mut properties = spread(card);
            properties.extend(media(clip, offset));
            properties.insert("volume".into(), json!(0));
            properties.insert(
                "radius".into(),
                layout.get("radius").cloned().unwrap_or(Value::Null),
            );
            properties.insert(
                "shadow".into(),
                json!({"color": "#000000B3", "x": 0, "y": num(whole(0.02 * h)), "blur": num(whole(0.05 * h))}),
            );
            let mut animations = Vec::new();
            if is_loose {
                animations.extend([show(visible_from), hide(visible_to)]);
            }
            animations.extend(sound_animations.clone());
            animations.extend(speed_keys.clone());
            if !still {
                // The card drifts toward the middle of the frame, so it never leaves the safe area.
                let (x, width) = (f(card, "x"), f(card, "width"));
                let toward = w / 2.0 - (x + width / 2.0);
                let way = if toward == 0.0 || toward.is_nan() {
                    cam_direction
                } else {
                    toward
                };
                let sign = if way > 0.0 {
                    1.0
                } else if way < 0.0 {
                    -1.0
                } else {
                    way
                };
                let far = toward.abs();
                let step = jmin(
                    0.02 * w,
                    if far == 0.0 || far.is_nan() {
                        0.01 * w
                    } else {
                        far
                    },
                );
                animations.push(custom(
                    "Drift closer",
                    cam_from,
                    span,
                    with_x(num(x), 1.0),
                    with_x(num(round(x + sign * step)), 1.02),
                    "smooth",
                ));
            }
            let name = if is_loose {
                id.clone()
            } else {
                format!("{id}-clip")
            };
            push(
                &mut ops,
                json!({"op": "add_layer", "layerType": "video", "name": name, "properties": properties, "animations": animations}),
            );
            if !is_loose {
                parts.push(format!("{id}-clip"));
                push(
                    &mut ops,
                    json!({"op": "group_layers", "layers": parts, "name": id}),
                );
                push(
                    &mut ops,
                    json!({"op": "add_animation", "layer": id, "animation": show(visible_from)}),
                );
                push(
                    &mut ops,
                    json!({"op": "add_animation", "layer": id, "animation": hide(visible_to)}),
                );
                for animation in accents_from(1.0) {
                    push(
                        &mut ops,
                        json!({"op": "add_animation", "layer": id, "animation": animation}),
                    );
                }
            }
        }
        if own_sound {
            speech_layers.push(if layout_kind == "fill" || is_loose {
                id.clone()
            } else {
                format!("{id}-clip")
            });
        }
        // The sound of a picture-only clip that has its own sound file.
        if speech
            && let Some(sound) = sound.filter(|s| truthy(Some(s)))
            && !truthy(sound.get("own"))
        {
            let name = format!("sound-{}", n_of(shot));
            let mut properties = Map::new();
            if let Some(src) = sound.get("src") {
                properties.insert("src".into(), src.clone());
            }
            if let Some(length) = sound.get("duration") {
                properties.insert("mediaSourceDuration".into(), length.clone());
            }
            properties.insert("mediaStart".into(), num(start));
            properties.insert("mediaOffset".into(), num(file_in));
            properties.insert("mediaDuration".into(), num(round(speech_end - start)));
            properties.insert("volume".into(), volume.clone());
            push(
                &mut ops,
                json!({"op": "add_layer", "layerType": "audio", "name": name, "properties": properties, "animations": fade_sound()}),
            );
            speech_layers.push(name);
        }
    }

    // ---- transitions ---------------------------------------------------------------------------
    for shot in shots {
        let Some(into) = present(shot, "transition") else {
            continue;
        };
        let n = f(shot, "n");
        let Some(previous) = (n >= 2.0).then(|| shots.get(n as usize - 2)).flatten() else {
            continue;
        };
        let kind = text(into, "kind");
        if kind == "cut" || kind == "title" {
            continue;
        }
        let (from, to) = (shot_name(previous), shot_name(shot));
        let at = f(into, "at");
        let length = f(into, "length");
        if truthy(into.get("move")) {
            let name = text(into, "move");
            let start = round(at - move_lead(&name));
            let point = |of: &Value| -> Option<Value> {
                present(of, "focus").and_then(Value::as_array).map(|p| {
                    let at = |i: usize| p.get(i).and_then(Value::as_f64).unwrap_or(f64::NAN);
                    json!([num(whole(at(0) * 100.0)), num(whole(at(1) * 100.0))])
                })
            };
            let mut op = json!({"op": "move", "name": name, "id": format!("cut-{}", n_of(shot)), "at": num(start), "dur": num(length), "seed": num(n)});
            op["from"] = json!(from);
            op["to"] = json!(to);
            let focus = match name.as_str() {
                "mask-through-shape" | "subject-matte-wipe" => point(shot),
                "zoom-through" | "whip-zoom" => point(previous),
                _ => None,
            };
            if let Some(point) = focus {
                op["point"] = point;
            }
            if name == "shape-wipe" {
                let shape = match kind.as_str() {
                    "clock-wipe" => "clock",
                    "diamond-wipe" => "diamond",
                    "barn-wipe" => "barn",
                    _ => "iris",
                };
                op["shape"] = json!(shape);
                op["edge"] = json!("glow");
            }
            if matches!(
                name.as_str(),
                "film-burn" | "light-leak" | "subject-matte-wipe"
            ) && let Some(p) = &palette
            {
                op["color"] = json!(p.accent);
            }
            push(&mut ops, op);
            continue;
        }
        let half = length / 2.0;
        let fade_to = |layer: &str, value: f64| -> Value {
            if layer.ends_with("-blur") {
                shots
                    .iter()
                    .find(|entry| format!("shot-{}-blur", n_of(entry)) == layer)
                    .and_then(|entry| entry.get("layout"))
                    .and_then(|l| present(l, "backdrop"))
                    .and_then(|b| present(b, "opacity"))
                    .cloned()
                    .unwrap_or_else(|| num(value))
            } else {
                num(value)
            }
        };
        let add = |ops: &mut Vec<Value>, layer: &str, animation: Value| {
            push(
                ops,
                json!({"op": "add_animation", "layer": layer, "animation": animation}),
            );
        };
        match kind.as_str() {
            "dissolve" => {
                for layer in parts_of(shot) {
                    let animation = custom(
                        "Dissolve in",
                        at - half,
                        length,
                        json!({"opacity": 0}),
                        json!({"opacity": fade_to(&layer, 1.0)}),
                        "smooth",
                    );
                    add(&mut ops, &layer, animation);
                }
            }
            "fade-black" => {
                for layer in parts_of(previous) {
                    let animation = custom(
                        "Fade to black",
                        at - half,
                        half,
                        json!({"opacity": fade_to(&layer, 1.0)}),
                        json!({"opacity": 0}),
                        "ease-in",
                    );
                    add(&mut ops, &layer, animation);
                }
                for layer in parts_of(shot) {
                    let animation = custom(
                        "Fade up",
                        at,
                        half,
                        json!({"opacity": 0}),
                        json!({"opacity": fade_to(&layer, 1.0)}),
                        "ease-out",
                    );
                    add(&mut ops, &layer, animation);
                }
            }
            "blur-through" => {
                let amount = num(whole(0.025 * jmax(w, h)));
                for layer in parts_of(previous)
                    .into_iter()
                    .filter(|l| !l.ends_with("-blur"))
                {
                    let animation = custom(
                        "Blur out",
                        at - half,
                        half,
                        json!({"blur": 0}),
                        json!({"blur": amount}),
                        "ease-in",
                    );
                    add(&mut ops, &layer, animation);
                }
                for layer in parts_of(shot).into_iter().filter(|l| !l.ends_with("-blur")) {
                    let animation = custom(
                        "Blur in",
                        at,
                        half,
                        json!({"blur": amount}),
                        json!({"blur": 0}),
                        "ease-out",
                    );
                    add(&mut ops, &layer, animation);
                }
            }
            "flash" => {
                // Sized by the leaving shot's brightness (plan.js flashPeak).
                let peak = present(into, "peak").cloned().unwrap_or(json!(0.9));
                push(
                    &mut ops,
                    json!({"op": "add_layer", "layerType": "rectangle", "name": format!("flash-{}", n_of(shot)),
                           "properties": {"x": 0, "y": 0, "width": num(w), "height": num(h), "fill": "#FFFFFF", "opacity": 0},
                           "animations": [show(at - 0.08),
                                          custom("Flash", at - 0.08, 0.08, json!({"opacity": 0}), json!({"opacity": peak}), "ease-in"),
                                          custom("Flash fades", at, 0.2, json!({"opacity": peak}), json!({"opacity": 0}), "ease-out"),
                                          hide(at + 0.22)]}),
                );
            }
            "glitch-hit" => {
                // The leaving shot glitches out into the cut.
                push(
                    &mut ops,
                    json!({"op": "add_animation", "layer": from, "preset": "preset-glitch", "mode": "out", "start": num(round(at - 0.45)), "duration": 0.45}),
                );
            }
            "push-transition" => {
                let box_of = |of: &Value| -> f64 {
                    let layout = layout_of(of);
                    if text(&layout, "kind") == "fill" {
                        box_x(&layout, "main")
                    } else if let Some(back) = present(&layout, "backdrop") {
                        f(back, "x")
                    } else {
                        layout
                            .get("partner")
                            .and_then(|p| p.get("box"))
                            .map_or(f64::NAN, |b| f(b, "x"))
                    }
                };
                let (from_x, to_x) = (box_of(previous), box_of(shot));
                // The way the incoming footage moves, measured (plan.js), else one steady way.
                let direction = present(into, "direction")
                    .and_then(Value::as_f64)
                    .unwrap_or(-1.0);
                let off = custom(
                    "Pushed off",
                    at - half,
                    length,
                    json!({"x": num(from_x)}),
                    json!({"x": num(round(from_x + direction * w))}),
                    "ease-in-out",
                );
                add(&mut ops, &from, off);
                let on = custom(
                    "Pushed in",
                    at - half,
                    length,
                    json!({"x": num(round(to_x - direction * w))}),
                    json!({"x": num(to_x)}),
                    "ease-in-out",
                );
                add(&mut ops, &to, on);
            }
            _ => {}
        }
    }

    // ---- hits on the beat -----------------------------------------------------------------------
    for (index, hit) in plan
        .get("hits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let at = f(hit, "at");
        match hit.get("kind").and_then(Value::as_str) {
            Some("rgb-split") => {
                let strength = present(hit, "strength").cloned().unwrap_or(json!(0.45));
                push(
                    &mut ops,
                    json!({"op": "move", "name": "rgb-split-hit", "id": format!("hit-{}", index + 1),
                           "layer": format!("shot-{}", super::js_num(f(hit, "shot"))), "at": num(at), "strength": strength}),
                );
            }
            Some("flash") => {
                let near_cut = shots.iter().any(|shot| {
                    present(shot, "transition").is_some_and(|t| {
                        t.get("kind").and_then(Value::as_str) == Some("flash")
                            && (f(t, "at") - at).abs() < 0.5
                    })
                });
                if near_cut {
                    continue;
                }
                let peak = present(hit, "peak").cloned().unwrap_or(json!(0.85));
                push(
                    &mut ops,
                    json!({"op": "add_layer", "layerType": "rectangle", "name": format!("flash-hit-{}", index + 1),
                           "properties": {"x": 0, "y": 0, "width": num(w), "height": num(h), "fill": "#FFFFFF", "opacity": 0},
                           "animations": [show(at - 0.05),
                                          custom("Flash", at - 0.05, 0.05, json!({"opacity": 0}), json!({"opacity": peak}), "ease-in"),
                                          custom("Flash fades", at, 0.22, json!({"opacity": peak}), json!({"opacity": 0}), "ease-out"),
                                          hide(at + 0.25)]}),
                );
            }
            _ => {}
        }
    }
    if let Some(piece) = present(plan, "setPiece")
        && piece.get("name").and_then(Value::as_str) == Some("tile-ring")
    {
        let on = f(piece, "shot");
        let mut others: Vec<Value> = Vec::new();
        for shot in shots.iter().filter(|shot| f(shot, "n") != on) {
            let id = clip_of(&text(shot, "clip")).get("mediaId").cloned();
            if let Some(id) = id.filter(|id| truthy(Some(id)))
                && !others.contains(&id)
            {
                others.push(id);
            }
        }
        others.truncate(6);
        let mut op = json!({"op": "move", "name": "tile-ring", "id": "tile-ring", "layer": format!("shot-{}", super::js_num(on)),
                            "at": piece.get("at").cloned().unwrap_or(Value::Null), "dur": piece.get("dur").cloned().unwrap_or(Value::Null), "ending": "fade"});
        if !others.is_empty() {
            op["pictures"] = Value::Array(others);
        }
        push(&mut ops, op);
    }

    // ---- sound -------------------------------------------------------------------------------------
    if let Some(voice) = present(plan, "voice") {
        let start = f(voice, "start");
        let mut properties = Map::new();
        if let Some(src) = voice.get("src") {
            properties.insert("src".into(), src.clone());
        }
        if let Some(length) = voice.get("duration") {
            properties.insert("mediaSourceDuration".into(), length.clone());
        }
        properties.insert("mediaStart".into(), num(start));
        properties.insert("mediaOffset".into(), json!(0));
        properties.insert(
            "mediaDuration".into(),
            num(round(jmin(f(voice, "duration"), duration - start))),
        );
        properties.insert("volume".into(), json!(1));
        push(
            &mut ops,
            json!({"op": "add_layer", "layerType": "audio", "name": "voice", "properties": properties}),
        );
        speech_layers.push("voice".into());
    }
    if let Some(music) = present(plan, "music") {
        let start = f(music, "start");
        let start = if start.is_finite() {
            start.max(0.0)
        } else {
            0.0
        };
        let offset = f(music, "offset");
        let offset = if offset.is_finite() {
            offset.max(0.0)
        } else {
            0.0
        };
        let source_dur = f(music, "duration");
        let source_dur = if source_dur.is_finite() {
            source_dur.max(0.0)
        } else {
            0.0
        };
        let raw_len = jmin(duration - start, source_dur - offset);
        let length = if raw_len.is_finite() {
            round(raw_len.max(0.0))
        } else {
            0.0
        };
        let default_level = if speech_layers.is_empty() {
            1.0
        } else {
            kino_audio_plan::mix::BED_VOLUME
        };
        let level_num = music
            .get("volume")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(default_level);
        let level = num(round(level_num));
        let mut properties = Map::new();
        if let Some(src) = music.get("src") {
            properties.insert("src".into(), src.clone());
        }
        if let Some(value) = music.get("duration") {
            properties.insert("mediaSourceDuration".into(), value.clone());
        }
        properties.insert("mediaStart".into(), num(start));
        properties.insert("mediaOffset".into(), num(offset));
        properties.insert("mediaDuration".into(), num(length));
        properties.insert("volume".into(), level.clone());

        // Derive music fade-in, fade-out, and ending ease from `plan_fit_music` + `song_ending_plan`
        // rather than hardcoded 0.6 s / 1.8 s fades.
        let bpm = music
            .get("bpm")
            .and_then(Value::as_f64)
            .or_else(|| plan.get("bpm").and_then(Value::as_f64))
            .filter(|v| v.is_finite() && *v > 20.0);
        let beat_sec = bpm.map(|b| 60.0 / b).unwrap_or(0.5);
        let bar_sec = beat_sec * 4.0;
        let payoff = music
            .get("payoff")
            .and_then(Value::as_f64)
            .or_else(|| music.get("drop").and_then(Value::as_f64))
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let fps = plan
            .get("fps")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(30.0);

        let animations: Vec<Value> = if length > 0.05 && level_num > 0.0 {
            let fit_input = kino_audio_plan::music::FitMusicPlanInput {
                sections: Vec::new(),
                seams: Vec::new(),
                seconds: source_dur.max(length),
                whole: false,
                bar: bar_sec,
                beat: beat_sec,
                downbeat: offset % bar_sec,
                payoff,
                turn: None,
                end: start + length,
                bars: None,
                drop: None,
                plan: kino_audio_plan::music::FitMusicPlanKind::Stop,
                pinned: false,
                roomy: None,
                free: false,
                floor: (start + (length * 0.5).max(0.5)).min(start + length),
                fps,
            };
            let fit_plan = kino_audio_plan::plan_fit_music(&fit_input).ok();
            let ending_plan = kino_audio_plan::song_ending_plan(
                payoff,
                bar_sec,
                beat_sec,
                start + length,
                start,
                start + source_dur.max(length),
                (start + (length * 0.5).max(0.5)).min(start + length),
                fps,
            );

            let fade_in = fit_plan
                .as_ref()
                .and_then(|fp| fp.pieces.first())
                .map(|p| p.fade_in)
                .filter(|&d| d.is_finite() && d > 0.05)
                .unwrap_or_else(|| round((beat_sec * 0.5).clamp(0.15, 0.5)));
            let fade_in = round(fade_in.min((length * 0.2).max(0.05)));

            let (fade_out_start, fade_out_dur, fade_out_ease) =
                if let Some(ring) = &ending_plan.ring {
                    let dur = round(
                        ring.tail
                            .clamp(
                                kino_audio_plan::music::RING_MIN,
                                kino_audio_plan::music::RING_MAX,
                            )
                            .min((length * 0.35).max(0.05)),
                    );
                    let out_start = round(ring.at.clamp(start, (start + length - dur).max(start)));
                    (out_start, dur, kino_audio_plan::music::RING_EASE)
                } else if ending_plan.taken {
                    let dur = round((beat_sec * 0.75).clamp(0.25, 0.55).min(length * 0.25));
                    let out_start = round((ending_plan.end - dur).max(start));
                    (out_start, dur, "ease-in")
                } else {
                    let dur = round((beat_sec * 2.0).clamp(0.3, (length * 0.25).min(1.2)));
                    let out_start = round((start + length - dur).max(start));
                    (out_start, dur, "quart-out")
                };

            vec![
                json!({"kind": "in", "name": "Music in", "start": num(start), "duration": num(fade_in), "easing": "ease-out", "from": {"volume": 0}, "to": {"volume": level}}),
                json!({"kind": "out", "name": "Music out", "start": num(fade_out_start), "duration": num(fade_out_dur), "easing": fade_out_ease, "from": {"volume": level}, "to": {"volume": 0}}),
            ]
        } else {
            Vec::new()
        };

        push(
            &mut ops,
            json!({"op": "add_layer", "layerType": "audio", "name": "music", "properties": properties,
            "animations": animations}),
        );
        if length > 0.0 && !speech_layers.is_empty() {
            let under = music.get("under").cloned();
            let mut op =
                json!({"op": "duck_audio", "layer": "music", "under": speech_layers, "fade": 0.25});
            if let Some(under) = under {
                op["to"] = under;
            }
            push(&mut ops, op);
        }
        // The song's beats become the project's rhythm and beat cues.
        if length > 0.0 {
            push(&mut ops, json!({"op": "detect_beats", "layer": "music"}));
        }

        // Opt-out song-fitted sound design on strong hits when real audio/SFX assets exist.
        let sound_design_enabled = plan.get("soundDesign").and_then(Value::as_bool) != Some(false)
            && plan.get("noSoundDesign").and_then(Value::as_bool) != Some(true);
        if length > 0.0 && sound_design_enabled {
            let mut strong_hits: Vec<(f64, f64)> = plan
                .get("hits")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|h| {
                    if let Some(t) = h.as_f64() {
                        Some((t, 1.0))
                    } else {
                        let w = h.get("weight").and_then(Value::as_f64).unwrap_or(1.0);
                        (w.is_finite() && w >= kino_audio_plan::music::STRONG_WEIGHT)
                            .then(|| h.get("at").and_then(Value::as_f64).map(|t| (t, w)))
                            .flatten()
                    }
                })
                .filter(|(t, _)| t.is_finite() && *t >= start && *t < start + length)
                .collect();
            strong_hits.sort_by(|a, b| a.0.total_cmp(&b.0));

            let real_sfx: Vec<Value> = plan
                .get("sfx")
                .or_else(|| plan.get("sounds"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|s| {
                    s.get("src")
                        .and_then(Value::as_str)
                        .is_some_and(|src| !src.trim().is_empty())
                })
                .cloned()
                .collect();

            if !real_sfx.is_empty() && !strong_hits.is_empty() {
                push(
                    &mut ops,
                    json!({
                        "op": "place_sounds",
                        "at": "all",
                        "sounds": real_sfx,
                        "hits": strong_hits.iter().map(|&(t, _)| num(round(t))).collect::<Vec<_>>(),
                    }),
                );
            }

            // Pick the strongest non-opening hit (ignoring hits right at t = 0) for song_move.
            let opening_guard = start + (beat_sec * 1.5).max(0.5);
            let peak_hit = strong_hits
                .iter()
                .copied()
                .filter(|&(t, _)| t > opening_guard)
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.total_cmp(&a.0)));
            if plan.get("songMoves").and_then(Value::as_bool) != Some(false)
                && let Some((peak_at, _)) = peak_hit
            {
                push(
                    &mut ops,
                    json!({
                        "op": "song_move",
                        "layer": "music",
                        "at": num(round(peak_at)),
                        "kind": "cut-out",
                    }),
                );
            }
        }
    }

    // ---- the title, the captions and the end card ------------------------------------------------
    if let Some(title) = title {
        let at = f(title, "at");
        let dur = f(title, "dur");
        let words = title.get("text").cloned().unwrap_or(Value::Null);
        if title.get("kind").and_then(Value::as_str) == Some("push-through-type") {
            let mut op = json!({"op": "move", "name": "push-through-type", "id": "title", "text": words,
                       "next": format!("shot-{}", super::js_num(f(title, "over"))), "at": num(at), "dur": num(dur)});
            if let Some(p) = &palette {
                op["color"] = json!(p.text);
                op["accent"] = json!(p.accent);
            }
            push(&mut ops, op);
        } else {
            let mut op = json!({"op": "recipe", "name": "headline-reveal", "id": "title", "text": words,
                                "at": num(round(at + 0.1)), "dur": num(round(dur + 0.4))});
            if let Some(enter) = title.get("enter") {
                op["enter"] = enter.clone();
            }
            push(&mut ops, op);
        }
    }
    for (index, caption) in plan
        .get("captions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let first = caption
            .get("words")
            .and_then(|w| w.get(0))
            .map_or(f64::NAN, |word| f(word, "at"));
        let id = if truthy(caption.get("voice")) {
            "said-voice".to_string()
        } else {
            match present(caption, "shot") {
                Some(shot) => format!("said-{}", super::js_num(shot.as_f64().unwrap_or(f64::NAN))),
                None => format!("said-{}", index + 1),
            }
        };
        let mut op = json!({"op": "move", "name": "caption-words", "id": id, "at": num(first),
                            "words": caption.get("words").cloned().unwrap_or(Value::Null)});
        if let Some(energy) = caption.get("energy") {
            op["energy"] = energy.clone();
        }
        // A shot's captions end with the shot.
        if let Some(until) = present(caption, "until").filter(|u| truthy(Some(u))) {
            op["dur"] = num(round(until.as_f64().unwrap_or(f64::NAN) - first));
        }
        push(&mut ops, op);
    }
    let end = plan.get("endCard").cloned().unwrap_or(Value::Null);
    if truthy(end.get("text"))
        && let Some(last) = shots.last()
    {
        let at = f(&end, "at");
        // The last shot softens and darkens under the end card. Start right at `at` with the
        // wordmark so there is no empty blurred frame before the title enters.
        for layer in parts_of(last).into_iter().filter(|l| !l.ends_with("-blur")) {
            let animation = custom(
                "Soften for the end",
                at,
                0.7,
                json!({"blur": 0, "opacity": 1}),
                json!({"blur": num(whole(0.012 * jmax(w, h))), "opacity": 0.4}),
                "ease-out",
            );
            push(
                &mut ops,
                json!({"op": "add_animation", "layer": layer, "animation": animation}),
            );
        }
        // The title as a wordmark, with the end line under it.
        let mut op = json!({"op": "recipe", "name": "logo-sting", "id": "end-card", "text": end.get("text").cloned().unwrap_or(Value::Null)});
        if truthy(end.get("sub")) {
            op["tagline"] = end["sub"].clone();
        }
        op["at"] = num(round(at));
        push(&mut ops, op);
    }
    // ---- the deck's made graphics (cards.js) ------------------------------------------------------
    let cards = plan
        .get("cards")
        .and_then(|c| c.get("ops"))
        .and_then(Value::as_array);
    for op in cards.into_iter().flatten() {
        push(&mut ops, op.clone());
    }
    ops
}
