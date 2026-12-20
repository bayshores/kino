//! `status` verb: compact project summary, active scene outline with short codes, counts,
//! open notes/stops/approvals/renders, quick data-only check summary, and `next:` suggestion.
//!
//! Strictly read-only on `store.json` (`storeWrites == 0`) and performs zero direct
//! `agent_state` writes (coalesced into the single turn update in `service.rs`).

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use kino_schema::{Document, Layer, Scene};
use serde_json::{Value, json};

use crate::AgentService;
use crate::board::board_pace_summary;
use crate::brief::brief_checklist;
use crate::refs::{RefKind, RefResolver, assign_codes, code_of, ref_name};
use crate::stops::{stops_summary, waiting_stop};
use crate::types::{AgentError, CallerContext, ToolResponse};

const LAYERS_PER_PAGE: usize = 30;
const MAX_DELTA_SESSIONS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DeltaKey {
    data_dir: PathBuf,
    session: String,
}

#[derive(Debug, Clone)]
struct DeltaSnapshot {
    project_id: String,
    rev: u64,
    scene_id: String,
    all_layers_hash: u64,
    layer_hashes: HashMap<String, u64>,
}

#[derive(Default)]
struct DeltaCache {
    entries: HashMap<DeltaKey, DeltaSnapshot>,
    order: VecDeque<DeltaKey>,
}

impl DeltaCache {
    fn get(&self, key: &DeltaKey) -> Option<DeltaSnapshot> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: DeltaKey, snapshot: DeltaSnapshot) {
        if let std::collections::hash_map::Entry::Occupied(mut existing) =
            self.entries.entry(key.clone())
        {
            existing.insert(snapshot);
            return;
        }
        while self.entries.len() >= MAX_DELTA_SESSIONS {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, snapshot);
    }
}

fn delta_cache() -> &'static Mutex<DeltaCache> {
    static CACHE: OnceLock<Mutex<DeltaCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(DeltaCache::default()))
}

fn delta_key(svc: &AgentService, caller: &CallerContext) -> Option<DeltaKey> {
    let session = caller
        .session_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| caller.agent_id.as_deref().filter(|s| !s.is_empty()))?
        .to_string();
    Some(DeltaKey {
        data_dir: svc.config().data_dir.clone(),
        session,
    })
}

fn hash_layer(layer: &Layer) -> u64 {
    let mut hasher = DefaultHasher::new();
    if let Ok(text) = serde_json::to_string(layer) {
        text.hash(&mut hasher);
    } else {
        layer.id.hash(&mut hasher);
        layer.name.hash(&mut hasher);
    }
    hasher.finish()
}

fn hash_scene_layers(scene: &Scene) -> (u64, HashMap<String, u64>) {
    let mut all_hasher = DefaultHasher::new();
    let mut by_id = HashMap::with_capacity(scene.layers.len());
    for layer in &scene.layers {
        let lh = hash_layer(layer);
        layer.id.hash(&mut all_hasher);
        lh.hash(&mut all_hasher);
        by_id.insert(layer.id.clone(), lh);
    }
    (all_hasher.finish(), by_id)
}

fn is_video_record(rec: &kino_store::MediaRecord) -> bool {
    if rec.id.is_empty() {
        return false;
    }
    let kind = rec
        .mime
        .as_deref()
        .or_else(|| rec.extra.get("kind").and_then(Value::as_str))
        .or_else(|| rec.extra.get("mimeType").and_then(Value::as_str))
        .unwrap_or("")
        .to_ascii_lowercase();
    let name = rec
        .name
        .as_deref()
        .or_else(|| rec.extra.get("filename").and_then(Value::as_str))
        .unwrap_or("")
        .to_ascii_lowercase();
    kind.contains("video")
        || name.ends_with(".mp4")
        || name.ends_with(".mov")
        || name.ends_with(".webm")
        || name.ends_with(".m4v")
}

/// Maximum number of footage clips passed to `compose {footage}` (matches `footage_compose::MAX_FOOTAGE`).
const MAX_EMPTY_SCENE_FOOTAGE: usize = 12;

fn project_video_media_ids(svc: &AgentService, doc: &Document) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut push_unique = |id: String| {
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    };
    for scene in &doc.scenes {
        for layer in &scene.layers {
            if layer.layer_type == kino_schema::LayerType::Video
                && let Some(id) = kino_ops::components::media_id_from_source(&layer.src)
            {
                push_unique(id);
            }
        }
    }
    // Check media already referenced by this project first.
    for id in kino_store::document_media_ids(doc) {
        if let Ok(Some(rec)) = svc.media().read_record(&id)
            && kino_store::media_allowed_in(&rec, &doc.id)
            && is_video_record(&rec)
        {
            push_unique(rec.id);
        }
    }
    // Also collect all unreferenced video clips imported into this project, strictly filtered by
    // media_allowed_in and sorted deterministically by name then id.
    let id_is_plain_ascii = !doc.id.is_empty()
        && doc
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if let Ok(entries) = std::fs::read_dir(svc.media().media_root()) {
        let mut discovered: Vec<(String, String)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.ends_with(".json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            if id_is_plain_ascii && !text.contains(&doc.id) {
                continue;
            }
            if let Ok(rec) = serde_json::from_str::<kino_store::MediaRecord>(&text)
                && kino_store::media_allowed_in(&rec, &doc.id)
                && is_video_record(&rec)
            {
                let sort_key = rec.name.unwrap_or_else(|| rec.id.clone()).to_lowercase();
                discovered.push((sort_key, rec.id));
            }
        }
        discovered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (_, id) in discovered {
            push_unique(id);
        }
    }
    ids.truncate(MAX_EMPTY_SCENE_FOOTAGE);
    ids
}

fn empty_scene_next(svc: &AgentService, doc: &Document) -> String {
    let media_ids = project_video_media_ids(svc, doc);
    if !media_ids.is_empty() {
        format!(
            "edit {}",
            json!({ "ops": [{ "op": "compose", "footage": media_ids }] })
        )
    } else {
        format!(
            "edit {}",
            json!({ "ops": [{ "op": "compose", "beats": [{ "recipe": "title-card", "text": "Hello" }] }] })
        )
    }
}

fn format_layer_row(layer: &Layer, codes: &kino_store::AgentCodes) -> String {
    let code = code_of(&layer.id, codes).unwrap_or(&layer.id);
    let vis = if layer.visible { "" } else { " [hidden]" };
    let text_preview = if !layer.text.is_empty() {
        let preview: String = layer.text.chars().take(36).collect();
        format!(" \"{preview}\"")
    } else {
        String::new()
    };
    let anim_tag = if !layer.animations.is_empty() {
        format!(" ({} anim)", layer.animations.len())
    } else {
        String::new()
    };
    format!(
        "  {code} {} '{}' {:.0},{:.0} {:.0}x{}{}{}{}",
        layer.layer_type.as_str(),
        layer.name,
        layer.x,
        layer.y,
        layer.width,
        layer.height.round() as i64,
        text_preview,
        anim_tag,
        vis
    )
}

fn resolve_target_project(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Option<String> {
    input
        .get("project")
        .or_else(|| input.get("projectId"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| caller.project_id.clone())
        .or_else(|| svc.current_project().read())
}

fn select_scene<'a>(
    doc: &'a Document,
    codes: &kino_store::AgentCodes,
    requested: Option<&str>,
    saved_focus: Option<&str>,
) -> Result<&'a Scene, AgentError> {
    if let Some(req) = requested.filter(|s| !s.trim().is_empty()) {
        let resolver = RefResolver::new(doc, codes);
        let id = resolver
            .resolve(req, RefKind::Scene)
            .map_err(|e| AgentError::NotFound(e.message))?;
        return doc
            .scenes
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| AgentError::NotFound(format!("Scene \"{req}\" not found.")));
    }
    if let Some(focus_id) = saved_focus
        && let Some(scene) = doc.scenes.iter().find(|s| s.id == focus_id)
    {
        return Ok(scene);
    }
    crate::scene_ops::default_scene(doc)
        .ok_or_else(|| AgentError::NotFound("Project has no scenes.".to_string()))
}

fn plural(count: usize, singular: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {singular}s")
    }
}

fn board_approval_lapsed(state: &kino_store::AgentState, round: &Value) -> bool {
    if round["kind"].as_str() != Some("board") {
        return false;
    }
    state
        .boards
        .iter()
        .rev()
        .find(|entry| entry["stop"] == round["id"])
        .is_some_and(|entry| !entry["lapsed"].is_null())
}

fn round_is_non_passing(state: &kino_store::AgentState, round: &Value) -> bool {
    let status = round["status"].as_str().unwrap_or("");
    let read = round["answer"]["read_as"]
        .as_str()
        .or_else(|| round["readAs"].as_str());
    matches!(
        status,
        "waiting" | "lapsed" | "rejected" | "reopened" | "cleared"
    ) || (status == "answered" && read == Some("redo"))
        || board_approval_lapsed(state, round)
}

fn next_stop_step(
    kind: &str,
    ask: impl Fn(&str) -> Value,
    state: &kino_store::AgentState,
    video: &crate::brief_save::Video,
) -> (String, Option<Value>) {
    if kind == "board" {
        return (
            "ask board, then follow the plan".to_string(),
            Some(ask("board")),
        );
    }
    // For post-build stops (rough, color, sound), build first if the scene is still empty.
    if video.doc.is_some() && video.layers() == 0 {
        return crate::brief_save::next_move(state, video, Some(kind));
    }
    let step = match kind {
        "rough" => "ask rough, then grade color",
        "color" => "ask color, then finish sound",
        "sound" => "ask sound, then render final",
        other => return (format!("ask {other}"), Some(ask(other))),
    };
    (step.to_string(), Some(ask(kind)))
}

/// What status says comes next (the original's statusMove): its direction line, its step and the
/// exact call for the step (none when the step is building). Before any stop round they are the
/// brief's (`brief_save::next_move`); after, they follow the active stop round across all stops of
/// the plan (board, rough, color, sound), including reopened earlier stops and lapsed storyboard
/// approvals. A critique round counts only while it waits.
pub(crate) fn status_move(
    state: &kino_store::AgentState,
    video: &crate::brief_save::Video,
    stop: Option<&str>,
) -> (String, String, Option<Value>) {
    use crate::brief_save::{direction_line, next_move, reply_count};
    let ask =
        |kind: &str| json!({ "tool": "notes", "input": { "action": "checkpoint", "id": kind } });
    // Priority: a waiting round (including critique), then a non-passing round for the active
    // open stop (reopened earlier stop, lapsed board approval, redo), then the latest non-critique
    // stop round.
    let active_round = state
        .stops
        .iter()
        .rev()
        .find(|round| round["status"] == "waiting")
        .or_else(|| {
            let target = stop?;
            state
                .stops
                .iter()
                .rev()
                .find(|round| round["kind"] == target)
                .filter(|round| round_is_non_passing(state, round))
        })
        .or_else(|| {
            state
                .stops
                .iter()
                .rev()
                .find(|round| round["kind"] != "critique")
        });
    let Some(round) = active_round else {
        if let Some(kind @ ("rough" | "color" | "sound")) = stop
            && video.doc.is_some()
            && video.layers() > 0
            && state.checked.is_some()
        {
            let (step, call) = next_stop_step(kind, ask, state, video);
            return (direction_line(state), step, call);
        }
        let (step, call) = next_move(state, video, stop);
        return (direction_line(state), step, call);
    };
    let (count, _, _, _) = reply_count(state);
    let kind = round["kind"].as_str().unwrap_or("");
    let is_board = kind == "board";
    let (check_first, check_then) = if is_board {
        ("", "")
    } else {
        ("check, ", "check, then ")
    };
    let check_then_ask = || {
        let call = if is_board {
            ask(kind)
        } else {
            json!({ "tool": "check", "input": { "fix": "auto" } })
        };
        (format!("{check_then}ask {kind} again"), Some(call))
    };
    let onward = || match stop {
        Some(next_kind) => next_stop_step(next_kind, ask, state, video),
        None => next_move(state, video, None),
    };
    let status = round["status"].as_str().unwrap_or("");
    // The original's answer object, or this app's flat readAs (stop_answer.rs).
    let read = round["answer"]["read_as"]
        .as_str()
        .or_else(|| round["readAs"].as_str());
    let (words, (step, call)) = match status {
        "waiting" => {
            let at: String = round["askedAt"]
                .as_str()
                .unwrap_or("")
                .chars()
                .skip(11)
                .take(5)
                .collect();
            let wait = json!({ "tool": "notes", "input": { "action": "wait", "id": round["id"] } });
            (
                format!("waiting since {at}"),
                ("wait for their answer in kino".to_string(), Some(wait)),
            )
        }
        "lapsed" => ("lapsed".to_string(), check_then_ask()),
        // A redo (this app stores it as rejected).
        "rejected" | "answered" if status == "rejected" || read == Some("redo") => {
            let fix = json!({ "tool": "edit", "input": { "ops": [{ "op": "update_layer", "layer": "<the layer they named>", "properties": { "<field>": "<new value>" } }] } });
            (
                "redo".to_string(),
                (
                    format!("fix what they named, {check_first}ask {kind} again"),
                    Some(fix),
                ),
            )
        }
        // Reopened by the person (this app stores it as cleared).
        "reopened" | "cleared" => ("reopened".to_string(), check_then_ask()),
        _ if board_approval_lapsed(state, round) => {
            ("changed since approved".to_string(), check_then_ask())
        }
        _ => {
            let words = if status == "allowed" {
                if round["allowedBy"] == "chat" {
                    "allowed in chat"
                } else {
                    "allowed"
                }
            } else {
                match read {
                    Some("stop asking") => "allowed in chat",
                    Some("approve with notes") => "approved (notes)",
                    _ if status == "approved_with_notes" => "approved (notes)",
                    _ => "approved",
                }
            };
            (words.to_string(), onward())
        }
    };
    let id = round["id"].as_str().unwrap_or("");
    let direction = format!(
        "direction: {id} {kind} {words} \u{b7} replies {count}/{}",
        crate::brief::REPLY_LIMIT
    );
    (direction, step, call)
}

/// Execute the `status` verb (strictly read-only on `store.json`).
pub async fn handle_status(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let Some(project_id) = resolve_target_project(svc, input, caller) else {
        return list_projects_summary(svc).await;
    };

    let Some(entry) = svc.store().get_project_readonly(&project_id).await? else {
        if input.get("project").is_none() && input.get("projectId").is_none() {
            let _ = svc.current_project().clear_if(&project_id);
            return list_projects_summary(svc).await;
        }
        return Err(AgentError::NotFound(format!(
            "Project \"{project_id}\" not found."
        )));
    };

    let doc = &entry.document;
    let state = svc.agent_state().read(&project_id).await?;
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let saved_focus = state.extra.get("focus").and_then(Value::as_str);
    let requested_scene = input
        .get("scene")
        .or_else(|| input.get("sceneId"))
        .and_then(Value::as_str);
    let focus = select_scene(doc, &codes, requested_scene, saved_focus)?;

    let page = input
        .get("page")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let full = input.get("full").and_then(Value::as_bool).unwrap_or(false);

    // Quick data-only quality summary cached by (project_id, revision, scene_id).
    let facts = crate::check_facts::gather(svc, &project_id, doc, &state, None);
    let report = svc
        .cached_data_check(&project_id, entry.revision, doc, focus, None, &facts)
        .ok();
    let (err_count, warn_count) = report
        .as_ref()
        .map(|r| (r.counts.error, r.counts.warn))
        .unwrap_or((0, 0));

    let total_layers: usize = doc.scenes.iter().map(|s| s.layers.len()).sum();
    let total_anims: usize = doc
        .scenes
        .iter()
        .map(|s| {
            s.background_animations.len()
                + s.layers.iter().map(|l| l.animations.len()).sum::<usize>()
        })
        .sum();
    let open_notes = state
        .notes
        .iter()
        .filter(|n| {
            n.get("status")
                .and_then(Value::as_str)
                .is_none_or(|s| s == "open")
        })
        .count();

    let hold = svc.dashboard_state().hold();
    let pending_approvals = svc
        .dashboard_state()
        .approvals(Some(&project_id))
        .into_iter()
        .filter(|a| a.status == "pending")
        .collect::<Vec<_>>();
    let active_renders: Vec<Value> = {
        let jobs = svc.render_jobs().read().await;
        jobs.values()
            .filter(|j| {
                j.get("projectId").and_then(Value::as_str) == Some(project_id.as_str())
                    && matches!(
                        j.get("status").and_then(Value::as_str),
                        Some("queued" | "running")
                    )
            })
            .cloned()
            .collect()
    };

    let waiting = waiting_stop(&state);
    let stop_line = stops_summary(&state);
    let brief_check = brief_checklist(&state);
    let board_pace = board_pace_summary(doc);

    let focus_code = code_of(&focus.id, &codes).unwrap_or(&focus.id).to_string();
    let fps_display = doc
        .fps
        .map(|f| format!("{:.2}", f.as_f64()))
        .unwrap_or_else(|| "30".to_string());

    let mut lines = Vec::new();
    lines.push(format!(
        "{} ({}) rev {} | {}x{} @ {}fps | {:.2}s",
        doc.name,
        doc.id,
        entry.revision,
        focus.width.round() as i64,
        focus.height.round() as i64,
        fps_display.trim_end_matches(".00"),
        focus.duration
    ));
    lines.push(format!(
        "scenes: {} (focus {} '{}') | layers: {} | animations: {} | checks: {} errors, {} warnings",
        doc.scenes.len(),
        focus_code,
        focus.name,
        total_layers,
        total_anims,
        err_count,
        warn_count
    ));

    if hold.on {
        lines.push(
            "HOLD: agent writes are paused by the person; read-only verbs still work.".to_string(),
        );
    }
    if let Some(sl) = &stop_line {
        lines.push(sl.clone());
    }
    if !pending_approvals.is_empty() {
        lines.push(format!(
            "awaiting approval: {}",
            pending_approvals
                .iter()
                .take(5)
                .map(|a| format!("{} {}", a.id, a.summary))
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    if !active_renders.is_empty() {
        lines.push(format!("renders running: {}", active_renders.len()));
    }
    if open_notes > 0 {
        lines.push(format!("open notes: {open_notes}"));
    }

    // Active scene layer list (paginated unless full=true), with in-memory per-session delta
    // collapsing so repeated status calls at the same project/rev/layers stay compact.
    // Callers without a session_id or agent_id skip delta collapsing so agents never collide.
    let fresh = input.get("fresh").and_then(Value::as_bool).unwrap_or(false);
    let (all_layers_hash, layer_hashes) = hash_scene_layers(focus);
    let d_key = delta_key(svc, caller);
    let prev_snapshot = if !full && !fresh && clamped_page_req(page) == 1 {
        d_key.as_ref().and_then(|key| {
            delta_cache()
                .lock()
                .ok()
                .and_then(|c| c.get(key))
                .filter(|snap| snap.project_id == project_id && snap.scene_id == focus.id)
        })
    } else {
        None
    };

    let per_page = if full {
        focus.layers.len().max(1)
    } else {
        LAYERS_PER_PAGE
    };
    let total_pages = focus.layers.len().div_ceil(per_page).max(1);
    let clamped_page = page.min(total_pages);
    let start_idx = (clamped_page - 1) * per_page;
    let end_idx = (start_idx + per_page).min(focus.layers.len());

    let mut delta_info: Option<Value> = None;
    if focus.layers.is_empty() {
        lines.push("  (no layers yet)".to_string());
    } else if let Some(prev) = &prev_snapshot
        && prev.rev == entry.revision
        && prev.all_layers_hash == all_layers_hash
    {
        lines.push(format!(
            "  (unchanged since last status: {} at rev {}; pass full=true to list all)",
            plural(focus.layers.len(), "layer"),
            entry.revision
        ));
        delta_info = Some(json!({
            "unchanged": true,
            "layers": focus.layers.len(),
            "rev": entry.revision,
        }));
    } else if let Some(prev) = &prev_snapshot {
        let mut changed_rows = Vec::new();
        let mut omitted = 0usize;
        for layer in &focus.layers {
            let cur_hash = layer_hashes.get(&layer.id).copied().unwrap_or(0);
            if prev.layer_hashes.get(&layer.id).copied() == Some(cur_hash) {
                omitted += 1;
            } else {
                changed_rows.push(format_layer_row(layer, &codes));
            }
        }
        let changed_count = changed_rows.len();
        if omitted > 0 && changed_count <= per_page {
            lines.extend(changed_rows);
            lines.push(format!(
                "  ({} unchanged omitted; pass full=true to list all)",
                plural(omitted, "layer")
            ));
            delta_info = Some(json!({
                "unchanged": false,
                "changed": changed_count,
                "omitted": omitted,
                "rev": entry.revision,
            }));
        } else {
            let layer_rows: Vec<String> = focus.layers[start_idx..end_idx]
                .iter()
                .map(|layer| format_layer_row(layer, &codes))
                .collect();
            lines.extend(layer_rows);
            if total_pages > 1 && !full {
                lines.push(format!(
                    "  page {clamped_page}/{total_pages} (pass page={} or full=true for more)",
                    clamped_page + 1
                ));
            }
        }
    } else {
        let layer_rows: Vec<String> = focus.layers[start_idx..end_idx]
            .iter()
            .map(|layer| format_layer_row(layer, &codes))
            .collect();
        lines.extend(layer_rows);
        if total_pages > 1 && !full {
            lines.push(format!(
                "  page {clamped_page}/{total_pages} (pass page={} or full=true for more)",
                clamped_page + 1
            ));
        }
    }

    if let Some(key) = d_key
        && let Ok(mut cache) = delta_cache().lock()
    {
        cache.insert(
            key,
            DeltaSnapshot {
                project_id: project_id.clone(),
                rev: entry.revision,
                scene_id: focus.id.clone(),
                all_layers_hash,
                layer_hashes,
            },
        );
    }

    // What to do next (the original's directionLines and nextMove): the brief's questions and
    // playback, then the idea before the template (the order: their message, the references and
    // their study, treatments), then the board stop and the build. Building before the order is
    // done is refused (order_needed).
    let settings = svc.dashboard_state().settings();
    let stop = if crate::order::by_person(caller) || crate::order::is_minimal_brief(&state) {
        None
    } else {
        crate::order::open_stops(&state, &settings, doc)
            .into_iter()
            .next()
            .map(|(kind, _)| kind)
    };
    let picture = crate::order::ProjectFiles {
        svc,
        project_id: &project_id,
    };
    let video = crate::brief_save::Video {
        doc: Some(doc.as_ref()),
        picture: &picture,
    };
    let (direction, step, call) = status_move(&state, &video, stop);
    lines.push(direction);
    lines.push(format!("step: {step}"));

    // Past the build: every gate left before the final render, computed once and also driving `next:`.
    let prebuild = state.stops.iter().any(|round| round["status"] == "waiting")
        || crate::order::open_stops(&state, &settings, doc)
            .iter()
            .any(|(kind, _)| *kind == "board");
    let open_final_gates =
        if crate::final_gates::has_layers(doc) && state.checked.is_some() && !prebuild {
            crate::final_gates::final_gates(
                svc,
                &project_id,
                entry.revision,
                doc,
                &state,
                &settings,
                Some(&facts),
            )
            .ok()
        } else {
            None
        };
    if let Some(gates) = &open_final_gates {
        lines.push(crate::final_gates::to_final_line(gates));
    }

    // The deck (service-deck.mjs deckFor): dealt here when due, saved by the service's one write.
    let deck = crate::deck_notes::deck_for(svc, &project_id, doc, &state).await;
    if let Some(deck) = &deck {
        lines.push(crate::deck_notes::deck_status_line(&deck.deck, &deck.basis));
    }

    // Every emitted `next:` is strictly ONE valid-JSON executable call.
    let next = if hold.on {
        "inspect {}".to_string()
    } else if let Some(call) = &call {
        crate::brief_save::call_text(call)
    } else if let Some(stop) = &waiting {
        format!(
            "notes {}",
            json!({
                "action": "answer",
                "id": stop.id,
                "rev": stop.rev,
                "words": "<their reply, word for word>",
                "read_as": "approve"
            })
        )
    } else if let Some(gates) = &open_final_gates {
        if let Some(gate_call) = gates.first().and_then(|g| g.call.as_ref()) {
            crate::brief_save::call_text(gate_call)
        } else {
            "render {\"format\":\"mp4\",\"quality\":\"final\"}".to_string()
        }
    } else if focus.layers.is_empty() {
        empty_scene_next(svc, doc)
    } else if err_count > 0 {
        "check {\"fix\":\"auto\"}".to_string()
    } else {
        review_step_next(caller).to_string()
    };

    let mut data = json!({
        "project": doc.id,
        "name": doc.name,
        "rev": entry.revision,
        "focus": ref_name(&focus.id, &codes),
        "focusSceneId": focus.id,
        "focusCode": focus_code,
        "counts": {
            "scenes": doc.scenes.len(),
            "layers": total_layers,
            "animations": total_anims,
            "openNotes": open_notes,
            "pendingApprovals": pending_approvals.len(),
            "activeRenders": active_renders.len(),
            "errors": err_count,
            "warnings": warn_count,
        },
        "held": hold.on,
        "waitingStop": waiting.as_ref().map(|s| &s.id),
        "step": step,
        "brief": brief_check,
        "board": board_pace,
        "page": clamped_page,
        "totalPages": total_pages,
        "recentRenders": active_renders,
    });
    if let Some(deck) = deck.filter(|deck| deck.fresh) {
        data[crate::deck_notes::DEALT_KEY] = deck.deck;
    }
    if let Some(delta) = delta_info {
        data["delta"] = delta;
    }

    Ok(ToolResponse::ok(data, lines.join("\n")).with_next(next))
}

fn review_step_next(caller: &CallerContext) -> &'static str {
    if caller.watches_video {
        "look {\"mode\":\"video\"}"
    } else {
        "look {\"mode\":\"sheet\"}"
    }
}

fn clamped_page_req(page: usize) -> usize {
    page.max(1)
}

async fn list_projects_summary(svc: &AgentService) -> Result<ToolResponse, AgentError> {
    let projects = svc.store().list_projects().await?;
    if projects.is_empty() {
        let create_call = "project {\"action\":\"create\",\"name\":\"My Video\"}";
        let text = format!("No projects yet. Create one with {create_call}.");
        return Ok(ToolResponse::ok(json!({ "projects": [] }), text).with_next(create_call));
    }
    let mut lines = vec![format!(
        "{} (none open; pass project=\"<id>\" or run project {{\"action\":\"open\",\"id\":\"<id>\"}})",
        plural(projects.len(), "project")
    )];
    for p in projects.iter().take(30) {
        let updated = p
            .updated_at
            .get(..16)
            .unwrap_or(&p.updated_at)
            .replace('T', " ");
        lines.push(format!(
            "  {} '{}' ({}, rev {}, updated {})",
            p.id,
            p.name,
            plural(p.scene_count, "scene"),
            p.revision,
            updated
        ));
    }
    if projects.len() > 30 {
        lines.push(format!("  +{} more", projects.len() - 30));
    }
    let summary: Vec<Value> = projects
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "sceneCount": p.scene_count,
                "rev": p.revision,
                "updatedAt": p.updated_at,
            })
        })
        .collect();

    Ok(
        ToolResponse::ok(json!({ "projects": summary }), lines.join("\n"))
            .with_next(format!("status {}", json!({ "project": projects[0].id }))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::{LayerType, create_document, create_layer_with_id, create_scene_with_id};
    use kino_store::global_perf_counters;
    use std::sync::Arc;

    fn assert_single_json_next(next: Option<&str>) {
        let s = next.expect("next must be Some");
        let (_, args) = s.split_once(' ').expect("next must be '<verb> <json>'");
        assert!(args.starts_with('{'), "next must be '<verb> {{...}}': {s}");
        let parsed: Value = serde_json::from_str(args).expect("next args must be valid JSON");
        assert!(parsed.is_object(), "next args must be an object: {s}");
    }

    #[tokio::test]
    async fn empty_workspace_next_uses_create_and_valid_json() {
        let dir = std::env::temp_dir().join(format!("kino-status-empty-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("open svc");
        let resp = handle_status(&svc, &json!({}), &CallerContext::for_channel("test"))
            .await
            .expect("status");
        assert_eq!(
            resp.next.as_deref(),
            Some("project {\"action\":\"create\",\"name\":\"My Video\"}")
        );
        assert_single_json_next(resp.next.as_deref());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn repeated_status_collapses_unchanged_layers_with_zero_state_writes() {
        let _perf = crate::tests::perf_gate().write().await;
        let dir = std::env::temp_dir().join(format!("kino-status-delta-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(kino_store::Store::open(&dir).expect("open store"));
        let mut doc = create_document();
        doc.id = "p-delta".to_string();
        doc.name = "Delta".to_string();
        let mut scene = create_scene_with_id("s1");
        let mut l1 = create_layer_with_id(LayerType::Text, "l1");
        l1.name = "Title".to_string();
        l1.text = "Hello".to_string();
        let mut l2 = create_layer_with_id(LayerType::Rectangle, "l2");
        l2.name = "Bg".to_string();
        scene.layers = vec![l1, l2];
        doc.scenes = vec![scene];
        store
            .create_project(doc, None)
            .await
            .expect("create project");

        let svc = AgentService::new(store.clone(), crate::ServiceConfig::new(&dir)).expect("svc");
        let caller_a = CallerContext {
            session_id: Some("sess-delta-a".to_string()),
            ..CallerContext::for_channel("test")
        };
        let caller_b = CallerContext {
            session_id: Some("sess-delta-b".to_string()),
            ..CallerContext::for_channel("test")
        };
        let anon_caller = CallerContext::for_channel("shared-chan");

        let before_first = global_perf_counters().snapshot();
        let first = handle_status(&svc, &json!({ "project": "p-delta" }), &caller_a)
            .await
            .expect("first status");
        let first_delta = global_perf_counters().snapshot().delta(&before_first);
        assert_eq!(first_delta.state_writes, 0);
        assert!(first.text.contains("Title"), "{}", first.text);
        assert!(first.data.get("delta").is_none());
        assert_single_json_next(first.next.as_deref());

        let before = global_perf_counters().snapshot();
        let second = handle_status(&svc, &json!({ "project": "p-delta" }), &caller_a)
            .await
            .expect("second status");
        let delta = global_perf_counters().snapshot().delta(&before);
        assert_eq!(delta.state_writes, 0);
        assert!(
            second.text.contains("unchanged since last status"),
            "{}",
            second.text
        );
        assert_eq!(second.data["delta"]["unchanged"], json!(true));
        assert_single_json_next(second.next.as_deref());

        // Separate session must NOT collapse against caller_a's snapshot.
        let other_sess = handle_status(&svc, &json!({ "project": "p-delta" }), &caller_b)
            .await
            .expect("caller_b status");
        assert!(other_sess.text.contains("Title"), "{}", other_sess.text);
        assert!(other_sess.data.get("delta").is_none());

        // Anonymous callers without session_id or agent_id skip delta collapsing entirely.
        let anon1 = handle_status(&svc, &json!({ "project": "p-delta" }), &anon_caller)
            .await
            .expect("anon1 status");
        let anon2 = handle_status(&svc, &json!({ "project": "p-delta" }), &anon_caller)
            .await
            .expect("anon2 status");
        assert!(anon1.data.get("delta").is_none());
        assert!(anon2.data.get("delta").is_none());
        assert!(anon2.text.contains("Title"), "{}", anon2.text);

        // full: true and fresh: true both override collapsed delta output.
        let full_resp = handle_status(
            &svc,
            &json!({ "project": "p-delta", "full": true }),
            &caller_a,
        )
        .await
        .expect("full status");
        assert!(full_resp.text.contains("Title"), "{}", full_resp.text);
        assert!(full_resp.data.get("delta").is_none());

        let fresh_resp = handle_status(
            &svc,
            &json!({ "project": "p-delta", "fresh": true }),
            &caller_a,
        )
        .await
        .expect("fresh status");
        assert!(fresh_resp.text.contains("Title"), "{}", fresh_resp.text);
        assert!(fresh_resp.data.get("delta").is_none());

        // Editing a layer invalidates the delta snapshot and surfaces only the changed layer.
        let entry = store
            .get_project_readonly("p-delta")
            .await
            .expect("get")
            .expect("exists");
        let mut updated_doc = (*entry.document).clone();
        updated_doc.scenes[0].layers[0].text = "Updated".to_string();
        store
            .update_project(
                "p-delta",
                updated_doc,
                entry.revision,
                kino_store::UpdateProjectOptions::default(),
            )
            .await
            .expect("update project");
        let after_edit = handle_status(&svc, &json!({ "project": "p-delta" }), &caller_a)
            .await
            .expect("after edit status");
        assert!(after_edit.text.contains("Updated"), "{}", after_edit.text);
        assert_eq!(after_edit.data["delta"]["unchanged"], json!(false));
        assert_eq!(after_edit.data["delta"]["changed"], json!(1));
        assert_eq!(after_edit.data["delta"]["omitted"], json!(1));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn empty_scene_with_video_media_routes_to_compose_footage() {
        let dir = std::env::temp_dir().join(format!("kino-status-vid-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(kino_store::Store::open(&dir).expect("open store"));
        let mut doc = create_document();
        doc.id = "p-vid".to_string();
        doc.name = "Footage".to_string();
        doc.scenes = vec![create_scene_with_id("s1")];
        store
            .create_project(doc.clone(), None)
            .await
            .expect("create project");

        let svc = AgentService::new(store, crate::ServiceConfig::new(&dir)).expect("svc");

        // Text/brand-only empty scene routes to compose beats.
        let text_next = empty_scene_next(&svc, &doc);
        assert_single_json_next(Some(&text_next));
        assert!(text_next.contains("\"beats\""), "{text_next}");

        // Non-video media (image/audio) in p-vid must still route to compose beats.
        let img_id = format!("{}.png", uuid::Uuid::new_v4());
        let img_rec = kino_store::MediaRecord {
            id: img_id.clone(),
            src: Some(format!("/api/media/{img_id}")),
            name: Some("photo.png".to_string()),
            mime: Some("image/png".to_string()),
            size: Some(8),
            project_id: Some("p-vid".to_string()),
            used_in_projects: None,
            extra: Default::default(),
        };
        svc.media()
            .write_record(&img_id, &img_rec)
            .await
            .expect("write image record");
        let img_next = empty_scene_next(&svc, &doc);
        assert!(img_next.contains("\"beats\""), "{img_next}");

        // Video media belonging only to p-other must NOT leak into p-vid's next suggestion.
        let other_media_id = format!("{}.mp4", uuid::Uuid::new_v4());
        let other_rec = kino_store::MediaRecord {
            id: other_media_id.clone(),
            src: Some(format!("/api/media/{other_media_id}")),
            name: Some("other.mp4".to_string()),
            mime: Some("video/mp4".to_string()),
            size: Some(8),
            project_id: Some("p-other".to_string()),
            used_in_projects: None,
            extra: Default::default(),
        };
        svc.media()
            .write_record(&other_media_id, &other_rec)
            .await
            .expect("write other video record");
        let isolated_next = empty_scene_next(&svc, &doc);
        assert!(
            isolated_next.contains("\"beats\"") && !isolated_next.contains(&other_media_id),
            "cross-project leak: {isolated_next}"
        );

        // With video media allowed in p-vid, routes directly to compose footage.
        let media_id = format!("{}.mp4", uuid::Uuid::new_v4());
        let rec = kino_store::MediaRecord {
            id: media_id.clone(),
            src: Some(format!("/api/media/{media_id}")),
            name: Some("clip.mp4".to_string()),
            mime: Some("video/mp4".to_string()),
            size: Some(8),
            project_id: Some("p-vid".to_string()),
            used_in_projects: None,
            extra: Default::default(),
        };
        svc.media()
            .write_record(&media_id, &rec)
            .await
            .expect("write video record");

        let vid_next = empty_scene_next(&svc, &doc);
        assert_single_json_next(Some(&vid_next));
        assert!(vid_next.contains("\"compose\""), "{vid_next}");
        assert!(vid_next.contains("\"footage\""), "{vid_next}");
        assert!(vid_next.contains(&media_id), "{vid_next}");

        // End-to-end handle_status also always emits a valid-JSON next call.
        let resp = handle_status(
            &svc,
            &json!({ "project": "p-vid" }),
            &CallerContext::for_channel("test"),
        )
        .await
        .expect("status");
        assert_single_json_next(resp.next.as_deref());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_routes_review_step_by_watches_video_capability() {
        let plain = CallerContext::default();
        assert_eq!(review_step_next(&plain), "look {\"mode\":\"sheet\"}");
        assert_single_json_next(Some(review_step_next(&plain)));

        let watcher = CallerContext {
            watches_video: true,
            ..Default::default()
        };
        assert_eq!(review_step_next(&watcher), "look {\"mode\":\"video\"}");
        assert_single_json_next(Some(review_step_next(&watcher)));
    }

    #[tokio::test]
    async fn empty_scene_next_includes_all_three_imported_project_videos() {
        let dir = std::env::temp_dir().join(format!("kino-status-3vid-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(kino_store::Store::open(&dir).expect("open store"));
        let mut doc = create_document();
        doc.id = "p-three".to_string();
        doc.name = "Three Clips".to_string();
        doc.scenes = vec![create_scene_with_id("s1")];
        store
            .create_project(doc.clone(), None)
            .await
            .expect("create project");
        let svc = AgentService::new(store, crate::ServiceConfig::new(&dir)).expect("svc");

        let mut expected_ids = Vec::new();
        for (name, ext) in [
            ("alpha.mp4", "mp4"),
            ("beta.mov", "mov"),
            ("gamma.webm", "webm"),
        ] {
            let id = format!("{}.{ext}", uuid::Uuid::new_v4());
            let rec = kino_store::MediaRecord {
                id: id.clone(),
                src: Some(format!("/api/media/{id}")),
                name: Some(name.to_string()),
                mime: Some("video/mp4".to_string()),
                size: Some(16),
                project_id: Some("p-three".to_string()),
                used_in_projects: None,
                extra: Default::default(),
            };
            svc.media()
                .write_record(&id, &rec)
                .await
                .expect("write video");
            expected_ids.push(id);
        }
        // Also write an unrelated project's video to prove isolation still holds.
        let other_id = format!("{}.mp4", uuid::Uuid::new_v4());
        svc.media()
            .write_record(
                &other_id,
                &kino_store::MediaRecord {
                    id: other_id.clone(),
                    src: Some(format!("/api/media/{other_id}")),
                    name: Some("other.mp4".to_string()),
                    mime: Some("video/mp4".to_string()),
                    size: Some(16),
                    project_id: Some("p-other".to_string()),
                    used_in_projects: None,
                    extra: Default::default(),
                },
            )
            .await
            .expect("write other video");

        let next = empty_scene_next(&svc, &doc);
        assert_single_json_next(Some(&next));
        let (_, args) = next.split_once(' ').expect("verb json");
        let parsed: Value = serde_json::from_str(args).expect("json");
        let footage = parsed["ops"][0]["footage"]
            .as_array()
            .expect("footage array");
        let got: Vec<&str> = footage.iter().filter_map(Value::as_str).collect();
        assert_eq!(got.len(), 3, "expected all 3 videos: {next}");
        for id in &expected_ids {
            assert!(got.contains(&id.as_str()), "missing {id} in {got:?}");
        }
        assert!(
            !got.contains(&other_id.as_str()),
            "cross-project leak: {got:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_move_guides_board_rough_color_sound_reopened_and_lapsed_stops() {
        let mut doc = create_document();
        doc.scenes[0]
            .layers
            .push(create_layer_with_id(LayerType::Text, "t1"));
        let built = crate::brief_save::Video {
            doc: Some(&doc),
            picture: &crate::order::NoFiles,
        };
        let mut state = kino_store::AgentState::default();
        state.stops.push(json!({
            "id": "C1", "kind": "board", "status": "approved", "rev": 2
        }));

        // After board approved -> rough stop
        let (dir, step, call) = status_move(&state, &built, Some("rough"));
        assert!(dir.contains("C1 board approved"), "{dir}");
        assert!(step.contains("rough"), "{step}");
        assert_eq!(
            call.expect("rough call")["input"],
            json!({ "action": "checkpoint", "id": "rough" })
        );

        // After rough approved -> color stop
        state.stops.push(json!({
            "id": "C2", "kind": "rough", "status": "approved", "rev": 3
        }));
        let (dir, step, call) = status_move(&state, &built, Some("color"));
        assert!(dir.contains("C2 rough approved"), "{dir}");
        assert!(step.contains("color"), "{step}");
        assert_eq!(
            call.expect("color call")["input"],
            json!({ "action": "checkpoint", "id": "color" })
        );

        // After color approved -> sound stop
        state.stops.push(json!({
            "id": "C3", "kind": "color", "status": "approved", "rev": 4
        }));
        let (dir, step, call) = status_move(&state, &built, Some("sound"));
        assert!(dir.contains("C3 color approved"), "{dir}");
        assert!(step.contains("sound"), "{step}");
        assert_eq!(
            call.expect("sound call")["input"],
            json!({ "action": "checkpoint", "id": "sound" })
        );

        // Reopened earlier stop (rough cleared while color was approved) surfaces rough again.
        state.stops[1]["status"] = json!("cleared");
        let (dir, step, call) = status_move(&state, &built, Some("rough"));
        assert!(dir.contains("C2 rough reopened"), "{dir}");
        assert!(step.contains("ask rough again"), "{step}");
        assert_eq!(call.expect("check call")["tool"], "check");

        // Lapsed storyboard approval surfaces board again directly.
        state
            .boards
            .push(json!({ "stop": "C1", "lapsed": { "rev": 5 } }));
        let (dir, step, call) = status_move(&state, &built, Some("board"));
        assert!(dir.contains("C1 board changed since approved"), "{dir}");
        assert!(step.contains("ask board again"), "{step}");
        assert_eq!(
            call.expect("board re-ask")["input"],
            json!({ "action": "checkpoint", "id": "board" })
        );
    }
}
