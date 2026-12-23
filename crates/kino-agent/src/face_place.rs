//! `place {layers, on, of, at?, offset?}`: puts layers, as one group, on a part of the face a video
//! layer shows. The face is a box marked with `mark_subject`, else the biggest face in the measures
//! kept beside the file; nothing is decoded here. The other forms of `place` (a slot, next to a
//! layer) do not come through this file.

use kino_anim::playback::media_frame_state;
use kino_blocks::footage_plan::face_parts::{FACE_PARTS, FACE_REACH, face_part_point, pick_face};
use kino_blocks::frame_scale;
use kino_geom::{RectEdges, union_box};
use kino_ops::{layer_world_box, move_layer_by_world_delta};
use kino_schema::{Document, Layer, LayerType, Scene};
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::reach_ops::Reached;
use crate::refs::{RefResolver, assign_codes};
use crate::times::{TimeLookup, entrance_window, resolve_at};
use crate::track_op::{label, number_list, subject_on_scene};

/// True for a `place` that names a face part (`on`) or the video it is on (`of`).
pub(crate) fn is_on_face(op: &Map<String, Value>) -> bool {
    let given = |key: &str| op.get(key).is_some_and(|value| !value.is_null());
    op.get("type").is_some_and(|kind| kind == "place") && (given("on") || given("of"))
}

fn round(value: f64) -> f64 {
    crate::track_op::round(value, 2)
}

/// The video layer `of` names, in the scene of the placed layers.
fn video_of<'a>(scene: &'a Scene, op: &Value) -> Result<&'a Layer, String> {
    let of = op["of"].as_str().unwrap_or("");
    let Some(video) = scene.layers.iter().find(|layer| layer.id == of) else {
        let videos: Vec<&str> = (scene.layers.iter())
            .filter(|layer| layer.layer_type == LayerType::Video)
            .map(label)
            .collect();
        let has = if videos.is_empty() {
            "it has none".to_string()
        } else {
            format!("it has {}", videos.join(", "))
        };
        return Err(format!(
            "place {{on}} needs of: a video layer in the scene of the placed layers ({has})."
        ));
    };
    if video.layer_type != LayerType::Video {
        return Err(format!(
            "place {{on}} needs a video layer in of; {} is not one ({}).",
            label(video),
            video.layer_type.as_str()
        ));
    }
    Ok(video)
}

/// The size of the video's file, from its media record, and the faces kept beside it.
fn known_of(svc: &AgentService, video: &Layer) -> (Option<(f64, f64)>, Value) {
    let id = kino_store::parse_media_source(&video.src)
        .map(|source| source.id)
        .filter(|id| kino_store::is_valid_media_id(id));
    let Some(id) = id else {
        return (None, json!([]));
    };
    let record = svc.media().read_record(&id).ok().flatten();
    let number = |key: &str| record.as_ref()?.extra.get(key)?.as_f64();
    let size = number("width")
        .zip(number("height"))
        .filter(|(width, height)| *width > 0.0 && *height > 0.0);
    let file = svc.media().media_path(&id);
    let mut samples = crate::frame_shot_op::saved_samples(&file);
    if samples.as_array().is_none_or(Vec::is_empty)
        && let Some(mut kept) = crate::footage_measure::kept_footage(&file)
    {
        samples = kept["samples"].take();
    }
    (size, samples)
}

pub(crate) async fn apply(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let on = op["on"].as_str().unwrap_or("").trim().to_lowercase();
    if !FACE_PARTS.contains(&on.as_str()) {
        return Err(
            "on is mouth, eyes, between-eyes, face or above-head, with of: the video layer that shows the face."
                .into(),
        );
    }
    let offset = match &op["offset"] {
        Value::Null => None,
        _ => match number_list(op, "offset", 2).as_deref() {
            Some([dx, dy]) => Some([*dx, *dy]),
            _ => {
                return Err(
                    "offset is [x, y] in % of the face box, such as [0, -10] for a little higher."
                        .into(),
                );
            }
        },
    };
    let ids: Vec<&str> = match op["layerIds"].as_array() {
        Some(ids) => ids.iter().filter_map(Value::as_str).collect(),
        None => op["layerId"].as_str().into_iter().collect(),
    };
    let first = ids
        .first()
        .ok_or("place needs layers: layer names or codes.")?;
    let mut next = doc.clone();
    let index = (next.scenes.iter())
        .position(|scene| scene.layers.iter().any(|layer| layer.id == *first))
        .ok_or_else(|| format!("No layer \"{first}\"."))?;
    let scene = &doc.scenes[index];
    let video = video_of(scene, op)?;
    let name = label(video);
    let mut placed: Vec<&Layer> = Vec::new();
    for id in &ids {
        let layer = (scene.layers.iter())
            .find(|layer| layer.id == *id)
            .ok_or_else(|| "place: every layer must be in one scene.".to_string())?;
        if layer.id == video.id {
            return Err(format!("{name} cannot be placed on its own face."));
        }
        if kino_ops::is_effectively_locked(&scene.layers, &layer.id) {
            return Err(format!("Unlock {} before placing it.", label(layer)));
        }
        if !placed.iter().any(|seen| seen.id == layer.id) {
            placed.push(layer);
        }
    }

    placed.retain(|layer| !in_group_of(layer, &scene.layers, &ids));

    // When: `at`, else the first entrance of the placed layers, else the scene's start.
    let bundled;
    let fonts = match fonts {
        Some(fonts) => fonts,
        None => {
            bundled = FontRegistry::with_bundled();
            &bundled
        }
    };
    let time = match &op["at"] {
        Value::Null => (placed.iter())
            .filter_map(|layer| entrance_window(layer, fonts))
            .map(|window| window.0)
            .reduce(f64::min)
            .unwrap_or(0.0),
        at => {
            let state = svc.agent_state().read(&doc.id).await;
            let codes = assign_codes(
                &state.map_err(|e| e.to_string())?.codes,
                doc,
                &Default::default(),
            );
            let resolver = RefResolver::new(doc, &codes);
            let look = TimeLookup {
                doc,
                scene,
                fonts,
                resolver: &resolver,
                skip: Default::default(),
            };
            resolve_at(at, &look)?
        }
    };
    if !(0.0..=scene.duration).contains(&time) {
        return Err(format!(
            "at is {} s, outside the scene (0 to {} s).",
            round(time),
            round(scene.duration)
        ));
    }

    let source_time = media_frame_state(video, time).source_time;
    let marks = (video.extra.get("subjectBoxes"))
        .filter(|set| set["src"] == video.src.as_str())
        .map_or(Value::Null, |set| set["boxes"].clone());
    let (size, samples) = known_of(svc, video);
    let t = round(time);
    let Some(found) = pick_face(&marks, &samples, source_time, &on, size, FACE_REACH) else {
        let looked = if samples.as_array().is_none_or(Vec::is_empty) {
            "no faces are measured for this file yet"
        } else {
            "kino found no face in the saved samples"
        };
        let exact = if matches!(on.as_str(), "face" | "above-head") {
            String::new()
        } else {
            format!(" (or part:\"{on}\" around the part itself, which is exact)")
        };
        return Err(format!(
            "No face on {name} near file {} s: no mark there, and {looked}. Look at the frame (look {{mode:\"source\", layer:\"{name}\", t:{t}}}), mark the head with mark_subject {{layer:\"{name}\", t:{t}, box:[x, y, w, h], part:\"face\"}}{exact}, then place again.",
            round(source_time)
        ));
    };
    let four = |value: &Value| -> Option<[f64; 4]> {
        let numbers: Vec<f64> = value.as_array()?.iter().filter_map(Value::as_f64).collect();
        numbers.try_into().ok()
    };
    let on_scene = |[x, y, w, h]: [f64; 4]| {
        subject_on_scene(scene, video, time, [x, y, w, h], size.unwrap_or((0.0, 0.0)))
    };
    let spot = face_part_point(&found, &on, offset, None)
        .and_then(|spot| Some((spot["point"][0].as_f64()?, spot["point"][1].as_f64()?, spot)));
    let (Some((px, py, spot)), Some(face)) = (spot, four(&found["box"])) else {
        return Err(format!("The face box kept for {name} is not four numbers."));
    };
    let (Some([x, y, ..]), Some([left, _, right, _])) =
        (on_scene([px, py, 0.0, 0.0]), on_scene(face))
    else {
        return Err(format!("{name} has no size at {t} s."));
    };

    // The group's middle goes on the point; above a head, its bottom edge a gap over it.
    let boxes: Vec<RectEdges> = (placed.iter())
        .map(|layer| layer_world_box(layer, &scene.layers, &doc.scenes, Some(fonts)))
        .collect();
    let group = union_box(&boxes).ok_or("The placed layers have no size.")?;
    let gap = op["gap"]
        .as_f64()
        .unwrap_or_else(|| (24.0 * frame_scale(scene.width, scene.height)).round());
    let dx = x - (group.left + group.right) / 2.0;
    let dy = if spot["edge"] == "bottom" {
        y - gap - group.bottom
    } else {
        y - (group.top + group.bottom) / 2.0
    };
    for layer in &placed {
        let moved = move_layer_by_world_delta(layer, &scene.layers, dx, dy);
        if let Some(moved) = moved.map_err(|e| e.to_string())?
            && let Some(slot) = (next.scenes[index].layers.iter_mut()).find(|l| l.id == layer.id)
        {
            *slot = moved;
        }
    }

    let place = match on.as_str() {
        "between-eyes" => "between the eyes".to_string(),
        "above-head" => "above the head".to_string(),
        part => format!("on the {part}"),
    };
    let at = round(found["at"].as_f64().unwrap_or(source_time));
    let how = if found["how"] == "part" {
        format!("your mark of it at file {at} s (exact)")
    } else {
        let by = if found["how"] == "head" {
            "your head mark"
        } else {
            "the face kino found"
        };
        format!(
            "{by} at file {at} s, an estimate from its box: look {{mode:\"frame\", t:{t}}} confirms it, offset:[x, y] (% of the face box) corrects it"
        )
    };
    let names: Vec<&str> = placed.iter().map(|layer| label(layer)).collect();
    let note = format!(
        "place {} {place} of {name} at {t} s: {how} · face {} px wide, placed {} px",
        names.join(", "),
        (right - left).round(),
        (group.right - group.left).round()
    );
    Ok(Reached {
        document: next,
        notes: vec![note],
    })
}

/// Whether `layer` is inside a group of `ids`: that group carries it along.
fn in_group_of(layer: &Layer, layers: &[Layer], ids: &[&str]) -> bool {
    let parent = |layer: &Layer| {
        let id = layer.parent_id.as_deref()?;
        layers.iter().find(|layer| layer.id == id)
    };
    std::iter::successors(parent(layer), |group| parent(group))
        .any(|group| ids.contains(&group.id.as_str()))
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_in_a_placed_group_is_carried_by_it() {
        let layer = |id: &str, parent: Option<&str>| Layer {
            parent_id: parent.map(Into::into),
            ..kino_schema::create_layer_with_id(kino_schema::LayerType::Group, id)
        };
        let layers = [
            layer("group", None),
            layer("inner", Some("group")),
            layer("word", Some("inner")),
        ];
        assert!(in_group_of(&layers[2], &layers, &["group", "word"]));
        assert!(!in_group_of(&layers[2], &layers, &["word"]));
        assert!(!in_group_of(&layers[0], &layers, &["group"]));
    }
}
