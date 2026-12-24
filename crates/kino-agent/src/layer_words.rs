//! Other words agents use for the two fields of `update_layer`: which layer, and what changes.

use serde_json::{Map, Value};

/// Reads `target` as the layer, and `fields`, `props`, `changes` or `set` as `properties`.
pub(crate) fn read(op_type: &str, op: &mut Map<String, Value>, fixes: &mut Vec<String>) {
    if op_type != "update_layer" {
        return;
    }
    if !op.contains_key("layerId") && op.get("target").is_some_and(Value::is_string) {
        let layer = op.remove("target").unwrap_or_default();
        op.insert("layerId".into(), layer);
        fixes.push("target -> layer".into());
    }
    for word in ["fields", "props", "changes", "set"] {
        if op.contains_key("properties") || !op.get(word).is_some_and(Value::is_object) {
            continue;
        }
        let changes = op.remove(word).unwrap_or_default();
        op.insert("properties".into(), changes);
        fixes.push(format!("{word} -> properties"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn other_words_for_the_layer_and_its_changes_are_read_and_never_overwrite() {
        let read_op = |op: Value| {
            let mut op = op.as_object().cloned().expect("op");
            let mut fixes = Vec::new();
            read("update_layer", &mut op, &mut fixes);
            (Value::Object(op), fixes.len())
        };
        let (op, fixed) = read_op(json!({ "target": "title", "fields": { "opacity": 0.5 } }));
        let meant = json!({ "layerId": "title", "properties": { "opacity": 0.5 } });
        assert_eq!((op, fixed), (meant, 2));
        let both = json!({ "layerId": "a", "target": "b", "properties": {}, "set": { "x": 1 } });
        assert_eq!(read_op(both.clone()), (both, 0));
    }
}
