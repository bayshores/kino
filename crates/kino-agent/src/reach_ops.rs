//! Edit ops that reach outside the open document: another project, a saved easing or text effect,
//! or a piece saved in the workspace (`backend/agent/reach-operations.mjs`). Each builds the next
//! document through the clipboard's own copy and paste, so ids are fresh and components, media and
//! fonts come along. `edit` saves the result like any other op.

use std::collections::HashSet;

use kino_ops::{
    CLIPBOARD_FORMAT, CLIPBOARD_VERSION, ClipboardEnvelope, OperationContext, apply_operations,
    carry_animations, copy_animations, copy_layers, copy_scene, delay_layers, nudge_selection,
    paste_animations, paste_layers, paste_replace_layers, paste_scene, selection_start,
};
use kino_schema::{Document, Layer, LayerType};
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::refs::{RefKind, RefResolver, assign_codes};

pub const REACH_OP_TYPES: &[&str] = &[
    "copy_layers",
    "copy_scene",
    "copy_animations",
    "apply_easing",
    "apply_text_effect",
    "use_piece",
];

pub fn is_reach_op(op_type: &str) -> bool {
    REACH_OP_TYPES.contains(&op_type)
}

/// `library {topic:"op", name}` for these ops (`reach-operations.mjs REACH_HELP`).
pub fn help(op_type: &str) -> Option<&'static str> {
    Some(match op_type {
        "copy_layers" => {
            "copy_layers {fromProject?, fromScene?, layers, scene?, replaceLayers?}: copy source names/codes across projects with component dependencies, media and fresh IDs. replaceLayers names destination layers for Paste and Replace."
        }
        "copy_scene" => {
            "copy_scene {fromProject?, fromScene, scene?, replace?:false}: copy an artboard across projects; replace keeps the destination scene's identity."
        }
        "copy_animations" => {
            "copy_animations {fromProject?, fromScene?, sourceAnimations, layers, time?:0}: paste source animation names/codes onto destination layers, rebasing rest values."
        }
        "apply_easing" => {
            "apply_easing {name, animations}: apply a workspace saved easing by exact name or ID; ambiguous names are refused."
        }
        "apply_text_effect" => {
            "apply_text_effect {name, layers, time?:0}: apply a saved text effect by exact name or ID to unlocked text layers."
        }
        "use_piece" => {
            "use_piece {piece, scene?, at?:s, x?, y?, name?}: put a piece saved in the workspace (project manage pieces) into this project, through the same copy as copy_layers and copy_scene: fresh IDs, components, media, fonts. A layers piece goes into scene, its first Show at at seconds (as saved if omitted) and its top left at x,y; name renames a single top layer. A scene piece becomes a new scene (name names it)."
        }
        _ => return None,
    })
}

/// The finished document and the words for the receipt.
pub struct Reached {
    pub document: Document,
    pub notes: Vec<String>,
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// Resolves the op's refs into the open document (`layers` that name the source project's layers
/// in copy_layers stay as written). Runs in translate, so later ops of the same edit can name
/// what an earlier op made.
pub fn prepare(
    obj: &mut Map<String, Value>,
    resolver: &RefResolver,
    default_scene: &str,
) -> Result<(), String> {
    let op_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let resolve_all = |values: Vec<String>, kind: RefKind| -> Result<Vec<String>, String> {
        values
            .iter()
            .map(|raw| resolver.resolve(raw, kind).map_err(|e| e.message))
            .collect()
    };
    if op_type == "copy_layers"
        && let Some(source) = obj.remove("layerIds")
    {
        obj.entry("sourceLayers").or_insert(source);
    }
    if let Some(animations) = obj.remove("animations") {
        obj.entry("animationIds").or_insert(animations);
    }
    let mut scene = match obj.get("sceneId").and_then(Value::as_str) {
        Some(raw) => Some(
            resolver
                .resolve(raw, RefKind::Scene)
                .map_err(|e| e.message)?,
        ),
        None => None,
    };
    for field in ["layerIds", "replaceLayers"] {
        if obj.contains_key(field) {
            let ids = resolve_all(strings(obj.get(field)), RefKind::Layer)?;
            if scene.is_none() {
                scene = ids
                    .first()
                    .and_then(|id| resolver.scene_of_layer(id))
                    .map(str::to_string);
            }
            obj.insert(field.into(), json!(ids));
        }
    }
    if obj.contains_key("animationIds") {
        let ids = resolve_all(strings(obj.get("animationIds")), RefKind::Animation)?;
        obj.insert("animationIds".into(), json!(ids));
    }
    // copy_scene without a scene makes a new one; every other op lands in a scene.
    if scene.is_none() && op_type != "copy_scene" && op_type != "apply_easing" {
        scene = Some(default_scene.to_string());
    }
    match scene {
        Some(id) => obj.insert("sceneId".into(), json!(id)),
        None => obj.remove("sceneId"),
    };
    Ok(())
}

/// An item by id, or by a name only one item has (`reach-operations.mjs namedItem`).
fn named<'a, T>(
    items: &'a [T],
    value: &str,
    label: &str,
    id: impl Fn(&T) -> &str,
    name: impl Fn(&T) -> &str,
) -> Result<&'a T, String> {
    if let Some(found) = items.iter().find(|item| id(item) == value) {
        return Ok(found);
    }
    let matches: Vec<&T> = items.iter().filter(|item| name(item) == value).collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("No {label} \"{value}\".")),
        _ => Err(format!("Ambiguous {label} \"{value}\"; use its ID.")),
    }
}

/// The project a copy reads from: the open one, or another by id or name.
async fn source_document(
    svc: &AgentService,
    document: &Document,
    from: Option<&str>,
) -> Result<Document, String> {
    let Some(from) = from.filter(|f| *f != document.id) else {
        return Ok(document.clone());
    };
    let projects = svc
        .store()
        .list_projects()
        .await
        .map_err(|e| e.to_string())?;
    let item = named(&projects, from, "source project", |p| &p.id, |p| &p.name)?;
    let entry = svc
        .store()
        .get_project(&item.id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("No source project \"{from}\"."))?;
    if entry.trashed_at.is_some() {
        return Err("Restore the source project before copying it.".into());
    }
    Ok(entry.document)
}

fn text(op: &Value, key: &str) -> Option<String> {
    op.get(key).and_then(Value::as_str).map(str::to_string)
}

fn scene_id(op: &Value) -> Result<String, String> {
    text(op, "sceneId").ok_or_else(|| "This op needs a scene.".to_string())
}

/// Applies one reach op to `doc`.
pub async fn apply(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let op_type = op.get("type").and_then(Value::as_str).unwrap_or("");
    let err = |e: kino_ops::OpsError| e.to_string();
    match op_type {
        "copy_layers" | "copy_scene" | "copy_animations" => {
            let source =
                source_document(svc, doc, op.get("fromProject").and_then(Value::as_str)).await?;
            let state = svc
                .agent_state()
                .read(&source.id)
                .await
                .map_err(|e| e.to_string())?;
            let codes = assign_codes(&state.codes, &source, &Default::default());
            let resolver = RefResolver::new(&source, &codes);
            let mut from_scene = match op.get("fromScene").and_then(Value::as_str) {
                Some(raw) => Some(
                    resolver
                        .resolve(raw, RefKind::Scene)
                        .map_err(|e| e.message)?,
                ),
                None if source.scenes.len() == 1 => Some(source.scenes[0].id.clone()),
                None => None,
            };
            if op_type == "copy_layers" {
                let ids = strings(op.get("sourceLayers"))
                    .iter()
                    .map(|raw| resolver.resolve(raw, RefKind::Layer).map_err(|e| e.message))
                    .collect::<Result<Vec<_>, _>>()?;
                if ids.is_empty() {
                    return Err("copy_layers needs layers from the source project.".into());
                }
                let from = match from_scene {
                    Some(s) => s,
                    None => resolver
                        .scene_of_layer(&ids[0])
                        .map(str::to_string)
                        .ok_or("Source layers must belong to one source scene.")?,
                };
                let scene = source.scenes.iter().find(|s| s.id == from);
                if ids
                    .iter()
                    .any(|id| !scene.is_some_and(|s| s.layers.iter().any(|l| &l.id == id)))
                {
                    return Err("Source layers must belong to one source scene.".into());
                }
                let envelope = copy_layers(&source, &from, &ids).map_err(err)?;
                let target = scene_id(op)?;
                let replace = strings(op.get("replaceLayers"));
                return if replace.is_empty() {
                    let pasted = paste_layers(doc, &target, &envelope, fonts, None).map_err(err)?;
                    Ok(Reached {
                        document: pasted.document,
                        notes: pasted.notes,
                    })
                } else {
                    let pasted = paste_replace_layers(doc, &target, &replace, &envelope, fonts)
                        .map_err(err)?;
                    Ok(Reached {
                        document: pasted.document,
                        notes: pasted.notes,
                    })
                };
            }
            if op_type == "copy_scene" {
                let from = from_scene
                    .ok_or("copy_scene needs fromScene when the source has several scenes.")?;
                let envelope = copy_scene(&source, &from).map_err(err)?;
                let replace = op.get("replace").and_then(Value::as_bool).unwrap_or(false);
                let target = text(op, "sceneId");
                let (document, _) =
                    paste_scene(doc, target.as_deref(), &envelope, replace, fonts).map_err(err)?;
                return Ok(Reached {
                    document,
                    notes: Vec::new(),
                });
            }
            let ids = strings(op.get("sourceAnimations"))
                .iter()
                .map(|raw| {
                    resolver
                        .resolve(raw, RefKind::Animation)
                        .map_err(|e| e.message)
                })
                .collect::<Result<Vec<_>, _>>()?;
            if ids.is_empty() {
                return Err("copy_animations needs sourceAnimations.".into());
            }
            if from_scene.is_none() {
                from_scene = resolver
                    .owner_of_animation(&ids[0])
                    .map(|(scene, _)| scene.to_string());
            }
            let from = from_scene.ok_or("copy_animations needs fromScene.")?;
            let envelope = copy_animations(&source, &from, &ids).map_err(err)?;
            paste_onto(doc, op, &envelope)
        }
        "apply_text_effect" => {
            let name = text(op, "name").ok_or("apply_text_effect needs name.")?;
            let effects = svc
                .store()
                .list_text_effects()
                .await
                .map_err(|e| e.to_string())?;
            let effect = named(&effects, &name, "saved text effect", |e| &e.id, |e| &e.name)?;
            let target = scene_id(op)?;
            let scene = doc
                .scenes
                .iter()
                .find(|s| s.id == target)
                .ok_or("The scene for this text effect no longer exists.")?;
            let ids = strings(op.get("layerIds"));
            if ids.is_empty() {
                return Err("Name one or more text layers to apply this effect.".into());
            }
            for id in &ids {
                let layer = scene
                    .layers
                    .iter()
                    .find(|l| &l.id == id)
                    .ok_or("One or more layers no longer exist in this scene.")?;
                if layer.layer_type != LayerType::Text {
                    return Err("A saved text effect can only be applied to text layers.".into());
                }
                if layer.locked {
                    return Err("A saved text effect cannot be applied to a locked layer.".into());
                }
            }
            let mut animation = effect.animation.clone();
            if let Some(obj) = animation.as_object_mut() {
                obj.insert("id".into(), json!("saved-text-effect-copy"));
                obj.insert("name".into(), json!(effect.name));
                obj.insert("start".into(), json!(0));
            }
            let envelope: ClipboardEnvelope = serde_json::from_value(json!({
                "kind": "animations", "format": CLIPBOARD_FORMAT, "version": CLIPBOARD_VERSION,
                "source": { "documentId": doc.id, "sceneId": target },
                "layerType": "text", "rest": effect.rest, "rests": [effect.rest],
                "animations": [animation],
            }))
            .map_err(|e| format!("The saved text effect \"{}\" is damaged: {e}", effect.name))?;
            paste_onto(doc, op, &envelope)
        }
        "apply_easing" => {
            let name = text(op, "name").ok_or("apply_easing needs name.")?;
            let easings = svc
                .store()
                .list_easings()
                .await
                .map_err(|e| e.to_string())?;
            let easing = named(&easings, &name, "saved easing", |e| &e.id, |e| &e.name)?;
            let ids = strings(op.get("animationIds"));
            if ids.is_empty() {
                return Err("apply_easing needs animationIds.".into());
            }
            let codes = assign_codes(&Default::default(), doc, &Default::default());
            let resolver = RefResolver::new(doc, &codes);
            let ops: Vec<Value> = ids
                .iter()
                .map(|id| {
                    let (scene, layer) = resolver
                        .owner_of_animation(id)
                        .ok_or_else(|| format!("No animation {id}."))?;
                    Ok(
                        json!({ "type": "update_animation", "sceneId": scene, "layerId": layer,
                        "animationId": id, "properties": { "easing": easing.easing,
                        "intensity": easing.intensity.unwrap_or(50) } }),
                    )
                })
                .collect::<Result<_, String>>()?;
            let ctx = OperationContext {
                fonts,
                ..Default::default()
            };
            let applied = apply_operations(doc, &ops, &ctx).map_err(err)?;
            Ok(Reached {
                document: applied.document,
                notes: Vec::new(),
            })
        }
        "use_piece" => use_piece(svc, doc, op, fonts),
        other => Err(format!("Unknown operation {other}.")),
    }
}

/// Pastes an animations envelope onto the op's layers at its time.
fn paste_onto(doc: &Document, op: &Value, envelope: &ClipboardEnvelope) -> Result<Reached, String> {
    let layers = strings(op.get("layerIds"));
    if layers.is_empty() {
        return Err("Name the layers to paste the animations onto.".into());
    }
    let time = op.get("time").and_then(Value::as_f64);
    let pasted = paste_animations(doc, &scene_id(op)?, &layers, envelope, time.or(Some(0.0)))
        .map_err(|e| e.to_string())?;
    let notes = pasted
        .skipped
        .iter()
        .map(|item| format!("{} on {}: {}", item.animation, item.name, item.reason))
        .collect();
    Ok(Reached {
        document: pasted.document,
        notes,
    })
}

/// use_piece: a saved piece through the copy_layers / copy_scene paste, then moved in time (at)
/// and place (x, y). Media the library lost is named.
fn use_piece(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let reference = text(op, "piece").filter(|p| !p.is_empty()).ok_or(
        "use_piece needs piece: the name of a saved piece. List them: project {action:\"manage\", options:{resource:\"pieces\", action:\"list\"}}.",
    )?;
    let stored = svc.pieces().find(&reference).map_err(|e| e.to_string())?;
    let piece = &stored.piece;
    let mut notes: Vec<String> = piece
        .media
        .iter()
        .filter(|item| !svc.media().media_path(&item.id).exists())
        .map(|item| {
            let what = if item.media_type == "font" {
                "Font file"
            } else {
                "Media"
            };
            format!(
                "{what} \"{}\" is no longer in the library, so the piece shows it missing.",
                item.name
            )
        })
        .collect();
    let envelope: ClipboardEnvelope = serde_json::from_value(piece.envelope.clone())
        .map_err(|e| format!("The piece \"{}\" is damaged: {e}", piece.name))?;
    let new_name = op.get("name").and_then(Value::as_str);
    if matches!(envelope, ClipboardEnvelope::Scene { .. }) {
        let (mut document, made) =
            paste_scene(doc, None, &envelope, false, fonts).map_err(|e| e.to_string())?;
        if let Some(name) = new_name
            && let Some(scene) = document.scenes.iter_mut().find(|s| s.id == made)
        {
            scene.name = name.to_string();
        }
        return Ok(Reached { document, notes });
    }
    let target = scene_id(op)?;
    let duration = doc
        .scenes
        .iter()
        .find(|s| s.id == target)
        .map(|s| s.duration)
        .ok_or_else(|| format!("Scene {target} was not found."))?;
    let at = op.get("at").and_then(Value::as_f64);
    if at.is_some_and(|at| !(0.0..duration).contains(&at)) {
        return Err(format!(
            "at must be a time inside the scene (0 to {duration} s)."
        ));
    }
    let pasted = paste_layers(doc, &target, &envelope, fonts, None).map_err(|e| e.to_string())?;
    if new_name.is_some() && pasted.root_ids.len() != 1 {
        return Err(format!(
            "name renames a single top layer; this piece has {}. Rename them after with update_layer.",
            pasted.root_ids.len()
        ));
    }
    notes.extend(pasted.notes);
    let mut next = pasted.document;
    let ids: HashSet<String> = pasted.id_map.values().cloned().collect();
    let scene_layers = |d: &Document| -> Vec<Layer> {
        d.scenes
            .iter()
            .find(|s| s.id == target)
            .map(|s| s.layers.clone())
            .unwrap_or_default()
    };
    if let Some(at) = at {
        let layers = scene_layers(&next);
        let placed: Vec<&Layer> = layers.iter().filter(|l| ids.contains(&l.id)).collect();
        let delay = at - selection_start(&placed).unwrap_or(0.0);
        if delay != 0.0 {
            next = delay_layers(&next, &target, &ids, delay);
        }
    }
    let roots = pasted.root_ids;
    let x = op.get("x").and_then(Value::as_f64);
    let y = op.get("y").and_then(Value::as_f64);
    let Some(scene) = next.scenes.iter_mut().find(|s| s.id == target) else {
        return Ok(Reached {
            document: next,
            notes,
        });
    };
    if let Some(name) = new_name
        && let Some(layer) = scene.layers.iter_mut().find(|l| l.id == roots[0])
    {
        layer.name = name.to_string();
    }
    if x.is_some() || y.is_some() {
        let tops: Vec<&Layer> = scene
            .layers
            .iter()
            .filter(|l| roots.contains(&l.id))
            .collect();
        let least = |f: fn(&Layer) -> f64| tops.iter().map(|l| f(l)).fold(f64::INFINITY, f64::min);
        let dx = x.map_or(0.0, |x| x - least(|l| l.x));
        let dy = y.map_or(0.0, |y| y - least(|l| l.y));
        if !(dx.is_finite() && dy.is_finite()) {
            return Err("x and y must be numbers.".into());
        }
        if dx != 0.0 || dy != 0.0 {
            let moves =
                nudge_selection(&scene.layers, &roots, dx, dy).map_err(|e| e.to_string())?;
            for (id, nx, ny) in moves {
                if let Some(layer) = scene.layers.iter_mut().find(|l| l.id == id) {
                    let before = layer.clone();
                    layer.x = nx;
                    layer.y = ny;
                    layer.animations =
                        carry_animations(&before.animations, &before, layer, [1.0, 0.0, 0.0, 1.0]);
                }
            }
        }
    }
    Ok(Reached {
        document: next,
        notes,
    })
}
