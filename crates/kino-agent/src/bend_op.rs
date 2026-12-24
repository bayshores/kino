//! `bend_time`: the motion of a scene freezes, slows, runs back, plays again or catches up, while
//! its cameras and its sound go on (`Scene::time_bend`).

use kino_anim::{Bent, bent_layers};
use kino_schema::{Document, LayerType, SceneBend};
use kino_text::FontRegistry;
use serde_json::Value;

use crate::AgentService;
use crate::numbers::round;
use crate::reach_ops::Reached;
use crate::stage_op::number;
use crate::track_op::label;

pub const HELP: &str = "bend_time {moves:[{at, speed, over?} | {at, to, speed?:1} | {at, catch_up:true, over}, ...], only?:[layers], keep?:[layers], scene?, remove?}: the motion of a whole scene freezes, slows, runs back or plays again while its cameras and sound go on, as with a ring of cameras around one instant. Everything drawn follows: animations, programs with their physics and trails, clips, nested scenes, and layers added later. at is a second of the scene, \"cue:drop\" or \"f12\", in order. speed 0 freezes, 0.1 is slow motion, 1 as written, -1 backward (-16 to 16); over is how many seconds it takes to get there (0: at once). to jumps to that second of the motion as written, so the same hit can show again, from another camera of shoot. catch_up runs faster for over seconds until the motion is back in step with the sound. only bends just these layers and what is inside them; keep leaves some as written (a caption, a logo). Run it again to replace the bend; remove:true takes it off.";

const FIELDS: &[&str] = &[
    "op", "type", "scene", "sceneId", "moves", "only", "keep", "remove",
];
const MOVE: &[&str] = &["at", "speed", "over", "to", "catch_up"];
const MOVES_MOST: usize = 60;
const FASTEST: f64 = 16.0;
/// Times this close are one.
const SAME: f64 = 1e-6;

fn known(given: &Value, what: &str, fields: &[&str]) -> Result<(), String> {
    let mut keys = given.as_object().into_iter().flatten().map(|(key, _)| key);
    match keys.find(|key| !fields.contains(&key.as_str())) {
        Some(key) => Err(format!(
            "{what} has no field \"{key}\". Its own: {}.",
            fields.join(", ")
        )),
        None => Ok(()),
    }
}

fn ids(op: &Value, key: &str) -> Option<Vec<String>> {
    let list = op.get(key)?.as_array()?;
    let ids = list.iter().filter_map(|id| id.as_str().map(str::to_string));
    Some(ids.collect())
}

/// The knots of `moves`, which come at `times`, and what each does, in words.
fn knots(moves: &[Value], times: &[f64]) -> Result<(Vec<[f64; 3]>, Vec<String>), String> {
    let mut knots: Vec<[f64; 3]> = Vec::new();
    let mut words = Vec::new();
    for (i, (one, &at)) in moves.iter().zip(times).enumerate() {
        let what = format!("Move {}", i + 1);
        known(one, &what, MOVE)?;
        if let Some(before) = knots.last()
            && at < before[0] - SAME
        {
            return Err(format!(
                "{what} is at {at} s, but the one before it lasts to {} s: moves go in order, each after the last one's over.",
                round(before[0], 3)
            ));
        }
        let now = Bent::straight(at).by(&knots);
        let over = number(one, "over")?.unwrap_or(0.0);
        if !(0.0..=3600.0).contains(&over) {
            return Err(format!("{what}: over is seconds, 0 or more."));
        }
        let speed = number(one, "speed")?;
        if speed.is_some_and(|speed| speed.abs() > FASTEST) {
            return Err(format!(
                "{what}: speed is from -{FASTEST} to {FASTEST}; 0 freezes."
            ));
        }
        let from = [at, now.time, now.speed];
        let end = round(at + over, 3);
        let to = number(one, "to")?;
        let catches = one.get("catch_up").and_then(Value::as_bool) == Some(true);
        match (to, speed) {
            (None, None) if catches => {
                if over <= 0.0 {
                    return Err(format!(
                        "{what}: catch_up needs over, the seconds it may take. To be in step at once: {{\"at\":{at}, \"to\":{at}}}."
                    ));
                }
                knots.extend([from, [end, end, 1.0]]);
                words.push(format!("{at} to {end} s: catches up"));
            }
            (Some(to), _) if !catches && over == 0.0 => {
                if !(0.0..=3600.0).contains(&to) {
                    return Err(format!("{what}: to is a second of the motion, 0 or more."));
                }
                let speed = speed.unwrap_or(1.0);
                knots.extend([from, [at, to, speed]]);
                words.push(format!("{at} s: from {to} s on{}", said(speed)));
            }
            (None, Some(speed)) if !catches => {
                // From one speed to the other the way is the one between them.
                let gone = (now.speed + speed) * 0.5 * over;
                knots.push(from);
                knots.push([at + over, (now.time + gone).max(0.0), speed]);
                let when = if over > 0.0 {
                    format!("{at} to {end} s")
                } else {
                    format!("{at} s")
                };
                words.push(match speed {
                    0.0 => format!("{when}: freezes at {} s", round(now.time + gone, 2)),
                    _ => format!("{when}: speed {speed}"),
                });
            }
            _ => {
                return Err(format!(
                    "{what} is one of {{at, speed, over?}}, {{at, to, speed?}} or {{at, catch_up:true, over}}."
                ));
            }
        }
    }
    knots.dedup();
    Ok((knots, words))
}

fn said(speed: f64) -> String {
    if speed == 1.0 {
        String::new()
    } else {
        format!(" at speed {speed}")
    }
}

pub(crate) async fn apply(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    known(op, "bend_time", FIELDS)?;
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let scene = doc.scenes.iter().find(|s| s.id == scene_id);
    let scene = scene.ok_or("No such scene.")?;
    let moves = op.get("moves").and_then(Value::as_array);
    let moves = moves.map(Vec::as_slice).unwrap_or_default();
    if op.get("remove").and_then(Value::as_bool) == Some(true) {
        return bent(doc, op, &[], &[]);
    }
    if moves.is_empty() || moves.len() > MOVES_MOST {
        return Err(format!(
            "bend_time needs moves:[{{at:2, speed:0}}, {{at:3.5, speed:1}}], up to {MOVES_MOST}, or remove:true."
        ));
    }
    let written: Vec<Value> = (moves.iter().enumerate())
        .map(|(i, one)| match one.get("at") {
            Some(at) if !at.is_null() => Ok(at.clone()),
            _ => Err(format!("Move {} needs at: when it starts.", i + 1)),
        })
        .collect::<Result<_, _>>()?;
    let times = crate::reach_ops::copy_times(svc, doc, scene, &written, fonts).await?;
    bent(doc, op, moves, &times)
}

/// The document with the scene bent; no moves take the bend off.
fn bent(doc: &Document, op: &Value, moves: &[Value], times: &[f64]) -> Result<Reached, String> {
    let scene_id = op["sceneId"].as_str().unwrap_or("");
    let mut document = doc.clone();
    let scene = document.scenes.iter_mut().find(|s| s.id == scene_id);
    let scene = scene.ok_or("No such scene.")?;
    let was = scene.time_bend.take();
    if moves.is_empty() {
        let note = match was {
            Some(_) => "time runs as written again",
            None => "time was not bent in this scene",
        };
        return Ok(Reached {
            document,
            notes: vec![note.into()],
        });
    }
    if let Some(late) = times
        .iter()
        .find(|&&at| !(0.0..scene.duration).contains(&at))
    {
        return Err(format!(
            "A move is at {late} s, but the scene runs from 0 to {} s.",
            scene.duration
        ));
    }
    let (knots, words) = knots(moves, times)?;
    scene.time_bend = Some(SceneBend {
        knots,
        only: ids(op, "only"),
        keep: ids(op, "keep").unwrap_or_default(),
        fitted: None,
    });
    let notes = told(scene, &words);
    Ok(Reached { document, notes })
}

/// What an agent has to know about the bend of `scene`.
fn told(scene: &kino_schema::Scene, words: &[String]) -> Vec<String> {
    let Some(bend) = &scene.time_bend else {
        return Vec::new();
    };
    let moved = bent_layers(scene);
    let (goes, stays): (Vec<_>, Vec<_>) =
        (scene.layers.iter()).partition(|l| moved.contains(l.id.as_str()));
    let mut notes = vec![format!("time bends for {}", words.join("; "))];
    let kept: Vec<&str> = (stays.iter())
        .filter(|l| !matches!(l.layer_type, LayerType::Camera | LayerType::Audio))
        .map(|l| label(l))
        .collect();
    if goes.is_empty() {
        notes.push("it moves no layer yet".into());
    } else if !kept.is_empty() {
        let first = kept.iter().take(6).copied().collect::<Vec<_>>().join(", ");
        let more = kept.len().saturating_sub(6);
        let more = (more > 0).then(|| format!(" and {more} more"));
        notes.push(format!("as written: {first}{}", more.unwrap_or_default()));
    }
    let end = Bent::straight(scene.duration).by(&bend.knots).time;
    let late = scene.duration - end;
    if late > 0.05 {
        notes.push(format!(
            "the scene ends at {} s of its motion, so its last {} s never show: make the scene longer, or end with {{\"at\":<s>, \"catch_up\":true, \"over\":1}}",
            round(end, 2),
            round(late, 2)
        ));
    }
    let loud = goes
        .iter()
        .filter(|l| l.layer_type == LayerType::Video && l.volume > 0.0);
    let loud: Vec<&str> = loud.take(4).map(|l| label(l)).collect();
    if !loud.is_empty() {
        notes.push(format!(
            "any sound of {} plays on as written: volume 0 if it should not",
            loud.join(", ")
        ));
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(op: &Value, times: &[f64]) -> Result<Reached, String> {
        let mut doc = kino_schema::create_document();
        let scene = &mut doc.scenes[0];
        scene.duration = 6.0;
        let ball = kino_schema::create_layer_with_id(LayerType::Rectangle, "ball");
        let mut title = kino_schema::create_layer_with_id(LayerType::Text, "title");
        title.name = "Title".into();
        scene.layers = vec![ball, title];
        let mut op = op.clone();
        op["sceneId"] = json!(scene.id);
        let moves = op["moves"].as_array().cloned().unwrap_or_default();
        bent(&doc, &op, &moves, times)
    }

    #[test]
    fn moves_become_a_way_through_the_motion() {
        let op = json!({ "keep": ["title"], "moves": [
            { "at": 1, "speed": 0, "over": 0.5 },
            { "at": 2, "to": 0.5, "speed": 0.5 },
            { "at": 4, "catch_up": true, "over": 1 },
        ] });
        let made = run(&op, &[1.0, 2.0, 4.0]).expect("it works");
        let bend = made.document.scenes[0].time_bend.clone().expect("a bend");
        let at = |t: f64| Bent::straight(t).by(&bend.knots);
        assert!((at(1.75).time - 1.25).abs() < 1e-9 && at(1.75).speed == 0.0);
        assert!((at(3.0).time - 1.0).abs() < 1e-9);
        assert!((at(5.5).time - 5.5).abs() < 1e-9 && at(5.5).speed == 1.0);
        let said = made.notes.join("; ");
        assert!(said.contains("as written: Title"), "{said}");
        assert!(!said.contains("never show"), "{said}");
    }

    #[test]
    fn a_bend_says_what_is_wrong_and_what_it_leaves_out() {
        let why = |moves: Value, times: &[f64]| match run(&json!({ "moves": moves }), times) {
            Err(why) => why,
            Ok(made) => made.notes.join("; "),
        };
        let two = json!([{ "at": 1, "speed": 0, "over": 2 }, { "at": 2, "speed": 1 }]);
        assert!(why(two, &[1.0, 2.0]).contains("moves go in order"));
        assert!(why(json!([{ "at": 1, "catch_up": true }]), &[1.0]).contains("needs over"));
        assert!(why(json!([{ "at": 1 }]), &[1.0]).contains("is one of"));
        assert!(why(json!([{ "at": 7, "speed": 0 }]), &[7.0]).contains("runs from 0 to 6"));
        let frozen = why(json!([{ "at": 2, "speed": 0 }]), &[2.0]);
        assert!(frozen.contains("its last 4 s never show"), "{frozen}");
    }
}
