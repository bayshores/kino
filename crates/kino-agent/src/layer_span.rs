//! When a layer is on screen. A person says "this title from 1 s for 2 s"; the document says it
//! with a Show and a Hide step (or, for a clip, with the time its media plays). `add_layer` and
//! `update_layer` take the plain words and write whichever fits the layer.

use kino_anim::{effective_media_duration, has_media_play, retime_behavior, shown_range};
use kino_schema::{Animation, Document, LayerType};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::translate::time_from_text;

const FROM: &[&str] = &["start", "startTime", "showAt", "at", "delay"];
const UNTIL: &[&str] = &["end", "endTime", "hideAt", "until"];
const LONG: &[&str] = &["duration", "dur"];

/// Where a translated `update_layer` keeps the times it asks for, until `retime` sees the layer.
const ASKED: &str = "onScreen";

/// Two times this close are the same moment.
const SAME: f64 = 0.02;

/// The most animations a receipt line names.
const NAMED: usize = 4;

/// The Show and Hide steps `op` (an `add_layer`) asks for with its time words, taken out of `op`
/// and `props`. A video or audio layer gets its media times instead, and no steps.
pub fn take(
    op: &mut Map<String, Value>,
    props: &mut Map<String, Value>,
    fixes: &mut Vec<String>,
) -> Vec<Value> {
    let layer_type = op.get("layerType").and_then(Value::as_str).unwrap_or("");
    let plays = matches!(layer_type, "video" | "audio");
    // On a layer that plays no media these two can only mean the layer's own time.
    let (media_from, media_long): (&[&'static str], &[&'static str]) =
        if plays || layer_type.is_empty() {
            (&[], &[])
        } else {
            (&["mediaStart"], &["mediaDuration"])
        };
    let mut said = Vec::new();
    let mut time = |names: &[&'static str], more: &[&'static str]| {
        names.iter().chain(more).find_map(|name| {
            let place = if op.get(*name).is_some_and(|v| seconds(v).is_some()) {
                &mut *op
            } else {
                &mut *props
            };
            let value = place.get(*name).and_then(seconds)?;
            place.remove(*name);
            said.push(*name);
            Some(value)
        })
    };
    let from = time(FROM, media_from);
    let until = time(UNTIL, &[]);
    let long = time(LONG, media_long);
    if said.is_empty() {
        return Vec::new();
    }
    let start = from.unwrap_or(0.0).max(0.0);
    let end = until.or(long.map(|long| start + long));
    if plays {
        for key in ["mediaStart", "mediaOffset", "mediaDuration"] {
            if let Some(value) = op.remove(key) {
                props.entry(key).or_insert(value);
            }
        }
        let place = from.and_then(|_| place_in_file(props, start));
        props.entry("mediaStart").or_insert(json!(start));
        slips(&mut said);
        if !said.is_empty() {
            fixes.push(format!("{} -> start, duration", said.join(", ")));
        }
        fixes.extend(place);
        if let Some(end) = end {
            fixes.extend(own_length(props, round(end - start)));
            props
                .entry("mediaDuration")
                .or_insert(json!(round(end - start)));
        }
        return Vec::new();
    }
    let mut steps = Vec::new();
    if start > 0.0 {
        steps.push(json!({ "name": "Show", "kind": "show", "start": round(start) }));
    }
    if let Some(end) = end {
        steps.push(json!({ "name": "Hide", "kind": "hide", "start": round(end) }));
    }
    slips(&mut said);
    if !said.is_empty() {
        fixes.push(format!("{} -> show and hide steps", said.join(", ")));
    }
    steps
}

/// `start` with `duration` or `end` is how a layer's time is said; only another word is a slip.
fn slips(said: &mut Vec<&'static str>) {
    said.retain(|word| !matches!(*word, "start" | "duration" | "end"));
}

/// What `update_layer {mediaStart}` alone did to a clip or sound: it moved it in the video, which
/// is often sent to mean the place in its file.
pub fn moved_by_media_start(doc: &Document, op: &Value) -> Option<String> {
    if op.get(ASKED).is_some() {
        return None;
    }
    let to = op["properties"].get("mediaStart").and_then(seconds)?;
    let layer = (doc.scenes.iter().flat_map(|scene| &scene.layers))
        .find(|layer| op["type"] == "update_layer" && op["layerId"] == layer.id.as_str())?;
    let plays = has_media_play(layer) || layer.layer_type == LayerType::Audio;
    let from = layer.media_start;
    (plays && (to - from).abs() >= SAME).then(|| {
        format!(
            "{} now starts at {} s of the video (was {} s). To start later in its file, send start:{} and mediaOffset",
            layer.name,
            round(to),
            round(from),
            round(from)
        )
    })
}

/// `start` says when a clip or sound plays, so a `mediaStart` given with it and not the same can
/// only be the place in its file, which is `mediaOffset`. Takes it out of `props`; the line says
/// what became of it.
fn place_in_file(props: &mut Map<String, Value>, start: f64) -> Option<String> {
    let given = props.get("mediaStart").and_then(seconds)?;
    if (given - start).abs() < SAME {
        return None;
    }
    props.remove("mediaStart");
    let start = round(start);
    if let Some(offset) = props.get("mediaOffset").and_then(seconds) {
        return Some(format!(
            "mediaStart {given} left out: it plays at start {start} s, from {offset} s into its file (mediaOffset)"
        ));
    }
    props.insert("mediaOffset".into(), json!(given));
    Some(format!(
        "mediaStart {given} -> mediaOffset {given}: it plays at start {start} s, from {given} s into its file"
    ))
}

/// The line for a `mediaDuration` that is not as long as the time words say.
fn own_length(props: &Map<String, Value>, long: f64) -> Option<String> {
    let given = props.get("mediaDuration").and_then(seconds)?;
    ((given - long).abs() >= SAME)
        .then(|| format!("it plays for mediaDuration {given} s, not {long} s"))
}

/// Takes out the Hide step of each new layer that stays to its scene's end: it hides nothing.
/// Read once the whole edit is in, for the length the scene has then.
pub fn drop_end_hides(before: &Document, after: &mut Document) {
    let old: std::collections::HashSet<&str> = (before.scenes.iter())
        .flat_map(|scene| scene.layers.iter().map(|layer| layer.id.as_str()))
        .collect();
    for scene in &mut after.scenes {
        let end = scene.duration;
        for layer in &mut scene.layers {
            if !old.contains(layer.id.as_str()) {
                layer.animations.retain(|a| !hides_at(a, end));
            }
        }
    }
}

/// Whether this is the plain step `take` and `retime` write, at `end`, a scene's last moment.
fn hides_at(animation: &Animation, end: f64) -> bool {
    matches!(animation, Animation::Hide(_))
        && animation.name() == "Hide"
        && (animation.start() - end).abs() < SAME
}

/// The op that makes an empty scene long enough for the layer `ops` starts with, when its hide
/// step (one of the next ops) comes after the scene's end.
pub fn longer_scene(doc: &Document, ops: &[Value]) -> Option<(Value, String)> {
    let (add, after) = ops
        .split_first()
        .filter(|(add, _)| add["type"] == "add_layer")?;
    let scene = (doc.scenes.iter()).find(|s| add["sceneId"] == s.id.as_str())?;
    if !scene.layers.is_empty() {
        return None;
    }
    let end = after
        .iter()
        .take_while(|op| op["type"] == "add_animation")
        .filter(|op| op["layerId"] == add["properties"]["id"])
        .map(|op| {
            if op["animation"].is_object() {
                &op["animation"]
            } else {
                op
            }
        })
        .filter(|step| step["kind"] == "hide")
        .filter_map(|step| step["start"].as_f64())
        .fold(0.0, f64::max);
    (end > scene.duration).then(|| {
        let op = json!({ "type": "update_scene", "sceneId": scene.id, "properties": { "duration": end } });
        let note = format!(
            "the scene is {} s long now (was {} s), for its only layer",
            round(end),
            round(scene.duration)
        );
        (op, note)
    })
}

/// Takes the time words of an `update_layer` out of `op` and `props`, for `retime` to read once
/// the layer is at hand.
pub fn take_later(op: &mut Map<String, Value>, props: &mut Map<String, Value>) {
    let mut asked = Map::new();
    for (names, key) in [(FROM, "start"), (UNTIL, "end"), (LONG, "duration")] {
        for name in names {
            let Some(value) = [&*op, &*props]
                .iter()
                .find_map(|place| place.get(*name).and_then(seconds))
            else {
                continue;
            };
            op.remove(*name);
            props.remove(*name);
            asked.insert(key.into(), json!(value));
            break;
        }
    }
    if !asked.is_empty() {
        op.insert(ASKED.into(), Value::Object(asked));
    }
}

/// What an `update_layer` with new times becomes.
pub struct Retimed {
    /// The op that moves the layer in time.
    pub times: Value,
    /// The op's other properties, when it has any.
    pub rest: Option<Value>,
    pub note: String,
}

/// The times an `update_layer` asks for, on the layer as `doc` has it: its show and hide steps
/// (or its media times) move, and the animations that started or ended with them move along.
/// `None` when the op asks for no times.
pub fn retime(doc: &Document, op: &Value) -> Option<Result<Retimed, String>> {
    let asked = op.get(ASKED)?;
    let id = op["layerId"].as_str().unwrap_or("");
    let (scene, layer) = doc
        .scenes
        .iter()
        .find_map(|s| Some((s, s.layers.iter().find(|l| l.id == id)?)))?;
    let said = |key: &str| asked.get(key).and_then(Value::as_f64);
    let plays = has_media_play(layer) || layer.layer_type == LayerType::Audio;
    let steps = |show: bool| {
        layer.animations.iter().any(|a| match a {
            Animation::Show(_) => show && a.is_enabled(),
            Animation::Hide(_) => !show && a.is_enabled(),
            _ => false,
        })
    };
    let (mut from, mut to) = if plays {
        let end = layer.media_start + effective_media_duration(layer);
        (layer.media_start, end.min(scene.duration))
    } else {
        shown_range(layer, scene.duration).unwrap_or((0.0, scene.duration))
    };
    // Without a step, the entrance and the exit say when the layer comes and goes.
    let (mut opens, mut closes) = (plays || steps(true), plays || steps(false));
    if !opens
        && let Some(first) = (layer.animations.iter())
            .filter(|a| matches!(a, Animation::In(_)))
            .map(Animation::start)
            .reduce(f64::min)
    {
        (from, opens) = (first, true);
    }
    if !closes
        && let Some(last) = (layer.animations.iter())
            .filter(|a| matches!(a, Animation::Out(_)))
            .map(end_of)
            .reduce(f64::max)
    {
        (to, closes) = (last, true);
    }
    let start = said("start").unwrap_or(from).max(0.0);
    let slide = start - from;
    let end = said("end")
        .or(said("duration").map(|long| start + long))
        .or(closes.then_some(to + slide));
    if end.is_some_and(|end| end <= start) {
        return Some(Err(format!(
            "{} would end at {} s, before it starts at {} s: give duration, or an end after start.",
            layer.name,
            round(end.unwrap_or(0.0)),
            round(start)
        )));
    }
    let mut next = layer.clone();
    let (mut moved, mut kept) = (Vec::new(), Vec::new());
    for animation in &mut next.animations {
        let (was, was_end) = (animation.start(), end_of(animation));
        let at_start = (was - from).abs() < SAME;
        let at_end = (was_end - to).abs() < SAME;
        let leaves = matches!(animation, Animation::Out(_)) && at_end;
        match end {
            Some(end) if at_start && at_end && was_end > was => {
                set_times(animation, start, Some(end - start));
            }
            Some(end) if (at_end && !at_start) || leaves => {
                set_times(animation, (was + end - to).max(start), None);
            }
            // A layer that was simply always there may hold animations timed to the scene.
            _ if at_start || opens || was < start => {
                set_times(animation, (was + slide).max(0.0), None);
            }
            _ => {}
        }
        if !matches!(animation, Animation::Show(_) | Animation::Hide(_)) {
            let same = animation.start() == was && end_of(animation) == was_end;
            let list = if same { &mut kept } else { &mut moved };
            list.push(animation.name().to_string());
        }
    }
    let mut props = Map::new();
    if plays {
        props.insert("mediaStart".into(), json!(round(start)));
        if said("end").is_some() || said("duration").is_some() {
            let long = end.unwrap_or(to) - start;
            props.insert("mediaDuration".into(), json!(round(long)));
        }
    } else {
        let step = |kind: &str, name: &str, at: f64| {
            serde_json::from_value::<Animation>(json!({
                "id": format!("anim-{}", &Uuid::new_v4().to_string()[..8]),
                "kind": kind, "name": name, "start": round(at)
            }))
            .ok()
        };
        let shown = |layer: &kino_schema::Layer| {
            shown_range(layer, scene.duration).unwrap_or((0.0, scene.duration))
        };
        if (shown(&next).0 - start).abs() >= SAME {
            next.animations.extend(step("show", "Show", start));
        }
        if let Some(end) = end
            && (end - scene.duration).abs() >= SAME
            && (shown(&next).1 - end).abs() >= SAME
        {
            next.animations.extend(step("hide", "Hide", end));
        }
        next.animations.retain(|a| !hides_at(a, scene.duration));
    }
    if next.animations != layer.animations {
        props.insert("animations".into(), json!(next.animations));
    }
    let mut others = op["properties"].as_object().cloned().unwrap_or_default();
    let mut clash = None;
    if plays {
        clash = said("start").and_then(|start| place_in_file(&mut others, start));
        if let (Some(end), true) = (end, props.contains_key("mediaDuration")) {
            clash = clash.or(own_length(&others, round(end - start)));
        }
    }
    let rest = (!others.is_empty()).then(|| {
        let mut rest = op.clone();
        rest["properties"] = Value::Object(others);
        if let Some(rest) = rest.as_object_mut() {
            rest.remove(ASKED);
        }
        rest
    });
    let mut note = format!(
        "{} {} {}-{} s (was {}-{} s)",
        layer.name,
        if plays { "plays" } else { "is on screen" },
        round(start),
        round(end.unwrap_or(scene.duration)),
        round(from),
        round(to)
    );
    if let Some(clash) = clash {
        note.push_str(&format!("; {clash}"));
    }
    for (names, what) in [(moved, "moved with it"), (kept, "not moved")] {
        if !names.is_empty() {
            note.push_str(&format!("; {what}: {}", short_list(&names)));
        }
    }
    Some(Ok(Retimed {
        times: json!({ "type": "update_layer", "sceneId": scene.id, "layerId": id, "properties": props }),
        rest,
        note,
    }))
}

fn short_list(names: &[String]) -> String {
    let more = names.len().saturating_sub(NAMED);
    let shown = names[..names.len() - more].join(", ");
    if more == 0 {
        shown
    } else {
        format!("{shown} +{more}")
    }
}

/// When an animation is over, in scene seconds: its start, for one that takes no time.
pub(crate) fn end_of(animation: &Animation) -> f64 {
    animation.start()
        + match animation {
            Animation::In(a) | Animation::Out(a) | Animation::Custom(a) => a.duration,
            Animation::Effect(a) => a.duration,
            Animation::Counter(a) => a.duration,
            Animation::Composed(group) => group.animations.iter().map(end_of).fold(0.0, f64::max),
            Animation::Hide(_) | Animation::Show(_) | Animation::ChangeText(_) => 0.0,
        }
}

fn set_times(animation: &mut Animation, start: f64, duration: Option<f64>) {
    let start = round(start);
    let long = duration.map(round);
    match animation {
        Animation::In(a) | Animation::Out(a) | Animation::Custom(a) => {
            a.start = start;
            if let Some(long) = long {
                a.behavior = (a.behavior.as_ref()).map(|b| retime_behavior(b, a.duration, long));
                a.duration = long;
            }
        }
        Animation::Effect(a) => {
            a.start = start;
            if let Some(long) = long {
                a.behavior = (a.behavior.as_ref()).map(|b| retime_behavior(b, a.duration, long));
                a.duration = long;
            }
        }
        Animation::Counter(a) => {
            a.start = start;
            a.duration = long.unwrap_or(a.duration);
        }
        Animation::Hide(a) | Animation::Show(a) => a.start = start,
        Animation::ChangeText(a) => a.start = start,
        Animation::Composed(a) => a.start = start,
    }
}

fn seconds(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| {
        value
            .as_str()
            .is_some()
            .then(|| time_from_text(value))
            .flatten()
    })
}

fn round(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_takes_the_time_it_is_on_screen() {
        let took = |op: Value| {
            let mut op = op.as_object().cloned().expect("an op");
            let props_word = op.contains_key("properties");
            let mut props = op
                .remove("properties")
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let mut fixes = Vec::new();
            let steps = take(&mut op, &mut props, &mut fixes);
            assert_eq!(op.len(), 1, "only layerType stays: {op:?}");
            // The documented words are no slip.
            assert_eq!(!fixes.is_empty(), props_word, "{fixes:?}");
            (steps, Value::Object(props))
        };
        let at = |steps: &[Value]| -> Vec<(String, f64)> {
            steps
                .iter()
                .map(|s| {
                    (
                        s["kind"].as_str().unwrap_or("").to_string(),
                        s["start"].as_f64().unwrap_or(-1.0),
                    )
                })
                .collect()
        };
        let shown = vec![("show".to_string(), 1.0), ("hide".to_string(), 3.5)];
        for op in [
            json!({ "layerType": "text", "start": 1, "duration": "2.5s" }),
            json!({ "layerType": "text", "start": 1, "end": 3.5 }),
            json!({ "layerType": "text", "properties": { "mediaStart": 1, "mediaDuration": 2.5 } }),
        ] {
            let (steps, props) = took(op);
            assert_eq!(at(&steps), shown);
            assert_eq!(props, json!({}));
        }
        let (steps, props) = took(json!({ "layerType": "video", "start": 1, "duration": 2 }));
        assert!(steps.is_empty());
        assert_eq!(props, json!({ "mediaStart": 1.0, "mediaDuration": 2.0 }));
        assert!(took(json!({ "layerType": "text" })).0.is_empty());

        // Both a start and a place in the file, in the op or its properties.
        let mut fixes = Vec::new();
        let mut sound = |op: Value| {
            let mut op = op.as_object().cloned().expect("an op");
            let mut props = Map::new();
            take(&mut op, &mut props, &mut fixes);
            Value::Object(props)
        };
        assert_eq!(
            sound(json!({ "layerType": "audio", "start": 2, "duration": 3, "mediaStart": 41.5 })),
            json!({ "mediaStart": 2.0, "mediaOffset": 41.5, "mediaDuration": 3.0 })
        );
        assert_eq!(
            sound(
                json!({ "layerType": "audio", "start": 2, "mediaStart": 41.5, "mediaOffset": 7 })
            ),
            json!({ "mediaStart": 2.0, "mediaOffset": 7 })
        );
        // The usual words are no slip: only what became of the other one is said.
        assert_eq!(fixes.len(), 2, "{fixes:?}");
        assert!(fixes[0].contains("mediaOffset 41.5"), "{fixes:?}");
        assert!(fixes[1].contains("left out"), "{fixes:?}");
    }

    #[test]
    fn a_new_layer_that_stays_to_the_scene_end_needs_no_hide_step() {
        let mut before = kino_schema::create_document();
        before.scenes[0].duration = 6.0;
        let layer = |id: &str, hide: f64| {
            let mut layer = kino_schema::create_layer_with_id(LayerType::Text, id);
            layer.animations = serde_json::from_value(json!([
                { "kind": "hide", "id": id, "name": "Hide", "start": hide }
            ]))
            .expect("a step");
            layer
        };
        before.scenes[0].layers = vec![layer("old", 6.0)];
        let mut after = before.clone();
        (after.scenes[0].layers).extend([layer("whole", 6.0), layer("half", 3.0)]);
        drop_end_hides(&before, &mut after);
        let steps: Vec<usize> = (after.scenes[0].layers.iter())
            .map(|layer| layer.animations.len())
            .collect();
        assert_eq!(steps, [1, 0, 1]);
    }

    #[test]
    fn a_layer_already_there_moves_in_time_with_what_started_and_ended_with_it() {
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 15.0;
        let mut water = kino_schema::create_layer_with_id(LayerType::Rectangle, "water");
        water.name = "water".into();
        water.animations = serde_json::from_value(json!([
            { "kind": "show", "id": "s", "name": "Show", "start": 2 },
            { "kind": "hide", "id": "h", "name": "Hide", "start": 5 },
            { "kind": "in", "id": "in", "name": "Fade", "start": 2, "duration": 0.5,
              "easing": "ease-out", "from": { "opacity": 0 }, "to": { "opacity": 1 } },
            { "kind": "effect", "id": "p", "name": "Waves", "effect": "program", "start": 2,
              "duration": 3, "easing": "linear", "code": "x" },
        ]))
        .expect("animations");
        let mut clip = kino_schema::create_layer_with_id(LayerType::Video, "clip");
        clip.src = "/api/media/a.mp4".into();
        clip.media_duration = 3.0;
        let plain = kino_schema::create_layer_with_id(LayerType::Rectangle, "plain");
        doc.scenes[0].layers.extend([water, clip, plain]);
        let asked = |layer: &str, words: Value| {
            let mut op = words.as_object().cloned().expect("words");
            take_later(&mut op, &mut Map::new());
            op.insert("layerId".into(), json!(layer));
            let done = retime(&doc, &Value::Object(op)).expect("times are asked for");
            done.map(|done| (done.times["properties"].clone(), done.note))
        };
        let times = |props: &Value| -> Vec<(String, f64, f64)> {
            let list: Vec<Animation> =
                serde_json::from_value(props["animations"].clone()).expect("a list");
            let row = |a: &Animation| (a.kind_str().to_string(), a.start(), end_of(a));
            list.iter().map(row).collect()
        };
        let row = |kind: &str, from: f64, to: f64| (kind.to_string(), from, to);

        let (props, note) = asked("water", json!({ "start": 6.4, "duration": 4.4 })).expect("ok");
        assert_eq!(
            times(&props),
            [
                row("show", 6.4, 6.4),
                row("hide", 10.8, 10.8),
                row("in", 6.4, 6.9),
                row("effect", 6.4, 10.8)
            ]
        );
        assert_eq!(
            note,
            "water is on screen 6.4-10.8 s (was 2-5 s); moved with it: Fade, Waves"
        );
        // A layer that was always there gets the steps it had none of.
        let (props, _) = asked("plain", json!({ "startTime": 1, "end": "3s" })).expect("ok");
        assert_eq!(
            times(&props),
            [row("show", 1.0, 1.0), row("hide", 3.0, 3.0)]
        );
        // Staying to the scene's end takes no hide step.
        let (props, _) = asked("water", json!({ "end": 15 })).expect("ok");
        assert!(times(&props).iter().all(|(kind, ..)| kind != "hide"));
        // With a start, another mediaStart can only be the place in the file.
        let op = json!({ "type": "update_layer", "layerId": "clip", "onScreen": { "start": 4 },
            "properties": { "mediaStart": 21, "volume": 0.5 } });
        let both = retime(&doc, &op).expect("times").expect("ok");
        assert_eq!(both.times["properties"], json!({ "mediaStart": 4.0 }));
        assert_eq!(
            both.rest.expect("the rest")["properties"],
            json!({ "mediaOffset": 21.0, "volume": 0.5 })
        );
        // Alone it moves the clip in the video, and the receipt says so.
        let was = (doc.scenes[0].layers.iter())
            .find(|layer| layer.id == "clip")
            .map_or(0.0, |layer| layer.media_start);
        let moved = |at: f64| {
            let op = json!({ "type": "update_layer", "layerId": "clip",
                "properties": { "mediaStart": at } });
            moved_by_media_start(&doc, &op)
        };
        assert_eq!(moved(was), None);
        let said = moved(0.75).expect("said");
        assert!(said.contains("now starts at 0.75 s of the video"), "{said}");
        assert!(said.contains("mediaOffset"), "{said}");
        // A clip has times of its own.
        let (props, _) = asked("clip", json!({ "start": 4, "duration": 2 })).expect("ok");
        assert_eq!(props, json!({ "mediaStart": 4.0, "mediaDuration": 2.0 }));
        assert!(asked("water", json!({ "start": 3, "end": 2 })).is_err());
    }
}
