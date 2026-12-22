//! `fly_to` and `focus_on`: the scene's camera goes to a layer or a point, along a way of its own
//! if one is given, and keeps a layer sharp. Nobody has to work out offsets, turns or distances.

use kino_geom::camera::{
    CameraState, camera_focal_distance, camera_focus_for, camera_lens, camera_point_depth,
    camera_project_point,
};
use kino_geom::room::{Card, eye_of, face_on, looking_along};
use kino_geom::tilt::Mat4;
use kino_quality::check_view::ink_box;
use kino_schema::{Animation, Document, EasingSpec, Layer, LayerType, Scene, TimedAnimation};
use kino_text::FontRegistry;
use serde_json::{Value, json};

use crate::reach_ops::Reached;
use crate::stage_op::{animates, edit, is_drawn_place, looked_at, moved_by_animations, number};
use crate::track_op::{label, round};

type Vec3 = [f64; 3];

const FLY_FIELDS: &[&str] = &[
    "op", "type", "layer", "layerId", "scene", "sceneId", "camera", "start", "duration", "fill",
    "whole", "easing", "name", "eye", "look", "via", "path",
];
/// How a flight without points of its own gets there. The first is what it does unasked.
const PATHS: [&str; 3] = ["straight", "track", "arc"];
const FOCUS_FIELDS: &[&str] = &[
    "op", "type", "layer", "layerId", "scene", "sceneId", "camera", "start", "duration", "easing",
    "name", "at", "end", "fstop", "strength",
];
/// Places of the camera kept for each second of a flight or a followed focus, and the most in all.
const KEYS_A_SECOND: f64 = 12.0;
const MOST_KEYS: f64 = 96.0;
/// The share of the way in which the camera turns to what it looks at. Of the way, not of the
/// time: an easing holds back or hurries the turn with the move.
const TURNS_FOR: f64 = 0.4;
/// How many degrees farther from the middle than at the start a layer may be on a plain flight to it.
const STRAYS: f64 = 1.0;
/// Looking this steeply up or down, a small step sideways turns the camera around itself, so it does
/// not aim at a layer from there.
const STEEP: f64 = 75.0;
/// A layer is gone at its very end (a Hide counts 1 ms early), so what ends there is looked at this
/// much earlier.
const JUST: f64 = 0.002;
/// The aperture of a lens that was not in use before.
const OPEN_FSTOP: f64 = 2.0;
/// What turns the picture about the line the camera looks along.
const ROLL: [&str; 2] = ["rollDeg", "rotation"];
/// How far off, as a share of its distance, a thing may be from the focus and still look sharp.
const SHARP: f64 = 0.004;

pub const FLY_HELP: &str = "fly_to {layer?, eye?:[x, y, z], look?:[x, y, z]|\"ahead\", via?:[[x, y, z], ...], start?:0, duration?:1, fill?:1, whole?, easing?, path?:\"straight\"|\"track\"|\"arc\", camera?}: moves and turns the scene's camera layer. With layer alone it ends straight in front of that layer, however the layer is turned. At fill 1 the layer just covers the frame, so a cut to the nested scene that plays on it does not show; fill 0.5 is half as large. whole:true keeps all of it in the frame (words do). eye is where it ends instead, in scene pixels (z grows away), and there it looks at the layer, at look, or ahead along its way. The eye goes straight and the view turns evenly from the first pose to the last; on a flight to a layer alone it leans toward the layer when it would lose it. path:\"track\" goes straight too, but turns to what it looks at early and stays on it; path:\"arc\" swings around it. via are points it flies through on one smooth curve, looking as track does. The receipt gives a few poses on the way and where in the frame they show what it looks at (dry_run:true only shows them) and names each moment it goes through something solid in a drawn place. It starts from where the camera is at start; duration 0 puts the camera there. With eye, a rollDeg that the camera animates on its own keeps running; a flight to a layer needs the roll to face it, and the receipt names every animation it takes over from.";
pub const FOCUS_HELP: &str = "focus_on {layer | at:[x, y, z], start?:0, duration?:0.5, fstop?:2, strength?:1, end?, easing?, camera?}: the scene's camera keeps that layer or point sharp from start on and blurs what is nearer or farther, layers and drawn places alike. It pulls the focus over duration (0: at once), then follows when the camera or the layer moves, to end or until the next focus_on. A smaller fstop blurs more (0.7 to 32). Use it after the camera's moves are set, and again when they change.";

/// Whether something solid of a drawn place lies between two points at a time.
pub type Blocked<'a> = &'a dyn Fn(&Scene, &Layer, &[(f64, [Vec3; 2])]) -> Result<Vec<bool>, String>;

/// Measures that with the renderer.
pub fn measured(
    svc: &crate::AgentService,
    doc: &Document,
    (scene, layer): (&Scene, &Layer),
    legs: &[(f64, [Vec3; 2])],
) -> Result<Vec<bool>, String> {
    crate::shot_fix_ops::on_big_stack(|| {
        let media = crate::stage_media::StageMedia::new(svc.media());
        let mut compositor = media.compositor(doc).map_err(|e| e.to_string())?;
        let one = |(time, [from, to]): &(f64, [Vec3; 2])| {
            let way = [0, 1, 2].map(|i| to[i] - from[i]);
            let far = way.iter().map(|v| v * v).sum::<f64>().sqrt();
            let met = compositor.solid_ahead(
                doc,
                [&scene.id, &layer.id],
                *time,
                [*from, way],
                Some(&media),
            );
            met.map(|met| met.is_some_and(|met| met < far))
                .map_err(|e| e.to_string())
        };
        legs.iter().map(one).collect()
    })
}

pub fn apply(
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
    blocked: Blocked<'_>,
) -> Result<Reached, String> {
    if op.get("type").and_then(Value::as_str) == Some("focus_on") {
        focus_on(doc, op, fonts)
    } else {
        fly_to(doc, op, fonts, blocked)
    }
}

fn only(op: &Value, fields: &[&str]) -> Result<(), String> {
    let mut given = op.as_object().into_iter().flatten().map(|(key, _)| key);
    match given.find(|k| !fields.contains(&k.as_str())) {
        Some(key) => Err(format!(
            "{} has no field \"{key}\". Its own: {}.",
            op["type"].as_str().unwrap_or("it"),
            [&["layer", "camera"], &fields[7..]].concat().join(", ")
        )),
        None => Ok(()),
    }
}

fn point(given: &Value, key: &str) -> Result<Vec3, String> {
    let three = given.as_array().filter(|a| a.len() == 3).and_then(|a| {
        let one = |i: usize| a[i].as_f64().filter(|n| n.is_finite() && n.abs() <= 1e6);
        Some([one(0)?, one(1)?, one(2)?])
    });
    three.ok_or_else(|| {
        format!("{key} is [x, y, z] in scene pixels, z away from the eye, not {given}.")
    })
}

fn easing_of(op: &Value) -> Result<EasingSpec, String> {
    let given = op.get("easing").filter(|v| !v.is_null()).cloned();
    let given = given.unwrap_or_else(|| json!("ease-in-out"));
    let spec = serde_json::from_value(given).map_err(|e| format!("easing: {e}"))?;
    kino_anim::normalize_easing(&spec).map_err(|e| e.to_string())
}

/// The scene, its layers with a steady hand on the camera, and when the op's move runs.
struct Shot<'a> {
    doc: &'a Document,
    scene: &'a Scene,
    still: Scene,
    fonts: Option<&'a FontRegistry>,
    /// From when to when the op's camera is on.
    on: (f64, f64),
}

impl<'a> Shot<'a> {
    fn new(doc: &'a Document, op: &Value, fonts: Option<&'a FontRegistry>) -> Result<Self, String> {
        let (scene, _) = looked_at(doc, op)?;
        // Unshaken: the hand's shake comes on top of the move.
        let mut still = scene.clone();
        for camera in still.layers.iter_mut().filter_map(|l| l.camera.as_mut()) {
            camera.handheld_shake = 0.0;
        }
        Ok(Self {
            doc,
            scene,
            still,
            fonts,
            on: (0.0, scene.duration),
        })
    }

    fn size(&self) -> [f64; 2] {
        [self.scene.width, self.scene.height]
    }

    fn last(&self) -> f64 {
        (self.scene.duration - JUST).max(0.0)
    }

    fn find(&self, id: Option<&str>) -> Option<&'a Layer> {
        let mut layers = self.scene.layers.iter();
        layers.find(|l| Some(l.id.as_str()) == id)
    }

    /// The layer the op is about, when it names one.
    fn layer(&self, op: &Value) -> Result<Option<&'a Layer>, String> {
        let Some(id) = op.get("layerId").and_then(Value::as_str) else {
            return Ok(None);
        };
        let layer = self.find(Some(id));
        let layer = layer.ok_or("layer: no such layer in the camera's scene.")?;
        if matches!(layer.layer_type, LayerType::Audio | LayerType::Camera) {
            return Err(format!("{} is not a layer that is drawn.", label(layer)));
        }
        Ok(Some(layer))
    }

    /// Where the op's camera is at `time`, or at the nearest time it is on.
    fn state(&self, time: f64) -> Result<CameraState, String> {
        let time = time.min(self.on.1 - JUST).max(self.on.0);
        kino_anim::scene_camera(&self.still, time, self.fonts)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("No camera is on at {} s.", round(time, 2)))
    }

    /// The camera layer the op names, or the one that is on at `time`. From here on it is the only
    /// one: where shots meet, the next one's camera is on already.
    fn camera(&mut self, op: &Value, time: f64) -> Result<&'a Layer, String> {
        let scene = self.scene;
        let cameras = || {
            let all = scene.layers.iter();
            all.filter(|l| l.layer_type == LayerType::Camera && l.visible)
        };
        let shown = |l: &Layer| kino_anim::playback::shown_range(l, scene.duration);
        let camera = match op.get("camera").and_then(Value::as_str) {
            Some(id) => cameras().find(|l| l.id == id),
            None => {
                let on = |late: f64| {
                    cameras().find(|l| {
                        shown(l).is_some_and(|(from, to)| from <= time && time < to + late)
                    })
                };
                on(0.0).or_else(|| on(JUST))
            }
        };
        let Some(camera) = camera else {
            let spans = cameras().filter_map(|l| {
                let (from, to) = shown(l)?;
                Some(format!(
                    "{} {} to {} s",
                    label(l),
                    round(from, 3),
                    round(to, 3)
                ))
            });
            return Err(format!(
                "No camera layer is on at {} s ({}).",
                round(time, 3),
                spans.collect::<Vec<_>>().join(", ")
            ));
        };
        self.on = shown(camera).unwrap_or(self.on);
        for other in self.still.layers.iter_mut() {
            if other.layer_type == LayerType::Camera && other.id != camera.id {
                other.visible = false;
            }
        }
        Ok(camera)
    }

    /// The layer's box in its scene at `time`, or only its ink for words.
    fn card(&self, layer: &Layer, time: f64) -> Result<Card, String> {
        let there = self.card_at(layer, time)?;
        let there = there.map_or_else(
            || self.card_at(layer, (time - JUST).max(0.0)),
            |c| Ok(Some(c)),
        );
        there?.ok_or_else(|| {
            format!(
                "{} is not on screen at {} s, when the camera looks at it.",
                label(layer),
                round(time, 2)
            )
        })
    }

    fn card_at(&self, layer: &Layer, time: f64) -> Result<Option<Card>, String> {
        let opts = kino_anim::RenderTreeOptions {
            fonts: self.fonts,
            ..kino_anim::RenderTreeOptions::render_default()
        };
        let tree = kino_anim::build_render_tree(self.doc, &self.scene.id, time, &opts);
        let tree = tree.map_err(|e| e.to_string())?;
        let mut open: Vec<&kino_anim::RenderNode> = tree.nodes.iter().collect();
        while let Some(node) = open.pop() {
            if node.id != layer.id {
                open.extend(&node.children);
                continue;
            }
            let mut card = node.card();
            let ink = (layer.layer_type == LayerType::Text).then(|| ink_box(layer, self.fonts));
            if let Some(ink) = ink
                .flatten()
                .filter(|r| r.width() > 1.0 && r.height() > 1.0)
            {
                card.model = card.model.multiply(Mat4::translate(ink.x0, ink.y0, 0.0));
                (card.width, card.height) = (ink.width(), ink.height());
            }
            return Ok(Some(card));
        }
        Ok(None)
    }
}

/// The animations of `layer` that move its values, while they are switched on.
fn moves(layer: &Layer) -> impl Iterator<Item = &TimedAnimation> {
    layer.animations.iter().filter_map(|a| match a {
        Animation::In(a) | Animation::Out(a) | Animation::Custom(a) => {
            (a.enabled != Some(false)).then_some(a)
        }
        _ => None,
    })
}

fn sets(a: &TimedAnimation, key: &str) -> bool {
    a.from.contains_key(key) || a.to.contains_key(key)
}

/// Whether the camera rolls in an animation of its own by `end`, apart from any pose.
fn rolls_alone(camera: &Layer, end: f64) -> bool {
    moves(camera).any(|a| {
        a.start < end
            && ROLL.iter().any(|key| sets(a, key))
            && !["x", "y", "z", "panDeg", "tiltDeg"]
                .iter()
                .any(|key| sets(a, key))
    })
}

/// Which animations of the camera a flight that sets `pose` cuts short, and which cut it short.
fn takeovers(camera: &Layer, pose: &Value, [start, end]: [f64; 2]) -> Vec<String> {
    let keys = || {
        pose.as_object()
            .into_iter()
            .flatten()
            .map(|(key, _)| key.as_str())
    };
    let both = moves(camera).filter_map(|a| {
        let shared: Vec<&str> = keys().filter(|key| sets(a, key)).collect();
        let (from, to) = (a.start, a.start + a.duration);
        let cut = from <= start && to > start + JUST;
        let cuts = from > start && from < end - JUST;
        if shared.is_empty() || !(cut || cuts) {
            return None;
        }
        let what = format!(
            "{} of {} ({} to {} s)",
            shared.join(", "),
            a.name,
            round(from, 2),
            round(to, 2)
        );
        Some(if cut {
            format!("this replaces {what} from {} s on", round(start, 2))
        } else {
            format!("{what} takes over before it arrives")
        })
    });
    both.collect()
}

/// How many steps a move of `duration` is kept in.
fn steps(duration: f64) -> usize {
    (duration * KEYS_A_SECOND).ceil().clamp(8.0, MOST_KEYS) as usize
}

fn fly_to(
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
    blocked: Blocked<'_>,
) -> Result<Reached, String> {
    only(op, FLY_FIELDS)?;
    let mut shot = Shot::new(doc, op, fonts)?;
    let given = |key: &str| op.get(key).filter(|v| !v.is_null());
    let layer = shot.layer(op)?;
    let eye = given("eye").map(|v| point(v, "eye")).transpose()?;
    if layer.is_none() && eye.is_none() {
        return Err("fly_to needs layer, the one to fly to, or eye:[x, y, z], where to go.".into());
    }
    let ahead = given("look").is_some_and(|v| v == "ahead");
    let look = given("look").filter(|_| !ahead);
    let look = look.map(|v| point(v, "look")).transpose()?;
    let via = given("via").map_or(Ok(Vec::new()), |v| {
        let all = v
            .as_array()
            .ok_or("via is a list of points: [[x, y, z], ...].")?;
        all.iter()
            .map(|p| point(p, "via"))
            .collect::<Result<Vec<_>, String>>()
    })?;
    let path = given("path").map(|v| {
        let known = PATHS.into_iter().find(|p| v == p);
        known.ok_or_else(|| {
            format!("path is \"straight\", \"track\" (on what it looks at all the way) or \"arc\" (around it), not {v}.")
        })
    });
    let path = path.transpose()?;
    let curved = !via.is_empty() || ahead;
    if curved && matches!(path, Some("straight" | "arc")) {
        return Err(
            "via and look:\"ahead\" are a way of their own: leave path out, or leave them out."
                .into(),
        );
    }
    let arc = path == Some("arc");
    if (arc || path == Some("track")) && !curved && layer.is_none() && look.is_none() {
        return Err(
            "That path needs layer or look:[x, y, z], what the camera looks at on its way.".into(),
        );
    }
    let start = number(op, "start")?.unwrap_or(0.0).max(0.0);
    let duration = number(op, "duration")?.unwrap_or(1.0).max(0.0);
    let fill = number(op, "fill")?.unwrap_or(1.0);
    if !(0.01..=100.0).contains(&fill) {
        return Err("fill is how much of the frame the layer takes: 1 covers it, 0.5 half.".into());
    }
    let words = layer.is_some_and(|l| l.layer_type == LayerType::Text);
    let whole = given("whole").and_then(Value::as_bool).unwrap_or(words);
    let end = (start + duration).min(shot.last());
    // Two shots meet at the end of a flight: it is a move of the first one's camera.
    let arrives = (end - JUST).max(start.min(end));
    let camera = shot.camera(op, arrives)?;
    let from = shot.state(start.min(end))?;
    // The lens it has when it gets there decides how far away it stops.
    let fov_deg = shot.state(end)?.fov_deg;
    let [w, h] = shot.size();
    let at_eye = |eye: Vec3, [pan, tilt]: [f64; 2], roll: f64, fov: f64| CameraState {
        x: eye[0] - w * 0.5,
        y: eye[1] - h * 0.5,
        z: eye[2] + camera_focal_distance(h, fov),
        pan_deg: pan,
        tilt_deg: tilt,
        roll_deg: roll,
        fov_deg: fov,
        ..from
    };
    // What it looks at on its way: a point, or nothing and it looks along its way.
    let target = |time: f64| -> Result<Option<Vec3>, String> {
        match (look, layer) {
            _ if ahead => Ok(None),
            (Some(at), _) => Ok(Some(at)),
            (None, Some(layer)) => shot.card(layer, time.min(end)).map(|c| Some(c.middle())),
            (None, None) => Ok(None),
        }
    };
    let minus = |a: Vec3, b: Vec3| [0, 1, 2].map(|i| a[i] - b[i]);
    let begin = eye_of(&from, w, h);
    let mut to = match eye {
        Some(eye) => {
            let last = via.last().copied().unwrap_or(begin);
            let way = target(end)?.map_or(minus(eye, last), |at| minus(at, eye));
            let still = way.iter().all(|v| v.abs() < 1e-6);
            let turn = if still || (duration <= 0.0 && look.is_none() && layer.is_none()) {
                [from.pan_deg, from.tilt_deg]
            } else {
                looking_along(way, from.pan_deg)
            };
            at_eye(eye, turn, 0.0, fov_deg)
        }
        None => {
            let layer = layer.ok_or("fly_to needs layer.")?;
            let card = shot.card(layer, end)?;
            face_on(&CameraState { fov_deg, ..from }, [w, h], &card, whole, fill)
        }
    };
    let there = |time: f64| match target(time) {
        Ok(Some(at)) => Ok(Some(at)),
        _ => target(end),
    };
    // A way through eye says nothing about the roll, so one the camera has of its own goes on.
    let own_roll = eye.is_some() && rolls_alone(camera, end);
    let pose = |cam: &CameraState| {
        let mut pose = json!({
            "x": round(cam.x, 3), "y": round(cam.y, 3), "z": round(cam.z, 3),
            "panDeg": round(cam.pan_deg, 4), "tiltDeg": round(cam.tilt_deg, 4),
            "rollDeg": round(cam.roll_deg, 4),
        });
        // The pose is all of its turn, so what it was turned with otherwise ends here.
        for (key, had) in [
            ("rotateX", camera.rotate_x.unwrap_or(0.0) != 0.0),
            ("rotateY", camera.rotate_y.unwrap_or(0.0) != 0.0),
            ("rotation", camera.rotation != 0.0),
        ] {
            if had || animates(camera, key) {
                pose[key] = json!(0);
            }
        }
        if let Some(pose) = pose.as_object_mut().filter(|_| own_roll) {
            pose.retain(|key, _| !ROLL.contains(&key.as_str()));
        }
        pose
    };
    let name = op.get("name").cloned().unwrap_or_else(|| {
        json!(layer.map_or("Fly".to_string(), |l| format!("Fly to {}", l.name)))
    });
    let mut notes = Vec::new();
    let change = if duration > 0.0 {
        let easing = easing_of(op)?;
        let mut move_ = json!({
            "kind": "custom", "name": name, "start": start, "duration": duration,
            "from": pose(&from), "to": pose(&to), "easing": easing,
        });
        let mut legs = Vec::new();
        let flown = curved || arc || path == Some("track");
        // Alone to a layer, moving and turning at one pace can still lose it on the way. Then the
        // camera aims at it instead: as far off as at the start, and less and less so.
        let off = |state: &CameraState, at: Vec3| {
            let [pan, tilt] = looking_along(minus(at, eye_of(state, w, h)), state.pan_deg);
            [state.pan_deg - pan, state.tilt_deg - tilt]
        };
        let mut aims = None;
        let steep = from.tilt_deg.abs().max(to.tilt_deg.abs()) > STEEP;
        let leans = eye.is_none() && !flown && path.is_none() && !steep;
        if let Some(at) = there(start)?.filter(|_| leans) {
            let far = |a: Vec3, b: Vec3| minus(a, b).iter().fold(0.0f64, |sum, v| sum.hypot(*v));
            let first = off(&from, at);
            let (mut worst, mut nearest) = (0.0f64, f64::MAX);
            for i in 0..=8 {
                let share = i as f64 / 8.0;
                let mix = |a: f64, b: f64| a + (b - a) * share;
                let now = CameraState {
                    x: mix(from.x, to.x),
                    y: mix(from.y, to.y),
                    z: mix(from.z, to.z),
                    pan_deg: mix(from.pan_deg, to.pan_deg),
                    tilt_deg: mix(from.tilt_deg, to.tilt_deg),
                    ..from
                };
                let at = there(start + duration * share)?.unwrap_or(at);
                let [pan, tilt] = off(&now, at);
                worst = worst.max(pan.hypot(tilt));
                nearest = nearest.min(far(at, eye_of(&now, w, h)));
            }
            // Past the layer or through it, aiming at it would whip the camera around.
            let last = there(end)?.unwrap_or(at);
            let ends = far(at, begin).min(far(last, eye_of(&to, w, h)));
            let strays = worst > first[0].hypot(first[1]) + STRAYS;
            aims = (strays && nearest > ends * 0.9).then_some(first);
        }
        let many = steps(duration);
        // The distance that keeps the eye on its line changes with a lens that zooms on the way.
        let mut zooms = false;
        for i in 0..=8 {
            let time = (start + duration * i as f64 / 8.0).min(end);
            zooms |= (shot.state(time)?.fov_deg - from.fov_deg).abs() > 1e-6;
        }
        let kept = flown || zooms || aims.is_some();
        if kept || eye.is_some() {
            let last = eye_of(&to, w, h);
            let points = match target(end)?.filter(|_| arc) {
                Some(middle) => around(middle, begin, last, from.pan_deg),
                None => [&[begin], &via[..], &[last]].concat(),
            };
            let way = Curve::through(&points);
            let mut keys = Vec::new();
            let (mut pan, mut seen) = (from.pan_deg, begin);
            let behind = target(start)?.filter(|_| arc).map(|at| off(&from, at));
            for i in 0..=many {
                let t = i as f64 / many as f64;
                let time = (start + duration * t).min(end);
                let gone = kino_anim::easing_at_or_linear(Some(&easing), t, None);
                let (here, along) = way.at(gone);
                let at = match (flown, aims) {
                    (true, _) => target(time)?,
                    (_, Some(_)) => there(time)?,
                    _ => None,
                };
                let turn = at.map_or(along, |at| minus(at, here));
                let [to_pan, to_tilt] = looking_along(turn, pan);
                let mix = |a: f64, b: f64, share: f64| a + (b - a) * share;
                let tilt;
                if let Some(first) = aims {
                    pan = to_pan + first[0] * (1.0 - gone);
                    tilt = to_tilt + first[1] * (1.0 - gone);
                } else if !flown {
                    pan = mix(from.pan_deg, to.pan_deg, gone);
                    tilt = mix(from.tilt_deg, to.tilt_deg, gone);
                } else {
                    // From where it looked to what it looks at, then with it.
                    let share = (gone / TURNS_FOR).clamp(0.0, 1.0);
                    let share = share * share * (3.0 - 2.0 * share);
                    // Around a thing it already looks at, it never looks away from it.
                    (pan, tilt) = match behind {
                        Some(off) => (
                            to_pan + off[0] * (1.0 - share),
                            to_tilt + off[1] * (1.0 - share),
                        ),
                        None => (
                            mix(from.pan_deg, to_pan, share),
                            mix(from.tilt_deg, to_tilt, share),
                        ),
                    };
                }
                let now = CameraState {
                    roll_deg: mix(from.roll_deg, to.roll_deg, gone.clamp(0.0, 1.0)),
                    ..at_eye(here, [pan, tilt], 0.0, shot.state(time)?.fov_deg)
                };
                let now = if i == many && (eye.is_none() || !flown) {
                    to
                } else {
                    now
                };
                keys.push(json!({ "t": round(t, 5), "value": pose(&now), "ease": "linear" }));
                if i > 0 && (flown || eye.is_some()) {
                    legs.push((time, [seen, here]));
                }
                seen = here;
            }
            if kept {
                move_["to"] = keys[many]["value"].clone();
                let turned = |key: &str| keys[many]["value"][key].as_f64().unwrap_or(0.0);
                (to.pan_deg, to.tilt_deg) = (turned("panDeg"), turned("tiltDeg"));
                move_["keys"] = json!(keys);
            }
        }
        let places = shot
            .scene
            .layers
            .iter()
            .filter(|l| l.visible && is_drawn_place(l));
        for place in places.filter(|_| !legs.is_empty()) {
            let shown = kino_anim::playback::shown_range(place, shot.scene.duration);
            let shown = shown.unwrap_or((0.0, 0.0));
            let there: Vec<_> = (legs.iter().copied())
                .filter(|(time, _)| shown.0 <= *time && *time <= shown.1)
                .collect();
            // A place that is not there then stops nothing, and asking starts a renderer.
            if there.is_empty() {
                continue;
            }
            let through = blocked(shot.scene, place, &there)?;
            let mut hits = there
                .iter()
                .zip(through)
                .filter(|(_, hit)| *hit)
                .map(|(leg, _)| leg);
            if let Some((time, [_, at])) = hits.next() {
                let more = hits.count();
                notes.push(format!(
                    "at {} s it goes into something solid of {} near [{}]{}: move eye or via, unless it should",
                    round(*time, 2),
                    label(place),
                    at.map(|v| v.round().to_string()).join(", "),
                    if more > 0 { format!(", and {more} more times") } else { String::new() }
                ));
            }
        }
        notes.extend(takeovers(camera, &move_["to"], [start, end]));
        json!({ "type": "add_animation", "sceneId": shot.scene.id, "layerId": camera.id, "animation": move_ })
    } else {
        let mut props = pose(&to);
        let mut lens = serde_json::to_value(camera.camera.unwrap_or_default()).unwrap_or_default();
        for key in ["panDeg", "tiltDeg", "rollDeg"] {
            if let Some(turn) = props.as_object_mut().and_then(|p| p.remove(key)) {
                lens[key] = turn;
            }
        }
        props["camera"] = lens;
        json!({ "type": "update_layer", "sceneId": shot.scene.id, "layerId": camera.id, "properties": props })
    };
    let arrived = match (layer, eye) {
        (Some(layer), None) => format!("{} faces {}", label(camera), label(layer)),
        _ => format!("{} is there", label(camera)),
    };
    notes.insert(
        0,
        format!(
            "{arrived} from {} s: x {}, y {}, z {}, panDeg {}, tiltDeg {}",
            round(start + duration, 2),
            to.x.round(),
            to.y.round(),
            to.z.round(),
            round(to.pan_deg, 1) + 0.0,
            round(to.tilt_deg, 1) + 0.0, // -0 reads as 0
        ),
    );
    let document = edit(doc, change, fonts)?;
    if duration <= 0.0 {
        notes.extend(moved_by_animations(camera));
        return Ok(Reached { document, notes });
    }
    // What the camera then does, read back from the edited scene.
    let mut made = Shot::new(&document, op, fonts)?;
    made.camera(op, arrives)?;
    let mut poses = Vec::new();
    for share in [0.0, 0.25, 0.5, 0.75] {
        let time = (start + duration * share).min(end);
        let now = made.state(time)?;
        let mut pose = format!(
            "{} s [{}] {}/{}",
            round(time, 2),
            eye_of(&now, w, h).map(|v| v.round().to_string()).join(", "),
            now.pan_deg.round() + 0.0,
            now.tilt_deg.round() + 0.0
        );
        if let Some(at) = there(time)? {
            let seen = camera_project_point(&now, w, h, at[0], at[1], at[2]);
            let seen = seen.map(|p| [p.x / w, p.y / h].map(|v| (v * 100.0).round()));
            pose += &match seen.filter(|p| p.iter().all(|v| (0.0..=100.0).contains(v))) {
                Some([x, y]) => format!(" at {x}% {y}%"),
                None => " out of frame".to_string(),
            };
        }
        poses.push(pose);
    }
    let shows = if there(end)?.is_some() {
        ", where the frame has what it looks at"
    } else {
        ""
    };
    notes.insert(
        1,
        format!("its way (eye, pan/tilt{shows}): {}", poses.join("; ")),
    );
    Ok(Reached { document, notes })
}

/// A way around `middle`: how far off the eye is, on which side of it and how high change evenly.
fn around(middle: Vec3, from: Vec3, to: Vec3, pan: f64) -> Vec<Vec3> {
    const POINTS: usize = 24;
    let seen = |eye: Vec3, pan: f64| {
        let way = [0, 1, 2].map(|i| middle[i] - eye[i]);
        let [pan, tilt] = looking_along(way, pan);
        [way.iter().map(|v| v * v).sum::<f64>().sqrt(), pan, tilt]
    };
    let last = seen(to, seen(from, pan)[1]);
    let first = seen(from, last[1]);
    let at = |i: usize| {
        let share = i as f64 / POINTS as f64;
        let [far, pan, tilt] = [0, 1, 2].map(|n| first[n] + (last[n] - first[n]) * share);
        let (pan, tilt) = (pan.to_radians(), tilt.to_radians());
        [
            middle[0] - far * tilt.cos() * pan.sin(),
            middle[1] + far * tilt.sin(),
            middle[2] - far * tilt.cos() * pan.cos(),
        ]
    };
    (0..=POINTS).map(at).collect()
}

/// One smooth way through a list of points, measured by its length.
struct Curve {
    /// Places close together along the way, each with how far along it is.
    dots: Vec<(f64, Vec3)>,
}

impl Curve {
    const DOTS: usize = 40;

    fn through(points: &[Vec3]) -> Self {
        let far = |a: Vec3, b: Vec3| {
            let sum: f64 = (0..3).map(|i| (a[i] - b[i]).powi(2)).sum();
            sum.sqrt()
        };
        let mut points = points.to_vec();
        points.dedup_by(|a, b| far(*a, *b) < 1e-6);
        // One more at either end, so the way leaves the first and meets the last without a bend.
        let beyond = |a: Vec3, b: Vec3| [0, 1, 2].map(|i| 2.0 * a[i] - b[i]);
        let mut dots = vec![(0.0, points[0])];
        for i in 1..points.len() {
            let (b, c) = (points[i - 1], points[i]);
            let a = if i > 1 { points[i - 2] } else { beyond(b, c) };
            let d = points.get(i + 1).copied().unwrap_or(beyond(c, b));
            // Knots by the root of the distance: no loops where points lie close together.
            let knot = |a: Vec3, b: Vec3| far(a, b).sqrt().max(1e-6);
            let (ab, bc, cd) = (knot(a, b), knot(b, c), knot(c, d));
            for k in 1..=Self::DOTS {
                let t = k as f64 / Self::DOTS as f64;
                let at = [0, 1, 2].map(|n| {
                    let slope = |a: f64, b: f64, c: f64, ab: f64, bc: f64| {
                        (b - a) / ab - (c - a) / (ab + bc) + (c - b) / bc
                    };
                    let out = slope(a[n], b[n], c[n], ab, bc) * bc;
                    let into = slope(b[n], c[n], d[n], bc, cd) * bc;
                    let (t2, t3) = (t * t, t * t * t);
                    (2.0 * t3 - 3.0 * t2 + 1.0) * b[n]
                        + (t3 - 2.0 * t2 + t) * out
                        + (3.0 * t2 - 2.0 * t3) * c[n]
                        + (t3 - t2) * into
                });
                let (gone, last) = dots[dots.len() - 1];
                dots.push((gone + far(last, at), at));
            }
        }
        Self { dots }
    }

    /// The place at `share` of the way and the direction it goes there. An easing that overshoots
    /// goes on straight ahead.
    fn at(&self, share: f64) -> (Vec3, Vec3) {
        let long = self.dots[self.dots.len() - 1].0;
        if self.dots.len() < 2 || long <= 0.0 {
            return (self.dots[0].1, [0.0, 0.0, 1.0]);
        }
        let gone = share * long;
        let next = self.dots.partition_point(|(d, _)| *d < gone);
        let next = next.clamp(1, self.dots.len() - 1);
        let ((da, a), (db, b)) = (self.dots[next - 1], self.dots[next]);
        let t = (gone - da) / (db - da).max(1e-9);
        let way = [0, 1, 2].map(|i| b[i] - a[i]);
        ([0, 1, 2].map(|i| a[i] + way[i] * t), way)
    }
}

fn focus_on(doc: &Document, op: &Value, fonts: Option<&FontRegistry>) -> Result<Reached, String> {
    only(op, FOCUS_FIELDS)?;
    let mut shot = Shot::new(doc, op, fonts)?;
    let layer = shot.layer(op)?;
    let at = op.get("at").filter(|v| !v.is_null());
    let at = at.map(|v| point(v, "at")).transpose()?;
    if at.is_none() && layer.is_none() {
        return Err("focus_on needs layer, or at:[x, y, z], what to keep sharp.".into());
    }
    if let Some(place) = layer.filter(|l| at.is_none() && is_drawn_place(l)) {
        return Err(format!(
            "{} is a whole place, near and far at once: say which point of it with at:[x, y, z].",
            label(place)
        ));
    }
    let start = number(op, "start")?.unwrap_or(0.0).clamp(0.0, shot.last());
    let duration = number(op, "duration")?.unwrap_or(0.5).max(0.0);
    let camera = shot.camera(op, start)?;
    let shown = |l: &Layer| {
        let range = kino_anim::playback::shown_range(l, shot.scene.duration);
        range.map_or(shot.last(), |(_, to)| to.min(shot.last()))
    };
    // It follows until the camera or the layer goes, or until a later focus takes over.
    let next = camera.animations.iter().filter_map(|a| match a {
        kino_schema::Animation::Custom(a) if a.to.contains_key("focusDistance") => Some(a.start),
        _ => None,
    });
    let next = next.filter(|s| *s > start + 1e-3).fold(f64::MAX, f64::min);
    let end = number(op, "end")?.unwrap_or(f64::MAX);
    let end = (end.min(next).min(shown(camera))).min(layer.map_or(f64::MAX, shown));
    let end = end.max(start);

    let mut lens = camera.camera.unwrap_or_default();
    let had_lens = lens.dof_strength > 0.0 || animates(camera, "dofStrength");
    // A lens that was not in use has nothing to pull from: it is sharp there at once.
    let duration = if had_lens {
        duration.min(end - start)
    } else {
        0.0
    };
    let set = |key: &str, to: &mut f64, [least, most]: [f64; 2]| match number(op, key)? {
        Some(v) if !(least..=most).contains(&v) => {
            Err(format!("{key} is from {least} to {most}, not {v}."))
        }
        Some(v) => {
            *to = v;
            Ok(())
        }
        None => Ok(()),
    };
    if !had_lens {
        (lens.dof_strength, lens.aperture_fstop) = (1.0, OPEN_FSTOP);
    }
    set("strength", &mut lens.dof_strength, [0.0, 1.0])?;
    set("fstop", &mut lens.aperture_fstop, [0.7, 32.0])?;

    let easing = easing_of(op)?;
    let [w, h] = shot.size();
    let from = shot.state(start)?.focus_distance;
    let many = steps(end - start);
    let mut seen = Vec::new();
    for i in 0..=many {
        let time = start + (end - start) * i as f64 / many as f64;
        let state = shot.state(time)?;
        let middle = match (at, layer) {
            (Some(at), _) => at,
            (None, Some(layer)) => match shot.card(layer, time) {
                Ok(card) => card.middle(),
                Err(_) if i > 0 => break,
                Err(why) => return Err(why),
            },
            (None, None) => break,
        };
        let away = camera_point_depth(&state, w, h, middle[0], middle[1], middle[2]);
        if i == 0 && away <= 0.0 {
            return Err(format!(
                "That is behind the camera at {} s, so it cannot be in focus.",
                round(time, 2)
            ));
        }
        seen.push((time, away, camera_focus_for(&state, [w, h], middle)));
    }
    let (_, away, first) = seen[0];
    let pulls = duration > 0.0;
    let value = |focus: f64| json!({ "focusDistance": round(focus, 1) });
    let strays = |to: f64| {
        let off = |(time, away, focus): &(f64, f64, f64)| {
            *time >= start + duration && (focus - to).abs() > SHARP * away.max(1.0)
        };
        seen.iter().any(off)
    };
    let settled = seen
        .iter()
        .find(|(time, ..)| *time >= start + duration - 1e-9);
    let settled = settled.map_or(first, |s| s.2);
    let name = op.get("name").cloned().unwrap_or_else(|| {
        json!(layer.map_or("Focus".to_string(), |l| format!("Focus on {}", l.name)))
    });
    let mut made = json!({ "kind": "custom", "name": name, "start": start });
    let follows = strays(settled);
    if follows {
        let long = (end - start).max(1e-3);
        let keys: Vec<Value> = (seen.iter())
            .map(|(time, _, focus)| {
                let t = (time - start) / long;
                let share = if pulls && *time < start + duration {
                    kino_anim::easing_at_or_linear(Some(&easing), (time - start) / duration, None)
                } else {
                    1.0
                };
                json!({ "t": round(t, 5), "value": value(from + (focus - from) * share), "ease": "linear" })
            })
            .collect();
        made["duration"] = json!(long);
        made["from"] = keys[0]["value"].clone();
        made["to"] = keys[keys.len() - 1]["value"].clone();
        made["easing"] = json!("linear");
        made["keys"] = json!(keys);
    } else {
        made["duration"] = json!(if pulls { duration } else { 0.0 });
        made["from"] = value(if pulls { from } else { settled });
        made["to"] = value(settled);
        made["easing"] = json!(easing);
    }
    if !had_lens {
        lens.focus_distance = round(first, 1);
    }
    let still = !follows && !pulls && (!had_lens || start <= 0.0) && next == f64::MAX;
    let still = still && !animates(camera, "focusDistance");
    if still {
        lens.focus_distance = round(settled, 1);
    }
    let mut document = edit(
        doc,
        json!({ "type": "update_layer", "sceneId": shot.scene.id, "layerId": camera.id, "properties": { "camera": lens } }),
        fonts,
    )?;
    if !still {
        document = edit(
            &document,
            json!({ "type": "add_animation", "sceneId": shot.scene.id, "layerId": camera.id, "animation": made }),
            fonts,
        )?;
    }
    let what = match (at, layer) {
        (None, Some(layer)) => label(layer).to_string(),
        _ => "that point".to_string(),
    };
    let now = CameraState {
        focus_distance: first,
        aperture_fstop: lens.aperture_fstop,
        dof_strength: lens.dof_strength,
        ..shot.state(start)?
    };
    // Where the blur becomes easy to see, which says how deep the sharp part is.
    let soft = camera_lens(&now, h).filter(|l| l.spread > 2.0).map(|l| {
        let part = 2.0 / l.spread;
        format!(
            "; about {} to {} px from the eye looks sharp",
            (away / (1.0 + part)).round(),
            (away / (1.0 - part).max(1e-3)).round()
        )
    });
    let notes = vec![format!(
        "{} is in focus from {} s{}, {} px from the eye then{}",
        what,
        round(start + if pulls { duration } else { 0.0 }, 2),
        if follows {
            format!(" and followed to {} s", round(end, 2))
        } else {
            String::new()
        },
        away.round(),
        soft.unwrap_or_default()
    )];
    Ok(Reached { document, notes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_geom::camera::camera_blur_at;
    use kino_schema::create_layer_with_id;

    /// A scene with a camera, a picture on its left wall and a block that hides nothing.
    fn room() -> (Document, Layer) {
        let mut doc = kino_schema::create_document();
        let mut camera = create_layer_with_id(LayerType::Camera, "cam");
        camera.name = "cam".into();
        let mut wall = create_layer_with_id(LayerType::Rectangle, "wall");
        (wall.name, wall.width, wall.height) = ("wall".into(), 800.0, 400.0);
        (wall.x, wall.y, wall.z, wall.rotate_y) = (-300.0, 400.0, 900.0, Some(90.0));
        doc.scenes[0].layers = vec![camera, wall.clone()];
        (doc, wall)
    }

    fn done(doc: &Document, op: Value) -> Reached {
        let mut op = op;
        op["sceneId"] = json!(doc.scenes[0].id);
        apply(doc, &op, None, &|_, _, legs| Ok(vec![false; legs.len()])).expect("it works")
    }

    fn state(doc: &Document, time: f64) -> CameraState {
        let camera = kino_anim::scene_camera(&doc.scenes[0], time, None);
        camera.expect("no error").expect("on")
    }

    #[test]
    fn the_camera_ends_straight_in_front_of_what_hangs_on_a_wall() {
        let (doc, wall) = room();
        let flown = done(
            &doc,
            json!({ "type": "fly_to", "layerId": "wall", "start": 0.5 }),
        );
        let (from, there) = (state(&flown.document, 0.2), state(&flown.document, 2.0));
        assert_eq!((from.x, from.z, from.pan_deg), (0.0, 0.0, 0.0));
        assert!((there.pan_deg + 90.0).abs() < 1e-6, "{there:?}");
        let (w, h) = (doc.scenes[0].width, doc.scenes[0].height);
        let screen = |down: f64| {
            let (x, y) = (wall.x + 400.0, wall.y + 200.0);
            camera_project_point(&there, w, h, x, y + down * 200.0, wall.z).expect("in front")
        };
        let (top, low) = (screen(-1.0), screen(1.0));
        assert!(
            (low.y - top.y - h.max(w * 0.5)).abs() < 0.1,
            "{top:?} {low:?}"
        );
    }

    #[test]
    fn a_flight_to_a_turned_layer_keeps_it_in_the_frame() {
        let (mut doc, _) = room();
        let wall = &mut doc.scenes[0].layers[1];
        (wall.x, wall.y, wall.z, wall.rotate_y) = (1400.0, 300.0, 1500.0, Some(50.0));
        let (w, h) = (doc.scenes[0].width, doc.scenes[0].height);
        let middle = [
            1400.0 + wall_half(&doc)[0],
            300.0 + wall_half(&doc)[1],
            1500.0,
        ];
        for easing in ["linear", "ease-in"] {
            let op = json!({ "type": "fly_to", "layerId": "wall", "duration": 2, "fill": 0.5,
                "easing": easing });
            let flown = done(&doc, op).document;
            let off = |time: f64| {
                let state = state(&flown, time);
                let seen = camera_project_point(&state, w, h, middle[0], middle[1], middle[2]);
                (seen.expect("in front").x - w * 0.5).abs()
            };
            for i in 0..=20 {
                let now = off(i as f64 * 0.1);
                assert!(now < off(0.0) + 20.0, "{easing} {i}: {now} of {}", off(0.0));
            }
            assert!(off(2.0) < 0.1);
        }
    }

    fn wall_half(doc: &Document) -> [f64; 2] {
        let wall = &doc.scenes[0].layers[1];
        [wall.width * 0.5, wall.height * 0.5]
    }

    #[test]
    fn a_flight_goes_through_its_points_and_keeps_looking_at_its_target() {
        let (doc, _) = room();
        let (w, h) = (doc.scenes[0].width, doc.scenes[0].height);
        let op = json!({ "type": "fly_to", "eye": [200.0, 300.0, 2500.0], "look": [900.0, 500.0, 1500.0],
            "via": [[1700.0, 300.0, 800.0]], "duration": 3, "easing": "linear" });
        let flown = done(&doc, op.clone()).document;
        let nearest = (0..=300)
            .map(|i| {
                let eye = eye_of(&state(&flown, i as f64 * 0.01), w, h);
                (eye[0] - 1700.0)
                    .hypot(eye[1] - 300.0)
                    .hypot(eye[2] - 800.0)
            })
            .fold(f64::MAX, f64::min);
        assert!(nearest < 25.0, "it passes its point: {nearest}");
        for time in [1.5, 2.2, 3.0] {
            let seen = camera_project_point(&state(&flown, time), w, h, 900.0, 500.0, 1500.0);
            let seen = seen.expect("in front");
            assert!(
                (seen.x - w * 0.5).hypot(seen.y - h * 0.5) < 60.0,
                "{time}: {seen:?}"
            );
        }
        let end = eye_of(&state(&flown, 3.5), w, h);
        assert!((end[0] - 200.0).abs() + (end[2] - 2500.0).abs() < 0.1);

        // It says when it goes through something solid.
        let mut hills = create_layer_with_id(LayerType::Rectangle, "hills");
        let code = "fn solid(p: vec3f) -> f32 { return 900.0 - p.y; }";
        let effect = kino_anim::create_program_animation(
            code,
            Default::default(),
            &hills,
            4.0,
            "fx",
            &Default::default(),
        );
        hills.name = "hills".into();
        hills.animations = vec![kino_schema::Animation::Effect(effect.expect("a program"))];
        let mut drawn = doc.clone();
        drawn.scenes[0].layers.push(hills);
        let mut op = op;
        op["sceneId"] = json!(drawn.scenes[0].id);
        let told = apply(&drawn, &op, None, &|_, _, legs| {
            Ok(legs.iter().map(|(time, _)| *time > 2.0).collect())
        });
        let told = told.expect("it flies").notes.join(" ");
        assert!(told.contains("into something solid of hills"), "{told}");
    }

    /// `doc` with an animation on one of its layers.
    fn with(doc: &Document, layer: &str, animation: Value) -> Document {
        let op = json!({ "type": "add_animation", "sceneId": doc.scenes[0].id, "layerId": layer,
            "animation": animation });
        edit(doc, op, None).expect("an animation")
    }

    #[test]
    fn a_move_may_end_where_its_camera_and_its_layer_end() {
        let (mut doc, _) = room();
        doc.scenes[0].duration = 9.0;
        let gone = |id: &str| json!({ "id": id, "name": "Hide", "kind": "hide", "start": 5 });
        let doc = with(&with(&doc, "cam", gone("h1")), "wall", gone("h2"));
        // Alone, and with the next shot's camera on from that very moment, before it in the list.
        let mut next = doc.clone();
        let mut other = create_layer_with_id(LayerType::Camera, "next");
        (other.name, other.x) = ("next".into(), 5000.0);
        next.scenes[0].layers.insert(0, other);
        let show = json!({ "id": "s1", "name": "Show", "kind": "show", "start": 5 });
        let next = with(&next, "next", show);
        for doc in [&doc, &next] {
            let fly = json!({ "type": "fly_to", "layerId": "wall", "start": 0, "duration": 5 });
            let flown = done(doc, fly).document;
            assert!((state(&flown, 4.99).pan_deg + 90.0).abs() < 0.1);
            let focus = json!({ "type": "focus_on", "layerId": "wall", "duration": 5 });
            let sharp = done(&flown, focus).document;
            for layer in &sharp.scenes[0].layers {
                let most = if layer.id == "cam" { 3 } else { 1 };
                assert_eq!(layer.animations.len(), most, "{}", layer.id);
            }
        }
    }

    #[test]
    fn a_flight_keeps_the_roll_and_names_what_it_replaces() {
        let (doc, _) = room();
        let roll = json!({ "id": "r", "name": "Roll", "kind": "custom", "start": 0.5, "duration": 3,
            "easing": "linear", "from": { "rollDeg": 0 }, "to": { "rollDeg": 180 } });
        let doc = with(&doc, "cam", roll);
        let eye = json!({ "type": "fly_to", "eye": [900.0, 500.0, 300.0], "look": [500.0, 600.0, 900.0],
            "start": 1, "duration": 2 });
        let kept = done(&doc, eye);
        for time in [1.0, 2.0, 3.0, 4.0] {
            let (was, now) = (state(&doc, time), state(&kept.document, time));
            assert!(
                (was.roll_deg - now.roll_deg).abs() < 1e-3,
                "{time}: {now:?}"
            );
        }
        assert_eq!(kept.notes.len(), 2, "{:?}", kept.notes);

        let faces = json!({ "type": "fly_to", "layerId": "wall", "start": 1, "duration": 2 });
        let faces = done(&doc, faces);
        assert!(state(&faces.document, 3.5).roll_deg.abs() < 1e-3);
        let told = faces.notes.join(" ");
        assert!(
            told.contains("replaces rollDeg of Roll (0.5 to 3.5 s)"),
            "{told}"
        );
    }

    #[test]
    fn every_easing_shows_the_target_the_same_way_along_the_flight() {
        let (doc, _) = room();
        let (w, h) = (doc.scenes[0].width, doc.scenes[0].height);
        // How far the target is from the middle of the frame when the eye is at `share` of its way.
        let off = |easing: &str, share: f64| {
            let op = json!({ "type": "fly_to", "eye": [2400.0, 500.0, 1200.0],
                "look": [1500.0, 500.0, 1800.0], "duration": 4, "easing": easing, "path": "track" });
            let flown = done(&doc, op).document;
            let far = |time: f64| {
                let [a, b] = [0.0, time].map(|t| state(&flown, t));
                (b.x - a.x).hypot(b.z - a.z)
            };
            let time = (0..=400)
                .map(|i| i as f64 * 0.01)
                .find(|t| far(*t) >= share * far(4.0));
            let time = time.expect("it gets there");
            let seen = camera_project_point(&state(&flown, time), w, h, 1500.0, 500.0, 1800.0);
            seen.expect("in front").x - w * 0.5
        };
        for share in [0.1, 0.2, 0.3, 0.5, 0.9] {
            let all = ["linear", "ease-in", "ease-out"].map(|easing| off(easing, share));
            assert!(
                all.iter().all(|x| (x - all[0]).abs() < 25.0),
                "{share}: {all:?}"
            );
        }
    }

    /// How far the flight's eye is from the straight line between its ends, in pixels, and how many
    /// degrees its turn is from an even one, at the worst moment of 1 to 3 s.
    fn bent(doc: &Document) -> [f64; 2] {
        let (w, h) = (doc.scenes[0].width, doc.scenes[0].height);
        let [a, b] = [1.0, 3.0].map(|t| state(doc, t));
        let [from, to] = [a, b].map(|s| eye_of(&s, w, h));
        let way = [0, 1, 2].map(|i| to[i] - from[i]);
        let long = way.iter().map(|v| v * v).sum::<f64>();
        let mut worst = [0.0f64; 2];
        for i in 1..40 {
            let now = state(doc, 1.0 + i as f64 * 0.05);
            let gone = eye_of(&now, w, h);
            let gone = [0, 1, 2].map(|n| gone[n] - from[n]);
            let share = (0..3).map(|n| gone[n] * way[n]).sum::<f64>() / long;
            let off = (0..3).map(|n| (gone[n] - way[n] * share).powi(2));
            worst[0] = worst[0].max(off.sum::<f64>().sqrt());
            for (now, a, b) in [
                (now.pan_deg, a.pan_deg, b.pan_deg),
                (now.tilt_deg, a.tilt_deg, b.tilt_deg),
            ] {
                worst[1] = worst[1].max((now - a - (b - a) * share).abs());
            }
        }
        worst
    }

    #[test]
    fn a_flight_goes_straight_and_turns_evenly_unless_it_is_asked_for_another_path() {
        // Looking down on a floor from low, then from high up and to the side of it.
        let (doc, _) = room();
        let low = json!({ "type": "fly_to", "eye": [780.0, -300.0, 150.0], "look": [780.0, 900.0, 180.0],
            "duration": 0 });
        let doc = done(&doc, low).document;
        let mut op = json!({ "type": "fly_to", "eye": [3060.0, -8016.0, -30.0],
            "look": [3060.0, 900.0, 0.0], "start": 1, "duration": 2 });
        let flown = done(&doc, op.clone());
        let [line, turn] = bent(&flown.document);
        assert!(line < 1.0 && turn < 0.1, "{line} px, {turn} degrees");
        // The receipt says what is seen on the way.
        let told = &flown.notes[1];
        assert!(told.contains("2 s [1920, -4158, 60] 0/"), "{told}");
        op["path"] = json!("track");
        let [line, turn] = bent(&done(&doc, op).document);
        assert!(line < 1.0 && turn > 60.0, "{line} px, {turn} degrees");

        // From the front of a thing to its side, at one distance all the way around.
        let (doc, _) = room();
        let front = json!({ "type": "fly_to", "eye": [900.0, 500.0, 0.0], "look": [900.0, 500.0, 1500.0],
            "duration": 0 });
        let doc = done(&doc, front).document;
        let arc = json!({ "type": "fly_to", "eye": [2400.0, 500.0, 1500.0], "look": [900.0, 500.0, 1500.0],
            "start": 1, "duration": 2, "path": "arc" });
        let arc = done(&doc, arc).document;
        let (w, h) = (doc.scenes[0].width, doc.scenes[0].height);
        for i in 0..=20 {
            let now = state(&arc, 1.0 + i as f64 * 0.1);
            let eye = eye_of(&now, w, h);
            let far = (eye[0] - 900.0).hypot(eye[2] - 1500.0);
            let seen = camera_project_point(&now, w, h, 900.0, 500.0, 1500.0).expect("in front");
            assert!((far - 1500.0).abs() < 8.0, "{i}: {far}");
            assert!((seen.x - w * 0.5).abs() < 8.0, "{i}: {seen:?}");
        }
    }

    #[test]
    fn a_layer_stays_in_focus_while_the_camera_moves_and_the_next_one_takes_over() {
        let (doc, wall) = room();
        let frame = [doc.scenes[0].width, doc.scenes[0].height];
        let fly = json!({ "type": "fly_to", "eye": [1500.0, 500.0, 300.0], "look": [500.0, 600.0, 900.0],
            "duration": 3 });
        let moving = done(&doc, fly).document;
        let sharp = done(&moving, json!({ "type": "focus_on", "layerId": "wall" }));
        assert!(sharp.notes[0].contains("followed"), "{:?}", sharp.notes);
        let middle = [wall.x + 400.0, wall.y + 200.0, wall.z];
        let far = [500.0, 500.0, 6000.0];
        let blur = |doc: &Document, time, at| camera_blur_at(&state(doc, time), frame, at);
        for time in [0.0, 1.1, 2.3, 3.0] {
            let (own, other) = (
                blur(&sharp.document, time, middle),
                blur(&sharp.document, time, far),
            );
            assert!(own < 0.5 && other > 8.0, "{time}: {own} {other}");
        }
        let op = json!({ "type": "focus_on", "at": far, "start": 1.5, "duration": 0.5 });
        let pulled = done(&sharp.document, op).document;
        assert!(blur(&pulled, 1.4, middle) < 0.5 && blur(&pulled, 1.4, far) > 8.0);
        for time in [2.0, 2.6, 3.0] {
            let (own, other) = (blur(&pulled, time, far), blur(&pulled, time, middle));
            assert!(own < 0.5 && other > 8.0, "{time}: {own} {other}");
        }
    }
}
