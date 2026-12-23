//! Try rounds made into clips, and `look {mode:"try"}`. A round of try or sketch options has
//! each option's ops applied to a copy of the project (nothing saved; a refused option refuses
//! the whole round), then each option is rendered, one after another in the background, as a
//! short draft mp4 of the stretch around the moment (`<data>/agent/try/<project>/T1-A.mp4`), for
//! the app to play. `look try` draws an option's frames straight from the same ops applied to the
//! round's revision, so no clip is decoded again.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kino_render_gpu::look::{TILE_LONG_EDGE, TIMES_MOST, compose_sheet, sheet_times, tile_size};
use kino_schema::{Document, Scene};
use kino_store::AgentState;
use serde_json::{Value, json};

use crate::AgentService;
use crate::call_target::call_scene;
use crate::edit::apply_agent_ops;
use crate::look::{cache_picture, render_times};
use crate::look_frames::tile;
use crate::look_plan::{Every, columns_for, sec};
use crate::refs::{RefResolver, assign_codes};
use crate::render::{DRAFT_FPS, draft_size, level_stretch, render_stretch};
use crate::stage_media::StageMedia;
use crate::translate::translate_operations;
use crate::types::{AgentError, ToolResponse};

/// Seconds on each side of the moment a try round shows: 2 s in all.
pub const TRY_AROUND: f64 = 1.0;
/// Frames in one option's sheet.
const SHEET_FRAMES: usize = 12;
/// The words of a look at one option, from the clip times it drew.
type Words = Box<dyn Fn(&[f64]) -> String + Send>;

/// The clip file of one option.
pub fn clip_name(round: &str, letter: &str) -> String {
    format!("{round}-{letter}.mp4")
}

/// The folder holding a project's try clips.
pub fn clips_dir(data_dir: &Path, project_id: &str) -> PathBuf {
    data_dir.join("agent").join("try").join(project_id)
}

/// True when every op in `ops` is already a canonical Layer-1 `kino_ops` engine operation
/// (such as operations emitted by `kino_blocks::compile_direction_dna`).
pub(crate) fn is_canonical_engine_ops(ops: &[Value]) -> bool {
    const ENGINE_TYPES: &[&str] = &[
        "add_scene",
        "update_scene",
        "delete_scene",
        "add_layer",
        "update_layer",
        "delete_layer",
        "add_animation",
        "update_animation",
        "delete_animation",
        "set_cues",
    ];
    !ops.is_empty()
        && ops.iter().all(|op| {
            op.get("op").is_none()
                && op
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| ENGINE_TYPES.contains(&t))
        })
}

/// The project with `ops` applied, as edit applies them, without saving, and the fonts they name
/// loaded. `Err`: the refusal's first line.
pub(crate) async fn document_with(
    svc: &AgentService,
    doc: &Document,
    state: &AgentState,
    scene_id: &str,
    ops: &[Value],
) -> Result<Document, String> {
    if ops.is_empty() {
        return Ok(doc.clone());
    }
    if is_canonical_engine_ops(ops) {
        let mut working = doc.clone();
        let mut ops = ops.to_vec();
        let adds = |prefix: &str| {
            ops.iter().any(|op| {
                op["type"] == "add_layer"
                    && (op["properties"]["id"].as_str()).is_some_and(|id| id.starts_with(prefix))
            })
        };
        // A sketch is a whole new cut. An audition brings only sound, so only the sound it
        // replaces goes, and a cut longer than it keeps its length. Other ops change what is
        // there.
        let (cut, audition) = (adds("dna-"), adds("sound-audition-"));
        let song = adds("sound-audition-music");
        if cut {
            crate::footage_compose::clear_earlier_cut(&mut working, scene_id, true)?;
        }
        if let Some(scene) = working.scenes.iter_mut().find(|s| s.id == scene_id)
            && (cut || audition)
        {
            crate::footage_compose::clear_replaced_sound(scene, song);
            for op in ops
                .iter_mut()
                .filter(|op| audition && op["type"] == "update_scene")
            {
                if let Some(length) = op.pointer_mut("/properties/duration")
                    && length.as_f64().is_some_and(|own| own < scene.duration)
                {
                    *length = json!(scene.duration);
                }
            }
        }
        let applied =
            kino_ops::apply_operations(&working, &ops, &kino_ops::OperationContext::default())
                .map_err(|e| first_line(&e.to_string()))?;
        return Ok(crate::face_at_call::with_faces(svc, doc, applied.document).await);
    }
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let mut resolver = RefResolver::new(doc, &codes);
    let mut normalized = Vec::with_capacity(ops.len());
    for raw in ops {
        if let Some(mut obj) = raw.as_object().cloned()
            && obj
                .get("op")
                .or_else(|| obj.get("type"))
                .and_then(Value::as_str)
                == Some("compose")
            && obj
                .get("from")
                .and_then(Value::as_str)
                .is_some_and(|f| f.eq_ignore_ascii_case("dna"))
        {
            crate::footage_compose::prepare_dna(&mut obj, doc, &mut resolver)
                .map_err(|e| first_line(&e))?;
            normalized.push(Value::Object(obj));
        } else {
            normalized.push(raw.clone());
        }
    }
    let translated = translate_operations(doc, &mut resolver, scene_id, &normalized)
        .map_err(|e| first_line(&e.to_string()))?;
    let applied = Box::pin(apply_agent_ops(
        svc,
        doc,
        &resolver,
        state,
        scene_id,
        &translated.operations,
        &translated.sources,
    ))
    .await
    .map_err(|refused| first_line(&refused.message))?;
    Ok(crate::face_at_call::with_faces(svc, doc, applied.document).await)
}

fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect()
}

/// What a new round renders: the revision it starts from, its scene and stretch, and each
/// option's document.
pub(crate) struct PreparedRound {
    pub rev: u64,
    pub scene_id: String,
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub sound: bool,
    pub documents: Vec<Arc<Document>>,
    /// The fonts the options name that could not be loaded, as the end of the answer's text.
    pub missing_fonts: String,
}

/// Reads the scene and stretch of a try or sketch round and applies each option's ops to a copy
/// of the project. `None`: a question round, which has no clips.
pub(crate) async fn prepare_round(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<Option<PreparedRound>, AgentError> {
    let options = input
        .get("options")
        .or_else(|| input.get("variants"))
        .and_then(Value::as_array);
    let sketch = input.get("from").is_some() && input.get("to").is_some();
    let kind = input.get("kind").and_then(Value::as_str);
    let has_ops = options.is_some_and(|o| {
        o.iter().any(|o| {
            o.get("ops")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty())
                || (kind != Some("sound") && o.get("ops").is_some())
        })
    });
    let try_kind = match kind {
        Some(kind) => kind == "try" || kind == "sketch" || (kind == "sound" && has_ops),
        None => sketch || has_ops,
    };
    let Some(options) = options.filter(|_| try_kind) else {
        return Ok(None);
    };
    let Some(entry) = svc.store().get_project_readonly(project_id).await? else {
        return Err(AgentError::NotFound(format!(
            "Project \"{project_id}\" not found."
        )));
    };
    let doc = &entry.document;
    let state = svc.agent_state().read(project_id).await?;
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let scene = call_scene(doc, &codes, input, doc.scenes.first())?;
    let mut documents = Vec::with_capacity(options.len());
    for (index, option) in options.iter().enumerate() {
        let ops = match option.get("ops") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(ops)) => ops.clone(),
            Some(_) => {
                return Err(AgentError::InvalidInput(format!(
                    "options[{index}].ops is a list of edit ops ([] keeps the video as it is)."
                )));
            }
        };
        let made = Box::pin(document_with(svc, doc, &state, &scene.id, &ops))
            .await
            .map_err(|why| {
                let letter = crate::tries::TRY_LETTERS.get(index).copied().unwrap_or("?");
                let name = option.get("name").and_then(Value::as_str).unwrap_or(letter);
                AgentError::InvalidInput(format!("option {letter} ({name}) was refused: {why}"))
            })?;
        documents.push(Arc::new(made));
    }
    let effective_duration = documents
        .iter()
        .filter_map(|d| d.scenes.iter().find(|s| s.id == scene.id))
        .map(|s| s.duration)
        .fold(scene.duration, f64::max);
    let (at, from, to) = if sketch {
        let from = input["from"]
            .as_f64()
            .unwrap_or(0.0)
            .clamp(0.0, effective_duration);
        let to = input["to"]
            .as_f64()
            .unwrap_or(effective_duration)
            .clamp(from, effective_duration);
        if to - from < 1.0 / DRAFT_FPS {
            return Err(AgentError::InvalidInput(format!(
                "from and to are a stretch of the scene in seconds, 0 to {} (the scene's length), to after from.",
                sec(effective_duration)
            )));
        }
        (from, from, to)
    } else {
        let at = input
            .get("at")
            .or_else(|| input.get("time"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if !(0.0..=effective_duration).contains(&at) {
            return Err(AgentError::InvalidInput(format!(
                "at is the moment in seconds, 0 to {} (the scene's length).",
                sec(effective_duration)
            )));
        }
        // 2 s around the moment, moved inside the scene near its start or end.
        let from = (at - TRY_AROUND)
            .min(effective_duration - TRY_AROUND * 2.0)
            .max(0.0);
        let to = effective_duration.min(from + TRY_AROUND * 2.0);
        (at, from, to)
    };
    let missing_fonts = crate::face_at_call::missing_line(svc, doc, documents.iter().map(|d| &**d))
        .map_or_else(String::new, |line| format!(" {line}"));
    Ok(Some(PreparedRound {
        missing_fonts,
        rev: entry.revision,
        scene_id: scene.id.clone(),
        at: sec(at),
        from: sec(from),
        to: sec(to),
        sound: sketch || kind == Some("sound"),
        documents,
    }))
}

/// Puts what the clips need on a new round: its revision, scene, stretch, status `rendering` and
/// every option not ready yet.
pub(crate) fn mark_rendering(round: &mut Value, prepared: &PreparedRound) {
    round["rev"] = json!(prepared.rev);
    round["sceneId"] = json!(prepared.scene_id);
    round["at"] = json!(prepared.at);
    round["from"] = json!(prepared.from);
    round["to"] = json!(prepared.to);
    round["status"] = json!("rendering");
    if prepared.sound {
        round["sketch"] = json!(true);
    }
    for option in round["options"].as_array_mut().into_iter().flatten() {
        option["ready"] = json!(false);
    }
}

/// Renders the options one after another in the background, each shown as soon as it is ready.
/// With fewer than 2 clips made the round fails, and the inbox says why.
pub(crate) fn spawn_render(
    svc: &AgentService,
    project_id: String,
    round_id: String,
    prepared: PreparedRound,
) -> tokio::task::JoinHandle<()> {
    let svc = svc.clone();
    crate::background::spawn(async move {
        if !svc.config().data_dir.is_dir() {
            return;
        }
        let folder = clips_dir(&svc.config().data_dir, &project_id);
        sweep(&svc, &project_id, &folder).await;
        // Sketches with sound play at the saved references' loudness when one is measured, as a
        // render's "auto" (the original's sketchLoudness): read once for the round.
        let refs = if prepared.sound {
            match svc.agent_state().read(&project_id).await {
                Ok(state) => crate::references::saved_loudness(&svc.config().data_dir, &state),
                Err(_) => Vec::new(),
            }
        } else {
            Vec::new()
        };
        // The loudness the round asked for (the references' median), kept on the round once a
        // clip's sound was heard (the original's found.loudness).
        let mut asked = asked_loudness(&refs);
        let mut heard = false;
        let mut made = 0;
        // One clip, rendered on a worker thread: its leveling's facts and, when nothing was asked
        // and it has sound, its heard loudness.
        let render_one = |index: usize| {
            let letter = crate::tries::TRY_LETTERS[index];
            let output = folder.join(clip_name(&round_id, letter));
            let job_svc = svc.clone();
            let document = Arc::clone(&prepared.documents[index]);
            let scene_id = prepared.scene_id.clone();
            let stretch = (prepared.from, prepared.to);
            let sound = prepared.sound.then(|| refs.clone());
            let measure = asked.is_none();
            async move {
                tokio::task::spawn_blocking(move || {
                    let leveled = render_stretch(
                        &job_svc,
                        document,
                        &scene_id,
                        stretch,
                        &output,
                        sound.as_deref(),
                    )?;
                    let lufs = leveled
                        .is_some()
                        .then(|| measure.then(|| crate::ref_heard::file_lufs(&output)))
                        .flatten()
                        .flatten();
                    Ok::<_, String>((leveled, lufs))
                })
                .await
                .unwrap_or_else(|e| Err(format!("the render stopped: {e}")))
            }
        };
        let mut lufs_of: Vec<Option<f64>> = vec![None; prepared.documents.len()];
        for (index, lufs) in lufs_of.iter_mut().enumerate() {
            let result = render_one(index).await;
            if let Ok((leveled, heard_lufs)) = &result {
                made += 1;
                heard |= leveled.is_some();
                *lufs = *heard_lufs;
            }
            update_round(&svc, &project_id, &round_id, |round, _| {
                if let Some(option) = round["options"].get_mut(index) {
                    match &result {
                        Ok(_) => option["ready"] = json!(true),
                        Err(why) => option["error"] = json!(first_line(why)),
                    }
                }
            })
            .await;
        }
        // Without a measured reference, the sketches play at the loudest one's level (the
        // original's render): the quieter ones get it by their sound alone (levelClip), their
        // video stream copied.
        if asked.is_none()
            && let Some(lufs) = loudest_level(&lufs_of)
        {
            for (index, _) in lufs_of
                .iter()
                .enumerate()
                .filter(|(_, heard)| heard.is_some_and(|h| h < lufs - SAME_LOUDNESS_LU))
            {
                let letter = crate::tries::TRY_LETTERS[index];
                let clip = folder.join(clip_name(&round_id, letter));
                let (job_svc, document) = (svc.clone(), Arc::clone(&prepared.documents[index]));
                let (scene_id, stretch) = (prepared.scene_id.clone(), (prepared.from, prepared.to));
                // A fixed level reads no reference.
                let leveled = tokio::task::spawn_blocking(move || {
                    level_stretch(&job_svc, &document, &scene_id, stretch, &clip, &[], lufs)
                })
                .await
                .unwrap_or_else(|e| Err(format!("the sound could not be leveled: {e}")));
                if let Err(why) = leveled {
                    update_round(&svc, &project_id, &round_id, |round, _| {
                        if let Some(option) = round["options"].get_mut(index) {
                            option["error"] = json!(first_line(&why));
                        }
                    })
                    .await;
                }
            }
            asked = Some(json!({ "lufs": lufs, "why": "the loudest sketch's level" }));
        }
        update_round(&svc, &project_id, &round_id, |round, state| {
            if let Some(asked) = asked.filter(|_| heard) {
                round["loudness"] = asked;
            }
            if round["status"] != "rendering" {
                return;
            }
            if made >= 2 {
                round["status"] = json!("waiting");
                return;
            }
            round["status"] = json!("failed");
            round["error"] = json!("fewer than 2 options could be rendered");
            let why = round["options"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|option| option["error"].as_str())
                .unwrap_or("fewer than 2 options could be rendered")
                .to_string();
            let id = round["id"].as_str().unwrap_or("?");
            let question = round["question"].as_str().unwrap_or("");
            state.inbox.push(json!({
                "kind": "try",
                "text": format!("try {id} \"{question}\" could not be shown: {why}."),
            }));
        })
        .await;
    })
}

/// Loudness tolerance (LU) within which a sketch clip does not need re-leveling.
const SAME_LOUDNESS_LU: f64 = 0.5;

/// The level a round without a measured reference levels its sketches to: the loudest heard one,
/// kept inside the loudness range; `None` when no sketch's sound was heard.
pub(crate) fn loudest_level(heard: &[Option<f64>]) -> Option<f64> {
    let (low, high) = crate::loudness::LOUDNESS_RANGE;
    heard
        .iter()
        .flatten()
        .copied()
        .filter(|lufs| lufs.is_finite())
        .reduce(f64::max)
        .map(|loudest| loudest.clamp(low, high))
}

/// Target loudness for a sketch round's clips: the saved
/// references' lead (`{lufs, why}`, their median as a render's "auto"), none when none is measured.
pub(crate) fn asked_loudness(refs: &[crate::loudness::RefLoudness]) -> Option<Value> {
    let lead = crate::loudness::reference_lead(refs)?;
    let mut asked = json!({ "lufs": lead.target_lufs });
    if let Some(why) = lead.why {
        asked["why"] = json!(why);
    }
    Some(asked)
}

/// Changes one kept round and tells the app.
async fn update_round(
    svc: &AgentService,
    project_id: &str,
    round_id: &str,
    change: impl FnOnce(&mut Value, &mut AgentState),
) {
    let mut changed = None;
    let saved = svc
        .agent_state()
        .update(project_id, |state| {
            let mut rounds = state.extra.get("tries").cloned().unwrap_or(json!([]));
            if let Some(round) = rounds
                .as_array_mut()
                .and_then(|r| r.iter_mut().find(|r| r["id"] == round_id))
            {
                change(round, state);
                changed = Some(round.clone());
                state.extra.insert("tries".to_string(), rounds);
            }
        })
        .await;
    if let (Ok(_), Some(round)) = (saved, changed) {
        svc.emit_event(json!({ "type": "try_updated", "projectId": project_id, "round": round }));
    }
}

/// Keeps only the clips of rounds still kept (12 at most), so the folder never grows past them.
async fn sweep(svc: &AgentService, project_id: &str, folder: &Path) {
    if !svc.config().data_dir.is_dir() {
        return;
    }
    let _ = std::fs::create_dir_all(folder);
    let Ok(state) = svc.agent_state().read(project_id).await else {
        return;
    };
    let kept: Vec<String> = crate::tries::list_tries(&state)
        .iter()
        .filter_map(|round| round["id"].as_str().map(ToString::to_string))
        .collect();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let round = name.split('-').next().unwrap_or_default();
        if !kept.iter().any(|id| id == round) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

// ---- look {mode:"try"} ---------------------------------------------------------------------

fn not_found(text: String) -> AgentError {
    AgentError::NotFound(text)
}

fn bad(text: impl Into<String>) -> AgentError {
    AgentError::InvalidInput(text.into())
}

/// One option of a round, made ready to draw: its document and scene.
struct Drawn {
    letter: String,
    doc: Arc<Document>,
    scene: Scene,
}

/// `look {mode:"try", option?, round?, t | from/to | times | every, width?}`: one row per ready
/// option, or one option's sheet, frame or chosen frames, in clip seconds.
pub(crate) async fn look_try(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    state: &AgentState,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let all = crate::tries::list_tries(state);
    let rounds: Vec<&Value> = all.iter().filter(|r| r["kind"] != "question").collect();
    if rounds.is_empty() {
        return Err(not_found(
            "No try round in this project yet. Start one with notes {action:\"try\", ...}."
                .to_string(),
        ));
    }
    let text_of = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let mut wanted_round = text_of("round").or_else(|| text_of("id"));
    let mut wanted_option = text_of("option").or_else(|| text_of("ref"));
    if let Some(raw) = wanted_option.clone() {
        let upper = raw.to_ascii_uppercase();
        let is_round = |s: &str| {
            s.len() > 1 && s.starts_with('T') && s[1..].bytes().all(|b| b.is_ascii_digit())
        };
        if let Some((round, letter)) = upper.split_once('-')
            && is_round(round)
            && ["A", "B", "C", "D"].contains(&letter)
        {
            wanted_round.get_or_insert_with(|| round.to_string());
            wanted_option = Some(letter.to_string());
        } else if wanted_round.is_none() && is_round(&upper) {
            wanted_round = Some(upper);
            wanted_option = None;
        }
    }
    let latest = *rounds.last().expect("not empty");
    let round = match &wanted_round {
        Some(id) => all
            .iter()
            .find(|r| {
                r["id"]
                    .as_str()
                    .is_some_and(|rid| rid.eq_ignore_ascii_case(id))
            })
            .ok_or_else(|| {
                let ids: Vec<&str> = rounds.iter().filter_map(|r| r["id"].as_str()).collect();
                not_found(format!(
                    "No try round \"{id}\". Rounds: {}.",
                    ids.join(", ")
                ))
            })?,
        None => latest,
    };
    let round_id = round["id"].as_str().unwrap_or("?").to_string();
    if round["kind"] == "question" {
        return Err(bad(format!(
            "{round_id} is a question round, not a try round of clips."
        )));
    }
    let options: Vec<&Value> = round["options"].as_array().into_iter().flatten().collect();
    let (from, to) = (
        round["from"].as_f64().unwrap_or(0.0),
        round["to"].as_f64().unwrap_or(0.0),
    );
    let scene_span = if from > 0.0 {
        format!(", scene {}-{} s", sec(from), sec(to))
    } else {
        String::new()
    };
    let letter_of = |o: &Value| o["letter"].as_str().unwrap_or("?").to_string();
    let name_of = |o: &Value| o["name"].as_str().unwrap_or("").to_string();
    let treatment_tag = |o: &Value| match o["treatment"].as_str() {
        Some(t) => format!("treatment {t}, "),
        None => String::new(),
    };
    let ready_check = |o: &Value| -> Result<(), AgentError> {
        let (letter, name) = (letter_of(o), name_of(o));
        if let Some(why) = o["error"].as_str() {
            return Err(AgentError::Internal(format!(
                "try {round_id} option {letter} ({name}) failed: {why}"
            )));
        }
        if o["ready"] != true {
            return Err(bad(format!(
                "try {round_id} option {letter} ({name}) is still rendering; look again once it is ready."
            )));
        }
        let clip =
            clips_dir(&svc.config().data_dir, project_id).join(clip_name(&round_id, &letter));
        if !clip.is_file() {
            return Err(not_found(format!(
                "The clip file for {round_id} option {letter} is no longer on disk."
            )));
        }
        Ok(())
    };
    // The round's own revision, with each option's ops, as its clips were rendered.
    let basis = match round["rev"].as_u64() {
        Some(r) if r != rev => svc.store().get_project_revision(project_id, r).await?,
        _ => None,
    };
    let current;
    let basis = match basis {
        Some(doc) => doc,
        None => {
            current = svc
                .store()
                .get_project_readonly(project_id)
                .await?
                .ok_or_else(|| not_found(format!("Project \"{project_id}\" not found.")))?;
            current.document.as_ref().clone()
        }
    };
    let scene_id = round["sceneId"]
        .as_str()
        .map(ToString::to_string)
        .or_else(|| basis.scenes.first().map(|s| s.id.clone()))
        .unwrap_or_default();
    let draw = |option: &Value| {
        let ops: Vec<Value> = option["ops"].as_array().cloned().unwrap_or_default();
        let letter = letter_of(option);
        let (basis, scene_id) = (&basis, scene_id.clone());
        async move {
            let doc = Box::pin(document_with(svc, basis, state, &scene_id, &ops))
                .await
                .map_err(|why| {
                    AgentError::Internal(format!("option {letter} was refused: {why}"))
                })?;
            let scene = doc
                .scenes
                .iter()
                .find(|s| s.id == scene_id)
                .cloned()
                .ok_or_else(|| not_found(format!("scene {scene_id} is not in this project")))?;
            Ok::<_, AgentError>(Drawn {
                letter,
                doc: Arc::new(doc),
                scene,
            })
        }
    };
    let width_asked = input.get("width").and_then(Value::as_f64);
    let tile_edge = width_asked.map_or(TILE_LONG_EDGE, |w| w.clamp(96.0, 480.0).round() as u32);
    let duration = (to - from).max(0.01);
    let last = (duration - 1.0 / DRAFT_FPS).max(0.0);
    let data_dir = svc.config().data_dir.clone();
    let media = StageMedia::new(svc.media());
    let pid = project_id.to_string();

    let Some(needle) = wanted_option else {
        let ready: Vec<&Value> = options
            .iter()
            .copied()
            .filter(|o| o["ready"] == true && o["error"].is_null())
            .collect();
        if ready.is_empty() {
            if round["status"] == "rendering" {
                return Err(bad(format!(
                    "try {round_id} is still rendering; no option clip is ready yet."
                )));
            }
            let why = round["error"].as_str().unwrap_or("failed");
            return Err(AgentError::Internal(format!(
                "try {round_id} has no rendered option clips ({why})."
            )));
        }
        let mut drawn = Vec::with_capacity(ready.len());
        for option in &ready {
            ready_check(option)?;
            drawn.push(draw(option).await?);
        }
        let shares = [0.1, 0.35, 0.65, 0.9];
        let times: Vec<f64> = shares
            .iter()
            .map(|s| sec((duration * s).min(last)))
            .collect();
        let summary: Vec<String> = options
            .iter()
            .map(|o| {
                let status = match o["error"].as_str() {
                    Some(why) => format!(" [failed: {why}]"),
                    None if o["ready"] != true => " [rendering]".to_string(),
                    None => String::new(),
                };
                format!(
                    "{} ({}{}){status}",
                    letter_of(o),
                    treatment_tag(o),
                    name_of(o)
                )
            })
            .collect();
        let text = format!(
            "try {round_id} ({}, {} s{scene_span}): one row per ready option at 10/35/65/90%: {}. look {{mode:\"try\", option:\"{}\"}} shows 12 frames of one (or t, from/to, times, every).",
            if round["kind"] == "sound" {
                "sound auditions"
            } else if round["sketch"] == true {
                "sketches"
            } else {
                "options"
            },
            sec(to - from),
            summary.join("; "),
            letter_of(ready[0]),
        );
        let extra = json!({
            "round": round_id,
            "options": options.iter().map(|o| {
                let mut v = json!({ "letter": letter_of(o), "name": name_of(o), "ready": o["ready"] == true });
                if let Some(t) = o.get("treatment") { v["treatment"] = t.clone(); }
                if let Some(e) = o.get("error") { v["error"] = e.clone(); }
                v
            }).collect::<Vec<_>>(),
        });
        return tokio::task::spawn_blocking(move || {
            let mut tiles = Vec::new();
            let (w, h, _) = tile_size(drawn[0].scene.width, drawn[0].scene.height, tile_edge);
            for one in &drawn {
                let at: Vec<f64> = times.iter().map(|t| from + t).collect();
                let (frames, ..) =
                    render_times(&media, &one.doc, &one.scene, &at, tile_edge, false)?;
                for (frame, time) in frames.into_iter().zip(&times) {
                    tiles.push(tile(frame, format!("{} · {time}s", one.letter), (w, h))?);
                }
            }
            let page = compose_sheet(&tiles, 4, w, h)?;
            answer(&data_dir, &pid, rev, &[page], text, extra)
        })
        .await
        .map_err(|e| AgentError::Internal(format!("look worker failed: {e}")))?;
    };

    let upper = needle.to_ascii_uppercase();
    let option = options
        .iter()
        .copied()
        .find(|o| o["letter"].as_str() == Some(upper.as_str()))
        .or_else(|| {
            options.iter().copied().find(|o| {
                o["treatment"]
                    .as_str()
                    .is_some_and(|t| t.eq_ignore_ascii_case(&needle))
            })
        })
        .or_else(|| {
            options
                .iter()
                .copied()
                .find(|o| name_of(o).eq_ignore_ascii_case(&needle))
        })
        .ok_or_else(|| {
            let listed: Vec<String> = options
                .iter()
                .map(|o| format!("{} ({})", letter_of(o), name_of(o)))
                .collect();
            not_found(format!(
                "try {round_id} has no option \"{needle}\". Options: {}.",
                listed.join(", ")
            ))
        })?;
    ready_check(option)?;
    let drawn = draw(option).await?;
    let (cw, ch) = draft_size(&drawn.scene);
    let title = format!(
        "{round_id} {} ({}{}; {} s{scene_span}, {cw}×{ch})",
        drawn.letter,
        treatment_tag(option),
        name_of(option),
        sec(duration)
    );
    let clamp = |time: f64| -> Result<f64, AgentError> {
        if !time.is_finite() || time < 0.0 {
            return Err(bad(
                "t is clip seconds from the start of the sketch (0 or more).",
            ));
        }
        Ok(sec(time.min(duration)))
    };
    let letter = drawn.letter.clone();
    let round_field = (round["id"] != latest["id"]).then(|| round_id.clone());
    let mut extra = json!({ "round": round_id, "option": letter });

    let times_given = input.get("times").and_then(Value::as_array);
    let every = match input.get("every").filter(|v| !v.is_null()) {
        Some(value) => Some(Every::of(value).ok_or_else(|| bad(Every::HELP))?),
        None => None,
    };
    let (times, edge, text_of_times): (Vec<f64>, u32, Words) = if times_given.is_some()
        || every.is_some()
    {
        let (times, rest, asked, every_n) = if let Some(list) = times_given {
            let mut times = Vec::with_capacity(list.len());
            for time in list {
                match time.as_f64() {
                    Some(t) if t.is_finite() && t >= 0.0 => times.push(clamp(t)?),
                    _ => {
                        return Err(bad(
                            "times is a list of clip seconds (0 or more), such as [0.5, 1.5, 3].",
                        ));
                    }
                }
            }
            let rest = times.split_off(times.len().min(TIMES_MOST));
            let count = times.len() + rest.len();
            let asked = if count == 1 {
                "1 chosen time".to_string()
            } else {
                format!("{count} chosen times")
            };
            (times, rest, asked, None)
        } else {
            let every = every.unwrap_or(Every::Frames(1));
            let start = input
                .get("from")
                .or_else(|| input.get("t"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .clamp(0.0, last);
            let end = input
                .get("to")
                .and_then(Value::as_f64)
                .unwrap_or(last)
                .clamp(start, last);
            let (times, rest) = every.times(start, end, TIMES_MOST, DRAFT_FPS);
            let (asked, step) = match every {
                Every::Frames(1) => ("every frame".to_string(), json!(1)),
                Every::Frames(n) => (format!("every {n}th frame"), json!(n)),
                Every::Seconds(s) => (format!("every {s}s"), json!(format!("{s}s"))),
            };
            (
                times,
                rest.into_iter().collect(),
                asked,
                Some((step, sec(end))),
            )
        };
        let mut next = None;
        if !rest.is_empty() {
            let mut call = json!({ "mode": "try", "option": letter });
            if let Some(id) = &round_field {
                call["round"] = json!(id);
            }
            match &every_n {
                Some((step, end)) => {
                    call["from"] = json!(rest[0]);
                    call["to"] = json!(end);
                    call["every"] = step.clone();
                }
                None => call["times"] = json!(rest),
            }
            if let Some(w) = width_asked {
                call["width"] = json!(w);
            }
            next = Some(json!(format!("look {call}")));
        }
        let not_drawn = match (&next, &every_n) {
            (None, _) => String::new(),
            (Some(_), Some(_)) => format!(
                "\nnot drawn: the frames from {}s on; next draws the rest",
                rest[0]
            ),
            (Some(_), None) => format!(
                "\nnot drawn: {} time{}; next draws the rest",
                rest.len(),
                if rest.len() == 1 { "" } else { "s" }
            ),
        };
        if let Some(next) = next {
            extra["nextCall"] = next;
        }
        let title = title.clone();
        let edge = width_asked.map_or(240, |w| w.clamp(96.0, 480.0).round() as u32);
        (
            times,
            edge,
            Box::new(move |shown: &[f64]| {
                let listed: Vec<String> = shown.iter().map(|t| sec(*t).to_string()).collect();
                format!(
                    "try {title}: {asked} in 1 page, labeled clip time and frame at {DRAFT_FPS} fps: {}{not_drawn}",
                    listed.join(" ")
                )
            }),
        )
    } else if let Some(t) = input
        .get("t")
        .filter(|_| input.get("from").is_none() && input.get("to").is_none())
    {
        let time = clamp(t.as_f64().unwrap_or(-1.0))?;
        let edge = width_asked
            .map_or(480.0_f64.min(f64::from(cw)), |w| w.max(64.0))
            .round() as u32;
        let title = title.clone();
        extra["t"] = json!(time);
        (
            vec![time],
            edge.min(1920),
            Box::new(move |_: &[f64]| format!("try {title} @{time}s {edge}px")),
        )
    } else {
        let times: Vec<f64> = if input.get("from").is_some() || input.get("to").is_some() {
            let start = input
                .get("from")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .clamp(0.0, last);
            let end = input
                .get("to")
                .and_then(Value::as_f64)
                .unwrap_or(last)
                .clamp(start, last);
            kino_render_gpu::look::even_times(start, end, SHEET_FRAMES)
                .into_iter()
                .map(sec)
                .collect()
        } else {
            sheet_times(duration, SHEET_FRAMES)
                .into_iter()
                .map(sec)
                .collect()
        };
        let title = title.clone();
        (
            times,
            tile_edge,
            Box::new(move |shown: &[f64]| {
                let listed: Vec<String> = shown
                    .iter()
                    .enumerate()
                    .map(|(i, t)| format!("{}={t}s", i + 1))
                    .collect();
                format!(
                    "try {title}: {} (clip seconds; t, from/to, times or every:1 for closer frames)",
                    listed.join(" ")
                )
            }),
        )
    };
    let single = times.len() == 1 && input.get("t").is_some();
    let timed = times_given.is_some() || every.is_some();
    if !single {
        extra["times"] = json!(times);
    }
    tokio::task::spawn_blocking(move || {
        let at: Vec<f64> = times.iter().map(|t| from + t).collect();
        let (frames, w, h) = render_times(&media, &drawn.doc, &drawn.scene, &at, edge, false)?;
        let text = text_of_times(&times);
        let page = if single {
            frames
                .into_iter()
                .next()
                .ok_or_else(|| bad("Nothing to draw."))?
        } else {
            let tiles = frames
                .into_iter()
                .zip(&times)
                .enumerate()
                .map(|(i, (frame, t))| {
                    let label = if timed {
                        format!("{t:.2}s f{}", (t * DRAFT_FPS).round())
                    } else {
                        format!("{} · {t}s", i + 1)
                    };
                    tile(frame, label, (w, h))
                })
                .collect::<Result<Vec<_>, _>>()?;
            compose_sheet(&tiles, columns_for(tiles.len(), w, h), w, h)?
        };
        answer(&data_dir, &pid, rev, &[page], text, extra)
    })
    .await
    .map_err(|e| AgentError::Internal(format!("look worker failed: {e}")))?
}

fn answer(
    data_dir: &Path,
    project_id: &str,
    rev: u64,
    pages: &[kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer],
    text: String,
    extra: Value,
) -> Result<ToolResponse, AgentError> {
    let mut data = json!({ "mode": "try", "rev": rev });
    if let Some(page) = pages.first() {
        let path = cache_picture(data_dir, project_id, "try", rev, page)?;
        data["path"] = json!(path);
        data["width"] = json!(page.width);
        data["height"] = json!(page.height);
    }
    let next = extra.get("nextCall").cloned();
    for (key, value) in extra.as_object().into_iter().flatten() {
        if key != "nextCall" {
            data[key] = value.clone();
        }
    }
    let mut response = ToolResponse::ok(data, text);
    if let Some(next) = next {
        response = response.with_next(next.as_str().unwrap_or_default());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::LayerType;

    async fn left_after(
        svc: &AgentService,
        doc: &Document,
        op: Value,
    ) -> (Vec<String>, Vec<String>) {
        let state = AgentState::default();
        let made = document_with(svc, doc, &state, "s1", &[op]).await;
        let made = made.expect("applied");
        let layers = made.scenes[0].layers.iter().map(|l| l.id.clone());
        let cues = made.cues.iter().flatten().map(|c| c.name.clone());
        (layers.collect(), cues.collect())
    }

    #[tokio::test]
    async fn an_option_clears_only_what_it_brings_again() {
        let dir = std::env::temp_dir().join(format!("kino-try-clear-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("service");
        let add = |id: &str, kind: &str| {
            json!({ "type": "add_layer", "sceneId": "s1", "layerType": kind,
                "properties": { "id": id } })
        };
        let doc = |made: Value, layers: &[(&str, LayerType)]| {
            let mut doc = kino_schema::create_document();
            doc.scenes[0].id = "s1".into();
            doc.scenes[0].layers = (layers.iter())
                .map(|(id, kind)| kino_schema::create_layer_with_id(*kind, *id))
                .collect();
            doc.scenes[0].footage = Some(made);
            doc.cues = serde_json::from_value(json!([
                { "name": "song-drop-1", "time": 1.0, "kind": "marker" },
                { "name": "music", "time": 2.0, "kind": "marker" }
            ]))
            .expect("cues");
            doc
        };
        // A sketch is a whole cut: it replaces the one before it, whichever composer made that.
        let older = doc(
            json!({ "made": ["shot-1", "music"], "moves": [] }),
            &[
                ("shot-1", LayerType::Rectangle),
                ("music", LayerType::Audio),
                ("logo", LayerType::Rectangle),
            ],
        );
        let (layers, cues) = left_after(&svc, &older, add("dna-shot-1", "rectangle")).await;
        assert_eq!(layers, ["logo", "dna-shot-1"]);
        assert_eq!(cues, ["music"]);
        // An audition is sound only: the picture under it stays, the sound it replaces goes.
        let dna = doc(
            json!({ "from": "dna", "made": ["dna-shot-1", "dna-music"], "moves": [] }),
            &[
                ("dna-shot-1", LayerType::Rectangle),
                ("dna-music", LayerType::Audio),
                ("sfx-dna-1", LayerType::Audio),
                ("sound-audition-music", LayerType::Audio),
            ],
        );
        let (layers, _) = left_after(&svc, &dna, add("sound-audition-music", "audio")).await;
        assert_eq!(layers, ["dna-shot-1", "sound-audition-music"]);
        let mut older = doc(
            json!({ "made": ["shot-1", "music", "voice"], "moves": [] }),
            &[
                ("shot-1", LayerType::Rectangle),
                ("music", LayerType::Audio),
                ("voice", LayerType::Audio),
                ("mine", LayerType::Audio),
            ],
        );
        // An audition is a few seconds long: a longer cut under it keeps its length.
        let state = AgentState::default();
        for (cut, kept) in [(14.0, 14.0), (3.0, 6.0)] {
            older.scenes[0].duration = cut;
            let ops = [
                json!({ "type": "update_scene", "sceneId": "s1", "properties": { "duration": 6.0 } }),
                add("sound-audition-music", "audio"),
            ];
            let made = document_with(&svc, &older, &state, "s1", &ops).await;
            assert_eq!(made.expect("applied").scenes[0].duration, kept);
        }
        // The older composer's song goes too; its voice and a person's own sound stay.
        let (layers, _) = left_after(&svc, &older, add("sound-audition-music", "audio")).await;
        assert_eq!(layers, ["shot-1", "voice", "mine", "sound-audition-music"]);
        // However it was cut since: by fit_music (a piece with its own id), by song_move (a
        // part, a slice). Pieces of another song stay.
        let mut cut = older.clone();
        for (id, head, src) in [
            ("music", None, "/a.wav"),
            ("6f1c", Some("music"), "/a.wav"),
            ("music-part-1", Some("music"), "/a.wav"),
            ("music-2", None, "/a.wav"),
            ("song-stutter-1", None, "/a.wav"),
            ("song-stutter-2", None, "/b.wav"),
            ("mine", None, "/b.wav"),
            ("mine-part-1", Some("mine"), "/b.wav"),
        ] {
            let mut layer = kino_schema::create_layer_with_id(LayerType::Audio, id);
            layer.src = src.into();
            if let Some(head) = head {
                layer.extra.insert("fitMusic".into(), json!(head));
            }
            cut.scenes[0].layers.retain(|l| l.id != id);
            cut.scenes[0].layers.push(layer);
        }
        let song = add("sound-audition-music", "audio");
        let others = ["song-stutter-2", "mine", "mine-part-1"];
        let (layers, _) = left_after(&svc, &cut, song.clone()).await;
        assert_eq!(layers[..2], ["shot-1", "voice"]);
        assert_eq!(layers[2..5], others);
        assert_eq!(layers[5..], ["sound-audition-music"]);
        // The same when the head piece was deleted, for a song the dna composer made, and for a
        // whole new cut.
        for new in [song, add("dna-shot-1", "rectangle")] {
            let mut dna = cut.clone();
            dna.scenes[0].layers.retain(|l| l.id != "music");
            for layer in &mut dna.scenes[0].layers {
                if layer.extra.contains_key("fitMusic") && layer.src == "/a.wav" {
                    layer.extra.insert("fitMusic".into(), json!("dna-music"));
                }
            }
            dna.scenes[0].footage = Some(json!({ "from": "dna", "made": ["dna-music"] }));
            let (layers, _) = left_after(&svc, &dna, new).await;
            assert!(others.iter().all(|id| layers.iter().any(|l| l == id)));
            let cut_song = ["6f1c", "music-part-1", "song-stutter-1"];
            let left = layers.iter().filter(|l| cut_song.contains(&l.as_str()));
            assert_eq!(left.count(), 0, "{layers:?}");
        }
        // Sounds alone bring no other song, so the one there stays.
        let (layers, _) = left_after(&svc, &older, add("sound-audition-sfx-1", "audio")).await;
        assert!(layers.contains(&"music".to_string()), "{layers:?}");
        // Any other engine op changes the cut and takes nothing out of it.
        let rename = json!({ "type": "update_layer", "sceneId": "s1", "layerId": "dna-shot-1",
            "properties": { "name": "Opening" } });
        let (layers, _) = left_after(&svc, &dna, rename).await;
        assert_eq!(layers.len(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
