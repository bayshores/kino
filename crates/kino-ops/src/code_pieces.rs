//! `set_code`: named pieces of code the project keeps once, and that a program pulls in with a line
//! `//! use ink`. Every program carries the text of its pieces, so changing one rewrites each
//! program that uses it, and a copy of a program needs nothing else to draw.

use std::borrow::Cow;
use std::collections::BTreeMap;

use kino_program::{carried, own_code, uses, with_pieces};
use kino_schema::{Animation, Document, EffectAnimation, is_list_name};
use serde_json::Value;

use crate::OpsError;
use crate::clipboard::ClipboardEnvelope;
use crate::programs::{change_code, program_effects, visit};

type Pieces = BTreeMap<String, String>;

/// The ops whose `code` is not a program.
const OTHER_CODE: [&str; 4] = ["set_code", "make_sound", "waive_check", "unwaive_check"];

fn problem(message: impl Into<String>) -> OpsError {
    OpsError::Operation(message.into())
}

/// The layers whose programs use the piece `name`, also through another piece.
pub fn users(document: &Document, name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for scene in &document.scenes {
        let on_layers = scene
            .layers
            .iter()
            .map(|l| (l.name.as_str(), &l.animations));
        for (layer, animations) in on_layers.chain([("background", &scene.background_animations)]) {
            let mut found = Vec::new();
            visit(animations, &mut found);
            let reads = |effect: &&EffectAnimation| {
                let code = effect.code.as_deref().unwrap_or_default();
                carried(code).iter().any(|(piece, _)| *piece == name)
            };
            if found.iter().any(reads) && !out.iter().any(|known| known == layer) {
                out.push(layer.to_string());
            }
        }
    }
    out
}

/// `code` with the project's text of every piece it uses written into it, naming none.
pub fn whole_code(document: &Document, code: &str) -> String {
    let pieces = document.code_pieces.as_ref();
    let find = |name: &str| pieces?.get(name).map(String::as_str);
    kino_program::inlined(with_pieces(code, find).as_deref().unwrap_or(code))
}

/// What the receipt says when a piece that programs already used got new code.
pub fn rewritten(before: &Document, after: &Document) -> Vec<String> {
    let (Some(was), Some(now)) = (&before.code_pieces, &after.code_pieces) else {
        return Vec::new();
    };
    let changed = was
        .iter()
        .filter(|(name, text)| now.get(*name).is_some_and(|new| new != *text));
    changed
        .filter_map(|(name, _)| {
            let on = users(after, name);
            (!on.is_empty()).then(|| {
                format!(
                    "the piece {name} changed, and with it the programs on {}",
                    on.join(", ")
                )
            })
        })
        .collect()
}

/// Why the text of the piece `name` cannot be read at all. A name it takes from the program that
/// will use it (an input, a list, a dot's `vel`) is not a mistake here: that program is checked
/// with it.
fn broken(pieces: &Pieces, name: &str) -> Option<String> {
    let find = |piece: &str| pieces.get(piece).map(String::as_str);
    let alone = format!("//! use {name}\nfn paint(uv: vec2f) -> vec4f {{ return layer(uv); }}");
    let said = match with_pieces(&alone, find) {
        Ok(code) => kino_program::compile(&code).err()?.message,
        Err(missing) => return Some(missing_piece(Some(pieces), &missing)),
    };
    let theirs = ["no definition in scope", "invalid field accessor"];
    (said.starts_with("piece ") && !theirs.iter().any(|t| said.contains(t))).then_some(said)
}

/// Saves `code` as the piece `name` and rewrites every program that uses it; null removes it.
pub fn set_code(document: &mut Document, name: &str, code: &Value) -> Result<(), OpsError> {
    if !is_list_name(name) {
        return Err(problem(format!(
            "\"{name}\" cannot name a piece of code: use 1 to 32 letters, digits or _, starting with a letter."
        )));
    }
    let on = users(document, name);
    let pieces = document.code_pieces.get_or_insert_default();
    if code.is_null() {
        let inside = pieces.iter().filter(|(_, text)| uses(text).contains(&name));
        let readers: Vec<String> = inside
            .map(|(other, _)| format!("the piece {other}"))
            .chain(on.iter().cloned())
            .collect();
        if !readers.is_empty() {
            return Err(problem(format!(
                "The piece {name} is still used by {}; take `//! use {name}` out of that code first.",
                readers.join(", ")
            )));
        }
        pieces.remove(name);
        if pieces.is_empty() {
            document.code_pieces = None;
        }
        return Ok(());
    }
    let text = code
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| problem("set_code needs code: the functions as one text, or null."))?;
    if text
        .lines()
        .any(|line| line.trim_start().starts_with("//! piece"))
    {
        return Err(problem(format!(
            "The piece {name}: `//! piece` lines are kino's own; write one piece per set_code, and `//! use <piece>` for another one it needs."
        )));
    }
    pieces.insert(name.to_string(), text.trim_end().to_string());
    if let Some(said) = broken(pieces, name) {
        return Err(problem(format!("set_code {name}: {said}")));
    }
    settle(document);
    Ok(())
}

/// Makes every program of `document` carry the project's text of the pieces it uses. A piece that
/// came along with a copied program and that the project does not have is kept under its name.
pub fn settle(document: &mut Document) {
    let mut brought = Pieces::new();
    for scene in &document.scenes {
        for effect in program_effects(scene) {
            let code = effect.code.as_deref().unwrap_or_default();
            for (name, text) in carried(code) {
                let known = document.code_pieces.as_ref();
                if !known.is_some_and(|known| known.contains_key(name)) {
                    brought.insert(name.to_string(), text.to_string());
                }
            }
        }
    }
    if !brought.is_empty() {
        document.code_pieces.get_or_insert_default().extend(brought);
    }
    let Some(pieces) = &document.code_pieces else {
        return;
    };
    for scene in &mut document.scenes {
        for layer in &mut scene.layers {
            rewrite(&mut layer.animations, pieces);
        }
        rewrite(&mut scene.background_animations, pieces);
    }
}

fn rewrite(animations: &mut [Animation], pieces: &Pieces) {
    for_each_program(animations, &mut |effect| {
        let code = effect.code.as_deref().unwrap_or_default();
        let whole = with_pieces(code, |name| pieces.get(name).map(String::as_str));
        if let Ok(whole) = whole
            && whole != code
        {
            // Code that does not compile is kept as it is; the check of the whole project names it.
            if change_code(effect, whole.clone()).is_err() {
                effect.code = Some(whole);
            }
        }
    });
}

fn for_each_program(animations: &mut [Animation], change: &mut impl FnMut(&mut EffectAnimation)) {
    for animation in animations {
        match animation {
            Animation::Effect(effect) if effect.effect == kino_anim::PROGRAM_EFFECT => {
                change(effect);
            }
            Animation::Composed(group) => for_each_program(&mut group.animations, change),
            _ => {}
        }
    }
}

/// What is about to be pasted into `document`: a piece it carries whose name means other code there
/// gets a name of its own, so neither the programs that arrive nor those already there change.
pub fn with_free_names<'e>(
    document: &Document,
    envelope: &'e ClipboardEnvelope,
) -> Result<Cow<'e, ClipboardEnvelope>, OpsError> {
    let Some(ours) = &document.code_pieces else {
        return Ok(Cow::Borrowed(envelope));
    };
    let failed = |e: serde_json::Error| problem(e.to_string());
    let mut value = serde_json::to_value(envelope).map_err(failed)?;
    let mut brought = Pieces::new();
    each_code(&mut value, &mut |code| {
        let along = carried(code).into_iter();
        brought.extend(along.map(|(name, text)| (name.to_string(), text.to_string())));
    });
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    // A piece that is the same in both but uses one that is not gets a new name too.
    let clash = |name: &String, text: &String, names: &BTreeMap<String, String>| {
        let other =
            |ours: &String| ours != text || uses(text).iter().any(|n| names.contains_key(*n));
        !names.contains_key(name) && ours.get(name).is_some_and(other)
    };
    while let Some((name, _)) = (brought.iter()).find(|(name, text)| clash(name, text, &names)) {
        let stem: String = name.chars().take(29).collect();
        let free = |new: &String| {
            !ours.contains_key(new)
                && !brought.contains_key(new)
                && !names.values().any(|given| given == new)
        };
        let new = (2..).map(|n| format!("{stem}{n}")).find(free);
        names.insert(name.clone(), new.unwrap_or_default());
    }
    if names.is_empty() {
        return Ok(Cow::Borrowed(envelope));
    }
    each_code(&mut value, &mut |code| {
        let new = |name: &str| names.get(name).cloned().unwrap_or(name.to_string());
        let along: Pieces = (carried(code).into_iter())
            .map(|(name, text)| (new(name), renamed(text, &names)))
            .collect();
        let own = renamed(own_code(code), &names);
        if let Ok(whole) = with_pieces(&own, |name| along.get(name).map(String::as_str)) {
            *code = whole;
        }
    });
    serde_json::from_value(value)
        .map(Cow::Owned)
        .map_err(failed)
}

/// Every text named `code` in `value`.
fn each_code(value: &mut Value, change: &mut impl FnMut(&mut String)) {
    match value {
        Value::Object(holder) => {
            if let Some(Value::String(code)) = holder.get_mut("code") {
                change(code);
            }
            holder.values_mut().for_each(|v| each_code(v, change));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| each_code(v, change)),
        _ => {}
    }
}

/// `code` with the pieces in its `//! use` lines under their new names.
fn renamed(code: &str, names: &BTreeMap<String, String>) -> String {
    let line = |line: &str| {
        let asked = uses(line);
        if !asked.iter().any(|name| names.contains_key(*name)) {
            return line.to_string();
        }
        let named = |name: &&str| names.get(*name).map_or(*name, String::as_str).to_string();
        let new: Vec<String> = asked.iter().map(named).collect();
        format!("//! use {}", new.join(" "))
    };
    code.lines().map(line).collect::<Vec<_>>().join("\n")
}

fn missing_piece(pieces: Option<&Pieces>, name: &str) -> String {
    let there = match pieces.into_iter().flatten().map(|(name, _)| name.as_str()) {
        names if names.clone().next().is_none() => String::new(),
        names => format!(" It has {}.", names.collect::<Vec<_>>().join(", ")),
    };
    format!(
        "`//! use {name}`: the project keeps no piece of code named {name}.{there} Save it with set_code {{name: \"{name}\", code: \"<WGSL>\"}}, in the same edit if you like."
    )
}

/// `op` with every program in it carrying the pieces it uses.
pub fn carry<'o>(pieces: Option<&Pieces>, op: Cow<'o, Value>) -> Result<Cow<'o, Value>, OpsError> {
    let kind = op["type"].as_str().or_else(|| op["op"].as_str());
    if kind.is_some_and(|kind| OTHER_CODE.contains(&kind)) || !asks(&op) {
        return Ok(op);
    }
    let mut op = op.into_owned();
    fill(pieces, &mut op)?;
    Ok(Cow::Owned(op))
}

/// Whether a program somewhere in `value` uses a piece.
fn asks(value: &Value) -> bool {
    match value {
        Value::Object(holder) => {
            let code = holder.get("code").and_then(Value::as_str);
            code.is_some_and(|code| !uses(code).is_empty()) || holder.values().any(asks)
        }
        Value::Array(items) => items.iter().any(asks),
        _ => false,
    }
}

fn fill(pieces: Option<&Pieces>, value: &mut Value) -> Result<(), OpsError> {
    match value {
        Value::Object(holder) => {
            if let Some(Value::String(code)) = holder.get_mut("code")
                && !uses(code).is_empty()
            {
                let along = carried(code);
                let find = |name: &str| {
                    let ours = pieces.and_then(|pieces| pieces.get(name));
                    let came = || along.iter().find(|(n, _)| *n == name).map(|(_, t)| *t);
                    ours.map(String::as_str).or_else(came)
                };
                *code = with_pieces(code, find)
                    .map_err(|missing| problem(missing_piece(pieces, &missing)))?;
            }
            holder.values_mut().try_for_each(|v| fill(pieces, v))
        }
        Value::Array(items) => items.iter_mut().try_for_each(|v| fill(pieces, v)),
        _ => Ok(()),
    }
}
