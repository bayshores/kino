//! `shoot`: a run of camera shots in one place, cut where the list says. Each shot becomes a camera
//! layer of its own; the same name again replaces the run. Spots come from the sheet that
//! `look {mode:"variants", cameras}` draws (`scout`), or are written out as eye and look.

use kino_geom::camera::{CAMERA_DEFAULT_FOV_DEG, camera_focal_distance};
use kino_geom::room::looking_along;
use kino_ops::{OperationContext, apply_operations};
use kino_schema::{Document, LayerType, create_layer_with_id};
use kino_text::FontRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AgentService;
use crate::camera_op::{easing_of, point};
use crate::reach_ops::Reached;
use crate::stage_op::number;
use crate::track_op::round;

type Vec3 = [f64; 3];

pub const HELP: &str = "shoot {shots:[{at, spot | eye:[x, y, z], look:[x, y, z], lens?:45, roll?, shake?, to?, easing?}, ...], until?, name?:\"shot\"}: many cameras in one place, cut from one to the next. at is seconds, \"cue:drop\" or \"f12\", in order; a shot lasts to the next one, the last to until (the scene's end). spot \"S3\" is one from look {mode:\"variants\", cameras:true}, which finds places to film from; eye, look and lens (degrees across the height, 10 to 120) change parts of it. A shot holds still without to. to is where it ends: another spot, eye, look, lens or roll, or a move around what it looks at: push:0.3 goes 30% closer (minus: back), orbit degrees around it, rise and slide in scene pixels. A push with a wider lens at the end keeps the size and bends the room. Run it again under the same name to replace the whole run.";

const FIELDS: &[&str] = &["op", "type", "scene", "sceneId", "shots", "until", "name"];
const VIEW: &[&str] = &["spot", "eye", "look", "lens", "roll"];
const ROUND: &[&str] = &["push", "orbit", "rise", "slide"];
const SHOTS_MOST: usize = 200;
/// A frame at 60 a second: nobody sees a shorter shot.
const SHORTEST: f64 = 1.0 / 61.0;
const KEYS_A_SECOND: f64 = 12.0;
const KEYS_MOST: f64 = 96.0;

/// Where a camera stands, what it looks at and through which lens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct View {
    pub eye: Vec3,
    pub look: Vec3,
    /// Degrees across the frame's height.
    pub lens: f64,
    #[serde(default)]
    pub roll: f64,
}

fn plus(a: Vec3, b: Vec3, times: f64) -> Vec3 {
    [0, 1, 2].map(|i| a[i] + b[i] * times)
}

fn minus(a: Vec3, b: Vec3) -> Vec3 {
    plus(a, b, -1.0)
}

impl View {
    /// The camera layer's own values, with the pan nearest to `pan_now`.
    pub(crate) fn pose(&self, [w, h]: [f64; 2], pan_now: f64) -> Value {
        let [pan, tilt] = looking_along(minus(self.look, self.eye), pan_now);
        json!({
            "x": round(self.eye[0] - w * 0.5, 3),
            "y": round(self.eye[1] - h * 0.5, 3),
            "z": round(self.eye[2] + camera_focal_distance(h, self.lens), 3),
            "panDeg": round(pan, 4), "tiltDeg": round(tilt, 4),
            "rollDeg": round(self.roll, 4), "fovDeg": round(self.lens, 4),
        })
    }
}

/// How a shot moves until its cut.
enum Move {
    /// To another view, each part at one pace.
    To(View),
    /// Around what it looks at.
    Around {
        push: f64,
        orbit: f64,
        rise: f64,
        slide: f64,
        end: View,
    },
}

impl Move {
    fn at(&self, from: &View, share: f64) -> View {
        let mix = |a: f64, b: f64| a + (b - a) * share;
        let mix3 = |a: Vec3, b: Vec3| [0, 1, 2].map(|i| mix(a[i], b[i]));
        let to = match self {
            Self::To(to) => to,
            Self::Around { end, .. } => end,
        };
        let mut view = View {
            eye: mix3(from.eye, to.eye),
            look: mix3(from.look, to.look),
            lens: mix(from.lens, to.lens),
            roll: mix(from.roll, to.roll),
        };
        if let Self::Around {
            push,
            orbit,
            rise,
            slide,
            ..
        } = *self
        {
            let off = minus(from.eye, from.look).map(|v| v * (1.0 - push * share));
            let (sin, cos) = (orbit * share).to_radians().sin_cos();
            let off = [
                off[0] * cos + off[2] * sin,
                off[1],
                off[2] * cos - off[0] * sin,
            ];
            // Its right hand: level, and across the way it looks.
            let level = off[0].hypot(off[2]).max(1e-9);
            let right = [-off[2] / level, 0.0, off[0] / level];
            view.look = plus(view.look, right, slide * share);
            view.eye = plus(view.look, off, 1.0);
            view.eye[1] -= rise * share;
        }
        view
    }
}

fn known(given: &Value, what: &str, fields: &[&[&str]]) -> Result<(), String> {
    let all = fields.concat();
    let object = given
        .as_object()
        .ok_or_else(|| format!("{what} is an object: {{{}}}.", all.join(", ")))?;
    match object.keys().find(|k| !all.contains(&k.as_str())) {
        Some(key) => Err(format!(
            "{what} has no field \"{key}\". It takes {}.",
            all.join(", ")
        )),
        None => Ok(()),
    }
}

/// The view `given` describes, with what it leaves out from `base`.
fn view(
    given: &Value,
    base: Option<View>,
    what: &str,
    spots: &dyn Fn(&str) -> Result<View, String>,
) -> Result<View, String> {
    let has = |key: &str| given.get(key).filter(|v| !v.is_null());
    let base = match has("spot") {
        Some(spot) => {
            let code = spot
                .as_str()
                .ok_or("spot is a code from the camera sheet, like \"S3\".")?;
            Some(spots(code)?)
        }
        None => base,
    };
    let one = |key: &str, kept: Option<Vec3>| match (has(key), kept) {
        (Some(v), _) => point(v, key),
        (None, Some(kept)) => Ok(kept),
        (None, None) => Err(format!(
            "{what} needs spot (a code from look {{mode:\"variants\", cameras:true}}), or eye and look as [x, y, z]."
        )),
    };
    let lens = number(given, "lens")?;
    if lens.is_some_and(|l| !(10.0..=120.0).contains(&l)) {
        return Err(format!(
            "{what}: lens is 10 to 120 degrees across the frame's height."
        ));
    }
    let made = View {
        eye: one("eye", base.map(|b| b.eye))?,
        look: one("look", base.map(|b| b.look))?,
        lens: lens.unwrap_or(base.map_or(CAMERA_DEFAULT_FOV_DEG, |b| b.lens)),
        roll: number(given, "roll")?.unwrap_or(base.map_or(0.0, |b| b.roll)),
    };
    if minus(made.look, made.eye).iter().all(|v| v.abs() < 1e-3) {
        return Err(format!(
            "{what} looks at the place it stands in: move look away from eye."
        ));
    }
    Ok(made)
}

fn move_of(
    given: &Value,
    from: View,
    what: &str,
    spots: &dyn Fn(&str) -> Result<View, String>,
) -> Result<Move, String> {
    let what = format!("{what} to");
    known(given, &what, &[VIEW, ROUND])?;
    let around = |key: &str| number(given, key).map(|n| n.unwrap_or(0.0));
    let [push, orbit, rise, slide] = [
        around("push")?,
        around("orbit")?,
        around("rise")?,
        around("slide")?,
    ];
    let end = view(given, Some(from), &what, spots)?;
    if ROUND
        .iter()
        .all(|key| given.get(key).is_none_or(Value::is_null))
    {
        return Ok(Move::To(end));
    }
    if end.eye != from.eye || end.look != from.look {
        return Err(format!(
            "{what} is another place (spot, eye, look) or a move around what it looks at (push, orbit, rise, slide), not both."
        ));
    }
    if push >= 1.0 {
        return Err(format!(
            "{what}: push is a share of the way to what it looks at, under 1."
        ));
    }
    Ok(Move::Around {
        push,
        orbit,
        rise,
        slide,
        end,
    })
}

pub(crate) async fn apply(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    known(op, "shoot", &[FIELDS])?;
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let scene = doc.scenes.iter().find(|s| s.id == scene_id);
    let scene = scene.ok_or("No such scene.")?;
    let shots = op.get("shots").and_then(Value::as_array);
    let shots = shots.filter(|s| !s.is_empty()).ok_or(
        "shoot needs shots:[{at:0, spot:\"S1\"}, ...]. look {mode:\"variants\", cameras:true} finds spots.",
    )?;
    let mut written: Vec<Value> = shots
        .iter()
        .enumerate()
        .map(|(i, shot)| match shot.get("at") {
            Some(at) if !at.is_null() => Ok(at.clone()),
            _ if i == 0 => Ok(json!(0)),
            _ => Err(format!("Shot {} needs at: when it is cut to.", i + 1)),
        })
        .collect::<Result<_, String>>()?;
    written.push(match op.get("until") {
        Some(until) if !until.is_null() => until.clone(),
        _ => json!(scene.duration),
    });
    let times = crate::reach_ops::copy_times(svc, doc, scene, &written, fonts).await?;
    let spots = crate::scout::spots(&svc.config().data_dir, &doc.id);
    planned(doc, op, shots, &times, &spots, fonts)
}

/// The document with a camera a shot. `times` has when each starts and, last, when the run ends.
fn planned(
    doc: &Document,
    op: &Value,
    shots: &[Value],
    times: &[f64],
    spots: &dyn Fn(&str) -> Result<View, String>,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    if shots.len() > SHOTS_MOST {
        return Err(format!("shoot takes up to {SHOTS_MOST} shots at once."));
    }
    let scene_id = op["sceneId"].as_str().unwrap_or("");
    let mut document = doc.clone();
    let scene = document.scenes.iter_mut().find(|s| s.id == scene_id);
    let scene = scene.ok_or("No such scene.")?;
    let size = [scene.width, scene.height];
    let straight = scene.time_bend.is_none();
    let end = times.last().copied().unwrap_or(0.0).min(scene.duration);
    let name = op.get("name").and_then(Value::as_str).unwrap_or("shot");
    let mine = |layer: &kino_schema::Layer| {
        let number = layer
            .name
            .strip_prefix(name)
            .and_then(|n| n.strip_prefix(' '));
        layer.layer_type == LayerType::Camera && number.is_some_and(|n| n.parse::<usize>().is_ok())
    };
    // The old run goes, and its cameras' ids stay with the new one's.
    let mut ids: Vec<String> = (scene
        .layers
        .iter()
        .filter(|l| mine(l))
        .map(|l| l.id.clone()))
    .collect();
    let replaced = ids.len();
    scene.layers.retain(|l| !mine(l));
    ids.reverse();

    let mut ops = Vec::new();
    let mut cameras = Vec::new();
    let mut lengths = Vec::new();
    let mut moving = 0;
    for (i, shot) in shots.iter().enumerate() {
        let what = format!("Shot {}", i + 1);
        known(shot, &what, &[&["at", "to", "easing", "shake"], VIEW])?;
        let (from, to) = (times[i], times[i + 1].min(end));
        if to - from < SHORTEST {
            return Err(format!(
                "{what} starts at {from} s and what follows it at {to} s: shots go in order, each before the next and before the run ends."
            ));
        }
        let start = view(shot, None, &what, spots)?;
        let pose = start.pose(size, 0.0);
        let id = ids
            .pop()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut layer = create_layer_with_id(LayerType::Camera, id.clone());
        layer.name = format!("{name} {}", i + 1);
        let number_of = |key: &str| pose[key].as_f64().unwrap_or(0.0);
        (layer.x, layer.y, layer.z) = (number_of("x"), number_of("y"), number_of("z"));
        let mut lens = layer.camera.unwrap_or_default();
        lens.fov_deg = start.lens;
        lens.pan_deg = number_of("panDeg");
        lens.tilt_deg = number_of("tiltDeg");
        lens.roll_deg = start.roll;
        lens.handheld_shake = number(shot, "shake")?.unwrap_or(0.0).clamp(0.0, 1.0);
        layer.camera = Some(lens);
        cameras.push(layer);
        let mut add = |animation: Value| {
            ops.push(json!({ "type": "add_animation", "sceneId": scene_id, "layerId": id, "animation": animation }));
        };
        if from > 0.0 {
            add(json!({ "kind": "show", "start": from }));
        }
        if to < scene.duration - 1e-6 {
            add(json!({ "kind": "hide", "start": to }));
        }
        if let Some(given) = shot.get("to").filter(|v| !v.is_null()) {
            moving += 1;
            let way = move_of(given, start, &what, spots)?;
            let easing = easing_of(shot)?;
            let many = ((to - from) * KEYS_A_SECOND).ceil().clamp(2.0, KEYS_MOST) as usize;
            let mut pan = number_of("panDeg");
            let mut keys = Vec::with_capacity(many + 1);
            for k in 0..=many {
                let t = k as f64 / many as f64;
                let gone = kino_anim::easing_at_or_linear(Some(&easing), t, None);
                let now = way.at(&start, gone).pose(size, pan);
                pan = now["panDeg"].as_f64().unwrap_or(pan);
                keys.push(json!({ "t": round(t, 5), "value": now, "ease": "linear" }));
            }
            add(json!({
                "kind": "custom", "name": "Move", "start": from, "duration": round(to - from, 4),
                "from": keys[0]["value"], "to": keys[many]["value"], "keys": keys,
            }));
        }
        lengths.push(to - from);
    }
    let others: Vec<String> = (scene.layers.iter())
        .filter(|l| l.layer_type == LayerType::Camera && l.visible)
        .map(|l| l.name.clone())
        .collect();
    // The first camera that is on is the one that films.
    scene.layers.splice(0..0, cameras);
    let ctx = OperationContext {
        fonts,
        ..Default::default()
    };
    let document = apply_operations(&document, &ops, &ctx)
        .map_err(|e| e.to_string())?
        .document;
    let longest = lengths.iter().copied().fold(0.0, f64::max);
    let shortest = lengths.iter().copied().fold(f64::MAX, f64::min);
    let mut note = format!(
        "{} from {} to {} s ({name} 1 to {name} {}), {} to {} s long, {moving} moving",
        crate::viewer::plural(shots.len(), "shot"),
        round(times[0], 3),
        round(end, 3),
        shots.len(),
        round(shortest, 2),
        round(longest, 2),
    );
    if replaced > 0 {
        note.push_str(&format!("; they replace {replaced}"));
    }
    if !others.is_empty() {
        note.push_str(&format!(
            "; outside them the scene still has {}",
            others.join(", ")
        ));
    }
    if moving > 0 && straight {
        note.push_str(
            "; bend_time can hold or replay the motion under a moving shot (library bent-time)",
        );
    }
    Ok(Reached {
        document,
        notes: vec![note],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_geom::room::eye_of;

    fn no_spots(_: &str) -> Result<View, String> {
        Ok(View {
            eye: [100.0, 200.0, -300.0],
            look: [100.0, 200.0, 700.0],
            lens: 30.0,
            roll: 0.0,
        })
    }

    fn shot_at(doc: &Document, time: f64) -> (Vec3, f64, f64) {
        let scene = &doc.scenes[0];
        let state = kino_anim::scene_camera(scene, time, None)
            .expect("no error")
            .expect("on");
        (
            eye_of(&state, scene.width, scene.height),
            state.pan_deg,
            state.fov_deg,
        )
    }

    fn run(doc: &Document, shots: Value, times: &[f64]) -> Result<Reached, String> {
        let op = json!({ "type": "shoot", "sceneId": doc.scenes[0].id, "shots": shots });
        planned(
            doc,
            &op,
            shots.as_array().expect("a list"),
            times,
            &no_spots,
            None,
        )
    }

    #[test]
    fn shots_cut_from_camera_to_camera_and_a_second_run_replaces_the_first() {
        let doc = kino_schema::create_document();
        let shots = json!([
            { "at": 0, "spot": "S1" },
            { "at": 1, "eye": [0, 0, 0], "look": [1000, 0, 0], "lens": 60, "to": { "orbit": 90 }, "easing": "linear" },
        ]);
        let made = run(&doc, shots, &[0.0, 1.0, 2.0]).expect("it works");
        assert!(
            made.notes[0].contains("2 shots from 0 to 2 s"),
            "{}",
            made.notes[0]
        );
        let near = |a: Vec3, b: Vec3| minus(a, b).iter().all(|v| v.abs() < 1.0);
        let (eye, _, lens) = shot_at(&made.document, 0.5);
        assert!(
            near(eye, [100.0, 200.0, -300.0]) && (lens - 30.0).abs() < 0.01,
            "{eye:?} {lens}"
        );
        let (eye, pan, _) = shot_at(&made.document, 1.0);
        assert!(
            near(eye, [0.0, 0.0, 0.0]) && (pan - 90.0).abs() < 0.1,
            "{eye:?} {pan}"
        );
        // Half of a quarter circle: as far from what it looks at, and still looking at it.
        let (eye, pan, _) = shot_at(&made.document, 1.5);
        let off = minus([1000.0, 0.0, 0.0], eye);
        assert!((off[0].hypot(off[2]) - 1000.0).abs() < 2.0, "{eye:?}");
        assert!(
            (off[0].atan2(off[2]).to_degrees() - pan).abs() < 0.2,
            "{eye:?} {pan}"
        );

        let again = run(
            &made.document,
            json!([{ "at": 0, "spot": "S1" }]),
            &[0.0, 2.0],
        );
        let again = again.expect("it works");
        assert_eq!(
            again.document.scenes[0].layers.len(),
            doc.scenes[0].layers.len() + 1
        );
        assert_eq!(
            again.document.scenes[0].layers[0].id,
            made.document.scenes[0].layers[0].id
        );
    }

    #[test]
    fn a_shot_says_what_it_lacks() {
        let doc = kino_schema::create_document();
        let why = |shots: Value, times: &[f64]| match run(&doc, shots, times) {
            Err(why) => why,
            Ok(_) => panic!("it should refuse"),
        };
        assert!(why(json!([{ "at": 0 }]), &[0.0, 1.0]).contains("cameras:true"));
        assert!(
            why(json!([{ "spot": "S1", "zoom": 2 }]), &[0.0, 1.0]).contains("no field \"zoom\"")
        );
        let late = json!([{ "spot": "S1" }, { "spot": "S2" }]);
        assert!(why(late, &[1.0, 1.0, 2.0]).contains("shots go in order"));
    }
}
