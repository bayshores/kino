//! Edit ops that reach outside the open document: another project, a saved easing or text effect,
//! or a piece saved in the workspace. Each builds the next
//! document through the clipboard's own copy and paste, so ids are fresh and components, media and
//! fonts come along. `edit` saves the result like any other op.

use std::collections::{HashMap, HashSet};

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
    "duplicate_layers",
    "split_layer",
    "multi_transform",
    "import_svg",
    "trace_image",
    "set_cue",
    "remove_cue",
    "make_template",
    "use_template",
    "retime",
    "shift",
    "borrow_rhythm",
    "make_sound",
    "credit",
    "shoot",
    "bend_time",
    crate::footage_compose::OP,
];

pub fn is_reach_op(op_type: &str) -> bool {
    REACH_OP_TYPES.contains(&op_type)
        || crate::kit_ops::KIT_OP_TYPES.contains(&op_type)
        || crate::track_op::FOOTAGE_OP_TYPES.contains(&op_type)
        || crate::stage_op::STAGE_OP_TYPES.contains(&op_type)
}

/// `library {topic:"op", name}` for these ops.
pub fn help(op_type: &str) -> Option<&'static str> {
    Some(match op_type {
        "shoot" => crate::shoot_op::HELP,
        "bend_time" => crate::bend_op::HELP,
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
        "duplicate_layers" => {
            "duplicate_layers {layers, offset?:24, count?:1..50, layout?:line|grid|radial, spacing?:{x,y}, columns?, radius?, stagger?:s, at?:[s or \"cue:x\"], withMoves?:true, vary?:{key:[first,last] or one per place}}: duplicate selected subtrees with fresh IDs; one copy is named \"<name> copy\" and later ops can name it; count makes real copies \"<name> 2\"... in a line, grid or ring (original at 12 o'clock), each copy's animations stagger seconds later. at puts copy n at the n-th time instead (in place unless offset or layout is given; count is at's length; the original is read at its Show; its Show, Hide and play time move, whole-scene effects stay whole, the animations a recorded move put on it stay unless withMoves:true; a copy fully under a full-frame layer above it is placed above it, and the receipt lists each). vary:{scaleX:[0.4,1.6]} steps a value over the places in time order (the original is one), or gives one per place (text:[\"1\",\"2\",\"3\"]). A move at several times: send the move again per place."
        }
        "split_layer" => {
            "split_layer {layer, at} or {layer, from, to}: cuts a video, audio or GIF layer in two at scene time at; the new piece \"<name> 2\" plays on from there, so sound and picture stay in sync. from/to also skips the file between. Later ops can name the new piece."
        }
        "multi_transform" => {
            "multi_transform {layers, action:{kind:\"move\",dx,dy}|{kind:\"scale\",scaleX,scaleY,anchor?,keepAspect?}|{kind:\"rotate\",degrees}}: shared selection box; scale is percent; the layers' animations go along."
        }
        "import_svg" => {
            "import_svg {svg, name?, x?, y?}: editable SVG import into the scene. name names the top-level layers: \"<name>\", \"<name> 2\". Warnings report unsupported fidelity. External resources and scripts are refused."
        }
        "make_sound" => crate::sound_code::HELP,
        "credit" => crate::manage::CREDIT_HELP,
        "trace_image" => {
            "trace_image {layer|media, time?, region?, colors?:4, smooth?:1, minArea?:16, background?, as?, name?}: region [x,y,w,h]; colors 2-12; smooth 0-2; background \"auto\"|\"none\"|\"#rrggbb\"; as \"fill\"|\"outline\". A region of a frame becomes a group of flat-color vector paths (\"<name> 1\" largest first) at the region's place; then stroke, roughen, trim-path or animate them. From a layer the region is in scene pixels and time is scene time; from media (an imported src) it is in the file's pixels and seconds into the file."
        }
        "borrow_rhythm" => crate::borrow_rhythm::HELP,
        other => {
            return crate::kit_ops::help(other)
                .or_else(|| crate::timeline_ops::help(other))
                .or_else(|| crate::track_op::help(other))
                .or_else(|| crate::stage_op::help(other));
        }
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
    resolver: &mut RefResolver,
    default_scene: &str,
) -> Result<(), String> {
    let op_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if crate::timeline_ops::TIMELINE_OP_TYPES.contains(&op_type.as_str()) {
        return crate::timeline_ops::prepare(obj, resolver, default_scene);
    }
    let resolve_all = |resolver: &RefResolver,
                       values: Vec<String>,
                       kind: RefKind|
     -> Result<Vec<String>, String> {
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
    // frame_shot checks a scene the agent named against each layer's own (`sceneGiven`).
    if op_type == "frame_shot" && obj.contains_key("sceneId") {
        obj.insert("sceneGiven".into(), Value::Bool(true));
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
            let ids = resolve_all(resolver, strings(obj.get(field)), RefKind::Layer)?;
            if scene.is_none() {
                scene = ids
                    .first()
                    .and_then(|id| resolver.scene_of_layer(id))
                    .map(str::to_string);
            }
            obj.insert(field.into(), json!(ids));
        }
    }
    if let Some(raw) = obj.get("layerId").and_then(Value::as_str) {
        let id = resolver
            .resolve(raw, RefKind::Layer)
            .map_err(|e| e.message)?;
        if scene.is_none() {
            scene = resolver.scene_of_layer(&id).map(str::to_string);
        }
        obj.insert("layerId".into(), json!(id));
    }
    if obj.contains_key("animationIds") {
        let layer = obj.get("layerId").and_then(Value::as_str);
        let ids = strings(obj.get("animationIds"))
            .iter()
            .map(|raw| {
                resolver
                    .resolve_animation(raw, layer)
                    .map_err(|e| e.message)
            })
            .collect::<Result<Vec<_>, _>>()?;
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
    if op_type == "split_layer" || op_type == "duplicate_layers" {
        name_copies(obj, &op_type, resolver);
    }
    if op_type == "copy_layers" || op_type == "use_piece" {
        name_brought(obj, resolver);
    }
    // The first layer an SVG makes carries the given name: its id is chosen here so later ops of
    // the same edit can use it.
    if op_type == "import_svg"
        && let Some(name) = text(&Value::Object(obj.clone()), "name")
        && let Some(scene) = obj.get("sceneId").and_then(Value::as_str)
    {
        let id = uuid::Uuid::new_v4().to_string();
        resolver.declare_layer(id.clone(), scene, name);
        obj.insert("newId".into(), json!(id));
    }
    if op_type == "trace_image" {
        crate::trace_op::prepare(obj, resolver);
    }
    if op_type == "cut_out" {
        crate::cutout_op::prepare(obj, resolver)?;
    }
    // The layer that speaks, by name or code.
    if op_type == "lip_sync"
        && let Some(raw) = obj.remove("voice").as_ref().and_then(Value::as_str)
    {
        let id = resolver
            .resolve(raw, RefKind::Layer)
            .map_err(|e| e.message)?;
        obj.insert("voiceId".into(), json!(id));
    }
    if crate::stage_op::STAGE_OP_TYPES.contains(&op_type.as_str()) {
        crate::stage_op::prepare(obj, resolver)?;
    }
    if op_type == "make_sound" {
        crate::sound_code::prepare(obj, resolver);
    }
    crate::kit_ops::prepare(obj, resolver);
    if op_type == "frame" {
        crate::frame_op::prepare(obj, resolver);
    }
    Ok(())
}

/// Fields that make duplicate_layers more than one plain copy.
const REPEAT_FIELDS: &[&str] = &[
    "count", "layout", "spacing", "columns", "radius", "stagger", "at", "vary",
];

/// How many copies duplicate_layers makes: `count`, else one per `at`
/// time; one when the number is out of range (the op then refuses it) or neither is given.
fn copy_count(obj: &Map<String, Value>, op_type: &str) -> (bool, usize) {
    let counted =
        op_type == "duplicate_layers" && (obj.contains_key("count") || obj.contains_key("at"));
    let wanted = match (obj.get("count"), obj.get("at")) {
        (Some(count), _) => count.as_u64().map(|n| n as usize),
        (None, Some(Value::Array(times))) => Some(times.len()),
        _ => Some(1),
    };
    let count = match wanted {
        Some(n) if counted && (1..=kino_ops::MAX_COPIES).contains(&n) => n,
        _ => 1,
    };
    (counted, count)
}

/// Chooses each copy's id and name and declares them, so later ops of the same edit can name the
/// copies. One copy is "<name> copy"; a split piece, or a copy made
/// with count or at, is "<name> N" with the next number no layer has.
fn name_copies(obj: &mut Map<String, Value>, op_type: &str, resolver: &mut RefResolver) {
    let originals = if op_type == "split_layer" {
        strings(obj.get("layerId"))
    } else {
        strings(obj.get("layerIds"))
    };
    let Some(scene) = obj
        .get("sceneId")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return;
    };
    let (counted, count) = copy_count(obj, op_type);
    let mut copies = vec![Map::new(); count];
    for original in originals {
        let Some(name) = resolver.layer_name(&original).map(str::to_string) else {
            continue;
        };
        let stripped = name
            .rsplit_once(' ')
            .filter(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
            .map(|(base, _)| base.to_string());
        let base: String = match stripped {
            Some(base) if op_type == "split_layer" && resolver.layer_name_taken(&base) => base,
            _ => name,
        }
        .chars()
        .take(240)
        .collect();
        for copy in &mut copies {
            let name = if counted || op_type == "split_layer" {
                let mut number = 2;
                while resolver.layer_name_taken(&format!("{base} {number}")) {
                    number += 1;
                }
                format!("{base} {number}")
            } else {
                kino_ops::copy_name(&base)
            };
            let id = uuid::Uuid::new_v4().to_string();
            resolver.declare_layer(id.clone(), scene.clone(), name.clone());
            copy.insert(original.clone(), json!({ "id": id, "name": name }));
        }
    }
    obj.insert("copies".into(), json!(copies));
}

/// What a copy from another project or a saved piece brings, as `[source id, name]` pairs in
/// `brings`: only its file says so, and translate reads no files. One that cannot be read is left
/// as it is, so apply says what is wrong.
pub async fn read_sources(svc: &AgentService, doc: &Document, ops: &mut [Value]) {
    for op in ops {
        let kind = op.get("op").or_else(|| op.get("type"));
        let envelope = match kind.and_then(Value::as_str) {
            Some("use_piece") => text(op, "piece")
                .and_then(|name| svc.pieces().find(&name).ok())
                .and_then(|stored| serde_json::from_value(stored.piece.envelope).ok()),
            Some("copy_layers") => copied_from_elsewhere(svc, doc, op).await,
            _ => continue,
        };
        let new_name = text(op, "name");
        let Some(fields) = op.as_object_mut() else {
            continue;
        };
        fields.remove("brings");
        if let Some(ClipboardEnvelope::Layers { layers, roots, .. }) = envelope {
            let brings: Vec<Value> = (layers.iter())
                .map(|layer| {
                    let renamed =
                        (new_name.as_ref()).filter(|_| roots.len() == 1 && roots[0].id == layer.id);
                    json!([layer.id, renamed.unwrap_or(&layer.name)])
                })
                .collect();
            fields.insert("brings".into(), json!(brings));
        }
    }
}

/// The layers a copy_layers takes from another project; `None` for a copy inside this one.
async fn copied_from_elsewhere(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
) -> Option<ClipboardEnvelope> {
    let source = source_document(svc, doc, Some(op.get("fromProject")?.as_str()?))
        .await
        .ok()
        .filter(|source| source.id != doc.id)?;
    let state = svc.agent_state().read(&source.id).await.ok()?;
    let codes = assign_codes(&state.codes, &source, &Default::default());
    let mut resolver = RefResolver::new(&source, &codes);
    let given = (op.get("layers").or_else(|| op.get("layerIds")))
        .or_else(|| op.get("sourceLayers"))
        .or_else(|| op.get("layer"));
    let (scene, ids) = source_layers(&mut resolver, text(op, "fromScene"), strings(given)).ok()?;
    copy_layers(&source, &scene?, &ids).ok()
}

/// The source layers of a copy, looked up in the scene it copies from, and that scene.
fn source_layers(
    resolver: &mut RefResolver,
    from_scene: Option<String>,
    named: Vec<String>,
) -> Result<(Option<String>, Vec<String>), String> {
    let from = from_scene
        .map(|raw| resolver.resolve(&raw, RefKind::Scene))
        .transpose()
        .map_err(|e| e.message)?;
    // The scene of the op is where the copy goes, never where its layers are looked up.
    let target = resolver.looked_in().map(str::to_string);
    resolver.look_in(from.clone());
    let ids: Result<Vec<String>, String> = (named.iter())
        .map(|raw| resolver.resolve(raw, RefKind::Layer).map_err(|e| e.message))
        .collect();
    resolver.look_in(target);
    let ids = ids?;
    let own = (ids.first()).and_then(|id| resolver.scene_of_layer(id).map(str::to_string));
    Ok((from.or(own), ids))
}

/// Chooses the ids of the layers a copy_layers or use_piece brings and declares them in the scene
/// it lands in, so later ops of the same edit can name them there.
fn name_brought(obj: &mut Map<String, Value>, resolver: &mut RefResolver) {
    let brought = obj.remove("brings");
    let mut layers: Vec<(String, String)> = (brought.iter())
        .flat_map(|list| list.as_array().into_iter().flatten())
        .filter_map(|pair| Some((pair[0].as_str()?.into(), pair[1].as_str()?.into())))
        .collect();
    if brought.is_none()
        && obj.contains_key("sourceLayers")
        && let from = obj.get("fromScene").and_then(Value::as_str)
        && let Ok((_, ids)) = source_layers(
            resolver,
            from.map(str::to_string),
            strings(obj.get("sourceLayers")),
        )
    {
        for id in &ids {
            let inside = resolver.layers_inside(id);
            for id in std::iter::once(id).chain(&inside) {
                if let Some(name) = resolver.layer_name(id) {
                    layers.push((id.clone(), name.to_string()));
                }
            }
        }
        obj.insert("sourceLayers".into(), json!(ids));
    }
    let Some(scene) = text(&Value::Object(obj.clone()), "sceneId") else {
        return;
    };
    // Layers that replace others keep the replaced ones' ids and names.
    if !strings(obj.get("replaceLayers")).is_empty() {
        return;
    }
    let mut copies = Map::new();
    for (source, name) in layers {
        if !copies.contains_key(&source) {
            let id = uuid::Uuid::new_v4().to_string();
            resolver.declare_layer(id.clone(), scene.clone(), name);
            copies.insert(source, json!(id));
        }
    }
    obj.insert("copyIds".into(), Value::Object(copies));
}

/// The ids `name_brought` chose, by source id.
fn chosen_ids(op: &Value) -> HashMap<String, String> {
    (op.get("copyIds").and_then(Value::as_object).into_iter())
        .flatten()
        .filter_map(|(source, id)| Some((source.clone(), id.as_str()?.to_string())))
        .collect()
}

/// An item by id, or by a name only one item has.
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
            let mut resolver = RefResolver::new(&source, &codes);
            let mut from_scene = match op.get("fromScene").and_then(Value::as_str) {
                Some(raw) => Some(
                    resolver
                        .resolve(raw, RefKind::Scene)
                        .map_err(|e| e.message)?,
                ),
                None if source.scenes.len() == 1 => Some(source.scenes[0].id.clone()),
                None => None,
            };
            // Programs and sounds come with the lists of numbers they read.
            let mut with_lists = doc.clone();
            if source.id != doc.id {
                let copied =
                    |s: &&kino_schema::Scene| from_scene.as_ref().is_none_or(|id| *id == s.id);
                for scene in source.scenes.iter().filter(copied) {
                    for name in crate::sound_code::lists_read(scene) {
                        if doc.data_rows("", &name).is_none()
                            && let Some(rows) = source.data_rows(&scene.id, &name)
                        {
                            let lists = with_lists.data_lists.get_or_insert_default();
                            lists.insert(name, rows.into_owned());
                        }
                    }
                }
            }
            let doc = &with_lists;
            if op_type == "copy_layers" {
                let named = strings(op.get("sourceLayers"));
                let (_, ids) = source_layers(&mut resolver, from_scene.clone(), named)?;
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
                    let pasted =
                        paste_layers(doc, &target, &envelope, fonts, Some(&chosen_ids(op)))
                            .map_err(err)?;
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
        "duplicate_layers" => Box::pin(duplicate(svc, doc, op, fonts)).await,
        "split_layer" => split(doc, op),
        "multi_transform" => transform(doc, op, fonts),
        "import_svg" => import_svg(doc, op),
        "trace_image" => {
            Box::pin(crate::trace_op::apply(&svc.media().media_path(""), doc, op)).await
        }
        "make_sound" => Box::pin(crate::sound_code::apply(svc, doc, op, fonts)).await,
        // Checked here; `edit` writes it to the media library once the whole edit is good.
        "credit" => {
            let given = crate::manage::given_credit(&op["credit"], None);
            let given = given.map_err(|e| e.to_string())?;
            let line = given.as_ref().and_then(|credit| credit["line"].as_str());
            let line =
                line.ok_or("credit needs credit: {title, maker, license, link}, or \"own\".")?;
            let files = crate::manage::credited_files(svc, doc, op).map_err(|e| e.to_string())?;
            let plural = if files.len() == 1 { "file" } else { "files" };
            let note = format!("credit kept with {} {plural}: {line}", files.len());
            Ok(Reached {
                document: doc.clone(),
                notes: vec![note],
            })
        }
        "frame" => Box::pin(crate::frame_op::apply(svc, doc, op, fonts)).await,
        "mark_subject" => crate::subject_op::apply(doc, op),
        "frame_shot" => crate::frame_shot_op::apply(svc, doc, op),
        // Only place {on, of}: the other forms of place are not reach ops (`edit` sends this one).
        "place" => Box::pin(crate::face_place::apply(svc, doc, op, fonts)).await,
        "track" => Box::pin(crate::track_op::track(svc, doc, op)).await,
        "pin" => crate::track_op::pin(doc, op),
        "stabilize" => Box::pin(crate::stabilize_op::apply(svc, doc, op)).await,
        "fly_to" | "focus_on" => crate::camera_op::apply(doc, op, fonts, &|scene, place, legs| {
            crate::camera_op::measured(svc, doc, (scene, place), legs)
        }),
        "shoot" => Box::pin(crate::shoot_op::apply(svc, doc, op, fonts)).await,
        "bend_time" => Box::pin(crate::bend_op::apply(svc, doc, op, fonts)).await,
        "add_side" | "stand" => {
            crate::stage_op::apply(doc, op, fonts, &|scene, layer, time, at| {
                crate::stage_op::measured(svc, doc, (scene, layer), time, at)
            })
        }
        "depth" => Box::pin(crate::depth_op::apply(svc, doc, op)).await,
        "cut_out" => Box::pin(crate::cutout_op::apply(svc, doc, op)).await,
        "lip_sync" => Box::pin(crate::lip_sync_op::apply(svc, doc, op)).await,
        "pose" => crate::pose_op::apply(svc, doc, op, fonts),
        "match_color" => crate::color_match::apply(svc, doc, op),
        "match_cut" => Box::pin(crate::match_cut_op::apply(svc, doc, op, fonts)).await,
        "isolate_voice" => Box::pin(crate::voice_op::apply(svc, doc, op)).await,
        t if crate::shot_fix_ops::help(t).is_some() => {
            Box::pin(crate::shot_fix_ops::apply(svc, doc, op, fonts)).await
        }
        "board" => Box::pin(crate::board_op::apply(svc, doc, op, fonts)).await,
        crate::footage_compose::OP => Box::pin(crate::footage_compose::apply(svc, doc, op))
            .await
            .map(|(reached, _)| reached),
        kit if crate::kit_ops::KIT_OP_TYPES.contains(&kit) => crate::kit_ops::apply(svc, doc, op),
        t if crate::timeline_ops::TIMELINE_OP_TYPES.contains(&t) => {
            Box::pin(crate::timeline_ops::apply(svc, doc, op, fonts)).await
        }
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
    let pasted = paste_layers(doc, &target, &envelope, fonts, Some(&chosen_ids(op)))
        .map_err(|e| e.to_string())?;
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

fn number(op: &Value, key: &str, fallback: Option<f64>) -> Result<f64, String> {
    match op.get(key) {
        None | Some(Value::Null) => fallback.ok_or_else(|| format!("{key} needs a finite number.")),
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| format!("{key} needs a finite number.")),
    }
}

fn plain(document: Document) -> Reached {
    Reached {
        document,
        notes: Vec::new(),
    }
}

/// The scene and the layers an op names, each checked to be in it.
fn scene_layers<'a>(
    doc: &'a Document,
    op: &Value,
) -> Result<(&'a kino_schema::Scene, Vec<String>), String> {
    let id = scene_id(op)?;
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == id)
        .ok_or_else(|| format!("Scene {id} was not found."))?;
    let ids = strings(op.get("layerIds"));
    if ids.is_empty() {
        return Err("layers must name at least one layer.".into());
    }
    if ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return Err("layers must not name a layer twice.".into());
    }
    if let Some(missing) = ids
        .iter()
        .find(|id| !scene.layers.iter().any(|l| &l.id == *id))
    {
        return Err(format!(
            "Layer {missing} was not found in scene {}.",
            scene.id
        ));
    }
    Ok((scene, ids))
}

/// Extracts the chosen id and name for each duplicated copy.
fn chosen(op: &Value) -> Vec<kino_ops::ChosenCopy> {
    let Some(copies) = op.get("copies").and_then(Value::as_array) else {
        return Vec::new();
    };
    copies
        .iter()
        .map(|copy| {
            let mut chosen = kino_ops::ChosenCopy::default();
            for (original, picked) in copy.as_object().into_iter().flatten() {
                if let Some(id) = picked["id"].as_str() {
                    chosen.ids.insert(original.clone(), id.to_string());
                }
                if let Some(name) = picked["name"].as_str() {
                    chosen.names.insert(original.clone(), name.to_string());
                }
            }
            chosen
        })
        .collect()
}

/// A value as the receipt says it: text without quotes, numbers as written.
fn said(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_string)
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0 + 0.0
}

/// The copies' times in seconds: each `at` value (seconds, "f12", "cue:x", "after:x" ...)
/// resolved in the scene. One time alone is one copy.
pub(crate) async fn copy_times(
    svc: &AgentService,
    doc: &Document,
    scene: &kino_schema::Scene,
    written: &[Value],
    fonts: Option<&FontRegistry>,
) -> Result<Vec<f64>, String> {
    if written.iter().all(Value::is_number) {
        return Ok(written
            .iter()
            .map(|v| round3(v.as_f64().unwrap_or(f64::NAN)))
            .collect());
    }
    let bundled;
    let fonts = match fonts {
        Some(f) => f,
        None => {
            bundled = FontRegistry::with_bundled();
            &bundled
        }
    };
    let state = svc
        .agent_state()
        .read(&doc.id)
        .await
        .map_err(|e| e.to_string())?;
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let resolver = RefResolver::new(doc, &codes);
    let lookup = crate::times::TimeLookup {
        doc,
        scene,
        fonts,
        resolver: &resolver,
        skip: Default::default(),
    };
    written
        .iter()
        .map(|value| crate::times::resolve_at(value, &lookup).map(round3))
        .collect()
}

/// duplicate_layers: one copy at an offset, `count` copies in a line, grid or ring, or one copy
/// per time with `at` (each varied with `vary`).
async fn duplicate(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let (scene, ids) = scene_layers(doc, op)?;
    let offset = number(op, "offset", Some(24.0))?;
    let err = |e: kino_ops::OpsError| e.to_string();
    if !REPEAT_FIELDS.iter().any(|f| op.get(*f).is_some()) && op.get("withMoves").is_none() {
        let first = chosen(op).into_iter().next().unwrap_or_default();
        let made = kino_ops::duplicate_selection(
            doc,
            &scene.id,
            &ids,
            offset,
            offset,
            Some(&first.ids),
            Some(&first.names),
            None,
        )
        .map_err(err)?;
        return Ok(plain(made.document));
    }
    let count = match op.get("count") {
        None => None,
        Some(v) => Some(
            v.as_u64()
                .map(|n| n as usize)
                .ok_or("count must be a whole number from 1 to 50.")?,
        ),
    };
    let layout = op.get("layout").and_then(Value::as_str);
    let spacing = match op.get("spacing") {
        None => None,
        Some(Value::Number(n)) => n
            .as_f64()
            .map(|n| (n, if layout == Some("line") { 0.0 } else { n })),
        Some(v) => Some((
            v["x"].as_f64().unwrap_or(0.0),
            v["y"].as_f64().unwrap_or(0.0),
        )),
    };
    let with_moves = match op.get("withMoves") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err(kino_ops::WITH_MOVES_RULE.into()),
    };
    let vary = match op.get("vary") {
        None => None,
        Some(Value::Object(fields)) => Some(fields.clone()),
        Some(_) => {
            return Err("vary is {field: [first, last]} or {field: [one value per place]}.".into());
        }
    };
    let written: Vec<Value> = match op.get("at") {
        None => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        Some(one) => vec![one.clone()],
    };
    let at = match op.get("at") {
        None => None,
        Some(_) => Some(copy_times(svc, doc, scene, &written, fonts).await?),
    };
    let options = kino_ops::RepeatOptions {
        count,
        layout: layout.map(str::to_string),
        offset: op.get("offset").map(|_| offset),
        spacing,
        columns: op
            .get("columns")
            .and_then(Value::as_u64)
            .map(|n| n as usize),
        radius: op.get("radius").and_then(Value::as_f64),
        stagger: match op.get("stagger") {
            None => None,
            Some(_) => Some(number(op, "stagger", None)?),
        },
        at: at.clone(),
        with_moves,
        vary,
        copies: chosen(op),
    };
    let made = kino_ops::duplicate_repeated(doc, &scene.id, &ids, &options, fonts).map_err(err)?;
    let (Some(first), Some(at)) = (made.first, at) else {
        return Ok(plain(made.document));
    };
    // The receipt: where the original and copies show, then what each copy took.
    let root = scene
        .layers
        .iter()
        .find(|l| l.id == ids[0])
        .map_or(ids[0].as_str(), |l| l.name.as_str());
    let times: Vec<String> = at.iter().map(f64::to_string).collect();
    let cues: Vec<String> = written
        .iter()
        .zip(&at)
        .filter_map(|(value, time)| {
            value
                .as_str()
                .map(|words| format!("{} at {time}", words.trim_start_matches("cue:")))
        })
        .collect();
    let varied: Vec<String> = options
        .vary
        .iter()
        .flatten()
        .filter_map(|(key, values)| {
            let list = values.as_array()?;
            Some(format!(
                "{key} {} to {}",
                said(list.first()?),
                said(list.last()?)
            ))
        })
        .collect();
    let mut notes = vec![format!(
        "{root}: the original at {} s (its Show), copies at {} s{}{}",
        round3(first),
        times.join(" "),
        if cues.is_empty() {
            String::new()
        } else {
            format!(" ({})", cues.join(", "))
        },
        if varied.is_empty() {
            String::new()
        } else {
            format!("; {} in time order", varied.join(", "))
        }
    )];
    let report = made.report.unwrap_or_default();
    let list = |names: &[String]| {
        let shown = names.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
        if names.len() > 6 {
            format!("{shown} and {} more", names.len() - 6)
        } else {
            shown
        }
    };
    let parts: Vec<String> = [
        (!report.moved.is_empty()).then(|| format!("moved with it: {}", list(&report.moved))),
        (!report.whole.is_empty()).then(|| {
            format!(
                "kept whole scene (0-{} s): {}",
                scene.duration,
                list(&report.whole)
            )
        }),
        (!report.left.is_empty()).then(|| {
            format!(
                "left on the original (put there by a recorded move; withMoves:true copies them): {}",
                list(&report.left)
            )
        }),
        (!report.cut.is_empty()).then(|| format!("cut to the scene: {}", list(&report.cut))),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !parts.is_empty() {
        notes.push(format!("{root} copies: {}", parts.join("; ")));
    }
    // A copy fully under a full-frame layer above it is placed above that layer (or the note says it is hidden).
    let (document, raised) =
        kino_ops::raise_hidden_copies(made.document, &scene.id, &made.root_ids);
    notes.extend(raised);
    Ok(Reached { document, notes })
}

/// split_layer: a cut at `at`, or a skip from `from` to `to`.
fn split(doc: &Document, op: &Value) -> Result<Reached, String> {
    let scene = scene_id(op)?;
    let layer = text(op, "layerId").ok_or("split_layer needs a layer.")?;
    let skip = op.get("from").is_some() || op.get("to").is_some();
    if skip && op.get("at").is_some() {
        return Err("split_layer takes at (a cut) or from and to (a skip), not both.".into());
    }
    let at = number(op, if skip { "from" } else { "at" }, None)?;
    let to = if skip {
        Some(number(op, "to", None)?)
    } else {
        None
    };
    let picked = op
        .pointer("/copies/0")
        .and_then(Value::as_object)
        .and_then(|copy| copy.values().next());
    let made = kino_ops::split_layer(
        doc,
        &scene,
        &layer,
        at,
        to,
        picked.and_then(|p| p["id"].as_str()),
        picked.and_then(|p| p["name"].as_str()),
    )
    .map_err(|e| e.to_string())?;
    Ok(plain(made.document))
}

/// multi_transform: moves, scales or turns the layers as one selection, carrying their
/// animations along.
fn transform(doc: &Document, op: &Value, fonts: Option<&FontRegistry>) -> Result<Reached, String> {
    let (scene, ids) = scene_layers(doc, op)?;
    let start = &scene.layers;
    let selected: HashSet<&String> = ids.iter().collect();
    for id in &ids {
        let layer = start
            .iter()
            .find(|l| &l.id == id)
            .ok_or("A layer is missing.")?;
        let mut parent = layer.parent_id.as_ref();
        let mut steps = 0;
        let mut under_selected = false;
        while let Some(pid) = parent {
            if selected.contains(pid) {
                under_selected = true;
                break;
            }
            steps += 1;
            parent = start
                .iter()
                .find(|l| &l.id == pid)
                .and_then(|l| l.parent_id.as_ref())
                .filter(|_| steps < 64);
        }
        if under_selected {
            continue;
        }
        let label = if layer.name.is_empty() {
            &layer.id
        } else {
            &layer.name
        };
        if layer.layer_type == LayerType::Audio {
            return Err(format!("Audio layer \"{label}\" has no transform box."));
        }
        if kino_ops::is_effectively_locked(start, id) {
            return Err(format!(
                "Layer \"{label}\" is locked and cannot be transformed."
            ));
        }
    }
    let targets: Vec<String> = kino_ops::transform_targets(start, &ids)
        .into_iter()
        .map(|l| l.id.clone())
        .collect();
    if targets.is_empty() {
        return Err("Select layers with a usable transform box.".into());
    }
    let action = op
        .get("action")
        .filter(|a| a.is_object())
        .ok_or("multi_transform needs an action.")?;
    let mut layers = start.clone();
    let mut matrix = None;
    match action["kind"].as_str() {
        Some("move") => {
            let dx = number(action, "dx", None)?;
            let dy = number(action, "dy", None)?;
            let moves =
                kino_ops::nudge_selection(start, &ids, dx, dy).map_err(|e| e.to_string())?;
            if moves.is_empty() {
                return Err("The selected layers cannot be moved.".into());
            }
            for (id, x, y) in moves {
                if let Some(layer) = layers.iter_mut().find(|l| l.id == id) {
                    layer.x = x;
                    layer.y = y;
                }
            }
        }
        Some(kind @ ("scale" | "rotate")) => {
            let keep_aspect = match action.get("keepAspect") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("keepAspect must be true or false.".into()),
            };
            let fields = if kind == "scale" {
                kino_ops::SelectionTransformAction::Scale {
                    scale_x: number(action, "scaleX", None)?,
                    scale_y: number(action, "scaleY", None)?,
                    keep_aspect,
                    anchor: action["anchor"].as_str().unwrap_or("center").to_string(),
                }
            } else {
                kino_ops::SelectionTransformAction::Rotate {
                    degrees: number(action, "degrees", None)?,
                }
            };
            let roots: Vec<&Layer> = start.iter().filter(|l| targets.contains(&l.id)).collect();
            let sel_box = kino_ops::selection_box(&roots, start, &doc.scenes, fonts);
            let result = kino_ops::selection_transform_from_fields(
                start,
                &ids,
                sel_box.as_ref(),
                &fields,
                Default::default(),
                &doc.scenes,
                fonts,
                false,
            )
            .map_err(|e| e.to_string())?;
            for change in result.changes {
                if let Some(layer) = layers.iter_mut().find(|l| l.id == change.id) {
                    *layer = change;
                }
            }
            matrix = Some(result.transform);
        }
        _ => return Err("action.kind must be \"move\", \"scale\", or \"rotate\".".into()),
    }
    // A slide ends at the layer's own x, so the moved roots take their animations along.
    for layer in layers.iter_mut().filter(|l| targets.contains(&l.id)) {
        let Some(before) = start.iter().find(|l| l.id == layer.id) else {
            continue;
        };
        let linear = matrix
            .and_then(|m| kino_ops::in_parent_space(before, start, m))
            .map_or([1.0, 0.0, 0.0, 1.0], |m| [m.0[0], m.0[1], m.0[2], m.0[3]]);
        layer.animations = carry_animations(&layer.animations, before, layer, linear);
    }
    let mut next = doc.clone();
    if let Some(target) = next.scenes.iter_mut().find(|s| s.id == scene.id) {
        target.layers = layers;
    }
    Ok(plain(next))
}

/// import_svg: the SVG as editable layers, its top left at x, y.
fn import_svg(doc: &Document, op: &Value) -> Result<Reached, String> {
    let scene = scene_id(op)?;
    let x = number(op, "x", Some(0.0))?;
    let y = number(op, "y", Some(0.0))?;
    let svg = text(op, "svg").ok_or("import_svg needs svg: the SVG markup.")?;
    let name = match op.get("name") {
        None => None,
        Some(Value::String(n)) => Some(n.clone()),
        Some(_) => return Err("name must be text.".into()),
    };
    let options = kino_geom::svg_import::SvgImportOptions {
        explicit_name: name.is_some(),
        name: Some(name.unwrap_or_else(|| "Imported SVG".into())),
    };
    let mut imported = kino_ops::import_svg_to_layers(&svg, &options).map_err(|e| e.to_string())?;
    if let Some(id) = text(op, "newId")
        && let Some(first) = imported.layers.iter().position(|l| l.parent_id.is_none())
    {
        let old = std::mem::replace(&mut imported.layers[first].id, id.clone());
        for layer in &mut imported.layers {
            if layer.parent_id.as_deref() == Some(old.as_str()) {
                layer.parent_id = Some(id.clone());
            }
        }
    }
    let mut next = doc.clone();
    let target = next
        .scenes
        .iter_mut()
        .find(|s| s.id == scene)
        .ok_or_else(|| format!("Scene {scene} was not found."))?;
    target
        .layers
        .extend(imported.layers.into_iter().map(|mut layer| {
            if layer.parent_id.is_none() {
                layer.x += x;
                layer.y += y;
            }
            layer
        }));
    Ok(Reached {
        document: next,
        notes: imported.warnings,
    })
}
