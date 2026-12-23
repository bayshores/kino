//! What compose made in a scene: how it is recorded, and how the next cut takes it out again
//! (layers, moves and cues) without touching what a person or another step added.

use std::collections::HashSet;

use kino_audio_plan::{common::fit_music_head, is_move_layer};
use kino_schema::{CueKind, Document, Layer, LayerType, Scene};
use serde_json::{Map, Value, json};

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
/// `saved` is the scene's `footage` record; both composers write it with `record_made`. The sound
/// of a picked audition goes only when the new cut brings a song (`new_song`), so a cut never
/// loses its song to nothing.
pub(super) fn clear_made(built: &mut Scene, saved: &Value, new_song: bool) -> Result<(), String> {
    let mut value = serde_json::to_value(&*built).map_err(|e| e.to_string())?;
    let scene = &mut value;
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
        let fixed_name = (new_song && id.starts_with("sound-audition-"))
            || (from_dna(saved) && (id.starts_with("dna-") || id.starts_with("sfx-dna-")));
        if fixed_name || move_of(layer).is_some_and(|m| moves.contains(&m)) {
            gone.insert(id.to_string());
        }
    }
    gone.extend(whole_songs(built, &gone));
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
    *built = serde_json::from_value(value).map_err(|e| e.to_string())?;
    Ok(())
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
/// {from:"dna"} one. `new_song`: see `clear_made`.
pub(crate) fn clear_earlier_cut(
    doc: &mut Document,
    scene_id: &str,
    new_song: bool,
) -> Result<(), String> {
    let Some(scene) = doc.scenes.iter_mut().find(|s| s.id == scene_id) else {
        return Ok(());
    };
    // A project saved before scenes kept a record: its dna- layers are known by their names.
    let saved = (scene.footage.clone()).unwrap_or_else(|| json!({ "from": "dna" }));
    clear_made(scene, &saved, new_song)?;
    if let Some(record) = scene.footage.as_mut().and_then(Value::as_object_mut) {
        record.insert("from".into(), json!("dna"));
        record.remove("made");
        record.remove("moves");
    }
    clear_cues(doc, scene_id, &saved);
    Ok(())
}

/// The id of the song a picked sound audition leaves in a scene.
const PICKED_SONG: &str = "sound-audition-music";

/// The song a compose `op` asks for: the one it names, or else the file of the one picked in a
/// sound audition of the `scene` it builds again.
pub(super) fn asked_song(op: &Map<String, Value>, scene: Option<&Scene>) -> Option<Value> {
    let named = op.get("music").filter(|music| !music.is_null());
    named.cloned().or_else(|| {
        let picked = scene?.layers.iter().find(|l| l.id == PICKED_SONG)?;
        (!picked.src.is_empty()).then(|| json!(picked.src))
    })
}

/// The names an audio layer answers to: its id and, for a piece of a song that was cut, the id
/// of the song's first piece.
fn song_names(layer: &Layer) -> impl Iterator<Item = &str> {
    std::iter::once(layer.id.as_str()).chain(fit_music_head(layer))
}

/// The audio layers that play the songs `songs` names, however each was cut since: the pieces of
/// fit_music and song_move, the parts named after the song and the slices of song_move.
fn whole_songs(scene: &Scene, songs: &HashSet<String>) -> Vec<String> {
    let audio = || (scene.layers.iter()).filter(|l| l.layer_type == LayerType::Audio);
    let named = |l: &Layer| song_names(l).any(|name| songs.contains(name));
    let files: HashSet<&str> = audio()
        .filter(|l| named(l) && !l.src.is_empty())
        .map(|l| l.src.as_str())
        .collect();
    let part = |l: &Layer| {
        (songs.iter()).any(|s| {
            l.id.strip_prefix(s)
                .is_some_and(|rest| rest.starts_with('-'))
        })
    };
    audio()
        .filter(|l| named(l) || (files.contains(l.src.as_str()) && (is_move_layer(l) || part(l))))
        .map(|l| l.id.clone())
        .collect()
}

/// Takes the sound a new cut or a picked audition replaces out of a scene: the {from:"dna"}
/// composer's and an earlier audition's and, for a new `song`, the older composer's song. The
/// voice and the clips' own sound that one placed stay, and so does a layer it did not make.
pub(crate) fn clear_replaced_sound(scene: &mut Scene, song: bool) {
    let made = scene.footage.as_ref().and_then(|f| f["made"].as_array());
    let older_song = |name: &str| {
        // Beside another scene with footage its ids end with the scene's name.
        song && (name == "music" || name.starts_with("music-"))
            && made.is_some_and(|made| made.iter().any(|id| id.as_str() == Some(name)))
    };
    let replaced = |name: &str| {
        ["dna-", "sfx-dna-", "sound-audition-"]
            .iter()
            .any(|p| name.starts_with(p))
            || older_song(name)
    };
    let songs: HashSet<String> = (scene.layers.iter())
        .filter(|l| l.layer_type == LayerType::Audio)
        .flat_map(song_names)
        .filter(|name| replaced(name))
        .map(str::to_string)
        .collect();
    let gone = whole_songs(scene, &songs);
    scene.layers.retain(|l| !gone.contains(&l.id));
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
