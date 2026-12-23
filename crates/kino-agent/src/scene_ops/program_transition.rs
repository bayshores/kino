//! `transition {name:"program", code, out, in}`: the change between two layers, clips or recipes,
//! drawn by the agent's own GPU program. Both sides must be on screen for its whole length, so
//! this moves when they appear and leave, and plays a clip a little longer or holds its edge frame.

use std::collections::{BTreeMap, BTreeSet};

use kino_anim::{
    animates_clip_time, constant_speed, create_transition_animation, effective_media_duration,
    file_seconds_played, is_reversed, speed_animations,
};
use kino_blocks::scene::values::{Object, round};
use kino_program::FROM_SHOT;
use kino_schema::{Animation, Layer, LayerType, MediaFreeze, Scene, VisibilityAnimation};
use kino_text::FontRegistry;
use serde_json::{Value, json};

use super::{
    Made, SceneBuilder, assertions, find_scene, layers_of, refuse, saved_assertions, set, text,
    unknown, update_layers,
};
use crate::doc_ops::DocExpansion;
use crate::moment::taken_over;
use crate::times::{entrance_window, ids_in_document, resolve_at};

/// The name that asks for one.
pub(super) const PROGRAM: &str = "program";
pub(super) const FIELDS: [&str; 13] = [
    "name",
    "id",
    "sceneId",
    "at",
    "dur",
    "duration",
    "code",
    "params",
    "parameters",
    "models",
    "data",
    "out",
    "in",
];
const USUAL_SECONDS: f64 = kino_blocks::scene::compose::PROGRAM_CHANGE;
const MOST_SECONDS: f64 = 5.0;
/// A frame at 60 fps is 0.0167 s; times closer than this are the same.
const SAME: f64 = 1e-3;
/// A program that ends this close before the change ran to the end of its shot.
const LAST: f64 = 0.1;

/// The part of the scene the program draws.
#[derive(Clone, Copy)]
struct Window {
    start: f64,
    end: f64,
}

fn visibility(show: bool, id: String, start: f64) -> Animation {
    let made = VisibilityAnimation {
        id,
        name: if show { "Show" } else { "Hide" }.into(),
        start: round(start),
        enabled: None,
        extra: BTreeMap::new(),
    };
    if show {
        Animation::Show(made)
    } else {
        Animation::Hide(made)
    }
}

fn is_visibility(animation: &Animation) -> bool {
    matches!(animation, Animation::Show(_) | Animation::Hide(_))
}

/// When a layer is first on screen.
fn begins(layer: &Layer, fonts: &FontRegistry) -> f64 {
    let shown = layer
        .animations
        .iter()
        .filter(|a| is_visibility(a))
        .min_by(|a, b| a.start().total_cmp(&b.start()));
    let shown = match shown {
        Some(first @ Animation::Show(_)) => first.start(),
        _ => 0.0,
    };
    let clip = match layer.layer_type {
        LayerType::Video => layer.media_start,
        _ => 0.0,
    };
    let enters = entrance_window(layer, fonts)
        .filter(|_| {
            layer
                .animations
                .iter()
                .any(|a| matches!(a, Animation::In(_)))
        })
        .map_or(0.0, |window| window.0);
    shown.max(clip).max(enters)
}

/// When a layer has left for good.
fn ends(layer: &Layer, scene: &Scene) -> f64 {
    let last = layer
        .animations
        .iter()
        .filter(|a| is_visibility(a))
        .max_by(|a, b| a.start().total_cmp(&b.start()));
    let hidden = match last {
        Some(last @ Animation::Hide(_)) => last.start(),
        _ => scene.duration,
    };
    let clip = if layer.layer_type == LayerType::Video
        && !matches!(layer.media_freeze, MediaFreeze::Last | MediaFreeze::Both)
    {
        layer.media_start + effective_media_duration(layer)
    } else {
        f64::INFINITY
    };
    hidden.min(clip).min(scene.duration)
}

/// Whether a clip's in and out points may move without changing which frame plays when.
fn is_steady(clip: &Layer) -> bool {
    !is_reversed(clip) && speed_animations(clip).is_empty()
}

/// Has the arriving clip play from `at` on, or hold its first frame until it does.
fn start_clip(clip: &mut Layer, at: f64, notes: &mut Vec<String>) {
    let begins = clip.media_start;
    let missing = begins - at;
    if clip.layer_type != LayerType::Video || missing <= SAME {
        return;
    }
    let speed = constant_speed(clip);
    let offset = clip.media_offset.max(0.0);
    let earlier = if is_steady(clip) {
        missing.min(offset / speed)
    } else {
        0.0
    };
    if earlier > SAME {
        clip.media_start = round(begins - earlier);
        clip.media_offset = round((offset - earlier * speed).max(0.0));
        if clip.media_duration > 0.0 {
            clip.media_duration = round(clip.media_duration + earlier);
        }
        notes.push(format!(
            "{} plays from {} s (was {begins} s), its sound too",
            clip.id, clip.media_start
        ));
    }
    if clip.media_start > at + SAME {
        clip.media_freeze = match clip.media_freeze {
            MediaFreeze::None | MediaFreeze::First => MediaFreeze::First,
            _ => MediaFreeze::Both,
        };
        let why = match is_steady(clip) {
            true => "its file has nothing earlier",
            false => "its speed changes, so an earlier start would shift every frame",
        };
        notes.push(format!(
            "{} holds its first frame {at}-{} s: {why}",
            clip.id, clip.media_start
        ));
    }
}

/// Writes how long its file is into a clip that does not say, so the clip can play on into the
/// change. One that is set to play longer than its file stays as it is.
fn learn_length(clip: &mut Layer, file: impl FnOnce(&str) -> Option<f64>) {
    if clip.layer_type != LayerType::Video || clip.media_source_duration > 0.0 {
        return;
    }
    let used = clip.media_offset.max(0.0) + file_seconds_played(clip, clip.media_duration.max(0.0));
    if let Some(length) = file(&clip.src).filter(|length| used <= length + SAME) {
        clip.media_source_duration = length;
    }
}

/// Has the leaving clip play until `end`, or hold its last frame until then.
fn end_clip(clip: &mut Layer, end: f64, notes: &mut Vec<String>) {
    let length = effective_media_duration(clip);
    let ended = clip.media_start + length;
    if clip.layer_type != LayerType::Video || end - ended <= SAME {
        return;
    }
    let mut reached = ended;
    // Later frames of a clip that plays forward change none of the earlier ones, at any speed.
    let plays_on = !is_reversed(clip) && !animates_clip_time(clip);
    if plays_on && clip.media_duration > 0.0 && clip.media_source_duration > 0.0 {
        let mut whole = clip.clone();
        whole.media_duration = 0.0;
        let longer = effective_media_duration(&whole).min(end - clip.media_start);
        if longer > length + SAME {
            clip.media_duration = round(longer);
            reached = clip.media_start + longer;
            notes.push(format!(
                "{} plays until {} s (was {} s), its sound too",
                clip.id,
                round(reached),
                round(ended)
            ));
        }
    }
    if end - reached > SAME {
        clip.media_freeze = match clip.media_freeze {
            MediaFreeze::None | MediaFreeze::Last => MediaFreeze::Last,
            _ => MediaFreeze::Both,
        };
        let why = match clip.media_source_duration > 0.0 {
            _ if !plays_on => "it plays backward or by its own time keys",
            true => "its file ends there",
            false => "how long its file is is not known",
        };
        notes.push(format!(
            "{} holds its last frame {}-{end} s: {why}",
            clip.id,
            round(reached)
        ));
    }
}

/// Keeps a leaving layer on screen until the change is over, then hides it.
fn leave(layer: &mut Layer, id: &str, window: Window, notes: &mut Vec<String>) {
    let exits = |a: &Animation| matches!(a, Animation::Out(out) if out.start < window.end + SAME && out.start + out.duration > window.start);
    if layer.animations.iter().any(exits) {
        notes.push(format!("{}'s own exit gave way to the program", layer.id));
    }
    layer
        .animations
        .retain(|a| !exits(a) && !(is_visibility(a) && a.start() >= window.start - SAME));
    // What a program made of it stays until it is gone; without this it turns plain as it leaves.
    let shot = layer.clone();
    for animation in &mut layer.animations {
        if let Animation::Effect(program) = animation
            && program.code.is_some()
            && !program.inputs.contains_key(FROM_SHOT)
            && program.start < window.end
            && (window.start - LAST..window.end).contains(&(program.start + program.duration))
            && !taken_over(&shot, program)
        {
            program.extra.insert("hold".into(), json!(true));
        }
    }
    let hide = visibility(false, format!("{id}.{}.hide", layer.id), window.end);
    layer.animations.push(hide);
    end_clip(layer, window.end, notes);
}

/// Has an arriving layer on screen from the first moment of the change, and not before.
fn arrive(layer: &mut Layer, id: &str, window: Window, notes: &mut Vec<String>) {
    let later = |a: &Animation| a.start() > window.end + SAME;
    let first = layer
        .animations
        .iter()
        .filter(|a| is_visibility(a))
        .min_by(|a, b| a.start().total_cmp(&b.start()));
    if first.is_some_and(|first| matches!(first, Animation::Show(_)) && later(first)) {
        return;
    }
    layer.animations.retain(|a| !is_visibility(a) || later(a));
    let show = visibility(true, format!("{id}.{}.show", layer.id), window.start);
    layer.animations.push(show);
    start_clip(layer, window.start, notes);
}

impl SceneBuilder<'_> {
    pub(super) fn program_transition(&self, op: &Object) -> Made<DocExpansion> {
        let scene = find_scene(self.doc, text(op, "sceneId").unwrap_or_default())?;
        let id = text(op, "id").unwrap_or_default();
        let mut layers = scene.layers.clone();
        // What this transition made before; asked again without a time, it stays where it was.
        let mut middle = None;
        let sides = [text(op, "out"), text(op, "in")];
        for layer in &mut layers {
            let made_by = layer.recipe.as_ref().map(|r| r.instance.as_str());
            if sides.contains(&Some(layer.id.as_str()))
                || sides.contains(&made_by) && made_by.is_some()
            {
                learn_length(layer, |src| {
                    let file = kino_store::parse_media_source(src)?;
                    let record = self.library.read_record(&file.id).ok()??;
                    record.extra.get("duration")?.as_f64()
                });
            }
            let (show, hide) = (
                format!("{id}.{}.show", layer.id),
                format!("{id}.{}.hide", layer.id),
            );
            layer.animations.retain(|animation| {
                if let Animation::Effect(old) = animation
                    && old.id == id
                {
                    middle = Some(old.start + old.duration / 2.0);
                }
                ![id, &show, &hide].contains(&animation.id())
            });
        }
        if ids_in_document(self.doc, None).contains(id) && middle.is_none() {
            return Err(refuse(format!(
                "{id} is already the id of something else; give the transition another id."
            )));
        }
        let given = op.get("at").filter(|value| !value.is_null());
        let at = match given {
            Some(at) => Some(resolve_at(at, &self.times(scene, BTreeSet::new())).map_err(refuse)?),
            None => None,
        };
        let (layers, notes) = join(scene, layers, op, self.fonts, (at, middle))?;
        let mut changed = scene.clone();
        changed.layers = layers;
        let checks = assertions(&scene.id, saved_assertions(scene))?;
        Ok(DocExpansion {
            operations: vec![update_layers(&scene.id, layers_of(&changed)?, checks)],
            notes,
        })
    }
}

/// `layers` of `scene` with the change `op` describes, from `at` on or around `middle`; without
/// either, around the cut between its two shots.
pub(super) fn join(
    scene: &Scene,
    mut layers: Vec<Layer>,
    op: &Object,
    fonts: &FontRegistry,
    (at, middle): (Option<f64>, Option<f64>),
) -> Made<(Vec<Layer>, Vec<String>)> {
    let id = text(op, "id").unwrap_or_default();
    let shot = |side: &str| -> Made<Vec<usize>> {
        let wanted = text(op, side).unwrap_or_default();
        let of_recipe = |layer: &Layer| {
            let made_by = layer.recipe.as_ref();
            made_by.is_some_and(|r| r.instance == wanted && r.name != "mask-wipe")
        };
        let all = |keep: &dyn Fn(&Layer) -> bool| -> Vec<usize> {
            let kept = layers.iter().enumerate().filter(|(_, layer)| keep(layer));
            kept.map(|(at, _)| at).collect()
        };
        let mut found = all(&of_recipe);
        if found.is_empty() {
            found = all(&|layer| layer.id == wanted);
        }
        found.retain(|at| layers[*at].layer_type != LayerType::Audio);
        if found.is_empty() {
            let names: Vec<String> = layers.iter().map(|layer| layer.id.clone()).collect();
            let words = format!(
                "{side} must name a layer, clip or recipe in scene {id}.",
                id = scene.id
            );
            return Err(unknown(words, wanted, &names));
        }
        Ok(found)
    };
    let (outgoing, incoming) = (shot("out")?, shot("in")?);
    if outgoing.iter().any(|at| incoming.contains(at)) {
        return Err(refuse(
            "out and in are the same shot; a transition joins two.",
        ));
    }
    let (out, into) = (
        text(op, "out").unwrap_or_default(),
        text(op, "in").unwrap_or_default(),
    );

    let given = |key: &str| op.get(key).filter(|value| !value.is_null());
    let length = match given("dur").or(given("duration")) {
        Some(value) => value.as_f64().unwrap_or(f64::NAN),
        None => USUAL_SECONDS,
    };
    if !(0.05..=MOST_SECONDS).contains(&length) {
        return Err(refuse(format!(
            "dur must be 0.05 to {MOST_SECONDS} seconds."
        )));
    }
    let starts = |shot: &[usize]| {
        let each = shot.iter().map(|at| begins(&layers[*at], fonts));
        each.fold(f64::INFINITY, f64::min)
    };
    let gone = outgoing.iter().map(|at| ends(&layers[*at], scene));
    let gone = gone.fold(0.0, f64::max);
    let arrives = starts(&incoming);
    let start = match at {
        Some(at) => at,
        None => {
            let cut = match middle {
                Some(middle) => middle,
                None if arrives > SAME => arrives,
                None if gone < scene.duration - SAME => gone,
                None => {
                    return Err(refuse(format!(
                        "{out} and {into} are both on screen all the time, so there is no cut between them; give at."
                    )));
                }
            };
            (cut - length / 2.0).max(0.0)
        }
    };
    let window = Window {
        start: round(start),
        end: round(start + length),
    };
    if window.end > scene.duration + SAME {
        return Err(refuse(format!(
            "the transition would end at {} s, after the scene does ({} s); start it earlier or shorten dur.",
            window.end, scene.duration
        )));
    }
    let (since, start) = (starts(&outgoing), window.start);
    if since > start + SAME || gone < start - SAME {
        return Err(refuse(format!(
            "{out} is on screen {}-{} s, not when the transition starts ({start} s); change at.",
            round(since),
            round(gone)
        )));
    }

    let mut notes = vec![format!(
        "program transition {id}: {out} to {into}, {start}-{} s",
        window.end
    )];
    for at in &outgoing {
        leave(&mut layers[*at], id, window, &mut notes);
    }
    for at in &incoming {
        arrive(&mut layers[*at], id, window, &mut notes);
    }
    // The arriving shot's main layer carries it, so it draws where that shot stands.
    let main = incoming.iter().copied().find(|at| layers[*at].id == into);
    let main = main.unwrap_or(incoming[0]);
    let others = incoming.iter().filter(|at| **at != main);
    let mut inputs = BTreeMap::new();
    for (side, shot) in [
        ("from_shot", outgoing.iter().collect::<Vec<_>>()),
        ("to_shot", others.collect()),
    ] {
        let first = if side == "from_shot" { 1 } else { 2 };
        for (number, at) in (first..).zip(shot) {
            let name = if number == 1 {
                side.to_string()
            } else {
                format!("{side}_{number}")
            };
            inputs.insert(name, layers[*at].id.clone());
        }
    }
    let params: BTreeMap<String, Value> = ["parameters", "params"]
        .iter()
        .filter_map(|key| op.get(*key)?.as_object())
        .flatten()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let words = |error: String| refuse(format!("The transition program {id}: {error}"));
    let data = kino_ops::data_names(op.get("data")).map_err(|error| words(error.to_string()))?;
    let code = kino_ops::with_data_lines(text(op, "code").unwrap_or_default(), &data);
    let mut made = create_transition_animation(
        &code,
        inputs,
        &layers[main],
        (start, round(window.end - start)),
        id,
        &params,
    )
    .map_err(|error| words(error.to_string()))?;
    made.data = data;
    made.models =
        kino_ops::program_models(op.get("models")).map_err(|error| words(error.to_string()))?;
    layers[main].animations.push(Animation::Effect(made));
    Ok((layers, notes))
}

/// What a program transition needs besides its two shots.
pub(super) fn needs_code(op: &Object) -> Option<String> {
    (!set(op, "code") || op["code"] == json!("")).then(|| {
        "transition {name:\"program\"} needs code: WGSL with paint(uv) that reads from_shot(uv) and to_shot(uv). library {topic:\"effects\", name:\"program\"} shows how.".to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentService;
    use crate::types::{CallerContext, ServiceConfig, ToolVerb};

    const CODE: &str = "//! param soft 0..1 = 0.5\nfn paint(uv: vec2f) -> vec4f { return mix(from_shot(uv), to_shot(uv), smoothstep(0.0, soft + 0.01, progress)); }";

    fn clip(start: f64, offset: f64, length: f64) -> Layer {
        let mut clip = kino_schema::create_layer(LayerType::Video);
        [clip.media_start, clip.media_offset, clip.media_duration] = [start, offset, length];
        clip.media_source_duration = 10.0;
        clip
    }

    #[test]
    fn clips_play_through_the_change_or_hold_their_edge_frame() {
        let mut notes = Vec::new();
        let mut arriving = clip(3.0, 2.0, 4.0);
        start_clip(&mut arriving, 2.5, &mut notes);
        assert_eq!((arriving.media_start, arriving.media_offset), (2.5, 1.5));
        assert_eq!(arriving.media_duration, 4.5);
        assert_eq!(arriving.media_freeze, MediaFreeze::None);

        let mut at_its_start = clip(3.0, 0.2, 4.0);
        start_clip(&mut at_its_start, 2.5, &mut notes);
        assert_eq!(
            (at_its_start.media_start, at_its_start.media_offset),
            (2.8, 0.0)
        );
        assert_eq!(at_its_start.media_freeze, MediaFreeze::First);

        let mut leaving = clip(0.0, 6.8, 3.0);
        end_clip(&mut leaving, 3.5, &mut notes);
        assert_eq!(leaving.media_duration, 3.2, "to the end of its file");
        assert_eq!(leaving.media_freeze, MediaFreeze::Last);
        assert_eq!(notes.len(), 5, "{notes:?}");

        // A trimmed clip that does not say how long its file is plays on once that is known.
        let mut trimmed = clip(0.0, 2.0, 3.0);
        trimmed.media_source_duration = 0.0;
        let mut unknown = trimmed.clone();
        end_clip(&mut unknown, 3.5, &mut notes);
        assert!(notes[5].contains("is not known"), "{notes:?}");
        learn_length(&mut trimmed, |_| Some(10.0));
        end_clip(&mut trimmed, 3.5, &mut notes);
        assert_eq!(
            (trimmed.media_duration, trimmed.media_freeze),
            (3.5, MediaFreeze::None)
        );
        let mut past_its_file = clip(0.0, 8.0, 3.0);
        past_its_file.media_source_duration = 0.0;
        learn_length(&mut past_its_file, |_| Some(10.0));
        assert_eq!(past_its_file.media_source_duration, 0.0);
    }

    #[test]
    fn a_leaving_layer_keeps_its_last_program_until_the_change_is_over() {
        let mut word = kino_schema::create_layer(LayerType::Rectangle);
        for (id, start, duration) in [("early", 0.0, 1.4), ("late", 1.4, 0.6), ("long", 0.5, 0.5)] {
            let code = "fn paint(uv: vec2f) -> vec4f { return layer(uv); }";
            let (inputs, settings) = Default::default();
            let made = kino_anim::create_program_animation(code, inputs, &word, 4.0, id, &settings);
            let mut made = made.expect("a program");
            (made.start, made.duration) = (start, duration);
            word.animations.push(Animation::Effect(made));
        }
        let window = Window {
            start: 1.5,
            end: 2.3,
        };
        leave(&mut word, "turn", window, &mut Vec::new());
        let held: Vec<bool> = (word.animations.iter())
            .filter_map(|a| match a {
                Animation::Effect(e) => Some(kino_anim::runs_on(e)),
                _ => None,
            })
            .collect();
        assert_eq!(held, [false, true, false]);
    }

    #[tokio::test]
    async fn an_agent_joins_two_layers_with_its_own_program() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-cut-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let svc = AgentService::open(ServiceConfig::new(dir.clone())).expect("svc");
        let caller = CallerContext::default();
        let made = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "create", "name": "cut" }),
                caller.clone(),
            )
            .await
            .expect("a project");
        let project = made.data["project"].as_str().expect("its id").to_string();
        let edit = |ops: Value| {
            svc.call(
                ToolVerb::Edit,
                json!({ "project": project, "ops": ops }),
                caller.clone(),
            )
        };
        let card = |id: &str| {
            json!({ "op": "add_layer", "layer": { "type": "rectangle", "id": id, "name": id,
                    "x": 0, "y": 0, "width": 1920, "height": 1080, "fill": "#aa3311" } })
        };
        edit(json!([
            { "op": "update_scene", "properties": { "duration": 4.0 } }, card("one"), card("two"),
        ]))
        .await
        .expect("two cards");

        let cut = json!({ "op": "transition", "name": "program", "code": CODE, "params": { "soft": 1 },
                          "out": "one", "in": "two", "at": 1.5, "dur": 0.8, "id": "turn" });
        let answer = edit(json!([cut.clone()])).await.expect("a transition");
        assert!(
            answer.text.contains("one to two, 1.5-2.3 s"),
            "{}",
            answer.text
        );
        // The same id without a time stays centered where it was, with its new length.
        let mut again = cut.clone();
        again["dur"] = json!(0.4);
        again.as_object_mut().expect("an op").remove("at");
        edit(json!([again])).await.expect("made again");

        let entry = svc.store().get_project_readonly(&project).await;
        let doc = entry.expect("read").expect("kept").document;
        let layer = |id: &str| {
            let found = doc.scenes[0].layers.iter().find(|layer| layer.id == id);
            found.expect("the layer").clone()
        };
        let (one, two) = (layer("one"), layer("two"));
        let kinds = |layer: &Layer| -> Vec<(String, f64)> {
            let each = layer.animations.iter();
            each.map(|a| (a.kind_str().to_string(), a.start()))
                .collect()
        };
        assert_eq!(kinds(&one), [("hide".to_string(), 2.1)]);
        assert_eq!(
            kinds(&two),
            [("show".to_string(), 1.7), ("effect".to_string(), 1.7)]
        );
        let Animation::Effect(effect) = &two.animations[1] else {
            panic!("an effect");
        };
        assert_eq!(
            (effect.duration, &effect.inputs["from_shot"]),
            (0.4, &one.id)
        );
        assert_eq!(effect.to["soft"], 1.0);

        let refused = |change: Value| {
            let mut op = cut.clone();
            for (key, value) in change.as_object().expect("fields") {
                op[key] = value.clone();
            }
            op["id"] = json!("other");
            op
        };
        for (change, words) in [
            (
                json!({ "code": "fn paint(uv: vec2f) -> vec4f {\n  return from_shot(uv) * wrong;\n}" }),
                "line 2",
            ),
            (
                json!({ "code": "fn paint(uv: vec2f) -> vec4f { return layer(uv); }" }),
                "from_shot(uv)",
            ),
            (json!({ "at": 3.0 }), "on screen"),
            (json!({ "in": "one" }), "same shot"),
        ] {
            let error = edit(json!([refused(change)])).await.expect("an answer");
            assert!(!error.ok && error.text.contains(words), "{}", error.text);
        }
        // A name given in this edit means the new layer; both shots of a transition go in one edit.
        let word = json!([
            { "op": "add_layer", "layerType": "text", "name": "word", "properties": { "text": "new" } },
            { "op": "update_layer", "layer": "word", "properties": { "opacity": 0.5 } },
            { "op": "delete_layers", "layers": [&one.id, &two.id] },
        ]);
        let mut again = word.clone();
        again.as_array_mut().expect("ops").pop();
        for ops in [word, again] {
            let made = edit(ops).await.expect("an answer");
            assert!(made.ok, "{}", made.text);
        }
        let entry = svc.store().get_project_readonly(&project).await;
        let doc = entry.expect("read").expect("kept").document;
        let left: Vec<f64> = doc.scenes[0].layers.iter().map(|l| l.opacity).collect();
        assert_eq!(left, [0.5, 0.5]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
