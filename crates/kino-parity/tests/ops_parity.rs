//! Differential parity tests comparing Node JS `engine/operations.js` and
//! `engine/documentMerge.js` against the Rust `kino-ops` crate.

use std::collections::{BTreeMap, BTreeSet};

use kino_ops::{ENGINE_OPERATION_TYPES, OperationContext, apply_operations, merge_documents};
use kino_parity::{
    assert_json_approx_eq, eval_node_json, eval_node_json_with_stdin, js_reference_root,
};
use kino_schema::{Document, parse_document_value};
use kino_text::{FontRegistrationMetadata, FontRegistry, FontStyle};
use serde_json::{Value, json};

fn inter_registry() -> FontRegistry {
    let fonts_dir = js_reference_root().join("assets").join("fonts");
    let mut reg = FontRegistry::new();
    for (file, weight) in [
        ("Inter-400.ttf", 400.0),
        ("Inter-500.ttf", 500.0),
        ("Inter-600.ttf", 600.0),
        ("Inter-700.ttf", 700.0),
    ] {
        let path = fonts_dir.join(file);
        reg.register_file(
            path,
            FontRegistrationMetadata {
                family: Some("Inter".to_string()),
                weight: Some(weight),
                style: Some(FontStyle::Normal),
                ..Default::default()
            },
        )
        .expect("load Inter font");
    }
    reg
}

fn is_uuid_like(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, &c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn is_generated_id(s: &str) -> bool {
    is_uuid_like(s)
        || s.starts_with("scene_")
        || s.starts_with("layer_")
        || s.starts_with("anim_")
        || s.starts_with("cue_")
        || s.starts_with("comp_")
        || s.starts_with("group_")
        || s.starts_with("mask_")
        || s.starts_with("detached-")
        || s.starts_with("copy-")
}

fn normalize_path_numbers(path: &str) -> String {
    path.split_whitespace()
        .map(|tok| {
            let (prefix, rest) = match tok.chars().next() {
                Some(c) if c.is_ascii_alphabetic() => (&tok[..1], &tok[1..]),
                _ => ("", tok),
            };
            if !rest.is_empty()
                && let Ok(n) = rest.parse::<f64>()
            {
                let rounded = (n * 1e9).round() / 1e9;
                let s = if (rounded - rounded.round()).abs() < 1e-9 {
                    format!("{}", rounded.round() as i64)
                } else {
                    format!("{rounded:.9}")
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_string()
                };
                return format!("{prefix}{s}");
            }
            tok.to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Replace dynamically generated IDs with deterministic placeholders `<gen-0>`, `<gen-1>`, ...
/// while preserving all internal cross-references (`parentId`, `componentSceneId`, override keys, etc.).
fn canonicalize_doc_ids(val: &mut Value) {
    fn collect_and_replace(
        val: &mut Value,
        map: &mut BTreeMap<String, String>,
        known_fixed: &BTreeSet<String>,
    ) {
        match val {
            Value::String(s) => {
                if !known_fixed.contains(s.as_str()) && is_generated_id(s) {
                    let next_idx = map.len();
                    let replacement = map
                        .entry(s.clone())
                        .or_insert_with(|| format!("<gen-{next_idx}>"))
                        .clone();
                    *s = replacement;
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    collect_and_replace(item, map, known_fixed);
                }
            }
            Value::Object(obj) => {
                let keys: Vec<String> = obj.keys().cloned().collect();
                let mut rebuilt = serde_json::Map::with_capacity(obj.len());
                for k in keys {
                    let mut v = obj.remove(&k).unwrap();
                    let new_k = if !known_fixed.contains(k.as_str()) && is_generated_id(&k) {
                        let next_idx = map.len();
                        map.entry(k)
                            .or_insert_with(|| format!("<gen-{next_idx}>"))
                            .clone()
                    } else {
                        k
                    };
                    if new_k == "path"
                        && let Value::String(ref mut p) = v
                    {
                        *p = normalize_path_numbers(p);
                    }
                    collect_and_replace(&mut v, map, known_fixed);
                    rebuilt.insert(new_k, v);
                }
                *obj = rebuilt;
            }
            _ => {}
        }
    }

    let mut map = BTreeMap::new();
    let known_fixed = BTreeSet::new();
    collect_and_replace(val, &mut map, &known_fixed);
}

fn run_ops_both(doc_json: Value, ops: Vec<Value>) -> (Value, Value) {
    let payload = json!({
        "doc": doc_json,
        "ops": ops,
    });

    let script = r#"
import fs from "node:fs";
import { loadBundledFonts } from "./backend/fonts.mjs";
import { parseDocument } from "./engine/model.js";
import { applyOperations } from "./engine/operations.js";

const input = JSON.parse(fs.readFileSync(0, "utf8"));
const fonts = await loadBundledFonts();
const doc = parseDocument(JSON.stringify(input.doc));
const result = applyOperations(doc, input.ops, { fonts });
console.log(JSON.stringify(result));
"#;

    let node_doc =
        eval_node_json_with_stdin(script, &payload).expect("Node applyOperations should succeed");

    let fonts = inter_registry();
    let rust_doc: Document = parse_document_value(doc_json).expect("Rust parse_document_value");
    let ctx = OperationContext {
        fonts: Some(&fonts),
        ..OperationContext::default()
    };
    let rust_res = apply_operations(&rust_doc, &ops, &ctx).expect("Rust apply_operations");
    let rust_val = serde_json::to_value(&rust_res.document).expect("serialize Rust doc");

    (node_doc, rust_val)
}

fn base_doc() -> Value {
    json!({
        "version": 6,
        "id": "doc_ops",
        "name": "Ops Parity",
        "scenes": [{
            "id": "sc1",
            "name": "Main",
            "width": 1920,
            "height": 1080,
            "duration": 5.0,
            "fps": 30,
            "background": "#101418",
            "layers": [
                {
                    "id": "r1",
                    "type": "rectangle",
                    "name": "Card A",
                    "x": 100,
                    "y": 120,
                    "width": 300,
                    "height": 180,
                    "fill": "#224466",
                    "radius": 16
                },
                {
                    "id": "r2",
                    "type": "rectangle",
                    "name": "Card B",
                    "x": 520,
                    "y": 240,
                    "width": 260,
                    "height": 140,
                    "fill": "#446688"
                },
                {
                    "id": "t1",
                    "type": "text",
                    "name": "Headline",
                    "text": "Hello Kino World",
                    "x": 100,
                    "y": 420,
                    "width": 600,
                    "height": 90,
                    "fontSize": 64,
                    "fill": "#ffffff"
                }
            ]
        }]
    })
}

#[test]
fn ops_catalog_all_55_types_parity() {
    let script = r#"
import { ENGINE_OPERATION_TYPES } from "./engine/operations.js";
console.log(JSON.stringify(Array.from(ENGINE_OPERATION_TYPES).sort()));
"#;
    let node_ops = eval_node_json(script).expect("Node ENGINE_OPERATION_TYPES");
    let mut rust_ops: Vec<&str> = ENGINE_OPERATION_TYPES.to_vec();
    rust_ops.sort_unstable();
    let rust_val = json!(rust_ops);

    assert_eq!(rust_ops.len(), 55, "expected 55 engine operation types");
    assert_json_approx_eq(&node_ops, &rust_val, 0.0, "ENGINE_OPERATION_TYPES")
        .expect("ENGINE_OPERATION_TYPES catalog parity");
}

#[test]
fn ops_layers_animations_style_and_shape_parity() {
    let ops = vec![
        json!({
            "type": "add_layer",
            "sceneId": "sc1",
            "layerType": "ellipse",
            "properties": {
                "id": "e1",
                "name": "Badge",
                "x": 900,
                "y": 150,
                "width": 120,
                "height": 120,
                "fill": "#ff5533"
            }
        }),
        json!({
            "type": "update_layer",
            "sceneId": "sc1",
            "layerId": "r1",
            "properties": {
                "x": 140,
                "opacity": 0.9,
                "rotation": 15
            }
        }),
        json!({
            "type": "add_animation",
            "sceneId": "sc1",
            "layerId": "r1",
            "animation": {
                "id": "a1",
                "kind": "custom",
                "name": "Fade In",
                "start": 0.0,
                "duration": 0.6,
                "easing": "smooth",
                "from": { "opacity": 0.0, "y": 160.0 },
                "to": { "opacity": 0.9, "y": 120.0 }
            }
        }),
        json!({
            "type": "add_animation",
            "sceneId": "sc1",
            "layerId": "r2",
            "animation": {
                "id": "a2",
                "kind": "in",
                "name": "Pop",
                "start": 0.2,
                "duration": 0.5,
                "easing": "ease-out",
                "from": { "scaleX": 0.5, "scaleY": 0.5 },
                "to": { "scaleX": 1.0, "scaleY": 1.0 }
            }
        }),
        json!({
            "type": "update_animation",
            "sceneId": "sc1",
            "layerId": "r1",
            "animationId": "a1",
            "properties": {
                "start": 0.25,
                "duration": 0.8
            }
        }),
        json!({
            "type": "delete_animation",
            "sceneId": "sc1",
            "layerId": "r2",
            "animationId": "a2"
        }),
        json!({
            "type": "style_text_range",
            "sceneId": "sc1",
            "layerId": "t1",
            "start": 6,
            "end": 10,
            "style": {
                "fill": "#ffcc00",
                "fontWeight": 700
            }
        }),
        json!({
            "type": "convert_to_shape",
            "sceneId": "sc1",
            "layerId": "e1"
        }),
        json!({
            "type": "delete_layer",
            "sceneId": "sc1",
            "layerId": "r2"
        }),
    ];

    let (mut node_doc, mut rust_doc) = run_ops_both(base_doc(), ops);
    canonicalize_doc_ids(&mut node_doc);
    canonicalize_doc_ids(&mut rust_doc);

    assert_json_approx_eq(&node_doc, &rust_doc, 1e-4, "ops_layers_anims_shape")
        .expect("layers/animations/style_text_range/convert_to_shape parity");
}

#[test]
fn ops_grouping_masking_order_and_align_parity() {
    let ops = vec![
        json!({
            "type": "group_layers",
            "sceneId": "sc1",
            "layerIds": ["r1", "r2"],
            "name": "Cards",
            "groupId": "grp1"
        }),
        json!({
            "type": "update_layer",
            "sceneId": "sc1",
            "layerId": "grp1",
            "properties": { "x": 180, "y": 160 }
        }),
        json!({
            "type": "ungroup_layer",
            "sceneId": "sc1",
            "layerId": "grp1"
        }),
        json!({
            "type": "align_layers",
            "sceneId": "sc1",
            "layerIds": ["r1", "r2"],
            "align": "top"
        }),
        json!({
            "type": "reorder_layer",
            "sceneId": "sc1",
            "layerId": "r1",
            "to": "front"
        }),
        json!({
            "type": "move_layers",
            "sceneId": "sc1",
            "layerIds": ["r2"],
            "position": "bottom"
        }),
        json!({
            "type": "create_mask",
            "sceneId": "sc1",
            "layerIds": ["r1", "r2"],
            "maskLayerId": "r2",
            "groupId": "mgrp1",
            "name": "Masked Card"
        }),
        json!({
            "type": "remove_mask",
            "sceneId": "sc1",
            "layerId": "mgrp1"
        }),
    ];

    let (mut node_doc, mut rust_doc) = run_ops_both(base_doc(), ops);
    canonicalize_doc_ids(&mut node_doc);
    canonicalize_doc_ids(&mut rust_doc);

    assert_json_approx_eq(&node_doc, &rust_doc, 1e-4, "ops_grouping_masking_align")
        .expect("grouping/masking/reorder/move/align parity");
}

#[test]
fn ops_components_duplicate_and_bulk_create_parity() {
    let ops = vec![
        json!({
            "type": "create_component_from_layers",
            "sceneId": "sc1",
            "layerIds": ["r1", "t1"],
            "name": "Hero Card",
            "componentSceneId": "comp_hero",
            "instanceId": "inst_1"
        }),
        json!({
            "type": "insert_component",
            "sceneId": "sc1",
            "componentSceneId": "comp_hero",
            "properties": {
                "id": "inst_2",
                "x": 960,
                "y": 120
            }
        }),
        json!({
            "type": "detach_component",
            "sceneId": "sc1",
            "layerId": "inst_2"
        }),
        json!({
            "type": "duplicate_scene",
            "sceneId": "sc1",
            "name": "Main Copy"
        }),
        json!({
            "type": "bulk_create",
            "sceneId": "sc1",
            "csv": "id,name,Card B.fill\nv1,Variant A,#aa3333\nv2,Variant B,#33aa55"
        }),
    ];

    let (mut node_doc, mut rust_doc) = run_ops_both(base_doc(), ops);
    canonicalize_doc_ids(&mut node_doc);
    canonicalize_doc_ids(&mut rust_doc);

    assert_json_approx_eq(&node_doc, &rust_doc, 1e-4, "ops_components_dup_bulk")
        .expect("components/duplicate_scene/bulk_create parity");
}

#[test]
fn ops_audio_and_captions_parity() {
    let doc_json = json!({
        "version": 6,
        "id": "doc_audio_ops",
        "name": "Audio Ops Parity",
        "scenes": [{
            "id": "sc1",
            "name": "Main",
            "width": 1920,
            "height": 1080,
            "duration": 6.0,
            "fps": 30,
            "background": "#0e1116",
            "layers": [
                {
                    "id": "clip1",
                    "type": "video",
                    "name": "Speaker",
                    "src": "/media/speaker.mp4",
                    "x": 0,
                    "y": 0,
                    "width": 1920,
                    "height": 1080,
                    "startTime": 0.0,
                    "endTime": 6.0,
                    "mediaStart": 0.0,
                    "mediaDuration": 6.0,
                    "volume": 1.0
                },
                {
                    "id": "song1",
                    "type": "audio",
                    "name": "Music Bed",
                    "src": "/media/music.mp3",
                    "startTime": 0.0,
                    "endTime": 6.0,
                    "mediaStart": 0.0,
                    "mediaDuration": 30.0,
                    "volume": 0.85
                }
            ]
        }]
    });

    let transcript = json!({
        "words": [
            { "text": "Hello", "start": 0.4, "end": 0.8, "p": 0.99 },
            { "text": "everyone,", "start": 0.85, "end": 1.35, "p": 0.98 },
            { "text": "check", "start": 2.0, "end": 2.35, "p": 0.99 },
            { "text": "this", "start": 2.4, "end": 2.75, "p": 0.99 },
            { "text": "out!", "start": 2.8, "end": 3.2, "p": 0.98 }
        ],
        "duration": 6.0,
        "language": "en"
    });

    let srt = "1\n00:00:00,400 --> 00:00:01,400\nHello everyone,\n\n2\n00:00:02,000 --> 00:00:03,200\ncheck this out!\n";

    let ops = vec![
        json!({
            "type": "set_cues",
            "sceneId": "sc1",
            "cues": [
                { "name": "intro", "time": 0.5, "kind": "marker" },
                { "name": "reveal", "time": 2.0, "kind": "accent" }
            ]
        }),
        json!({
            "type": "add_captions",
            "sceneId": "sc1",
            "text": srt,
            "look": "subtitle",
            "name": "Subs"
        }),
        json!({
            "type": "duck_audio",
            "sceneId": "sc1",
            "layerId": "song1",
            "under": ["clip1"],
            "to": 0.25,
            "fade": 0.2,
            "speech": { "clip1": transcript }
        }),
        json!({
            "type": "keep_line",
            "sceneId": "sc1",
            "layerId": "clip1",
            "line": "check this out",
            "subtitle": false,
            "duckId": "song1",
            "dip": 0.2,
            "transcript": transcript
        }),
    ];

    let (mut node_doc, mut rust_doc) = run_ops_both(doc_json, ops);
    canonicalize_doc_ids(&mut node_doc);
    canonicalize_doc_ids(&mut rust_doc);

    assert_json_approx_eq(&node_doc, &rust_doc, 1e-3, "ops_audio_and_captions")
        .expect("set_cues/add_captions/duck_audio/keep_line parity");
}

#[test]
fn ops_merge_documents_3way_parity() {
    let base = base_doc();

    // Branch A ("ours"): rename project, move r1.x, add layer l_ours, update t1.text
    let mut ours = base.clone();
    ours["name"] = json!("Ops Parity (Ours)");
    ours["scenes"][0]["layers"][0]["x"] = json!(150);
    ours["scenes"][0]["layers"][2]["text"] = json!("Ours Headline");
    ours["scenes"][0]["layers"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id": "l_ours",
            "type": "rectangle",
            "name": "Ours Box",
            "x": 20,
            "y": 20,
            "width": 100,
            "height": 100
        }));

    // Branch B ("theirs"): change r1.y (non-conflicting), change t1.text (conflicting!), delete r2, add l_theirs
    let mut theirs = base.clone();
    theirs["scenes"][0]["layers"][0]["y"] = json!(220);
    theirs["scenes"][0]["layers"][2]["text"] = json!("Theirs Headline");
    theirs["scenes"][0]["layers"]
        .as_array_mut()
        .unwrap()
        .remove(1); // remove r2
    theirs["scenes"][0]["layers"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id": "l_theirs",
            "type": "ellipse",
            "name": "Theirs Dot",
            "x": 400,
            "y": 400,
            "width": 80,
            "height": 80
        }));

    let payload = json!({
        "base": base,
        "ours": ours,
        "theirs": theirs,
    });

    let script = r#"
import fs from "node:fs";
import { parseDocument } from "./engine/model.js";
import { mergeDocuments } from "./engine/documentMerge.js";

const input = JSON.parse(fs.readFileSync(0, "utf8"));
const base = parseDocument(JSON.stringify(input.base));
const ours = parseDocument(JSON.stringify(input.ours));
const theirs = parseDocument(JSON.stringify(input.theirs));
const res = mergeDocuments(base, ours, theirs);
console.log(JSON.stringify(res));
"#;

    let node_res =
        eval_node_json_with_stdin(script, &payload).expect("Node mergeDocuments should succeed");

    let base_doc: Document = parse_document_value(base).expect("parse base");
    let ours_doc: Document = parse_document_value(ours).expect("parse ours");
    let theirs_doc: Document = parse_document_value(theirs).expect("parse theirs");

    let rust_res =
        merge_documents(&base_doc, &ours_doc, &theirs_doc).expect("Rust merge_documents");
    let rust_val = json!({
        "document": serde_json::to_value(&rust_res.document).expect("serialize merged doc"),
        "conflicts": rust_res.conflicts,
    });

    assert_json_approx_eq(&node_res, &rust_val, 1e-6, "mergeDocuments")
        .expect("documentMerge.js vs kino_ops::merge_documents parity");
}
