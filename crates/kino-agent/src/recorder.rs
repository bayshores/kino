//! Screen recordings for agents (`project {action:"record"}`), macOS only.
//!
//! What happens, in order:
//! 1. start: kino runs the bundled `kino-recorder` helper in serve mode (kino-platform
//!    `RecorderHelper`). It records into `<data>/recordings/<id>.kinorec`: screen.mp4 without the
//!    pointer, events.jsonl (pointer, clicks, keys, marks, caret) and recording.json.
//! 2. The agent works and sends mark {label} at each step.
//! 3. stop, or a stop rule (maxSeconds, idleSeconds, the window closed): the helper finishes the
//!    files; kino adds screen.mp4 to the media library, keeps the pointer and click data
//!    ([`compact_recording`]) next to it as `<media id>.recording.json`, and deletes the folder.
//!    A video layer that plays it gets that data, and the screen-recording move builds from it.
//!
//! A folder a crash or a quit left behind is finished the next time a recording starts.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use kino_platform::helpers::{HelperDiscovery, HelperKind, RecorderHelper};
use kino_platform::{LivePictureReader, SurfaceFrame};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use crate::AgentService;
use crate::types::AgentError;

/// The steps `project {action:"record", options:{step}}` takes.
pub const RECORD_STEPS: [&str; 9] = [
    "start",
    "mark",
    "pause",
    "resume",
    "stop",
    "status",
    "windows",
    "displays",
    "permissions",
];
/// Fields start passes on to the helper (kino-recorder's schema has their meanings).
const START_FIELDS: [&str; 11] = [
    "target",
    "fps",
    "size",
    "codec",
    "audio",
    "mic",
    "keys",
    "caret",
    "maxSeconds",
    "idleSeconds",
    "excludeApps",
];

const RECORDING_VERSION: u32 = 1;
const MAX_MOVES: usize = 6000;
const MAX_ITEMS: usize = 2000;
const THIN_TOLERANCE: f64 = 0.75;
const DRAG_DISTANCE: f64 = 4.0;

/// Real-time UI snapshot of the screen recorder state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingSnapshot {
    pub active: bool,
    pub paused: bool,
    pub id: String,
    pub target_label: String,
    pub elapsed_secs: u64,
    pub marks: usize,
    pub clicks: usize,
    pub last_saved_name: Option<String>,
    pub last_saved_media_id: Option<String>,
    pub last_saved_src: Option<String>,
}

struct Active {
    id: String,
    folder: PathBuf,
    name: String,
    project: Option<String>,
    started: std::time::Instant,
    target_label: String,
    paused: bool,
    paused_at: Option<std::time::Instant>,
    paused_total: std::time::Duration,
    marks_count: usize,
    clicks_count: usize,
}

impl Active {
    fn elapsed_secs_at(&self, now: std::time::Instant) -> u64 {
        let current_pause = self
            .paused_at
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or_default();
        now.saturating_duration_since(self.started)
            .saturating_sub(self.paused_total.saturating_add(current_pause))
            .as_secs()
    }

    fn elapsed_secs(&self) -> u64 {
        self.elapsed_secs_at(std::time::Instant::now())
    }

    fn pause(&mut self, now: std::time::Instant) {
        if !self.paused {
            self.paused = true;
            self.paused_at = Some(now);
        }
    }

    fn resume(&mut self, now: std::time::Instant) {
        if self.paused {
            if let Some(paused_at) = self.paused_at.take() {
                self.paused_total = self
                    .paused_total
                    .saturating_add(now.saturating_duration_since(paused_at));
            }
            self.paused = false;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SavedSummary {
    name: String,
    media_id: String,
    src: String,
}

/// What a finished recording left in the media library.
#[derive(Clone)]
struct Done {
    id: String,
    media_id: String,
    compact: Value,
    stopped: Option<String>,
    error: Option<String>,
}

#[derive(Default)]
struct State {
    helper: Option<Arc<RecorderHelper>>,
    active: Option<Active>,
    // The last recording a stop rule or the person finished, told at the next status or stop.
    last_done: Option<Done>,
    last_saved: Option<SavedSummary>,
    recovered: bool,
}

impl State {
    fn snapshot(&self) -> RecordingSnapshot {
        let (last_saved_name, last_saved_media_id, last_saved_src) = match &self.last_saved {
            Some(saved) => (
                Some(saved.name.clone()),
                Some(saved.media_id.clone()),
                Some(saved.src.clone()),
            ),
            None => (None, None, None),
        };
        match &self.active {
            Some(active) => RecordingSnapshot {
                active: true,
                paused: active.paused,
                id: active.id.clone(),
                target_label: active.target_label.clone(),
                elapsed_secs: active.elapsed_secs(),
                marks: active.marks_count,
                clicks: active.clicks_count,
                last_saved_name,
                last_saved_media_id,
                last_saved_src,
            },
            None => RecordingSnapshot {
                last_saved_name,
                last_saved_media_id,
                last_saved_src,
                ..RecordingSnapshot::default()
            },
        }
    }

    fn record_saved(&mut self, name: String, media_id: &str) {
        if !media_id.is_empty() {
            self.last_saved = Some(SavedSummary {
                name,
                src: format!("/api/media/{media_id}"),
                media_id: media_id.to_string(),
            });
        }
    }
}

/// What one start would film, looked up before the person is asked.
pub(crate) struct Filmed {
    /// The start's target, held to the exact window or display that was found.
    pub target: Value,
    /// What the person's yes covers: the app, display or area, then the microphone and sound.
    pub covers: Vec<String>,
    /// For the agent and the rules: "recording the Notes window".
    pub summary: String,
    /// For the question the person reads (kino-ui `approval_words`).
    pub facts: Value,
}

/// The live picture: whether the app wants it, and where it is read from while a recording runs.
#[derive(Default)]
struct Live {
    wanted: bool,
    reader: Option<LivePictureReader>,
}

/// The recorder an [`AgentService`] keeps: one recording at a time.
#[derive(Default)]
pub struct Recorder {
    state: Mutex<State>,
    // Apart from `state`, so drawing a frame never waits for a recording step.
    live: StdMutex<Live>,
    helper_path: StdMutex<Option<PathBuf>>,
}

fn failed(error: impl std::fmt::Display) -> AgentError {
    AgentError::InvalidInput(error.to_string())
}

fn seconds(value: f64) -> String {
    format!("{} s", (value * 10.0).round() / 10.0)
}

impl Recorder {
    /// Use this helper binary instead of the bundled one (tests, or a local build).
    pub fn use_helper(&self, path: impl Into<PathBuf>) {
        *self.helper_path.lock().expect("recorder helper path") = Some(path.into());
    }

    /// Non-blocking snapshot of the recorder state for the UI. Returns the idle default if a
    /// recorder step holds the lock briefly.
    pub fn snapshot(&self) -> RecordingSnapshot {
        self.state
            .try_lock()
            .map(|state| state.snapshot())
            .unwrap_or_default()
    }

    /// Turns the live picture of what is being filmed on or off (off at first). It works during a
    /// recording, also while paused; before one, it comes on when the next recording starts. Turn
    /// it off while nobody can see it.
    pub async fn watch(&self, on: bool) -> Result<(), AgentError> {
        {
            let mut live = self.live.lock().expect("live picture");
            live.wanted = on;
            if !on {
                live.reader = None;
            }
        }
        let state = self.state.lock().await;
        // Off is always passed on: a recording that stopped by itself can leave the helper's live
        // picture on, and the next recording would then make pictures nobody sees.
        if on && state.active.is_none() {
            return Ok(());
        }
        self.sync_watch(&state).await
    }

    /// Tells the helper, if one runs, whether the live picture is wanted now.
    async fn sync_watch(&self, state: &State) -> Result<(), AgentError> {
        let wanted = {
            let live = self.live.lock().expect("live picture");
            if live.reader.is_some() {
                return Ok(());
            }
            live.wanted
        };
        let Some(helper) = &state.helper else {
            return Ok(());
        };
        // Not through `call`, which closes the helper on an error: the recording goes on without
        // its live picture.
        let answer = helper
            .call("watch", json!({ "on": wanted }), None)
            .await
            .map_err(failed)?;
        if wanted {
            let reader = match LivePictureReader::open(&answer) {
                Ok(reader) => reader,
                Err(error) => {
                    // Nobody can read it, so the helper need not make it.
                    let _ = helper.call("watch", json!({ "on": false }), None).await;
                    return Err(failed(error));
                }
            };
            let mut live = self.live.lock().expect("live picture");
            if live.wanted {
                live.reader = Some(reader);
            }
        }
        Ok(())
    }

    /// The newest live picture, ready for `gpui::surface`, or `None` when there is no new one since
    /// the last call. Never waits, so the app can ask at every frame it draws.
    pub fn live_frame(&self) -> Option<SurfaceFrame> {
        self.live.try_lock().ok()?.reader.as_mut()?.newest()
    }

    fn drop_live(&self) {
        self.live.lock().expect("live picture").reader = None;
    }

    /// Dismiss the last saved recording notice without blocking the UI thread.
    pub fn clear_last_saved(&self) {
        if let Ok(mut state) = self.state.try_lock() {
            state.last_saved = None;
        }
    }

    /// The seconds the recording running now has run (excluding paused time), if one runs. A
    /// step in progress (a stop finishing its files) answers `None` rather than waiting.
    pub fn active_seconds(&self) -> Option<u64> {
        let state = self.state.try_lock().ok()?;
        state.active.as_ref().map(Active::elapsed_secs)
    }

    fn connect(
        &self,
        state: &mut State,
        svc: &AgentService,
    ) -> Result<Arc<RecorderHelper>, AgentError> {
        if let Some(helper) = &state.helper {
            return Ok(helper.clone());
        }
        let chosen = self
            .helper_path
            .lock()
            .expect("recorder helper path")
            .clone();
        let binary = match chosen {
            Some(path) => path,
            None => {
                if !cfg!(target_os = "macos") {
                    return Err(failed("Screen recording is only on macOS."));
                }
                HelperDiscovery::for_current_process(svc.config().repo_root.clone())
                    .resolve(HelperKind::Recorder)
                    .ok_or_else(|| {
                        failed("The kino-recorder helper is missing from this kino; reinstall the app.")
                    })?
            }
        };
        let helper = Arc::new(RecorderHelper::new(binary));
        state.helper = Some(helper.clone());
        Ok(helper)
    }

    async fn call(
        &self,
        state: &mut State,
        svc: &AgentService,
        method: &str,
        params: Value,
    ) -> Result<Value, AgentError> {
        let helper = self.connect(state, svc)?;
        match helper.call(method, params, None).await {
            Ok(value) => Ok(value),
            Err(error) => {
                // A helper that quit starts again at the next call.
                self.drop_live();
                helper.close().await;
                state.helper = None;
                Err(failed(error))
            }
        }
    }

    /// A stop rule ended the recording: the helper said so in an event since the last call.
    async fn finish_if_stopped(&self, state: &mut State, svc: &AgentService) {
        let Some(helper) = state.helper.clone() else {
            return;
        };
        let events = helper.drain_events().await;
        if let Some(stopped) = events
            .iter()
            .find(|e| e.get("event").and_then(Value::as_str) == Some("stopped"))
        {
            let summary = stopped.get("summary").cloned().unwrap_or(Value::Null);
            if let Some(done) = self.finish(state, svc, &summary).await {
                state.last_done = Some(done);
            }
        }
    }

    async fn finish(&self, state: &mut State, svc: &AgentService, summary: &Value) -> Option<Done> {
        let active = state.active.take()?;
        self.drop_live();
        let kept = keep(
            svc,
            &active.folder,
            &active.name,
            active.project.clone(),
            summary,
        )
        .await;
        svc.emit_event(json!({ "type": "recording", "state": "idle" }));
        match kept {
            Ok(mut done) => {
                done.id = active.id;
                state.record_saved(active.name, &done.media_id);
                Some(done)
            }
            Err(error) => Some(Done {
                id: active.id,
                media_id: String::new(),
                compact: Value::Null,
                stopped: Some("error".into()),
                error: Some(error.to_string()),
            }),
        }
    }

    /// Folders a crash left behind: recording.json still saying "recording" means it never
    /// finished. The video is fragmented every 2 s, so all but the last moments play.
    async fn recover(&self, state: &mut State, svc: &AgentService) -> usize {
        if state.recovered {
            return 0;
        }
        state.recovered = true;
        let root = svc.config().data_dir.join("recordings");
        let Ok(entries) = std::fs::read_dir(&root) else {
            return 0;
        };
        let mut kept = 0;
        for entry in entries.flatten() {
            let folder = entry.path();
            if folder.extension().and_then(|e| e.to_str()) != Some("kinorec") {
                continue;
            }
            let meta = std::fs::read_to_string(folder.join("recording.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok());
            let Some(mut meta) = meta.filter(|_| folder.join("screen.mp4").is_file()) else {
                let _ = std::fs::remove_dir_all(&folder);
                continue;
            };
            if meta.get("state").and_then(Value::as_str) == Some("recording") {
                let events = read_events(&folder);
                let last = events
                    .iter()
                    .filter_map(|e| e.get("t").and_then(Value::as_f64))
                    .fold(
                        meta.get("duration").and_then(Value::as_f64).unwrap_or(0.0),
                        f64::max,
                    );
                meta["state"] = json!("recovered");
                meta["stopped"] = json!("error");
                meta["duration"] = json!(last);
                let _ = std::fs::write(folder.join("recording.json"), meta.to_string());
            }
            if keep(
                svc,
                &folder,
                "Recovered screen recording",
                None,
                &Value::Null,
            )
            .await
            .is_ok()
            {
                kept += 1;
            }
        }
        kept
    }

    /// One step of `project {action:"record"}`; `project` is the open project, if any.
    pub async fn step(
        &self,
        svc: &AgentService,
        options: &Value,
        project: Option<String>,
        by_person: bool,
    ) -> Result<(Value, String), AgentError> {
        let name = options
            .get("step")
            .and_then(Value::as_str)
            .unwrap_or("status");
        if !RECORD_STEPS.contains(&name) {
            return Err(failed(format!(
                "step is one of {}.",
                RECORD_STEPS.join(", ")
            )));
        }
        let mut guard = self.state.lock().await;
        let state = &mut *guard;
        self.finish_if_stopped(state, svc).await;
        match name {
            "permissions" => {
                let found = self.call(state, svc, "permissions", json!({})).await?;
                let words = [
                    ("screen", "Screen Recording"),
                    (
                        "inputMonitoring",
                        "Input Monitoring (tells an agent's clicks from a person's; keys)",
                    ),
                    ("accessibility", "Accessibility (the text caret)"),
                ];
                let text = words
                    .iter()
                    .map(|(key, label)| {
                        let yes = found.get(*key).and_then(Value::as_bool).unwrap_or(false);
                        format!("{} {label}", if yes { "yes" } else { "no " })
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                Ok((found, text))
            }
            "displays" => {
                let found = self.call(state, svc, "displays", json!({})).await?;
                let lines: Vec<String> = found
                    .get("displays")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|d| {
                        let n = |k: &str| d.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                        let main = if d.get("main").and_then(Value::as_bool) == Some(true) {
                            " (main)"
                        } else {
                            ""
                        };
                        format!(
                            "display {}{main}: {}×{} pt at {}x, {} Hz",
                            n("id"),
                            n("width"),
                            n("height"),
                            n("scale"),
                            n("fps")
                        )
                    })
                    .collect();
                Ok((found, lines.join("\n")))
            }
            "windows" => {
                let mut params = Map::new();
                if let Some(app) = options.get("app").and_then(Value::as_str) {
                    params.insert("app".into(), json!(app));
                }
                if options.get("all").and_then(Value::as_bool) == Some(true) {
                    params.insert("all".into(), json!(true));
                }
                let found = self
                    .call(state, svc, "windows", Value::Object(params))
                    .await?;
                let lines: Vec<String> = found
                    .get("windows")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|w| {
                        let n = |k: &str| w.get(k).and_then(Value::as_f64).unwrap_or(0.0).round();
                        let title = w.get("title").and_then(Value::as_str).unwrap_or("");
                        let title = if title.is_empty() {
                            String::new()
                        } else {
                            format!(" \"{title}\"")
                        };
                        let hidden = if w.get("onScreen").and_then(Value::as_bool) == Some(true) {
                            ""
                        } else {
                            " (hidden)"
                        };
                        format!(
                            "{}: {}{title} {}×{} pt{hidden}",
                            n("id"),
                            w.get("app").and_then(Value::as_str).unwrap_or("app"),
                            n("width"),
                            n("height")
                        )
                    })
                    .collect();
                let text = if lines.is_empty() {
                    "no windows to record".to_string()
                } else {
                    format!(
                        "{}\nrecord one with options:{{step:\"start\", target:{{window:<id>}}}} or target:{{app:\"<name>\"}}",
                        lines.join("\n")
                    )
                };
                Ok((found, text))
            }
            "start" => self.start(state, svc, options, project).await,
            _ => {
                if state.active.is_none() {
                    if matches!(name, "stop" | "status")
                        && let Some(done) = state.last_done.take()
                    {
                        return Ok(describe_done(&done));
                    }
                    if name == "status" {
                        return Ok((json!({ "state": "idle" }), "nothing is recording".into()));
                    }
                    return Err(failed(
                        "Nothing is recording; start with project {action:\"record\", options:{step:\"start\"}}.",
                    ));
                }
                match name {
                    "mark" => {
                        let label = options
                            .get("label")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        if label.is_empty() {
                            return Err(failed(
                                "mark needs label: a few words for what happens now (\"open Export\").",
                            ));
                        }
                        let label: String = label.chars().take(120).collect();
                        let mark = self
                            .call(state, svc, "mark", json!({ "label": label }))
                            .await?;
                        if let Some(active) = state.active.as_mut() {
                            active.marks_count = active.marks_count.saturating_add(1);
                        }
                        let at = mark.get("t").and_then(Value::as_f64).unwrap_or(0.0);
                        let shown = mark
                            .get("label")
                            .and_then(Value::as_str)
                            .unwrap_or(&label)
                            .to_string();
                        Ok((
                            mark,
                            format!(
                                "mark \"{shown}\" at {}: a cue and a zoom target",
                                seconds(at)
                            ),
                        ))
                    }
                    "pause" | "resume" => {
                        let answer = self.call(state, svc, name, json!({})).await?;
                        if let Some(active) = state.active.as_mut() {
                            let now = std::time::Instant::now();
                            if name == "pause" {
                                active.pause(now);
                            } else {
                                active.resume(now);
                            }
                        }
                        let text = if name == "pause" {
                            "paused: this part is cut out of the video; resume with options:{step:\"resume\"}"
                        } else {
                            "recording again"
                        };
                        Ok((answer, text.into()))
                    }
                    "status" => {
                        let status = self.call(state, svc, "status", json!({})).await?;
                        if let Some(active) = state.active.as_mut() {
                            if let Some(clicks) = json_count(status.get("clicks")) {
                                active.clicks_count = clicks;
                            }
                            if let Some(marks) = json_count(status.get("marks")) {
                                active.marks_count = marks;
                            }
                            let now = std::time::Instant::now();
                            match status.get("state").and_then(Value::as_str) {
                                Some("paused") => active.pause(now),
                                Some("recording") => active.resume(now),
                                _ => {}
                            }
                        }
                        let n = |k: &str| status.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                        let text = format!(
                            "{} {}: {} clicks, {} marks",
                            status
                                .get("state")
                                .and_then(Value::as_str)
                                .unwrap_or("recording"),
                            seconds(n("seconds")),
                            n("clicks"),
                            n("marks")
                        );
                        Ok((status, text))
                    }
                    _ => {
                        let reason = if by_person { "person" } else { "agent" };
                        let summary = self
                            .call(state, svc, "stop", json!({ "reason": reason }))
                            .await?;
                        let done = self.finish(state, svc, &summary).await;
                        match done {
                            // A person's stop is told to the agent at its next status or stop.
                            Some(done) if by_person => {
                                state.last_done = Some(done.clone());
                                Ok(describe_done(&done))
                            }
                            Some(done) => Ok(describe_done(&done)),
                            None => {
                                Ok((json!({ "state": "idle" }), "nothing was recording".into()))
                            }
                        }
                    }
                }
            }
        }
    }

    /// What `start` with these options would film. It changes nothing: no recording starts, and
    /// it fails like start does when one runs already or macOS does not allow recording yet.
    pub(crate) async fn what_start_films(
        &self,
        svc: &AgentService,
        options: &Value,
    ) -> Result<Filmed, AgentError> {
        let mut guard = self.state.lock().await;
        let state = &mut *guard;
        self.finish_if_stopped(state, svc).await;
        none_running(state)?;
        self.screen_allowed(state, svc).await?;
        let no_target = Map::new();
        let wanted = match options.get("target") {
            None | Some(Value::Null) => &no_target,
            Some(Value::Object(target)) => target,
            Some(_) => {
                return Err(failed(
                    "target is {display:<id>}, {window:<id>}, {app:\"<name>\"} or {area:{x, y, width, height}}.",
                ));
            }
        };
        // A field that is null was left empty: it asks for nothing.
        let given = |key: &str| wanted.get(key).is_some_and(|v| !v.is_null());
        let mut filmed = if given("window") || given("app") {
            self.find_window(state, svc, wanted).await?
        } else {
            self.find_display(state, svc, wanted).await?
        };
        // Anything but false counts as on: better one question too many than a silent microphone.
        let on = |key: &str| {
            !matches!(
                options.get(key),
                None | Some(Value::Null | Value::Bool(false))
            )
        };
        let mut heard = Vec::new();
        for (key, cover, words) in [
            ("mic", "mic", "the microphone"),
            ("audio", "sound", "the computer's sound"),
        ] {
            filmed.facts[cover] = json!(on(key));
            if on(key) {
                filmed.covers.push(cover.to_string());
                heard.push(words);
            }
        }
        if !heard.is_empty() {
            let heard = heard.join(" and ");
            filmed.summary.push_str(&format!(" with {heard}"));
        }
        Ok(filmed)
    }

    /// The window a `{window:<id>}` or `{app:"<name>"}` target means, by the recorder's own rule
    /// (an app's largest window on the screen). A yes covers the app: its windows come and go.
    async fn find_window(
        &self,
        state: &mut State,
        svc: &AgentService,
        wanted: &Map<String, Value>,
    ) -> Result<Filmed, AgentError> {
        let area =
            |w: &Value| w["width"].as_f64().unwrap_or(0.0) * w["height"].as_f64().unwrap_or(0.0);
        let id = match wanted.get("window").filter(|id| !id.is_null()) {
            Some(id) => Some(
                json_count(Some(id))
                    .ok_or_else(|| failed("window is a number from options:{step:\"windows\"}."))?,
            ),
            None => None,
        };
        let params = match (id, wanted.get("app").and_then(Value::as_str)) {
            // The window itself, also when it is hidden or on another Space.
            (Some(id), _) => json!({ "window": id, "all": true }),
            (None, Some(app)) if !app.trim().is_empty() => json!({ "app": app }),
            _ => {
                return Err(failed(
                    "app is a name or bundle id from options:{step:\"windows\"}.",
                ));
            }
        };
        let listed = self.call(state, svc, "windows", params).await?;
        let found = (listed["windows"].as_array().cloned().unwrap_or_default())
            .into_iter()
            .filter(|w| id.is_none() || json_count(w.get("id")) == id)
            .max_by(|a, b| area(a).total_cmp(&area(b)));
        let window = found.ok_or_else(|| {
            failed("No such window; options:{step:\"windows\"} lists the ones kino can record.")
        })?;
        let text = |key: &str| {
            window[key]
                .as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())
        };
        let app = text("app")
            .or(text("bundleId"))
            .unwrap_or("app")
            .to_string();
        let cover = text("bundleId").unwrap_or(&app).to_lowercase();
        Ok(Filmed {
            target: json!({ "window": window["id"] }),
            covers: vec![format!("app:{cover}")],
            summary: format!("recording the {app} window"),
            facts: json!({ "filmed": "window", "appName": app }),
        })
    }

    /// The display, or the area of one, that any other target means (the main display when it
    /// names none).
    async fn find_display(
        &self,
        state: &mut State,
        svc: &AgentService,
        wanted: &Map<String, Value>,
    ) -> Result<Filmed, AgentError> {
        let listed = self.call(state, svc, "displays", json!({})).await?;
        let displays = listed["displays"].as_array().cloned().unwrap_or_default();
        let asked = wanted.get("display").filter(|id| !id.is_null());
        let display = displays
            .iter()
            .find(|d| match asked {
                Some(id) => json_count(d.get("id")) == json_count(Some(id)),
                None => d["main"] == true,
            })
            .or(displays.first().filter(|_| asked.is_none()))
            .ok_or_else(|| failed("No such display; options:{step:\"displays\"} lists them."))?;
        let id = &display["id"];
        let screen = match (displays.len(), display["main"] == true) {
            (1, _) => "only",
            (_, true) => "main",
            _ => "other",
        };
        let mut whole = Filmed {
            target: json!({ "display": id }),
            covers: vec![format!("display:{id}")],
            summary: format!("recording display {id}"),
            facts: json!({ "filmed": "display", "screen": screen }),
        };
        let Some(area) = wanted.get("area").and_then(Value::as_object) else {
            return Ok(whole);
        };
        // The part of the area that is on the display, which is what the recorder films.
        let number = |of: &Value| of.as_f64().unwrap_or(0.0);
        let clip = |from: &str, size: &str| {
            let n = |key: &str| area.get(key).map_or(0.0, number);
            let start = n(from).max(0.0);
            (
                start,
                (n(from) + n(size)).min(number(&display[size])) - start,
            )
        };
        let ((x, width), (y, height)) = (clip("x", "width"), clip("y", "height"));
        if width < 16.0 || height < 16.0 {
            return Err(failed(
                "The area needs at least 16 x 16 points on the display; options:{step:\"displays\"} gives its size.",
            ));
        }
        let target = json!({ "display": id,
            "area": { "x": x, "y": y, "width": width, "height": height } });
        // "Part of your screen" would be untrue for an area that leaves out next to nothing: the
        // question is the one for the whole screen, and the recording is still the area.
        if width * height >= 0.9 * number(&display["width"]) * number(&display["height"]) {
            whole.target = target;
            return Ok(whole);
        }
        Ok(Filmed {
            target,
            covers: vec![format!("area:{id}:{x},{y},{width},{height}")],
            summary: format!("recording a {width}x{height} area of display {id}"),
            facts: json!({ "filmed": "area", "screen": screen }),
        })
    }

    /// What macOS allows kino to do, once it allows recording the screen. When it does not yet,
    /// macOS asks the person and this is an error that says so.
    async fn screen_allowed(
        &self,
        state: &mut State,
        svc: &AgentService,
    ) -> Result<Value, AgentError> {
        let permissions = self.call(state, svc, "permissions", json!({})).await?;
        if permissions["screen"] != true {
            let _ = self
                .call(
                    state,
                    svc,
                    "requestPermissions",
                    json!({ "permissions": ["screen"] }),
                )
                .await;
            return Err(failed(
                "kino needs Screen Recording permission. macOS has asked the person: System Settings > Privacy & Security > Screen Recording, turn kino on (macOS may ask to reopen kino), then start again.",
            ));
        }
        Ok(permissions)
    }

    async fn start(
        &self,
        state: &mut State,
        svc: &AgentService,
        options: &Value,
        project: Option<String>,
    ) -> Result<(Value, String), AgentError> {
        none_running(state)?;
        let recovered = self.recover(state, svc).await;
        let permissions = self.screen_allowed(state, svc).await?;
        let has = |k: &str| permissions.get(k).and_then(Value::as_bool).unwrap_or(false);
        let id = format!(
            "rec-{}-{}",
            chrono::Utc::now().format("%Y%m%d%H%M%S"),
            &uuid::Uuid::new_v4().simple().to_string()[..4]
        );
        let root = svc.config().data_dir.join("recordings");
        std::fs::create_dir_all(&root)?;
        let folder = root.join(format!("{id}.kinorec"));
        let mut params = Map::new();
        params.insert("folder".into(), json!(folder));
        for key in START_FIELDS {
            if let Some(value) = options.get(key) {
                params.insert(key.into(), value.clone());
            }
        }
        let keys_on = options
            .get("keys")
            .is_some_and(|k| k.as_str() != Some("off"));
        if keys_on && !has("inputMonitoring") && !has("accessibility") {
            let _ = self
                .call(
                    state,
                    svc,
                    "requestPermissions",
                    json!({ "permissions": ["inputMonitoring"] }),
                )
                .await;
        }
        let mut status = self
            .call(state, svc, "start", Value::Object(params.clone()))
            .await?;
        let name: String = options
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .chars()
            .take(120)
            .collect();
        let target_label = format_target_label(status.get("target"));
        state.active = Some(Active {
            id: id.clone(),
            folder,
            name,
            project: project.clone(),
            started: std::time::Instant::now(),
            target_label,
            paused: false,
            paused_at: None,
            paused_total: std::time::Duration::ZERO,
            marks_count: 0,
            clicks_count: 0,
        });
        svc.emit_event(
            json!({ "type": "recording", "state": "recording", "id": id, "project": project }),
        );
        if self.live.lock().expect("live picture").wanted {
            // A recording without its live picture is still a good recording.
            let _ = self.sync_watch(state).await;
        }
        let missing = if status.get("events").and_then(Value::as_str) == Some("polling") {
            " Clicks are seen without telling an agent's from a person's (no Input Monitoring permission)."
        } else {
            ""
        };
        let max = params
            .get("maxSeconds")
            .and_then(Value::as_f64)
            .unwrap_or(600.0);
        let mut rules = format!("stops itself after {}", seconds(max));
        if let Some(idle) = params.get("idleSeconds").and_then(Value::as_f64) {
            rules.push_str(&format!(" or {} without input", seconds(idle)));
        }
        let target = describe_target(status.get("target"));
        if let Some(obj) = status.as_object_mut() {
            obj.insert("id".into(), json!(id));
            obj.insert("recovered".into(), json!(recovered));
        }
        let text = format!(
            "recording {id}: {target} ({rules}).{missing} Mark each step with project {{action:\"record\", options:{{step:\"mark\", label:\"<what happens>\"}}}}; stop with options:{{step:\"stop\"}}."
        );
        Ok((status, text))
    }
}

/// One recording at a time.
fn none_running(state: &State) -> Result<(), AgentError> {
    match &state.active {
        Some(active) => Err(failed(format!(
            "A recording is already running ({}); stop it first: project {{action:\"record\", options:{{step:\"stop\"}}}}.",
            active.id
        ))),
        None => Ok(()),
    }
}

fn json_count(value: Option<&Value>) -> Option<usize> {
    let v = value?;
    if let Some(u) = v.as_u64() {
        return usize::try_from(u).ok();
    }
    v.as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| n.round() as usize)
}

/// Concise, human-readable label for a recording target shown in the UI.
pub fn format_target_label(target: Option<&Value>) -> String {
    let kind = target.and_then(|t| t.get("kind")).and_then(Value::as_str);
    match kind {
        Some("window") => {
            let app = target
                .and_then(|t| t.get("app"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let title = target
                .and_then(|t| t.get("title"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match (app, title) {
                (Some(app), Some(title)) if title != app => {
                    let short = if title.chars().count() > 40 {
                        let prefix: String = title.chars().take(37).collect();
                        format!("{prefix}...")
                    } else {
                        title.to_string()
                    };
                    format!("{app}: {short}")
                }
                (Some(app), _) => app.to_string(),
                (None, Some(title)) => title.to_string(),
                (None, None) => "Window".to_string(),
            }
        }
        Some("area") => "Screen area".to_string(),
        _ => {
            let display_id = target
                .and_then(|t| t.get("displayId"))
                .and_then(|v| match v {
                    Value::Number(n) => n.as_u64().map(|u| u.to_string()),
                    Value::String(s) => {
                        let trimmed = s.trim();
                        (!trimmed.is_empty()).then(|| trimmed.to_string())
                    }
                    _ => None,
                });
            match display_id {
                Some(id) => format!("Display {id}"),
                None => "Display".to_string(),
            }
        }
    }
}

fn describe_target(target: Option<&Value>) -> String {
    let kind = target.and_then(|t| t.get("kind")).and_then(Value::as_str);
    match kind {
        Some("window") => format!(
            "the {} window",
            target
                .and_then(|t| t.get("app"))
                .and_then(Value::as_str)
                .unwrap_or("app")
        ),
        Some("area") => "an area of the screen".into(),
        _ => match target.and_then(|t| t.get("displayId")) {
            Some(id) => format!("display {id}"),
            None => "the display".into(),
        },
    }
}

fn describe_done(done: &Done) -> (Value, String) {
    if done.media_id.is_empty() {
        let why = done.error.clone().unwrap_or_else(|| "no video".into());
        return (
            json!({ "id": done.id, "error": why }),
            format!("recording {} could not be kept: {why}", done.id),
        );
    }
    let why = match done.stopped.as_deref() {
        Some("person") => "stopped by the person",
        Some("maxSeconds") => "reached its time limit",
        Some("idle") => "stopped after no input",
        Some("windowClosed") => "stopped when the window closed",
        Some("error") => "stopped by an error",
        _ => "stopped",
    };
    let c = &done.compact;
    let duration = c["duration"].as_f64().unwrap_or(0.0);
    let count = |k: &str| c[k].as_array().map_or(0, Vec::len);
    let marks: Vec<Value> = c["marks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| json!({ "t": m[0], "label": m[1] }))
        .collect();
    let src = format!("/api/media/{}", done.media_id);
    let error = done
        .error
        .as_ref()
        .map(|e| format!(" ({e})"))
        .unwrap_or_default();
    let text = format!(
        "recording {} {why}: {}, {}×{} pt, {} clicks, {} marks{error}; src {src}. Add it as a video layer, then {{op:\"move\", name:\"screen-recording\", layer}} adds the pointer, clicks and zooms (library guide recording).",
        done.id,
        seconds(duration),
        c["frame"][0],
        c["frame"][1],
        count("clicks"),
        marks.len()
    );
    let mut data = json!({
        "id": done.id, "src": src, "mediaId": done.media_id, "seconds": duration,
        "frame": c["frame"], "clicks": count("clicks"), "keys": count("keys"), "marks": marks,
    });
    if let Some(e) = &done.error {
        data["error"] = json!(e);
    }
    (data, text)
}

fn read_events(folder: &Path) -> Vec<Value> {
    std::fs::read_to_string(folder.join("events.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect()
}

/// Adds a finished folder's video to the media library with its compact recording, then
/// deletes the folder.
async fn keep(
    svc: &AgentService,
    folder: &Path,
    name: &str,
    project: Option<String>,
    summary: &Value,
) -> Result<Done, AgentError> {
    let meta: Value =
        serde_json::from_str(&std::fs::read_to_string(folder.join("recording.json"))?)
            .map_err(|e| failed(format!("recording.json: {e}")))?;
    let events = read_events(folder);
    let file = folder.join(meta["video"]["file"].as_str().unwrap_or("screen.mp4"));
    if !file.is_file() {
        return Err(failed("The recording has no video."));
    }
    let compact = compact_recording(&meta, &events);
    let file = {
        let file = file.clone();
        tokio::task::spawn_blocking(move || one_sound_track(&file))
            .await
            .map_err(|e| AgentError::Internal(format!("sound mix failed: {e}")))?
    };
    let text_of = |key: &str| {
        meta.get(key)
            .or_else(|| summary.get(key))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let stopped = text_of("stopped");
    let error = text_of("error");
    let made = crate::media_import::import_media_file(
        svc.media(),
        &file,
        Some(&format!("{name}.mp4")),
        project,
    )
    .await?;
    let media_id = made.record.id.clone();
    let count = |k: &str| compact[k].as_array().map_or(0, Vec::len);
    let facts = json!({
        "seconds": compact["duration"], "frame": compact["frame"], "clicks": count("clicks"),
        "keys": count("keys"), "marks": count("marks"), "stopped": stopped,
    });
    svc.media()
        .update_record(&media_id, |record| {
            let mut next = record.clone();
            next.extra.insert("recording".into(), facts.clone());
            Some(next)
        })
        .await?;
    std::fs::write(
        svc.media().sidecar_path(&media_id, ".recording.json"),
        compact.to_string(),
    )?;
    let _ = std::fs::remove_dir_all(folder);
    Ok(Done {
        id: String::new(),
        media_id,
        compact,
        stopped,
        error,
    })
}

/// The helper writes the computer's sound and the microphone as two tracks; kino plays a clip's
/// first track only, so both are mixed into one (the picture is copied as it is).
fn one_sound_track(file: &Path) -> PathBuf {
    let tools = kino_render_gpu::FfmpegPipeConfig::default();
    let probe = std::process::Command::new(&tools.ffprobe_path)
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=index",
            "-of",
            "csv=p=0",
        ])
        .arg(file)
        .output();
    let count = probe
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count()
        })
        .unwrap_or(0);
    if count < 2 {
        return file.to_path_buf();
    }
    let mixed = file.with_file_name("screen-mixed.mp4");
    let inputs: String = (0..count).map(|i| format!("[0:a:{i}]")).collect();
    let made = std::process::Command::new(&tools.ffmpeg_path)
        .args(["-v", "error", "-y", "-i"])
        .arg(file)
        .args([
            "-filter_complex",
            &format!("{inputs}amix=inputs={count}:duration=longest:normalize=0[a]"),
            "-map",
            "0:v:0",
            "-map",
            "[a]",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
        ])
        .arg(&mixed)
        .status();
    if made.is_ok_and(|s| s.success()) {
        mixed
    } else {
        file.to_path_buf()
    }
}

// ---- compacting ---------------------------------------

fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}
fn time(value: f64) -> f64 {
    round_to(value, 2)
}
fn point(value: f64) -> f64 {
    round_to(value, 1)
}

/// The kind of a typed character: kino keeps kinds, never the text.
fn key_kind(key: Option<&str>) -> String {
    let Some(key) = key.filter(|k| !k.is_empty()) else {
        return "other".into();
    };
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return key.to_string();
    };
    if c.is_alphabetic() {
        "letter"
    } else if c.is_numeric() {
        "digit"
    } else if c == ' ' {
        "space"
    } else if !c.is_control() && !c.is_whitespace() {
        "punctuation"
    } else {
        "other"
    }
    .into()
}

fn off_line(a: &[f64; 4], b: &[f64; 4], p: &[f64; 4]) -> f64 {
    let span = b[0] - a[0];
    let share = if span > 0.0 {
        (p[0] - a[0]) / span
    } else {
        0.0
    };
    (a[1] + (b[1] - a[1]) * share - p[1]).hypot(a[2] + (b[2] - a[2]) * share - p[2])
}

/// Drops samples the straight line between their kept neighbors passes within `tolerance` of;
/// samples whose cursor shape differs are kept.
fn thin_path(samples: &[[f64; 4]], tolerance: f64) -> Vec<[f64; 4]> {
    if samples.len() < 3 {
        return samples.to_vec();
    }
    let mut kept = vec![samples[0]];
    let mut anchor = 0;
    let mut end = 2;
    while end < samples.len() {
        let mut fits = samples[end][3] == samples[anchor][3];
        let mut index = anchor + 1;
        while fits && index < end {
            fits = samples[index][3] == samples[anchor][3]
                && off_line(&samples[anchor], &samples[end], &samples[index]) <= tolerance;
            index += 1;
        }
        if fits && end - anchor < 240 {
            end += 1;
            continue;
        }
        anchor = end - 1;
        kept.push(samples[anchor]);
        end = anchor + 2;
    }
    kept.push(samples[samples.len() - 1]);
    kept
}

fn evenly<T: Clone>(items: Vec<T>, most: usize) -> Vec<T> {
    if items.len() <= most {
        return items;
    }
    (0..most)
        .map(|i| {
            items[((i * (items.len() - 1)) as f64 / (most - 1) as f64).round() as usize].clone()
        })
        .collect()
}

/// The compact copy of a recording a video layer keeps: `meta` is recording.json, `events` the
/// parsed lines of events.jsonl.
pub fn compact_recording(meta: &Value, events: &[Value]) -> Value {
    let num = |v: &Value| v.as_f64().filter(|n| n.is_finite());
    let frame = [
        point(num(&meta["frame"]["width"]).unwrap_or(0.0)),
        point(num(&meta["frame"]["height"]).unwrap_or(0.0)),
    ];
    let duration = round_to(num(&meta["duration"]).unwrap_or(0.0).max(0.0), 3);
    let late = duration + 0.5;
    let mut sorted: Vec<&Value> = events
        .iter()
        .filter(|e| num(&e["t"]).is_some_and(|t| (0.0..=late).contains(&t)))
        .collect();
    sorted.sort_by(|a, b| {
        num(&a["t"])
            .unwrap_or(0.0)
            .partial_cmp(&num(&b["t"]).unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut shapes: Vec<String> = Vec::new();
    let mut shape_index = |cursor: Option<&Value>| -> f64 {
        let name = cursor
            .and_then(|c| match c {
                Value::String(s) => meta["cursors"].get(s),
                Value::Number(n) => n.as_u64().and_then(|i| meta["cursors"].get(i as usize)),
                _ => None,
            })
            .and_then(|c| c["shape"].as_str())
            .unwrap_or("arrow")
            .to_string();
        match shapes.iter().position(|s| *s == name) {
            Some(i) => i as f64,
            None => {
                shapes.push(name);
                (shapes.len() - 1) as f64
            }
        }
    };
    let button_of = |e: &Value| match e["button"].as_str() {
        Some(b @ ("left" | "right" | "other")) => b.to_string(),
        _ => "left".to_string(),
    };
    let mut raw: Vec<[f64; 4]> = Vec::new();
    let (mut clicks, mut drags, mut keys, mut marks, mut carets, mut scrolls) = (
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    // button -> [at, x, y, farthest]
    let mut pressed: Vec<(String, [f64; 4])> = Vec::new();
    let mut shape: Option<f64> = None;
    let mut last: Option<[f64; 4]> = None;
    for event in sorted {
        let at = num(&event["t"]).unwrap_or(0.0);
        let kind = event["type"].as_str().unwrap_or("");
        let xy = num(&event["x"]).zip(num(&event["y"]));
        match (kind, xy) {
            ("move", Some((x, y))) => {
                if event.get("cursor").is_some() {
                    shape = Some(shape_index(event.get("cursor")));
                }
                let s = *shape.get_or_insert_with(|| shape_index(None));
                // A long gap means the pointer stood still until just before this move.
                if let Some(prev) = last
                    && at - prev[0] > 0.05
                {
                    raw.push([at - 1.0 / 60.0, prev[1], prev[2], prev[3]]);
                }
                let sample = [at, x, y, s];
                last = Some(sample);
                raw.push(sample);
                for (_, press) in &mut pressed {
                    press[3] = press[3].max((x - press[1]).hypot(y - press[2]));
                }
            }
            ("down", Some((x, y))) => {
                let button = button_of(event);
                let source = event["source"]
                    .as_str()
                    .filter(|s| ["agent", "person"].contains(s))
                    .unwrap_or("unknown");
                clicks.push(json!([time(at), point(x), point(y), button, source]));
                pressed.retain(|(b, _)| *b != button);
                pressed.push((button, [at, x, y, 0.0]));
            }
            ("up", _) => {
                let button = button_of(event);
                if let Some(index) = pressed.iter().position(|(b, _)| *b == button) {
                    let (_, press) = pressed.remove(index);
                    let (ux, uy) = xy.unwrap_or((press[1], press[2]));
                    if press[3] > DRAG_DISTANCE
                        || (ux - press[1]).hypot(uy - press[2]) > DRAG_DISTANCE
                    {
                        drags.push(json!([time(press[0]), time(at)]));
                    }
                }
            }
            ("key", _) => {
                let shortcut = event["shortcut"].as_bool() == Some(true);
                let kind = if shortcut {
                    let mut parts: Vec<String> = event["mods"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|m| m.as_str().map(str::to_string))
                        .collect();
                    parts.push(event["key"].as_str().unwrap_or("other").to_string());
                    parts.join("+")
                } else {
                    key_kind(event["key"].as_str())
                };
                let kind: String = kind.chars().take(32).collect();
                keys.push(json!([time(at), kind, u8::from(shortcut)]));
            }
            ("mark", _) => {
                if let Some(label) = event["label"].as_str() {
                    marks.push(json!([
                        time(at),
                        label.chars().take(120).collect::<String>()
                    ]));
                }
            }
            ("caret", Some((x, y))) => {
                if let (Some(w), Some(h)) = (num(&event["width"]), num(&event["height"])) {
                    carets.push(json!([time(at), point(x), point(y), point(w), point(h)]));
                }
            }
            ("scroll", Some((x, y))) => scrolls.push(json!([time(at), point(x), point(y)])),
            _ => {}
        }
    }
    let mut tolerance = THIN_TOLERANCE;
    let mut moves = thin_path(&raw, tolerance);
    while moves.len() > MAX_MOVES && tolerance < 64.0 {
        tolerance *= 2.0;
        moves = thin_path(&raw, tolerance);
    }
    let moves: Vec<[f64; 4]> = evenly(moves, MAX_MOVES)
        .into_iter()
        .map(|[t, x, y, s]| [time(t), point(x), point(y), s])
        .collect();
    // Rounding can put two samples on one time; the later wins.
    let moves: Vec<Value> = moves
        .iter()
        .enumerate()
        .filter(|(i, m)| *i + 1 == moves.len() || moves[i + 1][0] > m[0])
        .map(|(_, m)| json!([m[0], m[1], m[2], m[3] as u64]))
        .collect();
    let scale = num(&meta["scale"]).filter(|s| *s > 0.0).unwrap_or(1.0);
    json!({
        "version": RECORDING_VERSION, "frame": frame, "scale": scale, "duration": duration,
        "moves": moves, "shapes": if shapes.is_empty() { vec!["arrow".to_string()] } else { shapes },
        "clicks": evenly(clicks, MAX_ITEMS), "drags": evenly(drags, MAX_ITEMS),
        "keys": evenly(keys, MAX_ITEMS), "marks": evenly(marks, MAX_ITEMS),
        "carets": evenly(carets, MAX_ITEMS), "scrolls": evenly(scrolls, MAX_ITEMS),
    })
}

/// The compact recording kept next to a library video, when it has one.
pub fn recording_for(svc: &AgentService, media_id: &str) -> Option<Value> {
    let text =
        std::fs::read_to_string(svc.media().sidecar_path(media_id, ".recording.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    kino_schema::recording::validate_recording_value(&value, "recording")
        .ok()
        .map(|()| value)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::json;

    use super::{Active, RecordingSnapshot, State, format_target_label};

    fn test_active(started: Instant) -> Active {
        Active {
            id: "rec-1".into(),
            folder: std::path::PathBuf::from("/tmp/rec-1.kinorec"),
            name: "Take 1".into(),
            project: None,
            started,
            target_label: "Cursor: app.tsx".into(),
            paused: false,
            paused_at: None,
            paused_total: Duration::ZERO,
            marks_count: 0,
            clicks_count: 0,
        }
    }

    #[test]
    fn recording_snapshot_default_is_idle() {
        let snap = RecordingSnapshot::default();
        assert!(!snap.active);
        assert!(!snap.paused);
        assert!(snap.id.is_empty());
        assert!(snap.target_label.is_empty());
        assert_eq!(snap.elapsed_secs, 0);
        assert_eq!(snap.marks, 0);
        assert_eq!(snap.clicks, 0);
        assert_eq!(snap.last_saved_name, None);
        assert_eq!(snap.last_saved_media_id, None);
        assert_eq!(snap.last_saved_src, None);
    }

    #[test]
    fn format_target_label_handles_window_display_and_area() {
        assert_eq!(
            format_target_label(Some(&json!({ "kind": "window", "app": "Cursor" }))),
            "Cursor"
        );
        assert_eq!(
            format_target_label(Some(&json!({
                "kind": "window",
                "app": "Cursor",
                "title": "app.tsx"
            }))),
            "Cursor: app.tsx"
        );
        assert_eq!(
            format_target_label(Some(&json!({
                "kind": "window",
                "app": "Cursor",
                "title": "Cursor"
            }))),
            "Cursor"
        );
        assert_eq!(
            format_target_label(Some(&json!({
                "kind": "window",
                "app": "Cursor",
                "title": "   "
            }))),
            "Cursor"
        );
        assert_eq!(
            format_target_label(Some(&json!({ "kind": "display", "displayId": 1 }))),
            "Display 1"
        );
        assert_eq!(
            format_target_label(Some(&json!({ "kind": "display" }))),
            "Display"
        );
        assert_eq!(
            format_target_label(Some(&json!({ "kind": "area", "displayId": 1 }))),
            "Screen area"
        );
        assert_eq!(format_target_label(None), "Display");
    }

    #[test]
    fn pause_and_resume_freeze_elapsed_timer() {
        let t0 = Instant::now();
        let mut active = test_active(t0);

        assert_eq!(active.elapsed_secs_at(t0 + Duration::from_secs(5)), 5);

        // Pause at t0 + 5s; elapsed stays frozen at 5s while paused.
        active.pause(t0 + Duration::from_secs(5));
        assert!(active.paused);
        assert_eq!(active.elapsed_secs_at(t0 + Duration::from_secs(12)), 5);

        // Calling pause again while paused does not reset paused_at.
        active.pause(t0 + Duration::from_secs(10));
        assert_eq!(active.elapsed_secs_at(t0 + Duration::from_secs(15)), 5);

        // Resume at t0 + 15s (10s paused); at t0 + 18s elapsed is 8s.
        active.resume(t0 + Duration::from_secs(15));
        assert!(!active.paused);
        assert_eq!(active.paused_total, Duration::from_secs(10));
        assert_eq!(active.elapsed_secs_at(t0 + Duration::from_secs(18)), 8);

        // Second pause/resume cycle accumulates paused_total cleanly.
        active.pause(t0 + Duration::from_secs(18));
        active.resume(t0 + Duration::from_secs(23));
        assert_eq!(active.paused_total, Duration::from_secs(15));
        assert_eq!(active.elapsed_secs_at(t0 + Duration::from_secs(25)), 10);

        // Calling resume again while running is a no-op.
        active.resume(t0 + Duration::from_secs(30));
        assert_eq!(active.paused_total, Duration::from_secs(15));
    }

    #[test]
    fn snapshot_exposes_and_clears_last_saved_fields() {
        let mut state = State::default();
        assert_eq!(state.snapshot(), RecordingSnapshot::default());

        // Empty media_id does not record a saved summary.
        state.record_saved("Broken take".into(), "");
        assert_eq!(state.snapshot().last_saved_media_id, None);

        let mut active = test_active(Instant::now());
        active.marks_count = 3;
        active.clicks_count = 7;
        state.active = Some(active);
        let running = state.snapshot();
        assert!(running.active);
        assert!(!running.paused);
        assert_eq!(running.id, "rec-1");
        assert_eq!(running.target_label, "Cursor: app.tsx");
        assert_eq!(running.marks, 3);
        assert_eq!(running.clicks, 7);

        // Recording finishes and populates last_saved.
        state.active = None;
        state.record_saved("Export flow".into(), "med-42");
        let after = state.snapshot();
        assert!(!after.active);
        assert_eq!(after.marks, 0);
        assert_eq!(after.clicks, 0);
        assert_eq!(after.last_saved_name.as_deref(), Some("Export flow"));
        assert_eq!(after.last_saved_media_id.as_deref(), Some("med-42"));
        assert_eq!(after.last_saved_src.as_deref(), Some("/api/media/med-42"));

        // Clearing removes the saved-take notice.
        state.last_saved = None;
        assert_eq!(state.snapshot(), RecordingSnapshot::default());
    }
}
