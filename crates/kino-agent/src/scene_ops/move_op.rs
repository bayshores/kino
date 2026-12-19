//! The `move` op: a set piece built from the scene's layers (the moves in
//! `kino_blocks::scene::moves`). The same id again takes away what the move made before and makes
//! it again from its saved settings plus the changes; `remove:true` takes it away.
//! Port of the move steps in `backend/agent/blocks.mjs` and `backend/agent/blocks-translate.mjs`.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use kino_anim::{media_frame_state, media_playback_range, media_scene_time};
use kino_blocks::scene::moves::fields::{SHEETS, Sheet, read_input};
use kino_blocks::scene::moves::ink::AlphaGrid;
use kino_blocks::scene::moves::run_named;
use kino_blocks::scene::moves::runner::{ALIGNS, Align, Facts, MoveOptions};
use kino_blocks::scene::moves::sheet_named;
use kino_blocks::scene::moves::stage::MoveScene;
use kino_blocks::scene::style::{Face, Faces, style_with};
use kino_blocks::scene::values::{Object, round};
use kino_render_gpu::FfmpegPipeConfig;
use kino_schema::{Document, FrameRate, Layer, LayerType, Scene, SceneMove};
use kino_store::{MediaLibrary, MediaRecord};
use serde_json::{Value, json};

use super::{
    LEGACY_LOOK, Made, Refused, SceneBuilder, find_scene, frame_of, good_id, ids_in, names_of,
    refuse, source_of, text,
};
use crate::doc_ops::DocExpansion;
use crate::refs::{RefKind, RefResolver, closest};
use crate::times::{ids_in_document, resolve_at};

/// What every move takes besides its own fields.
const MOVE_KEYS: [&str; 8] = [
    "at", "align", "dur", "seed", "reduced", "look", "brand", "feel",
];

/// A move field's key in an op: `layer` and `layers` arrive as layerId and layerIds.
fn op_key(key: &str) -> String {
    match key {
        "layer" => "layerId".into(),
        "layers" => "layerIds".into(),
        key => key.into(),
    }
}

fn sheet_of(name: &str) -> Result<&'static Sheet, Refused> {
    sheet_named(name).ok_or_else(|| {
        let names = names_of(SHEETS.iter().map(|sheet| sheet.name.as_str()));
        (
            format!("No move \"{name}\". library {{topic:\"moves\"}} lists them."),
            closest(name, &names, 3),
        )
    })
}

/// The move's own fields in an op, under the move's names.
fn move_input(sheet: &Sheet, op: &Object) -> Object {
    let mut input = Object::new();
    for field in &sheet.fields {
        if let Some(value) = op.get(&op_key(&field.key)) {
            input.insert(field.key.clone(), value.clone());
        }
    }
    input
}

fn stored_in<'a>(doc: &'a Document, id: &str) -> Option<&'a kino_schema::Scene> {
    doc.scenes
        .iter()
        .find(|scene| scene.moves.iter().flatten().any(|entry| entry.id == id))
}

fn same_move(entry: &SceneMove, sheet: &Sheet) -> bool {
    sheet_named(&entry.name).map_or(entry.name.as_str(), |found| found.name.as_str()) == sheet.name
}

/// The moves of this kind already on the same layers (and at the same time, with `same_time`).
/// A move that names no layer has no identity beyond its time: two are never a repeat.
fn same_layer_moves<'a>(
    doc: &'a Document,
    sheet: &Sheet,
    op: &Object,
    same_time: bool,
) -> Vec<&'a SceneMove> {
    let layered: Vec<&str> = sheet
        .fields
        .iter()
        .filter(|field| ["layer", "layers", "target", "stops"].contains(&field.kind.as_str()))
        .map(|field| field.key.as_str())
        .collect();
    let given = |key: &str| op.get(&op_key(key)).filter(|value| !value.is_null());
    if !layered.iter().any(|key| given(key).is_some()) {
        return vec![];
    }
    let null = Value::Null;
    let moves = doc
        .scenes
        .iter()
        .flat_map(|scene| scene.moves.iter().flatten());
    moves
        .filter(|entry| same_move(entry, sheet))
        .filter(|entry| {
            !same_time || entry.settings.get("at").unwrap_or(&null) == op.get("at").unwrap_or(&null)
        })
        .filter(|entry| {
            layered.iter().all(|key| {
                entry.settings.get(*key).unwrap_or(&null) == op.get(&op_key(key)).unwrap_or(&null)
            })
        })
        .collect()
}

/// Checks a move op and fixes its id and scene, so the ops after it in the same edit can use them.
pub(super) fn prepare_move(
    op: &mut Object,
    doc: &Document,
    resolver: &mut RefResolver,
    default_scene: &str,
) -> Result<(), Refused> {
    if !op.contains_key("name")
        && let Some(name) = op.remove("move")
    {
        op.insert("name".into(), name);
    }
    let name = text(op, "name").filter(|name| !name.is_empty()).ok_or_else(|| {
        let words = "move needs name, such as zoom-through (library {topic:\"moves\"} lists them). To move a layer on the canvas, use update_layer, or add_animation {preset:\"move\"}.";
        (words.to_string(), vec![])
    })?;
    let sheet = sheet_of(name)?;
    let own: Vec<String> = sheet
        .fields
        .iter()
        .map(|field| op_key(&field.key))
        .collect();
    // A field of another move is refused; the keys every move takes never are.
    let every: BTreeSet<String> = SHEETS
        .iter()
        .flat_map(|sheet| sheet.fields.iter().map(|field| op_key(&field.key)))
        .collect();
    let keys: Vec<String> = op.keys().cloned().collect();
    for key in &keys {
        if every.contains(key) && !own.contains(key) && !MOVE_KEYS.contains(&key.as_str()) {
            let shown = match key.as_str() {
                "layerId" => "layer",
                "layerIds" => "layers",
                key => key,
            };
            let fields: Vec<String> = sheet.fields.iter().map(|field| field.key.clone()).collect();
            return Err((
                format!(
                    "move {} has no field \"{shown}\". Its fields: {}.",
                    sheet.name,
                    fields.join(", ")
                ),
                closest(shown, &fields, 3),
            ));
        }
    }

    // Layer fields name the scene's layers: names and codes become IDs.
    let mut refs: Vec<String> = Vec::new();
    let layer_ref = |raw: &str| {
        resolver
            .resolve(raw, RefKind::Layer)
            .map_err(|error| (error.message, error.suggestions))
    };
    for field in &sheet.fields {
        let key = op_key(&field.key);
        let Some(value) = op.get(&key).cloned() else {
            continue;
        };
        let one = |entry: &Value, refs: &mut Vec<String>| -> Result<Value, Refused> {
            match entry {
                Value::String(raw) => {
                    let id = layer_ref(raw)?;
                    refs.push(id.clone());
                    Ok(json!(id))
                }
                Value::Object(map) if map.get("layer").is_some_and(Value::is_string) => {
                    let id = layer_ref(map["layer"].as_str().unwrap_or_default())?;
                    refs.push(id.clone());
                    let mut map = map.clone();
                    map.insert("layer".into(), json!(id));
                    Ok(Value::Object(map))
                }
                other => Ok(other.clone()),
            }
        };
        let fixed = match field.kind.as_str() {
            "layer" if value.is_string() => one(&value, &mut refs)?,
            "target" if value.is_object() => one(&value, &mut refs)?,
            "stops" => match &value {
                Value::Array(list) if !(list.len() == 2 && list.iter().all(Value::is_number)) => {
                    let mut out = Vec::with_capacity(list.len());
                    for entry in list {
                        out.push(one(entry, &mut refs)?);
                    }
                    Value::Array(out)
                }
                other => one(other, &mut refs)?,
            },
            "layers" => {
                let Value::Array(list) = &value else {
                    return Err((
                        format!(
                            "{} {} is a list of layer names or codes.",
                            sheet.name, field.key
                        ),
                        vec![],
                    ));
                };
                let mut out = Vec::with_capacity(list.len());
                for entry in list {
                    out.push(match entry {
                        Value::String(_) => one(entry, &mut refs)?,
                        other => other.clone(),
                    });
                }
                Value::Array(out)
            }
            _ => continue,
        };
        op.insert(key, fixed);
    }

    // remove:true takes a move away: its own layers and the animations it put on yours.
    if let Some(remove) = op.get("remove") {
        if remove != &json!(true) {
            let words = "remove is true (to take the move away) or left out.";
            return Err((words.to_string(), vec![]));
        }
        let Some(scene) = text(op, "id").and_then(|id| stored_in(doc, id)) else {
            let made: Vec<String> = doc
                .scenes
                .iter()
                .flat_map(|scene| scene.moves.iter().flatten())
                .filter(|entry| same_move(entry, sheet))
                .map(|entry| entry.id.clone())
                .collect();
            let listed = if made.is_empty() {
                " (there are none)".to_string()
            } else {
                format!(" ({})", made.join(", "))
            };
            return Err((
                format!(
                    "remove needs the id of a {} move in this project{listed}.",
                    sheet.name
                ),
                made,
            ));
        };
        op.insert("sceneId".into(), json!(scene.id));
        return Ok(());
    }

    match op.get("id") {
        Some(Value::String(id)) if good_id(id) => {}
        Some(_) => {
            let words = "id must be 1 to 48 letters, digits, dashes or underscores.";
            return Err((words.to_string(), vec![]));
        }
        None => {
            // The same move sent again (same name, same layers, same time) replaces the earlier
            // one instead of stacking a second copy; a different time or layer adds another.
            if let Some(repeated) = same_layer_moves(doc, sheet, op, true).first() {
                op.insert("id".into(), json!(repeated.id));
                op.insert("replaces".into(), json!(true));
            } else {
                let taken = |id: &str| {
                    stored_in(doc, id).is_some()
                        || resolver.move_taken(id)
                        || [RefKind::Scene, RefKind::Layer, RefKind::Animation]
                            .into_iter()
                            .any(|kind| resolver.exists(kind, id))
                };
                let id = (1..500)
                    .map(|number| match number {
                        1 => sheet.name.clone(),
                        n => format!("{}-{n}", sheet.name),
                    })
                    .find(|id| !taken(id));
                if let Some(id) = id {
                    op.insert("id".into(), json!(id));
                }
                // The receipt names an earlier one on the same layers and the call that moves it.
                if let Some(earlier) = same_layer_moves(doc, sheet, op, false).first() {
                    op.insert(
                        "earlier".into(),
                        json!({ "id": earlier.id, "settings": earlier.settings }),
                    );
                }
            }
        }
    }
    let id = text(op, "id").unwrap_or_default().to_string();
    resolver.take_move(&id);
    let again = stored_in(doc, &id);
    if !op.contains_key("sceneId") {
        let scene = again
            .map(|scene| scene.id.clone())
            .or_else(|| {
                refs.iter()
                    .find_map(|r| resolver.scene_of_layer(r).map(str::to_string))
            })
            .unwrap_or_else(|| default_scene.to_string());
        op.insert("sceneId".into(), json!(scene));
    }
    if again.is_none() && sheet.needs_at && !op.contains_key("at") {
        return Err((
            format!(
                "{} needs at: when it starts (seconds, or a time such as \"cue:drop\").",
                sheet.name
            ),
            vec![],
        ));
    }
    if let Some(seed) = op.get("seed") {
        let whole = seed
            .as_f64()
            .filter(|s| s.fract() == 0.0 && (1.0..=1e6).contains(s));
        if whole.is_none() {
            return Err(("seed is a whole number from 1 to 1000000.".into(), vec![]));
        }
    }
    // Fields are checked now when the move is new; a move made again may give only what changes.
    if again.is_none() {
        read_input(sheet, &move_input(sheet, op)).map_err(|error| (error.to_string(), vec![]))?;
    }
    // A move's layers (<id>-caret, <id>-w1) can be named by the ops after it in the same edit.
    let scene = text(op, "sceneId").unwrap_or_default().to_string();
    resolver.declare_layer_prefix(format!("{id}-"), scene);
    Ok(())
}

/// The font the project's own text uses most (not text a move or recipe made): its heaviest
/// weight for headlines, its most used weight for the rest.
fn project_faces(doc: &Document) -> Option<Faces> {
    struct Count {
        family: String,
        source: String,
        count: usize,
        weights: Vec<(f64, usize)>,
    }
    let mut counts: Vec<Count> = Vec::new();
    for layer in doc.scenes.iter().flat_map(|scene| &scene.layers) {
        let family = layer.font_family.as_str();
        let made = layer.move_ref.is_some() || layer.recipe.is_some();
        if layer.layer_type != LayerType::Text || made || family.is_empty() {
            continue;
        }
        let source = layer.font_source.clone();
        let at = match counts
            .iter()
            .position(|c| c.family == family && c.source == source)
        {
            Some(at) => at,
            None => {
                counts.push(Count {
                    family: family.into(),
                    source,
                    count: 0,
                    weights: vec![],
                });
                counts.len() - 1
            }
        };
        let entry = &mut counts[at];
        entry.count += 1;
        let weight = layer.font_weight;
        match entry.weights.iter_mut().find(|(w, _)| *w == weight) {
            Some((_, n)) => *n += 1,
            None => entry.weights.push((weight, 1)),
        }
    }
    // The first of the most used, as a stable sort keeps it.
    let best = counts.iter().fold(None::<&Count>, |best, c| match best {
        Some(b) if b.count >= c.count => Some(b),
        _ => Some(c),
    })?;
    let face = |weight: f64| Face {
        family: best.family.clone(),
        source: best.source.clone(),
        weight,
        style: "normal".into(),
    };
    let heaviest = best
        .weights
        .iter()
        .map(|(w, _)| *w)
        .fold(f64::MIN, f64::max);
    let most = best
        .weights
        .iter()
        .fold(None::<&(f64, usize)>, |best, w| match best {
            Some(b) if b.1 >= w.1 => Some(b),
            _ => Some(w),
        })?;
    Some(Faces {
        display: face(heaviest),
        body: face(most.0),
    })
}

fn update_scene(scene: &str, stage: &MoveScene) -> Value {
    json!({
        "type": "update_scene", "sceneId": scene,
        "properties": { "layers": stage.layers, "moves": stage.moves },
    })
}

/// A `set_cues` op that takes away the cues a move wrote before (those still there) and adds its
/// new ones; None when there is nothing to change.
fn cue_change(doc: &Document, old: &[String], new: &[Value]) -> Option<Value> {
    let present = |name: &String| doc.cues.iter().flatten().any(|cue| &cue.name == name);
    let remove: Vec<&String> = old.iter().filter(|name| present(name)).collect();
    let cues: Vec<Value> = new
        .iter()
        .map(|cue| json!({ "name": cue["name"], "time": round(cue["time"].as_f64().unwrap_or(0.0)), "kind": "marker" }))
        .collect();
    (!remove.is_empty() || !cues.is_empty())
        .then(|| json!({ "type": "set_cues", "remove": remove, "cues": cues }))
}

impl SceneBuilder<'_> {
    pub(super) fn move_op(&self, op: &Object) -> Made<DocExpansion> {
        let name = text(op, "name").unwrap_or_default();
        let sheet = sheet_of(name).map_err(|(words, _)| refuse(words))?;
        let id = text(op, "id").unwrap_or_default();
        let scene = find_scene(self.doc, text(op, "sceneId").unwrap_or_default())?;
        let stored = scene.moves.iter().flatten().find(|entry| entry.id == id);
        if stored.is_none() && stored_in(self.doc, id).is_some() {
            return Err(refuse(format!(
                "The move {id} is in another scene; give scene, or a new id."
            )));
        }
        if let Some(stored) = stored.filter(|stored| !same_move(stored, sheet)) {
            return Err(refuse(format!(
                "{id} was made by move {0}; use name \"{0}\" to change it, or give a new id.",
                stored.name
            )));
        }
        let records: Vec<Value> = scene
            .moves
            .iter()
            .flatten()
            .filter_map(|entry| serde_json::to_value(entry).ok())
            .collect();
        let mut stage = MoveScene::new(frame_of(scene), scene.duration, &scene.layers, records);
        // The cues a move wrote go with it and come back with it; a cue the agent set stays.
        let old_cues = stored
            .and_then(|stored| stored.cues.clone())
            .unwrap_or_default();
        if op.get("remove") == Some(&json!(true)) {
            let before = stage.layers.len();
            stage.remove(id);
            let mut operations = vec![update_scene(&scene.id, &stage)];
            operations.extend(cue_change(self.doc, &old_cues, &[]));
            let notes = vec![format!(
                "removed move {id}: {} of its layers and the animations it put on your layers (your layers keep their place in the stack)",
                before - stage.layers.len()
            )];
            return Ok(DocExpansion { operations, notes });
        }

        let mut settings: Object = stored
            .map(|stored| stored.settings.clone().into_iter().collect())
            .unwrap_or_default();
        for key in MOVE_KEYS {
            if let Some(value) = op.get(key) {
                settings.insert(key.into(), value.clone());
            }
        }
        settings.extend(move_input(sheet, op));
        settings.retain(|_, value| !value.is_null());
        let raw: Object = sheet
            .fields
            .iter()
            .filter_map(|field| Some((field.key.clone(), settings.get(&field.key)?.clone())))
            .collect();
        let input = read_input(sheet, &raw)?;
        if sheet.needs_at && !settings.contains_key("at") {
            return Err(refuse(format!("{} needs at: when it starts.", sheet.name)));
        }

        // What the move made before is taken away first, so it times itself against the rest.
        stage.remove(id);
        let none = Object::new();
        let composition = scene.composition.as_ref().and_then(Value::as_object);
        let composition = composition.unwrap_or(&none);
        let mut notes = Vec::new();
        let brand = self.brand(text(&settings, "brand").or(text(composition, "brand")))?;
        let picked = self.picked_type(brand);
        let given_look = text(&settings, "look").or(text(composition, "look"));
        let legacy = given_look.is_none() && stored.is_some();
        let look = match given_look {
            Some(look) => look.to_string(),
            None if legacy => LEGACY_LOOK.to_string(),
            None => {
                let (look, note) = self.seeded_look(&picked);
                settings.insert("look".into(), json!(look));
                if !self.look_told.replace(true) {
                    notes.push(format!("move {id}: {note}"));
                }
                look.to_string()
            }
        };
        // A move writes in the brand's fonts, else in the font the project's own text uses
        // (captions and titles match the rest of the video), else the style spec's, else the look's.
        let brand_fonts: Vec<(String, Option<f64>)> = brand
            .and_then(|brand| brand.fonts.as_ref())
            .map(|fonts| {
                let pair =
                    |f: &kino_schema::BrandFont| (f.family.clone(), f.weight.map(Into::into));
                fonts.iter().map(pair).collect()
            })
            .unwrap_or_default();
        let mut faces = self.faces(&brand_fonts, &look, &mut notes)?;
        if faces.is_none() {
            faces = project_faces(self.doc);
        }
        if faces.is_none() && !legacy {
            faces = self.faces(&picked.fonts, &look, &mut notes)?;
        }
        let feel = text(&settings, "feel").or(text(composition, "feel"));
        let brand_value = brand.and_then(|brand| serde_json::to_value(brand).ok());
        let style = style_with(
            &look,
            brand_value.as_ref(),
            frame_of(scene),
            faces.clone(),
            feel,
        )?;

        let mut cleared = scene.clone();
        cleared.layers = stage
            .layers
            .iter()
            .map(|layer| serde_json::from_value::<Layer>(Value::Object(layer.clone())))
            .collect::<Result<_, _>>()
            .map_err(|error| refuse(error.to_string()))?;
        let auto = json!("auto");
        let at = settings.get("at").unwrap_or(&auto);
        let start = resolve_at(at, &self.times(&cleared, BTreeSet::new())).map_err(refuse)?;
        // A move at a cue lands on it: its peak, impact or cut sits on the cue's time.
        let align = match text(&settings, "align") {
            Some(word) => Align::named(word)
                .ok_or_else(|| refuse(format!("align is one of {}.", ALIGNS.join(", "))))?,
            None if sheet.lands.is_some()
                && at
                    .as_str()
                    .is_some_and(|at| at.trim_start().starts_with("cue:")) =>
            {
                Align::Land
            }
            None => Align::Start,
        };

        let facts = self.move_facts(sheet, &cleared, start, &settings, &input, &style)?;
        let on = |from: &Object| from.get("reduced").and_then(Value::as_bool);
        let media = |name: &str| self.media(name);
        let made = run_named(
            &sheet.name,
            &MoveOptions {
                id,
                input: &input,
                scene: &stage,
                style: &style,
                fonts: self.fonts,
                start,
                align,
                dur: settings.get("dur").and_then(Value::as_f64),
                media: &media,
                logo: self.logo(brand)?,
                reduced: on(&settings).or(on(composition)).unwrap_or(false),
                seed: settings.get("seed").and_then(Value::as_f64).unwrap_or(1.0),
                brand_fonts: faces.is_some(),
                fps: self.doc.fps.map_or(30.0, FrameRate::as_f64),
                facts: &facts,
            },
        )?;

        // IDs the move made before are free again: the scene counts as it is after the removal.
        let mut taken = ids_in_document(self.doc, Some(&scene.id));
        taken.insert(scene.id.clone());
        taken.extend(ids_in(&stage.layers));
        let mut fresh = ids_in(made.added.iter().map(|(layer, _)| layer));
        let animated = made
            .animations
            .iter()
            .filter_map(|entry| entry.animation["id"].as_str());
        fresh.extend(animated.map(str::to_string));
        if let Some(clash) = fresh.iter().find(|new| taken.contains(*new)) {
            return Err(refuse(format!(
                "The ID {clash} is already used; give the move another id."
            )));
        }
        stage.place(id, &sheet.name, &settings, &made)?;
        let mut operations = vec![update_scene(&scene.id, &stage)];
        operations.extend(cue_change(self.doc, &old_cues, &made.cues));
        notes.push(self.move_note(sheet, op, id, stored.is_some(), &settings, &made));
        if made.landing.is_some() {
            notes.push("a move at a cue lands on its hit (peak, impact or cut on the at, so it starts earlier); align:\"start\" on a move starts it on its at instead".into());
        }
        Ok(DocExpansion { operations, notes })
    }

    /// What was measured in the project's files, for the moves that read it (`blocks.mjs`
    /// `applyMove`): file sizes, hold patterns, picture/cutout alpha grids (`pictureAlpha`),
    /// saved subject/people boxes (`subjectSamples`), shot colors + luma splits (`shotColor`),
    /// and saved clip events (`cueFactsOf`). Never decodes 4K; caches are bounded.
    fn move_facts(
        &self,
        sheet: &Sheet,
        scene: &Scene,
        start: f64,
        settings: &Object,
        input: &Object,
        style: &kino_blocks::scene::style::Style,
    ) -> Made<Facts> {
        let mut facts = Facts {
            bpm: self.doc.rhythm.as_ref().map(|rhythm| rhythm.bpm),
            ..Facts::default()
        };
        let records = self.records_read();
        for record in records {
            let number = |key: &str| record.extra.get(key).and_then(Value::as_f64).unwrap_or(0.0);
            let (width, height) = (number("width"), number("height"));
            for src in [source_of(record), format!("/api/media/{}", record.id)] {
                if width > 0.0 && height > 0.0 {
                    facts.sizes.insert(src.clone(), (width, height));
                }
                if let Some(holds) = record.extra.get("holds").filter(|h| !h.is_null()) {
                    facts.holds.insert(src, holds.clone());
                }
            }
        }

        // Layer IDs named by the move's fields (direct strings, arrays of strings, or objects
        // carrying a `layer` reference), plus the source layer of any named cutout.
        let mut named_ids: HashSet<String> = HashSet::new();
        for value in input.values() {
            collect_layer_ids(value, &mut named_ids);
        }
        let cutout_sources: Vec<String> = scene
            .layers
            .iter()
            .filter(|layer| named_ids.contains(&layer.id))
            .filter_map(|layer| {
                layer
                    .extra
                    .get("cutoutOf")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        named_ids.extend(cutout_sources);

        // impact-accent hit reads the hue and subject of its shot, often not named: the top-level
        // clips and pictures playing at its start.
        let hit_shot = sheet.name == "impact-accent"
            && input.get("kind").and_then(Value::as_str) == Some("hit");
        if hit_shot && !input.contains_key("layer") {
            for layer in &scene.layers {
                let visual = matches!(layer.layer_type, LayerType::Video | LayerType::Image);
                let is_cutout = layer.extra.contains_key("cutoutOf");
                let playing = layer.layer_type == LayerType::Image
                    || (layer.media_start <= start + 1e-6
                        && (layer.media_duration <= 0.0
                            || start < layer.media_start + layer.media_duration));
                if visual && layer.parent_id.is_none() && !is_cutout && playing {
                    named_ids.insert(layer.id.clone());
                }
            }
        }

        // Alpha grids for named pictures (including image cutouts) and pictures inside named
        // groups, plus video cutout alpha masks when named directly.
        if !named_ids.is_empty() {
            let group_descendants = descendant_layer_ids(&scene.layers, &named_ids);
            for layer in &scene.layers {
                if layer.src.is_empty() || facts.grids.contains_key(&layer.src) {
                    continue;
                }
                let hit = named_ids.contains(&layer.id) || group_descendants.contains(&layer.id);
                if !hit {
                    continue;
                }
                let grid = match layer.layer_type {
                    LayerType::Image => picture_alpha_grid(self.library, &layer.src),
                    LayerType::Video if layer.extra.contains_key("cutoutOf") => {
                        video_alpha_grid(self.library, layer, start, records)
                    }
                    _ => None,
                };
                if let Some(grid) = grid {
                    facts.grids.insert(layer.src.clone(), grid);
                }
            }
        }

        // Saved subject/people scans (`.subjects-v1` when saliency ran, else `.people-v1`) for
        // each named video layer (no new decode).
        for layer in &scene.layers {
            if layer.layer_type != LayerType::Video
                || layer.src.is_empty()
                || !named_ids.contains(&layer.id)
            {
                continue;
            }
            if let Some(file) = media_file_path(self.library, &layer.src) {
                let samples = crate::frame_shot_op::saved_samples(&file);
                if let Some(list) = samples.as_array()
                    && !list.is_empty()
                {
                    facts.subjects.insert(layer.id.clone(), list.clone());
                }
            }
        }

        // Dominant hue and luma thirds (`shotColor`) for named non-cutout clips/pictures when any
        // color field asks for auto measurement (or for impact-accent hit).
        let asks_hue = hit_shot
            || settings.get("color") == Some(&json!("auto"))
            || sheet.fields.iter().any(|field| {
                (field.auto == json!(true)
                    && settings
                        .get(&field.key)
                        .is_none_or(|value| value == &json!("auto")))
                    || (field.auto == json!("asked")
                        && settings.get(&field.key) == Some(&json!("auto")))
            });
        if asks_hue && !named_ids.is_empty() {
            for layer in &scene.layers {
                if !matches!(layer.layer_type, LayerType::Video | LayerType::Image)
                    || layer.src.is_empty()
                    || layer.extra.contains_key("cutoutOf")
                    || !named_ids.contains(&layer.id)
                {
                    continue;
                }
                if let Some(color) = measure_shot_color(self.library, layer, start, records) {
                    facts.shot_colors.insert(layer.id.clone(), color);
                }
            }
        }

        if sheet.needs_cue {
            let cues = serde_json::to_value(self.doc.cues.clone().unwrap_or_default())
                .unwrap_or_else(|_| json!([]));
            let events = cue_events_of(self.library, scene);
            facts.cue = Some(json!({ "at": settings.get("at"), "cues": cues, "events": events }));
        }
        // font (a display face at 700) or fontFamily (body text at 600); a fontWeight alone
        // loads that weight of the body font the move would use.
        let weight = input.get("fontWeight").and_then(Value::as_f64);
        let asked = match (text(input, "font"), text(input, "fontFamily")) {
            (Some(font), _) => Some((font.to_string(), 700.0)),
            (None, Some(family)) => Some((family.to_string(), weight.unwrap_or(600.0))),
            (None, None) => weight.map(|weight| (style.faces.body.family.clone(), weight)),
        };
        if let Some((family, weight)) = asked
            && let Some(face) = self.face(&family, weight)
        {
            facts.faces.insert(family, face);
        }
        Ok(facts)
    }

    /// The receipt line for a move.
    fn move_note(
        &self,
        sheet: &Sheet,
        op: &Object,
        id: &str,
        again: bool,
        settings: &Object,
        made: &kino_blocks::scene::moves::runner::MadeMove,
    ) -> String {
        let mut touched: Vec<&str> = Vec::new();
        for entry in &made.animations {
            if !touched.contains(&entry.layer.as_str()) {
                touched.push(&entry.layer);
            }
        }
        let cue_name = |cue: &Value| cue["name"].as_str().unwrap_or_default().to_string();
        let cue_note = match (made.cues.first(), made.cues.last()) {
            (Some(first), Some(last)) => format!(
                "; cues {} to {} (a sound on each: at \"cue:{}\")",
                cue_name(first),
                cue_name(last),
                cue_name(first)
            ),
            _ => String::new(),
        };
        let ids: Vec<&str> = made
            .added
            .iter()
            .filter_map(|(layer, _)| layer["id"].as_str())
            .collect();
        let named = if ids.is_empty() {
            String::new()
        } else {
            let more = if ids.len() > 6 {
                format!(", +{} more", ids.len() - 6)
            } else {
                String::new()
            };
            format!(" ({}{more})", ids[..ids.len().min(6)].join(", "))
        };
        let again_note = match (again, op.get("replaces") == Some(&json!(true))) {
            (false, _) => "",
            (true, true) => " (replaced: the same move on the same layers at the same time)",
            (true, false) => " (made again)",
        };
        let earlier_note = match op.get("earlier").filter(|_| !again) {
            Some(earlier) => {
                let earlier_id = earlier["id"].as_str().unwrap_or_default();
                let stays = earlier["settings"]
                    .get("at")
                    .map(|at| format!(" at {at}"))
                    .unwrap_or_default();
                let at = settings.get("at").cloned().unwrap_or(json!(made.start));
                format!(
                    "; {earlier_id} on the same layers stays{stays} (to move it instead: {{op:\"move\", name:\"{0}\", id:\"{earlier_id}\", at:{at}}}, then {{op:\"move\", name:\"{0}\", id:\"{id}\", remove:true}})",
                    sheet.name
                )
            }
            None => String::new(),
        };
        let span = made.end - made.start;
        let middle = match &made.landing {
            Some(landed) => round(landed.at + landed.late.unwrap_or(0.0)),
            None => round(made.start + span / 2.0),
        };
        let look_note = if span >= 0.1 {
            format!(
                "; look {{\"mode\":\"frame\",\"times\":[{},{middle},{}]}}",
                made.start, made.end
            )
        } else {
            String::new()
        };
        let land_note = match (&made.landing, &sheet.lands) {
            (Some(landed), Some(lands)) => format!(
                "; lands on {} s ({}; starts {} s before it)",
                round(landed.at),
                lands.on,
                landed.offset
            ),
            _ => String::new(),
        };
        let count = made.added.len();
        let animates = if touched.is_empty() {
            String::new()
        } else {
            format!(", animates {}", touched.join(", "))
        };
        let own_notes: String = made.notes.iter().map(|note| format!("; {note}")).collect();
        // Only the cut-outs that were made (an optional one is skipped where no engine or
        // subject is found).
        let layers = find_scene(self.doc, text(op, "sceneId").unwrap_or_default())
            .map(|scene| scene.layers.as_slice())
            .unwrap_or_default();
        let cuts: Vec<&str> = op
            .get("cutoutMade")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|cut| layers.iter().any(|layer| cut["id"] == layer.id.as_str()))
            .filter_map(|cut| cut["text"].as_str())
            .collect();
        let cut_note = if cuts.is_empty() {
            String::new()
        } else {
            format!("; made the subject {}", cuts.join(", "))
        };
        format!(
            "move {id}{again_note}: {}\u{2013}{} s{land_note}; {count} new layer{}{named}{animates}{cut_note}; {}{own_notes}{cue_note}{earlier_note}{look_note}",
            made.start,
            made.end,
            if count == 1 { "" } else { "s" },
            made.tags.join(", ")
        )
    }
}

/// `library {topic:"moves"}`: every move with its fields; with a name, one move's fields and an
/// example. Shared fields and fine knobs show as one "+" in the short list.
pub fn moves_library_text(name: Option<&str>) -> Result<String, Refused> {
    let shown = |sheet: &'static Sheet| sheet.fields.iter().filter(|field| !field.retired);
    let star = |required: bool| if required { "*" } else { "" };
    if let Some(name) = name {
        let sheet = sheet_of(name)?;
        let fields: Vec<String> = shown(sheet)
            .map(|f| format!("{}{}: {}", f.key, star(f.required), f.about))
            .collect();
        let length = sheet
            .lasts
            .clone()
            .unwrap_or_else(|| format!("default {}", sheet.length));
        let shortest = sheet
            .shortest
            .map(|s| format!(", at least {s}"))
            .unwrap_or_default();
        let mut example = json!({ "op": "move", "name": sheet.name });
        if let (Some(out), Some(given)) = (example.as_object_mut(), sheet.example.as_object()) {
            out.extend(given.clone());
        }
        let lines = [
            format!("{} [{}]: {}.", sheet.name, sheet.tags.join(", "), sheet.about),
            format!("fits: {}.", sheet.fits),
            format!("fields (* = required): {}.", fields.join("; ")),
            format!(
                "at{}: when it starts; dur: seconds ({length}{shortest}); seed: other choices; reduced:true (or a reduced composition): a calm version with fades, no blur sweeps.",
                star(sheet.needs_at)
            ),
            sheet.lands.as_ref().map(|lands| format!("lands: {}.", lands.on)).unwrap_or_default(),
            sheet
                .nested
                .as_ref()
                .filter(|nested| !nested.is_empty())
                .map(|nested| format!("{} may be a layer inside a group (used as itself; its parts go in that group).", nested.join(" and ")))
                .unwrap_or_default(),
            format!("example: {example}"),
            if sheet.setup.is_empty() { String::new() } else { format!("the example's layers: {}", sheet.setup) },
        ];
        return Ok(lines
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n"));
    }
    let mut lines = vec!["Moves: move {name, at, \u{2026}} on your layers, pictures, brand. * required; + more knobs (ease, speed, color, font\u{2026}). library {topic:\"moves\", name}: fields, example.".to_string()];
    for sheet in SHEETS.iter() {
        let own: Vec<String> = shown(sheet)
            .filter(|f| !f.shared && !f.knob)
            .map(|f| format!("{}{}", f.key, star(f.required)))
            .collect();
        let more = if shown(sheet).any(|f| f.shared || f.knob) {
            " +"
        } else {
            ""
        };
        lines.push(format!(
            "- {}({}{more}) [{}]: fits {}.",
            sheet.name,
            own.join(" "),
            sheet.tags.join(", "),
            sheet.fits
        ));
    }
    Ok(lines.join("\n"))
}

// ---- move measurements (picture alpha grids, shot colors, clip events) ----------------------

const ALPHA_CELLS: u32 = 64;
const ALPHA_SOLID_MIN: u8 = 160;
const SHOT_COLOR_WIDTH: u32 = 48;
const HUE_BINS: usize = 24;
const MAX_VIDEO_DECODE_EDGE: f64 = 1920.0;
const MEASUREMENT_CACHE_LIMIT: usize = 64;

type AlphaCacheKey = (PathBuf, u64, u128, i64);
type ColorCacheKey = (PathBuf, u64, u128, i64);

static ALPHA_GRID_CACHE: Mutex<Vec<(AlphaCacheKey, Option<AlphaGrid>)>> = Mutex::new(Vec::new());
static SHOT_COLOR_CACHE: Mutex<Vec<(ColorCacheKey, Option<Value>)>> = Mutex::new(Vec::new());

fn collect_layer_ids(value: &Value, out: &mut HashSet<String>) {
    match value {
        Value::String(id) if !id.is_empty() => {
            out.insert(id.clone());
        }
        Value::Array(items) => {
            for item in items {
                collect_layer_ids(item, out);
            }
        }
        Value::Object(map) => {
            if let Some(id) = map.get("layer").and_then(Value::as_str)
                && !id.is_empty()
            {
                out.insert(id.to_string());
            }
        }
        _ => {}
    }
}

fn descendant_layer_ids(layers: &[Layer], roots: &HashSet<String>) -> HashSet<String> {
    let mut found: HashSet<String> = HashSet::new();
    let mut frontier: HashSet<String> = roots.clone();
    loop {
        let mut added = false;
        for layer in layers {
            if let Some(parent) = layer.parent_id.as_deref()
                && frontier.contains(parent)
                && found.insert(layer.id.clone())
            {
                frontier.insert(layer.id.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    found
}

fn media_file_path(library: &MediaLibrary, src: &str) -> Option<PathBuf> {
    let id = kino_store::parse_media_source(src)
        .map(|parsed| parsed.id)
        .filter(|id| kino_store::is_valid_media_id(id))?;
    let path = library.media_path(&id);
    path.is_file().then_some(path)
}

fn file_stamp(path: &Path) -> Option<(u64, u128)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis());
    Some((meta.len(), mtime))
}

fn cache_get<K: PartialEq, V: Clone>(cache: &Mutex<Vec<(K, V)>>, key: &K) -> Option<V> {
    let guard = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

fn cache_put<K: PartialEq, V>(cache: &Mutex<Vec<(K, V)>>, key: K, value: V) {
    let mut guard = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
        guard.remove(pos);
    } else if guard.len() >= MEASUREMENT_CACHE_LIMIT {
        guard.remove(0);
    }
    guard.push((key, value));
}

/// Builds an `AlphaGrid` from RGBA bytes (`picture-alpha.mjs` `pictureAlpha`).
pub(crate) fn alpha_grid_from_rgba(rgba: &[u8], width: u32, height: u32) -> Option<AlphaGrid> {
    if width == 0 || height == 0 {
        return None;
    }
    let img = image::RgbaImage::from_raw(width, height, rgba.to_vec())?;
    let long = f64::from(width.max(height));
    let columns = ((f64::from(ALPHA_CELLS) * f64::from(width) / long).round() as u32).max(1);
    let rows = ((f64::from(ALPHA_CELLS) * f64::from(height) / long).round() as u32).max(1);
    let small = if columns == width && rows == height {
        img
    } else {
        image::imageops::resize(&img, columns, rows, image::imageops::FilterType::Triangle)
    };
    let solid: Vec<bool> = small
        .pixels()
        .map(|px| px.0[3] >= ALPHA_SOLID_MIN)
        .collect();
    Some(AlphaGrid {
        columns: columns as usize,
        rows: rows as usize,
        solid,
    })
}

fn picture_alpha_grid(library: &MediaLibrary, src: &str) -> Option<AlphaGrid> {
    let path = media_file_path(library, src)?;
    let (len, mtime) = file_stamp(&path)?;
    let key = (path.clone(), len, mtime, -1);
    if let Some(cached) = cache_get(&ALPHA_GRID_CACHE, &key) {
        return cached;
    }
    let grid = image::open(&path)
        .ok()
        .map(|img| img.to_rgba8())
        .and_then(|img| alpha_grid_from_rgba(img.as_raw(), img.width(), img.height()));
    cache_put(&ALPHA_GRID_CACHE, key, grid.clone());
    grid
}

/// Returns saved video dimensions `(width, height)` when present and positive on the media record.
fn saved_video_dimensions(
    records: &[MediaRecord],
    library: &MediaLibrary,
    src: &str,
) -> Option<(f64, f64)> {
    let from_list = records
        .iter()
        .find(|r| r.src.as_deref() == Some(src) || format!("/api/media/{}", r.id) == src);
    let fallback;
    let record = match from_list {
        Some(r) => Some(r),
        None => {
            fallback = kino_store::parse_media_source(src)
                .and_then(|p| library.read_record(&p.id).ok().flatten());
            fallback.as_ref()
        }
    }?;
    let w = record.extra.get("width").and_then(Value::as_f64)?;
    let h = record.extra.get("height").and_then(Value::as_f64)?;
    (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w, h))
}

/// Decodes one small raw RGBA frame directly from a video file at `source_time` (no PNG
/// encode-then-decode), serialized so FFmpeg never runs in parallel, selecting `libvpx-vp9` or
/// `libvpx` before `-i` for alpha WebM cutouts so FFmpeg preserves transparency, and failing
/// closed on 4K or unprobed clips.
fn decode_small_video_frame(
    path: &Path,
    known_dims: Option<(f64, f64)>,
    need_alpha: bool,
    source_time: f64,
    target_edge: u32,
    fit_long_edge: bool,
) -> Option<image::RgbaImage> {
    let _guard = crate::review::SHOT_DETECT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let ffmpeg = FfmpegPipeConfig::default();
    // Probe headers (no pixel decode) when dimensions are unknown or when we need alpha so we can
    // select libvpx-vp9 / libvpx before `-i` (FFmpeg's built-in VP8/VP9 decoders drop alpha).
    let probe = if known_dims.is_none() || need_alpha {
        kino_render_gpu::ffmpeg_pipe::probe_media(&ffmpeg, path).ok()
    } else {
        None
    };
    let (vid_w, vid_h) = match known_dims {
        Some(dims) => dims,
        None => {
            let p = probe.as_ref()?;
            (f64::from(p.width?), f64::from(p.height?))
        }
    };
    if !vid_w.is_finite()
        || !vid_h.is_finite()
        || vid_w <= 0.0
        || vid_h <= 0.0
        || vid_w.max(vid_h) > MAX_VIDEO_DECODE_EDGE
    {
        return None;
    }
    let decoder = if need_alpha {
        match probe
            .as_ref()
            .filter(|p| p.has_alpha)
            .and_then(|p| p.video_codec.as_deref())
        {
            Some("vp9") => Some("libvpx-vp9"),
            Some("vp8") => Some("libvpx"),
            _ => None,
        }
    } else {
        None
    };
    let (out_w, out_h) = if fit_long_edge {
        let long = vid_w.max(vid_h).max(1.0);
        let w = ((f64::from(target_edge) * vid_w / long).round() as u32).max(1);
        let h = ((f64::from(target_edge) * vid_h / long).round() as u32).max(1);
        (w, h)
    } else {
        let w = target_edge.max(1);
        let h = ((f64::from(w) * vid_h / vid_w.max(1.0)).round() as u32).max(1);
        (w, h)
    };
    let at = format!("{:.3}", source_time.max(0.0));
    let vf = format!("scale={out_w}:{out_h},format=rgba");
    let mut cmd = Command::new(&ffmpeg.ffmpeg_path);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    if let Some(dec) = decoder {
        cmd.args(["-c:v", dec]);
    }
    let output = cmd
        .args(["-ss", &at, "-i"])
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &vf,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let expected = (out_w as usize)
        .checked_mul(out_h as usize)?
        .checked_mul(4)?;
    if !output.status.success() || output.stdout.len() < expected {
        return None;
    }
    let mut buf = output.stdout;
    buf.truncate(expected);
    image::RgbaImage::from_raw(out_w, out_h, buf)
}

fn video_alpha_grid(
    library: &MediaLibrary,
    layer: &Layer,
    time: f64,
    records: &[MediaRecord],
) -> Option<AlphaGrid> {
    let known_dims = saved_video_dimensions(records, library, &layer.src);
    if known_dims.is_some_and(|(w, h)| w.max(h) > MAX_VIDEO_DECODE_EDGE) {
        return None;
    }
    let path = media_file_path(library, &layer.src)?;
    let (len, mtime) = file_stamp(&path)?;
    let source_time = media_frame_state(layer, time).source_time.max(0.0);
    let bucket = (source_time * 30.0).round() as i64;
    let key = (path.clone(), len, mtime, bucket);
    if let Some(cached) = cache_get(&ALPHA_GRID_CACHE, &key) {
        return cached;
    }
    let grid = decode_small_video_frame(&path, known_dims, true, source_time, ALPHA_CELLS, true)
        .and_then(|img| alpha_grid_from_rgba(img.as_raw(), img.width(), img.height()));
    cache_put(&ALPHA_GRID_CACHE, key, grid.clone());
    grid
}

/// `{h, s, l}` of the strongest hue in RGBA bytes, or `None` for a gray picture
/// (`shot-color.mjs` `dominantHue`).
pub(crate) fn dominant_hue(data: &[u8]) -> Option<(f64, f64, f64)> {
    let mut weight = [0.0f64; HUE_BINS];
    let mut sat = [0.0f64; HUE_BINS];
    let mut light = [0.0f64; HUE_BINS];
    for px in data.as_chunks::<4>().0 {
        let r = f64::from(px[0]) / 255.0;
        let g = f64::from(px[1]) / 255.0;
        let b = f64::from(px[2]) / 255.0;
        let high = r.max(g).max(b);
        let low = r.min(g).min(b);
        let d = high - low;
        let l = (high + low) * 0.5;
        if d < 0.04 {
            continue;
        }
        let denom = 1.0 - (2.0 * l - 1.0).abs();
        let s = d / if denom == 0.0 { 1.0 } else { denom };
        let h = if (high - r).abs() < 1e-12 {
            60.0 * (((g - b) / d + 6.0) % 6.0)
        } else if (high - g).abs() < 1e-12 {
            60.0 * ((b - r) / d + 2.0)
        } else {
            60.0 * ((r - g) / d + 4.0)
        };
        let bin = ((h / (360.0 / HUE_BINS as f64)).floor() as usize) % HUE_BINS;
        let w = s * high;
        weight[bin] += w;
        sat[bin] += s * w;
        light[bin] += l * w;
    }
    let mut best: Option<usize> = None;
    for (bin, &w) in weight.iter().enumerate() {
        if w > 0.0 && best.is_none_or(|b| w > weight[b]) {
            best = Some(bin);
        }
    }
    let best = best?;
    Some((
        (best as f64 + 0.5) * (360.0 / HUE_BINS as f64),
        sat[best] / weight[best],
        light[best] / weight[best],
    ))
}

/// Where the picture's Rec.709 luma splits into its darkest, middle and lightest thirds
/// (`shot-color.mjs` `lumaSplit`): `{ at: [low, high], gaps: [g1, g2] }`.
pub(crate) fn luma_split(data: &[u8]) -> Option<Value> {
    let mut bins = [0u32; 256];
    let mut total = 0u64;
    for px in data.as_chunks::<4>().0 {
        if px[3] < 128 {
            continue;
        }
        let luma =
            (0.2126 * f64::from(px[0]) + 0.7152 * f64::from(px[1]) + 0.0722 * f64::from(px[2]))
                .round()
                .clamp(0.0, 255.0) as usize;
        bins[luma] += 1;
        total += 1;
    }
    if total == 0 {
        return None;
    }
    let mut below = [0.0f64; 257];
    for k in 1..=256 {
        below[k] = below[k - 1] + bins[k - 1] as f64 / total as f64;
    }
    let nearest = |share: f64, from: usize| {
        let mut best = from;
        for k in from..=256 {
            if (below[k] - share).abs() < (below[best] - share).abs() - 1e-12 {
                best = k;
            }
        }
        best
    };
    let split = |k: usize| {
        let mut a = k as i32 - 1;
        let mut b = k as i32;
        while a >= 0 && bins[a as usize] == 0 {
            a -= 1;
        }
        while b <= 255 && bins[b as usize] == 0 {
            b += 1;
        }
        let low = a.max(0) as f64;
        let high = b.min(255) as f64;
        let at = (((low + high) / 2.0 / 255.0) * 1000.0).round() / 1000.0;
        let gap = (((high - low) / 255.0) * 1000.0).round() / 1000.0;
        (at, gap)
    };
    let first = nearest(1.0 / 3.0, 1);
    let second = nearest(2.0 / 3.0, (first + 1).min(256));
    let (at1, g1) = split(first);
    let (at2, g2) = split(second.min(256));
    Some(json!({ "at": [at1, at2], "gaps": [g1, g2] }))
}

/// Dominant hue + luma thirds from RGBA bytes (`shot-color.mjs` `shotColor`).
pub(crate) fn shot_color_from_rgba(data: &[u8]) -> Value {
    let tones = luma_split(data).unwrap_or(Value::Null);
    match dominant_hue(data) {
        Some((h, s, l)) => json!({ "h": h, "s": s, "l": l, "tones": tones }),
        None => json!({ "h": Value::Null, "s": 0.0, "l": Value::Null, "tones": tones }),
    }
}

fn measure_shot_color(
    library: &MediaLibrary,
    layer: &Layer,
    time: f64,
    records: &[MediaRecord],
) -> Option<Value> {
    let path = media_file_path(library, &layer.src)?;
    let (len, mtime) = file_stamp(&path)?;
    if layer.layer_type == LayerType::Image {
        let key = (path.clone(), len, mtime, -1);
        if let Some(cached) = cache_get(&SHOT_COLOR_CACHE, &key) {
            return cached;
        }
        let measured = image::open(&path).ok().map(|img| {
            let rgba = img.to_rgba8();
            let height = ((f64::from(SHOT_COLOR_WIDTH) * f64::from(rgba.height()))
                / f64::from(rgba.width().max(1)))
            .round()
            .max(1.0) as u32;
            let small = image::imageops::resize(
                &rgba,
                SHOT_COLOR_WIDTH,
                height,
                image::imageops::FilterType::Triangle,
            );
            shot_color_from_rgba(small.as_raw())
        });
        cache_put(&SHOT_COLOR_CACHE, key, measured.clone());
        return measured;
    }
    if layer.layer_type != LayerType::Video {
        return None;
    }
    let known_dims = saved_video_dimensions(records, library, &layer.src);
    if known_dims.is_some_and(|(w, h)| w.max(h) > MAX_VIDEO_DECODE_EDGE) {
        return None;
    }
    let source_time = media_frame_state(layer, time).source_time.max(0.0);
    let bucket = (source_time * 30.0).round() as i64;
    let key = (path.clone(), len, mtime, bucket);
    if let Some(cached) = cache_get(&SHOT_COLOR_CACHE, &key) {
        return cached;
    }
    let measured = decode_small_video_frame(
        &path,
        known_dims,
        false,
        source_time,
        SHOT_COLOR_WIDTH,
        false,
    )
    .map(|small| shot_color_from_rgba(small.as_raw()));
    cache_put(&SHOT_COLOR_CACHE, key, measured.clone());
    measured
}

/// Reads saved `.footage-v2` impact and light events for up to 12 video layers in `scene` and
/// maps them onto scene time (`blocks.mjs` `cueFactsOf`). Never runs a new heavy decode.
fn cue_events_of(library: &MediaLibrary, scene: &Scene) -> Vec<Value> {
    let mut events = Vec::new();
    for layer in scene
        .layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Video && !l.src.is_empty())
        .take(12)
    {
        let Some(range) = media_playback_range(layer, scene.duration) else {
            continue;
        };
        let Some(file) = media_file_path(library, &layer.src) else {
            continue;
        };
        let mut sidecar = file.into_os_string();
        sidecar.push(".footage-v2");
        let Ok(text) = std::fs::read_to_string(sidecar) else {
            continue;
        };
        let Ok(saved) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(list) = saved.get("events").and_then(Value::as_array) else {
            continue;
        };
        for event in list {
            let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
            if kind != "impact" && kind != "light" {
                continue;
            }
            let Some(file_t) = event
                .get("t")
                .and_then(Value::as_f64)
                .filter(|t| t.is_finite())
            else {
                continue;
            };
            let Some(scene_t) = media_scene_time(layer, file_t) else {
                continue;
            };
            if scene_t < range.start - 1e-6 || scene_t > range.end + 1e-6 {
                continue;
            }
            let mut out = event.clone();
            if let Some(obj) = out.as_object_mut() {
                obj.insert("at".into(), json!(round(scene_t)));
                obj.insert("media".into(), json!(file_t));
                obj.insert("layer".into(), json!(layer.id));
                if let Some(from_file) = event
                    .get("from")
                    .and_then(Value::as_f64)
                    .filter(|t| t.is_finite())
                    && let Some(from_scene) = media_scene_time(layer, from_file)
                {
                    obj.insert("from".into(), json!(round(from_scene)));
                }
            }
            events.push(out);
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentService;
    use crate::types::{CallerContext, ServiceConfig, ToolVerb};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("kino-{label}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn alpha_grid_and_shot_color_measurements_match_js_formulas() {
        // 4x4 image: bottom-right 2x2 opaque red, rest transparent.
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for y in 2..4 {
            for x in 2..4 {
                let i = (y * 4 + x) * 4;
                rgba[i] = 240;
                rgba[i + 1] = 20;
                rgba[i + 2] = 20;
                rgba[i + 3] = 255;
            }
        }
        let grid = alpha_grid_from_rgba(&rgba, 4, 4).expect("alpha grid");
        assert_eq!((grid.columns, grid.rows), (64, 64));
        assert!(!grid.inside(100.0, 100.0, 10.0, 10.0));
        assert!(grid.inside(100.0, 100.0, 85.0, 85.0));

        // Pure saturated red -> hue near bin 0 (7.5 deg).
        let (h, s, l) = dominant_hue(&rgba).expect("red hue");
        assert!((h - 7.5).abs() < 1e-6, "got hue {h}");
        assert!(s > 0.8 && l > 0.4);

        // Pure gray -> None hue, but luma_split still measures thirds.
        let mut bands = Vec::with_capacity(90 * 4);
        for _ in 0..30 {
            bands.extend_from_slice(&[20, 20, 20, 255]);
        }
        for _ in 0..30 {
            bands.extend_from_slice(&[128, 128, 128, 255]);
        }
        for _ in 0..30 {
            bands.extend_from_slice(&[235, 235, 235, 255]);
        }
        assert!(dominant_hue(&bands).is_none());
        let color = shot_color_from_rgba(&bands);
        assert!(color["h"].is_null());
        let split = color["tones"]["at"].as_array().expect("tones.at");
        assert_eq!(split.len(), 2);
        assert!(split[0].as_f64().unwrap() < split[1].as_f64().unwrap());

        // 4K video decode limit check.
        let mut rec_4k = MediaRecord {
            id: "v4k.mp4".into(),
            name: Some("v4k.mp4".into()),
            src: Some("/api/media/v4k.mp4".into()),
            mime: Some("video/mp4".into()),
            size: Some(100),
            project_id: None,
            used_in_projects: None,
            extra: Default::default(),
        };
        rec_4k.extra.insert("width".into(), json!(3840));
        rec_4k.extra.insert("height".into(), json!(2160));
        let dir = TempDir::new("move-4k");
        let lib = MediaLibrary::open(dir.path().to_path_buf()).expect("lib");
        let dims = saved_video_dimensions(&[rec_4k], &lib, "/api/media/v4k.mp4");
        assert_eq!(dims, Some((3840.0, 2160.0)));
        assert!(
            decode_small_video_frame(&dir.path().join("nope.mp4"), dims, false, 0.0, 48, false)
                .is_none()
        );
        // Fail closed when dimensions are unknown and cannot be probed.
        assert!(
            decode_small_video_frame(&dir.path().join("nope.mp4"), None, false, 0.0, 48, false)
                .is_none()
        );
    }

    #[test]
    fn video_alpha_grid_preserves_vp9_webm_alpha_and_refuses_4k() {
        let dir = TempDir::new("vp9-alpha-grid");
        let lib = MediaLibrary::open(dir.path().to_path_buf()).expect("lib");
        let ffmpeg = FfmpegPipeConfig::default();

        // Build a 128x64 RGBA PNG: left half fully transparent, right half opaque red.
        let mut frame = image::RgbaImage::from_pixel(128, 64, image::Rgba([0, 0, 0, 0]));
        for y in 0..64 {
            for x in 64..128 {
                frame.put_pixel(x, y, image::Rgba([220, 30, 30, 255]));
            }
        }
        let png_path = dir.path().join("cutout.png");
        frame.save(&png_path).expect("save cutout png");

        // Encode a real VP9 + yuva420p .webm cutout (matching cutout_op.rs).
        let webm_id = format!("{}.webm", uuid::Uuid::new_v4());
        let webm_path = lib.media_path(&webm_id);
        std::fs::create_dir_all(webm_path.parent().expect("media dir")).expect("create media dir");
        let encoded = Command::new(&ffmpeg.ffmpeg_path)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-y",
                "-loop",
                "1",
                "-i",
            ])
            .arg(&png_path)
            .args([
                "-t",
                "0.4",
                "-r",
                "10",
                "-c:v",
                "libvpx-vp9",
                "-pix_fmt",
                "yuva420p",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8",
                "-b:v",
                "200k",
                "-auto-alt-ref",
                "0",
            ])
            .arg(&webm_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let Ok(status) = encoded else {
            return;
        };
        if !status.success() {
            return;
        }

        let mut layer = kino_schema::create_layer(LayerType::Video);
        layer.src = format!("/api/media/{webm_id}");
        layer.media_start = 0.0;
        layer.media_offset = 0.0;
        layer.media_duration = 0.4;

        let mut ok_rec = MediaRecord {
            id: webm_id.clone(),
            name: Some("cutout.webm".into()),
            src: Some(layer.src.clone()),
            mime: Some("video/webm".into()),
            size: Some(100),
            project_id: None,
            used_in_projects: None,
            extra: Default::default(),
        };
        ok_rec.extra.insert("width".into(), json!(128));
        ok_rec.extra.insert("height".into(), json!(64));

        // 1. Real VP9 yuva420p cutout must preserve transparency: left half false, right half true.
        let grid = video_alpha_grid(&lib, &layer, 0.1, &[ok_rec.clone()])
            .expect("expected alpha grid for VP9 yuva420p cutout");
        assert_eq!(grid.columns, 64);
        assert_eq!(grid.rows, 32);
        let solid = &grid.solid;
        let cols = grid.columns;
        let left_solid = (0..grid.rows)
            .flat_map(|r| (2..26).map(move |c| solid[r * cols + c]))
            .filter(|&s| s)
            .count();
        let right_solid = (0..grid.rows)
            .flat_map(|r| (38..62).map(move |c| solid[r * cols + c]))
            .filter(|&s| s)
            .count();
        assert_eq!(
            left_solid, 0,
            "left transparent half of VP9 cutout must decode as alpha=0 (libvpx-vp9 required)"
        );
        assert!(
            right_solid > 600,
            "right opaque half of VP9 cutout must decode as solid, got {right_solid}"
        );

        // 2. A 4K-tagged record must be refused without decoding.
        let mut rec_4k = ok_rec;
        rec_4k.extra.insert("width".into(), json!(3840));
        rec_4k.extra.insert("height".into(), json!(2160));
        assert!(video_alpha_grid(&lib, &layer, 0.1, &[rec_4k]).is_none());
    }

    #[tokio::test]
    async fn move_op_passes_saved_subjects_alpha_grids_shot_colors_and_clip_events() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = TempDir::new("move-facts");
        let svc = AgentService::open(ServiceConfig::new(dir.path().to_path_buf())).expect("svc");
        let caller = CallerContext::default();

        let created = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "create", "name": "move-facts" }),
                caller.clone(),
            )
            .await
            .expect("create");
        let pid = created.data["project"].as_str().expect("pid").to_string();

        // 1. Create a 200x200 PNG with saturated red ink ONLY in the bottom-right quadrant.
        let mut corner_img = image::RgbaImage::from_pixel(200, 200, image::Rgba([0, 0, 0, 0]));
        for y in 110..195 {
            for x in 110..195 {
                corner_img.put_pixel(x, y, image::Rgba([230, 30, 30, 255]));
            }
        }
        let png_path = dir.path().join("corner-red.png");
        corner_img.save(&png_path).expect("save corner png");
        let imp_img = crate::media_import::import_for_project(
            &svc,
            &png_path,
            Some("corner-red.png"),
            Some(pid.clone()),
        )
        .await
        .expect("import png");
        let img_src = imp_img
            .record
            .src
            .clone()
            .unwrap_or_else(|| format!("/api/media/{}", imp_img.record.id));

        // 2. Create a video record with saved `.subjects-v1` (off-center subject at x=0.80, y=0.25)
        //    and `.footage-v2` (impact event at t=0.6).
        let vid_id = format!("{}.mp4", uuid::Uuid::new_v4());
        let vid_path = svc.media().media_path(&vid_id);
        std::fs::create_dir_all(vid_path.parent().expect("media dir")).expect("dir");
        std::fs::write(&vid_path, b"stub-video").expect("write stub video");
        let mut vid_rec = MediaRecord {
            id: vid_id.clone(),
            name: Some("hero-clip.mp4".into()),
            src: Some(format!("/api/media/{vid_id}")),
            mime: Some("video/mp4".into()),
            size: Some(10),
            project_id: Some(pid.clone()),
            used_in_projects: None,
            extra: Default::default(),
        };
        vid_rec.extra.insert("width".into(), json!(1920));
        vid_rec.extra.insert("height".into(), json!(1080));
        vid_rec.extra.insert("duration".into(), json!(5.0));
        svc.media()
            .write_record(&vid_id, &vid_rec)
            .await
            .expect("write vid rec");
        let mut subj_path = vid_path.as_os_str().to_owned();
        subj_path.push(".subjects-v1");
        std::fs::write(
            subj_path,
            serde_json::to_vec(&json!({
                "version": 1,
                "saliency": true,
                "samples": [
                    { "t": 0.5, "subjects": [{ "kind": "saliency", "box": [0.72, 0.15, 0.20, 0.24] }] },
                    { "t": 1.0, "subjects": [{ "kind": "saliency", "box": [0.72, 0.15, 0.20, 0.24] }] }
                ]
            }))
            .expect("subj json"),
        )
        .expect("write subjects-v1");
        let mut foot_path = vid_path.as_os_str().to_owned();
        foot_path.push(".footage-v2");
        std::fs::write(
            foot_path,
            serde_json::to_vec(&json!({
                "version": 2,
                "events": [
                    { "kind": "impact", "t": 0.6, "how": "contact", "dir": "right", "confidence": 0.9 }
                ]
            }))
            .expect("footage json"),
        )
        .expect("write footage-v2");

        // Add both layers and a cue to the scene.
        let setup = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [
                        { "op": "update_scene", "properties": { "duration": 5.0 } },
                        { "op": "set_cues", "cues": [{ "name": "hit1", "time": 0.6, "kind": "accent" }] },
                        {
                            "op": "add_layer",
                            "layer": {
                                "type": "image", "name": "CornerPic", "src": img_src,
                                "x": 400, "y": 200, "width": 400, "height": 400
                            }
                        },
                        {
                            "op": "add_layer",
                            "layer": {
                                "type": "video", "name": "HeroClip", "src": format!("/api/media/{vid_id}"),
                                "x": 0, "y": 0, "width": 1920, "height": 1080,
                                "mediaStart": 0.0, "mediaOffset": 0.0, "mediaDuration": 5.0,
                                "mediaSourceDuration": 5.0, "volume": 0.0
                            }
                        }
                    ]
                }),
                caller.clone(),
            )
            .await
            .expect("setup layers");
        assert!(setup.ok, "setup layers failed:\n{}", setup.text);

        // A. `backdrop-flash` with `color:"auto"` reads `facts.shot_colors` from the red PNG.
        let flash = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [{
                        "op": "move",
                        "name": "backdrop-flash",
                        "layer": "CornerPic",
                        "at": 1.0,
                        "color": "auto"
                    }]
                }),
                caller.clone(),
            )
            .await
            .expect("backdrop-flash");
        assert!(
            flash.text.contains("its picture"),
            "expected backdrop-flash to measure hue from picture, got:\n{}",
            flash.text
        );

        // B. `push-through-type` reads `facts.grids` (alpha grid) from CornerPic so it pushes into
        //    the opaque bottom-right quadrant instead of falling back to the unmeasured center.
        let push = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [{
                        "op": "move",
                        "name": "push-through-type",
                        "layer": "CornerPic",
                        "to": "HeroClip",
                        "at": 1.5
                    }]
                }),
                caller.clone(),
            )
            .await
            .expect("push-through-type");
        assert!(
            !push.text.contains("see-through parts are not known"),
            "expected measured alpha grid on CornerPic, got:\n{}",
            push.text
        );

        // C. `split-screen` reads `facts.subjects` (saved `.subjects-v1`) for HeroClip and frames
        //    its pane around the off-center saved subject (x ~ 0.82), shifting the clip left.
        let split = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [{
                        "op": "move",
                        "name": "split-screen",
                        "layers": ["HeroClip", "CornerPic"],
                        "at": 0.5,
                        "dur": 1.5
                    }]
                }),
                caller.clone(),
            )
            .await
            .expect("split-screen");
        assert!(
            split.text.contains("move split-screen"),
            "expected split-screen receipt, got:\n{}",
            split.text
        );
        let after = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .expect("get")
            .expect("entry");
        let pane_clip = after.document.scenes[0]
            .layers
            .iter()
            .find(|l| l.id.starts_with("split-screen") && l.layer_type == LayerType::Video)
            .expect("split-screen video copy");
        // Centered 1920px clip in a 960px pane sits at x=-480; with subject at x=0.82 it shifts
        // further left (x < -550).
        assert!(
            pane_clip.x < -550.0,
            "expected pane clip cropped toward right-hand subject, got x={}",
            pane_clip.x
        );

        // D. `impact-accent` (`kind:"hit"`) consumes measured `.footage-v2` cue events and
        //    `facts.shot_colors` (`tones`) on CornerPic.
        let impact = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [{
                        "op": "move",
                        "name": "impact-accent",
                        "kind": "hit",
                        "layer": "CornerPic",
                        "at": "cue:hit1"
                    }]
                }),
                caller.clone(),
            )
            .await
            .expect("impact-accent");
        assert!(
            impact.text.contains("move impact-accent"),
            "expected impact-accent receipt, got:\n{}",
            impact.text
        );
        // Verify cue_events_of directly reads the saved `.footage-v2` impact event at 0.6s.
        let events = cue_events_of(svc.media(), &after.document.scenes[0]);
        assert!(
            events
                .iter()
                .any(|e| e["kind"] == "impact" && e["at"] == json!(0.6)),
            "expected saved footage-v2 impact event at 0.6s, got {events:?}"
        );
    }
}
