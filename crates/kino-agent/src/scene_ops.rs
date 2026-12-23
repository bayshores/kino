//! The ops that build scenes from recipes: `recipe` (and the transitions between two recipes),
//! `compose`, `format`, `variants` and `apply_look`. Each reads the document as it is now and
//! becomes plain engine ops (`update_scene`, `add_scene`, `set_cues`). What was asked is saved on
//! the scene or on the recipe's main layer, so the same op again changes only what it names.

use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, BTreeSet};

use kino_blocks::BlocksError;
use kino_blocks::formats::{FORMATS, looks_like_screen, looks_like_screen_clip, parse_format};
use kino_blocks::project_seed;
use kino_blocks::scene::build::{Context, Logo, Media, Seeded};
use kino_blocks::scene::compose::{ComposeOptions, Composed, compose_scene, read_composition};
use kino_blocks::scene::recipes::{RECIPES, recipe_of};
use kino_blocks::scene::runner::{Definition, RunOptions, SETTING_KEYS, run, settings_from};
use kino_blocks::scene::style::{
    FEELS, Face, Faces, Frame, LOOKS, look_for_seed, look_named, style_with,
};
use kino_blocks::scene::transitions::{Boundary, TRANSITIONS, apply_transition};
use kino_blocks::scene::values::{Object, round};
use kino_blocks::scene::video_formats::{
    build_video_format, expand_video_format, video_format, video_format_names,
};
use kino_quality::check_view::{contrast_of, hex_rgba, luminance};
use kino_schema::{Brand, Document, LayerType, Paint, Scene};
use kino_store::{MediaLibrary, MediaRecord};
use kino_text::{FontRegistry, FontStyle};
use serde_json::{Value, json};

use crate::deck_variant;
use crate::doc_ops::DocExpansion;
use crate::refs::{RefKind, RefResolver, closest, is_uuid_like};
use crate::times::{TimeLookup, entrance_window, ids_in_document, resolve_at};

mod beat_programs;
mod move_op;
mod program_transition;
pub use move_op::moves_library_text;

pub const SCENE_OP_TYPES: &[&str] = &[
    "move",
    "recipe",
    "transition",
    "compose",
    "format",
    "variants",
    "apply_look",
];

pub fn is_scene_op(op_type: &str) -> bool {
    SCENE_OP_TYPES.contains(&op_type)
}

/// First non-component scene with layers, falling back to the document's first scene.
pub(crate) fn default_scene(doc: &Document) -> Option<&Scene> {
    doc.scenes
        .iter()
        .find(|s| !s.is_component && !s.layers.is_empty())
        .or_else(|| doc.scenes.first())
}

/// What `library {topic:"op"}` says about one of these ops.
pub fn scene_op_help(op_type: &str) -> Option<&'static str> {
    Some(match op_type {
        "move" => {
            "move {name, id?, at?, align?, dur?, seed?, reduced?, look?, brand?, feel?, scene?, remove?, and the move's own fields (layer, layers, text, ...)}: a set piece made from the scene's layers. at: seconds or a time such as \"cue:drop\"; a move at a cue lands its hit on it (align:\"start\" starts it there instead). The same id again makes it again with your changes; remove:true takes it away. library {topic:\"moves\", name} gives a move's fields."
        }
        "recipe" | "transition" => {
            "recipe {name, scene?, id?, at?, dur?, slot?, copy or its fields (text, sub, ...), media?, look?, brand?, feel?, seed?, align?, enter?, uppercase?, hero?, box?, color?, corner?, role?, reduced?}: adds a recipe's layers (box, color and corner: callout only). at: seconds, \"f12\" (a frame), \"after:<layer or animation>\", \"with:<...>+0.1\", \"cue:<name>\" or \"auto\" (the default: when the last entrance ends). dur: seconds until it has left (left out, it stays to the end). The same id again makes it again with your changes. Between two recipes: recipe {name:\"push\"|\"cut-on-motion\"|\"mask-wipe\", out:<recipe id>, in:<recipe id>, at?}. Your own: transition {name:\"program\", code, params?, out, in, at?, dur?} joins two layers, clips or recipes with a GPU program that reads from_shot(uv) and to_shot(uv) (library {topic:\"effects\", name:\"program\"}). library {topic:\"recipes\", name} gives a recipe's fields."
        }
        "compose" => {
            "compose {beats:[{recipe, copy fields, media?, dur?, slot?, id?, transition?, program?, seed?, align?, enter?, hero?, region?}], duration?, format?, look?, brand?, feel?, type?: promo|ad|clip|explainer|sting|other, seed?, reduced?, scene? or id?, name?}: a whole scene from recipes, one beat each. Composing the scene again keeps what you leave out (null removes a field) and the layers you added yourself. Example: {op:\"compose\", type:\"explainer\", duration:8, beats:[{recipe:\"hook-slam\", text:\"Stop guessing\"}, {recipe:\"cta-end\", text:\"Try it free\", transition:\"push\"}]}. Your own GPU programs: transition:{type:\"program\", code, params?, duration?} into a beat, program:{code, params?, inputs?, start?, duration?} on its clip or title. compose {from:\"board\"} builds the saved storyboard instead (library {topic:\"op\", name:\"board\"}). compose {footage:[media or {media, in?, out?}], music?, voice?, treatment?: calm|story|punchy|loud, pace?: promo|velocity, accents?, cards?, cardGap?, lines?, duration?, format?, seed?, title?, end?, match?}: a whole edit from footage (moments, cuts on the beat, layouts, captions, title, end card, mix, the deck's cards), then match_references unless match:false; again replaces only what it made."
        }
        "format" => {
            "format {name, slots:{...}, aspect?, scene? or id?, seed?}: a whole video in a ready format: its frame, length, beats, pacing, look, transitions and music cues are set; slots fill it (text, lists, imported pictures, logo or name, music, brand). Copy that needs longer than a beat's planned length makes the video longer. It is a compose scene, so variants and compose {scene} change it after. library {topic:\"formats\", name} gives the slots and an example."
        }
        "variants" => {
            "variants {scene, vary?:\"layout\"|\"timing\"|\"look\"|\"deck\"|\"format\", count?, formats?}: new scenes beside a composed scene: layout tries other seeds (up to 5), timing the other feels (2), look the other looks (4), deck the project's next decks (3: seed, transition, entrances, camera and texture cards; the note says which cards are left to build), format composes it again in each of formats (default [\"9:16\", \"1:1\", \"4:5\"]). look {mode:\"variants\", scene} shows them side by side; pick_variant {scene} marks the one to keep."
        }
        "apply_look" => {
            "apply_look {scene?, look}: composes a composed scene again in another look; on another scene it sets the background color."
        }
        _ => return None,
    })
}

/// What a composition is made from; `type` comes as `videoType` in an op.
const COMPOSE_KEYS: [&str; 10] = [
    "format", "fps", "duration", "look", "brand", "feel", "type", "seed", "beats", "reduced",
];
/// What a recipe saves besides its own settings.
const EXTRA_KEYS: [&str; 7] = ["at", "dur", "look", "brand", "feel", "role", "reduced"];
/// The look of recipes made before kino saved one.
const LEGACY_LOOK: &str = "crisp";
const MAX_ASSERTIONS: usize = 100;
const VARY_KINDS: [&str; 5] = ["timing", "layout", "look", "deck", "format"];
/// The most deck variants one call makes.
pub(crate) const MOST_DECKS: usize = 3;
const USUAL_FORMATS: [&str; 3] = ["9:16", "1:1", "4:5"];

type Made<T> = Result<T, BlocksError>;

fn refuse(message: impl Into<String>) -> BlocksError {
    BlocksError::Recipe(message.into())
}

/// `message`, then the closest real names to `word`.
fn unknown(message: String, word: &str, names: &[String]) -> BlocksError {
    let near = closest(word, names, 3);
    if near.is_empty() {
        refuse(message)
    } else {
        refuse(format!("{message} Did you mean {}?", near.join(", ")))
    }
}

fn names_of<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    names.into_iter().map(str::to_string).collect()
}

fn is_transition(name: &str) -> bool {
    name == program_transition::PROGRAM || TRANSITIONS.iter().any(|(known, _)| *known == name)
}

fn text<'a>(op: &'a Object, key: &str) -> Option<&'a str> {
    op.get(key).and_then(Value::as_str)
}

fn set(op: &Object, key: &str) -> bool {
    op.get(key).is_some_and(|value| !value.is_null())
}

pub(crate) fn slug(words: &str) -> String {
    let mut out = String::new();
    for letter in words.to_lowercase().chars() {
        if letter.is_ascii_alphanumeric() {
            out.push(letter);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let cut: String = out.chars().take(40).collect();
    cut.trim_matches('-').to_string()
}

/// What a scene's layers are named after: its ID, or its name when the ID is a random one.
pub(crate) fn id_base(scene: &Scene) -> String {
    if !is_uuid_like(&scene.id) {
        return scene.id.clone();
    }
    let name = slug(&scene.name);
    if name.is_empty() {
        "scene".into()
    } else {
        name
    }
}

pub(crate) fn label(scene: &Scene) -> String {
    if is_uuid_like(&scene.id) {
        format!("'{}'", scene.name)
    } else {
        scene.id.clone()
    }
}

fn capital(word: &str) -> String {
    let mut letters = word.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

fn good_id(id: &str) -> bool {
    (1..=48).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn find_scene<'a>(doc: &'a Document, id: &str) -> Made<&'a Scene> {
    let ids = || doc.scenes.iter().map(|scene| scene.id.clone()).collect();
    doc.scenes
        .iter()
        .find(|scene| scene.id == id)
        .ok_or_else(|| {
            let all: Vec<String> = ids();
            unknown(format!("No scene \"{id}\"."), id, &all)
        })
}

// ---- reading an op ----

type Refused = (String, Vec<String>);

pub(crate) fn free_id(resolver: &RefResolver, base: &str) -> String {
    let taken = |id: &str| {
        [RefKind::Scene, RefKind::Layer, RefKind::Animation]
            .into_iter()
            .any(|kind| resolver.exists(kind, id))
    };
    let mut id = base.to_string();
    let mut number = 2;
    while taken(&id) {
        id = format!("{base}-{number}");
        number += 1;
    }
    id
}

fn check_fields(op: &Object, named: &str, fields: &[&str]) -> Result<(), Refused> {
    let unknown: Vec<&String> = op
        .keys()
        .filter(|key| *key != "type" && !fields.contains(&key.as_str()))
        .collect();
    let Some(first) = unknown.first() else {
        return Ok(());
    };
    let says: Vec<String> = unknown
        .iter()
        .map(|key| format!("{named} has no field \"{key}\"."))
        .collect();
    let near = closest(first, &names_of(fields.iter().copied()), 3);
    Err((
        format!("{} Its fields: {}.", says.join(" "), fields.join(", ")),
        near,
    ))
}

/// Checks one scene op and fixes what it makes: the scene it goes to and the IDs of its recipes,
/// so the ops after it in the same edit can use those names.
pub fn prepare(
    op: &mut Object,
    doc: &Document,
    resolver: &mut RefResolver,
    default_scene: &str,
) -> Result<(), Refused> {
    let kind = text(op, "type").unwrap_or_default().to_string();
    if let Some(raw) = text(op, "sceneId").map(str::to_string) {
        let id = resolver
            .resolve(&raw, RefKind::Scene)
            .map_err(|error| (error.message, error.suggestions))?;
        op.insert("sceneId".into(), json!(id));
    }
    let short = if kind == "transition" {
        "transition"
    } else {
        "recipe"
    };
    if matches!(kind.as_str(), "recipe" | "transition")
        && !op.contains_key("name")
        && let Some(name) = op.remove(short)
    {
        op.insert("name".into(), name);
    }
    if kind == "transition" && !op.contains_key("name") && op.contains_key("code") {
        op.insert("name".into(), json!(program_transition::PROGRAM));
    }
    match kind.as_str() {
        "move" => move_op::prepare_move(op, doc, resolver, default_scene),
        "recipe" | "transition" => prepare_recipe(op, resolver, default_scene),
        "compose" | "format" => prepare_compose(op, &kind, doc, resolver),
        "variants" => prepare_variants(op, doc),
        _ => {
            check_fields(op, "apply_look", &["sceneId", "look", "name"])?;
            let given = op.remove("name");
            if let Some(name) = given {
                op.entry("look").or_insert(name);
            }
            op.entry("sceneId").or_insert_with(|| json!(default_scene));
            Ok(())
        }
    }
}

fn prepare_recipe(
    op: &mut Object,
    resolver: &mut RefResolver,
    default_scene: &str,
) -> Result<(), Refused> {
    let name = text(op, "name")
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            let words = "recipe needs name, such as headline-reveal. library {topic:\"recipes\"} lists them.";
            (words.to_string(), vec![])
        })?
        .to_string();
    let known = || {
        let transitions = TRANSITIONS.iter().map(|(name, _)| *name);
        names_of(RECIPES.iter().map(|recipe| recipe.name).chain(transitions))
    };
    if is_transition(&name) {
        let own: &[&str] = if name == program_transition::PROGRAM {
            if let Some(words) = program_transition::needs_code(op) {
                return Err((words, vec![]));
            }
            &program_transition::FIELDS
        } else {
            &["name", "id", "sceneId", "at", "reduced", "out", "in"]
        };
        check_fields(op, &name, own)?;
        for side in ["out", "in"] {
            let Some(raw) = text(op, side).map(str::to_string) else {
                return Err((
                    format!(
                        "{name} is a transition: recipe {{name:\"{name}\", out:<recipe id leaving>, in:<recipe id arriving>, at?}}."
                    ),
                    vec![],
                ));
            };
            let id = resolver
                .resolve(&raw, RefKind::Layer)
                .map_err(|error| (error.message, error.suggestions))?;
            op.insert(side.into(), json!(id));
        }
        let incoming = text(op, "in").unwrap_or_default().to_string();
        let scene = resolver
            .scene_of_layer(&incoming)
            .unwrap_or(default_scene)
            .to_string();
        let scene = op.entry("sceneId").or_insert_with(|| json!(scene)).clone();
        let id = op
            .entry("id")
            .or_insert_with(|| json!(format!("{incoming}-{name}")))
            .as_str()
            .unwrap_or_default()
            .to_string();
        check_id(&id)?;
        if name == "mask-wipe" {
            let scene = scene.as_str().unwrap_or_default();
            resolver.declare_layer(format!("{id}-bar"), scene, "");
        }
        return Ok(());
    }
    let definition = recipe_of(&name).map_err(|error| {
        let near = closest(&name, &known(), 3);
        (error.to_string(), near)
    })?;
    let mut fields = vec!["name", "id", "sceneId", "copy"];
    fields.extend(EXTRA_KEYS);
    fields.extend(SETTING_KEYS);
    fields.extend(definition.copy.iter().map(|field| field.key));
    check_fields(op, &format!("recipe {name}"), &fields)?;
    let id = match op.get("id") {
        None => free_id(resolver, &name),
        Some(Value::String(id)) if resolver.exists(RefKind::Layer, id) => id.clone(),
        Some(Value::String(id)) => resolver
            .resolve(id, RefKind::Layer)
            .ok()
            .filter(|_| is_code(id))
            .unwrap_or_else(|| id.clone()),
        Some(_) => return Err(("id must be text.".into(), vec![])),
    };
    let again = resolver.exists(RefKind::Layer, &id);
    if !again {
        check_id(&id)?;
        read_settings(definition, op, &Object::new())
            .map_err(|error| (error.to_string(), vec![]))?;
    }
    let own = resolver.scene_of_layer(&id).map(str::to_string);
    let scene = own
        .filter(|_| again)
        .unwrap_or_else(|| default_scene.into());
    let scene = op.entry("sceneId").or_insert_with(|| json!(scene)).clone();
    op.insert("id".into(), json!(id));
    if !again {
        declare_recipe(resolver, &id, scene.as_str().unwrap_or_default());
    }
    Ok(())
}

/// A layer code, such as L3.
fn is_code(id: &str) -> bool {
    id.strip_prefix(['L', 'l'])
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

fn check_id(id: &str) -> Result<(), Refused> {
    if good_id(id) {
        return Ok(());
    }
    let words = "id must be 1 to 48 letters, digits, dashes or underscores.";
    Err((words.to_string(), vec![]))
}

fn declare_recipe(resolver: &mut RefResolver, id: &str, scene: &str) {
    resolver.declare_layer(id, scene, "");
    let layer = Some(id.to_string());
    resolver.declare_animation(format!("{id}.in"), scene, layer, "in", "", None);
}

fn prepare_compose(
    op: &mut Object,
    kind: &str,
    doc: &Document,
    resolver: &mut RefResolver,
) -> Result<(), Refused> {
    let mut asked_name = text(op, "name").unwrap_or_default().to_string();
    if kind == "format" {
        check_fields(
            op,
            "format",
            &["name", "slots", "aspect", "sceneId", "id", "seed"],
        )?;
        let format = video_format(&asked_name).map_err(|error| {
            (
                error,
                closest(&asked_name, &names_of(video_format_names()), 3),
            )
        })?;
        let empty = Object::new();
        let slots = op.get("slots").and_then(Value::as_object).unwrap_or(&empty);
        expand_video_format(format.name, slots, text(op, "aspect"))
            .map_err(|error| (error, vec![]))?;
        asked_name = format.title.to_string();
    } else {
        if op.contains_key("from") {
            return crate::board_op::prepare_build(op, doc).map_err(|error| (error, vec![]));
        }
        if op.contains_key("footage") {
            return crate::footage_compose::prepare(op, doc, resolver);
        }
        if let Some(key) = crate::footage_compose::FOOTAGE_FIELDS
            .iter()
            .find(|key| op.contains_key(**key))
        {
            return Err((
                format!("{key} belongs to compose {{footage:[…]}}, the edit from footage."),
                vec![],
            ));
        }
        let mut fields = vec!["sceneId", "id", "name", "videoType"];
        fields.extend(COMPOSE_KEYS.iter().filter(|key| **key != "type"));
        check_fields(op, "compose", &fields)?;
    }
    let only = match &doc.scenes[..] {
        [scene] if scene.layers.is_empty() || scene.composition.is_some() => Some(&scene.id),
        _ => None,
    };
    if op.contains_key("sceneId") {
        if op.contains_key("id") {
            let words = "id names a new scene; leave it out when you give scene.";
            return Err((words.into(), vec![]));
        }
    } else if let (None, Some(only)) = (op.get("id"), only) {
        op.insert("sceneId".into(), json!(only));
    } else {
        let id = match op.remove("id") {
            Some(Value::String(id)) => {
                check_id(&id)?;
                if resolver.exists(RefKind::Scene, &id) {
                    return Err((
                        format!("A scene {id} exists; {kind} {{scene:\"{id}\"}} makes it again."),
                        vec![],
                    ));
                }
                id
            }
            Some(_) => return Err(("id must be text.".into(), vec![])),
            None => {
                let words = [slug(&asked_name), slug(text(op, "videoType").unwrap_or(""))];
                let base = words.into_iter().find(|word| !word.is_empty());
                free_id(resolver, &base.unwrap_or_else(|| "promo".into()))
            }
        };
        resolver.declare_scene(id.clone(), asked_name.clone());
        op.insert("newSceneId".into(), json!(id));
    }
    if kind == "format" {
        return Ok(());
    }
    let scene = text(op, "sceneId").and_then(|id| doc.scenes.iter().find(|s| s.id == id));
    let input = composition_input(op, scene);
    if !input.contains_key("beats") {
        let words = "compose needs beats: [{recipe, copy, ...}], one per recipe.";
        return Err((words.into(), vec![]));
    }
    read_compose(&input).map_err(|error| (error.to_string(), vec![]))?;
    // The beats' main layers get these IDs unless they are taken (then a number is added).
    let composed = scene.is_some_and(|scene| scene.composition.is_some());
    let place = text(op, "sceneId")
        .or(text(op, "newSceneId"))
        .unwrap_or_default()
        .to_string();
    let mut seen = BTreeSet::new();
    for beat in op
        .get("beats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = beat.get("id").or(beat.get("recipe"));
        let Some(base) = name.and_then(Value::as_str) else {
            continue;
        };
        let mut id = base.to_string();
        let mut number = 2;
        while seen.contains(&id) || (!composed && resolver.exists(RefKind::Layer, &id)) {
            id = format!("{base}-{number}");
            number += 1;
        }
        if !resolver.exists(RefKind::Layer, &id) {
            declare_recipe(resolver, &id, &place);
        }
        seen.insert(id);
    }
    Ok(())
}

fn prepare_variants(op: &mut Object, doc: &Document) -> Result<(), Refused> {
    check_fields(op, "variants", &["sceneId", "count", "vary", "formats"])?;
    let vary = text(op, "vary").unwrap_or("layout").trim().to_lowercase();
    if !VARY_KINDS.contains(&vary.as_str()) {
        let near = closest(&vary, &names_of(VARY_KINDS), 2);
        return Err((format!("vary is one of {}.", VARY_KINDS.join(", ")), near));
    }
    op.insert("vary".into(), json!(vary));
    if !op.contains_key("sceneId") {
        let composed: Vec<&Scene> = doc
            .scenes
            .iter()
            .filter(|scene| scene.composition.is_some())
            .filter(|scene| scene.variant.as_ref().is_none_or(|v| v.of == scene.id))
            .collect();
        let [only] = composed[..] else {
            let ids = composed.iter().map(|s| s.id.clone()).take(3).collect();
            let words = "variants needs scene: a scene made by compose.";
            return Err((words.into(), ids));
        };
        op.insert("sceneId".into(), json!(only.id));
    }
    Ok(())
}

// ---- what the ops share ----

/// What compose builds from: the op's fields over the scene's saved composition.
fn composition_input(op: &Object, scene: Option<&Scene>) -> Object {
    let saved = scene
        .and_then(|scene| scene.composition.as_ref())
        .and_then(Value::as_object);
    let mut input = Object::new();
    for key in COMPOSE_KEYS {
        // The op's own `type` is "compose": the video type comes as videoType.
        let given = op.get(if key == "type" { "videoType" } else { key });
        let value = given.or_else(|| saved?.get(key));
        if let Some(value) = value.filter(|value| !value.is_null()) {
            input.insert(key.into(), value.clone());
        }
    }
    if let Some(scene) = scene.filter(|_| saved.is_none() && !input.contains_key("format")) {
        let known = FORMATS.iter().find(|format| {
            f64::from(format.width) == scene.width && f64::from(format.height) == scene.height
        });
        if known.is_some() {
            let size = format!("{}x{}", scene.width, scene.height);
            input.insert("format".into(), json!(size));
        }
    }
    input
}

fn read_compose(input: &Object) -> Made<Object> {
    let mut input = input.clone();
    if input.remove("reduced").is_some_and(|on| !on.is_boolean()) {
        return Err(refuse("reduced is true or false."));
    }
    read_composition(&input)
}

/// The copy an op gives (its own fields and `copy`) over what was saved; null takes one away.
fn copy_of(definition: &Definition, op: &Object, saved: &Object) -> Object {
    let mut copy = saved.clone();
    match op.get("copy") {
        Some(Value::Object(given)) => copy.extend(given.clone()),
        Some(Value::Null) | None => {}
        Some(value) => {
            let first = definition.copy.first().map_or("text", |field| field.key);
            copy.insert(first.into(), value.clone());
        }
    }
    for field in definition.copy {
        if let Some(value) = op.get(field.key) {
            copy.insert(field.key.into(), value.clone());
        }
    }
    copy.retain(|_, value| !value.is_null());
    copy
}

/// The op's value for each of `keys`, else the saved one; null takes one away.
fn over(keys: &[&str], op: &Object, saved: &Object) -> Object {
    keys.iter()
        .filter_map(|key| {
            let value = op.get(*key).or_else(|| saved.get(*key))?;
            (!value.is_null()).then(|| ((*key).to_string(), value.clone()))
        })
        .collect()
}

fn raw_settings(definition: &Definition, op: &Object, saved: &Object) -> Object {
    let mut raw = over(&SETTING_KEYS, op, saved);
    let none = Object::new();
    let copy = saved.get("copy").and_then(Value::as_object);
    let copy = copy_of(definition, op, copy.unwrap_or(&none));
    raw.insert("copy".into(), Value::Object(copy));
    raw
}

fn read_settings(definition: &Definition, op: &Object, saved: &Object) -> Made<Object> {
    settings_from(definition, &raw_settings(definition, op, saved))
}

/// The scene's layers as JSON, the form the builder works on.
fn layers_of(scene: &Scene) -> Made<Vec<Object>> {
    let to_object = |layer| match serde_json::to_value(layer) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(refuse("A layer of this scene could not be read.")),
    };
    scene.layers.iter().map(to_object).collect()
}

fn layer_id(layer: &Object) -> &str {
    text(layer, "id").unwrap_or_default()
}

/// The recipe instance that made a layer.
fn instance(layer: &Object) -> Option<&str> {
    layer.get("recipe")?.get("instance")?.as_str()
}

fn add_animation_ids(list: Option<&Value>, ids: &mut Vec<String>) {
    for animation in list.and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = animation.get("id").and_then(Value::as_str) {
            ids.push(id.to_string());
        }
        add_animation_ids(animation.get("animations"), ids);
    }
}

/// The IDs of layers and their animations.
fn ids_in<'a>(layers: impl IntoIterator<Item = &'a Object>) -> Vec<String> {
    let mut ids = Vec::new();
    for layer in layers {
        ids.push(layer_id(layer).to_string());
        add_animation_ids(layer.get("animations"), &mut ids);
    }
    ids
}

fn clash(layers: &[Object], taken: &BTreeSet<String>, what: &str) -> Made<()> {
    match ids_in(layers).into_iter().find(|id| taken.contains(id)) {
        Some(id) => Err(refuse(format!(
            "The ID {id} is already used; give the {what} another id."
        ))),
        None => Ok(()),
    }
}

fn roles_of<'a>(layers: impl IntoIterator<Item = &'a Object>) -> BTreeSet<String> {
    let roles = layers.into_iter().filter_map(|layer| text(layer, "role"));
    roles.map(str::to_string).collect()
}

fn same_check(a: &Value, b: &Value) -> bool {
    ["type", "target", "other"]
        .iter()
        .all(|key| a.get(key).filter(|v| !v.is_null()) == b.get(key).filter(|v| !v.is_null()))
}

/// The scene's checks, each once.
fn assertions(scene: &str, list: Vec<Value>) -> Made<Value> {
    let mut unique: Vec<Value> = Vec::new();
    for entry in list {
        let time = |value: &Value| value.get("time").and_then(Value::as_f64);
        let there = |kept: &Value| same_check(kept, &entry) && time(kept) == time(&entry);
        if !unique.iter().any(there) {
            unique.push(entry);
        }
    }
    if unique.len() > MAX_ASSERTIONS {
        return Err(refuse(format!(
            "Scene {scene} would have {} assertions, more than {MAX_ASSERTIONS}. Remove a recipe or two first.",
            unique.len()
        )));
    }
    Ok(Value::Array(unique))
}

fn saved_assertions(scene: &Scene) -> Vec<Value> {
    let value = serde_json::to_value(&scene.assertions).unwrap_or_default();
    value.as_array().cloned().unwrap_or_default()
}

fn target(assertion: &Value) -> &str {
    assertion["target"].as_str().unwrap_or_default()
}

/// The type the project picked: the fonts as (family, weight), and the words for the receipt.
#[derive(Default)]
struct PickedType {
    fonts: Vec<(String, Option<f64>)>,
    note: Option<String>,
}

/// A composed scene before it becomes ops.
struct Planned {
    scene_id: String,
    new: bool,
    /// Size, length and background.
    frame: Object,
    /// Layers, composition and checks.
    content: Object,
    video_type: Option<String>,
    beats: Vec<(String, f64)>,
    duration: f64,
    notes: Vec<String>,
}

impl Planned {
    fn operations(self) -> Vec<Value> {
        let mut operations = if self.new {
            let mut scene = self.frame;
            scene.extend(self.content);
            scene.insert("id".into(), json!(self.scene_id));
            vec![json!({ "type": "add_scene", "properties": scene })]
        } else {
            // A new length moves the animations of the layers in the scene, so the layers come
            // after it.
            let mut empty = self.frame;
            empty.insert("layers".into(), json!([]));
            let update = |properties: Object| json!({ "type": "update_scene", "sceneId": self.scene_id, "properties": properties });
            vec![update(empty), update(self.content)]
        };
        if let Some(video_type) = self.video_type {
            operations.push(
                json!({ "type": "update_project", "properties": { "videoType": video_type } }),
            );
        }
        operations
    }
}

// ---- the builder ----

/// Builds scene ops against the document as it is now.
pub struct SceneBuilder<'a> {
    pub doc: &'a Document,
    /// Every font the project, its brand kits and its style spec can draw.
    pub fonts: &'a FontRegistry,
    pub library: &'a MediaLibrary,
    /// The brief's style spec.
    pub style: Option<&'a Value>,
    pub resolver: &'a RefResolver,
    /// Says once for each answer how a look was picked.
    pub look_told: &'a Cell<bool>,
    /// The media library, read when an op first names a file by its name.
    pub records: &'a OnceCell<Vec<MediaRecord>>,
}

impl SceneBuilder<'_> {
    pub fn expand(&self, op: &Value) -> Result<DocExpansion, String> {
        let empty = Object::new();
        let op = op.as_object().unwrap_or(&empty);
        let made = match text(op, "type").unwrap_or_default() {
            "move" => self.move_op(op),
            "recipe" | "transition" => self.recipe(op),
            "compose" => self.compose(op).map(|(planned, _)| expansion(planned)),
            "format" => self.format(op),
            "variants" => self.variants(op),
            "apply_look" => self.apply_look(op),
            other => Err(refuse(format!("Unsupported operation \"{other}\"."))),
        };
        made.map_err(|error| error.to_string())
    }

    // The brand kit for an op: the one named, or the only one.
    fn brand(&self, name: Option<&str>) -> Made<Option<&Brand>> {
        let brands = self.doc.brands.as_deref().unwrap_or_default();
        let Some(name) = name else {
            return Ok(match brands {
                [only] => Some(only),
                _ => None,
            });
        };
        let exact = brands.iter().find(|brand| brand.name == name);
        let found = exact.or_else(|| brands.iter().find(|b| b.name.eq_ignore_ascii_case(name)));
        found.map(Some).ok_or_else(|| {
            let names = names_of(brands.iter().map(|brand| brand.name.as_str()));
            unknown(format!("No brand kit \"{name}\"."), name, &names)
        })
    }

    // The brand kit's fonts, else the style spec's.
    fn picked_type(&self, brand: Option<&Brand>) -> PickedType {
        let fonts = brand.and_then(|brand| brand.fonts.as_deref().map(|fonts| (brand, fonts)));
        if let Some((brand, fonts)) = fonts.filter(|(_, fonts)| !fonts.is_empty()) {
            return PickedType {
                fonts: fonts
                    .iter()
                    .map(|font| (font.family.clone(), font.weight.map(Into::into)))
                    .collect(),
                note: Some(format!("type from the brand kit {}", brand.name)),
            };
        }
        let families = style_families(self.style);
        if let [display, body] = &families[..] {
            let both = if display == body {
                display.clone()
            } else {
                format!("{display} and {body}")
            };
            return PickedType {
                fonts: vec![(display.clone(), None), (body.clone(), None)],
                note: Some(format!("type from the style spec: {both}")),
            };
        }
        let named = self.style.and_then(|style| style.get("type")?.as_str());
        PickedType {
            fonts: vec![],
            note: named.map(|name| {
                format!("the picked type is '{name}': set style.fonts or set_font to a face for it")
            }),
        }
    }

    // The look for an op that was given none: the project's seed picks it.
    fn seeded_look(&self, picked: &PickedType) -> (&'static str, String) {
        let look = look_for_seed(f64::from(project_seed(&self.doc.id)));
        let why = match &picked.note {
            Some(note) => format!("; {note}"),
            None => ": no type picked yet; pick from your references".into(),
        };
        (look, format!("look {look} (seeded{why})"))
    }

    // `fonts` as faces ready to draw. A family kino does not have leaves the look's own fonts,
    // and a note says so.
    fn faces(
        &self,
        fonts: &[(String, Option<f64>)],
        look: &str,
        notes: &mut Vec<String>,
    ) -> Made<Option<Faces>> {
        let Some(first) = fonts.first() else {
            return Ok(None);
        };
        let frame = Frame {
            width: 1920.0,
            height: 1080.0,
        };
        let own = style_with(look, None, frame, None, None)?.faces;
        let second = fonts.get(1).unwrap_or(first);
        let display = self.face(&first.0, first.1.unwrap_or(own.display.weight));
        let body = self.face(&second.0, second.1.unwrap_or(own.body.weight));
        for (family, face) in [(&first.0, &display), (&second.0, &body)] {
            let note = format!(
                "the font {family} is not in kino's library, so the look's own font is drawn instead; import its file with project {{action:\"import\", file}}"
            );
            if face.is_none() && !notes.contains(&note) {
                notes.push(note);
            }
        }
        Ok(Some(Faces {
            display: display.unwrap_or(own.display),
            body: body.unwrap_or(own.body),
        }))
    }

    fn face(&self, family: &str, weight: f64) -> Option<Face> {
        let entries = self.fonts.entries();
        let same = |name: &String| name.eq_ignore_ascii_case(family);
        let has =
            |entry: &&kino_text::FontEntry| same(&entry.family) || entry.aliases.iter().any(same);
        let off = |entry: &kino_text::FontEntry| match entry.variable_axes.get("wght") {
            Some(axis) => (weight - weight.clamp(axis.min, axis.max)).abs(),
            None => (entry.weight - weight).abs(),
        };
        let slant = |entry: &kino_text::FontEntry| entry.style != FontStyle::Normal;
        let found = entries.iter().filter(has).min_by(|a, b| {
            (slant(a), off(a))
                .partial_cmp(&(slant(b), off(b)))
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
        Some(Face {
            family: found.family.clone(),
            source: found.source.clone().unwrap_or_default(),
            weight: match found.variable_axes.get("wght") {
                Some(axis) => weight.clamp(axis.min, axis.max),
                None => found.weight,
            },
            style: if slant(found) { "italic" } else { "normal" }.into(),
        })
    }

    // The media library, read once for an answer: this project's own files first.
    fn records_read(&self) -> &[MediaRecord] {
        self.records.get_or_init(|| {
            let mut all = self.library.read_all_records().unwrap_or_default();
            all.retain(|record| {
                let mime = record.mime.as_deref().unwrap_or_default();
                mime.starts_with("image/") || mime.starts_with("video/") || is_sound(mime)
            });
            let own = |record: &MediaRecord| record.project_id.as_deref() == Some(&self.doc.id);
            all.sort_by_key(|record| !own(record));
            all
        })
    }

    // An imported picture or video by ID, address or name; this project's own files come first.
    pub(crate) fn media(&self, name: &str) -> Made<Media> {
        let records = self.records_read();
        let pictures: Vec<&MediaRecord> = records
            .iter()
            .filter(|record| !is_sound(record.mime.as_deref().unwrap_or_default()))
            .collect();
        let bare = |name: &str| {
            let name = name.to_lowercase();
            match name.rsplit_once('.') {
                Some((stem, end)) if (2..=5).contains(&end.len()) => stem.to_string(),
                _ => name,
            }
        };
        let named = |record: &MediaRecord| record.name.clone().unwrap_or_default();
        let record = pictures
            .iter()
            .find(|record| record.id == name || source_of(record) == name)
            .or_else(|| {
                pictures
                    .iter()
                    .find(|r| named(r).eq_ignore_ascii_case(name))
            })
            .or_else(|| pictures.iter().find(|r| bare(&named(r)) == bare(name)))
            .ok_or_else(|| {
                let import = if pictures.is_empty() {
                    " Import one first: project {action:\"import\", file}."
                } else {
                    ""
                };
                let names: Vec<String> = pictures.iter().map(|record| named(record)).collect();
                let words = format!("No uploaded picture or video \"{name}\".{import}");
                unknown(words, name, &names)
            })?;
        let number = |key: &str| record.extra.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        let (width, height) = (number("width"), number("height"));
        if !(width > 0.0 && height > 0.0) {
            return Err(refuse(format!(
                "The picture \"{name}\" has no known size; import it again."
            )));
        }
        let video = record
            .mime
            .as_deref()
            .is_some_and(|mime| mime.starts_with("video/"));
        let is_screen = if video {
            looks_like_screen_clip
        } else {
            looks_like_screen
        };
        let busy = record.extra.get("busy").and_then(|busy| {
            let list: Vec<f64> = busy.as_array()?.iter().filter_map(Value::as_f64).collect();
            <[f64; 4]>::try_from(list).ok()
        });
        Ok(Media {
            id: record.id.clone(),
            src: source_of(record),
            name: record.name.clone(),
            video,
            width,
            height,
            duration: if video { number("duration") } else { 0.0 },
            screen: busy.is_some() && is_screen(width, height, number("edges"), number("flat")),
            busy,
            points: None,
        })
    }

    fn logo(&self, brand: Option<&Brand>) -> Made<Option<Logo>> {
        let Some((brand, logo)) =
            brand.and_then(|brand| Some((brand, brand.logos.as_ref()?.first()?)))
        else {
            return Ok(None);
        };
        if logo.text.is_some() {
            return Ok(Some(Logo {
                media: None,
                text: logo.text.clone(),
            }));
        }
        let name = logo.media.as_ref().or(logo.src.as_ref());
        let media = self
            .media(name.map_or("", String::as_str))
            .map_err(|error| refuse(format!("Brand {}'s logo: {error}", brand.name)))?;
        Ok(Some(Logo {
            media: Some(media),
            text: None,
        }))
    }

    // ---- recipe ----

    fn recipe(&self, op: &Object) -> Made<DocExpansion> {
        let name = text(op, "name").unwrap_or_default();
        if is_transition(name) {
            return if name == program_transition::PROGRAM {
                self.program_transition(op)
            } else {
                self.transition(name, op)
            };
        }
        let id = text(op, "id").unwrap_or_default();
        let scene = find_scene(self.doc, text(op, "sceneId").unwrap_or_default())?;
        let layers = layers_of(scene)?;
        let mine = |layer: &&Object| instance(layer) == Some(id);
        let previous: Vec<&Object> = layers.iter().filter(mine).collect();
        let main = previous
            .iter()
            .find(|layer| layer_id(layer) == id && layer["recipe"].get("part").is_none())
            .copied();
        let elsewhere = || self.doc.scenes.iter().flat_map(|scene| &scene.layers);
        if main.is_none() && elsewhere().any(|layer| layer.id == id) {
            return Err(refuse(format!(
                "{id} is a layer no recipe made here; give the recipe a new id."
            )));
        }
        if let Some(made_by) = main.and_then(|main| main["recipe"]["name"].as_str())
            && made_by != name
        {
            return Err(refuse(format!(
                "{id} was made by recipe {made_by}; use name \"{made_by}\" to change it, or give a new id."
            )));
        }
        if let Some(change) = self.beat(scene, id, name, op)? {
            let (planned, _) = self.compose(&change)?;
            return Ok(expansion(planned));
        }

        let definition = recipe_of(name)?;
        let none = Object::new();
        let saved = main.and_then(|main| main["recipe"].get("settings")?.as_object());
        let saved = saved.unwrap_or(&none);
        let mut raw = raw_settings(definition, op, saved);
        // A new recipe without a seed takes the project's, so two projects get different layouts.
        if main.is_none() && !raw.contains_key("seed") {
            raw.insert("seed".into(), json!(project_seed(&self.doc.id)));
        }
        let settings = settings_from(definition, &raw)?;
        let mut extras = over(&EXTRA_KEYS, op, saved);
        let composition = scene.composition.as_ref().and_then(Value::as_object);
        let composition = composition.unwrap_or(&none);
        let mut notes = Vec::new();

        let brand = self.brand(text(&extras, "brand").or(text(composition, "brand")))?;
        let picked = self.picked_type(brand);
        let look = match text(&extras, "look").or(text(composition, "look")) {
            Some(look) => look.to_string(),
            None if main.is_some() => LEGACY_LOOK.to_string(),
            None => {
                let (look, note) = self.seeded_look(&picked);
                extras.insert("look".into(), json!(look));
                if !self.look_told.replace(true) {
                    notes.push(format!("recipe {id}: {note}"));
                }
                look.to_string()
            }
        };
        let feel = text(&extras, "feel").or(text(composition, "feel"));
        let on = |from: &Object| from.get("reduced").and_then(Value::as_bool);
        let reduced = on(&extras).or(on(composition)).unwrap_or(false);
        let faces = self.faces(&picked.fonts, &look, &mut notes)?;
        let brand_value = brand.and_then(|brand| serde_json::to_value(brand).ok());
        let style = style_with(&look, brand_value.as_ref(), frame_of(scene), faces, feel)?;

        let skip: BTreeSet<&str> = previous.iter().map(|layer| layer_id(layer)).collect();
        let auto = json!("auto");
        let start = resolve_at(
            extras.get("at").unwrap_or(&auto),
            &self.times(scene, skip.clone()),
        )
        .map_err(refuse)?;
        let length = extras.get("dur").and_then(Value::as_f64);
        let end = length.map(|length| round(start + length));
        if let Some(end) = end.filter(|end| *end > scene.duration + 1e-6) {
            return Err(refuse(format!(
                "{id} would end at {end} s, after the scene ends ({} s). Start it earlier, shorten dur, or lengthen the scene (update_scene {{scene, duration}}).",
                scene.duration
            )));
        }
        let media = |name: &str| self.media(name);
        let mut made = run(
            definition,
            &RunOptions {
                id,
                settings: &settings,
                style: &style,
                fonts: self.fonts,
                start,
                end,
                hold_until: Some(scene.duration),
                media: &media,
                logo: self.logo(brand)?,
                reduced,
                role: text(&extras, "role"),
                exits: true,
            },
        )?;
        if end.is_none() && start + made.staying > scene.duration + 1e-6 {
            return Err(refuse(format!(
                "{id} needs {} s from {start} s to enter and be read, past the scene's end ({} s). Start it earlier or lengthen the scene (update_scene {{scene, duration}}).",
                made.staying, scene.duration
            )));
        }
        let mut taken = ids_in_document(self.doc, None);
        for id in ids_in(previous.iter().copied()) {
            taken.remove(&id);
        }
        clash(&made.layers, &taken, "recipe")?;
        for layer in made.layers.iter_mut().filter(|layer| layer_id(layer) == id) {
            let settings = layer
                .get_mut("recipe")
                .and_then(|recipe| recipe.get_mut("settings")?.as_object_mut());
            if let Some(settings) = settings {
                settings.extend(extras.clone());
            }
        }
        notes.push(format!(
            "recipe {id}{}: {} layers, {start}\u{2013}{} s{}",
            if main.is_some() { " (made again)" } else { "" },
            made.layers.len(),
            end.unwrap_or(scene.duration),
            made.notes
                .iter()
                .map(|note| format!("; {note}"))
                .collect::<String>()
        ));
        let mut checks = saved_assertions(scene);
        checks.retain(|check| !skip.contains(target(check)));
        checks.extend(made.assertions);
        let at = layers.iter().position(|layer| mine(&layer));
        let kept: Vec<Object> = layers.iter().filter(|l| !mine(l)).cloned().collect();
        let at = at.unwrap_or(kept.len()).min(kept.len());
        let next = [&kept[..at], &made.layers[..], &kept[at..]].concat();
        let mut operations = vec![update_layers(
            &scene.id,
            next,
            assertions(&scene.id, checks)?,
        )];
        let (ground, words) = (style.paint("bg"), style.paint("text"));
        if scene.layers.is_empty() && !reads_on(words, scene) {
            operations.push(set_background(scene, ground));
            notes.push(format!(
                "background {ground}, look {look}'s: its text would not read on the empty scene's own"
            ));
        }
        Ok(DocExpansion { operations, notes })
    }

    // A beat of a composition is changed in the composition, which is composed again: the compose
    // op for that, or None when `id` is not a beat.
    fn beat(&self, scene: &Scene, id: &str, name: &str, op: &Object) -> Made<Option<Object>> {
        let beats = scene
            .composition
            .as_ref()
            .and_then(|composition| composition.get("beats")?.as_array());
        let Some((index, beats)) =
            beats.and_then(|beats| Some((beats.iter().position(|b| b["id"] == id)?, beats)))
        else {
            return Ok(None);
        };
        let extra: Vec<&str> = EXTRA_KEYS
            .into_iter()
            .filter(|key| *key != "dur" && op.contains_key(*key))
            .collect();
        if !extra.is_empty() {
            return Err(refuse(format!(
                "{id} is beat {} of the composition; {} belong to compose {{scene:\"{}\"}}.",
                index + 1,
                extra.join(", "),
                scene.id
            )));
        }
        let definition = recipe_of(name)?;
        let mut beat = beats[index].as_object().cloned().unwrap_or_default();
        // A saved beat holds its copy either in `copy` or as loose fields: both become loose ones.
        let mut saved = Object::new();
        if let Some(Value::Object(copy)) = beat.remove("copy") {
            saved.extend(copy);
        }
        for field in definition.copy {
            if let Some(value) = beat.remove(field.key) {
                saved.insert(field.key.into(), value);
            }
        }
        beat.extend(copy_of(definition, op, &saved));
        for key in SETTING_KEYS.iter().chain(&["dur"]) {
            if let Some(value) = op.get(*key) {
                beat.insert((*key).into(), value.clone());
            }
        }
        beat.retain(|_, value| !value.is_null());
        let mut beats = beats.clone();
        beats[index] = Value::Object(beat);
        Ok(Some(
            [
                ("type".to_string(), json!("compose")),
                ("sceneId".to_string(), json!(scene.id)),
                ("beats".to_string(), Value::Array(beats)),
            ]
            .into_iter()
            .collect(),
        ))
    }

    fn times<'b>(&'b self, scene: &'b Scene, skip: BTreeSet<&'b str>) -> TimeLookup<'b> {
        TimeLookup {
            doc: self.doc,
            scene,
            fonts: self.fonts,
            resolver: self.resolver,
            skip,
        }
    }

    // ---- transition ----

    fn transition(&self, name: &str, op: &Object) -> Made<DocExpansion> {
        let scene = find_scene(self.doc, text(op, "sceneId").unwrap_or_default())?;
        let mut layers = layers_of(scene)?;
        let group = |side: &str| -> Made<Vec<Object>> {
            let id = text(op, side).unwrap_or_default();
            let of = |layer: &&Object| {
                instance(layer) == Some(id) && layer["recipe"]["name"] != "mask-wipe"
            };
            let found: Vec<Object> = layers.iter().filter(of).cloned().collect();
            if !found.is_empty() {
                return Ok(found);
            }
            let mains = layers
                .iter()
                .filter(|layer| instance(layer) == Some(layer_id(layer)));
            let names = names_of(mains.map(layer_id));
            let words = format!("{side} must name a recipe in scene {}.", scene.id);
            Err(unknown(words, id, &names))
        };
        let (mut outgoing, mut incoming) = (group("out")?, group("in")?);
        let none = Object::new();
        let main = incoming
            .iter()
            .find(|layer| instance(layer) == Some(layer_id(layer)));
        let saved = main.and_then(|main| main["recipe"].get("settings")?.as_object());
        let saved = saved.unwrap_or(&none).clone();
        let composition = scene.composition.as_ref().and_then(Value::as_object);
        let composition = composition.unwrap_or(&none);
        let either = |key: &str| text(&saved, key).or(text(composition, key));
        let look = either("look").unwrap_or(LEGACY_LOOK);
        let brand = self.brand(either("brand"))?;
        let mut notes = Vec::new();
        let faces = self.faces(&self.picked_type(brand).fonts, look, &mut notes)?;
        let brand_value = brand.and_then(|brand| serde_json::to_value(brand).ok());
        let frame = frame_of(scene);
        let style = style_with(look, brand_value.as_ref(), frame, faces, either("feel"))?;
        let on = |from: &Object| from.get("reduced").and_then(Value::as_bool);
        let reduced = on(op).or(on(&saved)).or(on(composition)).unwrap_or(false);

        let windows = |side: &str| -> Vec<(f64, f64)> {
            let id = text(op, side);
            let of = scene.layers.iter().filter(|layer| {
                let made_by = layer.recipe.as_ref();
                made_by.is_some_and(|r| Some(r.instance.as_str()) == id && r.name != "mask-wipe")
            });
            of.filter_map(|layer| entrance_window(layer, self.fonts))
                .collect()
        };
        let first_in = windows("in")
            .into_iter()
            .map(|window| window.0)
            .reduce(f64::min);
        let out_ready = windows("out").into_iter().fold(0.0, |end, w| w.1.max(end));
        let at = match op.get("at").filter(|at| !at.is_null()) {
            Some(at) => resolve_at(at, &self.times(scene, BTreeSet::new())).map_err(refuse)?,
            None => round((first_in.unwrap_or(out_ready) - 0.2).max(0.0)),
        };
        let (out, into) = (
            text(op, "out").unwrap_or_default(),
            text(op, "in").unwrap_or_default(),
        );
        if at < out_ready - 1e-6 {
            return Err(refuse(format!(
                "{name} at {at} s would start before {out} has finished entering ({} s). Give at {} or later.",
                round(out_ready),
                round(out_ready + 0.5)
            )));
        }
        let id = text(op, "id").unwrap_or_default();
        let bar = format!("{id}-bar");
        let mut taken = ids_in_document(self.doc, None);
        for id in ids_in(layers.iter().filter(|layer| layer_id(layer) == bar)) {
            taken.remove(&id);
        }
        layers.retain(|layer| layer_id(layer) != bar);
        let ctx = Context {
            recipe: "transition",
            style: &style,
            frame,
            fonts: self.fonts,
            reduced,
            logo: None,
            rng: Seeded::new(1.0),
            used: BTreeSet::new(),
        };
        let bars = apply_transition(
            name,
            &ctx,
            Boundary {
                outgoing: &mut outgoing,
                incoming: &mut incoming,
                at,
                id,
            },
        )?;
        clash(&bars, &taken, "transition")?;
        for changed in outgoing.into_iter().chain(incoming) {
            let place = layers
                .iter_mut()
                .find(|l| layer_id(l) == layer_id(&changed));
            if let Some(layer) = place {
                *layer = changed;
            }
        }
        layers.extend(bars);
        notes.push(format!("{name}: {out} \u{2192} {into} at {at} s"));
        let checks = assertions(&scene.id, saved_assertions(scene))?;
        Ok(DocExpansion {
            operations: vec![update_layers(&scene.id, layers, checks)],
            notes,
        })
    }

    // ---- compose ----

    fn compose(&self, op: &Object) -> Made<(Planned, Composed)> {
        let existing = match text(op, "sceneId") {
            Some(id) => Some(find_scene(self.doc, id)?),
            None => None,
        };
        let old = existing.and_then(|scene| scene.composition.as_ref());
        if let Some(scene) = existing.filter(|s| old.is_none() && !s.layers.is_empty()) {
            return Err(refuse(format!(
                "Scene {} already has layers that compose did not make. Compose into a new scene (leave scene out and give id), or delete its layers first.",
                scene.id
            )));
        }
        let mut input = composition_input(op, existing);
        input
            .entry("seed")
            .or_insert_with(|| json!(project_seed(&self.doc.id)));
        let reduced = input.get("reduced") == Some(&json!(true));
        let mut notes = Vec::new();
        // No look given and none saved: the project's seed picks one, saved with the scene so
        // making it again keeps it.
        let picked = self.picked_type(self.brand(text(&input, "brand"))?);
        let seeded = (!input.contains_key("look")).then(|| self.seeded_look(&picked));
        if let Some((look, _)) = &seeded {
            input.insert("look".into(), json!(look));
            self.look_told.set(true);
        }
        let mut composition = read_compose(&input)?;
        let look = text(&composition, "look").unwrap_or_default().to_string();
        let brand = self.brand(text(&composition, "brand"))?;
        if let Some(brand) = brand {
            composition.insert("brand".into(), json!(brand.name));
        }
        let faces = self.faces(&picked.fonts, &look, &mut notes)?;
        let scene_id = match existing {
            Some(scene) => scene.id.clone(),
            None => text(op, "newSceneId").unwrap_or("promo").to_string(),
        };
        let replaced = old.map(made_by_compose).unwrap_or_default();
        let mut kept = existing.map_or_else(|| Ok(vec![]), layers_of)?;
        kept.retain(|layer| !replaced.contains(instance(layer).unwrap_or(layer_id(layer))));
        let mut taken = ids_in_document(self.doc, Some(&scene_id));
        taken.extend(ids_in(&kept));
        let brand_value = brand.and_then(|brand| serde_json::to_value(brand).ok());
        let media = |name: &str| self.media(name);
        let base = existing.map_or_else(|| scene_id.clone(), id_base);
        let mut made = compose_scene(
            &composition,
            &ComposeOptions {
                fonts: self.fonts,
                media: &media,
                brand: brand_value.as_ref(),
                faces,
                logo: self.logo(brand)?,
                scene_id: &base,
                taken: taken.clone(),
                suffix: "",
                renumber: false,
                reduced,
                own_roles: roles_of(&kept),
            },
        )?;

        let programs = beat_programs::add(&mut made, &kept, &taken, self.fonts)?;
        let video_type = text(&composition, "type").map(str::to_string);
        let mut content = composed_content(&made, reduced);
        let own = kept.len();
        let layers = [&made.layers[..], &kept[..]].concat();
        let ids: BTreeSet<String> = ids_in(&layers).into_iter().collect();
        let mut checks = existing.map(saved_assertions).unwrap_or_default();
        checks.retain(|check| {
            let other = check.get("other").and_then(Value::as_str);
            ids.contains(target(check))
                && other.is_none_or(|other| ids.contains(other))
                && !made.assertions.iter().any(|entry| same_check(entry, check))
        });
        checks.extend(made.assertions.clone());
        content.insert("assertions".into(), assertions(&scene_id, checks)?);
        content.insert("layers".into(), json!(layers));
        let given = text(op, "name").map(str::to_string);
        // The project's first, empty scene takes the video type as its name.
        let typed = video_type.as_deref().map(capital).filter(|_| old.is_none());
        let fallback = existing.is_none().then(|| "Composition".to_string());
        let name = given.or(typed).or(fallback);
        if let Some(name) = &name {
            content.insert("name".into(), json!(name));
        }
        let shown = match (existing, &name) {
            (Some(scene), Some(name)) if is_uuid_like(&scene.id) => format!("'{name}'"),
            (Some(scene), _) => label(scene),
            (None, _) => scene_id.clone(),
        };
        let beats: Vec<String> = made
            .beats
            .iter()
            .map(|beat| format!("{} {}\u{2013}{}", beat.id, beat.start, beat.end))
            .collect();
        let mut line = format!(
            "compose {shown}: {}\u{d7}{} {} s, {}",
            made.style.frame.width,
            made.style.frame.height,
            made.duration,
            seeded.map_or(look, |(_, note)| note)
        );
        if let Some(brand) = brand {
            line.push_str(&format!(" + {}", brand.name));
        }
        line.push_str(&format!("; beats {}", beats.join(", ")));
        if own > 0 {
            let plural = if own == 1 { "" } else { "s" };
            line.push_str(&format!("; kept your {own} other layer{plural} on top"));
        }
        notes.push(line);
        notes.extend(made.notes.clone());
        notes.extend(programs);
        let planned = Planned {
            scene_id,
            new: existing.is_none(),
            frame: composed_frame(&made),
            content,
            video_type,
            beats: made
                .beats
                .iter()
                .map(|beat| (beat.id.clone(), beat.start))
                .collect(),
            duration: made.duration,
            notes,
        };
        Ok((planned, made))
    }

    // ---- format ----

    fn format(&self, op: &Object) -> Made<DocExpansion> {
        let format = video_format(text(op, "name").unwrap_or_default()).map_err(refuse)?;
        let none = Object::new();
        let slots = op.get("slots").and_then(Value::as_object).unwrap_or(&none);
        let expanded =
            expand_video_format(format.name, slots, text(op, "aspect")).map_err(refuse)?;
        let mut plan = expanded.compose;
        if let Some(kind) = plan.remove("type") {
            plan.insert("videoType".into(), kind);
        }
        for key in ["sceneId", "newSceneId", "seed"] {
            if set(op, key) {
                plan.insert(key.into(), op[key].clone());
            }
        }
        plan.insert("name".into(), json!(format.title));
        let planned_length = plan["duration"].as_f64().unwrap_or(0.0);
        let mut last = None;
        let (_, used) = build_video_format(&plan, |fitted| {
            let (planned, made) = self.compose(fitted)?;
            last = Some(planned);
            Ok(made)
        })?;
        let mut planned = last.ok_or_else(|| refuse("The format made nothing."))?;
        let music = format!("{}-music", planned.scene_id);
        let layers = planned
            .content
            .get_mut("layers")
            .and_then(Value::as_array_mut);
        if let (Some(song), Some(layers)) = (&expanded.music, layers) {
            let record = self.sound(song)?;
            let mut layer = kino_blocks::scene::values::create_layer(
                LayerType::Audio,
                json!({
                    "name": "Music", "src": source_of(&record), "volume": 0.8,
                    "mediaSourceDuration": record.extra.get("duration").and_then(Value::as_f64).unwrap_or(0.0),
                    "mediaDuration": planned.duration,
                }),
            );
            layer.insert("id".into(), json!(music));
            layers.retain(|layer| layer["id"] != music.as_str());
            layers.push(Value::Object(layer));
        }
        let cues: Vec<(String, f64)> = expanded
            .cues
            .into_iter()
            .filter_map(|(name, beat)| Some((name, round(planned.beats.get(beat)?.1))))
            .collect();
        let shown: Vec<String> = cues.iter().map(|(n, t)| format!("{n} {t}")).collect();
        let longer = used["duration"].as_f64().unwrap_or(0.0) - planned_length;
        planned.notes.push(format!(
            "format {}: cues {}{}{}",
            format.name,
            shown.join(", "),
            if expanded.music.is_some() {
                "; music under it"
            } else {
                ""
            },
            if longer > 1e-6 {
                format!(
                    "; {} s longer than planned so the copy can be read",
                    round(longer)
                )
            } else {
                String::new()
            }
        ));
        let mut made = expansion(planned);
        let cues: Vec<Value> = cues
            .into_iter()
            .map(|(name, time)| json!({ "name": name, "time": time, "kind": "marker" }))
            .collect();
        made.operations
            .push(json!({ "type": "set_cues", "cues": cues }));
        Ok(made)
    }

    fn sound(&self, name: &str) -> Made<MediaRecord> {
        let all = self.library.read_all_records().unwrap_or_default();
        let sounds: Vec<MediaRecord> = all
            .into_iter()
            .filter(|record| {
                let mime = record.mime.as_deref().unwrap_or_default();
                is_sound(mime) || mime.starts_with("video/")
            })
            .collect();
        let named = |record: &MediaRecord| record.name.clone().unwrap_or_default();
        let found = sounds.iter().find(|record| {
            record.id == name
                || source_of(record) == name
                || named(record).eq_ignore_ascii_case(name)
        });
        found.cloned().ok_or_else(|| {
            let names: Vec<String> = sounds.iter().map(named).collect();
            let words = format!(
                "No imported sound \"{name}\" for the music slot (library {{topic:\"media\"}} lists them)."
            );
            unknown(words, name, &names)
        })
    }

    // ---- variants ----

    fn variants(&self, op: &Object) -> Made<DocExpansion> {
        let source = find_scene(self.doc, text(op, "sceneId").unwrap_or_default())?;
        let Some(saved) = source.composition.as_ref() else {
            return Err(refuse(format!(
                "variants works on a scene made by compose; {} was not.",
                label(source)
            )));
        };
        if let Some(variant) = source.variant.as_ref().filter(|v| v.of != source.id) {
            return Err(refuse(format!(
                "{} is a variant of {}; make variants of {}.",
                source.id, variant.of, variant.of
            )));
        }
        let vary = text(op, "vary").unwrap_or("layout");
        let base = composition_input(&Object::new(), Some(source));
        let changes = self.changes(source, &base, vary, op)?;
        let set = self.variant_set(source, vary);
        let layers = layers_of(source)?;
        let backdrop = names_in(saved.get("backdrop"));
        let own: Vec<Object> = layers
            .into_iter()
            .filter(|layer| instance(layer).is_none() && !backdrop.contains(layer_id(layer)))
            .collect();
        let prefix = id_base(source);
        let mut taken = ids_in_document(self.doc, None);
        let mut place = self.doc.scenes.iter().position(|s| s.id == source.id);
        let mut notes = Vec::new();
        let mut made = Vec::new();
        let mut operations = vec![json!({
            "type": "update_scene", "sceneId": source.id,
            "properties": { "variant": { "of": source.id, "set": set, "label": "Original", "vary": vary } },
        })];
        // vary "deck": edit deals the project's next decks into the op (`decks`) before it is built.
        let decks: &[Value] = match op.get("decks").and_then(Value::as_array) {
            Some(decks) if vary == "deck" => decks,
            _ => &[],
        };
        let mut number = 2;
        for (index, (title, input)) in changes.into_iter().enumerate() {
            let deck = decks.get(index);
            while taken.contains(&format!("{prefix}-v{number}")) {
                number += 1;
            }
            let suffix = format!("-v{number}");
            let id = format!("{prefix}{suffix}");
            taken.insert(id.clone());
            let mut composition = read_compose(&input)?;
            let brand = self.brand(text(&composition, "brand"))?;
            if let Some(brand) = brand {
                composition.insert("brand".into(), json!(brand.name));
            }
            let look = text(&composition, "look")
                .unwrap_or(LEGACY_LOOK)
                .to_string();
            let faces = self.faces(&self.picked_type(brand).fonts, &look, &mut notes)?;
            let mut copies = copy_layers(&own, &suffix);
            clash(&copies, &taken, "variant's layers")?;
            taken.extend(ids_in(&copies));
            let brand_value = brand.and_then(|brand| serde_json::to_value(brand).ok());
            let media = |name: &str| self.media(name);
            let reduced = input.get("reduced") == Some(&json!(true));
            let logo = self.logo(brand)?;
            let compose = |composition: &Object| {
                compose_scene(
                    composition,
                    &ComposeOptions {
                        fonts: self.fonts,
                        media: &media,
                        brand: brand_value.as_ref(),
                        faces: faces.clone(),
                        logo: logo.clone(),
                        scene_id: &prefix,
                        taken: taken.clone(),
                        suffix: &suffix,
                        renumber: true,
                        reduced,
                        own_roles: roles_of(&own),
                    },
                )
            };
            let built = match deck {
                // A beat whose recipe does not offer the deck's entrance keeps its own.
                Some(_) => deck_variant::compose_lenient(composition, compose),
                None => compose(&composition),
            };
            let mut result = built.map_err(|error| refuse(format!("{title}: {error}")))?;
            beat_programs::add(&mut result, &copies, &taken, self.fonts)?;
            taken.extend(ids_in(&result.layers));
            if let Some(deck) = deck {
                let frame = (result.style.frame.width, result.style.frame.height);
                let base = format!("{prefix}-deck{suffix}");
                let (added, finished) = deck_variant::deck_finish(
                    &mut result.layers,
                    deck,
                    frame,
                    result.duration,
                    &base,
                    &mut taken,
                );
                result.layers.extend(added);
                let (_, mut shown) = deck_variant::deck_composition(&Object::new(), deck);
                for tag in finished {
                    if !shown.contains(&tag) {
                        shown.push(tag);
                    }
                }
                let names = deck_variant::card_names(deck);
                let left: Vec<&String> =
                    names.iter().filter(|name| !shown.contains(name)).collect();
                let built = if shown.is_empty() {
                    "its seed only".to_string()
                } else {
                    shown.join(", ")
                };
                let left = if left.is_empty() {
                    String::new()
                } else {
                    let left: Vec<&str> = left.iter().map(|name| name.as_str()).collect();
                    format!("; left to build: {}", left.join(", "))
                };
                notes.push(format!("{id}: deck {} built {built}{left}", deck["seed"]));
            }
            if vary == "format" {
                // The agent's own layers keep their place in proportion to the new frame.
                let frame = result.style.frame;
                for layer in copies.iter_mut().filter(|layer| !set_parent(layer)) {
                    keep_place(layer, "x", "width", frame.width / source.width);
                    keep_place(layer, "y", "height", frame.height / source.height);
                }
            }
            let mut scene = composed_frame(&result);
            scene.extend(composed_content(&result, reduced));
            let layers = [&result.layers[..], &copies[..]].concat();
            let name: String = format!("{} \u{b7} {title}", source.name)
                .chars()
                .take(120)
                .collect();
            scene.insert("layers".into(), json!(layers));
            scene.insert("assertions".into(), assertions(&id, result.assertions)?);
            scene.insert("id".into(), json!(id));
            scene.insert("name".into(), json!(name));
            let mut variant = json!({ "of": source.id, "set": set, "label": title, "vary": vary });
            if let Some(deck) = deck {
                let cards = deck["cards"].as_array().into_iter().flatten();
                variant["deck"] = json!({
                    "seed": deck["seed"], "reroll": deck["reroll"],
                    "cards": cards.map(|card| card["tag"].clone()).collect::<Vec<_>>(),
                    "setPiece": deck["setPiece"]["name"],
                });
            }
            scene.insert("variant".into(), variant);
            if let Some(drift) = &source.drift {
                scene.insert("drift".into(), drift.clone());
            }
            place = place.map(|place| place + 1);
            operations.push(json!({ "type": "add_scene", "index": place, "properties": scene }));
            made.push(format!("{id} ({title})"));
        }
        let first = made
            .first()
            .and_then(|line| line.split(' ').next())
            .unwrap_or_default();
        notes.push(format!(
            "variants {set}: {}. look {{mode:\"variants\", scene:\"{first}\"}} shows them beside the original; pick_variant {{scene}} marks the one to keep.",
            made.join(", ")
        ));
        Ok(DocExpansion { operations, notes })
    }

    // What each variant changes: its label and the composition to build.
    fn changes(
        &self,
        source: &Scene,
        base: &Object,
        vary: &str,
        op: &Object,
    ) -> Made<Vec<(String, Object)>> {
        let with = |key: &str, value: Value| {
            let mut input = base.clone();
            input.insert(key.into(), value);
            input
        };
        let look = text(base, "look").unwrap_or(LEGACY_LOOK);
        if vary == "format" {
            let own = (source.width, source.height);
            let size = |name: &str| -> Made<(f64, f64)> {
                let format = parse_format(Some(name))?;
                Ok((f64::from(format.width), f64::from(format.height)))
            };
            let asked: Vec<String> = match op.get("formats") {
                Some(Value::Array(list)) if (1..=5).contains(&list.len()) => {
                    let names = list.iter().filter_map(Value::as_str);
                    names.map(str::to_string).collect()
                }
                Some(_) => {
                    let words = "formats is a list of 1 to 5 formats, such as [\"9:16\", \"1:1\", \"4:5\"].";
                    return Err(refuse(words));
                }
                None => names_of(
                    USUAL_FORMATS
                        .into_iter()
                        .filter(|name| size(name).ok() != Some(own)),
                ),
            };
            let mut seen = Vec::new();
            for name in &asked {
                let size = size(name)?;
                if size == own {
                    let words = format!("{name} is {}'s own format; leave it out.", label(source));
                    return Err(refuse(words));
                }
                if seen.contains(&size) {
                    return Err(refuse(format!("{name} is in formats twice.")));
                }
                seen.push(size);
            }
            return Ok(asked
                .into_iter()
                .map(|name| (format!("Format {name}"), with("format", json!(name))))
                .collect());
        }
        if set(op, "formats") {
            return Err(refuse("formats goes with vary:\"format\"."));
        }
        let most = match vary {
            "layout" => 5,
            "deck" => MOST_DECKS,
            "timing" => FEELS.len() - 1,
            _ => LOOKS.len() - 1,
        };
        let count = match op.get("count").filter(|count| !count.is_null()) {
            None => most.min(3),
            Some(count) => count
                .as_u64()
                .map(|count| count as usize)
                .filter(|count| (1..=most).contains(count))
                .ok_or_else(|| refuse(format!("count is 1 to {most} for vary {vary}.")))?,
        };
        Ok(match vary {
            // Each variant is the composition made again with one of the project's next decks.
            "deck" => {
                let decks = op.get("decks").and_then(Value::as_array);
                let decks: Vec<&Value> = decks.into_iter().flatten().take(count).collect();
                if decks.is_empty() {
                    let words = "vary \"deck\" needs the project's deck: notes {action:\"deck\"} deals one.";
                    return Err(refuse(words));
                }
                decks
                    .into_iter()
                    .map(|deck| {
                        let (input, _) = deck_variant::deck_composition(base, deck);
                        (deck_variant::deck_label(deck), input)
                    })
                    .collect()
            }
            "layout" => (1..=count)
                .map(|index| {
                    let step = 7.0 * index as f64;
                    let mut input = base.clone();
                    let later = |seed: Option<&Value>| {
                        let seed = seed.and_then(Value::as_f64).unwrap_or(1.0) + step;
                        json!(seed as u64)
                    };
                    let seed = later(base.get("seed"));
                    input.insert("seed".into(), seed);
                    let beats = input.get_mut("beats").and_then(Value::as_array_mut);
                    for beat in beats.into_iter().flatten().filter_map(Value::as_object_mut) {
                        if beat.contains_key("seed") {
                            let seed = later(beat.get("seed"));
                            beat.insert("seed".into(), seed);
                        }
                    }
                    (format!("Layout {}", index + 1), input)
                })
                .collect(),
            "timing" => {
                let brand = self.brand(text(base, "brand"))?;
                let brand = brand.and_then(|brand| serde_json::to_value(brand).ok());
                let feel = text(base, "feel");
                let style = style_with(look, brand.as_ref(), frame_of(source), None, feel)?;
                FEELS
                    .into_iter()
                    .filter(|feel| *feel != style.feel.name)
                    .take(count)
                    .map(|feel| (format!("Feel: {feel}"), with("feel", json!(feel))))
                    .collect()
            }
            _ => LOOKS
                .iter()
                .filter(|other| other.name != look)
                .take(count)
                .map(|other| {
                    (
                        format!("Look: {}", other.name),
                        with("look", json!(other.name)),
                    )
                })
                .collect(),
        })
    }

    // The name a new set of variants shares: "<scene>-<vary>", numbered when taken.
    fn variant_set(&self, source: &Scene, vary: &str) -> String {
        let base = format!("{}-{vary}", id_base(source));
        let taken = |set: &str| {
            let mut sets = self.doc.scenes.iter().filter_map(|s| s.variant.as_ref());
            sets.any(|variant| variant.set == set)
        };
        let mut set = base.clone();
        let mut number = 2;
        while taken(&set) {
            set = format!("{base}-{number}");
            number += 1;
        }
        set
    }

    // ---- apply_look ----

    // A composed scene is made again with the look; another scene takes its background color.
    fn apply_look(&self, op: &Object) -> Made<DocExpansion> {
        let looks = names_of(LOOKS.iter().map(|look| look.name));
        let Some(name) = text(op, "look") else {
            return Err(refuse(format!(
                "apply_look needs look: one of {}.",
                looks.join(", ")
            )));
        };
        let look = look_named(name).map_err(|error| unknown(error.to_string(), name, &looks))?;
        let scene = find_scene(self.doc, text(op, "sceneId").unwrap_or_default())?;
        if scene.composition.is_some() {
            let mut change = op.clone();
            change.insert("look".into(), json!(look.name));
            return Ok(expansion(self.compose(&change)?.0));
        }
        let style = style_with(look.name, None, frame_of(scene), None, None)?;
        let background = style.paint("bg");
        Ok(DocExpansion {
            operations: vec![set_background(scene, background)],
            notes: vec![format!(
                "look {}: background {background}; the layers you made keep their own fonts and colors",
                look.name
            )],
        })
    }
}

fn expansion(mut planned: Planned) -> DocExpansion {
    DocExpansion {
        notes: std::mem::take(&mut planned.notes),
        operations: planned.operations(),
    }
}

fn set_background(scene: &Scene, color: &str) -> Value {
    json!({
        "type": "update_scene", "sceneId": scene.id,
        "properties": { "background": color, "backgroundEnabled": true },
    })
}

/// Whether `color` can be read on the scene's background. A gradient is left to the check.
fn reads_on(color: &str, scene: &Scene) -> bool {
    let light = |color: &str| hex_rgba(color).map(|[r, g, b, _]| luminance([r, g, b]));
    let Paint::Solid(ground) = &scene.background else {
        return true;
    };
    match (light(color), light(ground)) {
        (Some(color), Some(ground)) if scene.background_enabled => {
            contrast_of(color, ground) >= 3.0
        }
        _ => true,
    }
}

fn frame_of(scene: &Scene) -> Frame {
    Frame {
        width: scene.width,
        height: scene.height,
    }
}

fn update_layers(scene: &str, layers: Vec<Object>, assertions: Value) -> Value {
    json!({
        "type": "update_scene", "sceneId": scene,
        "properties": { "layers": layers, "assertions": assertions },
    })
}

fn is_sound(mime: &str) -> bool {
    mime.starts_with("audio/")
}

fn source_of(record: &MediaRecord) -> String {
    let address = || format!("/api/media/{}", record.id);
    record.src.clone().unwrap_or_else(address)
}

/// The style spec's headline and text families, or none.
fn style_families(style: Option<&Value>) -> Vec<String> {
    let family = |slot: &str| style?.get("fonts")?.get(slot)?.get("family")?.as_str();
    let (display, caption) = (family("display"), family("caption"));
    match (display.or(caption), caption.or(display)) {
        (Some(display), Some(body)) => names_of([display, body]),
        _ => vec![],
    }
}

/// Every family the brand kits and the style spec name.
pub fn picked_families(doc: &Document, style: Option<&Value>) -> BTreeSet<String> {
    let brands = doc.brands.iter().flatten();
    let fonts = brands.flat_map(|brand| brand.fonts.iter().flatten());
    fonts
        .map(|font| font.family.clone())
        .chain(style_families(style))
        .collect()
}

fn names_in(list: Option<&Value>) -> BTreeSet<String> {
    let list = list.and_then(Value::as_array).into_iter().flatten();
    list.filter_map(Value::as_str).map(str::to_string).collect()
}

/// The names of everything a saved composition made: its background, beats and wipe bars.
fn made_by_compose(composition: &Value) -> BTreeSet<String> {
    let mut made = names_in(composition.get("backdrop"));
    let beats = composition.get("beats").and_then(Value::as_array);
    for beat in beats.into_iter().flatten() {
        let Some(id) = beat["id"].as_str() else {
            continue;
        };
        made.insert(id.to_string());
        if let Some(transition) = beat["transition"].as_str() {
            made.insert(format!("{id}-{transition}-bar"));
        }
    }
    made
}

fn composed_frame(made: &Composed) -> Object {
    kino_blocks::scene::values::object(json!({
        "width": made.style.frame.width, "height": made.style.frame.height,
        "duration": made.duration, "background": made.background, "backgroundEnabled": true,
    }))
}

/// The composition to save: what was asked, and the layers that belong to no recipe.
fn composed_content(made: &Composed, reduced: bool) -> Object {
    let mut saved = made.composition.clone();
    if reduced {
        saved.insert("reduced".into(), json!(true));
    }
    let backdrop: Vec<&str> = made
        .layers
        .iter()
        .filter(|layer| instance(layer).is_none())
        .map(layer_id)
        .collect();
    saved.insert("backdrop".into(), json!(backdrop));
    [("composition".to_string(), Value::Object(saved))]
        .into_iter()
        .collect()
}

fn set_parent(layer: &Object) -> bool {
    text(layer, "parentId").is_some_and(|parent| !parent.is_empty())
}

fn keep_place(layer: &mut Object, at: &str, size: &str, grow: f64) {
    let number = |key: &str| layer.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let half = number(size) / 2.0;
    let place = ((number(at) + half) * grow - half).round();
    layer.insert(at.into(), json!(place));
}

/// Copies of layers with `suffix` on every layer and animation ID and on what points at them:
/// "title" becomes "title-v2", and its "title.in" becomes "title-v2.in".
fn copy_layers(layers: &[Object], suffix: &str) -> Vec<Object> {
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for layer in layers {
        let id = layer_id(layer);
        names.insert(id.to_string(), format!("{id}{suffix}"));
        for animation in ids_in([layer]).into_iter().skip(1) {
            let renamed = match animation.strip_prefix(&format!("{id}.")) {
                Some(rest) => format!("{id}{suffix}.{rest}"),
                None if is_uuid_like(&animation) => uuid::Uuid::new_v4().to_string(),
                None => format!("{animation}{suffix}"),
            };
            names.insert(animation, renamed);
        }
    }
    let rename = |map: &mut Object, key: &str| {
        let next = text(map, key).and_then(|id| names.get(id)).cloned();
        if let Some(next) = next {
            map.insert(key.into(), json!(next));
        }
    };
    fn each_animation(list: Option<&mut Value>, change: &dyn Fn(&mut Object)) {
        let list = list.and_then(Value::as_array_mut).into_iter().flatten();
        for animation in list.filter_map(Value::as_object_mut) {
            change(animation);
            each_animation(animation.get_mut("animations"), change);
        }
    }
    let mut copies = layers.to_vec();
    for copy in &mut copies {
        rename(copy, "id");
        rename(copy, "parentId");
        each_animation(copy.get_mut("animations"), &|animation| {
            rename(animation, "id")
        });
    }
    copies
}
