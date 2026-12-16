#![recursion_limit = "256"]

use kino_parity::{assert_json_approx_eq, eval_node_json, eval_node_json_with_stdin};
use kino_schema::{migrate_document_value, parse_document, serialize_document};
use serde_json::{Value, json};

fn node_parse_documents(docs: &[Value]) -> Vec<Value> {
    let script = r#"
import fs from "node:fs";
import { parseDocument } from "./engine/model.js";
const input = JSON.parse(fs.readFileSync(0, "utf8"));
const results = input.map((doc) => parseDocument(JSON.stringify(doc)));
console.log(JSON.stringify(results));
"#;
    let out = eval_node_json_with_stdin(script, &Value::Array(docs.to_vec()))
        .expect("Node parseDocument batch should succeed");
    out.as_array().expect("Node output should be array").clone()
}

fn node_migrate_documents(docs: &[Value]) -> Vec<Value> {
    let script = r#"
import fs from "node:fs";
import { migrateDocument } from "./engine/documentMigration.js";
const input = JSON.parse(fs.readFileSync(0, "utf8"));
const results = input.map((doc) => migrateDocument(doc));
console.log(JSON.stringify(results));
"#;
    let out = eval_node_json_with_stdin(script, &Value::Array(docs.to_vec()))
        .expect("Node migrateDocument batch should succeed");
    out.as_array().expect("Node output should be array").clone()
}

fn build_version_fixtures() -> Vec<(&'static str, Value)> {
    vec![
        (
            "v1_letter_spacing_and_transparent_bg",
            json!({
                "version": 1,
                "id": "doc_v1",
                "name": "V1 Fixture",
                "scenes": [{
                    "id": "sc_v1",
                    "name": "Scene 1",
                    "width": 1920,
                    "height": 1080,
                    "duration": 5,
                    "background": "#00000000",
                    "layers": [
                        {
                            "id": "txt_1",
                            "type": "text",
                            "name": "Headline",
                            "x": 100,
                            "y": 200,
                            "width": 600,
                            "height": 120,
                            "text": "Hello v1",
                            "fontSize": 60,
                            "letterSpacing": 6
                        },
                        {
                            "id": "txt_default_fs",
                            "type": "text",
                            "name": "Default FS",
                            "x": 100,
                            "y": 360,
                            "width": 400,
                            "height": 80,
                            "text": "Default font size",
                            "letterSpacing": 4.8
                        },
                        {
                            "id": "grp_1",
                            "type": "group",
                            "name": "Legacy Group",
                            "x": 0,
                            "y": 0,
                            "width": 300,
                            "height": 300,
                            "fill": "#ff0000",
                            "stroke": "#00ff00",
                            "strokeWidth": 4,
                            "radius": 12
                        },
                        {
                            "id": "img_1",
                            "type": "image",
                            "name": "Legacy Photo",
                            "x": 50,
                            "y": 50,
                            "width": 200,
                            "height": 200,
                            "src": "photo.png",
                            "stroke": "#ffffff",
                            "strokeWidth": 3,
                            "radius": 8
                        }
                    ]
                }]
            }),
        ),
        (
            "v2_hex_alpha_zero_short_and_long",
            json!({
                "version": 2,
                "id": "doc_v2",
                "name": "V2 Fixture",
                "scenes": [
                    {
                        "id": "sc_v2a",
                        "name": "Long transparent",
                        "width": 1280,
                        "height": 720,
                        "duration": 3,
                        "background": "#11223300",
                        "layers": []
                    },
                    {
                        "id": "sc_v2b",
                        "name": "Short transparent",
                        "width": 1280,
                        "height": 720,
                        "duration": 3,
                        "background": "#abc0",
                        "layers": []
                    },
                    {
                        "id": "sc_v2c",
                        "name": "Opaque bg",
                        "width": 1280,
                        "height": 720,
                        "duration": 3,
                        "background": "#123456",
                        "layers": []
                    }
                ]
            }),
        ),
        (
            "v3_inactive_box_styles_and_component_legacy_overrides",
            json!({
                "version": 3,
                "id": "doc_v3",
                "name": "V3 Fixture",
                "scenes": [
                    {
                        "id": "comp_src",
                        "name": "Card Component",
                        "width": 400,
                        "height": 240,
                        "duration": 4,
                        "isComponent": true,
                        "background": "#101010",
                        "backgroundEnabled": true,
                        "backgroundAnimations": [],
                        "layers": [
                            {
                                "id": "comp_grp",
                                "type": "group",
                                "name": "Container",
                                "x": 0,
                                "y": 0,
                                "width": 400,
                                "height": 240
                            },
                            {
                                "id": "comp_vid",
                                "type": "video",
                                "name": "Clip",
                                "x": 20,
                                "y": 20,
                                "width": 360,
                                "height": 200,
                                "src": "clip.mp4",
                                "mediaDuration": 8
                            }
                        ]
                    },
                    {
                        "id": "sc_main",
                        "name": "Main",
                        "width": 1920,
                        "height": 1080,
                        "duration": 6,
                        "background": "#000000",
                        "backgroundEnabled": true,
                        "backgroundAnimations": [],
                        "layers": [
                            {
                                "id": "inst_1",
                                "type": "component",
                                "name": "Card Instance",
                                "x": 100,
                                "y": 100,
                                "width": 400,
                                "height": 240,
                                "componentSceneId": "comp_src",
                                "componentOverrides": {
                                    "comp_grp": { "fill": "#ff00aa", "opacity": 0.8 },
                                    "comp_vid": { "radius": 16, "opacity": 0.9 }
                                }
                            }
                        ]
                    }
                ]
            }),
        ),
        (
            "v4_media_freeze_and_video_props",
            json!({
                "version": 4,
                "id": "doc_v4",
                "name": "V4 Fixture",
                "scenes": [{
                    "id": "sc_v4",
                    "name": "Video Scene",
                    "width": 1920,
                    "height": 1080,
                    "duration": 8,
                    "background": "#0a0a0a",
                    "backgroundEnabled": true,
                    "backgroundAnimations": [],
                    "layers": [
                        {
                            "id": "vid_freeze",
                            "type": "video",
                            "name": "Frozen Clip",
                            "x": 0,
                            "y": 0,
                            "width": 1920,
                            "height": 1080,
                            "src": "demo.mp4",
                            "mediaSourceDuration": 12,
                            "mediaStart": 1.5,
                            "mediaSpeed": 1.25,
                            "mediaFreeze": "first"
                        },
                        {
                            "id": "vid_default_freeze",
                            "type": "video",
                            "name": "Default Freeze Clip",
                            "x": 0,
                            "y": 0,
                            "width": 640,
                            "height": 360,
                            "src": "demo2.mp4",
                            "mediaSourceDuration": 10
                        },
                        {
                            "id": "vid_null_freeze",
                            "type": "video",
                            "name": "Null Freeze Clip",
                            "x": 0,
                            "y": 0,
                            "width": 640,
                            "height": 360,
                            "src": "demo3.mp4",
                            "mediaSourceDuration": 10,
                            "mediaFreeze": null
                        }
                    ]
                }]
            }),
        ),
        (
            "v5_composed_animation_group",
            json!({
                "version": 5,
                "id": "doc_v5",
                "name": "V5 Fixture",
                "scenes": [{
                    "id": "sc_v5",
                    "name": "Composed Scene",
                    "width": 1920,
                    "height": 1080,
                    "duration": 4,
                    "background": "#111111",
                    "backgroundEnabled": true,
                    "backgroundAnimations": [],
                    "layers": [
                        {
                            "id": "box_1",
                            "type": "rectangle",
                            "name": "Card",
                            "x": 200,
                            "y": 200,
                            "width": 300,
                            "height": 200,
                            "fill": "#3b82f6",
                            "animations": [
                                {
                                    "id": "anim_grp",
                                    "name": "Entrance",
                                    "kind": "composed",
                                    "start": 0.2,
                                    "animations": [
                                        {
                                            "id": "anim_fade",
                                            "kind": "in",
                                            "name": "Fade",
                                            "start": 0.0,
                                            "duration": 0.5,
                                            "easing": "smooth",
                                            "from": { "opacity": 0 },
                                            "to": { "opacity": 1 }
                                        }
                                    ]
                                }
                            ]
                        }
                    ]
                }]
            }),
        ),
        (
            "v6_modern_with_effects_and_freeze",
            json!({
                "version": 6,
                "id": "doc_v6",
                "name": "V6 Fixture",
                "fps": 29.97,
                "scenes": [{
                    "id": "sc_v6",
                    "name": "Modern Scene",
                    "width": 1920,
                    "height": 1080,
                    "duration": 5,
                    "background": "#0f172a",
                    "backgroundEnabled": true,
                    "backgroundAnimations": [],
                    "layers": [
                        {
                            "id": "rect_fx",
                            "type": "rectangle",
                            "name": "FX Rect",
                            "x": 100,
                            "y": 100,
                            "width": 400,
                            "height": 300,
                            "fill": "#f43f5e",
                            "radius": 24,
                            "animations": [
                                {
                                    "id": "fx_1",
                                    "name": "Glow",
                                    "kind": "effect",
                                    "effect": "glow",
                                    "start": 0.0,
                                    "duration": 2.0,
                                    "to": { "radius": 18, "strength": 0.8 }
                                }
                            ]
                        },
                        {
                            "id": "vid_v6",
                            "type": "video",
                            "name": "Clip V6",
                            "x": 600,
                            "y": 100,
                            "width": 640,
                            "height": 360,
                            "src": "v6.mp4",
                            "mediaSourceDuration": 10,
                            "mediaFreeze": "last"
                        }
                    ]
                }]
            }),
        ),
    ]
}

#[test]
fn schema_migrate_and_parse_v1_through_v6_parity() {
    let fixtures = build_version_fixtures();
    let raw_docs: Vec<Value> = fixtures.iter().map(|(_, v)| v.clone()).collect();

    let node_migrated = node_migrate_documents(&raw_docs);
    let node_parsed = node_parse_documents(&raw_docs);

    let mut failures = Vec::new();
    for (idx, (name, raw)) in fixtures.iter().enumerate() {
        // 1. Direct migrateDocument parity
        let rust_mig = migrate_document_value(raw.clone());
        if let Err(err) = assert_json_approx_eq(
            &node_migrated[idx],
            &rust_mig,
            1e-9,
            &format!("migrate[{name}]"),
        ) {
            failures.push(err);
        }

        // 2. Full parseDocument parity
        let raw_str = serde_json::to_string(raw).unwrap();
        match parse_document(&raw_str) {
            Ok(rust_doc) => {
                let rust_val: Value = serde_json::to_value(&rust_doc).unwrap();
                if let Err(err) = assert_json_approx_eq(
                    &node_parsed[idx],
                    &rust_val,
                    1e-9,
                    &format!("parse[{name}]"),
                ) {
                    failures.push(err);
                }

                // 3. Lossless JSON round-trip
                let round_str =
                    serialize_document(&rust_doc).expect("serialize_document should succeed");
                let reparsed =
                    parse_document(&round_str).expect("re-parsing serialized doc should succeed");
                let reparsed_val: Value = serde_json::to_value(&reparsed).unwrap();
                if let Err(err) = assert_json_approx_eq(
                    &rust_val,
                    &reparsed_val,
                    1e-9,
                    &format!("roundtrip[{name}]"),
                ) {
                    failures.push(err);
                }
            }
            Err(err) => {
                failures.push(format!("parse[{name}]: Rust parse_document failed: {err}"));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "Schema v1..v6 parity failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn schema_all_golden_scenes_parity_and_roundtrip() {
    let script = r#"
import { scenes } from "./tests/golden/scenes.mjs";
import { parseDocument } from "./engine/model.js";
const out = scenes
  .filter((s) => s.document && typeof s.document === "object")
  .map((s) => ({
    name: s.name,
    raw: s.document,
    parsed: parseDocument(JSON.stringify(s.document)),
  }));
console.log(JSON.stringify(out));
"#;
    let node_out = eval_node_json(script).expect("Node golden scenes parse should succeed");
    let entries = node_out
        .as_array()
        .expect("expected array of golden scenes");
    assert!(
        entries.len() >= 38,
        "expected at least 38 golden scenes, got {}",
        entries.len()
    );

    let mut failures = Vec::new();
    for entry in entries {
        let name = entry["name"].as_str().unwrap_or("<unnamed>");
        let raw = &entry["raw"];
        let expected = &entry["parsed"];
        let raw_str = serde_json::to_string(raw).unwrap();

        match parse_document(&raw_str) {
            Ok(rust_doc) => {
                let rust_val: Value = serde_json::to_value(&rust_doc).unwrap();
                if let Err(err) =
                    assert_json_approx_eq(expected, &rust_val, 1e-9, &format!("golden[{name}]"))
                {
                    failures.push(err);
                }

                // Lossless JSON round-trip
                let round_str = serialize_document(&rust_doc).expect("serialize_document");
                match parse_document(&round_str) {
                    Ok(reparsed) => {
                        let reparsed_val: Value = serde_json::to_value(&reparsed).unwrap();
                        if let Err(err) = assert_json_approx_eq(
                            &rust_val,
                            &reparsed_val,
                            1e-9,
                            &format!("golden_roundtrip[{name}]"),
                        ) {
                            failures.push(err);
                        }
                    }
                    Err(err) => {
                        failures.push(format!("golden_roundtrip[{name}]: reparse error: {err}"));
                    }
                }
            }
            Err(err) => {
                failures.push(format!("golden[{name}]: Rust parse_document failed: {err}"));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "Golden scene schema parity failures ({} / {}):\n{}",
        failures.len(),
        entries.len(),
        failures.join("\n")
    );
}

#[test]
fn schema_edge_cases_parity() {
    let fixtures: Vec<(&str, Value)> = vec![
        (
            "fps_ntsc_29_97",
            json!({
                "version": 6,
                "id": "doc_fps_ntsc",
                "name": "NTSC FPS",
                "fps": 29.97,
                "scenes": [{
                    "id": "sc1",
                    "name": "S1",
                    "width": 1920,
                    "height": 1080,
                    "duration": 2,
                    "background": "#000000",
                    "backgroundEnabled": true,
                    "backgroundAnimations": [],
                    "layers": []
                }]
            }),
        ),
        (
            "text_change_and_counter_and_ranges",
            json!({
                "version": 6,
                "id": "doc_txt_ops",
                "name": "Text Ops",
                "scenes": [{
                    "id": "sc_txt",
                    "name": "Text Scene",
                    "width": 1920,
                    "height": 1080,
                    "duration": 6,
                    "background": "#101820",
                    "backgroundEnabled": true,
                    "backgroundAnimations": [
                        {
                            "id": "bg_anim_1",
                            "kind": "custom",
                            "name": "BG Fade",
                            "start": 0.0,
                            "duration": 2.0,
                            "easing": "smooth",
                            "from": { "fill": "#101820" },
                            "to": { "fill": "#203040" }
                        }
                    ],
                    "layers": [
                        {
                            "id": "txt_chg",
                            "type": "text",
                            "name": "Morph Title",
                            "x": 100,
                            "y": 100,
                            "width": 800,
                            "height": 120,
                            "text": "Hello World",
                            "fontSize": 64,
                            "textStyleRanges": [
                                { "start": 0, "end": 5, "style": { "fontWeight": 700, "fill": "#ff4444" } }
                            ],
                            "animations": [
                                {
                                    "id": "chg_1",
                                    "kind": "change-text",
                                    "name": "Swap",
                                    "start": 1.0,
                                    "text": "Goodbye Moon",
                                    "out": { "preset": "fade-out", "duration": 0.25 },
                                    "in": { "preset": "fade-in", "duration": 0.3 }
                                }
                            ]
                        },
                        {
                            "id": "txt_cnt",
                            "type": "text",
                            "name": "Score",
                            "x": 100,
                            "y": 300,
                            "width": 400,
                            "height": 100,
                            "text": "$0.00",
                            "fontSize": 48,
                            "animations": [
                                {
                                    "id": "cnt_1",
                                    "kind": "counter",
                                    "name": "Count Up",
                                    "start": 0.5,
                                    "duration": 2.0,
                                    "easing": "expo-out",
                                    "from": 0,
                                    "to": 100,
                                    "step": 1
                                }
                            ]
                        }
                    ]
                }]
            }),
        ),
        (
            "gradients_shadows_and_sources",
            json!({
                "version": 6,
                "id": "doc_paint_src",
                "name": "Paint And Sources",
                "sources": [
                    { "name": "  Brief  ", "text": "Launch video notes" },
                    { "name": "brief", "text": "Duplicate should drop" },
                    { "name": "Empty", "text": "   " }
                ],
                "scenes": [{
                    "id": "sc_p",
                    "name": "Paint",
                    "width": 1080,
                    "height": 1080,
                    "duration": 3,
                    "background": {
                        "type": "linear",
                        "angle": 45,
                        "stops": [
                            { "offset": 0, "color": "#0f172a" },
                            { "offset": 1, "color": "#1e293b" }
                        ]
                    },
                    "backgroundEnabled": true,
                    "backgroundAnimations": [],
                    "layers": [{
                        "id": "card_1",
                        "type": "rectangle",
                        "name": "Gradient Card",
                        "x": 140,
                        "y": 140,
                        "width": 800,
                        "height": 800,
                        "radius": 32,
                        "fill": {
                            "type": "radial",
                            "stops": [
                                { "offset": 0, "color": "#6366f1" },
                                { "offset": 1, "color": "#a855f7" }
                            ]
                        },
                        "stroke": "#ffffff",
                        "strokeWidth": 3,
                        "shadow": {
                            "x": 0,
                            "y": 16,
                            "blur": 32,
                            "color": "#00000080"
                        }
                    }]
                }]
            }),
        ),
    ];

    let raw_docs: Vec<Value> = fixtures.iter().map(|(_, v)| v.clone()).collect();
    let node_parsed = node_parse_documents(&raw_docs);

    let mut failures = Vec::new();
    for (idx, (name, raw)) in fixtures.iter().enumerate() {
        let raw_str = serde_json::to_string(raw).unwrap();
        match parse_document(&raw_str) {
            Ok(rust_doc) => {
                let rust_val: Value = serde_json::to_value(&rust_doc).unwrap();
                if let Err(err) = assert_json_approx_eq(
                    &node_parsed[idx],
                    &rust_val,
                    1e-9,
                    &format!("edge[{name}]"),
                ) {
                    failures.push(err);
                }
            }
            Err(err) => {
                failures.push(format!("edge[{name}]: Rust parse_document failed: {err}"));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "Schema edge-case parity failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}
