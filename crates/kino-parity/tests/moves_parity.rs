//! Frozen-fixture parity tests for all 63 moves and variations across 3 frames:
//! each move must make the same layers, animations, notes and scene, or refuse the same way.
//! Removing the move must give back the scene it started from.
#![recursion_limit = "512"]
use kino_anim::normalize_effect_parameters;
use kino_blocks::scene::build::{Logo, Media};
use kino_blocks::scene::moves::fields::{SHEETS, read_input};
use kino_blocks::scene::moves::ink::{AlphaGrid, InkPoint};
use kino_blocks::scene::moves::runner::{Align, Facts, MoveOptions, Place};
use kino_blocks::scene::moves::stage::MoveScene;
use kino_blocks::scene::moves::subject_ink::{Surroundings, subject_ink};
use kino_blocks::scene::moves::text::typed_layer;
use kino_blocks::scene::moves::{behavior_of, run_named, sheet_named};
use kino_blocks::scene::style::{Frame, style_with};
use kino_blocks::scene::values::{Object, create_layer, object};
use kino_parity::{assert_json_approx_eq, read_fixture_json_gz};
use kino_schema::LayerType;
use kino_text::FontRegistry;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The variations in `tests/moves/*.json`: [move, fields, how it is run]. How: {align, dur, at}, the
/// measured `facts`, layers to `add` on top of the scene, and `refuses` when the original does
/// (true, or "full motion" when reduced motion makes it after all).
fn variations() -> Vec<Value> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/moves");
    let files = std::fs::read_dir(folder).expect("tests/moves");
    let mut paths: Vec<_> = files.map(|file| file.unwrap().path()).collect();
    paths.sort();
    let read = |path: &std::path::PathBuf| -> Vec<Value> {
        let text = std::fs::read_to_string(path).unwrap();
        serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    };
    paths.iter().flat_map(read).collect()
}

/// Where every case runs: look, frame, seed, reduced motion.
fn places() -> Value {
    json!([
        ["crisp", 1920, 1080, 1, false],
        ["editorial", 1080, 1920, 7, false],
        ["bold", 1080, 1080, 42, true],
    ])
}

fn fade_out(id: &str, start: f64, duration: f64) -> Value {
    json!({ "id": id, "name": "Fade out", "kind": "out", "start": start, "duration": duration,
        "easing": [0.0, 0.0, 1.0, 1.0], "from": { "opacity": 1.0 }, "to": { "opacity": 0.0 } })
}

/// The scene the moves work on, bottom layer first: two full-frame shots, one that slides and
/// leaves by itself, a clip, a phone, a group with parts, a line of text with its field and a
/// drawn underline.
fn scene(frame: Frame) -> MoveScene {
    let Frame { width, height } = frame;
    let full = |id: &str| {
        json!({ "id": id, "name": id, "src": format!("/api/media/{id}"),
            "x": 0.0, "y": 0.0, "width": width, "height": height })
    };
    let with = |base: Value, more: Value| {
        let mut base = object(base);
        base.extend(object(more));
        Value::Object(base)
    };
    let slide = json!({ "id": "leaver.drift", "name": "Drift", "kind": "custom", "start": 0.0,
        "duration": 4.0, "easing": [0.4, 0.0, 0.6, 1.0],
        "from": { "x": 0.0 }, "to": { "x": -80.0 } });
    let leaves = json!({ "id": "leaver.hide", "name": "Hide", "kind": "hide", "start": 1.6, "duration": 0.001 });
    let high = (height * 0.7).round();
    let layers = [
        (LayerType::Image, full("shot-b")),
        (LayerType::Image, full("shot-a")),
        (
            LayerType::Image,
            with(
                full("leaver"),
                json!({ "animations": [slide, fade_out("leaver.fade", 1.4, 0.2), leaves] }),
            ),
        ),
        (
            LayerType::Video,
            with(
                full("clip"),
                json!({ "mediaStart": 1.5, "mediaOffset": 2.0,
            "mediaDuration": 2.5, "mediaSourceDuration": 12.0, "volume": 0.8, "mediaFreeze": "none" }),
            ),
        ),
        (
            LayerType::Image,
            with(
                full("phone"),
                json!({ "x": (width / 2.0 - high * 0.23).round(), "y": (height * 0.15).round(),
            "width": (high * 0.46).round(), "height": high, "radius": 40.0 }),
            ),
        ),
        (
            LayerType::Group,
            json!({ "id": "app-card", "name": "app-card", "x": 100.0, "y": 200.0, "width": 640.0, "height": 400.0 }),
        ),
        (
            LayerType::Rectangle,
            json!({ "id": "card-panel", "name": "card-panel", "parentId": "app-card", "x": 0.0, "y": 0.0,
            "width": 640.0, "height": 400.0, "fill": "#F2F2EE", "radius": 24.0 }),
        ),
        (
            LayerType::Text,
            json!({ "id": "card-title", "name": "card-title", "parentId": "app-card", "x": 40.0, "y": 48.0,
            "width": 420.0, "height": 60.0, "text": "Two new notes", "fontSize": 44.0, "fontFamily": "Inter", "fontWeight": 600.0, "fill": "#17171A" }),
        ),
        (
            LayerType::Rectangle,
            json!({ "id": "prompt-field", "name": "prompt-field", "x": 120.0, "y": 640.0, "width": 800.0, "height": 120.0,
            "fill": "#FFFFFF", "radius": 30.0 }),
        ),
        (
            LayerType::Text,
            json!({ "id": "prompt", "name": "prompt", "x": 160.0, "y": 670.0, "width": 700.0, "height": 60.0,
            "text": "Fix the loading issues", "fontSize": 48.0, "fontFamily": "Inter", "fontWeight": 500.0, "fill": "#17171A" }),
        ),
        (
            LayerType::Path,
            json!({ "id": "underline", "name": "underline", "x": 160.0, "y": 740.0, "width": 300.0, "height": 20.0,
            "path": "M0 10 C80 0 220 20 300 8", "fillEnabled": false, "stroke": "#FF4D94", "strokeWidth": 6.0 }),
        ),
    ];
    let layers = layers.map(|(kind, fields)| create_layer(kind, fields));
    MoveScene {
        width,
        height,
        duration: 6.0,
        layers: layers.to_vec(),
        moves: Vec::new(),
    }
}

/// The uploaded pictures the moves name.
fn pictures() -> Value {
    json!({
        "screen-a": {"id": "a", "src": "/api/media/a", "name": "screen-a.png", "width": 720, "height": 1564},
        "screen-b": {"id": "b", "src": "/api/media/b", "name": "screen-b.png", "width": 720, "height": 1564},
        "screen-c": {"id": "c", "src": "/api/media/c", "name": "screen-c.png", "width": 1600, "height": 1000},
        "logo": {"id": "logo", "src": "/api/media/logo", "name": "logo.png", "width": 512, "height": 512},
    })
}

fn media_of(files: &Value, name: &str) -> Media {
    let file = &files[name];
    Media {
        id: file["id"].as_str().unwrap().to_string(),
        src: file["src"].as_str().unwrap().to_string(),
        name: file["name"].as_str().map(str::to_string),
        video: false,
        width: file["width"].as_f64().unwrap(),
        height: file["height"].as_f64().unwrap(),
        duration: 0.0,
        busy: None,
        screen: false,
        points: None,
    }
}

/// `value` without its null and empty fields and the fields that hold their default: the original
/// leaves some of them out.
fn plain(value: Value) -> Value {
    let usual = |key: &str, value: &Value| match key {
        "unit" => value == "layer",
        "stagger" => value.as_f64() == Some(0.0),
        "order" => value == "forward",
        _ => value.is_null(),
    };
    match value {
        Value::Object(map) => map
            .into_iter()
            .filter(|(key, value)| !usual(key, value))
            .map(|(key, value)| (key, plain(value)))
            .collect(),
        Value::Array(list) => list.into_iter().map(plain).collect(),
        other => other,
    }
}

/// The original's answer with every field of its layers written out: a few of its moves leave the
/// fields that hold their default to the store.
fn filled(mut answer: Value) -> Value {
    let layers = answer
        .pointer_mut("/scene/layers")
        .and_then(Value::as_array_mut);
    for layer in layers.into_iter().flatten() {
        let kind = serde_json::from_value(layer["type"].clone()).unwrap();
        *layer = Value::Object(create_layer(kind, layer.take()));
    }
    answer
}

/// Takes out of every effect under `value` the settings its catalog entry refuses (a name it does
/// not have, a value it does not take), and says what they were.
fn take_dead_settings(value: &mut Value, dead: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            if map.get("kind").is_some_and(|kind| kind == "effect")
                && let Some(effect) = map["effect"].as_str().map(str::to_string)
                && effect != "program"
            {
                for side in ["from", "to"] {
                    let settings = map.get_mut(side).and_then(Value::as_object_mut);
                    if let Some(settings) = settings {
                        settings.retain(|name, setting| {
                            let one = BTreeMap::from([(name.clone(), setting.clone())]);
                            let refused = normalize_effect_parameters(&effect, &one, true).err();
                            dead.extend(refused.iter().map(ToString::to_string));
                            refused.is_none()
                        });
                    }
                }
            }
            map.values_mut()
                .for_each(|value| take_dead_settings(value, dead));
        }
        Value::Array(list) => list
            .iter_mut()
            .for_each(|value| take_dead_settings(value, dead)),
        _ => {}
    }
}

fn facts_of(how: &Value) -> Facts {
    let facts = &how["facts"];
    let entries = |key: &str| object(facts[key].clone()).into_iter();
    Facts {
        sizes: entries("sizes")
            .map(|(src, size)| {
                let side = |key: &str| size[key].as_f64().unwrap();
                (src, (side("width"), side("height")))
            })
            .collect(),
        subjects: entries("subjects")
            .map(|(id, list)| (id, list.as_array().unwrap().clone()))
            .collect(),
        shot_colors: entries("colors").collect(),
        holds: entries("holds").collect(),
        bpm: facts["bpm"].as_f64(),
        cue: Some(facts["cue"].clone()).filter(|cue| !cue.is_null()),
        ..Facts::default()
    }
}

/// One case as the Rust moves make it, shaped like the script's answer.
fn run_ours(
    ask: &Value,
    place: &Value,
    scene: &MoveScene,
    files: &Value,
    fonts: &FontRegistry,
) -> Result<Value, kino_blocks::BlocksError> {
    let how = &ask[2];
    let mut scene = scene.clone();
    let more = how["add"].as_array().into_iter().flatten();
    scene.layers.extend(more.map(|layer| object(layer.clone())));
    scene
        .moves
        .extend(how["moves"].as_array().into_iter().flatten().cloned());
    let name = ask[0].as_str().unwrap();
    let settings: &Object = ask[1].as_object().unwrap();
    let frame = Frame {
        width: scene.width,
        height: scene.height,
    };
    let style = style_with(place[0].as_str().unwrap(), None, frame, None, None)?;
    let find = |name: &str| match files.get(name) {
        Some(_) => Ok(media_of(files, name)),
        None => Err(kino_blocks::BlocksError::Recipe(format!(
            "no picture named {name}"
        ))),
    };
    let facts = facts_of(how);
    let sheet = sheet_named(name).unwrap();
    let made = run_named(
        name,
        &MoveOptions {
            id: "it",
            input: &read_input(sheet, settings)?,
            scene: &scene,
            style: &style,
            fonts,
            start: how["at"].as_f64().unwrap_or(1.0),
            align: Align::named(how["align"].as_str().unwrap_or("start")).unwrap(),
            dur: how["dur"].as_f64(),
            media: &find,
            logo: Some(Logo {
                media: Some(media_of(files, "logo")),
                text: Some("acme".into()),
            }),
            reduced: place[4] == true,
            seed: place[3].as_f64().unwrap(),
            brand_fonts: false,
            fps: 30.0,
            facts: &facts,
        },
    )?;
    let place_json = |place: &Place| match place {
        Place::Top => json!("top"),
        Place::Bottom => json!("bottom"),
        Place::Below(id) => json!({ "below": id }),
        Place::Above(id) => json!({ "above": id }),
    };
    let added: Vec<Value> = made
        .added
        .iter()
        .map(|(layer, place)| json!([layer["id"], place_json(place)]))
        .collect();
    let landing = made.landing.map(|landed| {
        json!({ "at": landed.at, "offset": landed.offset,
            "shortened": landed.shortened.then_some(true), "late": landed.late })
    });
    scene.place("it", &sheet.name, settings, &made)?;
    let placed = json!({ "width": scene.width, "height": scene.height, "duration": scene.duration,
        "layers": scene.layers, "moves": scene.moves });
    scene.remove("it");
    Ok(
        json!({ "added": added, "landing": landing, "notes": made.notes, "cues": made.cues,
        "scene": placed, "after": scene.layers }),
    )
}

/// Moves whose library example asks for the clip before it shows in the base scene, or for a
/// recording the base scene's clip does not have.
const EXAMPLE_REFUSES: [&str; 5] = [
    "freeze-shutter",
    "speed-ramp",
    "velocity",
    "beat-repeat",
    "screen-recording",
];

/// Moves whose library example covers the base scene's prompt text in a tall frame.
const EXAMPLE_REFUSES_TALL: [&str; 1] = ["status-line"];

/// Every ported move's example, then the variations.
fn asks() -> Vec<Value> {
    let examples = SHEETS.iter().map(|sheet| {
        let mut fields = object(sheet.example.clone());
        let mut how = Object::new();
        for key in ["at", "dur", "align"] {
            if let Some(value) = fields.remove(key)
                && value.as_str().is_none_or(|text| !text.starts_with("cue:"))
            {
                how.insert(key.into(), value);
            }
        }
        // The base scene's clip starts at 2 s, so an example placed earlier on it refuses.
        if EXAMPLE_REFUSES.contains(&sheet.name.as_ref()) {
            how.insert("refuses".into(), json!(true));
        }
        if EXAMPLE_REFUSES_TALL.contains(&sheet.name.as_ref()) {
            how.insert("refuses".into(), json!("tall"));
        }
        json!([sheet.name, fields, how])
    });
    examples
        .chain(variations())
        .map(|mut ask| {
            let added = ask[2].get_mut("add").and_then(Value::as_array_mut);
            for layer in added.into_iter().flatten() {
                let kind = serde_json::from_value(layer["type"].clone()).unwrap();
                *layer = Value::Object(create_layer(kind, layer.take()));
                // Only what the move itself writes is judged, not the scene it runs on.
                take_dead_settings(layer, &mut BTreeSet::new());
            }
            ask
        })
        .filter(|ask| {
            let name = ask[0].as_str().unwrap();
            behavior_of(name).is_some()
        })
        .collect()
}

/// Returns true when this move invocation hits one of the 4 Phase 2 optical upgrades
/// (`light-leak`, `shape-wipe`, `zoom-through`, `whip-pan`) rather than a legacy/reduced path.
fn is_upgraded_optical_case(name: &str, settings: &Object, reduced: bool) -> bool {
    if reduced {
        return false;
    }
    match name {
        "light-leak" | "whip-pan" => true,
        "shape-wipe" => {
            let shape = settings
                .get("shape")
                .and_then(Value::as_str)
                .unwrap_or("circle");
            let edge = settings.get("edge").and_then(Value::as_str);
            matches!(shape, "clock" | "diamond" | "barn" | "iris") || edge == Some("glow")
        }
        "zoom-through" => !settings.contains_key("reverse") && !settings.contains_key("target"),
        _ => false,
    }
}

fn layer_by_id<'a>(made: &'a Value, id: &str) -> Option<&'a Value> {
    made.pointer("/scene/layers")
        .and_then(Value::as_array)?
        .iter()
        .find(|layer| layer["id"].as_str() == Some(id))
}

fn layer_anims(layer: &Value) -> &[Value] {
    layer
        .get("animations")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn has_effect(layer: &Value, effect_name: &str) -> bool {
    layer_anims(layer).iter().any(|anim| {
        anim["kind"].as_str() == Some("effect") && anim["effect"].as_str() == Some(effect_name)
    })
}

fn has_mirror_edge_fill(layer: &Value) -> bool {
    layer_anims(layer).iter().any(|anim| {
        anim["kind"].as_str() == Some("effect")
            && anim["effect"].as_str() == Some("edge-fill")
            && anim.pointer("/from/mode").and_then(Value::as_str) == Some("mirror")
            && anim.pointer("/to/mode").and_then(Value::as_str) == Some("mirror")
    })
}

fn has_anim_kind(layer: &Value, kind: &str) -> bool {
    layer_anims(layer)
        .iter()
        .any(|anim| anim["kind"].as_str() == Some(kind))
}

/// Validates optical invariants and clean undo/rollback for the 4 Phase 2 upgraded moves
/// (`light-leak`, `shape-wipe`, `zoom-through`, `whip-pan`).
fn check_upgraded_optical_move(
    name: &str,
    settings: &Object,
    how: &Object,
    original: &Value,
    made: &Value,
    path: &str,
) -> Result<(), String> {
    // Clean undo/rollback: removing the move must restore the exact starting layers.
    assert_json_approx_eq(
        &original["after"],
        &made["after"],
        0.0011,
        &format!("{path}.after"),
    )?;
    assert_json_approx_eq(
        &original["landing"],
        &made["landing"],
        0.0011,
        &format!("{path}.landing"),
    )?;
    assert_json_approx_eq(
        &original["cues"],
        &made["cues"],
        0.0011,
        &format!("{path}.cues"),
    )?;

    let from_id = settings["from"]
        .as_str()
        .ok_or_else(|| format!("{path}: missing from id"))?;
    let to_id = settings["to"]
        .as_str()
        .ok_or_else(|| format!("{path}: missing to id"))?;
    let from_layer = layer_by_id(made, from_id)
        .ok_or_else(|| format!("{path}: missing from layer {from_id}"))?;
    let to_layer =
        layer_by_id(made, to_id).ok_or_else(|| format!("{path}: missing to layer {to_id}"))?;
    let added = made["added"]
        .as_array()
        .ok_or_else(|| format!("{path}: added is not an array"))?;

    match name {
        "light-leak" => {
            if !added.is_empty() {
                return Err(format!(
                    "{path}: light-leak must add 0 flat layers, added {}",
                    added.len()
                ));
            }
            for (role, layer) in [("from", from_layer), ("to", to_layer)] {
                for fx in ["light-leaks", "color-grade", "glow"] {
                    if !has_effect(layer, fx) {
                        return Err(format!("{path}: light-leak {role} missing GPU effect {fx}"));
                    }
                }
            }
            if !has_anim_kind(to_layer, "in") || !has_anim_kind(from_layer, "hide") {
                return Err(format!(
                    "{path}: light-leak missing overlapping dissolve-in/hide handoff"
                ));
            }
        }
        "shape-wipe" => {
            if !added.is_empty() {
                return Err(format!(
                    "{path}: optical shape-wipe must add 0 flat cover layers, added {}",
                    added.len()
                ));
            }
            let shape = settings
                .get("shape")
                .and_then(Value::as_str)
                .unwrap_or("circle");
            let expected_gpu_shape = match shape {
                "circle" | "rounded" => "iris",
                other => other,
            };
            let has_gpu_reveal = layer_anims(to_layer).iter().any(|anim| {
                anim["kind"].as_str() == Some("in")
                    && anim
                        .pointer("/from/reveal/progress")
                        .and_then(Value::as_f64)
                        == Some(0.0)
                    && anim.pointer("/to/reveal/progress").and_then(Value::as_f64) == Some(1.0)
                    && anim.pointer("/to/reveal/shape").and_then(Value::as_str)
                        == Some(expected_gpu_shape)
                    && anim
                        .pointer("/to/reveal/edgeWidth")
                        .and_then(Value::as_f64)
                        .is_some_and(|w| w > 0.0)
                    && anim
                        .pointer("/to/reveal/softness")
                        .and_then(Value::as_f64)
                        .is_some_and(|s| s > 0.0)
                    && anim
                        .pointer("/to/reveal/edgeColor")
                        .and_then(Value::as_str)
                        .is_some()
            });
            if !has_gpu_reveal {
                return Err(format!(
                    "{path}: shape-wipe missing native GPU reveal for shape {expected_gpu_shape}"
                ));
            }
            if !has_anim_kind(from_layer, "hide") {
                return Err(format!("{path}: shape-wipe missing hide on from layer"));
            }
        }
        "zoom-through" => {
            assert_json_approx_eq(
                &original["added"],
                &made["added"],
                0.0011,
                &format!("{path}.added"),
            )?;
            assert_json_approx_eq(
                &original["notes"],
                &made["notes"],
                0.0011,
                &format!("{path}.notes"),
            )?;
            let sharp = settings.get("blur").and_then(Value::as_bool) == Some(false);
            for (role, layer) in [("from", from_layer), ("to", to_layer)] {
                if !has_mirror_edge_fill(layer) {
                    return Err(format!(
                        "{path}: zoom-through {role} missing mirror edge-fill protection"
                    ));
                }
                if !sharp && (!has_effect(layer, "zoom-blur") || !has_effect(layer, "rgb-shift")) {
                    return Err(format!(
                        "{path}: zoom-through {role} missing zoom-blur or rgb-shift fringe"
                    ));
                }
            }
            let has_settle = layer_anims(to_layer)
                .iter()
                .any(|anim| anim["name"].as_str() == Some("Settle"));
            if !has_settle || !has_anim_kind(to_layer, "in") || !has_anim_kind(from_layer, "hide") {
                return Err(format!(
                    "{path}: zoom-through missing overlapping settle/in/hide handoff"
                ));
            }
        }
        "whip-pan" => {
            assert_json_approx_eq(
                &original["added"],
                &made["added"],
                0.0011,
                &format!("{path}.added"),
            )?;
            assert_json_approx_eq(
                &original["notes"],
                &made["notes"],
                0.0011,
                &format!("{path}.notes"),
            )?;
            for (role, layer) in [("from", from_layer), ("to", to_layer)] {
                if !has_mirror_edge_fill(layer) {
                    return Err(format!(
                        "{path}: whip-pan {role} missing mirror edge-fill protection"
                    ));
                }
                if !has_effect(layer, "directional-blur") || !has_effect(layer, "rgb-shift") {
                    return Err(format!(
                        "{path}: whip-pan {role} missing directional-blur or rgb-shift fringe"
                    ));
                }
            }
            for added_entry in added {
                if let Some(copy_id) = added_entry.get(0).and_then(Value::as_str)
                    && let Some(copy_layer) = layer_by_id(made, copy_id)
                    && !has_mirror_edge_fill(copy_layer)
                {
                    return Err(format!(
                        "{path}: whip-pan corner copy {copy_id} missing mirror edge-fill"
                    ));
                }
            }
            let short_frames = settings
                .get("frames")
                .and_then(Value::as_f64)
                .is_some_and(|frames| frames < 4.0);
            let short_dur = how
                .get("dur")
                .and_then(Value::as_f64)
                .is_some_and(|dur| dur < 4.0 / 30.0 - 1e-6);
            if !short_frames && !short_dur {
                let has_inertia = layer_anims(to_layer)
                    .iter()
                    .any(|anim| anim["name"].as_str() == Some("Camera inertia settle"));
                if !has_inertia {
                    return Err(format!(
                        "{path}: whip-pan missing Camera inertia settle on incoming shot"
                    ));
                }
            }
            if !has_anim_kind(from_layer, "hide") {
                return Err(format!("{path}: whip-pan missing hide on from layer"));
            }
        }
        _ => {}
    }

    Ok(())
}

#[test]
fn every_move_makes_what_the_original_makes() {
    let only = std::env::var("KINO_MOVE").ok();
    let (asks, places, files) = (asks(), places(), pictures());
    let scenes: Vec<MoveScene> = places
        .as_array()
        .unwrap()
        .iter()
        .map(|place| {
            scene(Frame {
                width: place[1].as_f64().unwrap(),
                height: place[2].as_f64().unwrap(),
            })
        })
        .collect();
    let fixture = read_fixture_json_gz("moves_parity.json.gz");
    let expected_all = fixture["moves"].as_array().expect("moves array");
    assert_eq!(
        expected_all.len(),
        places.as_array().unwrap().len() * asks.len(),
        "frozen moves_parity.json.gz count must match places * asks"
    );
    let fonts = FontRegistry::with_bundled();
    let mut expected = expected_all.iter();
    let mut wrong = Vec::new();
    let mut dead = BTreeSet::new();
    for (place, scene) in places.as_array().unwrap().iter().zip(&scenes) {
        for ask in &asks {
            let expected_entry = expected.next().unwrap();
            let name = ask[0].as_str().unwrap();
            if only.as_deref().is_some_and(|want| want != name) {
                continue;
            }
            let made = run_ours(ask, place, scene, &files, &fonts)
                .unwrap_or_else(|error| json!({ "error": error.to_string() }));
            let mut original = plain(filled(expected_entry.clone()));
            // The original still wrote settings kino's effects do not have, and named a cell order
            // the mosaic effect never drew.
            take_dead_settings(&mut original, &mut BTreeSet::new());
            for note in original
                .get_mut("notes")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                if let Some(said) = note
                    .as_str()
                    .filter(|said| said.starts_with("mosaic-reveal"))
                {
                    let orders = [", clusters", ", random", ", sweep", ", center"];
                    *note = json!(
                        orders
                            .iter()
                            .fold(said.to_string(), |said, order| said.replace(order, ""))
                    );
                }
            }
            let mut how = object(ask[2].clone());
            how.remove("add");
            let path = format!("{} {} {} {}", place[1], ask[0], ask[1], json!(how));
            let mut made = plain(made);
            let mut offered = BTreeSet::new();
            take_dead_settings(&mut made, &mut offered);
            dead.extend(offered.iter().map(|setting| format!("{name}: {setting}")));
            let refuses = match ask[2]["refuses"].as_str() {
                Some("tall") => place[2].as_f64() > place[1].as_f64(),
                Some(_) => place[4] == false,
                None => ask[2]["refuses"] == true,
            };
            if original["error"].is_string() != refuses {
                wrong.push(format!("{path}: mark what refuses: {}", original["error"]));
            }
            if original["error"] != made["error"] {
                let (theirs, ours) = (&original["error"], &made["error"]);
                wrong.push(format!("{path}: refusal left={theirs} right={ours}"));
                continue;
            }
            let settings = ask[1].as_object().unwrap();
            if !refuses && is_upgraded_optical_case(name, settings, place[4] == true) {
                wrong.extend(
                    check_upgraded_optical_move(name, settings, &how, &original, &made, &path)
                        .err(),
                );
                continue;
            }
            wrong.extend(assert_json_approx_eq(&original, &made, 0.0011, &path).err());
        }
    }
    assert!(
        dead.is_empty(),
        "{} settings no effect has:\n{}",
        dead.len(),
        Vec::from_iter(dead).join("\n")
    );
    assert!(
        wrong.is_empty(),
        "{} differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Layers of every kind subject_ink treats differently, with the group's parts at the end.
fn ink_layers() -> Vec<Value> {
    let part = |kind: LayerType, fields: Value| Value::Object(create_layer(kind, fields));
    vec![
        part(
            LayerType::Text,
            json!({ "id": "title", "name": "title", "text": "Hi", "fontSize": 160, "x": 10, "y": 10 }),
        ),
        part(
            LayerType::Rectangle,
            json!({ "id": "box", "name": "box", "x": 0, "y": 0, "width": 300, "height": 200, "radius": 40 }),
        ),
        part(
            LayerType::Ellipse,
            json!({ "id": "disc", "name": "disc", "x": 0, "y": 0, "width": 280, "height": 220 }),
        ),
        part(
            LayerType::Star,
            json!({ "id": "burst", "name": "burst", "x": 0, "y": 0, "width": 300, "height": 300 }),
        ),
        part(
            LayerType::Path,
            json!({ "id": "blob", "name": "blob", "x": 0, "y": 0, "width": 300, "height": 200,
            "path": "M0 0 L150 0 L150 100 L0 100 Z", "pathBounds": { "x": 0, "y": 0, "width": 150, "height": 100 } }),
        ),
        part(
            LayerType::Path,
            json!({ "id": "line", "name": "line", "x": 0, "y": 0, "width": 300, "height": 200,
            "path": "M0 0 L150 100", "fillEnabled": false }),
        ),
        part(
            LayerType::Image,
            json!({ "id": "photo", "name": "photo", "src": "grid-pic", "x": 0, "y": 0, "width": 400, "height": 300 }),
        ),
        part(
            LayerType::Image,
            json!({ "id": "plain", "name": "plain", "src": "no-grid", "x": 0, "y": 0, "width": 400, "height": 300 }),
        ),
        part(
            LayerType::Video,
            json!({ "id": "film", "name": "film", "src": "film.mp4", "x": 0, "y": 0, "width": 400, "height": 300 }),
        ),
        part(
            LayerType::Group,
            json!({ "id": "folder", "name": "folder", "x": 0, "y": 0, "width": 500, "height": 400 }),
        ),
        part(
            LayerType::Rectangle,
            json!({ "id": "inner", "name": "inner", "parentId": "folder", "x": 20, "y": 30, "width": 200, "height": 160, "scaleX": 1.5, "scaleY": 1.25 }),
        ),
        part(
            LayerType::Rectangle,
            json!({ "id": "tilted", "name": "tilted", "parentId": "folder", "x": 100, "y": 100, "width": 300, "height": 200, "rotation": 30 }),
        ),
        part(
            LayerType::Ellipse,
            json!({ "id": "hidden", "name": "hidden", "parentId": "folder", "x": 0, "y": 0, "width": 500, "height": 400, "visible": false }),
        ),
    ]
}

#[test]
fn subject_ink_finds_what_the_original_finds() {
    let layers = ink_layers();
    let frame = Frame {
        width: 200.0,
        height: 120.0,
    };
    let solid = [0, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 0];
    let table = BTreeMap::from([(
        "grid-pic".to_string(),
        AlphaGrid {
            columns: 4,
            rows: 3,
            solid: solid.iter().map(|cell| *cell == 1).collect(),
        },
    )]);
    let probes: Vec<[f64; 2]> = (0..30)
        .flat_map(|across| {
            (0..24).map(move |down| {
                [
                    f64::from(across) * 17.0 - 20.0,
                    f64::from(down) * 13.0 - 15.0,
                ]
            })
        })
        .collect();
    let fixture = read_fixture_json_gz("moves_parity.json.gz");
    let expected = &fixture["subject_ink"];

    let fonts = FontRegistry::with_bundled();
    let typed: Vec<_> = layers
        .iter()
        .map(|layer| typed_layer(&object(layer.clone())).unwrap())
        .collect();
    let alpha = |src: &str| table.get(src);
    let around = Surroundings {
        layers: &typed,
        time: 0.5,
        fonts: &fonts,
        frame,
        alpha: &alpha,
    };
    let point = |found: Option<InkPoint>| {
        found.map_or(Value::Null, |found| json!([found.x, found.y, found.need]))
    };
    let ours: Vec<Value> = typed
        .iter()
        .map(|layer| {
            let ink = subject_ink(layer, &around).unwrap();
            let state = &ink.state;
            json!({ "id": layer.id, "state": [state.x, state.y, state.width, state.height], "best": point(ink.best),
                "letters": ink.letters.iter().map(|found| point(*found)).collect::<Vec<_>>(),
                "measured": ink.measured, "inside": probes.iter().map(|spot| ink.inside(spot[0], spot[1])).collect::<Vec<_>>() })
        })
        .collect();
    let wrong = assert_json_approx_eq(expected, &json!(ours), 0.0011, "subject ink");
    assert!(wrong.is_ok(), "{}", wrong.err().unwrap_or_default());
}
