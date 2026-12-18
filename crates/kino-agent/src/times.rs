//! Times given in words: "after:title", "with:title+0.1", "cue:drop", "f12" and "auto".
//! Port of `engine/blocks/timing.js`.

use std::collections::BTreeSet;

use kino_anim::{animation_playback_length, animation_tree_entries};
use kino_blocks::scene::values::round;
use kino_schema::{Document, Layer, LayerRole, Scene};
use kino_text::FontRegistry;
use serde_json::Value;

use crate::refs::{RefKind, RefResolver, closest};

const FORMS: &str = "Give seconds, \"f12\" (a frame), \"after:<layer or animation>\", \"with:<layer or animation>\", \"cue:<name>\" or \"auto\", each with an offset if you like (\"after:title+0.2\").";
/// Where "auto" starts when nothing has entered yet.
const FIRST: f64 = 0.2;

/// What a time in words is looked up in.
pub struct TimeLookup<'a> {
    pub doc: &'a Document,
    pub scene: &'a Scene,
    pub fonts: &'a FontRegistry,
    pub resolver: &'a RefResolver,
    /// Layers "auto" does not wait for, such as the recipe being made again.
    pub skip: BTreeSet<&'a str>,
}

/// When a layer's entrance starts and ends, in seconds. A layer without an "in" animation counts
/// every animation but hide and show.
pub fn entrance_window(layer: &Layer, fonts: &FontRegistry) -> Option<(f64, f64)> {
    let entries = animation_tree_entries(&layer.animations, true, false).ok()?;
    let kind = |wanted: &str| {
        entries
            .iter()
            .any(|entry| entry.animation.kind_str() == wanted)
    };
    let has_in = kind("in");
    entries
        .iter()
        .filter(|entry| match entry.animation.kind_str() {
            "in" => true,
            "hide" | "show" => false,
            _ => !has_in,
        })
        .map(|entry| window(layer, &entry.animation, fonts))
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

fn window(layer: &Layer, animation: &kino_schema::Animation, fonts: &FontRegistry) -> (f64, f64) {
    let start = animation.start();
    let length = animation_playback_length(layer, animation, Some(fonts)).unwrap_or(0.0);
    (start, start + length)
}

/// `value` as seconds in the scene.
pub fn resolve_at(value: &Value, look: &TimeLookup) -> Result<f64, String> {
    let at = match value {
        Value::Number(number) => number.as_f64().unwrap_or(0.0),
        Value::String(words) => in_words(words.trim(), look)?,
        _ => return Err(format!("A time must be a number or text. {FORMS}")),
    };
    if at < -1e-9 {
        return Err(format!(
            "The time {value} is {} s, before the scene starts.",
            round(at)
        ));
    }
    Ok(at.max(0.0))
}

fn in_words(words: &str, look: &TimeLookup) -> Result<f64, String> {
    if let Ok(seconds) = words.parse::<f64>()
        && seconds.is_finite()
    {
        return Ok(round(seconds));
    }
    if let Some(frame) = words.strip_prefix('f').and_then(|n| n.parse::<u64>().ok()) {
        let fps = look.doc.fps.unwrap_or_default();
        return Ok(fps.frame_to_time(frame));
    }
    if let Some((rest, offset)) = with_offset(words).find(|(rest, _)| *rest == "auto") {
        debug_assert_eq!(rest, "auto");
        return Ok(round(last_entrance(look) + offset));
    }
    let Some((how, name)) = words.split_once(':') else {
        return Err(format!("\"{words}\" is not a time. {FORMS}"));
    };
    let mut refused = None;
    // A whole name wins over a name with an offset: "after:step-2" is the layer step-2.
    for (name, offset) in with_offset(name.trim()) {
        let found = match how {
            "cue" => cue(name, look),
            "after" => named_window(name, look).map(|window| window.1),
            "with" => named_window(name, look).map(|window| window.0),
            _ => return Err(format!("\"{words}\" is not a time. {FORMS}")),
        };
        match found {
            Ok(time) => return Ok(round(time + offset)),
            // The name without its offset is the one the agent meant, so its refusal is said.
            Err(message) => refused = Some(message),
        }
    }
    Err(refused.unwrap_or_else(|| format!("\"{words}\" is not a time. {FORMS}")))
}

/// `words` whole with no offset, then split at its last + or - when a number follows.
fn with_offset(words: &str) -> impl Iterator<Item = (&str, f64)> {
    let split = words.rfind(['+', '-']).filter(|at| *at > 0).and_then(|at| {
        let number = words[at + 1..].trim().trim_end_matches('s');
        let size: f64 = number.parse().ok().filter(|size: &f64| size.is_finite())?;
        let sign = if words[at..].starts_with('-') {
            -1.0
        } else {
            1.0
        };
        Some((words[..at].trim(), sign * size))
    });
    std::iter::once((words, 0.0)).chain(split)
}

fn last_entrance(look: &TimeLookup) -> f64 {
    look.scene
        .layers
        .iter()
        .filter(|layer| !look.skip.contains(layer.id.as_str()))
        .filter(|layer| {
            let quiet = matches!(layer.role, Some(LayerRole::Decor | LayerRole::Background));
            !quiet && layer.perpetual != Some(true)
        })
        .filter_map(|layer| entrance_window(layer, look.fonts))
        .map(|window| window.1)
        .reduce(f64::max)
        .unwrap_or(FIRST)
}

fn cue(name: &str, look: &TimeLookup) -> Result<f64, String> {
    let cues = look.doc.cues.as_deref().unwrap_or_default();
    if let Some(cue) = cues.iter().find(|cue| cue.name == name) {
        // A footage cue follows its clip as earlier ops in this edit left it.
        let placed = cue.layer.as_deref().and_then(|layer| {
            kino_audio_plan::footage_cue_time(look.doc, layer, cue.media.unwrap_or(0.0)).ok()
        });
        return Ok(placed.map_or(cue.time, |placed| {
            round(placed.time).clamp(0.0, kino_schema::MAX_TIME)
        }));
    }
    let names: Vec<String> = cues.iter().map(|cue| cue.name.clone()).collect();
    Err(match closest(name, &names, 3) {
        _ if names.is_empty() => format!("No cue \"{name}\". set_cue {{name, at}} makes one."),
        near if near.is_empty() => format!("No cue \"{name}\"."),
        near => format!("No cue \"{name}\". Did you mean {}?", near.join(", ")),
    })
}

fn named_window(name: &str, look: &TimeLookup) -> Result<(f64, f64), String> {
    if let Some(found) = window_of_id(name, look) {
        return found;
    }
    for kind in [RefKind::Animation, RefKind::Layer] {
        if let Ok(id) = look.resolver.resolve(name, kind)
            && let Some(found) = window_of_id(&id, look)
        {
            return found;
        }
    }
    let names: Vec<String> = look.scene.layers.iter().map(|l| l.id.clone()).collect();
    let near = closest(name, &names, 3);
    let hint = if near.is_empty() {
        String::new()
    } else {
        format!(" Did you mean {}?", near.join(", "))
    };
    Err(format!(
        "No layer or animation \"{name}\" in scene {}.{hint}",
        look.scene.id
    ))
}

fn window_of_id(id: &str, look: &TimeLookup) -> Option<Result<(f64, f64), String>> {
    for layer in &look.scene.layers {
        if layer.id == id {
            return Some(entrance_window(layer, look.fonts).ok_or_else(|| {
                format!("{id} has no entrance to time from; give a time in seconds.")
            }));
        }
        let entries = animation_tree_entries(&layer.animations, false, true).unwrap_or_default();
        if let Some(entry) = entries.iter().find(|entry| entry.animation.id() == id) {
            return Some(Ok(window(layer, &entry.animation, look.fonts)));
        }
    }
    None
}

/// Every scene, layer and animation ID in the document, leaving out one scene.
pub fn ids_in_document(doc: &Document, without: Option<&str>) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for scene in &doc.scenes {
        if without == Some(scene.id.as_str()) {
            continue;
        }
        ids.insert(scene.id.clone());
        for layer in &scene.layers {
            ids.insert(layer.id.clone());
            let entries = animation_tree_entries(&layer.animations, false, true);
            for entry in entries.unwrap_or_default() {
                ids.insert(entry.animation.id().to_string());
            }
        }
    }
    ids
}
