//! The `move` op: a set piece built from the scene's layers (the moves in
//! `kino_blocks::scene::moves`). The same id again takes away what the move made before and makes
//! it again from its saved settings plus the changes; `remove:true` takes it away.
//! Port of the move steps in `backend/agent/blocks.mjs` and `backend/agent/blocks-translate.mjs`.

use std::collections::BTreeSet;

use kino_blocks::scene::moves::fields::{SHEETS, Sheet, read_input};
use kino_blocks::scene::moves::run_named;
use kino_blocks::scene::moves::runner::{ALIGNS, Align, Facts, MoveOptions};
use kino_blocks::scene::moves::sheet_named;
use kino_blocks::scene::moves::stage::MoveScene;
use kino_blocks::scene::style::{Face, Faces, style_with};
use kino_blocks::scene::values::{Object, round};
use kino_schema::{Document, FrameRate, Layer, LayerType, SceneMove};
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

        let facts = self.move_facts(sheet, &settings, &input, &style)?;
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

    /// What was measured in the project's files, for the moves that read it.
    fn move_facts(
        &self,
        sheet: &Sheet,
        settings: &Object,
        input: &Object,
        style: &kino_blocks::scene::style::Style,
    ) -> Made<Facts> {
        let mut facts = Facts {
            bpm: self.doc.rhythm.as_ref().map(|rhythm| rhythm.bpm),
            ..Facts::default()
        };
        for record in self.records_read() {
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
        if sheet.needs_cue {
            let cues = serde_json::to_value(self.doc.cues.clone().unwrap_or_default())
                .unwrap_or_else(|_| json!([]));
            facts.cue = Some(json!({ "at": settings.get("at"), "cues": cues, "events": [] }));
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
