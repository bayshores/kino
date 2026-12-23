//! The main moment of a cut: which layer carries it, and whether anything is made for it yet.
//! While nothing is, `next:` of status and check names trying GPU programs on that layer.

use std::collections::HashMap;

use kino_anim::{PROGRAM_EFFECT, runs_on, shown_in};
use kino_program::FROM_SHOT;
use kino_schema::{
    Animation, Document, EffectAnimation, KeepStill, Layer, LayerRole, LayerType, Scene,
};
use kino_store::{AgentCodes, AgentState};
use serde_json::json;

use crate::stage_op::is_drawn_place;
use crate::viewer::{signature_ranges, style_of};

/// A layer covering less of the frame than this cannot carry the moment on its own.
const SMALLEST_SHARE: f64 = 0.02;

/// A layer left plain for less than this many seconds is not worth a line.
const SHOWS: f64 = 0.1;

/// Seconds of one drawn place after which other spots to film it from are worth a look.
const LONG_VIEW: f64 = 3.0;

/// The moment that still has no move of its own.
pub(crate) struct PlainMoment {
    pub project: String,
    /// The layer's code, or its name when it has none.
    pub layer: String,
    pub from: f64,
    pub to: f64,
}

impl PlainMoment {
    /// The call that tries programs on it.
    pub fn call(&self) -> String {
        let programs: Vec<serde_json::Value> = crate::idea_sheet::angles(&self.project, 0, 3)
            .into_iter()
            .map(|angle| json!({ "name": format!("<what it does, in one line: {angle}>"), "code": "<WGSL: library {topic:\"effects\", name:\"program\"}>" }))
            .collect();
        let input = json!({ "mode": "variants", "layer": self.layer, "programs": programs });
        format!("look {input}")
    }

    pub fn step(&self) -> String {
        format!(
            "the main moment ({}, {:.1}-{:.1} s) has no move of its own: try programs on it",
            self.layer, self.from, self.to
        )
    }
}

/// The seconds a layer can be seen, or `None` when it cannot.
fn seen(layer: &Layer, scene: &Scene) -> Option<(f64, f64)> {
    if !layer.visible || layer.is_mask || layer.layer_type == LayerType::Audio {
        return None;
    }
    shown_in(scene, layer)
}

/// Someone made this for the moment: a set piece, a script, or a GPU program that plays in it.
fn is_designed(layer: &Layer, from: f64, to: f64) -> bool {
    fn program(animation: &Animation, from: f64, to: f64) -> bool {
        match animation {
            Animation::Effect(effect) => {
                let end = effect.start + effect.duration;
                effect.effect == PROGRAM_EFFECT
                    && effect.start < to
                    && (end > from || runs_on(effect))
            }
            Animation::Composed(group) => group.animations.iter().any(|a| program(a, from, to)),
            _ => false,
        }
    }
    layer.move_ref.is_some()
        || layer.layer_type == LayerType::Script
        || layer.animations.iter().any(|a| program(a, from, to))
}

/// The main moment of `scene`, when nothing is made for it yet: the signature the brief names, else
/// its hero layer, else the drop of the song. `None` when the scene names no moment, or it is done.
pub(crate) fn plain_moment(
    doc: &Document,
    scene: &Scene,
    state: &AgentState,
    codes: &AgentCodes,
) -> Option<PlainMoment> {
    let shown: Vec<(&Layer, (f64, f64))> = scene
        .layers
        .iter()
        .filter_map(|layer| Some((layer, seen(layer, scene)?)))
        .collect();
    let is_hero = |layer: &Layer| layer.role == Some(LayerRole::Hero);
    let films = doc
        .scenes
        .iter()
        .filter(|s| !s.is_component && !s.layers.is_empty());
    // The brief's seconds and the cues are the video's: they are this scene's only when it is the
    // whole video.
    let whole = films.count() == 1;
    let named = whole
        .then(|| signature_ranges(&style_of(state)))
        .and_then(|ranges| ranges.first().copied())
        .filter(|(from, _)| *from < scene.duration);
    let (from, to) = named
        .or_else(|| {
            shown
                .iter()
                .find(|(l, _)| is_hero(l))
                .map(|(_, span)| *span)
        })
        .or_else(|| {
            let mut cues = doc.cues.iter().flatten().filter(|_| whole);
            let drop = cues.find(|cue| cue.name == "drop" && cue.time < scene.duration)?;
            Some((drop.time, (drop.time + 1.0).min(scene.duration)))
        })?;
    let during = |span: (f64, f64)| span.0 < to && span.1 > from;
    if shown
        .iter()
        .any(|(layer, span)| during(*span) && is_designed(layer, from, to))
    {
        return None;
    }
    let middle = (from + to.min(scene.duration)) / 2.0;
    let area = |layer: &Layer| layer.width * layer.height;
    let least = scene.width * scene.height * SMALLEST_SHARE;
    let rank = |layer: &Layer| match layer.layer_type {
        _ if is_hero(layer) => 3,
        LayerType::Video | LayerType::Image => 2,
        LayerType::Text => 1,
        _ => 0,
    };
    let (layer, _) = shown
        .iter()
        .filter(|(layer, span)| {
            let backdrop = matches!(
                layer.role,
                Some(LayerRole::Background | LayerRole::Decor | LayerRole::Caption)
            );
            span.0 <= middle && span.1 > middle && !backdrop && area(layer) >= least
        })
        .max_by(|(a, _), (b, _)| (rank(a).cmp(&rank(b))).then(area(a).total_cmp(&area(b))))?;
    let code = crate::refs::code_of(&layer.id, codes);
    Some(PlainMoment {
        project: doc.id.clone(),
        layer: code.unwrap_or(&layer.id).to_string(),
        from,
        to,
    })
}

/// The receipt's line for a program an edit just added to a video that has sound, when no sound of
/// its own plays with it. Said once, when the program comes in: a silent move is a choice too.
pub(crate) fn quiet_program(before: &Document, after: &Document) -> Option<String> {
    let known: Vec<&str> = (before.scenes.iter().flat_map(|s| &s.layers))
        .flat_map(|l| l.animations.iter().map(Animation::id))
        .collect();
    after.scenes.iter().find_map(|scene| {
        let sounds: Vec<&Layer> = (scene.layers.iter())
            .filter(|l| l.visible && l.layer_type == LayerType::Audio && !l.src.is_empty())
            .collect();
        if sounds.is_empty() {
            return None;
        }
        scene.layers.iter().find_map(|layer| {
            let effect = layer.animations.iter().find_map(|a| match a {
                Animation::Effect(e) if e.effect == PROGRAM_EFFECT => {
                    (!known.contains(&a.id())).then_some(e)
                }
                _ => None,
            })?;
            let (from, to) = (effect.start, effect.start + effect.duration);
            // A sound of its own starts with it; a song or a room tone plays most of the scene.
            let has_own = sounds.iter().any(|s| {
                s.media_start > from - 0.5
                    && s.media_start < to
                    && s.media_duration < scene.duration * 0.6
            });
            (!has_own).then(|| {
                let op = json!({ "op": "make_sound", "name": "<what it is>", "at": round(from),
                    "dur": round((to - from).min(60.0)), "watch": layer.name, "code": "<JavaScript>" });
                format!(
                    "nothing is heard with the program on {}: {op} writes a sound that follows its picture (library {{topic:\"guide\", name:\"sound-code\"}})",
                    layer.name
                )
            })
        })
    })
}

/// The call that finds camera spots, after an edit brought in a drawn place that one camera films
/// for more than a few seconds. Said once: one long take is a choice too.
pub(crate) fn one_view(before: &Document, after: &Document) -> Option<String> {
    let drawn = |doc: &Document, id: &str| {
        let mut layers = doc.scenes.iter().flat_map(|s| &s.layers);
        layers.any(|l| l.id == id && is_drawn_place(l))
    };
    after.scenes.iter().find_map(|scene| {
        let new = |l: &&Layer| is_drawn_place(l) && !drawn(before, &l.id);
        let place = scene.layers.iter().find(new)?;
        let (from, to) = seen(place, scene)?;
        let cameras = scene.layers.iter().filter(|l| {
            let during = |span: (f64, f64)| span.0 < to && span.1 > from;
            l.layer_type == LayerType::Camera && seen(l, scene).is_some_and(during)
        });
        (to - from >= LONG_VIEW && cameras.count() < 2).then(|| {
            let input = json!({ "mode": "variants", "cameras": true, "scene": scene.name, "t": round((from + to) / 2.0) });
            format!("look {input}")
        })
    })
}

fn programs(layer: &Layer) -> impl Iterator<Item = &EffectAnimation> {
    layer.animations.iter().filter_map(|a| match a {
        Animation::Effect(e) if e.code.is_some() => Some(e),
        _ => None,
    })
}

/// Whether another program of `layer` is on when `effect` ends and stays after it: then the first
/// one was meant to stop there.
pub(crate) fn taken_over(layer: &Layer, effect: &EffectAnimation) -> bool {
    let to = effect.start + effect.duration + SHOWS;
    programs(layer).any(|other| {
        other.id != effect.id
            && other.start <= to
            && (runs_on(other) || other.start + other.duration > to)
    })
}

/// The receipt's line for each program an edit added, or gave a new span, that stops while its
/// layer is still on screen (from there on the layer is drawn as it is without it) or began before
/// the layer came on, so part of it is never seen.
pub(crate) fn early_ends(before: &Document, after: &Document) -> Vec<String> {
    let end = |e: &EffectAnimation| (e.start, e.duration, runs_on(e), e.keep_still);
    let known: HashMap<&str, _> = (before.scenes.iter().flat_map(|s| &s.layers))
        .flat_map(|l| l.animations.iter())
        .filter_map(|a| match a {
            Animation::Effect(e) => Some((e.id.as_str(), end(e))),
            _ => None,
        })
        .collect();
    let mut notes = Vec::new();
    for (scene, layer) in (after.scenes.iter()).flat_map(|s| s.layers.iter().map(move |l| (s, l))) {
        let shown = programs(layer).next().and_then(|_| seen(layer, scene));
        let Some((on, gone)) = shown else {
            continue;
        };
        for effect in programs(layer) {
            if effect.start < on - SHOWS
                && !effect.inputs.contains_key(FROM_SHOT)
                && known.get(effect.id.as_str()) != Some(&end(effect))
            {
                notes.push(format!(
                    "{} starts at {} s but {} comes on at {} s, so its first {} s are never seen; start:\"layer\" runs it from there",
                    effect.name,
                    round(effect.start),
                    layer.name,
                    round(on),
                    round(on - effect.start)
                ));
            }
            let to = effect.start + effect.duration;
            let stops = effect.keep_still == Some(KeepStill::Off)
                && !runs_on(effect)
                && !effect.inputs.contains_key(FROM_SHOT)
                && to < gone - SHOWS
                && effect.start < gone;
            if stops
                && !taken_over(layer, effect)
                && known.get(effect.id.as_str()) != Some(&end(effect))
            {
                notes.push(format!(
                    "{} ends at {} s, then {} is plain until {} s; hold:true keeps it on",
                    effect.name,
                    round(to),
                    layer.name,
                    round(gone)
                ));
            }
        }
    }
    notes
}

/// Why a program an op just added or changed can never show, or an entrance or exit keeps its
/// layer out of sight the whole time, and the start that works: it is over before its layer is on
/// screen, or begins once the layer has gone. A start in that case was nearly always counted from
/// the layer, so that is the start offered.
pub(crate) fn never_shows(doc: &Document, op: &serde_json::Value) -> Option<(String, f64)> {
    let named = |id: &str| op["animationId"] == id || op["id"] == id || op["animation"]["id"] == id;
    for scene in &doc.scenes {
        for layer in &scene.layers {
            let program = programs(layer).find(|e| named(&e.id));
            let fade = (layer.animations.iter()).find(|a| named(a.id()) && comes_or_goes(a));
            let (name, start, length, runs_on) = match (program, fade) {
                (Some(e), _) => (&e.name, e.start, e.duration, runs_on(e)),
                (None, Some(Animation::In(a) | Animation::Out(a))) => {
                    (&a.name, a.start, a.duration, false)
                }
                _ => continue,
            };
            let (from, to) = seen(layer, scene)?;
            let early = start + length <= from + 1e-6 && !runs_on;
            if !early && start < to - 1e-6 {
                return None;
            }
            // An entrance that is over, or an exit still to come, leaves the layer in plain sight.
            // So does another entrance.
            let what = match fade {
                Some(Animation::In(_)) if early => return None,
                Some(Animation::Out(_)) if !early => return None,
                Some(fade) if comes_back(layer, fade, to) => return None,
                Some(_) => format!("would keep {} out of sight", layer.name),
                None => "would never show".to_string(),
            };
            let from_layer = from + start;
            let meant = if early && from_layer < to {
                from_layer
            } else {
                (to - length).max(from)
            };
            let meant = round(meant);
            return Some((
                format!(
                    "{name} {what}: it plays {}-{} s of the scene, and {} is on screen {}-{} s. start counts from the scene: give start:{meant}, or start:\"layer+{}\" to count from the layer.",
                    round(start),
                    round(start + length),
                    layer.name,
                    round(from),
                    round(to),
                    round(meant - from)
                ),
                meant,
            ));
        }
    }
    None
}

fn comes_or_goes(animation: &Animation) -> bool {
    matches!(animation, Animation::In(_) | Animation::Out(_)) && animation.is_enabled()
}

/// Whether another entrance shows `layer` before `to`, whatever `fade` does to it.
fn comes_back(layer: &Layer, fade: &Animation, to: f64) -> bool {
    (layer.animations.iter())
        .filter(|a| matches!(a, Animation::In(_)) && a.is_enabled() && a.id() != fade.id())
        .any(|a| a.start() < to && (a.start() >= fade.start() || matches!(fade, Animation::In(_))))
}

/// The most lines `missed` gives.
const MISSED: usize = 3;

/// A line for each entrance `after` has and `before` had not that is over before its layer is on
/// screen, and for each new clip or sound that starts once its scene is over.
pub(crate) fn missed(before: &Document, after: &Document) -> Vec<String> {
    let old: std::collections::HashSet<&str> = (before.scenes.iter())
        .flat_map(|scene| &scene.layers)
        .flat_map(|layer| {
            let animations = layer.animations.iter().map(Animation::id);
            std::iter::once(layer.id.as_str()).chain(animations)
        })
        .collect();
    let mut lines = Vec::new();
    for scene in &after.scenes {
        for layer in &scene.layers {
            let plays = matches!(layer.layer_type, LayerType::Audio | LayerType::Video);
            if plays && !old.contains(layer.id.as_str()) && layer.media_start >= scene.duration {
                lines.push(format!(
                    "{} is never played: it starts at {} s, and the scene is {} s long",
                    layer.name,
                    round(layer.media_start),
                    round(scene.duration)
                ));
            }
            let Some((from, _)) = seen(layer, scene) else {
                continue;
            };
            for animation in &layer.animations {
                let Animation::In(fade) = animation else {
                    continue;
                };
                let end = fade.start + fade.duration;
                let one = fade.stagger.is_none() && fade.delays.is_none();
                if one && end <= from + 1e-6 && !old.contains(fade.id.as_str()) {
                    lines.push(format!(
                        "{} is over at {} s, before {} is on screen at {} s: start counts from the scene; start:\"layer+{}\" counts from the layer",
                        fade.name,
                        round(end),
                        layer.name,
                        round(from),
                        round(fade.start)
                    ));
                }
            }
        }
    }
    let more = lines.len().saturating_sub(MISSED);
    lines.truncate(MISSED);
    if more > 0 {
        lines.push(format!("{more} more like these"));
    }
    lines
}

fn round(seconds: f64) -> f64 {
    (seconds * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::{create_document, create_layer_with_id, create_scene_with_id};

    #[test]
    fn a_new_drawn_place_with_one_camera_leads_to_other_spots() {
        let mut scene = create_scene_with_id("film");
        scene.duration = 6.0;
        scene.layers = vec![create_layer_with_id(LayerType::Camera, "eye")];
        let mut before = create_document();
        before.scenes = vec![scene];
        let mut place = create_layer_with_id(LayerType::Rectangle, "town");
        let effect = json!({ "kind": "effect", "id": "p", "name": "town", "effect": "program", "start": 0, "duration": 6, "easing": "linear",
            "code": "fn solid(p: vec3f) -> f32 { return 900.0 - p.y; }" });
        place.animations = vec![serde_json::from_value(effect).expect("an effect")];
        let mut after = before.clone();
        after.scenes[0].layers.push(place);
        let said = one_view(&before, &after).expect("one camera for 6 s");
        assert!(
            said.contains(r#""cameras":true"#) && said.contains(r#""t":3.0"#),
            "{said}"
        );
        assert!(one_view(&after, &after).is_none(), "said before");
        let second = create_layer_with_id(LayerType::Camera, "eye 2");
        after.scenes[0].layers.push(second);
        assert!(one_view(&before, &after).is_none(), "already two");
    }

    #[test]
    fn a_plain_main_moment_is_named_until_something_is_made_for_it() {
        let mut scene = create_scene_with_id("film");
        scene.duration = 6.0;
        for (id, kind) in [("photo", LayerType::Image), ("title", LayerType::Text)] {
            let mut layer = create_layer_with_id(kind, id);
            (layer.width, layer.height) = (900.0, 400.0);
            scene.layers.push(layer);
        }
        let mut doc = create_document();
        doc.scenes = vec![scene];
        let mut state = AgentState::default();
        let codes = AgentCodes::default();
        let ask = |doc: &Document, state: &AgentState| {
            plain_moment(doc, &doc.scenes[0], state, &codes).map(|m| (m.layer.clone(), m.call()))
        };
        assert!(
            ask(&doc, &state).is_none(),
            "nothing says which moment is the main one"
        );

        state.brief =
            Some(json!({ "style": { "signatures": [{ "what": "it melts", "at": [3, 4] }] } }));
        let (layer, call) = ask(&doc, &state).expect("the brief names it");
        assert_eq!(layer, "photo");
        let input: serde_json::Value =
            serde_json::from_str(call.strip_prefix("look ").expect("a look")).expect("JSON");
        assert_eq!(
            (&input["mode"], &input["layer"]),
            (&json!("variants"), &json!("photo"))
        );

        // The hero carries it when the brief names no second.
        state.brief = None;
        doc.scenes[0].layers[1].role = Some(LayerRole::Hero);
        assert_eq!(ask(&doc, &state).expect("the hero").0, "title");

        let mut moved = doc.clone();
        moved.scenes[0].layers[0].move_ref = serde_json::from_value(
            json!({ "name": "odometer", "instance": "m", "part": "digits" }),
        )
        .expect("a move");
        assert!(
            ask(&moved, &state).is_none(),
            "a set piece is a move of its own"
        );

        let layer = &doc.scenes[0].layers[1];
        let code = "fn paint(uv: vec2f) -> vec4f { return layer(uv) * progress; }";
        let none = std::collections::BTreeMap::new();
        let made = kino_anim::create_program_animation(
            code,
            none.clone(),
            layer,
            6.0,
            "p",
            &std::collections::BTreeMap::new(),
        );
        let made = Animation::Effect(made.expect("a program"));
        let before = doc.clone();
        doc.scenes[0].layers[1].animations.push(made);
        assert!(ask(&doc, &state).is_none(), "a program is on it");

        // In a video with a song, a new program with no sound of its own is said once.
        assert!(quiet_program(&before, &doc).is_none(), "a silent video");
        let mut sound = |id: &str, start: f64, seconds: f64| {
            let mut layer = create_layer_with_id(LayerType::Audio, id);
            layer.src = format!("/api/media/{id}");
            (layer.media_start, layer.media_duration) = (start, seconds);
            doc.scenes[0].layers.push(layer);
            doc.clone()
        };
        let sung = sound("song", 0.0, 6.0);
        let said = quiet_program(&before, &sung).expect("only the song plays");
        assert!(
            said.contains("make_sound") && said.contains("\"watch\""),
            "{said}"
        );
        assert!(quiet_program(&sung, &sung).is_none(), "said before");
        assert!(quiet_program(&before, &sound("own", 0.2, 1.0)).is_none());
    }

    #[test]
    fn a_program_that_stops_on_a_layer_still_shown_is_said_once() {
        let mut scene = create_scene_with_id("film");
        scene.duration = 6.0;
        let title = create_layer_with_id(LayerType::Text, "title");
        let (inputs, settings) = Default::default();
        let code = "fn paint(uv: vec2f) -> vec4f { return layer(uv); }";
        let made = kino_anim::create_program_animation(code, inputs, &title, 6.0, "p", &settings);
        let mut made = made.expect("a program");
        (made.name, made.start, made.duration) = ("melt".into(), 1.0, 1.2);
        made.keep_still = Some(KeepStill::Off);
        scene.layers.push(title);
        let mut before = create_document();
        before.scenes = vec![scene];
        let with = |programs: &[&EffectAnimation]| {
            let mut doc = before.clone();
            let each = programs.iter().map(|p| Animation::Effect((*p).clone()));
            doc.scenes[0].layers[0].animations = each.collect();
            doc
        };
        let after = with(&[&made]);
        let said = early_ends(&before, &after);
        assert_eq!(said.len(), 1);
        assert!(
            said[0].starts_with("melt ends at 2.2 s") && said[0].contains("until 6 s"),
            "{said:?}"
        );
        assert!(early_ends(&after, &after).is_empty(), "said before");
        let mut next = made.clone();
        (next.id, next.start, next.duration) = ("q".into(), 2.2, 3.8);
        assert!(early_ends(&before, &with(&[&made, &next])).is_empty());
        made.extra.insert("hold".into(), json!(true));
        let mut later = with(&[&made]);
        assert!(early_ends(&before, &later).is_empty());
        let layer = &mut later.scenes[0].layers[0];
        layer.layer_type = LayerType::Video;
        (layer.media_start, layer.media_duration) = (1.5, 4.0);
        let said = early_ends(&before, &later);
        assert!(
            said[0].contains("its first 0.5 s are never seen"),
            "{said:?}"
        );
    }

    #[test]
    fn a_program_that_can_never_show_is_given_the_start_that_shows_it() {
        let mut scene = create_scene_with_id("film");
        scene.duration = 10.0;
        let mut clip = create_layer_with_id(LayerType::Video, "clip");
        (clip.media_start, clip.media_duration) = (4.0, 3.0);
        let (inputs, settings) = Default::default();
        let code = "fn paint(uv: vec2f) -> vec4f { return layer(uv); }";
        let made = kino_anim::create_program_animation(code, inputs, &clip, 10.0, "p", &settings);
        let mut made = made.expect("a program");
        made.keep_still = Some(KeepStill::Off);
        scene.layers.push(clip);
        let mut doc = create_document();
        doc.scenes = vec![scene];
        let mut ask = |start: f64, length: f64| {
            (made.start, made.duration) = (start, length);
            doc.scenes[0].layers[0].animations = vec![Animation::Effect(made.clone())];
            never_shows(&doc, &json!({ "type": "add_animation", "id": "p" }))
        };
        // 0.5 s inside the clip, given as if the scene began with it.
        let (message, start) = ask(0.5, 1.0).expect("over before the clip");
        assert_eq!(start, 4.5);
        assert!(message.contains("start:\"layer+0.5\""), "{message}");
        assert_eq!(ask(8.0, 1.0).expect("after the clip").1, 6.0);
        assert!(ask(4.5, 1.0).is_none());
        assert!(ask(3.5, 1.0).is_none(), "the second half shows");
    }

    #[test]
    fn a_fade_counted_from_its_layer_is_caught_before_it_hides_a_caption() {
        let mut scene = create_scene_with_id("film");
        scene.duration = 10.0;
        let mut caption = create_layer_with_id(LayerType::Text, "caption");
        let fade = |id: &str, kind: &str, start: f64| {
            json!({ "id": id, "kind": kind, "name": id, "start": start, "duration": 0.2,
                "easing": "linear", "from": {}, "to": {} })
        };
        let with = |first: f64, last: f64| {
            let steps = json!([
                { "id": "s", "kind": "show", "name": "Show", "start": 4 },
                { "id": "h", "kind": "hide", "name": "Hide", "start": 6 },
                fade("Fade In", "in", first), fade("Fade Out", "out", last)
            ]);
            let mut doc = create_document();
            caption.animations = serde_json::from_value(steps).expect("steps");
            scene.layers = vec![caption.clone()];
            doc.scenes = vec![scene.clone()];
            doc
        };
        let mut with = with;
        let asked = |id: &str| json!({ "type": "add_animation", "id": id });
        let wrong = with(0.0, 1.8);
        let (message, start) = never_shows(&wrong, &asked("Fade Out")).expect("it hides it");
        assert_eq!(start, 5.8);
        assert!(message.contains("keep Text out of sight"), "{message}");
        assert!(never_shows(&wrong, &asked("Fade In")).is_none());
        let said = missed(&create_document(), &wrong);
        assert!(said.len() == 1 && said[0].contains("layer+0"), "{said:?}");
        let right = with(4.0, 5.8);
        assert!(never_shows(&right, &asked("Fade Out")).is_none());
        assert!(missed(&create_document(), &right).is_empty());
        assert!(never_shows(&with(7.0, 8.0), &asked("Fade In")).is_some());
    }

    #[tokio::test]
    async fn status_and_check_send_an_agent_to_try_programs_and_stop_after_one_is_on() {
        use crate::types::{CallerContext, ServiceConfig, ToolVerb};
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-moment-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let svc = crate::AgentService::open(ServiceConfig::new(dir.clone())).expect("svc");
        let call = |verb, args| svc.call(verb, args, CallerContext::default());
        let made = call(
            ToolVerb::Project,
            json!({ "action": "create", "name": "m" }),
        )
        .await;
        let project = made.expect("made").data["project"].clone();
        let edit = async |op: serde_json::Value| {
            let ops = json!({ "project": project, "ops": [op] });
            let answer = call(ToolVerb::Edit, ops).await.expect("an answer");
            assert!(answer.ok, "{}", answer.text);
        };
        let next = async || {
            let ask = json!({ "project": project, "pixels": false });
            let status = call(ToolVerb::Status, ask.clone()).await.expect("status");
            let check = call(ToolVerb::Check, ask).await.expect("check");
            (status, check.next.expect("a next"))
        };
        edit(
            json!({ "op": "compose", "type": "promo", "duration": 6, "beats": [
            { "recipe": "hook-slam", "id": "hook", "text": "Stop guessing" },
            { "recipe": "cta-end", "id": "end", "text": "Try it free" },
        ] }),
        )
        .await;
        let (status, checked) = next().await;
        let named = "look {\"mode\":\"variants\",\"layer\":\"L";
        let status_next = status.next.expect("a next");
        assert!(
            status_next.starts_with(named),
            "{status_next}\n{}",
            status.text
        );
        assert!(
            status.text.contains("step: the main moment (L"),
            "{}",
            status.text
        );
        assert_eq!(checked, status_next);

        let input: serde_json::Value = serde_json::from_str(&status_next[5..]).expect("JSON");
        let code = "fn paint(uv: vec2f) -> vec4f { return layer(uv) * min(time * 4.0, 1.0); }";
        edit(json!({ "op": "add_animation", "layer": input["layer"], "effect": "program", "code": code })).await;
        let (status, checked) = next().await;
        assert!(
            !status.next.unwrap_or_default().contains("variants"),
            "{}",
            status.text
        );
        assert!(!checked.contains("variants"), "{checked}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
