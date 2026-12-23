//! The scene recipes, grouped as in `library`: 8 promo, 5 vertical, 6 explainer, 5 kinetic.
pub(crate) mod common;
pub(crate) mod explainer;
pub(crate) mod kinetic;
pub(crate) mod promo;
pub(crate) mod vertical;

use super::runner::{CopyKind, Definition, MediaUse};
use super::transitions::LEGACY_TRANSITIONS;
use super::values::{Fields, Object, object};
use crate::BlocksError;
use serde_json::{Value, json};

/// Every recipe, in the order `library` lists them.
pub static RECIPES: [&Definition; 24] = [
    &promo::LOGO_STING,
    &promo::HEADLINE_REVEAL,
    &promo::DEVICE_SLIDE,
    &promo::FEATURE_CALLOUT,
    &promo::SCREEN_DETAIL,
    &promo::CALLOUT,
    &promo::PRICE_POP,
    &promo::CTA_END,
    &vertical::HOOK_SLAM,
    &vertical::CAPTION_POP,
    &vertical::TIP_CARD,
    &vertical::PROGRESS_BAR,
    &vertical::FOLLOW_CTA,
    &explainer::STEP_LIST,
    &explainer::DIAGRAM_BUILD,
    &explainer::CONNECTOR_DRAW,
    &explainer::BAR_CHART_GROW,
    &explainer::LINE_CHART_DRAW,
    &explainer::NUMBER_COUNTER,
    &kinetic::LOGO_BUILD,
    &kinetic::WORDMARK_TYPE,
    &kinetic::WORD_STACK,
    &kinetic::SPLIT_REVEAL,
    &kinetic::TITLE_TYPE,
];

/// The recipe called `name`; the error lists near names.
pub fn recipe_of(name: &str) -> Result<&'static Definition, BlocksError> {
    if let Some(found) = RECIPES.iter().find(|recipe| recipe.name == name) {
        return Ok(found);
    }
    let text = name.to_lowercase();
    let first = |name: &str| name.split('-').next().unwrap_or_default().to_string();
    let all = recipe_names();
    let mut near: Vec<&str> = all
        .iter()
        .copied()
        .filter(|other| {
            other.contains(&text) || text.contains(other) || first(other) == first(&text)
        })
        .collect();
    near.truncate(3);
    let near = if near.is_empty() {
        String::new()
    } else {
        format!(" Did you mean {}?", near.join(", "))
    };
    Err(BlocksError::Recipe(format!(
        "Unknown recipe \"{name}\".{near} library {{topic:\"blocks\"}} lists all {}.",
        all.len()
    )))
}

/// The names `recipe` takes: every recipe, then the transitions between two of them.
pub fn recipe_names() -> Vec<&'static str> {
    let recipes = RECIPES.iter().map(|recipe| recipe.name);
    recipes
        .chain(LEGACY_TRANSITIONS.iter().map(|(name, _)| *name))
        .collect()
}

/// What `library` says about a recipe: its copy fields, media and slots.
pub fn describe(recipe: &Definition) -> Object {
    let mut copy = Object::new();
    for field in recipe.copy {
        let most = match field.kind {
            CopyKind::Retired(_) => continue,
            CopyKind::Text(most) => format!(" (≤{most} chars)"),
            _ => String::new(),
        };
        let required = if field.required { "required; " } else { "" };
        copy.put(field.key, format!("{required}{}{most}", field.about));
    }
    let slots = recipe.slots;
    let mut about = object(json!({
        "name": recipe.name, "group": recipe.group, "about": recipe.about, "copy": copy,
        "slots": {
            "landscape": slots.landscape, "portrait": slots.portrait, "square": slots.square,
        },
    }));
    let media = match recipe.media {
        MediaUse::None => Value::Null,
        MediaUse::Optional => json!("optional"),
        MediaUse::Required => json!("required"),
    };
    if !media.is_null() {
        about.put("media", media);
    }
    about
}
