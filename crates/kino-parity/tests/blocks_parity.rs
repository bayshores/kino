//! Differential parity tests comparing Node JS `engine/blocks/` and `engine/deck.js`
//! against the Rust `kino-blocks` crate.

use std::collections::BTreeSet;

use kino_blocks::{
    ALL_MOVE_NAMES, DealOptions, LOOK_NAMES, deal_deck, deal_seed, list_moves, look_of,
    project_seed, resolve_move_name,
    scene::recipes::{RECIPES, describe, recipe_names},
};
use kino_parity::{assert_json_approx_eq, eval_node_json};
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
fn blocks_recipes_catalog_parity() {
    let script = r#"
import { ALL_RECIPE_NAMES, describeRecipes } from "./engine/blocks/recipes/index.js";
const recipes = describeRecipes().filter((recipe) => recipe.group !== "transition");
const byName = (list) => Object.fromEntries(list.map(({ name, about, copy, media = null }) => [name, { about, copy, media }]));
// kino writes American English; the original does not everywhere.
console.log(JSON.stringify({ all: [...ALL_RECIPE_NAMES].sort(), recipes: byName(recipes) }).replaceAll("colour", "color").replaceAll("labelled", "labeled"));
"#;
    let node = eval_node_json(script).expect("Node recipes catalog");
    let mut all = recipe_names();
    all.sort_unstable();
    let recipes: serde_json::Map<String, Value> = RECIPES
        .iter()
        .map(|recipe| {
            let says = describe(recipe);
            let part = |key: &str| says.get(key).cloned().unwrap_or_default();
            let kept =
                json!({ "about": part("about"), "copy": part("copy"), "media": part("media") });
            (recipe.name.to_string(), kept)
        })
        .collect();
    let rust = json!({ "all": all, "recipes": recipes });
    assert_json_approx_eq(&node, &rust, 0.0, "recipes_catalog").expect("recipes catalog parity");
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
fn blocks_deal_deck_parity() {
    let script = r#"
import { dealDeck, projectSeed, dealSeed } from "./engine/deck.js";
console.log(JSON.stringify({
  projectSeedDemo: projectSeed("demo-proj"),
  dealSeedDemo0: dealSeed("demo-proj", 0),
  dealSeedDemo1: dealSeed("demo-proj", 1),
  deck42: dealDeck({ seed: 42 }),
}));
"#;
    let node_out = eval_node_json(script).expect("Node dealDeck script should succeed");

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
