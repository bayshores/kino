//! `grow` in `look {mode:"variants"}`: programs kino writes itself, turned into the entries an
//! agent could have written. A plain `grow:true` gives new ideas on every call; `from` takes tries
//! of the newest sheet (or the program on the layer) further, changed or crossed with each other.

use kino_program::{Form, Grown, Wish, breed, grow, mutate, read_color};
use kino_schema::{Layer, LayerType, Scene};
use serde_json::{Map, Value, json};

/// Tries an entry makes when it has no `count`, and when the call names no programs at all.
const GROWN: usize = 6;
const GROWN_ALONE: usize = 12;
const MOST: usize = 24;
const FIELDS: [&str; 6] = ["form", "energy", "readable", "colors", "seed", "from"];

/// The code, settings, inputs and 3D models of a program that others grow from.
pub(crate) struct Parent {
    pub code: String,
    pub params: Value,
    pub inputs: Value,
    pub models: Value,
}

/// Where the call looks for parents: a kept try by its code (`V3`), or the layer's program.
pub(crate) type FindParent<'a> = dyn Fn(Option<&str>) -> Result<Parent, String> + 'a;

/// An entry ready to try, with what it does in words when kino wrote it.
pub(crate) type Entry = (Value, Option<String>);

/// What the call asked for when it gave no programs: a sheet of new ones.
pub(crate) fn alone() -> Vec<Value> {
    vec![json!({ "grow": true, "count": GROWN_ALONE })]
}

/// The entries with every `grow` written out as code. `fresh` starts the seeds of entries that
/// name none, so it should differ between calls.
pub(crate) fn written_out(
    entries: &[Value],
    scene: &Scene,
    layer: &Layer,
    fresh: u64,
    find: &FindParent<'_>,
) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    let mut fresh = fresh;
    for (index, entry) in entries.iter().enumerate() {
        let Some(asked) = entry.get("grow").filter(|v| **v != Value::Bool(false)) else {
            out.push((entry.clone(), None));
            continue;
        };
        let nth = index + 1;
        let mut made = grown(entry, asked, scene, layer, &mut fresh, find)
            .map_err(|e| format!("programs {nth}: {e}"))?;
        out.append(&mut made);
    }
    Ok(out)
}

fn grown(
    entry: &Value,
    asked: &Value,
    scene: &Scene,
    layer: &Layer,
    fresh: &mut u64,
    find: &FindParent<'_>,
) -> Result<Vec<Entry>, String> {
    let none = Map::new();
    let asked = match asked {
        Value::Bool(_) => &none,
        Value::Object(asked) => asked,
        _ => return Err("grow is true, or {form, energy, readable, colors, seed, from}.".into()),
    };
    if let Some(extra) = asked.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!(
            "grow has no field \"{extra}\". Its fields: {}.",
            FIELDS.join(", ")
        ));
    }
    if entry.get("code").is_some() || entry.get("params").is_some() {
        return Err("grow writes the code and its settings; leave out code and params.".into());
    }
    let count = entry
        .get("count")
        .and_then(Value::as_u64)
        .map_or(GROWN, |n| (n as usize).clamp(1, MOST));
    let seed = match asked.get("seed") {
        None => {
            let seed = *fresh;
            *fresh += count as u64;
            seed
        }
        Some(seed) => seed.as_u64().ok_or("grow seed is a whole number.")?,
    };
    let parents = parents(asked.get("from"), find)?;
    let wish = wish(asked, entry, scene, layer)?;
    let mut out = Vec::new();
    for turn in 0..count as u64 {
        let seed = seed + turn;
        let made = match &parents[..] {
            [] => {
                let mut wish = wish.clone();
                if !asked.contains_key("energy") {
                    // A sheet from quiet to wild, in an order unrelated to the ideas.
                    wish.energy = 0.25 + 0.7 * (seed as f64 * 0.618_034).fract();
                }
                Some(grow(seed, &wish))
            }
            [one] => mutate(&one.code, seed),
            // Who gives the main idea takes turns.
            [a, b, ..] if turn % 2 == 0 => breed(&a.code, &b.code, seed),
            [a, b, ..] => breed(&b.code, &a.code, seed),
        };
        let Some(Grown { code, story }) = made else {
            continue;
        };
        let first = &parents.get(if parents.len() > 1 {
            turn as usize % 2
        } else {
            0
        });
        out.push((
            as_entry(entry, *first, code, seed),
            Some(format!("{} (seed {seed})", gist(&story))),
        ));
    }
    if out.is_empty() {
        return Err(
            "these programs share no part that could be swapped; change them by hand.".into(),
        );
    }
    Ok(out)
}

/// The idea and the material of a grown program's story, which goes on to its pattern and timing.
fn gist(story: &str) -> String {
    let idea = story
        .split([';', ','])
        .next()
        .unwrap_or(story)
        .trim_end_matches('.');
    let material = story
        .split_once("finished as ")
        .and_then(|(_, rest)| rest.split(", in ").next())
        .map(|m| format!(", as {}", m.trim_end_matches('.')));
    format!("{idea}{}", material.unwrap_or_default())
}

/// The entry with its code, and the inputs and settings that this code declares.
fn as_entry(entry: &Value, parent: Option<&Parent>, code: String, seed: u64) -> Value {
    let mut made = entry.as_object().cloned().unwrap_or_default();
    made.remove("grow");
    made.remove("count");
    if let Ok(header) = kino_program::check(&code) {
        let mut inputs = Map::new();
        let mut params = Map::new();
        for from in [parent.map(|p| &p.inputs), entry.get("inputs")] {
            for (name, value) in from.and_then(Value::as_object).into_iter().flatten() {
                if header.inputs.iter().any(|input| input.name == *name) {
                    inputs.insert(name.clone(), value.clone());
                }
            }
        }
        let mut models = Map::new();
        for from in [parent.map(|p| &p.models), entry.get("models")] {
            for (name, value) in from.and_then(Value::as_object).into_iter().flatten() {
                if header.models.contains(name) {
                    models.insert(name.clone(), value.clone());
                }
            }
        }
        if !models.is_empty() {
            made.insert("models".into(), Value::Object(models));
        }
        for (name, value) in parent
            .and_then(|p| p.params.as_object())
            .into_iter()
            .flatten()
        {
            if header.params.iter().any(|param| param.name == *name) {
                params.insert(name.clone(), value.clone());
            }
        }
        made.insert("inputs".into(), Value::Object(inputs));
        made.insert("params".into(), Value::Object(params));
    }
    made.entry("name")
        .or_insert_with(|| json!(format!("grown {seed}")));
    made.insert("code".into(), json!(code));
    Value::Object(made)
}

fn parents(from: Option<&Value>, find: &FindParent<'_>) -> Result<Vec<Parent>, String> {
    let named = |value: &Value| match value.as_str().map(str::trim) {
        Some(word) if word.eq_ignore_ascii_case("now") => find(None),
        Some(word) if !word.is_empty() => find(Some(word)),
        _ => Err("grow from is \"V3\", \"now\" (the layer's program) or two of them.".to_string()),
    };
    match from {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(list)) if (1..=2).contains(&list.len()) => {
            list.iter().map(named).collect()
        }
        Some(Value::Array(_)) => Err("grow from takes one or two programs.".into()),
        Some(one) => Ok(vec![named(one)?]),
    }
}

fn wish(
    asked: &Map<String, Value>,
    entry: &Value,
    scene: &Scene,
    layer: &Layer,
) -> Result<Wish, String> {
    let form = match asked.get("form").and_then(Value::as_str) {
        None => None,
        Some("paint") => Some(Form::Paint),
        Some("step") => Some(Form::Step),
        Some("scatter") => Some(Form::Scatter),
        Some("bend") => Some(Form::Bend),
        Some(other) => {
            return Err(format!(
                "grow form \"{other}\" is not paint, step, scatter or bend."
            ));
        }
    };
    let mut colors = Vec::new();
    for color in asked
        .get("colors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let read = color.as_str().and_then(read_color);
        colors.push(read.ok_or_else(|| format!("grow colors: {color} is not a #rrggbb color."))?);
    }
    let inputs = entry.get("inputs").and_then(Value::as_object);
    if let Some(name) = inputs.and_then(|i| i.keys().find(|name| *name != "other")) {
        return Err(format!(
            "a grown program calls its input other: inputs:{{other:\"<layer>\"}}, not \"{name}\"."
        ));
    }
    Ok(Wish {
        form,
        energy: asked
            .get("energy")
            .and_then(Value::as_f64)
            .unwrap_or(0.5)
            .clamp(0.0, 1.0),
        readable: asked
            .get("readable")
            .and_then(Value::as_bool)
            .unwrap_or(matches!(layer.layer_type, LayerType::Text)),
        colors,
        input: inputs.is_some_and(|i| !i.is_empty()),
        music: scene
            .layers
            .iter()
            .any(|l| matches!(l.layer_type, LayerType::Audio)),
    })
}
