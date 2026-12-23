//! `frame_shot {layer | layers}`: automatic framing for hand-placed video layers via
//! `kino_blocks::footage_plan::layout::frame_shot`. The file's size comes from its media
//! record, the faces from the people scan saved beside it, and the logos burned into it from the
//! record's `footage.marks`, so the agent names only the layer. A layer kino already framed is
//! said so in the receipt, not refused.

use std::collections::HashSet;
use std::path::Path;

use kino_blocks::footage_plan::burned::{LayerBox, MARK_ZOOM_MOST, mark_ways};
use kino_blocks::footage_plan::js_num;
use kino_blocks::footage_plan::layout::frame_shot;
use kino_schema::{Document, Layer, LayerType};
use serde_json::{Value, json};

use crate::AgentService;
use crate::reach_ops::Reached;

pub const HELP: &str = "frame_shot {layer | layers}: kino's own framing for video layers placed by hand: a crop on the subject marked (mark_subject), else on the faces kino found in the file, or the whole shot as a card over a blurred copy of itself when no crop keeps them. kino reads the file's size and the faces a full check or the footage measure saved (none yet: the receipt says so). mark_subject first to aim it; a layer in a group is refused.";

/// The most layers one frame_shot names (`resolveTargetLayers` max).
const MOST_LAYERS: usize = 50;

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// The faces kept beside a video file, for every op that aims at one: the people scan's, else the
/// footage measure's, else none. A measure made without the face finder has samples (light,
/// change) but no `faces` in any of them: no faces were measured.
pub(crate) fn saved_samples(file: &Path) -> Value {
    let scanned = scanned_samples(file);
    if scanned.as_array().is_some_and(|list| !list.is_empty()) {
        return scanned;
    }
    let looked_for_faces = |samples: &Value| {
        (samples.as_array()).is_some_and(|list| list.iter().any(|s| s["faces"].is_array()))
    };
    crate::footage_measure::kept_footage(file)
        .map(|mut kept| kept["samples"].take())
        .filter(looked_for_faces)
        .unwrap_or(scanned)
}

/// The samples of the people scan saved beside the file: `.subjects-v1` when saliency ran on it,
/// else `.people-v1` (the original's `usableSubjects ?? peopleCache.saved`), else none.
fn scanned_samples(file: &Path) -> Value {
    let subjects = crate::footage_compose::saved_subjects(file);
    if subjects.is_array() {
        return subjects;
    }
    let mut path = file.as_os_str().to_owned();
    path.push(".people-v1");
    let saved = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    match saved {
        Some(saved)
            if saved.get("version").and_then(Value::as_f64) == Some(1.0)
                && saved.get("samples").is_some_and(Value::is_array) =>
        {
            saved["samples"].clone()
        }
        _ => json!([]),
    }
}

/// `markPlaces(marks)`: "top-left and bottom-right", or "corner" when no mark says where.
fn mark_places(marks: &[Value]) -> String {
    let mut places: Vec<&str> = Vec::new();
    for place in marks
        .iter()
        .filter_map(|mark| mark.get("where").and_then(Value::as_str))
    {
        if !place.is_empty() && !places.contains(&place) {
            places.push(place);
        }
    }
    if places.is_empty() {
        "corner".into()
    } else {
        places.join(" and ")
    }
}

fn number(value: &Value, key: &str) -> f64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(f64::NAN)
}

/// The original's `/"(?:x|y|width|height)":/` over an animation's from, to and keyframes.
fn moves_box(layer: &Layer) -> usize {
    layer
        .animations
        .iter()
        .filter(|animation| {
            let value = serde_json::to_value(animation).unwrap_or(Value::Null);
            let parts = json!([
                value.get("from").cloned().unwrap_or(Value::Null),
                value.get("to").cloned().unwrap_or(Value::Null),
                value.get("keyframes").cloned().unwrap_or(Value::Null),
            ])
            .to_string();
            ["\"x\":", "\"y\":", "\"width\":", "\"height\":"]
                .iter()
                .any(|key| parts.contains(key))
        })
        .count()
}

pub fn apply(svc: &AgentService, doc: &Document, op: &Value) -> Result<Reached, String> {
    let mut ids = strings(op.get("layerId"));
    for id in strings(op.get("layerIds")) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.is_empty() || ids.len() > MOST_LAYERS {
        return Err(
            "frame_shot needs layer, a video layer's name or code (or layers, a list of up to 50)."
                .into(),
        );
    }
    let given_scene = op
        .get("sceneGiven")
        .and_then(|_| op.get("sceneId"))
        .and_then(Value::as_str);
    let mut next = doc.clone();
    let mut notes = Vec::new();
    for layer_id in ids {
        let Some(scene_index) = next
            .scenes
            .iter()
            .position(|scene| scene.layers.iter().any(|layer| layer.id == layer_id))
        else {
            return Err(format!("No layer \"{layer_id}\"."));
        };
        if let Some(given) = given_scene
            && given != next.scenes[scene_index].id
        {
            return Err(format!("{layer_id} is not in scene {given}."));
        }
        let scene = &next.scenes[scene_index];
        let layer_index = scene
            .layers
            .iter()
            .position(|layer| layer.id == layer_id)
            .ok_or("No layer.")?;
        let layer = &scene.layers[layer_index];
        let name = if layer.name.is_empty() {
            layer.id.clone()
        } else {
            layer.name.clone()
        };
        let kind = layer.layer_type.as_str();
        if layer.layer_type != LayerType::Video {
            let article = if kind.starts_with(['a', 'e', 'i', 'o', 'u']) {
                "an"
            } else {
                "a"
            };
            return Err(format!(
                "frame_shot needs a video layer; {name} is {article} {kind} layer."
            ));
        }
        let missing = || {
            format!(
                "frame_shot needs {name}'s file in kino's media library (import it with project {{action:\"import\", file}} and use its src)."
            )
        };
        let id = kino_store::parse_media_source(&layer.src)
            .map(|source| source.id)
            .filter(|id| kino_store::is_valid_media_id(id))
            .ok_or_else(missing)?;
        let record = svc
            .media()
            .read_record(&id)
            .ok()
            .flatten()
            .ok_or_else(missing)?;
        let file = serde_json::to_value(&record.extra).unwrap_or(Value::Null);
        let size = (number(&file, "width"), number(&file, "height"));
        let samples = saved_samples(&svc.media().media_path(&id));
        let marks: Vec<Value> = file
            .pointer("/footage/marks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|mark| {
                mark.get("box")
                    .and_then(Value::as_array)
                    .is_some_and(|list| list.len() == 4)
            })
            .cloned()
            .collect();
        let taken: HashSet<String> = next
            .scenes
            .iter()
            .flat_map(|scene| scene.layers.iter().map(|layer| layer.id.clone()))
            .collect();
        let scene_value = serde_json::to_value(scene).map_err(|e| e.to_string())?;
        let layer_value = &scene_value["layers"][layer_index];
        let shot = match frame_shot(
            &scene_value,
            layer_value,
            Some(size),
            &samples,
            &taken,
            &marks,
            MARK_ZOOM_MOST,
        ) {
            Ok(shot) => shot,
            Err(message) if message.contains("is already framed") => {
                let backdrop = message
                    .split_once("framed: ")
                    .and_then(|(_, rest)| {
                        rest.rfind(" is its blurred backdrop")
                            .map(|end| rest[..end].to_string())
                    })
                    .filter(|found| !found.is_empty())
                    .unwrap_or_else(|| "a blurred copy".into());
                notes.push(format!("frame_shot {name}: already framed ({backdrop} is its blurred backdrop; delete it to frame again)"));
                continue;
            }
            Err(message) => return Err(message),
        };
        let patch = &shot["patch"];
        let same = ["x", "y", "width", "height"]
            .iter()
            .all(|key| (number(layer_value, key) - number(patch, key)).abs() <= 1.0);
        if shot["kind"] == "fill" && same {
            notes.push(format!(
                "frame_shot {name}: already framed (kino's crop is where it is)"
            ));
            continue;
        }
        if kino_ops::is_effectively_locked(&scene.layers, &layer_id) {
            return Err("Unlock this layer before framing it.".into());
        }
        let no_faces = samples.as_array().is_none_or(Vec::is_empty)
            && layer
                .extra
                .get("subjectBoxes")
                .and_then(|set| set.get("boxes"))
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty);
        let mut framed = layer_value.clone();
        if let (Some(map), Some(changes)) = (framed.as_object_mut(), patch.as_object()) {
            // A null stands for the original's undefined: the layer keeps its own value.
            for (key, value) in changes.iter().filter(|(_, value)| !value.is_null()) {
                map.insert(key.clone(), value.clone());
            }
        }
        let framed: Layer = serde_json::from_value(framed).map_err(|e| e.to_string())?;
        let moving = moves_box(&framed);
        let layers = &mut next.scenes[scene_index].layers;
        layers[layer_index] = framed;
        let backdrop_id = shot["backdrop"]["id"].as_str().unwrap_or("").to_string();
        if shot["backdrop"].is_object() {
            let backdrop: Layer =
                serde_json::from_value(shot["backdrop"].clone()).map_err(|e| e.to_string())?;
            layers.insert(layer_index, backdrop);
        }
        let shown = format!(
            "{}×{} at {}, {}",
            js_num(number(patch, "width")),
            js_num(number(patch, "height")),
            js_num(number(patch, "x")),
            js_num(number(patch, "y"))
        );
        let on = match shot["on"].as_str() {
            Some("mark") => Some("the marked subject"),
            Some("mark-salient") => Some("the mark and what kino sees around it"),
            Some("face") => Some("the face"),
            Some("salient") => Some("what kino sees (a saliency box)"),
            _ => None,
        };
        notes.push(if shot["kind"] == "fill" {
            let how = on.map_or("filled the frame".to_string(), |on| {
                format!("cropped to {on}")
            });
            format!("frame_shot {name}: {how} ({shown})")
        } else {
            format!("frame_shot {name}: whole shot as a card ({shown}), blurred backdrop {backdrop_id} added under it")
        });
        if let Some(kept) = shot.get("marks").filter(|marks| marks.is_object()) {
            let places = mark_places(&marks);
            notes.push(if kept["out"] == true {
                format!(
                    "frame_shot {name}: the mark burned into its {places} stays outside the crop ({}x)",
                    js_num(kept["zoom"].as_f64().unwrap_or(f64::NAN))
                )
            } else {
                let cost = if kept["kept"] == "face" {
                    "cut the subject".to_string()
                } else {
                    format!("need over {}x", js_num(MARK_ZOOM_MOST))
                };
                let scene = &next.scenes[scene_index];
                let ways = mark_ways(
                    &name,
                    &marks,
                    (scene.width, scene.height),
                    size,
                    Some(LayerBox {
                        x: number(patch, "x"),
                        y: number(patch, "y"),
                        width: number(patch, "width"),
                        height: number(patch, "height"),
                    }),
                );
                format!("frame_shot {name}: the mark burned into its {places} still shows: cropping it out would {cost}. {ways}")
            });
        }
        if no_faces {
            notes.push(format!("frame_shot {name}: no faces measured for this file yet, so the frame uses only its size (a full check with pixels on finds faces; then frame_shot again after deleting the backdrop, or mark_subject)"));
        }
        if moving > 0 {
            let (plural, them) = if moving == 1 {
                ("", "it")
            } else {
                ("s", "them")
            };
            notes.push(format!("frame_shot {name}: {moving} animation{plural} on it still move or scale the layer from its old box and pull it off the frame above (delete_animation {them}, or update_animation to the new box)"));
        }
    }
    Ok(Reached {
        document: next,
        notes,
    })
}

#[cfg(test)]
mod call_tests;
