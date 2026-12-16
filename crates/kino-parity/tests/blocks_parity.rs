//! Differential parity tests comparing Node JS `engine/blocks/` and `engine/deck.js`
//! against the Rust `kino-blocks` crate.

use std::collections::{BTreeMap, BTreeSet};

use kino_blocks::{
    ALL_MOVE_NAMES, ALL_RECIPE_NAMES, BEAT_RECIPE_NAMES, BeatInput, CompositionInput, DealOptions,
    LOOK_NAMES, TRANSITION_NAMES, compose, deal_deck, deal_seed, list_moves, list_recipes, look_of,
    project_seed, resolve_move_name,
};
use kino_ops::{OperationContext, apply_operations};
use kino_parity::{assert_json_approx_eq, eval_node_json, eval_node_json_with_stdin};
use kino_schema::create_document;
use serde_json::{Value, json};

#[test]
fn blocks_moves_catalog_all_64_parity() {
    let script = r#"
import { MOVE_NAMES, RENAMED_MOVES } from "./engine/blocks/moves/index.js";
console.log(JSON.stringify({
  canonical: [...MOVE_NAMES].sort(),
  renamed: RENAMED_MOVES,
}));
"#;

    let node_out = eval_node_json(script).expect("Node moves catalog");
    let node_canonical: Vec<String> = node_out["canonical"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let renamed = node_out["renamed"].as_object().unwrap();

    // Rust canonical moves (from list_moves) + ALL_MOVE_NAMES (64 resolved including renamed aliases).
    let mut rust_canonical: Vec<String> = list_moves().iter().map(|m| m.name.to_string()).collect();
    rust_canonical.sort();

    assert_eq!(
        node_canonical,
        rust_canonical,
        "canonical moves catalog mismatch between Node MOVE_NAMES ({}) and Rust list_moves ({})",
        node_canonical.len(),
        rust_canonical.len()
    );

    let mut expected_all: BTreeSet<String> = node_canonical.iter().cloned().collect();
    for (alias, target) in renamed {
        expected_all.insert(alias.clone());
        let resolved = resolve_move_name(alias);
        assert_eq!(
            resolved,
            target.as_str(),
            "renamed move alias `{alias}` should resolve to `{}`",
            target
        );
    }

    let rust_all: BTreeSet<String> = ALL_MOVE_NAMES.iter().map(|s| s.to_string()).collect();
    assert_eq!(
        expected_all.len(),
        64,
        "expected 64 total resolved move names"
    );
    assert_eq!(
        expected_all, rust_all,
        "ALL_MOVE_NAMES must match Node MOVE_NAMES union RENAMED_MOVES"
    );
}

#[test]
fn blocks_recipes_catalog_all_27_parity() {
    let script = r#"
import { RECIPE_NAMES, TRANSITION_NAMES, ALL_RECIPE_NAMES } from "./engine/blocks/recipes/index.js";
console.log(JSON.stringify({
  beats: [...RECIPE_NAMES].sort(),
  transitions: [...TRANSITION_NAMES].sort(),
  all: [...ALL_RECIPE_NAMES].sort(),
}));
"#;

    let node_out = eval_node_json(script).expect("Node recipes catalog");

    let mut rust_beats: Vec<&str> = BEAT_RECIPE_NAMES.to_vec();
    rust_beats.sort_unstable();
    let mut rust_transitions: Vec<&str> = TRANSITION_NAMES.to_vec();
    rust_transitions.sort_unstable();
    let mut rust_all: Vec<&str> = ALL_RECIPE_NAMES.to_vec();
    rust_all.sort_unstable();

    assert_eq!(list_recipes().len(), 27, "expected 27 total recipes");
    let rust_out = json!({
        "beats": rust_beats,
        "transitions": rust_transitions,
        "all": rust_all,
    });

    assert_json_approx_eq(&node_out, &rust_out, 0.0, "recipes_catalog")
        .expect("recipes catalog parity");
}

#[test]
fn blocks_looks_all_5_parity() {
    let script = r#"
import { LOOK_NAMES, lookOf } from "./engine/blocks/looks.js";
const looks = LOOK_NAMES.map((name) => {
  const l = lookOf(name);
  return {
    name: l.name,
    feel: l.feel,
    tracking: l.tracking,
    bg: l.colors.bg.toLowerCase(),
    surface: l.colors.surface.toLowerCase(),
    text: l.colors.text.toLowerCase(),
    accent: l.colors.accent.toLowerCase(),
    accent2: l.colors.accent2.toLowerCase(),
    displayFamily: l.fonts.display.family,
    displayWeight: l.fonts.display.weight,
    bodyFamily: l.fonts.body.family,
    bodyWeight: l.fonts.body.weight,
    displaySize: l.type.display,
    h1Size: l.type.h1,
    bodySize: l.type.body,
    captionSize: l.type.caption,
  };
});
console.log(JSON.stringify({
  names: LOOK_NAMES,
  looks,
}));
"#;

    let node_out = eval_node_json(script).expect("Node looks parity");

    let rust_looks: Vec<Value> = LOOK_NAMES
        .iter()
        .map(|name| {
            let l = look_of(Some(name)).expect("rust look_of");
            assert!(
                !l.eyebrow_labels,
                "look `{name}` must never enable retired eyebrow labels"
            );
            json!({
                "name": l.name,
                "feel": l.motion.feel,
                "tracking": l.typography.tracking,
                "bg": l.palette.bg.to_lowercase(),
                "surface": l.palette.surface.to_lowercase(),
                "text": l.palette.text.to_lowercase(),
                "accent": l.palette.accent.to_lowercase(),
                "accent2": l.palette.accent2.to_lowercase(),
                "displayFamily": l.typography.display_family,
                "displayWeight": l.typography.display_weight,
                "bodyFamily": l.typography.body_family,
                "bodyWeight": l.typography.body_weight,
                "displaySize": l.typography.display_size,
                "h1Size": l.typography.headline_size,
                "bodySize": l.typography.body_size,
                "captionSize": l.typography.caption_size,
            })
        })
        .collect();

    let rust_out = json!({
        "names": LOOK_NAMES,
        "looks": rust_looks,
    });

    assert_json_approx_eq(&node_out, &rust_out, 1e-6, "looks")
        .expect("looks.js vs kino_blocks::looks parity");
}

#[test]
fn blocks_compose_and_deal_deck_parity() {
    // 1. Cross-check compose on Node (`composeScene`) vs Rust (`compose`) for a multi-beat scene.
    let beats_spec = json!([
        {
            "recipe": "headline-reveal",
            "dur": 3.0,
            "copy": { "text": "Launch Faster", "sub": "Motion by agents" }
        },
        {
            "recipe": "number-counter",
            "dur": 3.2,
            "transition": "push",
            "copy": { "value": 99, "suffix": "%", "label": "Faster delivery" }
        },
        {
            "recipe": "cta-end",
            "dur": 3.2,
            "transition": "cut-on-motion",
            "copy": { "text": "Try Kino Today" }
        }
    ]);

    let node_compose_script = r#"
import fs from "node:fs";
import { loadBundledFonts } from "./backend/fonts.mjs";
import { composeScene } from "./engine/blocks/compose.js";
import { dealDeck, projectSeed, dealSeed } from "./engine/deck.js";

const input = JSON.parse(fs.readFileSync(0, "utf8"));
const fonts = await loadBundledFonts();
const composed = composeScene({
  format: "16:9",
  look: "crisp",
  seed: 7,
  beats: input.beats,
}, { fonts });

console.log(JSON.stringify({
  sceneWidth: composed.frame.width,
  sceneHeight: composed.frame.height,
  beatCount: composed.beats.length,
  layerCount: composed.layers.length,
  duration: composed.duration,
  projectSeedDemo: projectSeed("demo-proj"),
  dealSeedDemo0: dealSeed("demo-proj", 0),
  dealSeedDemo1: dealSeed("demo-proj", 1),
  deck42: dealDeck({ seed: 42 }),
  deck42Again: dealDeck({ seed: 42 }),
}));
"#;

    let node_out = eval_node_json_with_stdin(node_compose_script, &json!({ "beats": beats_spec }))
        .expect("Node compose + dealDeck script should succeed");

    // Verify Rust compose produces valid operations that apply cleanly via kino_ops and match format/beats.
    let mut b1_params = BTreeMap::new();
    b1_params.insert("headline".to_string(), json!("Launch Faster"));
    b1_params.insert("subhead".to_string(), json!("Motion by agents"));

    let mut b2_params = BTreeMap::new();
    b2_params.insert("value".to_string(), json!("99%"));
    b2_params.insert("label".to_string(), json!("Faster delivery"));

    let mut b3_params = BTreeMap::new();
    b3_params.insert("headline".to_string(), json!("Try Kino Today"));
    b3_params.insert("cta".to_string(), json!("kino.dev"));

    let comp_input = CompositionInput {
        scene_id: Some("sc_compose".to_string()),
        name: Some("Launch Promo".to_string()),
        format: Some("16:9".to_string()),
        look: Some("crisp".to_string()),
        video_format: None,
        seed: Some(7),
        brand: None,
        backdrop: Some(true),
        default_transition: None,
        beats: vec![
            BeatInput {
                recipe: "headline-reveal".to_string(),
                slot: None,
                duration: Some(3.0),
                transition: None,
                params: b1_params,
            },
            BeatInput {
                recipe: "number-counter".to_string(),
                slot: None,
                duration: Some(3.2),
                transition: Some("push".to_string()),
                params: b2_params,
            },
            BeatInput {
                recipe: "cta-end".to_string(),
                slot: None,
                duration: Some(3.2),
                transition: Some("cut-on-motion".to_string()),
                params: b3_params,
            },
        ],
    };

    let rust_comp = compose(&comp_input).expect("rust compose");
    assert_eq!(
        rust_comp.format.width,
        node_out["sceneWidth"].as_u64().unwrap() as u32
    );
    assert_eq!(
        rust_comp.format.height,
        node_out["sceneHeight"].as_u64().unwrap() as u32
    );
    assert_eq!(
        rust_comp.beats.len(),
        node_out["beatCount"].as_u64().unwrap() as usize
    );
    assert!(rust_comp.duration > 0.0);
    assert!(!rust_comp.operations.is_empty());

    // Apply Rust compose operations through kino_ops::apply_operations to prove full validity.
    let mut doc = create_document();
    doc.scenes[0].id = "sc_compose".to_string();
    let applied = apply_operations(&doc, &rust_comp.operations, &OperationContext::default())
        .expect("compose operations apply cleanly");
    assert!(!applied.document.scenes[0].layers.is_empty());

    // Cross-check deterministic deck seeds and dealing parity.
    assert_eq!(
        project_seed("demo-proj"),
        node_out["projectSeedDemo"].as_u64().unwrap() as u32,
        "project_seed parity with Node engine/deck.js"
    );
    assert_eq!(
        deal_seed("demo-proj", 0),
        node_out["dealSeedDemo0"].as_u64().unwrap() as u32,
        "deal_seed round 0 parity"
    );
    assert_eq!(
        deal_seed("demo-proj", 1),
        node_out["dealSeedDemo1"].as_u64().unwrap() as u32,
        "deal_seed round 1 parity"
    );

    let deck_a = deal_deck(&DealOptions {
        seed: 42,
        count: 5,
        ..DealOptions::default()
    });
    let deck_b = deal_deck(&DealOptions {
        seed: 42,
        count: 5,
        ..DealOptions::default()
    });
    assert_eq!(
        deck_a, deck_b,
        "deal_deck must be deterministic for same seed"
    );
    assert_eq!(
        deck_a.cards.len(),
        node_out["deck42"]["cards"].as_array().unwrap().len(),
        "deal_deck card count parity"
    );
}
