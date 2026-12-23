//! Bent time: a scene whose motion freezes, slows, runs back or jumps while its cameras and its
//! sound go on (`Scene::time_bend`).

use kino_schema::{Layer, LayerType, Scene, SceneBend, TimeBend};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use crate::playback::{resolve_playback, shown_range};

/// A frame this near a jump (seconds) is after it.
const AT_JUMP: f64 = 1e-6;
/// How often a second a bend is looked at to find when a layer shows.
const LOOKS: f64 = 60.0;

/// Where a layer is in the scene's own motion.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bent {
    /// The second of the motion that shows.
    pub time: f64,
    /// Seconds of motion a second: 1 as written, 0 frozen, below 0 backward.
    pub speed: f64,
    /// How many jumps lie behind: from one number to the next the picture cuts.
    pub jumps: usize,
}

impl Bent {
    pub fn straight(time: f64) -> Self {
        Self {
            time,
            speed: 1.0,
            jumps: 0,
        }
    }

    /// The same moment, bent once more by `knots` of `[scene second, second of motion, speed]`.
    /// Between two knots the motion runs smoothly from one speed to the other, before the first it
    /// runs as written and after the last it keeps that speed. Two knots at one second: a cut.
    pub fn by(self, knots: &[[f64; 3]]) -> Self {
        let t = self.time;
        let next = knots.partition_point(|knot| knot[0] <= t + AT_JUMP);
        let Some(&[from, content, speed]) = next.checked_sub(1).map(|i| &knots[i]) else {
            return self;
        };
        let jumps = (knots[..next].windows(2))
            .filter(|k| k[1][0] - k[0][0] <= AT_JUMP && (k[1][1] - k[0][1]).abs() > AT_JUMP)
            .count();
        let past = (t - from).max(0.0);
        let (time, now) = match knots.get(next) {
            Some(&[to, end, leaves]) if to - from > AT_JUMP => {
                let long = to - from;
                let u = past / long;
                let (a, b) = (speed * long, leaves * long);
                let (c, d) = (
                    3.0 * (end - content) - 2.0 * a - b,
                    a + b - 2.0 * (end - content),
                );
                (
                    content + u * (a + u * (c + u * d)),
                    (a + u * (2.0 * c + u * 3.0 * d)) / long,
                )
            }
            _ => (content + speed * past, speed),
        };
        Self {
            time: time.max(0.0),
            // Before the first second there is nothing: it waits there.
            speed: self.speed * if time < 0.0 { 0.0 } else { now },
            jumps: self.jumps + jumps,
        }
    }
}

/// The bend the background of `scene` goes with: that of the whole scene.
pub(crate) fn background_bend(scene: &Scene) -> Option<&SceneBend> {
    (scene.time_bend.as_ref()).filter(|bend| bend.only.is_none())
}

/// The bend of `scene`, `offset` seconds later, for a layer inside `inside` playback windows.
pub(crate) fn placed(bend: &SceneBend, offset: f64, inside: usize) -> TimeBend {
    TimeBend {
        knots: moved(&bend.knots, offset),
        inside,
    }
}

/// `knots` for a nested scene that begins at `offset`.
pub(crate) fn moved(knots: &[[f64; 3]], offset: f64) -> Vec<[f64; 3]> {
    (knots.iter())
        .map(|&[t, content, speed]| [t + offset, content + offset, speed])
        .collect()
}

/// The layers of `scene` that its bend moves: never a camera or a sound, and what stands inside a
/// named layer goes with it.
pub fn bent_layers(scene: &Scene) -> HashSet<&str> {
    let Some(bend) = &scene.time_bend else {
        return HashSet::new();
    };
    let by_id: HashMap<&str, &Layer> = scene.layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let within = |layer: &Layer, names: &[String]| {
        let mut on = Some(layer);
        // A loop of parents is refused elsewhere.
        for _ in 0..=scene.layers.len() {
            let Some(at) = on else { return false };
            if names.contains(&at.id) {
                return true;
            }
            on = (at.parent_id.as_deref()).and_then(|id| by_id.get(id).copied());
        }
        false
    };
    (scene.layers.iter())
        .filter(|l| !matches!(l.layer_type, LayerType::Camera | LayerType::Audio))
        .filter(|l| bend.only.as_ref().is_none_or(|only| within(l, only)))
        .filter(|l| !within(l, &bend.keep))
        .map(|l| l.id.as_str())
        .collect()
}

/// From when to when `layer` of `scene` shows on the scene's own clock, with the scene's bend.
pub fn shown_in(scene: &Scene, layer: &Layer) -> Option<(f64, f64)> {
    let own = (scene.time_bend.as_ref()).filter(|_| bent_layers(scene).contains(layer.id.as_str()));
    let Some(bend) = own else {
        return shown_range(layer, scene.duration);
    };
    let mut layer = layer.clone();
    layer.time_bends.insert(0, placed(bend, 0.0, 0));
    shown_range(&layer, scene.duration)
}

/// The first and last second at which a layer shows whose own clock shows it during `range`.
pub(crate) fn shown_again(layer: &Layer, range: (f64, f64), duration: f64) -> Option<(f64, f64)> {
    if layer.time_bends.is_empty() {
        return Some(range);
    }
    let on = |t: f64| {
        let at = resolve_playback(layer, t).time;
        at >= range.0 - AT_JUMP && at < range.1 - AT_JUMP
    };
    let looks = (duration * LOOKS).ceil().max(1.0) as usize;
    let at = |i: usize| duration * i as f64 / looks as f64;
    let first = (0..looks).find(|&i| on(at(i)))?;
    let last = (0..looks).rev().find(|&i| on(at(i)))?;
    let edge = |mut off: f64, mut shown: f64| {
        for _ in 0..20 {
            let middle = (off + shown) * 0.5;
            if on(middle) {
                shown = middle;
            } else {
                off = middle;
            }
        }
        shown
    };
    let from = if first == 0 {
        0.0
    } else {
        edge(at(first - 1), at(first))
    };
    let to = if last + 1 == looks {
        duration
    } else {
        edge(at(last + 1), at(last))
    };
    Some((from, to))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ExpandComponentsOptions, ReadyScene, RenderTreeOptions, evaluate_layer, expand_components,
    };
    use kino_schema::{Document, create_document, create_layer_with_id};
    use serde_json::json;

    /// Frozen at 1 for a second, then slowly back to half, then a jump to 0.5 as written.
    const KNOTS: [[f64; 3]; 6] = [
        [1.0, 1.0, 1.0],
        [1.0, 1.0, 0.0],
        [2.0, 1.0, 0.0],
        [2.0, 1.0, -0.5],
        [3.0, 0.5, -0.5],
        [3.0, 2.0, 1.0],
    ];

    #[test]
    fn time_freezes_runs_back_and_jumps() {
        let at = |t: f64| Bent::straight(t).by(&KNOTS);
        assert_eq!(at(0.5), Bent::straight(0.5));
        assert_eq!((at(1.5).time, at(1.5).speed), (1.0, 0.0));
        assert!((at(2.5).time - 0.75).abs() < 1e-9 && (at(2.5).speed + 0.5).abs() < 1e-9);
        assert_eq!((at(3.5).time, at(3.5).speed, at(3.5).jumps), (2.5, 1.0, 1));
        // A ramp of speed gives the way between both speeds, and is smooth at its ends.
        let ramp = Bent::straight(2.0).by(&[[1.0, 1.0, 1.0], [3.0, 2.0, 0.0]]);
        assert!((ramp.time - 1.75).abs() < 1e-9 && (ramp.speed - 0.5).abs() < 1e-9);
    }

    fn mover(id: &str) -> Layer {
        let mut layer = create_layer_with_id(LayerType::Rectangle, id);
        layer.name = id.into();
        let slide = json!({ "id": format!("{id}-a"), "kind": "custom", "name": "go", "start": 0,
            "duration": 4, "easing": "linear", "from": { "x": 0 }, "to": { "x": 400 } });
        layer.animations = vec![serde_json::from_value(slide).expect("an animation")];
        layer
    }

    fn bent(layers: Vec<Layer>, bend: &serde_json::Value) -> Document {
        let mut doc = create_document();
        let scene = &mut doc.scenes[0];
        scene.duration = 4.0;
        scene.layers = layers;
        scene.time_bend = Some(serde_json::from_value(bend.clone()).expect("a bend"));
        doc
    }

    fn expanded(doc: &Document) -> Scene {
        let options = ExpandComponentsOptions {
            camera: true,
            ..Default::default()
        };
        expand_components(doc, &doc.scenes[0].id, &options).expect("a scene")
    }

    fn x(doc: &Document, id: &str, time: f64) -> Option<f64> {
        let scene = expanded(doc);
        let layer = scene.layers.iter().find(|l| l.name == id).expect("it");
        let seen = evaluate_layer(layer, time, &Default::default()).expect("a state");
        seen.visible.then_some(seen.x)
    }

    #[test]
    fn layers_follow_bent_time_but_kept_ones_and_cameras_do_not() {
        let mut camera = mover("eye");
        camera.layer_type = LayerType::Camera;
        let mut child = mover("child");
        child.parent_id = Some("group".into());
        let mut group = create_layer_with_id(LayerType::Group, "group");
        group.x = 0.0;
        let layers = vec![mover("one"), camera, group, child];
        let doc = bent(layers, &json!({ "knots": KNOTS, "keep": ["group"] }));
        let near = |id: &str, time: f64, wanted: f64| {
            let got = x(&doc, id, time).expect("it shows");
            assert!((got - wanted).abs() < 0.01, "{id} at {time}: {got}");
        };
        near("one", 1.5, 100.0);
        near("one", 2.5, 75.0);
        near("one", 3.5, 250.0);
        near("eye", 1.5, 150.0);
        near("child", 1.5, 150.0);
    }

    #[test]
    fn a_nested_scene_bends_with_its_place_in_time() {
        let mut doc = bent(vec![mover("inner")], &json!({ "knots": KNOTS }));
        let mut outer = kino_schema::create_scene_with_id("outer");
        outer.duration = 6.0;
        let id = doc.scenes[0].id.clone();
        doc.scenes[0].is_component = true;
        let mut inst = create_layer_with_id(LayerType::Component, "inst");
        inst.component_scene_id = Some(id);
        inst.component_start = Some(1.0);
        outer.layers = vec![inst];
        doc.scenes.insert(0, outer);
        for (time, wanted) in [(1.5, 50.0), (2.5, 100.0), (4.5, 250.0)] {
            let got = x(&doc, "inner", time).expect("it shows");
            assert!((got - wanted).abs() < 0.01, "at {time}: {got}");
        }
    }

    #[test]
    fn a_layer_shows_again_when_its_moment_comes_back() {
        let mut flash = mover("flash");
        for (kind, start) in [("show", 2.2), ("hide", 2.4)] {
            let one = json!({ "id": kind, "kind": kind, "name": kind, "start": start });
            flash
                .animations
                .push(serde_json::from_value(one).expect("an animation"));
        }
        let doc = bent(vec![flash], &json!({ "knots": KNOTS }));
        assert_eq!(x(&doc, "flash", 2.3), None);
        assert!(x(&doc, "flash", 3.3).is_some());
        let scene = expanded(&doc);
        assert_eq!(
            shown_in(&doc.scenes[0], &doc.scenes[0].layers[0]),
            shown_range(&scene.layers[0], 4.0)
        );
        let (from, to) = shown_range(&scene.layers[0], 4.0).expect("it shows");
        assert!(
            (from - 3.2).abs() < 0.01 && (to - 3.4).abs() < 0.01,
            "{from} {to}"
        );
        let options = RenderTreeOptions::default();
        let ready = ReadyScene::of(&doc, &doc.scenes[0].id, &options, false).expect("ready");
        let shows = |scene: &ReadyScene, time: f64| {
            let tree = scene.tree(time, &options).expect("a tree");
            tree.nodes.iter().any(|node| node.visible)
        };
        let unbent = ready.unbent().expect("it bends");
        assert!(shows(&ready, 3.3) && !shows(&unbent, 3.3));
    }
}
