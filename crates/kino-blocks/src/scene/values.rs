//! Number and layer helpers the scene builder shares. Layers and animations are JSON objects
//! while a recipe works on them, so a recipe reads like the project file it writes.
use kino_schema::{LayerType, create_layer_with_id};
use serde_json::{Map, Value};

/// A layer or an animation while it is being built.
pub type Object = Map<String, Value>;

/// The nearest whole number; a half goes up, also below zero (as project files always did).
pub fn whole(value: f64) -> f64 {
    let low = value.floor();
    if value - low >= 0.5 { low + 1.0 } else { low }
}

/// `value` rounded to `places` decimals.
pub fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    whole(value * scale) / scale
}

/// `value` rounded to a thousandth (a millisecond of a time in seconds).
pub fn round(value: f64) -> f64 {
    round_to(value, 3)
}

/// How long a text is for a length limit: UTF-16 units, as project files always counted.
pub(crate) fn length_of(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The start of `text`, cut to `most` UTF-16 units (never inside a letter).
pub fn cut(text: &str, most: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|letter| {
            used += letter.len_utf16();
            used <= most
        })
        .collect()
}

/// `text` whole when it is at most `most` long, else its start and an ellipsis.
pub fn short(text: &str, most: usize) -> String {
    if length_of(text) > most {
        format!("{}…", cut(text, most - 3))
    } else {
        text.to_string()
    }
}

/// Reading and changing a layer or an animation.
pub trait Fields {
    /// A number field; 0 when it is missing.
    fn number(&self, key: &str) -> f64;
    /// A text field; empty when it is missing.
    fn string(&self, key: &str) -> &str;
    fn put(&mut self, key: &str, value: impl Into<Value>);
}

impl Fields for Object {
    fn number(&self, key: &str) -> f64 {
        self.get(key).and_then(Value::as_f64).unwrap_or(0.0)
    }

    fn string(&self, key: &str) -> &str {
        self.get(key).and_then(Value::as_str).unwrap_or_default()
    }

    fn put(&mut self, key: &str, value: impl Into<Value>) {
        self.insert(key.to_string(), value.into());
    }
}

/// The object inside a `json!({...})`; anything else is an empty object.
pub fn object(value: Value) -> Object {
    match value {
        Value::Object(map) => map,
        _ => Object::new(),
    }
}

/// A layer of this type with every default filled in and `fields` on top.
pub fn create_layer(layer_type: LayerType, fields: Value) -> Object {
    let made = serde_json::to_value(create_layer_with_id(layer_type, "")).unwrap_or_default();
    let mut layer = object(made);
    layer.extend(object(fields));
    layer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_halves_up_and_cuts_by_length() {
        assert_eq!([whole(2.5), whole(-2.5), whole(-2.6)], [3.0, -2.0, -3.0]);
        assert_eq!(round(1.0005), 1.001);
        assert_eq!(short("abcdefgh", 6), "abc…");
        assert_eq!(short("abc", 6), "abc");
    }
}
