//! What compose made in a scene: how it is recorded, and how the next cut takes it out again
//! (layers, moves and cues) without touching what a person or another step added.

use std::collections::HashSet;

use kino_schema::{CueKind, Document, LayerType, Scene};
use serde_json::{Value, json};

/// Whether kino gave a cue this name: `<prefix><kind>-<number>` ("song-drop-1", "dna-turn-2").
/// A person's own marker ("music", "song-ideas") has no number after a kind.
pub(super) fn numbered_cue(name: &str, prefix: &str) -> bool {
    (name
        .strip_prefix(prefix)
        .and_then(|rest| rest.rsplit_once('-')))
    .is_some_and(|(kind, n)| {
        !kind.is_empty()
            && kind.chars().all(|c| c.is_ascii_lowercase() || c == '-')
            && !n.is_empty()
            && n.chars().all(|c| c.is_ascii_digit())
    })
}

/// `withCues`: the cues with `add` in (a cue of the same name replaced), in time order. With
/// `new_song` the markers kino made for the song before go.
pub(super) fn with_cues(existing: &[Value], add: &[Value], new_song: bool) -> Vec<Value> {
    let adding: HashSet<&str> = add
        .iter()
        .filter_map(|c| c.get("name").and_then(Value::as_str))
        .collect();
    let mut all: Vec<Value> = existing
        .iter()
        .filter(|cue| {
            let name = cue.get("name").and_then(Value::as_str).unwrap_or("");
            let kind = cue.get("kind").and_then(Value::as_str).unwrap_or("");
            !adding.contains(name) && !(new_song && kind == "marker" && numbered_cue(name, "song-"))
        })
        .cloned()
        .chain(add.iter().cloned())
        .collect();
    all.sort_by(|a, b| {
        let t = |c: &Value| c.get("time").and_then(Value::as_f64).unwrap_or(0.0);
        t(a).total_cmp(&t(b))
    });
    all
}

/// Takes out of a scene what compose {footage} made in it before: its layers, its moves (with the
/// clip timing they changed put back) and what check fixes added for them (`<layer>-...`).
/// `saved` is the scene's `footage` record; both composers write it with `record_made`.
pub(super) fn clear_made(scene: &mut Value, saved: &Value) {
    let list = |key: &str| -> Vec<String> {
        saved
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    };
    let moves = list("moves");
    let layers = scene["layers"].as_array().cloned().unwrap_or_default();
    let move_of = |layer: &Value| {
        layer
            .get("move")
            .and_then(|m| m.get("instance"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let mut gone: HashSet<String> = list("made").into_iter().collect();
    for layer in &layers {
        let id = layer["id"].as_str().unwrap_or("");
        // Projects saved before compose {from:"dna"} kept `made`, and the sounds place_sounds
        // {from:"dna"} added later, are known by their fixed names; so is the sound of a picked
        // audition, over either composer's cut.
        let fixed_name = id.starts_with("sound-audition-")
            || (from_dna(saved) && (id.starts_with("dna-") || id.starts_with("sfx-dna-")));
        if fixed_name || move_of(layer).is_some_and(|m| moves.contains(&m)) {
            gone.insert(id.to_string());
        }
    }
    // removeMove: each move's restore puts its layers' timing back, its animations go.
    let mut kept_layers = layers;
    for id in &moves {
        let restore = scene["moves"]
            .as_array()
            .and_then(|all| all.iter().find(|m| m["id"].as_str() == Some(id)))
            .and_then(|m| m.get("restore"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (layer_id, before) in restore {
            if let Some(layer) = kept_layers
                .iter_mut()
                .find(|l| l["id"].as_str() == Some(&layer_id))
                && let (Some(layer), Some(before)) = (layer.as_object_mut(), before.as_object())
            {
                for (key, value) in before {
                    if value.is_null() {
                        layer.remove(key);
                    } else {
                        layer.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        let prefix = format!("{id}.");
        for layer in &mut kept_layers {
            if let Some(animations) = layer.get_mut("animations").and_then(Value::as_array_mut) {
                animations.retain(|a| {
                    !a.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|aid| aid.starts_with(&prefix))
                });
            }
        }
        if let Some(all) = scene.get_mut("moves").and_then(Value::as_array_mut) {
            all.retain(|m| m["id"].as_str() != Some(id));
        }
    }
    let made: Vec<String> = gone.iter().cloned().collect();
    for layer in &kept_layers {
        let id = layer["id"].as_str().unwrap_or("");
        if made.iter().any(|m| id.starts_with(&format!("{m}-"))) {
            gone.insert(id.to_string());
        }
    }
    loop {
        let mut grew = false;
        for layer in &kept_layers {
            let id = layer["id"].as_str().unwrap_or("");
            let parent = layer.get("parentId").and_then(Value::as_str);
            if parent.is_some_and(|p| gone.contains(p)) && !gone.contains(id) {
                gone.insert(id.to_string());
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    kept_layers.retain(|layer| !gone.contains(layer["id"].as_str().unwrap_or("")));
    scene["layers"] = Value::Array(kept_layers);
}

/// Whether a scene's `footage` record was written by compose {from:"dna"}.
pub(super) fn from_dna(saved: &Value) -> bool {
    saved["from"] == "dna"
}

/// Takes out the cues kino made for the cut `saved` describes. Song and dna cue names carry no
/// scene, so they stay while another scene was built the same way.
pub(super) fn clear_cues(doc: &mut Document, scene_id: &str, saved: &Value) {
    let dna = from_dna(saved);
    let alone = !doc.scenes.iter().any(|s| {
        s.id != scene_id
            && s.footage
                .as_ref()
                .is_some_and(|other| from_dna(other) == dna)
    });
    // The end card's cue has its layer's name. Other layer names ("music", "title") name no cue
    // of kino's, so a person's marker called that stays.
    let end_card = |name: &str| {
        name.starts_with("end-card")
            && (saved["made"].as_array())
                .is_some_and(|list| list.iter().any(|id| id.as_str() == Some(name)))
    };
    let prefix = if dna { "dna-" } else { "song-" };
    if let Some(cues) = doc.cues.as_mut() {
        cues.retain(|cue| {
            let ours = end_card(&cue.name) || (alone && numbered_cue(&cue.name, prefix));
            !(ours && cue.kind == CueKind::Marker)
        });
    }
}

/// Takes what either composer made in a scene out of it, layers, moves and cues, before a new cut
/// is built there. The scene's record keeps what was asked for and says the next cut is a
/// {from:"dna"} one.
pub(crate) fn clear_earlier_cut(doc: &mut Document, scene_id: &str) -> Result<(), String> {
    let Some(scene) = doc.scenes.iter_mut().find(|s| s.id == scene_id) else {
        return Ok(());
    };
    // A project saved before scenes kept a record: its dna- layers are known by their names.
    let saved = (scene.footage.clone()).unwrap_or_else(|| json!({ "from": "dna" }));
    let mut value = serde_json::to_value(&*scene).map_err(|e| e.to_string())?;
    clear_made(&mut value, &saved);
    *scene = serde_json::from_value(value).map_err(|e| e.to_string())?;
    if let Some(record) = scene.footage.as_mut().and_then(Value::as_object_mut) {
        record.insert("from".into(), json!("dna"));
        record.remove("made");
        record.remove("moves");
    }
    clear_cues(doc, scene_id, &saved);
    Ok(())
}

/// Takes the older composer's song out of a scene, for another song. The voice and the clips' own
/// sound it placed stay, and so does a layer it did not make.
pub(crate) fn clear_older_song(scene: &mut Scene) {
    let made: Vec<&str> = (scene.footage.iter())
        .filter_map(|saved| saved["made"].as_array())
        .flatten()
        .filter_map(Value::as_str)
        // Beside another scene with footage its ids end with the scene's name.
        .filter(|id| *id == "music" || id.starts_with("music-"))
        .collect();
    (scene.layers).retain(|l| l.layer_type != LayerType::Audio || !made.contains(&l.id.as_str()));
}

/// The ids a scene holds before compose builds in it.
#[derive(Default)]
pub(super) struct Before {
    layers: HashSet<String>,
    moves: HashSet<String>,
}

impl Before {
    pub(super) fn of(scene: &Scene) -> Self {
        Self {
            layers: scene.layers.iter().map(|l| l.id.clone()).collect(),
            moves: scene.moves.iter().flatten().map(|m| m.id.clone()).collect(),
        }
    }
}

/// Writes into the scene's `footage` record what compose just made in it, for `clear_made`.
pub(super) fn record_made(scene: &mut Scene, before: &Before) {
    let made: Vec<&String> = scene
        .layers
        .iter()
        .filter(|l| !before.layers.contains(&l.id) && l.parent_id.is_none())
        .map(|l| &l.id)
        .collect();
    let moves: Vec<&String> = scene
        .moves
        .iter()
        .flatten()
        .map(|m| &m.id)
        .filter(|id| !before.moves.contains(*id))
        .collect();
    if let Some(record) = scene.footage.as_mut() {
        record["made"] = json!(made);
        record["moves"] = json!(moves);
    }
}
