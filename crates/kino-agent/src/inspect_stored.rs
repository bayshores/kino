//! What `inspect` prints of a layer or an animation beyond its place: every stored value that is
//! not the usual one, as the JSON an edit takes back.

use kino_schema::{Animation, Layer, create_layer_with_id};
use serde_json::{Map, Value, json};

/// A longer value is cut or counted.
const VALUE_CHARS: usize = 240;
/// The most a program's own code takes in one answer.
const CODE_CHARS: usize = 16_000;

/// Said beside the layer already, or only of use to kino.
const LAYER_SAID: &[&str] = &[
    "id",
    "name",
    "type",
    "parentId",
    "animations",
    "x",
    "y",
    "width",
    "height",
    "opacity",
    "rotation",
    "fontSource",
    "cutoutPart",
    "subjectBox",
    "subjectPath",
    "subjectShapes",
];
const ANIMATION_SAID: &[&str] = &[
    "id",
    "name",
    "kind",
    "start",
    "duration",
    "effect",
    "code",
    "keepStill",
];

/// What an animation has when nobody chose it.
fn usual(key: &str, value: &Value) -> bool {
    match key {
        "enabled" => *value == json!(true),
        "unit" => *value == json!("layer"),
        "order" => *value == json!("forward"),
        "stagger" => value.as_f64() == Some(0.0),
        _ => false,
    }
}

fn empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

/// The value as it goes into an answer.
fn short(value: &Value) -> Value {
    match value {
        Value::String(s) if s.chars().count() > VALUE_CHARS => {
            let cut: String = s.chars().take(VALUE_CHARS / 2).collect();
            json!(format!("{cut}... ({} characters)", s.chars().count()))
        }
        Value::Array(a) if value.to_string().len() > VALUE_CHARS * 3 => {
            json!(format!("({} items)", a.len()))
        }
        Value::Object(o) if value.to_string().len() > VALUE_CHARS * 3 => {
            Value::Object(o.iter().map(|(k, v)| (k.clone(), short(v))).collect())
        }
        // 14.0 reads as 14, the way it was written.
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => json!(f as i64),
            _ => value.clone(),
        },
        Value::Array(a) => Value::Array(a.iter().map(short).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), short(v))).collect()),
        _ => value.clone(),
    }
}

/// What differs from `plain`, one level into settings such as the camera's.
fn changed(own: &Map<String, Value>, plain: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in own {
        let before = plain.get(key);
        if before == Some(value) || (before.is_none() && empty(value)) {
            continue;
        }
        let value = match (value, before) {
            (Value::Object(v), Some(Value::Object(b))) => Value::Object(changed(v, b)),
            _ => value.clone(),
        };
        out.insert(key.clone(), short(&value));
    }
    out
}

/// The layer's values that are not the usual ones, or the `wanted` fields whatever they are.
pub(crate) fn layer_values(layer: &Layer, wanted: Option<&[String]>) -> String {
    let object = |layer: &Layer| match serde_json::to_value(layer) {
        Ok(Value::Object(o)) => o,
        _ => Map::new(),
    };
    let own = object(layer);
    let shown = match wanted.filter(|w| !w.is_empty()) {
        Some(wanted) => (wanted.iter())
            .filter_map(|key| Some((key.clone(), short(own.get(key)?))))
            .collect(),
        None => {
            let plain = object(&create_layer_with_id(layer.layer_type, "plain"));
            let mut shown = changed(&own, &plain);
            shown.retain(|key, _| !LAYER_SAID.contains(&key.as_str()));
            shown
        }
    };
    if shown.is_empty() {
        return String::new();
    }
    format!("\n    {}", Value::Object(shown))
}

/// The animation's values. `whole`: with all of a program's own code.
pub(crate) fn animation_values(animation: &Animation, whole: bool) -> String {
    let Ok(Value::Object(own)) = serde_json::to_value(animation) else {
        return String::new();
    };
    let shown: Map<String, Value> = own
        .iter()
        .filter(|(k, v)| !ANIMATION_SAID.contains(&k.as_str()) && !empty(v) && !usual(k, v))
        .map(|(k, v)| (k.clone(), short(v)))
        .collect();
    let mut text = if shown.is_empty() {
        String::new()
    } else {
        format!("\n    {}", Value::Object(shown))
    };
    if let Some(code) = own.get("code").and_then(Value::as_str) {
        let code = kino_program::own_code(code);
        let lines = code.lines().count();
        text.push_str(&if !whole {
            format!("\n    code: {lines} lines, shown when you inspect this animation by its code")
        } else if code.len() <= CODE_CHARS {
            format!("\n    code:\n{code}")
        } else {
            format!("\n    code: {lines} lines, too long to show")
        });
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::{LayerType, create_layer_with_id};

    #[test]
    fn values_that_were_chosen_are_printed_as_an_edit_takes_them() {
        let mut eye = create_layer_with_id(LayerType::Camera, "eye");
        assert_eq!(layer_values(&eye, None), "");
        eye.z = -300.0;
        if let Some(camera) = eye.camera.as_mut() {
            camera.pan_deg = 14.0;
        }
        assert_eq!(
            layer_values(&eye, None),
            "\n    {\"z\":-300,\"camera\":{\"panDeg\":14}}"
        );
        let wanted = ["opacity".to_string()];
        assert_eq!(layer_values(&eye, Some(&wanted)), "\n    {\"opacity\":1}");

        let fly = json!({ "kind": "custom", "id": "a", "name": "fly", "start": 0.0, "duration": 3.0,
            "easing": "in-out", "from": { "z": -300 }, "to": { "z": 160.5 },
            "unit": "layer", "stagger": 0.0, "order": "forward" });
        let fly: Animation = serde_json::from_value(fly).expect("an animation");
        assert_eq!(
            animation_values(&fly, false),
            "\n    {\"easing\":\"in-out\",\"from\":{\"z\":-300},\"to\":{\"z\":160.5}}"
        );
    }
}
