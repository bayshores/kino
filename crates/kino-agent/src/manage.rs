//! `project {action:"manage", options:{resource, action, ...}}`: workspace actions that are not
//! document edits. Folders, the project list, Trash, comments,
//! saved easings and text effects, and media credits.

use kino_render_gpu::ffmpeg_pipe::{RenderCredit, clean_render_credits};
use kino_store::{
    CommentActor, CommentPatch, MediaRecord, NewCommentInput, SaveEasingInput, SaveTextEffectInput,
    comment_list_text,
};
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::approvals::{approval_for, ask};
use crate::publish::sources_of;
use crate::refs::{RefKind, RefResolver, assign_codes};
use crate::types::{AgentError, CallerContext, ToolResponse, ToolVerb};

/// A field an update may leave alone (None), clear (Some(None)) or set.
type Clearable = Option<Option<String>>;

const RESOURCES: &str = "projects, templates, folders, trash, comments, shares, easings, effects, pieces, document, csv, media, exports";

fn bad(message: impl Into<String>) -> AgentError {
    AgentError::InvalidInput(message.into())
}

fn text(options: &Value, key: &str) -> Option<String> {
    options
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn need(options: &Value, key: &str, action: &str) -> Result<String, AgentError> {
    text(options, key).ok_or_else(|| bad(format!("{action} needs {key}.")))
}

/// The item whose id is `value`, or the only one with that name (reach-operations namedItem).
fn named<'a, T>(
    items: &'a [T],
    value: &str,
    label: &str,
    id: impl Fn(&T) -> &str,
    name: impl Fn(&T) -> Option<&str>,
) -> Result<&'a T, AgentError> {
    if let Some(found) = items.iter().find(|item| id(item) == value) {
        return Ok(found);
    }
    let matches: Vec<&T> = items
        .iter()
        .filter(|item| name(item) == Some(value))
        .collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => Err(AgentError::NotFound(format!("No {label} \"{value}\"."))),
        _ => Err(bad(format!("Ambiguous {label} \"{value}\"; use its ID."))),
    }
}

fn answer(data: impl serde::Serialize, words: String) -> Result<ToolResponse, AgentError> {
    let data = serde_json::to_value(data).map_err(|e| AgentError::Internal(e.to_string()))?;
    Ok(ToolResponse::ok(data, words))
}

/// A project is deleted by `archive`. Only an id the call names is filled in, never the open one.
fn delete_is_archive(input: &Value) -> ToolResponse {
    let id = text(&input["options"], "id").or_else(|| text(input, "id"));
    let call = json!({ "action": "archive", "id": id.as_deref().unwrap_or("<id>") });
    ToolResponse::error(
        "bad_input",
        "A project is deleted with project archive: it moves to the trash and can be restored.",
    )
    .with_next(format!("project {call}"))
}

/// Runs one workspace action. `project` is the project the call names or the open one.
pub async fn manage(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
    project: Option<String>,
) -> Result<ToolResponse, AgentError> {
    let empty = json!({});
    let options = input.get("options").unwrap_or(&empty);
    let resource = text(options, "resource").ok_or_else(|| {
        bad(format!(
            "manage needs options:{{resource, action}}; resources: {RESOURCES}."
        ))
    })?;
    let action = text(options, "action").unwrap_or_else(|| "list".to_string());
    let need_project = || {
        project
            .clone()
            .ok_or_else(|| bad("Choose a project with id or open one first."))
    };
    let store = svc.store();
    match (resource.as_str(), action.as_str()) {
        ("projects", "list") => {
            let offset = options.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let limit = options.get("limit").and_then(Value::as_u64).unwrap_or(30);
            if !(1..=100).contains(&limit) {
                return Err(bad("offset must be nonnegative; limit must be 1 to 100."));
            }
            let search = text(options, "search").map(|s| s.to_lowercase());
            let folder = options.get("folderId");
            let all: Vec<_> = store
                .list_projects()
                .await?
                .into_iter()
                .filter(|p| {
                    search
                        .as_ref()
                        .is_none_or(|s| p.name.to_lowercase().contains(s))
                })
                .filter(|p| match folder {
                    None => true,
                    Some(Value::Null) => p.folder_id.is_none(),
                    Some(f) => p.folder_id.as_deref() == f.as_str(),
                })
                .collect();
            let total = all.len();
            let end = (offset + limit as usize).min(total);
            let page = all.get(offset.min(total)..end).unwrap_or_default();
            let next = (end < total).then_some(end);
            let words = format!("{} of {total} projects.", page.len());
            answer(
                json!({ "projects": page, "total": total, "next": next }),
                words,
            )
        }
        ("folders", "list") => {
            let folders = store.list_folders().await?;
            let words = format!("{} folders.", folders.len());
            answer(json!({ "folders": folders }), words)
        }
        ("folders", "create") => {
            let made = store
                .create_folder(&need(options, "name", "create")?)
                .await?;
            let words = format!("Folder \"{}\" made ({}).", made.name, made.id);
            answer(made, words)
        }
        ("folders", "rename") => {
            let id = need(options, "id", "rename")?;
            let made = store
                .rename_folder(&id, &need(options, "name", "rename")?)
                .await?;
            let words = format!("Folder {} is now \"{}\".", made.id, made.name);
            answer(made, words)
        }
        ("folders", "delete") => {
            let id = need(options, "id", "delete")?;
            let folder = store.list_folders().await?.into_iter().find(|f| f.id == id);
            let all = store.list_projects().await?;
            let inside: Vec<_> = all
                .iter()
                .filter(|p| p.folder_id.as_deref() == Some(id.as_str()))
                .collect();
            if let Some(folder) = folder.filter(|_| !inside.is_empty()) {
                let mut names: Vec<String> = inside
                    .iter()
                    .take(5)
                    .map(|p| format!("{} ('{}')", p.id, p.name))
                    .collect();
                if inside.len() > 5 {
                    names.push(format!("and {} more", inside.len() - 5));
                }
                let summary = format!(
                    "archiving {} project(s) by deleting folder '{}': {}",
                    inside.len(),
                    folder.name,
                    names.join(", ")
                );
                let targets = inside.iter().map(|p| p.id.clone()).collect();
                // The answer goes to the open project's inbox while it is still there.
                let shown = project
                    .clone()
                    .filter(|open| all.iter().any(|p| &p.id == open))
                    .or_else(|| inside.first().map(|p| p.id.clone()));
                let video_names: Vec<&str> = inside.iter().map(|p| p.name.as_str()).collect();
                let asks = vec![ask("delete-project", summary, Some(targets)).with_facts(
                    json!({ "videoNames": video_names, "forever": false, "folder": folder.name }),
                )];
                if let Some(waiting) = approval_for(
                    svc,
                    caller,
                    asks,
                    shown.as_deref(),
                    ToolVerb::Project,
                    input,
                    None,
                )
                .await?
                {
                    return Ok(waiting);
                }
            }
            let gone = store.delete_folder(&id).await?;
            let words = format!(
                "Folder {} deleted; {} of its projects moved to Trash.",
                gone.id,
                gone.trashed_project_ids.len()
            );
            answer(
                json!({ "id": gone.id, "trashedProjectIds": gone.trashed_project_ids }),
                words,
            )
        }
        ("folders", "move") => {
            let id = need_project()?;
            let folder = text(options, "folderId");
            let moved = store.move_project(&id, folder.as_deref()).await?;
            let words = match &moved.folder_id {
                Some(f) => format!("{id} moved to folder {f}."),
                None => format!("{id} moved out of its folder."),
            };
            answer(json!({ "id": id, "folderId": moved.folder_id }), words)
        }
        ("trash", "list") => {
            let projects = store.list_trashed_projects().await?;
            let words = format!("{} projects in Trash.", projects.len());
            answer(json!({ "projects": projects }), words)
        }
        ("trash", "restore") => {
            let back = store
                .restore_project(&need(options, "id", "restore")?)
                .await?;
            let words = format!("{} restored from Trash.", back.document.id);
            answer(
                json!({ "id": back.document.id, "name": back.document.name, "revision": back.revision }),
                words,
            )
        }
        ("trash", "delete") => {
            let id = need(options, "id", "delete")?;
            if options.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err(bad(
                    "Deleting forever cannot be undone: send confirm:true with the id.",
                ));
            }
            let trashed = store.list_trashed_projects().await?;
            let video_names: Vec<&str> = (trashed.iter())
                .filter(|video| video.id == id)
                .map(|video| video.name.as_str())
                .collect();
            let asks = vec![
                ask("delete-project", format!("deleting {id} forever"), None)
                    .with_facts(json!({ "videoNames": video_names, "forever": true })),
            ];
            if let Some(waiting) =
                approval_for(svc, caller, asks, Some(&id), ToolVerb::Project, input, None).await?
            {
                return Ok(waiting);
            }
            let (gone, freed) = svc.delete_project_forever(&id).await?;
            svc.emit_event(json!({ "type": "lifecycle", "projectId": gone, "state": "deleted" }));
            answer(
                json!({ "deleted": true, "id": gone, "deletedMediaIds": freed }),
                format!(
                    "{gone} deleted forever; {} media files no other project uses went with it.",
                    freed.len()
                ),
            )
        }
        ("shares", "list") => {
            let grants = svc.shares().list(&need_project()?).await?;
            let words = format!(
                "{} share links (their secrets stay in the app).",
                grants.len()
            );
            answer(json!({ "shares": grants }), words)
        }
        ("shares", "create") => {
            let mut share = json!({ "action": "share", "id": need_project()?, "role": options.get("role").cloned().unwrap_or(json!("view")) });
            if let Some(label) = text(options, "label") {
                share["name"] = json!(label);
            }
            crate::project::action_share(svc, &share, caller).await
        }
        ("shares", "revoke") => {
            let gone = svc
                .shares()
                .revoke(&need_project()?, &need(options, "id", "revoke")?)
                .await?;
            let words = format!("Share link {} revoked.", gone.id);
            answer(gone, words)
        }
        ("comments", _) => comments(svc, options, &action, &need_project()?).await,
        ("easings", "list") => {
            let saved = store.list_easings().await?;
            let words = format!("{} saved easings.", saved.len());
            answer(json!({ "easings": saved }), words)
        }
        ("easings", "save") => {
            let input = SaveEasingInput {
                name: need(options, "name", "save")?,
                easing: options.get("easing").cloned().unwrap_or(Value::Null),
                intensity: options
                    .get("intensity")
                    .and_then(Value::as_u64)
                    .map(|n| n.min(u64::from(u32::MAX)) as u32),
            };
            let saved = store.save_easing(input).await?;
            let words = format!("Easing \"{}\" saved ({}).", saved.name, saved.id);
            answer(saved, words)
        }
        ("effects", "list") => {
            let saved = store.list_text_effects().await?;
            let words = format!("{} saved text effects.", saved.len());
            answer(json!({ "effects": saved }), words)
        }
        ("effects", "save") => {
            let name = need(options, "name", "save")?;
            let input = match text(options, "sourceAnimation") {
                Some(source) => effect_from_animation(svc, &need_project()?, &source, name).await?,
                None => SaveTextEffectInput {
                    name,
                    animation: options.get("animation").cloned().unwrap_or(Value::Null),
                    rest: options.get("rest").cloned().unwrap_or(Value::Null),
                },
            };
            let saved = store.save_text_effect(input).await?;
            let words = format!("Text effect \"{}\" saved ({}).", saved.name, saved.id);
            answer(saved, words)
        }
        ("easings" | "effects", "rename" | "delete") => {
            let value = need(options, "id", &action)?;
            let easings = resource == "easings";
            let id = if easings {
                let all = store.list_easings().await?;
                named(&all, &value, "easing", |e| &e.id, |e| Some(&e.name))?
                    .id
                    .clone()
            } else {
                let all = store.list_text_effects().await?;
                named(&all, &value, "effect", |e| &e.id, |e| Some(&e.name))?
                    .id
                    .clone()
            };
            if action == "delete" {
                let gone = if easings {
                    store.delete_easing(&id).await?
                } else {
                    store.delete_text_effect(&id).await?
                };
                return answer(
                    json!({ "deleted": true, "id": gone }),
                    format!("{gone} deleted."),
                );
            }
            let name = need(options, "name", "rename")?;
            if easings {
                let made = store.rename_easing(&id, &name).await?;
                answer(&made, format!("{} is now \"{}\".", made.id, made.name))
            } else {
                let made = store.rename_text_effect(&id, &name).await?;
                answer(&made, format!("{} is now \"{}\".", made.id, made.name))
            }
        }
        ("media", "list") => {
            let search = text(options, "search").map(|s| s.to_lowercase());
            let media: Vec<MediaRecord> = svc
                .media()
                .read_all_records()?
                .into_iter()
                .filter(|m| {
                    search
                        .as_ref()
                        .is_none_or(|s| m.name.as_deref().unwrap_or("").to_lowercase().contains(s))
                })
                .collect();
            let words = format!("{} media files.", media.len());
            answer(json!({ "media": media }), words)
        }
        ("pieces", _) => crate::pieces::manage(svc, options, &action, project.clone()).await,
        ("templates", _) => crate::manage_files::templates_action(svc, options, &action).await,
        ("document", _) => {
            crate::manage_files::document_action(svc, options, &action, project.clone()).await
        }
        ("csv", _) => crate::manage_files::csv_action(svc, options, &action, project.clone()).await,
        ("exports", _) => {
            // An export's action is start when none is given.
            let action = text(options, "action").unwrap_or_else(|| "start".to_string());
            crate::manage_exports::exports_action(svc, options, &action, &need_project()?, caller)
                .await
        }
        ("media", "original" | "peaks") => {
            crate::manage_files::media_file_action(svc, options, &action).await
        }
        ("media", "credit") => media_credit(svc, options).await,
        ("media", "credits") => media_credits(svc, &need_project()?).await,
        ("projects", "delete" | "remove" | "trash" | "archive") => Ok(delete_is_archive(input)),
        _ => Err(bad(format!(
            "manage has no {resource} {action}. Resources: {RESOURCES} (library {{topic:\"guide\", name:\"workspace\"}})."
        ))),
    }
}

/// Fields preserved on a saved text effect (excluding id, start, name, text, and placement).
const EFFECT_ANIMATION_FIELDS: &[&str] = &[
    "duration",
    "easing",
    "intensity",
    "kind",
    "from",
    "to",
    "unit",
    "stagger",
    "delays",
    "scatter",
    "range",
    "order",
    "orderSeed",
    "anchor",
    "motionPath",
    "shadowChannels",
    "preset",
    "discrete",
    "smoothing",
    "smoothingIntensity",
    "textAnchor",
    "textClip",
    "fromCurrent",
];
const EFFECT_REST_FIELDS: &[&str] = &[
    "x",
    "y",
    "rotation",
    "blur",
    "letterSpacing",
    "lineHeight",
    "scaleX",
    "scaleY",
    "opacity",
];

/// effects save {name, sourceAnimation}: a portable copy of a text layer's animation, found by
/// name or code in the project.
async fn effect_from_animation(
    svc: &AgentService,
    project_id: &str,
    source: &str,
    name: String,
) -> Result<SaveTextEffectInput, AgentError> {
    let entry = svc
        .store()
        .get_project(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let state = svc.agent_state().read(project_id).await?;
    let codes = assign_codes(&state.codes, &entry.document, &Default::default());
    let id = RefResolver::new(&entry.document, &codes)
        .resolve(source, RefKind::Animation)
        .map_err(|e| bad(e.to_string()))?;
    let objects = crate::refs::document_objects(&entry.document);
    let (_, layer, animation, _, _) = objects
        .animations
        .iter()
        .find(|(_, _, animation, _, _)| animation.id() == id)
        .ok_or_else(|| bad(format!("No animation {source} in this project.")))?;
    let layer = layer
        .filter(|layer| layer.layer_type == kino_schema::LayerType::Text)
        .ok_or_else(|| bad("Save a text animation from a text layer."))?;
    let keep = |value: Value, fields: &[&str], numbers: bool| -> Value {
        let Value::Object(map) = value else {
            return json!({});
        };
        Value::Object(
            map.into_iter()
                .filter(|(key, value)| {
                    fields.contains(&key.as_str())
                        && (!numbers || value.as_f64().is_some_and(f64::is_finite))
                })
                .collect(),
        )
    };
    let animation = keep(
        serde_json::to_value(animation).unwrap_or_default(),
        EFFECT_ANIMATION_FIELDS,
        false,
    );
    if !matches!(animation["kind"].as_str(), Some("in" | "out" | "custom")) {
        return Err(bad(
            "A saved text effect must be one timed in, out, or custom animation.",
        ));
    }
    Ok(SaveTextEffectInput {
        name,
        animation,
        rest: keep(
            serde_json::to_value(layer).unwrap_or_default(),
            EFFECT_REST_FIELDS,
            true,
        ),
    })
}

/// comments: list, add, update, resolve, delete. scene and layer go by name or code; a layer brings
/// its scene, and null clears either one in an update.
async fn comments(
    svc: &AgentService,
    options: &Value,
    action: &str,
    project_id: &str,
) -> Result<ToolResponse, AgentError> {
    let store = svc.store();
    let entry = store
        .get_project(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    if action == "list" {
        let words = comment_list_text(&entry.comments, &entry.document);
        return answer(json!({ "comments": entry.comments }), words);
    }
    let state = svc.agent_state().read(project_id).await?;
    let codes = assign_codes(&state.codes, &entry.document, &Default::default());
    let resolver = RefResolver::new(&entry.document, &codes);
    let place = |from: &Value| -> Result<(Clearable, Clearable), AgentError> {
        let mut scene = match from.get("scene") {
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(Some(
                resolver
                    .resolve(s, RefKind::Scene)
                    .map_err(|e| bad(e.to_string()))?,
            )),
            _ => None,
        };
        let layer = match from.get("layer") {
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) => {
                let near = scene
                    .as_ref()
                    .and_then(Option::as_deref)
                    .unwrap_or_default();
                let id = resolver
                    .resolve_near(near, s, RefKind::Layer)
                    .map_err(|e| bad(e.to_string()))?;
                if scene.is_none() {
                    scene = resolver.scene_of_layer(&id).map(|s| Some(s.to_string()));
                }
                Some(Some(id))
            }
            _ => None,
        };
        Ok((scene, layer))
    };
    let number = |from: &Value, key: &str| from.get(key).and_then(Value::as_f64);
    let actor = CommentActor::local_owner();
    let comment = match action {
        "add" => {
            let (scene, layer) = place(options)?;
            let input = NewCommentInput {
                text: need(options, "text", "add")?,
                author: Some(text(options, "author").unwrap_or_else(|| "Agent".to_string())),
                mentions: options.get("mentions").and_then(|m| {
                    m.as_array().map(|list| {
                        list.iter()
                            .filter_map(|v| v.as_str().map(ToString::to_string))
                            .collect()
                    })
                }),
                parent_id: text(options, "parentId"),
                x: number(options, "x"),
                y: number(options, "y"),
                scene_id: scene.flatten().or_else(|| text(options, "sceneId")),
                time: number(options, "time"),
                time_end: number(options, "timeEnd"),
                layer_id: layer.flatten(),
                author_id: None,
            };
            store.add_comment(project_id, &input, &actor).await?
        }
        "update" => {
            let id = need(options, "id", "update")?;
            let patch = options
                .get("patch")
                .filter(|p| p.is_object())
                .ok_or_else(|| bad("update needs patch:{text?, scene?, layer?, time?, ...}."))?;
            let (scene_id, layer_id) = place(patch)?;
            let maybe = |key: &str| {
                patch
                    .get(key)
                    .map(|v| if v.is_null() { None } else { v.as_f64() })
            };
            let input = CommentPatch {
                text: patch
                    .get("text")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                mentions: None,
                resolved: patch.get("resolved").and_then(Value::as_bool),
                x: maybe("x"),
                y: maybe("y"),
                scene_id,
                time: maybe("time"),
                time_end: maybe("timeEnd"),
                layer_id,
            };
            store
                .update_comment(project_id, &id, &input, &actor)
                .await?
        }
        "resolve" => {
            let id = need(options, "id", "resolve")?;
            let resolved = options
                .get("resolved")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            store
                .resolve_comment(project_id, &id, resolved, &actor)
                .await?
        }
        "delete" => {
            let id = need(options, "id", "delete")?;
            let gone = store.delete_comment(project_id, &id, &actor).await?;
            svc.emit_event(json!({ "type": "comments", "projectId": project_id }));
            let words = format!("{} comment(s) deleted.", gone.len());
            return answer(json!({ "deleted": gone }), words);
        }
        other => {
            return Err(bad(format!(
                "comments has list, add, update, resolve and delete, not \"{other}\"."
            )));
        }
    };
    svc.emit_event(json!({ "type": "comments", "projectId": project_id }));
    let words = format!("Comment {}: \"{}\".", comment.id, comment.text);
    answer(comment, words)
}

/// The credit line a file keeps: later fields win, a missing line
/// is written from the title, creator, license and page.
fn credit_from_fields(fields: &Map<String, Value>, was: Option<&Value>) -> Value {
    let clip = |value: &Value, size: usize| -> String {
        let raw = match value {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        let mut out = String::new();
        let mut gap = false;
        for c in raw.chars() {
            if c.is_control() {
                gap = true;
            } else {
                if gap {
                    out.push(' ');
                    gap = false;
                }
                out.push(c);
            }
        }
        out.trim().chars().take(size).collect()
    };
    let mut given = fields.clone();
    for (word, field) in [
        ("maker", "creator"),
        ("author", "creator"),
        ("link", "page"),
    ] {
        if let Some(value) = given.get(word).cloned()
            && !given.contains_key(field)
        {
            given.insert(field.into(), value);
        }
    }
    if let Some(source) = given.get("source").and_then(Value::as_str)
        && !given.contains_key("page")
        && !given.contains_key("url")
        && (source.to_ascii_lowercase().starts_with("http://")
            || source.to_ascii_lowercase().starts_with("https://"))
    {
        given.insert("page".into(), json!(source));
    }
    let mut credit = was.and_then(Value::as_object).cloned().unwrap_or_default();
    for field in ["title", "creator", "license", "licenseUrl"] {
        if let Some(v) = given.get(field) {
            credit.insert(
                field.into(),
                json!(clip(v, if field == "title" { 200 } else { 300 })),
            );
        }
    }
    if let Some(page) = given.get("page").or_else(|| given.get("url")) {
        credit.insert("page".into(), json!(clip(page, 300)));
    }
    let field = |key: &str| {
        credit
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let line = match given.get("line") {
        Some(line) => clip(line, 500),
        None => {
            let mut line = format!(
                "\"{}\"",
                field("title").unwrap_or_else(|| "this file".into())
            );
            if let Some(c) = field("creator") {
                line.push_str(&format!(" by {c}"));
            }
            if let Some(l) = field("license") {
                line.push_str(&format!(", {l}"));
            }
            if let Some(p) = field("page") {
                line.push_str(&format!(" ({p})"));
            }
            line
        }
    };
    credit.insert("line".into(), json!(line));
    credit
        .entry("source")
        .or_insert_with(|| json!("set by hand"));
    Value::Object(credit)
}

/// A credit as a call gives it: {title, maker, license, link}, "own" (made by the person or their
/// agent), or either as the command line's text. None when none was given.
pub(crate) fn given_credit(
    credit: &Value,
    was: Option<&Value>,
) -> Result<Option<Value>, AgentError> {
    let parsed: Option<Value> = credit.as_str().and_then(|s| serde_json::from_str(s).ok());
    match parsed.as_ref().unwrap_or(credit) {
        Value::Null => Ok(None),
        Value::String(word) if ["own", crate::publish::OWN_WORK].contains(&word.trim()) => {
            Ok(Some(own_work()))
        }
        Value::Object(fields)
            if ["title", "maker", "creator", "author", "license", "line"]
                .iter()
                .any(|field| fields.get(*field).is_some_and(Value::is_string)) =>
        {
            Ok(Some(credit_from_fields(fields, was)))
        }
        _ => Err(bad(
            "credit is {title, maker, license, link} for a file somebody else made, or \"own\".",
        )),
    }
}

fn own_work() -> Value {
    json!({ "license": crate::publish::OWN_WORK, "source": "set by hand", "line": "own work" })
}

/// The credit kept for a file, with what a new import of it says laid over it.
pub(crate) fn merged_credit(kept: &Value, given: Option<&Value>) -> Value {
    let Some(given) = given.and_then(Value::as_object) else {
        return kept.clone();
    };
    if given.get("license").and_then(Value::as_str) == Some(crate::publish::OWN_WORK) {
        return Value::Object(given.clone());
    }
    let named = ["title", "creator", "license", "licenseUrl", "page"];
    if !named.iter().any(|key| given.contains_key(*key)) {
        // Only a line of its own.
        let mut credit = kept.as_object().cloned().unwrap_or_default();
        credit.extend(given.iter().map(|(k, v)| (k.clone(), v.clone())));
        return Value::Object(credit);
    }
    let mut fields = given.clone();
    fields.retain(|key, _| named.contains(&key.as_str()));
    let mut credit = kept.clone();
    if let Some(credit) = credit.as_object_mut() {
        credit.remove("line");
    }
    credit_from_fields(&fields, Some(&credit))
}

/// The files a `credit` op names: what its layers play, or `media` (one or a list, by id, src or
/// file name).
pub(crate) fn credited_files(
    svc: &AgentService,
    doc: &kino_schema::Document,
    op: &Value,
) -> Result<Vec<String>, AgentError> {
    let words = |key: &str| -> Vec<&str> {
        let one = op[key].as_str();
        let list = op[key].as_array().into_iter().flatten();
        one.into_iter()
            .chain(list.filter_map(Value::as_str))
            .collect()
    };
    let mut files = Vec::new();
    for id in words("layerId").into_iter().chain(words("layerIds")) {
        let mut layers = doc.scenes.iter().flat_map(|scene| &scene.layers);
        let layer = layers.find(|layer| layer.id == id);
        let file = layer.and_then(|layer| kino_ops::media_id_from_source(&layer.src));
        files.push(file.ok_or_else(|| {
            let name = layer.map_or(id, |layer| layer.name.as_str());
            bad(format!(
                "credit: \"{name}\" plays no file of the media library."
            ))
        })?);
    }
    let by_name = words("media");
    if !by_name.is_empty() {
        let all = svc.media().read_all_records()?;
        for word in by_name {
            let word = word.trim().trim_start_matches("/api/media/");
            let found = named(&all, word, "media", |m| &m.id, |m| m.name.as_deref())?;
            files.push(found.id.clone());
        }
    }
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err(bad(
            "credit needs layer, layers or media: whose credit it is.",
        ));
    }
    Ok(files)
}

/// Writes a `credit` op's credit into its files' records.
pub(crate) async fn keep_credit(
    svc: &AgentService,
    doc: &kino_schema::Document,
    op: &Value,
) -> Result<(), AgentError> {
    for mut id in credited_files(svc, doc, op)? {
        // A copy kino made (a cut-out) has its source's credit, so the source gets it.
        while let Some(from) = (svc.media().read_record(&id)?).and_then(|r| {
            let from = crate::publish::source_file(&r)?;
            (from != id && svc.media().read_record(&from).ok()?.is_some()).then_some(from)
        }) {
            id = from;
        }
        let was = svc.media().read_record(&id)?;
        let was = was.as_ref().and_then(|record| record.extra.get("credit"));
        let Some(credit) = given_credit(&op["credit"], was)? else {
            continue;
        };
        svc.media()
            .update_record(&id, |was| {
                let mut record = was.clone();
                record.extra.insert("credit".into(), credit.clone());
                Some(record)
            })
            .await?;
    }
    Ok(())
}

pub(crate) const CREDIT_HELP: &str = "credit {layer | layers | media, credit:{title, maker, license, link} | \"own\"}: who made a file already in the project (a clip, picture or song imported from disk). The credits file beside every render that plays it lists it; \"own\" is work by the person or you. The video does not change.";

/// media credit {id: one or a list, credit: "own"}: files the person or their agent made need no
/// credit, marked in one call.
async fn media_own_work(svc: &AgentService, options: &Value) -> Result<ToolResponse, AgentError> {
    let given = options.get("id").or_else(|| options.get("media"));
    let wanted: Vec<&str> = match given {
        Some(Value::String(one)) => vec![one],
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if wanted.is_empty() {
        return Err(bad(
            "credit:\"own\" needs id: one media id, or a list of them.",
        ));
    }
    let all = svc.media().read_all_records()?;
    let mut files = Vec::new();
    // Every name is looked up before the first file is changed.
    for value in wanted {
        let value = value.trim().trim_start_matches("/api/media/");
        files.push(named(
            &all,
            value,
            "media",
            |m| &m.id,
            |m| m.name.as_deref(),
        )?);
    }
    let own = own_work();
    for file in &files {
        svc.media()
            .update_record(&file.id, |was| {
                let mut record = was.clone();
                record.extra.insert("credit".into(), own.clone());
                Some(record)
            })
            .await?;
    }
    let names: Vec<&str> = files
        .iter()
        .map(|f| f.name.as_deref().unwrap_or(&f.id))
        .collect();
    let ids: Vec<&str> = files.iter().map(|f| f.id.as_str()).collect();
    answer(
        json!({ "ids": ids, "credit": own }),
        format!("Own work, no credit needed: {}.", names.join(", ")),
    )
}

/// media credit {id, credit?, credits?, from?}: sets, fixes or clears who made a file, and what a
/// kino render's file carries.
async fn media_credit(svc: &AgentService, options: &Value) -> Result<ToolResponse, AgentError> {
    let own = options.get("credit").and_then(Value::as_str);
    if own.is_some_and(|w| ["own", crate::publish::OWN_WORK].contains(&w.trim())) {
        return media_own_work(svc, options).await;
    }
    let wanted = text(options, "id")
        .or_else(|| text(options, "media"))
        .ok_or_else(|| bad("credit needs id (the media file)."))?;
    let wanted = wanted.trim_start_matches("/api/media/").to_string();
    let all = svc.media().read_all_records()?;
    let item = named(&all, &wanted, "media", |m| &m.id, |m| m.name.as_deref())?;
    let credit = options.get("credit");
    let credits = options.get("credits");
    if credit.is_none() && credits.is_none() {
        return Err(bad(
            "credit needs credit:{title, creator, license, url} and/or credits:[...] (the sources inside a render); credit:null clears it.",
        ));
    }
    let new_credit = match credit {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::Object(fields)) => {
            Some(Some(credit_from_fields(fields, item.extra.get("credit"))))
        }
        Some(_) => {
            return Err(bad(
                "credit is \"own\" (made by you or the person), or {title, creator, license, url}.",
            ));
        }
    };
    let new_sources = match credits {
        None => None,
        Some(Value::Array(list)) => {
            let parsed: Vec<RenderCredit> = list
                .iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect();
            let sources = clean_render_credits(&parsed);
            let mut from = Map::new();
            for key in ["project", "rev", "render"] {
                if let Some(v) = options.get("from").and_then(|f| f.get(key)) {
                    let words = v
                        .as_str()
                        .map_or_else(|| v.to_string(), ToString::to_string);
                    from.insert(
                        key.into(),
                        json!(words.chars().take(80).collect::<String>()),
                    );
                }
            }
            Some((!sources.is_empty()).then(|| json!({ "from": from, "sources": sources })))
        }
        Some(_) => {
            return Err(bad(
                "credits is a list of sources: [{kind, title, creator, license, licenseUrl, page, seconds}].",
            ));
        }
    };
    let id = item.id.clone();
    let now = svc
        .media()
        .update_record(&id, |was| {
            let mut record = was.clone();
            for (key, value) in [("credit", &new_credit), ("renderCredits", &new_sources)] {
                match value {
                    Some(Some(v)) => {
                        record.extra.insert(key.into(), v.clone());
                    }
                    Some(None) => {
                        record.extra.remove(key);
                    }
                    None => {}
                }
            }
            Some(record)
        })
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("No media \"{id}\".")))?;
    let name = now.name.clone().unwrap_or_else(|| id.clone());
    let line = now.extra.get("credit").and_then(|c| c["line"].as_str());
    let carried = now
        .extra
        .get("renderCredits")
        .and_then(|r| r["sources"].as_array())
        .map_or(0, Vec::len);
    let mut words = match line {
        Some(line) => format!("{name}: credit kept: {line}"),
        None => format!("{name}: no credit of its own"),
    };
    if carried > 0 {
        words.push_str(&format!("; carries {carried} from its render"));
    }
    words.push_str(". A final render of a project that plays it lists them.");
    answer(
        json!({ "id": id, "name": name, "credit": now.extra.get("credit"), "renderCredits": carried }),
        words,
    )
}

/// media credits: every third-party source the project plays, imported renders' included.
async fn media_credits(svc: &AgentService, project_id: &str) -> Result<ToolResponse, AgentError> {
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let media = svc.media().read_all_records()?;
    let scenes: Vec<&str> = entry
        .document
        .scenes
        .iter()
        .map(|s| s.id.as_str())
        .collect();
    let catalog = crate::font_catalog::kept_licenses(&svc.config().data_dir);
    let facts = sources_of(&entry.document, &media, &catalog, &scenes, None);
    let lines: Vec<String> = facts
        .sources
        .iter()
        .map(|e| {
            let mut line = format!("{} \"{}\"", if e.audio { "sound" } else { "clip" }, e.title);
            if !e.creator.is_empty() {
                line.push_str(&format!(" by {}", e.creator));
            }
            if !e.license.is_empty() {
                line.push_str(&format!(", {}", e.license));
            }
            let link = if e.page.is_empty() {
                &e.license_url
            } else {
                &e.page
            };
            if !link.is_empty() {
                line.push_str(&format!(" ({link})"));
            }
            line
        })
        .collect();
    let unknown = crate::publish::unknown_words(&facts.unknown);
    let words = if lines.is_empty() {
        unknown.unwrap_or_else(|| "No third-party sources in this project.".to_string())
    } else {
        format!(
            "{} credit{} in {project_id}:\n{}\nFix one: project {{action:\"manage\", options:{{resource:\"media\", action:\"credit\", id:\"<media id>\", credit:{{title, creator, license, url}}}}}}.",
            lines.len(),
            if lines.len() == 1 { "" } else { "s" },
            lines.join("\n")
        ) + &unknown.map(|line| format!("\n{line}")).unwrap_or_default()
    };
    answer(
        json!({ "credits": facts.sources, "fonts": facts.fonts, "otherFonts": facts.other_fonts,
            "unknown": facts.unknown.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>() }),
        words,
    )
}

#[cfg(test)]
mod call_tests;
