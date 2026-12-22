//! When a new layer is on screen. A person says "this title from 1 s for 2 s"; the document says
//! it with a Show and a Hide step (or, for a clip, with the time its media plays). `add_layer`
//! takes the plain words and writes whichever fits the layer.

use serde_json::{Map, Value, json};

use crate::translate::time_from_text;

const FROM: &[&str] = &["start", "startTime", "showAt", "at", "delay"];
const UNTIL: &[&str] = &["end", "endTime", "hideAt", "until"];
const LONG: &[&str] = &["duration", "dur"];

/// The Show and Hide steps `op` (an `add_layer`) asks for with its time words, taken out of `op`
/// and `props`. A video or audio layer gets its media times instead, and no steps.
pub fn take(
    op: &mut Map<String, Value>,
    props: &mut Map<String, Value>,
    fixes: &mut Vec<String>,
) -> Vec<Value> {
    let layer_type = op.get("layerType").and_then(Value::as_str).unwrap_or("");
    let plays = matches!(layer_type, "video" | "audio");
    // On a layer that plays no media these two can only mean the layer's own time.
    let (media_from, media_long): (&[&'static str], &[&'static str]) =
        if plays || layer_type.is_empty() {
            (&[], &[])
        } else {
            (&["mediaStart"], &["mediaDuration"])
        };
    let mut said = Vec::new();
    let mut time = |names: &[&'static str], more: &[&'static str]| {
        names.iter().chain(more).find_map(|name| {
            let place = if op.get(*name).is_some_and(|v| seconds(v).is_some()) {
                &mut *op
            } else {
                &mut *props
            };
            let value = place.get(*name).and_then(seconds)?;
            place.remove(*name);
            said.push(*name);
            Some(value)
        })
    };
    let from = time(FROM, media_from);
    let until = time(UNTIL, &[]);
    let long = time(LONG, media_long);
    if said.is_empty() {
        return Vec::new();
    }
    let start = from.unwrap_or(0.0).max(0.0);
    let end = until.or(long.map(|long| start + long));
    if plays {
        props.entry("mediaStart").or_insert(json!(start));
        if let Some(end) = end {
            props
                .entry("mediaDuration")
                .or_insert(json!(round(end - start)));
        }
        fixes.push(format!("{} -> mediaStart, mediaDuration", said.join(", ")));
        return Vec::new();
    }
    let mut steps = Vec::new();
    if start > 0.0 {
        steps.push(json!({ "name": "Show", "kind": "show", "start": round(start) }));
    }
    if let Some(end) = end {
        steps.push(json!({ "name": "Hide", "kind": "hide", "start": round(end) }));
    }
    fixes.push(format!("{} -> show and hide steps", said.join(", ")));
    steps
}

fn seconds(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| {
        value
            .as_str()
            .is_some()
            .then(|| time_from_text(value))
            .flatten()
    })
}

fn round(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_takes_the_time_it_is_on_screen() {
        let took = |op: Value| {
            let mut op = op.as_object().cloned().expect("an op");
            let mut props = op
                .remove("properties")
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let steps = take(&mut op, &mut props, &mut Vec::new());
            assert_eq!(op.len(), 1, "only layerType stays: {op:?}");
            (steps, Value::Object(props))
        };
        let at = |steps: &[Value]| -> Vec<(String, f64)> {
            steps
                .iter()
                .map(|s| {
                    (
                        s["kind"].as_str().unwrap_or("").to_string(),
                        s["start"].as_f64().unwrap_or(-1.0),
                    )
                })
                .collect()
        };
        let shown = vec![("show".to_string(), 1.0), ("hide".to_string(), 3.5)];
        for op in [
            json!({ "layerType": "text", "start": 1, "duration": "2.5s" }),
            json!({ "layerType": "text", "start": 1, "end": 3.5 }),
            json!({ "layerType": "text", "properties": { "mediaStart": 1, "mediaDuration": 2.5 } }),
        ] {
            let (steps, props) = took(op);
            assert_eq!(at(&steps), shown);
            assert_eq!(props, json!({}));
        }
        let (steps, props) = took(json!({ "layerType": "video", "start": 1, "duration": 2 }));
        assert!(steps.is_empty());
        assert_eq!(props, json!({ "mediaStart": 1.0, "mediaDuration": 2.0 }));
        assert!(took(json!({ "layerType": "text" })).0.is_empty());
    }
}
