//! Shared move types, context, seed handling, and `kino_ops` conversion helpers.
//! Ported from `engine/blocks/move.js` and `engine/blocks/moves/kit.js`.

use std::collections::BTreeMap;

use kino_schema::{Cue, Rhythm, SceneMove};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::BlocksError;
use crate::formats::{RectBox, safe_area, slot_box};
use crate::looks::{
    ResolvedStyle, TimingContext, hash_seed, layers_to_add_ops, round_n, style_for,
};

/// Metadata for one registered move in the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveInfo {
    pub name: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    pub tags: &'static [&'static str],
    pub default_length: &'static str,
}

/// Execution context for `run_move`.
#[derive(Debug, Clone)]
pub struct MoveContext {
    pub scene_id: String,
    pub width: f64,
    pub height: f64,
    pub fps: f64,
    pub scene_duration: f64,
    pub start: f64,
    pub duration: Option<f64>,
    pub slot: Option<String>,
    pub seed: u32,
    pub move_id: Option<String>,
    pub style: ResolvedStyle,
    pub rhythm: Option<Rhythm>,
    pub cues: Vec<Cue>,
}

impl MoveContext {
    pub fn default_for(
        scene_id: &str,
        width: f64,
        height: f64,
        look: Option<&str>,
        seed: u32,
    ) -> Result<Self, BlocksError> {
        let style = style_for(look, None, width, height, seed)?;
        Ok(Self {
            scene_id: scene_id.to_string(),
            width,
            height,
            fps: 30.0,
            scene_duration: 6.0,
            start: 0.0,
            duration: None,
            slot: None,
            seed,
            move_id: None,
            style,
            rhythm: None,
            cues: Vec::new(),
        })
    }

    pub fn timing_context(&self) -> TimingContext {
        TimingContext {
            scene_duration: self.scene_duration,
            rhythm: self.rhythm.clone(),
            cues: self.cues.clone(),
            last_end: self.start,
        }
    }

    pub fn target_box(&self, fallback_slot: &str) -> RectBox {
        let slot = self.slot.as_deref().unwrap_or(fallback_slot);
        slot_box(self.width, self.height, slot, self.style.spacing.gap)
            .unwrap_or_else(|_| safe_area(self.width, self.height))
    }
}

/// Result produced by `run_move`: generated layers, emitted `kino_ops`, cues, and re-runnable `SceneMove` record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveResult {
    pub id: String,
    pub name: String,
    pub resolved_from: String,
    pub seed: u32,
    pub start: f64,
    pub end: f64,
    pub duration: f64,
    pub tags: Vec<String>,
    pub layers: Vec<Value>,
    pub operations: Vec<Value>,
    pub cues: Vec<Cue>,
    pub record: SceneMove,
}

/// Resolve deterministic move seed from explicit params, context seed, and move name.
pub fn resolve_seed(name: &str, params: &BTreeMap<String, Value>, ctx_seed: u32) -> u32 {
    if let Some(s) = params.get("seed").and_then(Value::as_u64) {
        return s as u32;
    }
    hash_seed(name, ctx_seed)
}

/// Stamp `layer.move` ownership metadata on every layer built by a move so `remove_move` and re-runs work cleanly.
pub fn stamp_move_layers(layers: &mut [Value], move_id: &str, move_name: &str, _tags: &[&str]) {
    for (i, layer) in layers.iter_mut().enumerate() {
        if let Some(obj) = layer.as_object_mut() {
            obj.insert(
                "move".into(),
                json!({
                    "name": move_name,
                    "instance": move_id,
                    "part": format!("part-{i}")
                }),
            );
        }
    }
}

/// Build the re-runnable `SceneMove` record for `scene.moves`.
#[allow(clippy::too_many_arguments)]
pub fn build_scene_move_record(
    id: &str,
    name: &str,
    params: &BTreeMap<String, Value>,
    seed: u32,
    start: f64,
    end: f64,
    tags: &[&str],
    cues: &[Cue],
) -> SceneMove {
    let mut settings = params.clone();
    settings.insert("seed".to_string(), json!(seed));
    SceneMove {
        id: id.to_string(),
        name: name.to_string(),
        settings,
        tags: Some(tags.iter().map(|t| (*t).to_string()).collect()),
        start: Some(round_n(start, 3)),
        end: Some(round_n(end, 3)),
        cues: if cues.is_empty() {
            None
        } else {
            Some(cues.iter().map(|c| c.name.clone()).collect())
        },
        restore: None,
        trigger: None,
        extra: BTreeMap::new(),
    }
}

/// Build standard `kino_ops` operation list from layers, optional extra ops, and scene duration extension if needed.
#[allow(clippy::too_many_arguments)]
pub fn finalize_move(
    info: &MoveInfo,
    resolved_from: &str,
    params: &BTreeMap<String, Value>,
    ctx: &MoveContext,
    seed: u32,
    start: f64,
    duration: f64,
    mut layers: Vec<Value>,
    extra_ops: Vec<Value>,
    cues: Vec<Cue>,
) -> MoveResult {
    let id = ctx
        .move_id
        .clone()
        .unwrap_or_else(|| format!("mv-{}-{seed:08x}", info.name));
    let end = round_n(start + duration.max(0.1), 3);
    stamp_move_layers(&mut layers, &id, info.name, info.tags);

    let mut operations = Vec::new();
    if end > ctx.scene_duration {
        operations.push(json!({
            "type": "update_scene",
            "sceneId": ctx.scene_id,
            "properties": {
                "duration": round_n(end, 3)
            }
        }));
    }
    operations.extend(layers_to_add_ops(&ctx.scene_id, &layers));
    operations.extend(extra_ops);
    if !cues.is_empty() {
        operations.push(json!({
            "type": "set_cues",
            "cues": cues
        }));
    }

    let record =
        build_scene_move_record(&id, info.name, params, seed, start, end, info.tags, &cues);

    MoveResult {
        id,
        name: info.name.to_string(),
        resolved_from: resolved_from.to_string(),
        seed,
        start: round_n(start, 3),
        end,
        duration: round_n(duration.max(0.1), 3),
        tags: info.tags.iter().map(|t| (*t).to_string()).collect(),
        layers,
        operations,
        cues,
        record,
    }
}
