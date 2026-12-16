//! Bridge from high-level agent editing ops (`move`, `recipe`, `transition`, `apply_look`,
//! `compose`, `compose_footage`, `deal_deck`, `place`, procedural draw ops) to `kino_blocks`
//! and canonical `kino_ops` JSON operations.

use std::collections::BTreeMap;

use kino_blocks::{
    ALL_MOVE_NAMES, ALL_RECIPE_NAMES, CompositionInput, DealOptions, DoodleOptions, DrawPoint,
    FootagePlanInput, HatchOptions, LOOK_NAMES, MoveContext, PenOptions, PenSample, RecipeContext,
    SplatterOptions, TRANSITION_NAMES, apply_transition, backdrop_layers, compose, compose_footage,
    deal_deck, deck_line, doodle_path, hatch_path, pen_path, place_move_ops, project_seed,
    remove_move_ops, resolve_move_name, run_move, run_recipe, safe_area, slot_box, splatter_path,
    style_for,
};
use kino_schema::{Document, Scene};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::refs::closest;

/// All high-level block operation types handled by [`expand_block_op`].
pub const BLOCK_OP_TYPES: &[&str] = &[
    "move",
    "place_move",
    "remove_move",
    "recipe",
    "transition",
    "apply_look",
    "compose",
    "compose_footage",
    "deal_deck",
    "place",
    "doodle",
    "splatter",
    "hatch",
    "pen",
];

/// Return true if `op_type` is a high-level block operation expanded by `blocks_bridge`.
pub fn is_block_op(op_type: &str) -> bool {
    BLOCK_OP_TYPES.contains(&op_type)
}

/// Output produced by expanding one high-level block op into canonical `kino_ops` operations.
#[derive(Debug, Clone)]
pub struct BlockExpansion {
    pub operations: Vec<Value>,
    pub notes: Vec<String>,
    pub metadata: Option<Value>,
}

fn scene_or_first<'a>(doc: &'a Document, scene_id: &str) -> Option<&'a Scene> {
    doc.scenes
        .iter()
        .find(|s| s.id == scene_id)
        .or_else(|| doc.scenes.first())
}

fn params_from_op(op: &Map<String, Value>, skip: &[&str]) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    if let Some(nested) = op.get("params").and_then(Value::as_object) {
        for (k, v) in nested {
            out.insert(k.clone(), v.clone());
        }
    }
    if let Some(nested) = op.get("settings").and_then(Value::as_object) {
        for (k, v) in nested {
            out.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in op {
        if skip.contains(&k.as_str()) {
            continue;
        }
        out.entry(k.clone()).or_insert_with(|| v.clone());
    }
    out
}

fn resolve_seed(doc: &Document, op: &Map<String, Value>, fallback: u32) -> u32 {
    if let Some(s) = op.get("seed").and_then(Value::as_u64) {
        return s as u32;
    }
    if fallback != 0 {
        return fallback;
    }
    project_seed(&doc.id)
}

/// Expand one high-level block operation into canonical `kino_ops` JSON operations.
pub fn expand_block_op(
    doc: &Document,
    scene_id: &str,
    op: &Value,
    seed_hint: u32,
) -> Result<BlockExpansion, String> {
    let obj = op
        .as_object()
        .ok_or_else(|| "Block operation must be a JSON object.".to_string())?;
    let op_type = obj
        .get("type")
        .or_else(|| obj.get("op"))
        .and_then(Value::as_str)
        .ok_or_else(|| "Block operation is missing \"type\".".to_string())?;

    let target_scene_id = obj
        .get("sceneId")
        .or_else(|| obj.get("scene"))
        .and_then(Value::as_str)
        .unwrap_or(scene_id);
    let scene = scene_or_first(doc, target_scene_id)
        .ok_or_else(|| format!("Scene \"{target_scene_id}\" not found."))?;
    let seed = resolve_seed(doc, obj, seed_hint);

    match op_type {
        "move" | "place_move" => expand_move(doc, scene, obj, seed, op_type == "place_move"),
        "remove_move" => expand_remove_move(scene, obj),
        "recipe" => expand_recipe(scene, obj, seed),
        "transition" => expand_transition(scene, obj, seed),
        "apply_look" => expand_apply_look(scene, obj, seed),
        "compose" => expand_compose(scene, obj, seed),
        "compose_footage" => expand_compose_footage(scene, obj),
        "deal_deck" => expand_deal_deck(doc, obj, seed),
        "place" => expand_place(scene, obj),
        "doodle" => expand_doodle(scene, obj, seed),
        "splatter" => expand_splatter(scene, obj, seed),
        "hatch" => expand_hatch(scene, obj, seed),
        "pen" => expand_pen(scene, obj),
        other => Err(format!("Unsupported block operation \"{other}\".")),
    }
}

fn expand_move(
    doc: &Document,
    scene: &Scene,
    obj: &Map<String, Value>,
    seed: u32,
    replace_existing: bool,
) -> Result<BlockExpansion, String> {
    let name = obj
        .get("name")
        .or_else(|| obj.get("move"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "move requires \"name\" (for example: {\"op\":\"move\",\"name\":\"headline-write\",\"text\":\"Hello\"}).".to_string()
        })?;

    if resolve_move_name(name).is_none() {
        let choices: Vec<String> = ALL_MOVE_NAMES.iter().map(|s| (*s).to_string()).collect();
        let near = closest(name, &choices, 3);
        let hint = if near.is_empty() {
            String::new()
        } else {
            format!(" Did you mean {}?", near.join(", "))
        };
        return Err(format!("Unknown move \"{name}\".{hint}"));
    }

    let look = obj.get("look").and_then(Value::as_str);
    let mut ctx = MoveContext::default_for(&scene.id, scene.width, scene.height, look, seed)
        .map_err(|e| e.to_string())?;
    ctx.scene_duration = scene.duration;
    ctx.fps = doc.fps.map(|f| f.as_f64()).unwrap_or(30.0);
    ctx.start = obj
        .get("start")
        .or_else(|| obj.get("at"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    ctx.duration = obj.get("duration").and_then(Value::as_f64);
    ctx.slot = obj.get("slot").and_then(Value::as_str).map(String::from);
    ctx.move_id = obj
        .get("id")
        .or_else(|| obj.get("moveId"))
        .and_then(Value::as_str)
        .map(String::from);
    ctx.rhythm = doc.rhythm.clone();
    ctx.cues = doc.cues.clone().unwrap_or_default();

    let params = params_from_op(
        obj,
        &[
            "type", "op", "sceneId", "scene", "name", "move", "look", "start", "at", "duration",
            "slot", "seed", "id", "moveId", "params", "settings",
        ],
    );

    if replace_existing || ctx.move_id.is_some() {
        let (result, ops) =
            place_move_ops(scene, name, &params, &ctx).map_err(|e| e.to_string())?;
        Ok(BlockExpansion {
            operations: ops,
            notes: vec![format!(
                "move {} ({}) placed {} layers",
                result.name,
                result.id,
                result.layers.len()
            )],
            metadata: Some(json!({
                "moveId": result.id,
                "move": result.name,
                "start": result.start,
                "end": result.end,
            })),
        })
    } else {
        let result = run_move(name, &params, &ctx).map_err(|e| e.to_string())?;
        let mut ops = result.operations.clone();
        let mut next_moves = scene.moves.clone().unwrap_or_default();
        next_moves.push(result.record.clone());
        ops.push(json!({
            "type": "update_scene",
            "sceneId": scene.id,
            "properties": { "moves": next_moves }
        }));
        Ok(BlockExpansion {
            operations: ops,
            notes: vec![format!(
                "move {} ({}) added {} layers",
                result.name,
                result.id,
                result.layers.len()
            )],
            metadata: Some(json!({
                "moveId": result.id,
                "move": result.name,
                "start": result.start,
                "end": result.end,
            })),
        })
    }
}

fn expand_remove_move(scene: &Scene, obj: &Map<String, Value>) -> Result<BlockExpansion, String> {
    let move_id = obj
        .get("id")
        .or_else(|| obj.get("moveId"))
        .and_then(Value::as_str)
        .ok_or_else(|| "remove_move requires \"id\" or \"moveId\".".to_string())?;
    let ops = remove_move_ops(scene, move_id);
    if ops.is_empty() {
        return Err(format!(
            "No layers or move record found for move \"{move_id}\" in scene \"{}\".",
            scene.id
        ));
    }
    Ok(BlockExpansion {
        operations: ops,
        notes: vec![format!("removed move {move_id}")],
        metadata: Some(json!({ "removedMoveId": move_id })),
    })
}

fn expand_recipe(
    scene: &Scene,
    obj: &Map<String, Value>,
    seed: u32,
) -> Result<BlockExpansion, String> {
    let name = obj
        .get("name")
        .or_else(|| obj.get("recipe"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "recipe requires \"name\" (for example: {\"op\":\"recipe\",\"name\":\"headline-reveal\",\"title\":\"Hello\"}).".to_string()
        })?;
    let look = obj.get("look").and_then(Value::as_str);
    let mut ctx = RecipeContext::default_for(&scene.id, scene.width, scene.height, look, seed)
        .map_err(|e| e.to_string())?;
    ctx.start = obj
        .get("start")
        .or_else(|| obj.get("at"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    ctx.duration = obj.get("duration").and_then(Value::as_f64);
    ctx.slot = obj.get("slot").and_then(Value::as_str).map(String::from);
    if let Some(prefix) = obj.get("prefix").and_then(Value::as_str) {
        ctx.prefix = prefix.to_string();
    }

    let params = params_from_op(
        obj,
        &[
            "type", "op", "sceneId", "scene", "name", "recipe", "look", "start", "at", "duration",
            "slot", "seed", "prefix", "params", "settings",
        ],
    );

    let res = run_recipe(name, &params, &ctx).map_err(|e| {
        let choices: Vec<String> = ALL_RECIPE_NAMES.iter().map(|s| (*s).to_string()).collect();
        let near = closest(name, &choices, 3);
        let hint = if near.is_empty() {
            String::new()
        } else {
            format!(" Did you mean {}?", near.join(", "))
        };
        format!("{e}{hint}")
    })?;

    Ok(BlockExpansion {
        operations: res.operations,
        notes: vec![format!(
            "recipe {} added {} layers ({:.2}s to {:.2}s)",
            res.name,
            res.layers.len(),
            res.start,
            res.end
        )],
        metadata: Some(json!({
            "recipe": res.name,
            "start": res.start,
            "end": res.end,
        })),
    })
}

fn expand_transition(
    scene: &Scene,
    obj: &Map<String, Value>,
    seed: u32,
) -> Result<BlockExpansion, String> {
    let name = obj
        .get("name")
        .or_else(|| obj.get("transition"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            format!(
                "transition requires \"name\" (one of {}).",
                TRANSITION_NAMES.join(", ")
            )
        })?;
    let look = obj.get("look").and_then(Value::as_str);
    let mut ctx = RecipeContext::default_for(&scene.id, scene.width, scene.height, look, seed)
        .map_err(|e| e.to_string())?;
    ctx.start = obj
        .get("at")
        .or_else(|| obj.get("start"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    ctx.duration = obj.get("duration").and_then(Value::as_f64);
    let params = params_from_op(
        obj,
        &[
            "type",
            "op",
            "sceneId",
            "scene",
            "name",
            "transition",
            "look",
            "start",
            "at",
            "duration",
            "seed",
            "params",
            "settings",
        ],
    );
    let res = apply_transition(name, &params, &ctx).map_err(|e| e.to_string())?;
    Ok(BlockExpansion {
        operations: res.operations,
        notes: vec![format!("transition {} at {:.2}s", res.name, res.start)],
        metadata: Some(json!({ "transition": res.name, "at": res.start })),
    })
}

fn expand_apply_look(
    scene: &Scene,
    obj: &Map<String, Value>,
    seed: u32,
) -> Result<BlockExpansion, String> {
    let name = obj
        .get("look")
        .or_else(|| obj.get("name"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            format!(
                "apply_look requires \"look\" (one of {}).",
                LOOK_NAMES.join(", ")
            )
        })?;
    let style = style_for(Some(name), None, scene.width, scene.height, seed).map_err(|e| {
        let choices: Vec<String> = LOOK_NAMES.iter().map(|s| (*s).to_string()).collect();
        let near = closest(name, &choices, 3);
        let hint = if near.is_empty() {
            String::new()
        } else {
            format!(" Did you mean {}?", near.join(", "))
        };
        format!("{e}{hint}")
    })?;

    let mut ops = vec![json!({
        "type": "update_scene",
        "sceneId": scene.id,
        "properties": {
            "background": style.palette.bg,
            "backgroundEnabled": true,
        }
    })];

    let include_backdrop = obj
        .get("backdrop")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if include_backdrop {
        let prefix = format!("look-{}-{seed}", style.look);
        for layer in backdrop_layers(&style, scene.width, scene.height, &prefix) {
            let layer_type = layer
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("rectangle")
                .to_string();
            ops.push(json!({
                "type": "add_layer",
                "sceneId": scene.id,
                "layerType": layer_type,
                "properties": layer,
            }));
        }
    }

    Ok(BlockExpansion {
        operations: ops,
        notes: vec![format!("applied look \"{}\"", style.look)],
        metadata: Some(json!({
            "look": style.look,
            "bg": style.palette.bg,
            "accent": style.palette.accent,
        })),
    })
}

/// Compose, and save the input in the scene's `composition.input`, so `variants` can compose the
/// same scene again with another seed, look or format.
pub fn compose_keeping_input(
    input: &CompositionInput,
) -> Result<kino_blocks::CompositionResult, String> {
    let mut res = compose(input).map_err(|e| e.to_string())?;
    let saved = serde_json::to_value(input).map_err(|e| e.to_string())?;
    if let Some(meta) = res.composition.as_object_mut() {
        meta.insert("input".to_string(), saved);
    }
    if let Some(slot) = res
        .operations
        .first_mut()
        .and_then(|op| op.pointer_mut("/properties/composition"))
    {
        *slot = res.composition.clone();
    }
    Ok(res)
}

fn expand_compose(
    scene: &Scene,
    obj: &Map<String, Value>,
    seed: u32,
) -> Result<BlockExpansion, String> {
    let mut input: CompositionInput =
        serde_json::from_value(Value::Object(obj.clone())).map_err(|e| {
            format!("compose input is invalid: {e}. Pass videoFormat or beats: [{{recipe, ...}}].")
        })?;
    if input.scene_id.is_none() {
        input.scene_id = Some(scene.id.clone());
    }
    if input.seed.is_none() {
        input.seed = Some(seed);
    }
    let res = compose_keeping_input(&input)?;
    Ok(BlockExpansion {
        operations: res.operations,
        notes: vec![format!(
            "composed {} beats ({:.2}s, {} layers)",
            res.beats.len(),
            res.duration,
            res.layers.len()
        )],
        metadata: Some(json!({
            "sceneId": res.scene_id,
            "duration": res.duration,
            "beats": res.beats.len(),
        })),
    })
}

fn expand_compose_footage(
    scene: &Scene,
    obj: &Map<String, Value>,
) -> Result<BlockExpansion, String> {
    let mut input: FootagePlanInput =
        serde_json::from_value(Value::Object(obj.clone())).map_err(|e| {
            format!("compose_footage input is invalid: {e}. Pass clips: [{{id, src, width, height, duration}}].")
        })?;
    if input.scene_id.is_none() {
        input.scene_id = Some(scene.id.clone());
    }
    let res = compose_footage(&input).map_err(|e| e.to_string())?;
    Ok(BlockExpansion {
        operations: res.operations,
        notes: vec![format!(
            "composed footage edit: {} shots ({:.2}s)",
            res.shots.len(),
            res.duration
        )],
        metadata: Some(json!({
            "sceneId": res.scene_id,
            "shots": res.shots.len(),
            "duration": res.duration,
        })),
    })
}

fn expand_deal_deck(
    doc: &Document,
    obj: &Map<String, Value>,
    seed: u32,
) -> Result<BlockExpansion, String> {
    let count = obj.get("count").and_then(Value::as_u64).unwrap_or(3) as usize;
    let prefer_tags: Vec<String> = obj
        .get("preferTags")
        .or_else(|| obj.get("tags"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let exclude_ids: Vec<String> = obj
        .get("exclude")
        .or_else(|| obj.get("excludeIds"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let max_loud = obj
        .get("maxLoud")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .or(Some(1));

    let dealt = deal_deck(&DealOptions {
        seed: if seed == 0 {
            project_seed(&doc.id)
        } else {
            seed
        },
        count,
        prefer_tags,
        exclude_ids,
        max_loud,
    });
    let line = deck_line(&dealt);
    Ok(BlockExpansion {
        operations: Vec::new(),
        notes: vec![line],
        metadata: Some(serde_json::to_value(&dealt).unwrap_or(Value::Null)),
    })
}

fn expand_place(scene: &Scene, obj: &Map<String, Value>) -> Result<BlockExpansion, String> {
    let slot = obj
        .get("slot")
        .or_else(|| obj.get("in"))
        .and_then(Value::as_str)
        .unwrap_or("center");
    let gap = obj.get("gap").and_then(Value::as_f64).unwrap_or(24.0);
    let rect = slot_box(scene.width, scene.height, slot, gap)
        .unwrap_or_else(|_| safe_area(scene.width, scene.height));

    let layer_ids: Vec<String> = if let Some(arr) = obj
        .get("layerIds")
        .or_else(|| obj.get("layers"))
        .and_then(Value::as_array)
    {
        arr.iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect()
    } else if let Some(single) = obj
        .get("layerId")
        .or_else(|| obj.get("layer"))
        .and_then(Value::as_str)
    {
        vec![single.to_string()]
    } else {
        return Err("place requires \"layer\" or \"layers\".".to_string());
    };

    let mut ops = Vec::new();
    let fit_size = obj.get("fit").and_then(Value::as_bool).unwrap_or(false);
    for id in &layer_ids {
        let mut props = Map::new();
        props.insert("x".to_string(), json!(rect.x.round()));
        props.insert("y".to_string(), json!(rect.y.round()));
        if fit_size {
            props.insert("width".to_string(), json!(rect.width.round()));
            props.insert("height".to_string(), json!(rect.height.round()));
        }
        ops.push(json!({
            "type": "update_layer",
            "sceneId": scene.id,
            "layerId": id,
            "properties": Value::Object(props),
        }));
    }

    Ok(BlockExpansion {
        operations: ops,
        notes: vec![format!(
            "placed {} layer(s) into slot \"{slot}\"",
            layer_ids.len()
        )],
        metadata: Some(json!({
            "slot": slot,
            "box": [rect.x, rect.y, rect.width, rect.height],
        })),
    })
}

fn expand_doodle(
    scene: &Scene,
    obj: &Map<String, Value>,
    seed: u32,
) -> Result<BlockExpansion, String> {
    let mut opts = DoodleOptions {
        seed,
        ..DoodleOptions::default()
    };
    if let Some(k) = obj.get("kind").and_then(Value::as_str) {
        opts.kind = k.to_string();
    }
    if let Some(w) = obj.get("width").and_then(Value::as_f64) {
        opts.width = w;
    }
    if let Some(h) = obj.get("height").and_then(Value::as_f64) {
        opts.height = h;
    }
    if let Some(r) = obj.get("roughness").and_then(Value::as_f64) {
        opts.roughness = r;
    }
    if let Some(p) = obj.get("passes").and_then(Value::as_u64) {
        opts.passes = p as u32;
    }
    let path = doodle_path(&opts);
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| format!("doodle-{}", &Uuid::new_v4().to_string()[..8]));
    let stroke = obj
        .get("stroke")
        .or_else(|| obj.get("color"))
        .and_then(Value::as_str)
        .unwrap_or("#f7d417");
    let stroke_width = obj
        .get("strokeWidth")
        .and_then(Value::as_f64)
        .unwrap_or(4.0);
    let x = obj
        .get("x")
        .and_then(Value::as_f64)
        .unwrap_or((scene.width - opts.width) * 0.5);
    let y = obj
        .get("y")
        .and_then(Value::as_f64)
        .unwrap_or((scene.height - opts.height) * 0.5);

    Ok(BlockExpansion {
        operations: vec![json!({
            "type": "add_layer",
            "sceneId": scene.id,
            "layerType": "path",
            "properties": {
                "id": id,
                "name": obj.get("name").and_then(Value::as_str).unwrap_or("Doodle"),
                "x": x,
                "y": y,
                "width": opts.width,
                "height": opts.height,
                "path": path,
                "fillEnabled": false,
                "stroke": stroke,
                "strokeWidth": stroke_width,
            }
        })],
        notes: vec![format!("added {} doodle path", opts.kind)],
        metadata: Some(json!({ "kind": opts.kind })),
    })
}

fn expand_splatter(
    scene: &Scene,
    obj: &Map<String, Value>,
    seed: u32,
) -> Result<BlockExpansion, String> {
    let mut opts = SplatterOptions {
        seed,
        ..SplatterOptions::default()
    };
    if let Some(w) = obj.get("width").and_then(Value::as_f64) {
        opts.width = w;
    }
    if let Some(h) = obj.get("height").and_then(Value::as_f64) {
        opts.height = h;
    }
    if let Some(drops) = obj.get("drops").and_then(Value::as_u64) {
        opts.drops = drops as usize;
    }
    if let Some(spread) = obj.get("spread").and_then(Value::as_f64) {
        opts.spread = spread;
    }
    let path = splatter_path(&opts);
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| format!("splatter-{}", &Uuid::new_v4().to_string()[..8]));
    let fill = obj
        .get("fill")
        .or_else(|| obj.get("color"))
        .and_then(Value::as_str)
        .unwrap_or("#f7d417");
    let x = obj
        .get("x")
        .and_then(Value::as_f64)
        .unwrap_or((scene.width - opts.width) * 0.5);
    let y = obj
        .get("y")
        .and_then(Value::as_f64)
        .unwrap_or((scene.height - opts.height) * 0.5);

    Ok(BlockExpansion {
        operations: vec![json!({
            "type": "add_layer",
            "sceneId": scene.id,
            "layerType": "path",
            "properties": {
                "id": id,
                "name": obj.get("name").and_then(Value::as_str).unwrap_or("Splatter"),
                "x": x,
                "y": y,
                "width": opts.width,
                "height": opts.height,
                "path": path,
                "fill": fill,
                "fillEnabled": true,
            }
        })],
        notes: vec![format!("added splatter path ({} drops)", opts.drops)],
        metadata: None,
    })
}

fn expand_hatch(
    scene: &Scene,
    obj: &Map<String, Value>,
    seed: u32,
) -> Result<BlockExpansion, String> {
    let w = obj.get("width").and_then(Value::as_f64).unwrap_or(320.0);
    let h = obj.get("height").and_then(Value::as_f64).unwrap_or(180.0);
    let mut opts = HatchOptions {
        seed,
        ..HatchOptions::default()
    };
    if let Some(a) = obj.get("angle").and_then(Value::as_f64) {
        opts.angle_deg = a;
    }
    if let Some(sp) = obj.get("spacing").and_then(Value::as_f64) {
        opts.spacing = sp;
    }
    if let Some(c) = obj.get("cross").and_then(Value::as_bool) {
        opts.cross = c;
    }
    let polygon = [
        DrawPoint { x: 0.0, y: 0.0 },
        DrawPoint { x: w, y: 0.0 },
        DrawPoint { x: w, y: h },
        DrawPoint { x: 0.0, y: h },
    ];
    let path = hatch_path(&polygon, &opts);
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| format!("hatch-{}", &Uuid::new_v4().to_string()[..8]));
    let stroke = obj
        .get("stroke")
        .or_else(|| obj.get("color"))
        .and_then(Value::as_str)
        .unwrap_or("#111111");
    let x = obj
        .get("x")
        .and_then(Value::as_f64)
        .unwrap_or((scene.width - w) * 0.5);
    let y = obj
        .get("y")
        .and_then(Value::as_f64)
        .unwrap_or((scene.height - h) * 0.5);

    Ok(BlockExpansion {
        operations: vec![json!({
            "type": "add_layer",
            "sceneId": scene.id,
            "layerType": "path",
            "properties": {
                "id": id,
                "name": obj.get("name").and_then(Value::as_str).unwrap_or("Hatch"),
                "x": x,
                "y": y,
                "width": w,
                "height": h,
                "path": path,
                "fillEnabled": false,
                "stroke": stroke,
                "strokeWidth": obj.get("strokeWidth").and_then(Value::as_f64).unwrap_or(2.0),
            }
        })],
        notes: vec!["added procedural hatch path".to_string()],
        metadata: None,
    })
}

fn expand_pen(scene: &Scene, obj: &Map<String, Value>) -> Result<BlockExpansion, String> {
    let raw_points = obj
        .get("points")
        .and_then(Value::as_array)
        .ok_or_else(|| "pen requires \"points\": [[x, y], ...].".to_string())?;
    let mut samples = Vec::with_capacity(raw_points.len());
    for pt in raw_points {
        if let Some(arr) = pt.as_array()
            && arr.len() >= 2
            && let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64())
        {
            let pressure = arr.get(2).and_then(Value::as_f64).unwrap_or(0.5);
            samples.push(PenSample { x, y, pressure });
        }
    }
    if samples.len() < 2 {
        return Err("pen requires at least 2 [x, y] points.".to_string());
    }
    let mut opts = PenOptions::default();
    if let Some(sz) = obj.get("size").and_then(Value::as_f64) {
        opts.size = sz;
    }
    let path = pen_path(&samples, &opts);
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| format!("pen-{}", &Uuid::new_v4().to_string()[..8]));
    let fill = obj
        .get("fill")
        .or_else(|| obj.get("color"))
        .and_then(Value::as_str)
        .unwrap_or("#111111");

    Ok(BlockExpansion {
        operations: vec![json!({
            "type": "add_layer",
            "sceneId": scene.id,
            "layerType": "path",
            "properties": {
                "id": id,
                "name": obj.get("name").and_then(Value::as_str).unwrap_or("Pen stroke"),
                "x": obj.get("x").and_then(Value::as_f64).unwrap_or(0.0),
                "y": obj.get("y").and_then(Value::as_f64).unwrap_or(0.0),
                "width": scene.width,
                "height": scene.height,
                "path": path,
                "fill": fill,
                "fillEnabled": true,
            }
        })],
        notes: vec![format!("added pen stroke ({} points)", samples.len())],
        metadata: None,
    })
}
