//! Frozen-fixture parity tests for `kino-blocks` (moves catalog, recipes catalog, looks, deck).

use kino_blocks::{
    DealOptions, LOOK_NAMES, deal_deck, deal_seed, look_of, project_seed,
    scene::moves::{behavior_of, fields::SHEETS, sheet_named},
    scene::recipes::{RECIPES, describe, recipe_names},
};
use kino_parity::{assert_json_approx_eq, read_fixture_json};
use serde_json::{Value, json};

#[test]
fn every_move_of_the_original_has_a_sheet_and_a_behavior() {
    let fixture = read_fixture_json("blocks_parity.json");
    let expected = &fixture["moves_catalog"];
    let expected_canonical: Vec<String> = expected["canonical"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let mut rust_canonical: Vec<String> = SHEETS.iter().map(|m| m.name.clone()).collect();
    rust_canonical.sort();
    assert_eq!(expected_canonical, rust_canonical);
    for name in &rust_canonical {
        assert!(behavior_of(name).is_some(), "move {name} has no behavior");
    }
    for (alias, target) in expected["renamed"].as_object().unwrap() {
        let resolved = sheet_named(alias).map(|sheet| sheet.name.as_str());
        assert_eq!(resolved, target.as_str(), "renamed move {alias}");
    }
}

#[test]
fn blocks_recipes_catalog_parity() {
    let fixture = read_fixture_json("blocks_parity.json");
    let expected = &fixture["recipes_catalog"];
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
    assert_json_approx_eq(expected, &rust, 0.0, "recipes_catalog").expect("recipes catalog parity");
}

#[test]
fn blocks_looks_all_5_parity() {
    let fixture = read_fixture_json("blocks_parity.json");
    let expected = &fixture["looks"];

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

    assert_json_approx_eq(expected, &rust_out, 1e-6, "looks")
        .expect("looks parity against frozen fixture");
}

#[test]
fn blocks_deal_deck_parity() {
    let fixture = read_fixture_json("blocks_parity.json");
    let expected = &fixture["deal_deck"];

    assert_eq!(
        project_seed("demo-proj"),
        expected["projectSeedDemo"].as_u64().unwrap() as u32,
        "project_seed parity with frozen fixture"
    );
    assert_eq!(
        deal_seed("demo-proj", 0),
        expected["dealSeedDemo0"].as_u64().unwrap() as u32,
        "deal_seed round 0 parity"
    );
    assert_eq!(
        deal_seed("demo-proj", 1),
        expected["dealSeedDemo1"].as_u64().unwrap() as u32,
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
        expected["deck42"]["cards"].as_array().unwrap().len(),
        "deal_deck card count parity"
    );
}
