//! `inspect` verb: read-only inspection of scenes, layers, keyframes/animations, text, audio,
//! effects, short-code refs, and evaluated frame snapshots at `at=<seconds>`.
//!
//! Strictly read-only on `store.json` (`storeWrites == 0`).

use kino_anim::{animation_tree_entries, evaluate_scene};
use kino_schema::{Animation, Document, Layer, LayerType, Scene};
use serde_json::{Value, json};

use crate::AgentService;
use crate::inspect_lists::{self, MAX_INSPECT, Picked};
use crate::inspect_stored::{animation_values, layer_values};
use crate::refs::{RefKind, RefResolver, assign_codes, code_of, ref_name};
use crate::types::{AgentError, CallerContext, ToolResponse};

fn resolve_project_id(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<String, AgentError> {
    input
        .get("project")
        .or_else(|| input.get("projectId"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| caller.project_id.clone())
        .or_else(|| svc.current_project().read())
        .ok_or_else(|| {
            AgentError::NotFound(
                "No open project. Pass project=\"<id>\" or open one first.".to_string(),
            )
        })
}

fn animation_summary(anim: &Animation, codes: &kino_store::AgentCodes) -> Value {
    let code = code_of(anim.id(), codes).unwrap_or(anim.id());
    let mut base = json!({
        "id": anim.id(),
        "code": code,
        "kind": anim.kind_str(),
        "name": anim.name(),
        "start": anim.start(),
        "enabled": anim.is_enabled(),
    });
    if let Some(obj) = base.as_object_mut() {
        match anim {
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                obj.insert("duration".to_string(), json!(t.duration));
                obj.insert("easing".to_string(), t.easing.to_value());
                obj.insert("from".to_string(), json!(t.from));
                obj.insert("to".to_string(), json!(t.to));
                if let Some(p) = &t.preset {
                    obj.insert("preset".to_string(), json!(p));
                }
                if let Some(keys) = &t.keys {
                    obj.insert("keys".to_string(), json!(keys));
                }
            }
            Animation::Effect(e) => {
                obj.insert("effect".to_string(), json!(e.effect));
                obj.insert("duration".to_string(), json!(e.duration));
                obj.insert("to".to_string(), json!(e.to));
                if let Some(code) = &e.code {
                    // The pieces of code it uses are read once, with inspect {targets:["code"]}.
                    obj.insert("program".to_string(), json!(kino_program::own_code(code)));
                    obj.insert("inputs".to_string(), json!(e.inputs));
                    if !e.models.is_empty() {
                        obj.insert("models".to_string(), json!(e.models));
                    }
                    if !e.data.is_empty() {
                        obj.insert("data".to_string(), json!(e.data));
                    }
                }
            }
            Animation::Counter(c) => {
                obj.insert("duration".to_string(), json!(c.duration));
                obj.insert("from".to_string(), json!(c.from));
                obj.insert("to".to_string(), json!(c.to));
            }
            Animation::ChangeText(ct) => {
                obj.insert("text".to_string(), json!(ct.text));
            }
            Animation::Composed(g) => {
                obj.insert("children".to_string(), json!(g.animations.len()));
            }
            Animation::Hide(_) | Animation::Show(_) => {}
        }
    }
    base
}

/// The most animations the text answer lists; the data has them all.
const ANIMATIONS_LISTED: usize = 12;

/// With more targets than this, the text answer only counts each layer's animations.
const LAYERS_IN_FULL: usize = 3;

/// A layer's animations in words, one a line: code, name, kind and when they run.
fn animation_list(layer: &Layer, codes: &kino_store::AgentCodes, values: bool) -> String {
    let all = &layer.animations;
    if all.is_empty() {
        return "no animations".to_string();
    }
    let round = |seconds: f64| (seconds * 100.0).round() / 100.0;
    let mut text = format!(
        "{} animation{}:",
        all.len(),
        if all.len() == 1 { "" } else { "s" }
    );
    for anim in all.iter().take(ANIMATIONS_LISTED) {
        let kind = match anim {
            Animation::Effect(e) => e.effect.as_str(),
            _ => anim.kind_str(),
        };
        let (start, end) = (round(anim.start()), round(crate::layer_span::end_of(anim)));
        text.push_str(&format!(
            "\n  {} {} ({kind}) {}{}{}",
            code_of(anim.id(), codes).unwrap_or(anim.id()),
            anim.name(),
            if end > start {
                format!("{start}-{end} s")
            } else {
                format!("at {start} s")
            },
            if anim.is_enabled() { "" } else { ", off" },
            if values {
                animation_values(anim, false)
            } else {
                String::new()
            }
        ));
    }
    if all.len() > ANIMATIONS_LISTED {
        text.push_str(&format!("\n  +{} more", all.len() - ANIMATIONS_LISTED));
    }
    text
}

fn layer_summary(layer: &Layer, codes: &kino_store::AgentCodes) -> Value {
    let code = code_of(&layer.id, codes).unwrap_or(&layer.id);
    let anims: Vec<Value> = animation_tree_entries(&layer.animations, false, true)
        .unwrap_or_default()
        .iter()
        .map(|entry| animation_summary(&entry.stored, codes))
        .collect();
    let effects: Vec<Value> = anims
        .iter()
        .filter(|a| a.get("kind").and_then(Value::as_str) == Some("effect"))
        .cloned()
        .collect();

    let mut out = json!({
        "id": layer.id,
        "code": code,
        "name": layer.name,
        "type": layer.layer_type.as_str(),
        "parentId": layer.parent_id,
        "visible": layer.visible,
        "locked": layer.locked,
        "x": layer.x,
        "y": layer.y,
        "width": layer.width,
        "height": layer.height,
        "rotation": layer.rotation,
        "scaleX": layer.scale_x,
        "scaleY": layer.scale_y,
        "opacity": layer.opacity,
        "fill": layer.fill,
        "fillEnabled": layer.fill_enabled,
        "stroke": layer.stroke,
        "strokeWidth": layer.stroke_width,
        "blendMode": layer.blend_mode,
        "blur": layer.blur,
        "animations": anims,
    });

    if let Some(obj) = out.as_object_mut() {
        if !effects.is_empty() {
            obj.insert("effects".to_string(), Value::Array(effects));
        }
        if layer.layer_type == LayerType::Text || !layer.text.is_empty() {
            obj.insert(
                "typography".to_string(),
                json!({
                    "text": layer.text,
                    "fontFamily": layer.font_family,
                    "fontSize": layer.font_size,
                    "fontWeight": layer.font_weight,
                    "lineHeight": layer.line_height,
                    "letterSpacing": layer.letter_spacing,
                    "textAlign": layer.text_align,
                }),
            );
        }
        if matches!(
            layer.layer_type,
            LayerType::Image | LayerType::Video | LayerType::Audio
        ) || !layer.src.is_empty()
        {
            obj.insert(
                "media".to_string(),
                json!({
                    "src": layer.src,
                    "mediaStart": layer.media_start,
                    "mediaDuration": layer.media_duration,
                    "mediaOffset": layer.media_offset,
                    "volume": layer.volume,
                    "speed": layer.media_speed,
                }),
            );
        }
    }
    out
}

fn select_scene<'a>(
    doc: &'a Document,
    resolver: &RefResolver,
    requested: Option<&str>,
) -> Result<&'a Scene, AgentError> {
    if let Some(req) = requested.filter(|s| !s.trim().is_empty()) {
        let id = resolver
            .resolve(req, RefKind::Scene)
            .map_err(|e| AgentError::NotFound(e.message))?;
        return doc
            .scenes
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| AgentError::NotFound(format!("Scene \"{req}\" not found.")));
    }
    doc.scenes
        .first()
        .ok_or_else(|| AgentError::NotFound("Project has no scenes.".to_string()))
}

fn project_fields(detail: Value, fields: Option<&[String]>) -> Value {
    let Some(wanted) = fields.filter(|f| !f.is_empty()) else {
        return detail;
    };
    let Some(obj) = detail.as_object() else {
        return detail;
    };
    let mut out = serde_json::Map::new();
    for keep in ["id", "code", "name", "type"] {
        if let Some(v) = obj.get(keep) {
            out.insert(keep.to_string(), v.clone());
        }
    }
    for field in wanted {
        if let Some(v) = obj.get(field) {
            out.insert(field.clone(), v.clone());
        } else if let Some(typo) = obj.get("typography").and_then(Value::as_object)
            && let Some(v) = typo.get(field)
        {
            out.insert(field.clone(), v.clone());
        } else if let Some(media) = obj.get("media").and_then(Value::as_object)
            && let Some(v) = media.get(field)
        {
            out.insert(field.clone(), v.clone());
        }
    }
    Value::Object(out)
}

fn extract_string_list(val: Option<&Value>) -> Option<Vec<String>> {
    match val? {
        Value::Array(arr) => {
            let items: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if items.is_empty() { None } else { Some(items) }
        }
        Value::String(s) => {
            let items: Vec<String> = s
                .split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
            if items.is_empty() { None } else { Some(items) }
        }
        _ => None,
    }
}

/// What the named targets matched, described.
struct Described {
    lines: Vec<String>,
    layers: Vec<Value>,
    animations: Vec<Value>,
    count: usize,
    matched: usize,
}

/// Finds the targets (globs, selectors, then a layer, animation or scene by name or code) and
/// describes them (`inspectTargets`): the first MAX_INSPECT matches and anything named by name;
/// the rest are named in one line. An unknown name is refused with the closest names.
fn describe_targets(
    doc: &Document,
    resolver: &RefResolver,
    codes: &kino_store::AgentCodes,
    targets: &[String],
    at_time: Option<f64>,
    fields: Option<&[String]>,
) -> Result<Described, AgentError> {
    // Each match once, in the order found; a match also named by name counts as named.
    type Seen = std::collections::HashMap<(bool, String), usize>;
    fn add<'a>(
        item: Picked<'a>,
        by_name: bool,
        picked: &mut Vec<(Picked<'a>, bool)>,
        seen: &mut Seen,
    ) {
        let key = (matches!(item, Picked::Layer(..)), item.id().to_string());
        match seen.get(&key) {
            Some(&at) => picked[at].1 |= by_name,
            None => {
                seen.insert(key, picked.len());
                picked.push((item, by_name));
            }
        }
    }
    let mut picked: Vec<(Picked<'_>, bool)> = Vec::new();
    let mut seen = Seen::new();
    for raw in targets {
        let target = raw.trim();
        if let Some(found) = inspect_lists::glob_matches(doc, target) {
            for item in found {
                add(item, false, &mut picked, &mut seen);
            }
            continue;
        }
        if let Some(found) = inspect_lists::selector_matches(doc, resolver, target)? {
            for item in found {
                add(item, false, &mut picked, &mut seen);
            }
            continue;
        }
        let name = target.strip_prefix('#').unwrap_or(target);
        if let Ok(layer_id) = resolver.resolve(name, RefKind::Layer)
            && let Some((scene, layer)) = doc
                .scenes
                .iter()
                .find_map(|s| s.layers.iter().find(|l| l.id == layer_id).map(|l| (s, l)))
        {
            add(Picked::Layer(scene, layer), true, &mut picked, &mut seen);
            continue;
        }
        if let Ok(anim_id) = resolver.resolve(name, RefKind::Animation) {
            let found = doc.scenes.iter().find_map(|scene| {
                scene.layers.iter().find_map(|layer| {
                    animation_tree_entries(&layer.animations, false, true)
                        .ok()?
                        .into_iter()
                        .find(|e| e.stored.id() == anim_id)
                        .map(|e| Picked::Animation(layer, Box::new(e.stored)))
                })
            });
            if let Some(item) = found {
                add(item, true, &mut picked, &mut seen);
                continue;
            }
        }
        if let Ok(scene_id) = resolver.resolve(name, RefKind::Scene)
            && let Some(scene) = doc.scenes.iter().find(|s| s.id == scene_id)
        {
            for layer in &scene.layers {
                add(Picked::Layer(scene, layer), false, &mut picked, &mut seen);
            }
            continue;
        }
        return Err(inspect_lists::unknown_name(resolver, name));
    }

    let mut out = Described {
        lines: Vec::new(),
        layers: Vec::new(),
        animations: Vec::new(),
        count: 0,
        matched: picked.len(),
    };
    let mut evaluated: std::collections::HashMap<String, Scene> = Default::default();
    // The first MAX_INSPECT matches are always described. A target the agent named itself is
    // described past that too, while the answer stays under INSPECT_CHARS; the rest are named.
    let mut left: Vec<(String, bool)> = Vec::new();
    let mut size = 0;
    let full = picked.len() <= LAYERS_IN_FULL;
    for (index, (item, by_name)) in picked.iter().enumerate() {
        let code = code_of(item.id(), codes).unwrap_or(item.id()).to_string();
        if index >= MAX_INSPECT && (!by_name || size >= inspect_lists::INSPECT_CHARS) {
            left.push((ref_name(item.id(), codes), *by_name));
            continue;
        }
        match item {
            Picked::Layer(scene, stored) => {
                let layer = match at_time {
                    Some(t) => {
                        if !evaluated.contains_key(&scene.id) {
                            let frame = evaluate_scene(scene, t).map_err(|e| {
                                AgentError::Internal(format!("Evaluation failed at {t}s: {e}"))
                            })?;
                            evaluated.insert(scene.id.clone(), frame);
                        }
                        evaluated[&scene.id]
                            .layers
                            .iter()
                            .find(|l| l.id == stored.id)
                            .unwrap_or(stored)
                    }
                    None => stored,
                };
                out.lines.push(format!(
                    "  {code} {} '{}' ({:.0},{:.0} {:.0}x{:.0} op={:.2}) {}{}",
                    layer.layer_type.as_str(),
                    layer.name,
                    layer.x,
                    layer.y,
                    layer.width,
                    layer.height,
                    layer.opacity,
                    if full && fields.is_none() {
                        animation_list(stored, codes, true)
                    } else {
                        format!("anims={}", stored.animations.len())
                    },
                    if full || fields.is_some() {
                        layer_values(layer, fields)
                    } else {
                        String::new()
                    }
                ));
                out.layers
                    .push(project_fields(layer_summary(layer, codes), fields));
            }
            Picked::Animation(layer, anim) => {
                out.lines.push(format!(
                    "  {code} {} ({}) on '{}' start={:.2}s end={:.2}s{}",
                    anim.kind_str(),
                    anim.name(),
                    layer.name,
                    anim.start(),
                    crate::layer_span::end_of(anim),
                    if full {
                        animation_values(anim, true)
                    } else {
                        String::new()
                    }
                ));
                out.animations.push(animation_summary(anim, codes));
            }
        }
        size += out.lines.last().map_or(0, |line| line.chars().count());
        out.count += 1;
    }
    if !left.is_empty() {
        out.lines
            .push(inspect_lists::more_matched_line(&left, fields.is_some()));
    }
    if picked.is_empty() {
        out.lines.push("Nothing matched.".into());
    }
    out.lines.insert(
        0,
        format!(
            "inspect {} target(s): {} layer(s), {} animation(s)",
            targets.len(),
            out.layers.len(),
            out.animations.len()
        ),
    );
    Ok(out)
}

/// How much code one answer shows.
const CODE_SHOWN: usize = 16_000;

/// The names of the shared pieces of code (or the one `wanted`), and each with its text and the
/// layers that use it.
fn shared_code(doc: &Document, wanted: &str) -> (Vec<String>, String) {
    let pieces = doc.code_pieces.iter().flatten();
    let (mut names, mut lines, mut shown) = (Vec::new(), Vec::new(), 0);
    for (name, text) in pieces.filter(|(name, _)| wanted.is_empty() || *name == wanted) {
        let on = match kino_ops::users(doc, name)[..] {
            [] => "used by no program yet".to_string(),
            ref on => format!("used on {}", on.join(", ")),
        };
        shown += text.len();
        lines.push(if names.is_empty() || shown <= CODE_SHOWN {
            format!("{name} ({on}):\n{text}")
        } else {
            format!("{name} ({on}): inspect {{targets:[\"code:{name}\"]}} shows its text")
        });
        names.push(name.clone());
    }
    if names.is_empty() {
        lines.push(format!(
            "no shared code{}; set_code {{name, code}} saves a piece",
            if wanted.is_empty() {
                String::new()
            } else {
                format!(" named {wanted}")
            }
        ));
    }
    (names, lines.join("\n"))
}

/// Every key `inspect` reads, and the two the `kino` command adds to a call.
const KEYS: [&str; 21] = [
    "targets",
    "target",
    "layers",
    "layer",
    "layerId",
    "speech",
    "fields",
    "at",
    "time",
    "scene",
    "sceneId",
    "section",
    "kind",
    "what",
    "limit",
    "project",
    "projectId",
    "why",
    "next",
    "client",
    "by",
];

/// Execute the `inspect` verb (strictly read-only on `store.json`), and name the keys of the call
/// that it does not have.
pub async fn handle_inspect(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let mut answer = inspect(svc, input, caller).await?;
    let given = input.as_object().into_iter().flatten().map(|(key, _)| key);
    let unknown: Vec<&str> = given
        .map(String::as_str)
        .filter(|key| !KEYS.contains(key))
        .collect();
    if !unknown.is_empty() {
        let line = format!(
            "inspect has no {}: it takes targets:[names or codes], fields, at, scene, project.",
            unknown.join(", ")
        );
        answer.text = format!("{}\n{line}", answer.text);
        if let Some(data) = answer.data.as_object_mut() {
            data.insert("unknownKeys".to_string(), json!(unknown));
        }
    }
    Ok(answer)
}

async fn inspect(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = resolve_project_id(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;

    let doc = &entry.document;
    let state = svc.agent_state().read(&project_id).await?;
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let mut resolver = RefResolver::new(doc, &codes);
    let in_scene = (input.get("scene").or_else(|| input.get("sceneId"))).and_then(Value::as_str);
    let in_scene = in_scene.and_then(|raw| resolver.resolve(raw, RefKind::Scene).ok());
    resolver.look_in(in_scene);
    let requested_fields = extract_string_list(input.get("fields"));

    let at_time = input
        .get("at")
        .or_else(|| input.get("time"))
        .and_then(Value::as_f64);
    let section = input
        .get("section")
        .or_else(|| input.get("kind"))
        .or_else(|| input.get("what"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());

    // 1. Inspect short-code reference table explicitly.
    if section.as_deref() == Some("refs") || section.as_deref() == Some("codes") {
        let mut lines = vec![format!("refs for {} (rev {}):", doc.id, entry.revision)];
        for (id, code) in &codes.by_id {
            lines.push(format!("  {code} -> {id}"));
        }
        return Ok(ToolResponse::ok(
            json!({
                "project": doc.id,
                "rev": entry.revision,
                "codes": codes.by_id,
            }),
            lines.join("\n"),
        ));
    }

    // 1b. "code": the pieces of code programs share, or one of them with "code:ink".
    let given = inspect_lists::given_targets(input);
    if let Some([target]) = given.as_deref()
        && let Some(one) = target.strip_prefix("code")
        && (one.is_empty() || one.starts_with(':'))
        && resolver.resolve(target, RefKind::Layer).is_err()
    {
        let (names, text) = shared_code(doc, one.trim_start_matches(':'));
        return Ok(ToolResponse::ok(
            json!({ "project": doc.id, "rev": entry.revision, "code": names }),
            format!("rev {}\n{text}", entry.revision),
        ));
    }

    // 1c. Targets (`targets`, `target`, `layers`, a `layer` list, `speech`): names, codes,
    // selectors and globs, `cues[...]`, `speech:<layer>[...]` and `cuts` (inspect_lists.rs).
    // One scene alone is the scene inspector below.
    let mut single_scene: Option<String> = None;
    if let Some(targets) = &given {
        if targets.is_empty() {
            return Err(AgentError::InvalidInput(inspect_lists::NO_TARGETS.into()));
        }
        let speech: Vec<String> = targets
            .iter()
            .filter(|t| inspect_lists::speech_target(t).is_some())
            .cloned()
            .collect();
        // "cuts" and "cuts[from=60]": each cut in the video with the words around it (cut_list.rs).
        // Next to speech it is a name like any other (as in the original).
        if speech.is_empty()
            && let Some(from) = targets
                .iter()
                .find_map(|t| crate::cut_list::cut_target_from(t))
        {
            if targets.len() > 1 {
                return Err(AgentError::InvalidInput(
                    "cuts is inspected on its own: inspect {targets:[\"cuts\"]}.".into(),
                ));
            }
            let list = crate::cut_list::cut_list_for(svc, doc, &codes, state.brief.as_ref(), from)?;
            let mut data = json!({ "project": doc.id, "rev": entry.revision, "cuts": list.count });
            if list.shown < list.count {
                data["shown"] = json!(list.shown);
            }
            return Ok(ToolResponse::ok(
                data,
                format!("rev {}\n{}", entry.revision, list.text),
            ));
        }
        // Next to speech, a cue target is a name like any other (as in the original).
        let cues: Vec<&String> = if speech.is_empty() {
            targets
                .iter()
                .filter(|t| inspect_lists::is_cue_target(t))
                .collect()
        } else {
            Vec::new()
        };
        let rest: Vec<String> = targets
            .iter()
            .filter(|t| !speech.contains(t) && !cues.contains(t))
            .cloned()
            .collect();
        if speech.is_empty()
            && cues.is_empty()
            && rest.len() == 1
            && resolver.resolve(&rest[0], RefKind::Scene).is_ok()
        {
            single_scene = Some(rest[0].clone());
        } else {
            let mut texts = vec![format!("rev {}", entry.revision)];
            let mut data = json!({ "project": doc.id, "rev": entry.revision });
            if !speech.is_empty() {
                let (lists, words, left) =
                    inspect_lists::speech_lists(svc, doc, &resolver, state.brief.as_ref(), &speech)
                        .await?;
                texts.extend(lists);
                data["words"] = json!(words);
                if !left.is_empty() {
                    data["notShown"] = json!(left);
                }
            }
            if !cues.is_empty() {
                let (text, count, shown) =
                    inspect_lists::cue_list_text(doc, &cues).map_err(AgentError::InvalidInput)?;
                texts.push(text);
                data["cues"] = json!(count);
                if shown < count {
                    data["shown"] = json!(shown);
                }
            }
            if !rest.is_empty() {
                let found = describe_targets(
                    doc,
                    &resolver,
                    &codes,
                    &rest,
                    at_time,
                    requested_fields.as_deref(),
                )?;
                texts.extend(found.lines);
                data["count"] = json!(found.count);
                data["matched"] = json!(found.matched);
                data["targets"] = json!(rest);
                data["fields"] = json!(requested_fields);
                data["layers"] = Value::Array(found.layers);
                data["animations"] = Value::Array(found.animations);
            }
            return Ok(ToolResponse::ok(data, texts.join("\n")));
        }
    }

    // 2. Inspect a specific layer (optionally evaluated at `at=t`).
    if let Some(layer_ref) = input
        .get("layer")
        .or_else(|| input.get("layerId"))
        .and_then(Value::as_str)
    {
        let layer_id = resolver
            .resolve(layer_ref, RefKind::Layer)
            .map_err(|e| AgentError::NotFound(e.message))?;
        let scene_id = resolver.scene_of_layer(&layer_id).ok_or_else(|| {
            AgentError::NotFound(format!("Scene for layer \"{layer_ref}\" not found."))
        })?;
        let scene = doc
            .scenes
            .iter()
            .find(|s| s.id == scene_id)
            .ok_or_else(|| AgentError::NotFound(format!("Scene \"{scene_id}\" not found.")))?;

        let evaluated_scene = match at_time {
            Some(t) => Some(
                evaluate_scene(scene, t)
                    .map_err(|e| AgentError::Internal(format!("Evaluation failed at {t}s: {e}")))?,
            ),
            None => None,
        };
        let active_scene = evaluated_scene.as_ref().unwrap_or(scene);
        let layer = active_scene
            .layers
            .iter()
            .find(|l| l.id == layer_id)
            .ok_or_else(|| AgentError::NotFound(format!("Layer \"{layer_ref}\" not found.")))?;

        let detail = project_fields(layer_summary(layer, &codes), requested_fields.as_deref());
        let code = code_of(&layer.id, &codes).unwrap_or(&layer.id);
        let at_tag = at_time.map(|t| format!(" @ {t:.2}s")).unwrap_or_default();
        let text = format!(
            "{code} ({}) '{}'{} | pos ({:.1}, {:.1}) size {:.1}x{:.1} opacity {:.2} rot {:.1}deg | {}{}",
            layer.layer_type.as_str(),
            layer.name,
            at_tag,
            layer.x,
            layer.y,
            layer.width,
            layer.height,
            layer.opacity,
            layer.rotation,
            animation_list(
                scene
                    .layers
                    .iter()
                    .find(|l| l.id == layer_id)
                    .unwrap_or(layer),
                &codes,
                true,
            ),
            layer_values(layer, requested_fields.as_deref()),
        );
        return Ok(ToolResponse::ok(
            json!({
                "project": doc.id,
                "rev": entry.revision,
                "sceneId": scene.id,
                "at": at_time,
                "layer": detail,
            }),
            text,
        ));
    }

    // 3. Inspect a scene (with optional `section` filter and optional `at=t` evaluation).
    let scene_target_from_targets = single_scene;
    let scene = select_scene(
        doc,
        &resolver,
        input
            .get("scene")
            .or_else(|| input.get("sceneId"))
            .and_then(Value::as_str)
            .or(scene_target_from_targets.as_deref()),
    )?;
    let evaluated = match at_time {
        Some(t) => Some(
            evaluate_scene(scene, t)
                .map_err(|e| AgentError::Internal(format!("Evaluation failed at {t}s: {e}")))?,
        ),
        None => None,
    };
    let target_scene = evaluated.as_ref().unwrap_or(scene);
    let scene_code = code_of(&scene.id, &codes).unwrap_or(&scene.id);

    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(40)
        .clamp(1, 200) as usize;

    let filtered_layers: Vec<&Layer> = match section.as_deref() {
        Some("text") => target_scene
            .layers
            .iter()
            .filter(|l| l.layer_type == LayerType::Text)
            .collect(),
        Some("audio") => target_scene
            .layers
            .iter()
            .filter(|l| matches!(l.layer_type, LayerType::Audio | LayerType::Video))
            .collect(),
        Some("effects") => target_scene
            .layers
            .iter()
            .filter(|l| {
                l.blur > 0.0
                    || l.shadow.is_some()
                    || l.animations
                        .iter()
                        .any(|a| matches!(a, Animation::Effect(_)))
            })
            .collect(),
        Some("keyframes") | Some("animations") => target_scene
            .layers
            .iter()
            .filter(|l| !l.animations.is_empty())
            .collect(),
        _ => target_scene.layers.iter().collect(),
    };

    let layer_values: Vec<Value> = filtered_layers
        .iter()
        .take(limit)
        .map(|l| project_fields(layer_summary(l, &codes), requested_fields.as_deref()))
        .collect();

    let scenes_overview: Vec<Value> = doc
        .scenes
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "code": code_of(&s.id, &codes).unwrap_or(&s.id),
                "name": s.name,
                "width": s.width,
                "height": s.height,
                "duration": s.duration,
                "layers": s.layers.len(),
                "isComponent": s.is_component,
            })
        })
        .collect();

    let at_label = at_time
        .map(|t| format!(" evaluated @ {t:.2}s"))
        .unwrap_or_default();
    let section_label = section
        .as_deref()
        .map(|s| format!(" [{s}]"))
        .unwrap_or_default();

    let mut lines = vec![format!(
        "inspect {scene_code} '{}' ({}x{}, {:.2}s){at_label}{section_label}: {} layer(s)",
        scene.name,
        scene.width.round() as i64,
        scene.height.round() as i64,
        scene.duration,
        filtered_layers.len()
    )];
    for layer in filtered_layers.iter().take(limit) {
        let code = code_of(&layer.id, &codes).unwrap_or(&layer.id);
        let extra = if layer.layer_type == LayerType::Text {
            let preview: String = layer.text.chars().take(32).collect();
            format!(
                " text=\"{preview}\" {}px {}",
                layer.font_size.round() as i64,
                layer.font_family
            )
        } else if !layer.src.is_empty() {
            format!(" src={} vol={:.2}", layer.src, layer.volume)
        } else {
            String::new()
        };
        lines.push(format!(
            "  {code} {} '{}' ({:.0},{:.0} {:.0}x{:.0} op={:.2} anims={}){extra}",
            layer.layer_type.as_str(),
            layer.name,
            layer.x,
            layer.y,
            layer.width,
            layer.height,
            layer.opacity,
            layer.animations.len()
        ));
    }

    let data = json!({
        "project": doc.id,
        "rev": entry.revision,
        "scene": {
            "id": scene.id,
            "code": scene_code,
            "name": scene.name,
            "width": scene.width,
            "height": scene.height,
            "duration": scene.duration,
            "background": target_scene.background,
            "backgroundEnabled": target_scene.background_enabled,
        },
        "at": at_time,
        "section": section,
        "layers": layer_values,
        "totalLayers": filtered_layers.len(),
        "scenes": scenes_overview,
        "cues": doc.cues,
        "waivers": doc.check_waivers,
    });

    Ok(ToolResponse::ok(data, lines.join("\n")))
}
