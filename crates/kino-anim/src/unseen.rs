//! Hidden layers that a program reads: never on screen, never judged, but there for the program.
//!
//! Expanding a scene turns `visible` off for everything inside a hidden layer. The mark made here
//! keeps what each layer said itself, so the tree can hold a hidden layer whole, under a node that
//! is not drawn.

use std::collections::{HashMap, HashSet};

use kino_schema::{Animation, Layer, LayerType};
use serde_json::Value;

/// The mark on an expanded layer: whether it is visible inside the hidden layer around it.
const MARK: &str = "unseenInput";

/// The layers that the programs of one scene read.
pub(crate) struct Read<'a> {
    read: HashSet<&'a str>,
    /// The layers around them.
    around: HashSet<&'a str>,
}

impl<'a> Read<'a> {
    pub(crate) fn of(layers: &'a [Layer], by_id: &HashMap<&'a str, &'a Layer>) -> Self {
        fn collect<'a>(animations: &'a [Animation], out: &mut HashSet<&'a str>) {
            for animation in animations {
                match animation {
                    Animation::Effect(effect) => {
                        out.extend(effect.inputs.values().map(String::as_str));
                    }
                    Animation::Composed(group) => collect(&group.animations, out),
                    _ => {}
                }
            }
        }
        let mut read = HashSet::new();
        for layer in layers {
            collect(&layer.animations, &mut read);
        }
        let mut around = HashSet::new();
        for id in &read {
            let mut parent = by_id.get(id).and_then(|l| l.parent_id.as_deref());
            while let Some(id) = parent {
                if !around.insert(id) {
                    break;
                }
                parent = by_id.get(id).and_then(|l| l.parent_id.as_deref());
            }
        }
        Self { read, around }
    }

    /// Whether a program needs this layer: it reads it, something in it, or something around it.
    pub(crate) fn needs(&self, layer: &Layer, by_id: &HashMap<&'a str, &'a Layer>) -> bool {
        if self.read.is_empty() {
            return false;
        }
        if self.around.contains(layer.id.as_str()) || self.read.contains(layer.id.as_str()) {
            return true;
        }
        let mut seen = HashSet::new();
        let mut parent = layer.parent_id.as_deref();
        while let Some(id) = parent {
            if self.read.contains(id) {
                return true;
            }
            if !seen.insert(id) {
                break;
            }
            parent = by_id.get(id).and_then(|l| l.parent_id.as_deref());
        }
        false
    }
}

/// Keeps the hidden layer `out` for the programs that need it; `own` is its own `visible`.
pub(crate) fn mark(out: &mut Layer, own: bool) {
    if !out.visible && !matches!(out.layer_type, LayerType::Audio | LayerType::Camera) {
        out.extra.insert(MARK.to_string(), Value::Bool(own));
    }
}

/// Takes the marks off, so every kept layer moves as if it were seen. Returns the ids of those
/// that hide themselves and what is in them.
pub(crate) fn take_marks(layers: &mut [Layer]) -> HashSet<String> {
    let mut unseen = HashSet::new();
    for layer in layers {
        if let Some(own) = layer.extra.remove(MARK) {
            layer.visible = true;
            if own != Value::Bool(true) {
                unseen.insert(layer.id.clone());
            }
        }
    }
    unseen
}
