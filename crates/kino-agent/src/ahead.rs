//! An edit's slow ops, started before their turn: while one cut-out or made sound is made, the next
//! ones of the edit are made beside it. An op started here answers nothing. It only leaves what it
//! made where the op itself finds it (the kept cut-outs, the project's made sounds), so an edit
//! gives the same document as one op after the other.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use kino_ops::{OperationContext, apply_operations};
use kino_schema::Document;
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;
use tokio::task::JoinSet;

use crate::AgentService;

/// How many of the ops after this one are started.
const NEXT_CUTS: usize = crate::cutout_op::AT_ONCE;
const NEXT_SOUNDS: usize = crate::script_frames::HOSTS - 1;

#[derive(Default)]
pub(crate) struct Ahead {
    started: BTreeSet<usize>,
    /// Stopped with the edit.
    runs: JoinSet<()>,
}

impl Ahead {
    /// Before op `at` of the edit runs: starts the next ones of its kind that depend on nothing
    /// still to come.
    pub fn start(&mut self, svc: &AgentService, doc: &Document, ops: &[Value], at: usize) {
        let kind = kind_of(&ops[at]);
        let next = match kind {
            "cut_out" => next_cuts(doc, ops, at),
            "make_sound" => next_sounds(ops, at),
            _ => return,
        };
        if next.iter().all(|k| self.started.contains(k)) {
            return;
        }
        let doc = match kind {
            "cut_out" => Arc::new(with_layers(doc, &ops[at..next[next.len() - 1]])),
            _ => Arc::new(doc.clone()),
        };
        for k in next {
            if !self.started.insert(k) {
                continue;
            }
            let (svc, doc, op) = (svc.clone(), doc.clone(), ops[k].clone());
            self.runs.spawn(async move {
                // What is wrong with it is said by the op itself.
                let _ = match kind_of(&op) {
                    "cut_out" => Box::pin(crate::cutout_op::apply(&svc, &doc, &op)).await,
                    _ => Box::pin(crate::sound_code::apply(&svc, &doc, &op, None)).await,
                };
            });
        }
    }
}

fn kind_of(op: &Value) -> &str {
    op["type"].as_str().unwrap_or_default()
}

/// The next cut-outs whose layer only an add_layer of this edit touches before them. Ops that
/// change how long scenes and clips show end the search. One that cuts what an op before it still
/// has to cut waits its turn: it may play that one's file instead of making its own.
fn next_cuts(doc: &Document, ops: &[Value], at: usize) -> Vec<usize> {
    const PLAIN: &[&str] = &[
        "add_layer",
        "cut_out",
        "make_sound",
        "update_layer",
        "add_animation",
        "add_animations",
        "fly_to",
        "focus_on",
        "shoot",
        "bend_time",
    ];
    let mut next = Vec::new();
    for (k, op) in ops.iter().enumerate().skip(at + 1) {
        if next.len() == NEXT_CUTS || !PLAIN.contains(&kind_of(op)) {
            break;
        }
        let Some(layer) = (op["layerId"].as_str()).filter(|_| kind_of(op) == "cut_out") else {
            continue;
        };
        let touched = |op: &Value| kind_of(op) != "add_layer" && op.to_string().contains(layer);
        let same = |before: &Value| kind_of(before) == "cut_out" && same_cut(doc, ops, before, op);
        if !ops[at..k].iter().any(|op| touched(op) || same(op)) {
            next.push(k);
        }
    }
    next
}

/// Whether two cut-outs may cut the same figure out of the same file (a file not known here may be
/// any).
fn same_cut(doc: &Document, ops: &[Value], a: &Value, b: &Value) -> bool {
    let file = |cut: &Value| -> Option<String> {
        let id = cut["layerId"].as_str()?;
        let added = |op: &&Value| kind_of(op) == "add_layer" && op["layer"]["id"] == id;
        match ops.iter().find(added) {
            Some(op) => op["layer"]["src"].as_str().map(String::from),
            None => (doc.scenes.iter().flat_map(|s| &s.layers))
                .find(|l| l.id == id)
                .map(|l| l.src.clone()),
        }
    };
    let same_file = match (file(a), file(b)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    same_file && (["output", "points", "exclude", "time"].iter()).all(|k| a[*k] == b[*k])
}

/// The next made sounds that are all there is to them: code and a length, nothing recorded or
/// watched.
fn next_sounds(ops: &[Value], at: usize) -> Vec<usize> {
    let alone = |op: &Value| {
        kind_of(op) == "make_sound"
            && op["code"].is_string()
            && ["inputs", "watch", "data"].iter().all(|k| op[k].is_null())
    };
    (ops.iter().enumerate().skip(at + 1))
        .filter(|(_, op)| alone(op))
        .map(|(k, _)| k)
        .take(NEXT_SOUNDS)
        .collect()
}

/// The document with the layers these ops add.
fn with_layers(doc: &Document, ops: &[Value]) -> Document {
    let mut doc = doc.clone();
    for op in ops.iter().filter(|op| kind_of(op) == "add_layer") {
        let one = std::slice::from_ref(op);
        if let Ok(applied) = apply_operations(&doc, one, &OperationContext::default()) {
            doc = applied.document;
        }
    }
    doc
}

/// Waits until nothing else works on `key`, then holds it until the guard is dropped.
pub(crate) async fn alone(key: &str) -> OwnedMutexGuard<()> {
    static HELD: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(Default::default);
    let lock = {
        let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
        // Only the keys in use are remembered.
        held.retain(|_, lock| Arc::strong_count(lock) > 1);
        held.entry(key.to_string()).or_default().clone()
    };
    lock.lock_owned().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_ops_that_wait_for_nothing_start_ahead() {
        let doc = kino_schema::create_document();
        let cut = |layer: &str| json!({ "type": "cut_out", "layerId": layer });
        let add =
            |id: &str, src: &str| json!({ "type": "add_layer", "layer": { "id": id, "src": src } });
        let ops = [
            add("one", "1.mp4"),
            cut("one"),
            add("two", "2.mp4"),
            add("three", "3.mp4"),
            json!({ "type": "update_layer", "layerId": "three", "properties": { "mediaTrim": 1 } }),
            cut("three"),
            cut("two"),
            json!({ "type": "update_scene", "sceneId": "s", "duration": 3 }),
            cut("four"),
        ];
        assert_eq!(next_cuts(&doc, &ops, 1), [6]);
        // The same clip again waits for the one before, unless it picks another figure.
        let mut picked = cut("three");
        picked["points"] = json!([[30, 40]]);
        let clips = ["one", "two", "three"].map(|id| add(id, "1.mp4"));
        let ops = [&clips[..], &[cut("one"), cut("two"), picked]].concat();
        assert_eq!(next_cuts(&doc, &ops, 3), [5]);
        let sound = |more: Value| {
            let mut op = json!({ "type": "make_sound", "code": "function sample(t) {}" });
            op.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            op
        };
        let ops = [
            sound(json!({})),
            sound(json!({ "watch": true })),
            sound(json!({ "dur": 1 })),
            json!({ "type": "make_sound", "params": { "deep": 2 } }),
            sound(json!({ "dur": 2 })),
        ];
        assert_eq!(next_sounds(&ops, 0), [2, 4]);
    }

    #[tokio::test]
    async fn work_on_one_key_waits_for_the_one_before() {
        let first = alone("one").await;
        assert!(futures_now(alone("two")).await);
        assert!(!futures_now(alone("one")).await);
        drop(first);
        assert!(futures_now(alone("one")).await);
    }

    async fn futures_now<T>(work: impl Future<Output = T>) -> bool {
        tokio::time::timeout(std::time::Duration::from_millis(20), work)
            .await
            .is_ok()
    }
}
