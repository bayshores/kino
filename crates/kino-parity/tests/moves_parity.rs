//! The moves against the original in `engine/blocks/moves`: each move's library example and a few
//! variations, in several frames, must make the same layers, animations, notes and scene, or
//! refuse the same way. Removing the move must give back the scene it started from.
#![recursion_limit = "512"]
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
use kino_parity::{assert_json_approx_eq, eval_node_json_with_stdin};
use kino_schema::LayerType;
use kino_text::FontRegistry;
use serde_json::{Value, json};
use std::collections::BTreeMap;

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

const RUN_MOVES: &str = r#"
import fs from "node:fs";
import { loadBundledFonts } from "./backend/fonts.mjs";
import { moveOf } from "./engine/blocks/moves/index.js";
import { placeMove, readMoveInput, removeMove, runMove } from "./engine/blocks/move.js";
import { styleFor } from "./engine/blocks/looks.js";
const { asks, places, scenes, files } = JSON.parse(fs.readFileSync(0, "utf8"));
const fonts = await loadBundledFonts();
const made = [];
places.forEach(([look, width, height, seed, reduced], index) => {
  const style = styleFor({ look, frame: { width, height } });
  for (const [name, raw, how = {}] of asks) {
    try {
      const definition = moveOf(name);
      const scene = structuredClone(scenes[index]);
      scene.layers.push(...structuredClone(how.add ?? []));
      scene.moves = [...(scene.moves ?? []), ...structuredClone(how.moves ?? [])];
      const input = readMoveInput(definition, raw);
      const facts = how.facts ?? {};
      const result = runMove(definition, { id: "it", input, scene, style, fonts, start: how.at ?? 1, align: how.align ?? "start", dur: how.dur ?? null,
        media: (ref) => { if (!files[ref]) throw new Error(`no picture named ${ref}`); return files[ref]; }, logo: { media: files.logo, text: "acme" }, reduced, seed, fps: 30, bpm: facts.bpm ?? null, cueFacts: facts.cue ?? null,
        fileSize: (src) => facts.sizes?.[src] ?? null, samples: (id) => facts.subjects?.[id] ?? [], shotColor: (id) => facts.colors?.[id] ?? null,
        holds: (src) => facts.holds?.[src] ?? null });
      const added = result.added.map(({ layer, place }) => [layer.id, place]);
      placeMove(scene, { id: "it", name: definition.name, settings: raw }, result);
      const placed = structuredClone(scene);
      removeMove(scene, "it");
      made.push({ added, landing: result.landing, notes: result.notes, cues: result.cues, scene: placed, after: scene.layers });
    } catch (error) {
      made.push({ error: error.message });
    }
  }
});
console.log(JSON.stringify(made));
"#;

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

/// Every ported move's example, then the variations. KINO_MOVE=name runs one move alone.
fn asks() -> Vec<Value> {
    let only = std::env::var("KINO_MOVE").ok();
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
            }
            ask
        })
        .filter(|ask| {
            let name = ask[0].as_str().unwrap();
            behavior_of(name).is_some() && only.as_deref().is_none_or(|only| only == name)
        })
        .collect()
}

#[test]
fn every_move_makes_what_the_original_makes() {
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
    let scenes_json: Vec<Value> = scenes
        .iter()
        .map(|scene| {
            json!({ "width": scene.width, "height": scene.height, "duration": scene.duration,
                "layers": scene.layers, "moves": [] })
        })
        .collect();
    let input = json!({ "asks": asks, "places": places, "scenes": scenes_json, "files": files });
    let expected = eval_node_json_with_stdin(RUN_MOVES, &input).expect("the original runs");
    let fonts = FontRegistry::with_bundled();
    let mut expected = expected.as_array().unwrap().iter();
    let mut wrong = Vec::new();
    for (place, scene) in places.as_array().unwrap().iter().zip(&scenes) {
        for ask in &asks {
            let made = run_ours(ask, place, scene, &files, &fonts)
                .unwrap_or_else(|error| json!({ "error": error.to_string() }));
            let original = plain(filled(expected.next().unwrap().clone()));
            let mut how = object(ask[2].clone());
            how.remove("add");
            let path = format!("{} {} {} {}", place[1], ask[0], ask[1], json!(how));
            let made = plain(made);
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
            wrong.extend(assert_json_approx_eq(&original, &made, 0.0011, &path).err());
        }
    }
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

const RUN_INK: &str = r#"
import fs from "node:fs";
import { loadBundledFonts } from "./backend/fonts.mjs";
import { subjectInk } from "./engine/blocks/moves/subjectInk.js";
const { layers, frame, grids, probes } = JSON.parse(fs.readFileSync(0, "utf8"));
const fonts = await loadBundledFonts();
const alpha = (src) => grids[src] ?? null;
const point = (found) => (found ? [found.x, found.y, found.need] : null);
console.log(JSON.stringify(layers.map((layer) => {
  const ink = subjectInk(layer, { layers, time: 0.5, fonts, frame, alpha });
  const { x, y, width, height } = ink.state;
  return { id: layer.id, state: [x, y, width, height], best: point(ink.best), letters: (ink.letters ?? []).map(point),
    measured: ink.measured, inside: probes.map(([px, py]) => ink.inside(px, py)) };
})));
"#;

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
    let grids = json!({ "grid-pic": { "columns": 4, "rows": 3, "solid": solid } });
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
    let input = json!({ "layers": layers, "frame": { "width": 200, "height": 120 }, "grids": grids, "probes": probes });
    let expected = eval_node_json_with_stdin(RUN_INK, &input).expect("the original runs");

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
    let wrong = assert_json_approx_eq(&expected, &json!(ours), 0.0011, "subject ink");
    assert!(wrong.is_ok(), "{}", wrong.err().unwrap_or_default());
}
