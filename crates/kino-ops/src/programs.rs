//! `effect: "program"`: an effect whose GPU code the agent writes. Adding, changing and copying
//! one, and the check that its code compiles and the layers it reads are there.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use kino_anim::{
    PROGRAM_EFFECT, background_layer, create_program_animation, definition_of,
    normalize_parameters_of,
};
use kino_program::{FROM_SHOT, Header, is_shot_input};
use kino_schema::{Animation, Document, EffectAnimation, KeepStill, Layer, Scene};
use serde_json::{Map, Value};

use crate::OpsError;
use crate::animations::map_animation_tree;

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

fn compiles(code: &str, layer: &Layer) -> Result<Arc<Header>, OpsError> {
    kino_program::check(code).map_err(|e| problem(format!("The program on {}: {e}", layer.name)))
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
    if effect.keep_still != Some(KeepStill::Off) {
        return Err(problem(format!(
            "The transition on {} plays only from its start to its end: leave keepStill \"off\".",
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
    let header = compiles(code, layer)?;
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
    Ok(())
}

/// Builds the effect of one `add_animation {effect:"program", code, params?, inputs?}`.
pub(crate) fn create(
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
                "effect \"program\" needs code: WGSL with paint(uv), step(uv), scatter(d) or bend(uv). library {topic:\"effects\", name:\"program\"} shows how to write one.",
            )
        })?;
    let header = compiles(code, layer)?;
    let mut made = create_program_animation(
        code,
        inputs(op, scene)?,
        layer,
        scene.duration,
        id,
        &settings(op),
    )
    .map_err(|e| problem(format!("The program on {}: {e}", layer.name)))?;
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

/// Takes the settings (and a program's code and inputs) out of an `update_animation` patch and
/// puts them into `effect`. Settings the new code no longer declares are dropped; its new ones
/// start at their defaults.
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
        if let Some(code) = patch.remove("code") {
            compiles(code.as_str().unwrap_or_default(), layer)?;
            effect.code = code.as_str().map(String::from);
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
        }
    }
    if !given.is_empty() {
        let known = definition_of(effect).map_err(anim)?;
        let given = normalize_parameters_of(&known, &given, true).map_err(anim)?;
        effect.to.extend(given);
    }
    Ok(())
}

/// Points copied programs at the copied layers they read; a layer that was not copied stays.
pub(crate) fn relink(animations: Vec<Animation>, ids: &HashMap<String, String>) -> Vec<Animation> {
    let reads = |a: &Animation| match a {
        Animation::Effect(e) => !e.inputs.is_empty(),
        Animation::Composed(_) => true,
        _ => false,
    };
    if !animations.iter().any(reads) {
        return animations;
    }
    map_animation_tree(&animations, &|animation| {
        let mut next = animation.clone();
        if let Animation::Effect(effect) = &mut next {
            for id in effect.inputs.values_mut() {
                if let Some(copy) = ids.get(id) {
                    id.clone_from(copy);
                }
            }
        }
        next
    })
}

fn visit<'a>(animations: &'a [Animation], found: &mut Vec<&'a EffectAnimation>) {
    for animation in animations {
        match animation {
            Animation::Effect(effect) if effect.effect == PROGRAM_EFFECT => found.push(effect),
            Animation::Composed(group) => visit(&group.animations, found),
            _ => {}
        }
    }
}

/// Checks every program of `document`: any op can bring one in, or delete a layer one reads.
pub(crate) fn check_all(document: &Document) -> Result<(), OpsError> {
    for scene in &document.scenes {
        for layer in &scene.layers {
            let mut found = Vec::new();
            visit(&layer.animations, &mut found);
            for effect in found {
                check(effect, layer, &scene.layers)?;
            }
        }
        let mut found = Vec::new();
        visit(&scene.background_animations, &mut found);
        for effect in found {
            check(effect, &background_layer(scene), &scene.layers)?;
        }
    }
    Ok(())
}
