//! The scene a move works on: puts a built move in and takes one out again.
use super::runner::{MadeMove, Place, made_by, refuse};
use super::text::plain_layer;
use crate::BlocksError;
use crate::scene::style::Frame;
use crate::scene::values::{Fields, Object, object};
use kino_schema::Layer;
use serde_json::{Value, json};

/// The clip fields a move may change; they go back to what they were when it is removed.
pub(crate) const RESTORED: [&str; 7] = [
    "mediaStart",
    "mediaOffset",
    "mediaDuration",
    "mediaFreeze",
    "mediaInterpolation",
    "mediaMotionBlur",
    "volume",
];

/// The scene a move works on. `layers` are bottom of the stack first; `moves` are the records of
/// the moves already in it.
#[derive(Debug, Clone, Default)]
pub struct MoveScene {
    pub width: f64,
    pub height: f64,
    pub duration: f64,
    pub layers: Vec<Object>,
    pub moves: Vec<Value>,
}

impl MoveScene {
    /// The scene with every field of its layers written out.
    pub fn new(frame: Frame, duration: f64, layers: &[Layer], moves: Vec<Value>) -> Self {
        Self {
            width: frame.width,
            height: frame.height,
            duration,
            layers: layers.iter().map(plain_layer).collect(),
            moves,
        }
    }

    fn layer_mut(&mut self, id: &str) -> Option<&mut Object> {
        self.layers
            .iter_mut()
            .find(|layer| layer.string("id") == id)
    }

    fn position(&self, id: &str) -> Option<usize> {
        self.layers
            .iter()
            .position(|layer| layer.string("id") == id)
    }

    /// Takes away what the move `id` made: its layers, the animations it put on others, and its
    /// changes to clip timing.
    pub fn remove(&mut self, id: &str) {
        let record = self
            .moves
            .iter()
            .find(|entry| entry["id"].as_str() == Some(id));
        let restore = record
            .and_then(|entry| entry.get("restore").cloned())
            .map(object)
            .unwrap_or_default();
        for (layer, before) in restore {
            let Some(layer) = self.layer_mut(&layer) else {
                continue;
            };
            for (key, value) in object(before) {
                if value.is_null() {
                    layer.remove(&key);
                } else {
                    layer.insert(key, value);
                }
            }
        }
        self.layers.retain(|layer| !made_by(layer, id));
        let prefix = format!("{id}.");
        for layer in &mut self.layers {
            if let Some(Value::Array(list)) = layer.get_mut("animations") {
                list.retain(|animation| {
                    !animation["id"]
                        .as_str()
                        .is_some_and(|name| name.starts_with(&prefix))
                });
            }
        }
        self.moves.retain(|entry| entry["id"].as_str() != Some(id));
    }

    /// Puts a built move into the scene: its layers where their place says, its animations on
    /// their layers, and its record (with its settings, so it can be made again).
    pub fn place(
        &mut self,
        id: &str,
        name: &str,
        settings: &Object,
        made: &MadeMove,
    ) -> Result<(), BlocksError> {
        for (layer, above) in &made.raises {
            if let Some(from) = self.position(layer) {
                let raised = self.layers.remove(from);
                let to = self.position(above).map_or(0, |index| index + 1);
                self.layers.insert(to, raised);
            }
        }
        for (layer, place) in &made.added {
            let index = match place {
                Place::Bottom => Some(0),
                Place::Top => Some(self.layers.len()),
                Place::Below(beside) => self.position(beside),
                Place::Above(beside) => self.position(beside).map(|index| index + 1),
            };
            let Some(index) = index else {
                return refuse(format!(
                    "{name}: no layer {} to place {} next to.",
                    place.beside().unwrap_or_default(),
                    layer.string("id")
                ));
            };
            self.layers.insert(index, layer.clone());
        }
        let mut restore = Object::new();
        for (layer_id, fields) in &made.sets {
            let Some(layer) = self.layer_mut(layer_id) else {
                continue;
            };
            let before = restore.entry(layer_id.clone()).or_insert_with(|| json!({}));
            for (key, value) in fields {
                let old = layer.get(key).cloned().unwrap_or_default();
                if before.get(key).is_none() {
                    before[key] = old;
                }
                layer.insert(key.clone(), value.clone());
            }
        }
        for entry in &made.animations {
            if let Some(layer) = self.layer_mut(&entry.layer)
                && let Some(list) = layer
                    .entry("animations")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
            {
                list.push(Value::Object(entry.animation.clone()));
            }
        }
        let mut record = object(json!({
            "id": id, "name": name, "settings": settings, "tags": made.tags,
            "start": made.start, "end": made.end,
        }));
        if !made.cues.is_empty() {
            let names: Vec<&Value> = made.cues.iter().map(|cue| &cue["name"]).collect();
            record.put("cues", json!(names));
        }
        if let Some(trigger) = &made.trigger {
            record.put("trigger", trigger.clone());
        }
        if !restore.is_empty() {
            record.put("restore", restore);
        }
        self.moves.retain(|entry| entry["id"].as_str() != Some(id));
        self.moves.push(Value::Object(record));
        Ok(())
    }
}
