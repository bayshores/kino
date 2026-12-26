//! `project` verb handler covering all 13 project actions:
//! `list`, `new` (alias `create`), `open`, `rename`, `duplicate`, `delete` (alias `archive`),
//! `export`, `import`, `settings` (including `appearance` and `stageThemeId`), `share`, `record`, `manage`
//! (workspace actions, in manage.rs) and `mods` (mods.rs).

use std::fs;
use std::path::{Path, PathBuf};

use kino_blocks::dimensions_for_format;
use kino_schema::{
    FrameRate, Paint, builtin_stage_themes, create_document, is_valid_stage_id, load_settings,
    parse_document_value,
};
use kino_store::UnreadProject;
use serde_json::{Value, json};

use crate::AgentService;
use crate::call_target::{need_project_tool_project, project_tool_project};
use crate::media_import::{import_for_project_with, imported_text};
use crate::types::{AgentError, CallerContext, ToolResponse};

const PROJECT_ACTIONS: [&str; 13] = [
    "list",
    "new",
    "open",
    "rename",
    "duplicate",
    "delete",
    "export",
    "import",
    "settings",
    "share",
    "record",
    "manage",
    "mods",
];

/// The answer to an agent that tries to change the approvals, the stops, Auto mode or a limit.
const PERSON_ONLY_SETTINGS: &str = "Not saved: approvals, stops, the approval mode and limits are the person's to change, in kino Settings. An agent cannot change them.";

/// Dispatch all 13 `project` verb actions against `kino_store`.
pub async fn handle_project(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let raw_action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("list")
        .trim()
        .to_ascii_lowercase();

    match raw_action.as_str() {
        "list" => action_list(svc, input).await,
        "new" | "create" => action_new(svc, input).await,
        "open" => action_open(svc, input, caller).await,
        "rename" => action_rename(svc, input, caller).await,
        "duplicate" => action_duplicate(svc, input, caller).await,
        "delete" | "archive" | "trash" => action_delete(svc, input, caller).await,
        "export" => action_export(svc, input, caller).await,
        "import" => action_import(svc, input, caller).await,
        "settings" => action_settings(svc, input, caller).await,
        "share" => action_share(svc, input, caller).await,
        "record" => action_record(svc, input, caller).await,
        "mods" => crate::mods::action(svc, input).await,
        "manage" => {
            let project = project_tool_project(svc, input, caller);
            crate::manage::manage(svc, input, caller, project).await
        }
        other => {
            let suggestion = closest_action(other)
                .map(|a| format!(" Did you mean \"{a}\"?"))
                .unwrap_or_default();
            Err(AgentError::InvalidInput(format!(
                "Unknown project action \"{other}\".{suggestion} Valid actions: {}.",
                PROJECT_ACTIONS.join(", ")
            )))
        }
    }
}

fn closest_action(name: &str) -> Option<&'static str> {
    let mut best: Option<(&'static str, usize)> = None;
    for action in PROJECT_ACTIONS {
        let d = strsim::levenshtein(name, action);
        if d <= 3 && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((action, d));
        }
    }
    best.map(|(a, _)| a)
}

/// One line for each project that does not read, for the lists an agent gets.
pub(crate) fn unread_lines(unread: &[UnreadProject]) -> Vec<String> {
    const SHOWN: usize = 10;
    let mut lines: Vec<String> = (unread.iter().take(SHOWN))
        .map(|p| {
            let id = p.id.as_deref().unwrap_or("no id");
            format!("! {id} ({}) does not read: {}", p.name, p.reason)
        })
        .collect();
    if unread.len() > SHOWN {
        lines.push(format!("! {} more do not read", unread.len() - SHOWN));
    }
    lines
}

async fn action_list(svc: &AgentService, input: &Value) -> Result<ToolResponse, AgentError> {
    let include_trashed = input
        .get("includeTrashed")
        .or_else(|| input.get("trashed"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let projects = svc.store().list_projects().await?;
    let trashed = if include_trashed {
        svc.store().list_trashed_projects().await?
    } else {
        Vec::new()
    };
    let current = svc.current_project().read();

    let mut lines = vec![format!(
        "{} project(s){}",
        projects.len(),
        current
            .as_deref()
            .map(|c| format!(" (open: {c})"))
            .unwrap_or_default()
    )];
    for p in projects.iter().take(40) {
        let mark = if current.as_deref() == Some(p.id.as_str()) {
            "*"
        } else {
            "-"
        };
        lines.push(format!(
            "{mark} {} ({}) rev {} [{} scene(s)]",
            p.id, p.name, p.revision, p.scene_count
        ));
    }
    let unread = svc.store().list_unread_projects().await?;
    lines.extend(unread_lines(&unread));

    let mut data = json!({
        "current": current,
        "projects": projects,
        "trashed": trashed,
    });
    if !unread.is_empty() {
        data["unread"] = json!(unread);
    }
    Ok(ToolResponse::ok(data, lines.join("\n")))
}

async fn action_new(svc: &AgentService, input: &Value) -> Result<ToolResponse, AgentError> {
    let settings = svc.dashboard_state().settings();
    let default_dims =
        dimensions_for_format(&settings.exports.aspect, &settings.exports.resolution)
            .unwrap_or((1920, 1080));

    let width = input
        .get("width")
        .and_then(Value::as_f64)
        .unwrap_or(f64::from(default_dims.0))
        .clamp(64.0, 8192.0);
    let height = input
        .get("height")
        .and_then(Value::as_f64)
        .unwrap_or(f64::from(default_dims.1))
        .clamp(64.0, 8192.0);
    let duration = input
        .get("duration")
        .and_then(Value::as_f64)
        .unwrap_or(5.0)
        .clamp(0.1, 3600.0);

    let mut doc = create_document();
    if let Some(id) = input.get("id").and_then(Value::as_str).map(str::trim)
        && !id.is_empty()
    {
        doc.id = id.to_string();
    }
    let name = input
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            if input.get("id").is_some() {
                doc.id.clone()
            } else {
                "New video".to_string()
            }
        });
    doc.name = name.chars().take(120).collect();

    if let Some(fps_val) = input.get("fps").or_else(|| input.get("frameRate")) {
        let rate = FrameRate::from_value(fps_val).ok_or_else(|| {
            AgentError::InvalidInput(format!(
                "Invalid fps value: {fps_val}. {}",
                kino_schema::FPS_HELP
            ))
        })?;
        doc.fps = Some(rate);
    }

    if let Some(scene) = doc.scenes.first_mut() {
        scene.width = width;
        scene.height = height;
        scene.duration = duration;
        if let Some(scene_name) = input.get("scene").and_then(Value::as_str)
            && !scene_name.trim().is_empty()
        {
            scene.name = scene_name.trim().chars().take(120).collect();
        }
        if let Some(bg) = input.get("background").and_then(Value::as_str)
            && !bg.trim().is_empty()
        {
            let trimmed = bg.trim();
            if !kino_schema::is_valid_color(trimmed) {
                let suggested = json!({
                    "action": "create",
                    "name": doc.name,
                    "background": "#0b0b12",
                });
                return Ok(ToolResponse::error(
                    "invalid_input",
                    format!(
                        "Invalid background \"{trimmed}\": must be a hex color such as #0b0b12 or #336699cc."
                    ),
                )
                .with_exit_code(2)
                .with_next(format!("project {suggested}")));
            }
            scene.background = Paint::Solid(trimmed.to_string());
        }
    }

    // folder: the group this video is kept in, which Home's search finds, so one job holds several
    // videos. A name or an id; a name no folder has makes the folder.
    let folder = match input.get("folder") {
        Some(value) => Some(folder_for(svc, value).await?),
        None => None,
    };
    let folder_id = folder
        .as_ref()
        .map(|f| f.id.as_str())
        .or_else(|| input.get("folderId").and_then(Value::as_str));
    let created = svc.store().create_project(doc, folder_id).await?;
    svc.current_project()
        .set(Some(created.document.id.clone()))?;

    let event = json!({
        "type": "project_created",
        "projectId": created.document.id,
        "name": created.document.name,
        "revision": created.revision,
    });
    svc.emit_event(event.clone());

    let scene = &created.document.scenes[0];
    let text = format!(
        "Created {} (\"{}\") rev {}{} and opened it: {}x{}, {:.2}s.",
        created.document.id,
        created.document.name,
        created.revision,
        folder
            .as_ref()
            .map(|f| format!(" in folder '{}'", f.name))
            .unwrap_or_default(),
        scene.width.round() as u32,
        scene.height.round() as u32,
        scene.duration
    );

    Ok(ToolResponse::ok(
        json!({
            "project": created.document.id,
            "name": created.document.name,
            "revision": created.revision,
            "sceneId": scene.id,
            "width": scene.width,
            "height": scene.height,
            "duration": scene.duration,
            "fps": created.document.fps.map(|r| r.as_f64()).unwrap_or(30.0),
            "folderId": folder.as_ref().map(|f| f.id.clone()),
        }),
        text,
    )
    .with_events(vec![event])
    .with_next(r#"notes {"action":"brief","ask":"<what the person asked for>"}"#))
}

/// The folder a new video goes in: by id or by name (case ignored), made when none has the name.
async fn folder_for(
    svc: &AgentService,
    value: &Value,
) -> Result<kino_store::FolderSummary, AgentError> {
    let words = value.as_str().map(str::trim).unwrap_or_default();
    if words.is_empty() {
        return Err(AgentError::InvalidInput(
            "folder is the name of the group this video belongs to, such as \"Launch videos\"."
                .to_string(),
        ));
    }
    let folders = svc.store().list_folders().await?;
    if let Some(known) = folders
        .into_iter()
        .find(|f| f.id == words || f.name.eq_ignore_ascii_case(words))
    {
        return Ok(known);
    }
    Ok(svc.store().create_folder(words).await?)
}

async fn action_open(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = need_project_tool_project(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    svc.current_project().set(Some(entry.document.id.clone()))?;

    let event = json!({
        "type": "project_opened",
        "projectId": entry.document.id,
        "revision": entry.revision,
    });
    svc.emit_event(event.clone());

    let text = format!(
        "Opened {} (\"{}\") rev {} with {} scene(s).",
        entry.document.id,
        entry.document.name,
        entry.revision,
        entry.document.scenes.len()
    );
    Ok(ToolResponse::ok(
        json!({
            "project": entry.document.id,
            "name": entry.document.name,
            "revision": entry.revision,
            "sceneCount": entry.document.scenes.len(),
        }),
        text,
    )
    .with_events(vec![event]))
}

async fn action_rename(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = need_project_tool_project(svc, input, caller)?;
    let new_name = input
        .get("name")
        .or_else(|| input.get("newName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput("rename requires a non-empty name.".to_string()))?;

    let updated = svc.store().rename_project(&project_id, new_name).await?;
    let event = json!({
        "type": "project_renamed",
        "projectId": updated.document.id,
        "name": updated.document.name,
        "revision": updated.revision,
    });
    svc.emit_event(event.clone());

    Ok(ToolResponse::ok(
        json!({
            "project": updated.document.id,
            "name": updated.document.name,
            "revision": updated.revision,
        }),
        format!(
            "Renamed {} to \"{}\".",
            updated.document.id, updated.document.name
        ),
    )
    .with_events(vec![event]))
}

async fn action_duplicate(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = need_project_tool_project(svc, input, caller)?;
    let custom_name = input
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let copy = svc
        .store()
        .duplicate_project(&project_id, custom_name)
        .await?;
    if input.get("open").and_then(Value::as_bool).unwrap_or(true) {
        svc.current_project().set(Some(copy.document.id.clone()))?;
    }

    let event = json!({
        "type": "project_duplicated",
        "sourceProjectId": project_id,
        "projectId": copy.document.id,
        "name": copy.document.name,
    });
    svc.emit_event(event.clone());

    Ok(ToolResponse::ok(
        json!({
            "sourceProjectId": project_id,
            "project": copy.document.id,
            "name": copy.document.name,
            "revision": copy.revision,
        }),
        format!(
            "Duplicated {} -> {} (\"{}\").",
            project_id, copy.document.id, copy.document.name
        ),
    )
    .with_events(vec![event]))
}

async fn action_delete(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = need_project_tool_project(svc, input, caller)?;
    let permanent = input
        .get("permanent")
        .or_else(|| input.get("forever"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // The person allows it first (approvals.rs), as archive does in the original.
    let name = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .map(|p| p.document.name.clone())
        .unwrap_or_default();
    let summary = if permanent {
        format!("Delete the project \"{name}\" forever? It cannot come back.")
    } else {
        format!("Move the project \"{name}\" to the trash?")
    };
    let asks = vec![
        crate::approvals::ask("delete-project", summary, None)
            .with_facts(json!({ "videoNames": [name], "forever": permanent })),
    ];
    if let Some(waiting) = crate::approvals::approval_for(
        svc,
        caller,
        asks,
        Some(&project_id),
        crate::types::ToolVerb::Project,
        input,
        None,
    )
    .await?
    {
        return Ok(waiting);
    }

    if permanent {
        let (deleted_id, freed) = svc.delete_project_forever(&project_id).await?;
        let event = json!({
            "type": "project_deleted",
            "projectId": deleted_id,
            "permanent": true,
        });
        svc.emit_event(event.clone());
        Ok(ToolResponse::ok(
            json!({ "project": deleted_id, "permanent": true, "deleted": true, "deletedMediaIds": freed }),
            format!("Permanently deleted project {deleted_id}."),
        )
        .with_events(vec![event]))
    } else {
        let trashed = svc.store().trash_project(&project_id).await?;
        svc.current_project().clear_if(&trashed.document.id)?;
        let event = json!({
            "type": "project_trashed",
            "projectId": trashed.document.id,
            "trashedAt": trashed.trashed_at,
        });
        svc.emit_event(event.clone());
        Ok(ToolResponse::ok(
            json!({
                "project": trashed.document.id,
                "permanent": false,
                "trashedAt": trashed.trashed_at,
            }),
            format!("Moved project {} to Trash.", trashed.document.id),
        )
        .with_events(vec![event]))
    }
}

/// record {options:{step}}: a screen recording on this Mac (recorder.rs). The person allows an
/// agent's start first, once for each app or screen of a video (record_ask.rs); the other steps
/// are free. Steps that film a web page or a Mac app are a shoot (shoot.rs). The recording belongs
/// to the video the call names, or else the open one.
async fn action_record(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let mut options = input.get("options").cloned().unwrap_or_else(|| json!({}));
    let project = project_tool_project(svc, input, caller);
    if let Some(step) = crate::shoot::step_of(&options) {
        return crate::shoot::step(svc, caller, input, step, project).await;
    }
    let films = options["step"] == "start" || options["step"] == "resume";
    if films {
        svc.may_record()?;
    }
    if options["step"] == "start" {
        let asked =
            crate::record_ask::before_start(svc, caller, input, &options, project.as_deref());
        match asked.await? {
            Ok(allowed) => options = allowed,
            Err(answer) => return Ok(answer),
        }
    }
    let (data, text) = svc.recorder().step(svc, &options, project, false).await?;
    Ok(ToolResponse::ok(data, text))
}

/// share {id, role}: a capability link (view or comment) for the person to send. The person
/// allows it first (approvals.rs); the app keeps the link.
pub(crate) async fn action_share(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = need_project_tool_project(svc, input, caller)?;
    let role_name = input.get("role").and_then(Value::as_str).unwrap_or("view");
    let role = match role_name {
        "view" => kino_store::AccessRole::View,
        "comment" => kino_store::AccessRole::Comment,
        _ => {
            return Err(AgentError::InvalidInput(
                "role is view or comment: a share link cannot change the video.".into(),
            ));
        }
    };
    let Some(shared) = svc.store().get_project_readonly(&project_id).await? else {
        return Err(AgentError::NotFound(format!(
            "Project \"{project_id}\" not found."
        )));
    };
    let name = &shared.document.name;
    let can = if role_name == "view" {
        "watch"
    } else {
        role_name
    };
    let Some(origin) = server_origin(&svc.config().data_dir) else {
        return Err(AgentError::InvalidInput(
            "Share links need the kino app open (its local server makes the link work).".into(),
        ));
    };
    let asks = vec![
        crate::approvals::ask(
            "share-link",
            format!("Make a link to \"{name}\"? Anyone who has it can {can}."),
            None,
        )
        .with_facts(json!({ "role": role_name })),
    ];
    if let Some(waiting) = crate::approvals::approval_for(
        svc,
        caller,
        asks,
        Some(&project_id),
        crate::types::ToolVerb::Project,
        input,
        None,
    )
    .await?
    {
        return Ok(waiting);
    }
    let label: String = input
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("made by an agent")
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect();
    let created = svc.shares().create(&project_id, role, &label).await?;
    let url = format!("{origin}/s/{}", created.token);
    let grant = created.grant.id;
    Ok(ToolResponse::ok(
        json!({ "url": url, "role": role_name, "grant": grant }),
        format!(
            "{role_name} link to {project_id}: {url} (anyone with it can {can}; revoke it with project {{action:\"manage\", id:\"{project_id}\", options:{{resource:\"shares\", action:\"revoke\", id:\"{grant}\"}}}}, or the person can in the app's share links)"
        ),
    ))
}

/// The kino app's local server origin from its `runtime.json`, when the app is running.
fn server_origin(data_dir: &Path) -> Option<String> {
    let text = fs::read_to_string(data_dir.join("runtime.json")).ok()?;
    let record: Value = serde_json::from_str(&text).ok()?;
    record
        .get("origin")
        .and_then(Value::as_str)
        .filter(|o| o.starts_with("http://127.0.0.1:") || o.starts_with("https://"))
        .map(ToString::to_string)
}

async fn action_export(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = need_project_tool_project(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;

    let payload = json!({
        "format": "kino-project",
        "version": entry.document.version,
        "revision": entry.revision,
        "document": entry.document.as_ref(),
    });

    if let Some(path_str) = input
        .get("path")
        .or_else(|| input.get("out"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let out_path = PathBuf::from(path_str);
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|e| AgentError::Internal(format!("serialize project failed: {e}")))?;
        fs::write(&out_path, &bytes)?;
        return Ok(ToolResponse::ok(
            json!({
                "project": entry.document.id,
                "revision": entry.revision,
                "path": out_path,
                "bytes": bytes.len(),
            }),
            format!(
                "Exported {} rev {} to {} ({} bytes).",
                entry.document.id,
                entry.revision,
                out_path.display(),
                bytes.len()
            ),
        ));
    }

    Ok(ToolResponse::ok(
        payload,
        format!(
            "Exported {} rev {} JSON.",
            entry.document.id, entry.revision
        ),
    ))
}

/// An import over the person's size limit needs their approval (D3), or a job nobody watches
/// and room on the drive (nobody.rs). `Ok` holds what the receipt adds; `Err` the answer that
/// says the import waits.
async fn large_import(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    project_id: Option<&str>,
    shown: &str,
    size: u64,
) -> Result<Result<String, ToolResponse>, AgentError> {
    let megabytes = svc.dashboard_state().settings().limits.import_megabytes;
    let Some(id) = project_id.filter(|_| size > megabytes * 1024 * 1024) else {
        return Ok(Ok(String::new()));
    };
    let shown: String = shown.chars().take(80).collect();
    let said = (size as f64 / 1024.0 / 1024.0).round();
    let summary = format!("Import {shown}? It is {said} MB, over {megabytes} MB, your limit.");
    if let Some(waiting) = crate::approvals::approval_for(
        svc,
        caller,
        vec![
            crate::approvals::ask("large-import", summary, None)
                .with_facts(json!({ "importedFile": shown, "megabytes": said })),
        ],
        Some(id),
        crate::types::ToolVerb::Project,
        input,
        None,
    )
    .await?
    {
        return Ok(Err(waiting));
    }
    // Gone on without a person: the answer says how big the file is.
    let gone_on = match &caller.approved {
        Some(approved) => svc
            .dashboard_state()
            .get_approval(&approved.id)
            .is_some_and(|a| a.status == kino_store::NOT_SEEN),
        None => crate::nobody::words(&svc.agent_state().read(id).await?).is_some(),
    };
    Ok(Ok(if gone_on {
        format!(
            "\nlarge file: {said} MB, over the {megabytes} MB limit, copied with nobody there \
             (not seen by a person)."
        )
    } else {
        String::new()
    }))
}

/// [`import_media`], and for one that takes long (a film from the web, a big file) the same call
/// again joins the import under way and says how far it is (import_jobs.rs).
async fn import_once(
    svc: &AgentService,
    input: &Value,
    file: &str,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let web = crate::commons::is_file(file) || crate::open_films::is_file(file);
    let facts = (!web && Path::new(file).is_absolute())
        .then(|| fs::metadata(file).ok())
        .flatten()
        .filter(|facts| facts.is_file() && facts.len() > crate::import_jobs::LONG_BYTES);
    if !web && facts.is_none() {
        return import_media(svc, input, file, caller).await;
    }
    let changed = facts.as_ref().and_then(|facts| facts.modified().ok());
    let project = project_tool_project(svc, input, caller);
    let mut again = vec![("action", json!("import")), ("file", json!(file))];
    for key in ["project", "name", "credit", "options"] {
        if let Some(value) = input.get(key) {
            again.push((key, value.clone()));
        }
    }
    let what = json!({ "project": project, "call": again, "bytes": facts.map(|f| f.len()),
        "changed": changed.map(|at| format!("{at:?}")) });
    // Once a person has approved it, nobody makes the call again to read its answer.
    let wait = match caller.approved {
        Some(_) => std::time::Duration::from_secs(3_600),
        None => crate::background::patience(crate::import_jobs::WAIT),
    };
    let again = crate::footage_finder::call_text("project", &again);
    let work = {
        let (svc, input, file, caller) =
            (svc.clone(), input.clone(), file.to_string(), caller.clone());
        async move { import_media(&svc, &input, &file, &caller).await }
    };
    crate::import_jobs::once(&svc.config().data_dir, &what, &again, wait, work).await
}

/// `import {file}`: a kino project file opens as a new project, anything else joins the media
/// library and belongs to the project it was imported for.
async fn import_media(
    svc: &AgentService,
    input: &Value,
    file: &str,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    // Found footage: F1 or F1.37 (with options {shots} or from/to), or clip:yt-<id>.
    if crate::footage_take::is_footage_file(file) {
        return crate::footage_take::import(svc, input, file, caller).await;
    }
    // A built-in library sound or track (sfx:<id>, music:<id>): downloaded once, kept with its credit.
    if crate::sound_library::is_library_id(file) {
        let Some(catalog) = crate::sound_library::load_catalog(svc) else {
            return Err(AgentError::Internal(
                crate::sound_library::NO_LIBRARY.to_string(),
            ));
        };
        let record = crate::sound_library::import_item(svc, &catalog, file).await?;
        // A track is measured once, now (its beat), as a soundtrack import is.
        if file.trim().starts_with("music:") {
            let path = svc.media().media_path(&record.id);
            let _ =
                tokio::task::spawn_blocking(move || crate::audio_measure::measure(&path, false))
                    .await;
        }
        let line = record
            .extra
            .get("credit")
            .and_then(|c| c.get("line"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let made = crate::media_import::ImportedMedia { record, note: None };
        let text = format!(
            "{}\ncredit kept with the file: {line}.",
            imported_text(&made, None)
        );
        return Ok(ToolResponse::ok(json!({ "media": &made.record }), text));
    }
    // A found sound (openverse:<id> or freesound:<id> from library sounds name:"openverse"):
    // kino downloads it with its credit.
    if crate::sound_search::is_found_id(file) {
        let record = crate::sound_search::import_sound(svc, file).await?;
        let credit = record.extra.get("credit");
        let field = |key: &str| {
            credit
                .and_then(|c| c.get(key))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let (line, kept) = (field("line"), field("file"));
        let made = crate::media_import::ImportedMedia { record, note: None };
        let text = format!(
            "{}\ncredit kept with the file: {line} ({kept}).",
            imported_text(&made, None)
        );
        return Ok(ToolResponse::ok(json!({ "media": &made.record }), text));
    }
    // A YouTube sound effect from library {topic:"inspire", search, kind:"sounds"}: its measured
    // short preview comes in with its credit (inspire_sounds.rs).
    if let Some(imported) = crate::inspire_sounds::import(svc, file).await {
        return imported;
    }
    // A song from library {topic:"soundtrack"}: the whole song with its credit and its beat.
    let project_id = project_tool_project(svc, input, caller);
    let song = crate::soundtrack_finder::import_song(svc, file, project_id.as_deref()).await;
    if let Some(imported) = song {
        return imported;
    }
    if let Some(id) = crate::inspire::extract_ref_id(file)
        .filter(|_| file.contains("yt:") || file.contains("youtu"))
    {
        return Err(AgentError::InvalidInput(format!(
            "{id} is not in this project's found songs yet. library {{topic:\"soundtrack\", song:\"{id}\"}} finds it; then project {{action:\"import\", file:\"{id}\"}} imports it with its credit."
        )));
    }
    // A 3D model (smithsonian:<id>, polyhaven:<name> or its page), as library footage with
    // kind:"model" lists it.
    if crate::model_finder::is_file(file) {
        let project_id = project_tool_project(svc, input, caller);
        return crate::model_finder::import(svc, file, project_id).await;
    }
    // A Wikimedia Commons file (commons:<id>, its page or its file link): downloaded at 1080p
    // at most, with its author and license as its credit.
    if crate::commons::is_file(file) {
        let project_id = project_tool_project(svc, input, caller);
        return crate::commons::import(svc, file, project_id).await;
    }
    // A film of the Internet Archive (archive:<item>), as a footage search lists it.
    if crate::open_films::is_file(file) {
        let project_id = project_tool_project(svc, input, caller);
        let film = match crate::open_films::find(svc, file).await {
            Ok(film) => film,
            Err(refused) => return Ok(refused),
        };
        let gate = large_import(
            svc,
            caller,
            input,
            project_id.as_deref(),
            &film.title,
            film.bytes,
        );
        return match gate.await? {
            Ok(note) => crate::open_films::import(svc, &film, project_id, &note).await,
            Err(waiting) => Ok(waiting),
        };
    }
    if file.starts_with("http://") || file.starts_with("https://") {
        return Err(AgentError::InvalidInput(format!(
            "kino does not download from \"{file}\": of web addresses it imports only Wikimedia Commons files and the pages of Poly Haven and Smithsonian 3D models. Download it, then give its full path."
        )));
    }
    if !Path::new(file).is_absolute() {
        return Err(AgentError::InvalidInput(format!(
            "\"{file}\" is not a file on this Mac. Give the file's full path, starting with /."
        )));
    }
    let project_id = project_tool_project(svc, input, caller);
    // The video's size, for the layer a Rive file's answer adds.
    let mut frame = None;
    if let Some(id) = &project_id {
        let Some(entry) = svc.store().get_project_readonly(id).await? else {
            return Err(AgentError::NotFound(format!("Project \"{id}\" not found.")));
        };
        frame = entry.document.scenes.first().map(|s| (s.width, s.height));
    }
    let name = input.get("name").and_then(Value::as_str);
    let size = fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    let shown = name
        .or_else(|| Path::new(file).file_name().and_then(|n| n.to_str()))
        .unwrap_or("a file");
    let unseen = match large_import(svc, caller, input, project_id.as_deref(), shown, size).await? {
        Ok(note) => note,
        Err(waiting) => return Ok(waiting),
    };
    let mut fields = serde_json::Map::new();
    if let Some(credit) = crate::manage::given_credit(&input["credit"], None)? {
        fields.insert("credit".into(), credit);
    }
    let path = Path::new(file);
    let made = import_for_project_with(svc, path, name, project_id.clone(), fields).await?;
    let event = json!({
        "type": "media_imported",
        "projectId": project_id,
        "media": &made.record,
    });
    let credit = made.record.extra.get("credit").map_or(String::new(), |c| {
        let line = c["line"].as_str().unwrap_or_default();
        format!("\ncredit kept with the file: {line}.")
    });
    let mut reply = ToolResponse::ok(
        json!({ "media": &made.record }),
        imported_text(&made, frame) + &credit + &unseen,
    )
    .with_events(vec![event]);
    // A Rive file plays in a script layer with kino's player, as big as the video.
    if made.record.mime.as_deref() == Some(crate::model_files::RIVE_MIME)
        && let Some(src) = &made.record.src
    {
        reply = reply.with_next(crate::model_files::rive_edit(src, frame));
    } else if made.record.extra.contains_key("model") {
        reply = reply.with_next(crate::model_files::MODEL_GUIDE);
    }
    Ok(reply)
}

fn is_project_file(file: &str) -> bool {
    Path::new(file).extension().is_some_and(|ending| {
        ending.eq_ignore_ascii_case("json") || ending.eq_ignore_ascii_case("motion")
    })
}

/// The file an import names.
fn import_file(input: &Value) -> Option<&str> {
    input
        .get("path")
        .or_else(|| input.get("file"))
        .or_else(|| input.get("source"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Whether an import makes a new project (then `id` is that project's id), not media.
pub(crate) fn imports_a_project(input: &Value) -> bool {
    input.get("document").is_some() || import_file(input).is_some_and(is_project_file)
}

async fn action_import(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let raw_doc: Value = if let Some(doc_val) = input.get("document") {
        doc_val.clone()
    } else if let Some(path_str) = import_file(input) {
        if !is_project_file(path_str) {
            return import_once(svc, input, path_str, caller).await;
        }
        let text = fs::read_to_string(path_str)?;
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|e| AgentError::InvalidInput(format!("Invalid JSON in {path_str}: {e}")))?;
        parsed.get("document").cloned().unwrap_or(parsed)
    } else {
        return Err(AgentError::InvalidInput(
            "import requires either a file/path or an inline document JSON object.".to_string(),
        ));
    };

    let mut doc = parse_document_value(raw_doc)?;
    if let Some(id_override) = input.get("id").and_then(Value::as_str).map(str::trim)
        && !id_override.is_empty()
    {
        doc.id = id_override.to_string();
    }
    if let Some(name_override) = input.get("name").and_then(Value::as_str).map(str::trim)
        && !name_override.is_empty()
    {
        doc.name = name_override.chars().take(120).collect();
    }

    let folder_id = input.get("folderId").and_then(Value::as_str);
    let created = svc.store().create_project(doc, folder_id).await?;
    svc.current_project()
        .set(Some(created.document.id.clone()))?;

    let event = json!({
        "type": "project_imported",
        "projectId": created.document.id,
        "name": created.document.name,
        "revision": created.revision,
    });
    svc.emit_event(event.clone());

    Ok(ToolResponse::ok(
        json!({
            "project": created.document.id,
            "name": created.document.name,
            "revision": created.revision,
            "sceneCount": created.document.scenes.len(),
        }),
        format!(
            "Imported {} (\"{}\") rev {} and opened it.",
            created.document.id, created.document.name, created.revision
        ),
    )
    .with_events(vec![event]))
}

async fn action_settings(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let current = svc.dashboard_state().settings();
    let patch_obj = input.get("settings").or_else(|| input.get("patch"));
    let appearance_patch = input.get("appearance");
    let stage_theme_id = input
        .get("stageThemeId")
        .or_else(|| input.get("pinnedStageId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Read-only settings query when no mutation fields are passed.
    if patch_obj.is_none() && appearance_patch.is_none() && stage_theme_id.is_none() {
        return Ok(ToolResponse::ok(
            json!({
                "settings": current,
                "stageThemeId": current.appearance.pinned_stage_id,
            }),
            format!(
                "Settings: stageThemeId={}, dockLayout={:?}, stageMode={:?}, scrimOpacity={}%.",
                current.appearance.pinned_stage_id,
                current.appearance.dock_layout,
                current.appearance.stage_mode,
                current.appearance.scrim_opacity
            ),
        ));
    }

    let mut merged = serde_json::to_value(&current)
        .map_err(|e| AgentError::Internal(format!("settings encode error: {e}")))?;

    if let Some(patch) = patch_obj {
        merge_json(&mut merged, patch);
    }
    if let Some(app_patch) = appearance_patch
        && let Some(map) = merged.as_object_mut()
    {
        let entry = map
            .entry("appearance".to_string())
            .or_insert_with(|| json!({}));
        merge_json(entry, app_patch);
    }
    if let Some(theme_id) = stage_theme_id {
        let builtins = builtin_stage_themes();
        let valid_builtin = builtins.iter().any(|t| t.id == theme_id);
        if !valid_builtin && !is_valid_stage_id(theme_id) {
            return Err(AgentError::InvalidInput(format!(
                "Invalid stageThemeId \"{theme_id}\"."
            )));
        }
        if let Some(app) = merged.get_mut("appearance").and_then(Value::as_object_mut) {
            app.insert("pinnedStageId".to_string(), json!(theme_id));
        }
    }

    let (mut next_settings, warnings) = load_settings(&merged);
    // What an agent may do alone is the person's to change. Compared after loading, so no
    // spelling or half-made patch gets around it.
    let by_person =
        matches!(caller.channel.as_str(), "desktop" | "dashboard") && caller.approved.is_none();
    if !by_person && !next_settings.same_rules(&current) {
        return Ok(ToolResponse::error("person_only", PERSON_ONLY_SETTINGS)
            .with_next("Go on without it; ask the person if a rule is in your way."));
    }
    let saved = svc
        .dashboard_state()
        .change_settings(|settings| {
            if !by_person {
                // The person may have changed a rule since this call read them.
                next_settings.take_rules_of(settings);
            }
            *settings = next_settings;
        })
        .await?;

    let event = json!({
        "type": "settings_updated",
        "stageThemeId": saved.appearance.pinned_stage_id,
    });
    svc.emit_event(event.clone());

    Ok(ToolResponse::ok(
        json!({
            "settings": saved,
            "stageThemeId": saved.appearance.pinned_stage_id,
            "warnings": warnings,
        }),
        format!(
            "Updated settings (stageThemeId={}, dockLayout={:?}, scrimOpacity={}%).",
            saved.appearance.pinned_stage_id,
            saved.appearance.dock_layout,
            saved.appearance.scrim_opacity
        ),
    )
    .with_events(vec![event]))
}

fn merge_json(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(tmap), Value::Object(pmap)) => {
            for (k, v) in pmap {
                let entry = tmap.entry(k.clone()).or_insert(Value::Null);
                merge_json(entry, v);
            }
        }
        (t, p) => {
            *t = p.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServiceConfig;

    #[tokio::test]
    async fn an_agent_cannot_change_the_approvals_the_mode_or_the_limits() {
        let dir = std::env::temp_dir().join(format!("kino-rules-test-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(dir.clone())).expect("open svc");
        let mut mine = svc.dashboard_state().settings();
        (mine.approvals).insert("final-render".into(), kino_schema::ApprovalPolicy::Deny);
        let mine = svc.dashboard_state().replace_settings(mine).await.unwrap();
        let send = |channel: &str, patch: Value| {
            let input = json!({ "action": "settings", "settings": patch });
            let (svc, caller) = (svc.clone(), CallerContext::for_channel(channel));
            async move { handle_project(&svc, &input, &caller).await.expect("answer") }
        };
        for patch in [
            json!({ "approvalMode": "auto" }),
            json!({ "approvals": { "share-link": "allow" } }),
            json!({ "approvals": { "checkpoint-rough": "allow" }, "channels": true }),
            json!({ "approvals": null }),
            json!({ "limits": { "finalRenderFrames": 100_000 } }),
            json!({ "limits": { "skipBoardUnder": 60 } }),
            json!("anything"),
        ] {
            for channel in ["mcp", "cli", "http", "approved"] {
                let refused = send(channel, patch.clone()).await;
                assert_eq!(
                    refused.error_code.as_deref(),
                    Some("person_only"),
                    "{patch}"
                );
            }
        }
        assert_eq!(svc.dashboard_state().settings(), mine);
        // The looks stay open to agents, also when the rules are sent back unchanged.
        let same = json!({ "approvalMode": "ask", "appearance": { "scrimOpacity": 30 } });
        assert!(send("mcp", same).await.ok);
        assert!(send("desktop", json!({ "approvalMode": "auto" })).await.ok);
        let now = svc.dashboard_state().settings();
        assert_eq!(now.appearance.scrim_opacity, 30);
        assert_eq!(now.approval_mode, kino_schema::ApprovalMode::Auto);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn project_create_emits_valid_json_next_on_success_and_bad_background() {
        let dir = std::env::temp_dir().join(format!("kino-proj-test-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(dir.clone())).expect("open svc");
        let caller = CallerContext::default();

        let bad = handle_project(
            &svc,
            &json!({ "action": "create", "name": "Teaser", "background": "dark navy blue" }),
            &caller,
        )
        .await
        .expect("bad bg response");
        assert!(!bad.ok);
        assert_eq!(bad.exit_code, 2);
        let bad_next = bad.next.as_deref().expect("bad bg next");
        let (verb, json_part) = bad_next.split_once(' ').expect("verb json");
        assert_eq!(verb, "project");
        let parsed: Value = serde_json::from_str(json_part).expect("valid JSON");
        assert_eq!(parsed["action"], "create");
        assert_eq!(parsed["name"], "Teaser");
        assert_eq!(parsed["background"], "#0b0b12");

        let ok = handle_project(
            &svc,
            &json!({ "action": "create", "name": "Teaser", "background": "#0b0b12" }),
            &caller,
        )
        .await
        .expect("ok create response");
        assert!(ok.ok, "{}", ok.text);
        let ok_next = ok.next.as_deref().expect("ok create next");
        assert_eq!(
            ok_next,
            r#"notes {"action":"brief","ask":"<what the person asked for>"}"#
        );
        let (_, json_part) = ok_next.split_once(' ').expect("verb json");
        assert!(serde_json::from_str::<Value>(json_part).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
