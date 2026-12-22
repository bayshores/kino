//! `effect: "program"`: an effect whose GPU code the agent writes. Adding, changing and copying
//! one, and the check that its code compiles and the layers it reads are there.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use kino_anim::{
    PROGRAM_EFFECT, background_layer, create_program_animation, definition_of,
    normalize_parameters_of, relink_inputs, runs_on,
};
use kino_program::{FROM_SHOT, Header, MAX_LETTERS, MAX_SOLID_LETTERS, Units, is_shot_input};
use kino_schema::{Animation, Document, EffectAnimation, KeepStill, Layer, LayerType, Scene};
use serde_json::{Map, Value};

use crate::OpsError;
use crate::data_lists::{data_names, missing_list, with_data_lines};

fn problem(message: impl Into<String>) -> OpsError {
    OpsError::Operation(message.into())
}

/// The op's settings, under either name agents use for them.
fn settings(op: &Map<String, Value>) -> BTreeMap<String, Value> {
    ["parameters", "params"]
        .iter()
        .filter_map(|key| op.get(*key)?.as_object())
        .flatten()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// The layer ids a program's inputs name, given as ids or names.
fn inputs(op: &Map<String, Value>, scene: &Scene) -> Result<BTreeMap<String, String>, OpsError> {
    let Some(given) = op.get("inputs").filter(|v| !v.is_null()) else {
        return Ok(BTreeMap::new());
    };
    let given = given
        .as_object()
        .ok_or_else(|| problem("inputs is an object: {\"<input name>\": \"<layer>\"}."))?;
    let mut out = BTreeMap::new();
    for (name, layer) in given {
        let wanted = layer.as_str().unwrap_or_default();
        let found = scene
            .layers
            .iter()
            .find(|l| l.id == wanted)
            .or_else(|| scene.layers.iter().find(|l| l.name == wanted))
            .ok_or_else(|| {
                problem(format!(
                    "inputs.{name}: no layer \"{wanted}\" in this scene."
                ))
            })?;
        out.insert(name.clone(), found.id.clone());
    }
    Ok(out)
}

/// The 3D model files a program's `models` name; null takes one out.
pub fn models(given: Option<&Value>) -> Result<BTreeMap<String, String>, OpsError> {
    let Some(given) = given.filter(|v| !v.is_null()) else {
        return Ok(BTreeMap::new());
    };
    let given = given
        .as_object()
        .ok_or_else(|| problem("models is an object: {\"<model name>\": \"<media>\"}."))?;
    (given.iter().filter(|(_, file)| !file.is_null()))
        .map(|(name, file)| match file.as_str() {
            Some(src) if src.starts_with("/api/media/") => Ok((name.clone(), src.to_string())),
            _ => Err(problem(format!(
                "models.{name}: {file} is not a 3D model in this project's media."
            ))),
        })
        .collect()
}

/// Whether drawing `from` needs `goal`: through a program's inputs or a group's own layers.
fn draws(from: &str, goal: &str, layers: &[Layer], seen: &mut BTreeSet<String>) -> bool {
    if from == goal {
        return true;
    }
    if !seen.insert(from.to_string()) {
        return false;
    }
    let mut found = Vec::new();
    if let Some(layer) = layers.iter().find(|l| l.id == from) {
        visit(&layer.animations, &mut found);
    }
    let read = found.iter().flat_map(|e| e.inputs.values());
    let inside = layers
        .iter()
        .filter(|l| l.parent_id.as_deref() == Some(from))
        .map(|l| &l.id);
    read.chain(inside).any(|id| draws(id, goal, layers, seen))
}

fn compiles(code: &str, layer: &Layer) -> Result<Arc<Header>, OpsError> {
    kino_program::check(code).map_err(|e| problem(format!("The program on {}: {e}", layer.name)))
}

/// The missing `//! input` line, when the name the code does not know is an input it was given or
/// a layer of the scene.
fn undeclared_input(
    said: &str,
    inputs: &BTreeMap<String, String>,
    layers: &[Layer],
) -> Option<String> {
    let name = said
        .split_once("no definition in scope for identifier: `")?
        .1
        .split('`')
        .next()?;
    if inputs.contains_key(name) {
        return Some(format!(
            " `{name}` is given in inputs; the code reads it once it has the line `//! input {name}` at its top."
        ));
    }
    layers.iter().any(|l| l.name == name).then(|| {
        format!(
            " To read the layer {name}, put the line `//! input {name}` at the top of the code and give inputs: {{\"{name}\": \"{name}\"}}."
        )
    })
}

/// `compiles`, with the line that is missing when the code reads an input it does not declare.
fn compiles_with(
    code: &str,
    layer: &Layer,
    inputs: &BTreeMap<String, String>,
    layers: &[Layer],
) -> Result<Arc<Header>, OpsError> {
    compiles(code, layer).map_err(|e| match e {
        OpsError::Operation(said) => {
            let more = undeclared_input(&said, inputs, layers).unwrap_or_default();
            problem(said + &more)
        }
        other => other,
    })
}

/// Letters, words and lines come from a text layer, and there is a most of them to draw.
fn check_text(units: Units, header: &Header, layer: &Layer) -> Result<(), OpsError> {
    let copies = header.copies;
    if layer.layer_type != LayerType::Text {
        return Err(problem(format!(
            "`//! dots {}` takes a text layer apart, and {} is not text. Put the program on a text layer, or use `//! dots 40000` (even tiles) or `//! dots 40000 ink` here.",
            units.name(),
            layer.name
        )));
    }
    let count = match units {
        Units::Letters => layer.text.chars().filter(|c| !c.is_whitespace()).count(),
        Units::Words => layer.text.split_whitespace().count(),
        Units::Lines => layer.text.lines().count(),
    };
    if count as u64 * u64::from(copies) > u64::from(MAX_LETTERS) {
        return Err(problem(format!(
            "{count} {} times {copies} copies on {}; a program draws at most {MAX_LETTERS}. Use fewer copies, or words instead of letters.",
            units.name(),
            layer.name
        )));
    }
    if header.bumps.solid > 0.0 && count > MAX_SOLID_LETTERS as usize {
        return Err(problem(format!(
            "{count} {} on {}; `//! solid` keeps at most {MAX_SOLID_LETTERS} apart. Use words instead of letters, or less text.",
            units.name(),
            layer.name
        )));
    }
    Ok(())
}

/// Whether a transition has its two shots and plays only inside its own time, and whether any
/// other program was given shots it does not read.
fn check_shots(
    effect: &EffectAnimation,
    header: &Header,
    layer: &Layer,
    layers: &[Layer],
) -> Result<(), OpsError> {
    let shots = || effect.inputs.iter().filter(|(name, _)| is_shot_input(name));
    if !header.shots {
        return match shots().next() {
            Some((name, _)) => Err(problem(format!(
                "inputs.{name}: the program on {} is not a transition; its code reads neither from_shot(uv) nor to_shot(uv).",
                layer.name
            ))),
            None => Ok(()),
        };
    }
    if !effect.inputs.contains_key(FROM_SHOT) {
        return Err(problem(format!(
            "The program on {} is a transition: say which layer leaves with inputs: {{\"from_shot\": \"<layer>\"}}; {} is the one that arrives.",
            layer.name, layer.name
        )));
    }
    if effect.keep_still != Some(KeepStill::Off) || runs_on(effect) {
        return Err(problem(format!(
            "The transition on {} plays only from its start to its end: leave keepStill \"off\" and hold out.",
            layer.name
        )));
    }
    for (name, id) in shots() {
        if *id == layer.id {
            return Err(problem(format!(
                "inputs.{name} is {} itself, which is already the arriving shot.",
                layer.name
            )));
        }
        if !layers.iter().any(|l| l.id == *id) {
            return Err(problem(format!(
                "The transition on {} joins a layer that is not in this scene (inputs.{name}); point it at another layer, or delete the effect.",
                layer.name
            )));
        }
    }
    Ok(())
}

/// Whether the program compiles and every layer it reads is there.
fn check(effect: &EffectAnimation, layer: &Layer, layers: &[Layer]) -> Result<(), OpsError> {
    let code = effect.code.as_deref().unwrap_or_default();
    let header = compiles_with(code, layer, &effect.inputs, layers)?;
    if let Some(units) = header.units {
        check_text(units, &header, layer)?;
    }
    for (from, units) in &header.boxes {
        let input = from.map(|i| header.inputs[i].name.as_str());
        let id = input.and_then(|name| effect.inputs.get(name));
        let text = match input {
            Some(_) => layers.iter().find(|l| Some(&l.id) == id),
            None => Some(layer),
        };
        // An input that is not there is named below.
        if let Some(other) = text.filter(|l| l.layer_type != LayerType::Text) {
            return Err(problem(format!(
                "`{}_{}` is the box of one {} of a text layer, and {} is not text.",
                input.unwrap_or("layer"),
                units.one(),
                units.one(),
                other.name
            )));
        }
    }
    if header.depth && !matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
        return Err(problem(format!(
            "depth(uv) is how far away things in a clip or a picture are, and {} is neither; put the program on the clip, or leave depth out.",
            layer.name
        )));
    }
    if header.depth && !layer.extra.contains_key("depthMap") {
        return Err(problem(format!(
            "This program reads how far away things in {name} are, and kino has not worked that out yet: put {{\"op\":\"depth\",\"layer\":\"{name}\"}} before it.",
            name = layer.name
        )));
    }
    check_shots(effect, &header, layer, layers)?;
    for input in &header.inputs {
        let Some(id) = effect.inputs.get(&input.name) else {
            return Err(problem(format!(
                "The program on {} reads `{name}`: say which layer that is with inputs: {{\"{name}\": \"<layer>\"}}.",
                layer.name,
                name = input.name
            )));
        };
        if *id == layer.id {
            return Err(problem(format!(
                "inputs.{} is {} itself: `layer(uv)` already reads it.",
                input.name, layer.name
            )));
        }
        if !layers.iter().any(|l| l.id == *id) {
            return Err(problem(format!(
                "The program on {} reads `{}` from a layer that is not in this scene; point it at another layer with inputs, or delete the effect.",
                layer.name, input.name
            )));
        }
        if draws(id, &layer.id, layers, &mut BTreeSet::new()) {
            return Err(problem(format!(
                "inputs.{}: that layer is itself drawn from {}, so neither could be drawn first; read a third layer both share.",
                input.name, layer.name
            )));
        }
    }
    if let Some(extra) = effect
        .inputs
        .keys()
        .find(|name| !is_shot_input(name) && header.inputs.iter().all(|i| i.name != **name))
    {
        return Err(problem(format!(
            "inputs.{extra}: the program has no such input; add a line `//! input {extra}` to its code."
        )));
    }
    check_models(effect, &header, layer)
}

/// Whether every 3D object the code reads has a file, and every file given is read.
fn check_models(effect: &EffectAnimation, header: &Header, layer: &Layer) -> Result<(), OpsError> {
    if let Some(name) = (header.models.iter()).find(|name| !effect.models.contains_key(*name)) {
        return Err(problem(format!(
            "The program on {} reads the 3D model `{name}`: say which file that is with models: {{\"{name}\": \"<media name, code or src>\"}}.",
            layer.name
        )));
    }
    match (effect.models.keys()).find(|name| !header.models.contains(name)) {
        Some(extra) => Err(problem(format!(
            "models.{extra}: the program has no such model; add a line `//! model {extra}` to its code."
        ))),
        None => Ok(()),
    }
}

/// Whether the project has every list of numbers the program reads.
fn check_lists(
    effect: &EffectAnimation,
    layer: &Layer,
    document: &Document,
    scene: &Scene,
) -> Result<(), OpsError> {
    let header = compiles(effect.code.as_deref().unwrap_or_default(), layer)?;
    for name in &header.data {
        let list = effect.data.get(name).unwrap_or(name);
        if document.data_rows(&scene.id, list).is_none() {
            return Err(problem(format!(
                "The program on {} reads {}",
                layer.name,
                missing_list(document, name, list)
            )));
        }
    }
    Ok(())
}

/// Builds the effect of one `add_animation {effect:"program", code, params?, inputs?}`.
/// The program effect an op or a beat asks for, checked against the scene it will play in.
pub fn create(
    scene: &Scene,
    layer: &Layer,
    op: &Map<String, Value>,
    start: f64,
    id: String,
) -> Result<EffectAnimation, OpsError> {
    let code = op
        .get("code")
        .and_then(Value::as_str)
        .filter(|code| !code.trim().is_empty())
        .ok_or_else(|| {
            problem(
                "effect \"program\" needs code: WGSL with paint(uv), step(uv), scatter(d), fly(d), bend(uv) or force(uv). library {topic:\"effects\", name:\"program\"} shows how to write one.",
            )
        })?;
    let data = data_names(op.get("data"))?;
    let code = with_data_lines(code, &data);
    let inputs = inputs(op, scene)?;
    let header = compiles_with(&code, layer, &inputs, &scene.layers)?;
    let mut made =
        create_program_animation(&code, inputs, layer, scene.duration, id, &settings(op))
            .map_err(|e| problem(format!("The program on {}: {e}", layer.name)))?;
    made.data = data;
    made.models = models(op.get("models"))?;
    made.start = start;
    made.duration = op
        .get("duration")
        .and_then(Value::as_f64)
        .unwrap_or_else(|| (scene.duration - start).max(0.001));
    if header.shots {
        made.keep_still = Some(KeepStill::Off);
    }
    check(&made, layer, &scene.layers)?;
    Ok(made)
}

/// Takes the settings (and a program's code, inputs and lists) out of an `update_animation` patch and
/// puts them into `effect`. Settings and lists the new code no longer has are dropped; its new
/// settings start at their defaults.
pub(crate) fn patch(
    effect: &mut EffectAnimation,
    layer: &Layer,
    patch: &mut Map<String, Value>,
) -> Result<(), OpsError> {
    let given = settings(patch);
    patch.remove("parameters");
    patch.remove("params");
    let anim = |e: kino_anim::AnimError| problem(e.to_string());
    if effect.effect == PROGRAM_EFFECT {
        if let Some(named) = patch.remove("inputs") {
            for (name, layer) in named.as_object().into_iter().flatten() {
                match layer.as_str() {
                    Some(id) => effect.inputs.insert(name.clone(), id.to_string()),
                    None => effect.inputs.remove(name),
                };
            }
        }
        if let Some(files) = patch.remove("models") {
            for (name, file) in files.as_object().into_iter().flatten() {
                if file.is_null() {
                    effect.models.remove(name);
                }
            }
            effect.models.extend(models(Some(&files))?);
        }
        let lists = patch.remove("data");
        for (name, list) in lists.iter().filter_map(Value::as_object).flatten() {
            if list.is_null() {
                effect.data.remove(name);
            }
        }
        let lists = data_names(lists.as_ref())?;
        let code = patch.remove("code");
        if code.is_some() || !lists.is_empty() {
            let new = code.as_ref().map(|code| code.as_str().unwrap_or_default());
            let code = new.or(effect.code.as_deref()).unwrap_or_default();
            effect.data.retain(|name, _| code.contains(name.as_str()));
            effect.data.extend(lists);
            let code = with_data_lines(code, &effect.data);
            compiles_with(&code, layer, &effect.inputs, &[])?;
            change_code(effect, code)?;
        }
    }
    if !given.is_empty() {
        let known = definition_of(effect).map_err(anim)?;
        let given = normalize_parameters_of(&known, &given, true).map_err(anim)?;
        effect.to.extend(given);
    }
    Ok(())
}

/// Gives `effect` new code. Settings and inputs the code no longer has go; its new settings start at
/// their defaults.
pub(crate) fn change_code(effect: &mut EffectAnimation, code: String) -> Result<(), OpsError> {
    let anim = |e: kino_anim::AnimError| problem(e.to_string());
    let header = kino_program::check(&code).map_err(|e| problem(e.to_string()))?;
    effect
        .inputs
        .retain(|name, _| is_shot_input(name) || header.inputs.iter().any(|i| i.name == *name));
    (effect.models).retain(|name, _| header.models.contains(name));
    effect.code = Some(code);
    let known = definition_of(effect).map_err(anim)?;
    let mut to = normalize_parameters_of(&known, &BTreeMap::new(), false).map_err(anim)?;
    for (name, value) in &effect.to {
        if known.param(name).is_some() {
            to.insert(name.clone(), value.clone());
        }
    }
    if let Some(from) = &mut effect.from {
        from.retain(|name, _| known.param(name).is_some());
    }
    effect.to = to;
    Ok(())
}

/// Points copied programs at the copied layers they read; a layer that was not copied stays.
pub(crate) fn relink(
    mut animations: Vec<Animation>,
    ids: &HashMap<String, String>,
) -> Vec<Animation> {
    relink_inputs(&mut animations, &|id| ids.get(id).cloned());
    animations
}

pub(crate) fn visit<'a>(animations: &'a [Animation], found: &mut Vec<&'a EffectAnimation>) {
    for animation in animations {
        match animation {
            Animation::Effect(effect) if effect.effect == PROGRAM_EFFECT => found.push(effect),
            Animation::Composed(group) => visit(&group.animations, found),
            _ => {}
        }
    }
}

/// The scene's programs that follow the music, each with its layer's name.
pub fn programs_that_listen(scene: &Scene) -> Vec<(String, Arc<Header>)> {
    let background = background_layer(scene);
    let layers = scene.layers.iter().map(|l| (&l.name, &l.animations));
    let mut out = Vec::new();
    for (name, animations) in layers.chain([(&background.name, &scene.background_animations)]) {
        let mut found = Vec::new();
        visit(animations, &mut found);
        out.extend(found.into_iter().filter_map(|effect| {
            let header = kino_program::check(effect.code.as_deref()?).ok()?;
            header.hears().then(|| (name.clone(), header))
        }));
    }
    out
}

/// Every program of `scene`, on its layers and its background.
pub(crate) fn program_effects(scene: &Scene) -> Vec<&EffectAnimation> {
    let mut found = Vec::new();
    for layer in &scene.layers {
        visit(&layer.animations, &mut found);
    }
    visit(&scene.background_animations, &mut found);
    found
}

/// Groups that a program of `after` reads though every layer in them is hidden, so it reads
/// nothing. One that was already so in `before` is not said again.
pub fn empty_inputs(before: &Document, after: &Document) -> Vec<String> {
    let lines = |document: &Document| -> BTreeSet<String> {
        (document.scenes.iter())
            .flat_map(|scene| {
                let read = program_effects(scene).into_iter();
                read.flat_map(|effect| effect.inputs.values())
                    .filter_map(|id| empty_input(scene, id))
            })
            .collect()
    };
    let was = lines(before);
    lines(after)
        .into_iter()
        .filter(|l| !was.contains(l))
        .collect()
}

fn empty_input(scene: &Scene, id: &str) -> Option<String> {
    let layers = &scene.layers;
    let group = layers
        .iter()
        .find(|l| l.id == id && l.layer_type == LayerType::Group)?;
    let inside = || layers.iter().filter(|l| l.parent_id.as_deref() == Some(id));
    if inside().next().is_none() || inside().any(|l| l.visible) {
        return None;
    }
    let names: Vec<&str> = inside().map(|l| l.name.as_str()).collect();
    Some(format!(
        "{name} is read by a program but draws nothing: every layer in it is hidden. To keep it out of the picture and still readable, hide the group itself: {show}, {hide}",
        name = group.name,
        show = serde_json::json!({"op": "update_layers", "layers": names, "properties": {"visible": true}}),
        hide = serde_json::json!({"op": "update_layer", "layer": group.name, "properties": {"visible": false}}),
    ))
}

/// The lists of numbers the programs of `scene` read.
pub fn lists_read(scene: &Scene) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for effect in program_effects(scene) {
        let header = kino_program::check(effect.code.as_deref().unwrap_or_default());
        let names = header.map(|h| h.data.clone()).unwrap_or_default();
        out.extend(
            names
                .into_iter()
                .map(|name| effect.data.get(&name).cloned().unwrap_or(name)),
        );
    }
    out
}

/// What is wrong with the programs of `document`, by effect id.
fn problems(document: &Document) -> Vec<(String, OpsError)> {
    let mut out = Vec::new();
    for scene in &document.scenes {
        let backdrop = background_layer(scene);
        let on_layers = scene.layers.iter().map(|l| (l, &l.animations));
        for (layer, animations) in on_layers.chain([(&backdrop, &scene.background_animations)]) {
            let mut found = Vec::new();
            visit(animations, &mut found);
            for effect in found {
                let checked = check(effect, layer, &scene.layers)
                    .and_then(|()| check_lists(effect, layer, document, scene));
                if let Err(e) = checked {
                    out.push((effect.id.clone(), e));
                }
            }
        }
    }
    out
}

/// Checks every program of `after`: any op can bring one in, or delete a layer one reads. One that
/// was already broken in `before` (made by another kino version) does not block other edits.
pub fn check_programs(before: &Document, after: &Document) -> Result<(), OpsError> {
    let found = problems(after);
    if found.is_empty() {
        return Ok(());
    }
    let old = problems(before);
    let new = found.into_iter().find(|(id, e)| {
        !old.iter()
            .any(|(was, o)| was == id && o.to_string() == e.to_string())
    });
    new.map_or(Ok(()), |(_, e)| Err(e))
}
