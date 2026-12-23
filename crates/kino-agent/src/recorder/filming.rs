//! Starting a recording, and the parts only a shoot (shoot.rs) uses: a window whose pointer kino
//! moves itself, told to the recorder after each action, and a take that is thrown away.

use std::path::PathBuf;

use serde_json::{Map, Value, json};

use super::{
    Active, Done, Recorder, START_FIELDS, State, describe_done, describe_target, failed,
    format_target_label, none_running, seconds,
};
use crate::AgentService;
use crate::types::AgentError;

/// Where a recording's pointer, clicks and keys come from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PointerSource {
    /// The Mac's own pointer and keyboard.
    Real,
    /// [`Recorder::tell_pointer`]: kino drives the page itself.
    Given,
}

/// How it stands with the recording of a take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Film {
    Rolls,
    /// The person paused it.
    Paused,
    /// The person stopped it, its time is up or its window closed.
    Over,
}

impl State {
    fn films(&self, id: &str) -> bool {
        self.active.as_ref().is_some_and(|active| active.id == id)
    }

    fn film(&self, id: &str) -> Film {
        match &self.active {
            Some(active) if active.id == id && active.paused => Film::Paused,
            Some(active) if active.id == id => Film::Rolls,
            _ => Film::Over,
        }
    }

    fn last(&mut self, take: bool) -> &mut Option<Done> {
        if take {
            &mut self.last_take
        } else {
            &mut self.last_done
        }
    }

    /// Keeps a recording that ended until its agent asks: a take's result never goes to others.
    pub(super) fn remember(&mut self, done: Done) {
        let take = done.take;
        *self.last(take) = Some(done);
    }
}

fn folder_of(svc: &AgentService, id: &str) -> PathBuf {
    let root = svc.config().data_dir.join("recordings");
    root.join(format!("{id}.kinorec"))
}

impl Recorder {
    /// Records the window of a shoot, without the points at its top, and answers the recording's
    /// id. No question: the person allowed the shoot.
    pub(crate) async fn film_window(
        &self,
        svc: &AgentService,
        (window, top): (u32, f64),
        name: &str,
        project: &str,
        max_seconds: u32,
    ) -> Result<String, AgentError> {
        let mut guard = self.state.lock().await;
        let state = &mut *guard;
        self.finish_if_stopped(state, svc).await;
        let mut target = json!({ "window": window });
        if top > 0.0 {
            target["top"] = json!(top);
        }
        let options = json!({ "target": target, "name": name,
            "maxSeconds": max_seconds });
        let project = Some(project.to_string());
        let started = self.start(state, svc, &options, project, PointerSource::Given);
        let (status, _) = started.await?;
        state.last_take = None;
        Ok(status["id"].as_str().unwrap_or_default().to_string())
    }

    /// Tells the recording what kino's pointer did.
    pub(crate) async fn tell_pointer(
        &self,
        svc: &AgentService,
        id: &str,
        events: &[Value],
    ) -> Result<Film, AgentError> {
        let mut guard = self.state.lock().await;
        let state = &mut *guard;
        self.finish_if_stopped(state, svc).await;
        if !events.is_empty() {
            let params = json!({ "events": events });
            self.film_call(state, svc, id, "pointer", params).await?;
        }
        Ok(state.film(id))
    }

    /// Labels this moment of a take. A paused one takes no marks.
    pub(crate) async fn mark_film(
        &self,
        svc: &AgentService,
        id: &str,
        label: &str,
    ) -> Result<Film, AgentError> {
        let mut guard = self.state.lock().await;
        let state = &mut *guard;
        self.finish_if_stopped(state, svc).await;
        if state.film(id) == Film::Rolls {
            let params = json!({ "label": label });
            let marked = self.film_call(state, svc, id, "mark", params).await?;
            if let Some(active) = state.active.as_mut().filter(|_| marked.is_some()) {
                active.marks_count = active.marks_count.saturating_add(1);
            }
        }
        Ok(state.film(id))
    }

    /// Pauses the take, or lets it go on. A take that is over stays over.
    pub(crate) async fn hold_film(
        &self,
        svc: &AgentService,
        id: &str,
        on: bool,
    ) -> Result<(), AgentError> {
        let mut guard = self.state.lock().await;
        let state = &mut *guard;
        self.finish_if_stopped(state, svc).await;
        // The recorder's own buttons can have done it already.
        if (state.active.as_ref()).is_some_and(|active| active.id == id && active.paused == on) {
            return Ok(());
        }
        let method = if on { "pause" } else { "resume" };
        let held = self.film_call(state, svc, id, method, json!({})).await?;
        if let Some(active) = state.active.as_mut().filter(|_| held.is_some()) {
            let now = std::time::Instant::now();
            match on {
                true => active.pause(now),
                false => active.resume(now),
            }
        }
        Ok(())
    }

    /// Whether anything is being recorded now.
    pub(crate) async fn records(&self, svc: &AgentService) -> bool {
        let mut state = self.state.lock().await;
        self.finish_if_stopped(&mut state, svc).await;
        state.active.is_some()
    }

    /// How long the take is by now. `None` when it is over.
    pub(crate) async fn film_seconds(
        &self,
        svc: &AgentService,
        id: &str,
    ) -> Result<Option<f64>, AgentError> {
        let mut guard = self.state.lock().await;
        let state = &mut *guard;
        self.finish_if_stopped(state, svc).await;
        let status = self.film_call(state, svc, id, "status", json!({})).await?;
        Ok(status.and_then(|status| status["seconds"].as_f64()))
    }

    /// Asks the helper something about the take `id`. `None` when that take is over, also when it
    /// ended by itself just now.
    async fn film_call(
        &self,
        state: &mut State,
        svc: &AgentService,
        id: &str,
        method: &str,
        params: Value,
    ) -> Result<Option<Value>, AgentError> {
        if !state.films(id) {
            return Ok(None);
        }
        match self.call(state, svc, method, params).await {
            Ok(answer) => Ok(Some(answer)),
            Err(error) if state.films(id) => match self.ended(state, svc).await {
                true => Ok(None),
                false => Err(error),
            },
            Err(error) => Err(error),
        }
    }

    /// Whether the recording is over. One that is ending by itself right now gets the time to
    /// finish its file, and is kept then.
    async fn ended(&self, state: &mut State, svc: &AgentService) -> bool {
        for _ in 0..200 {
            self.finish_if_stopped(state, svc).await;
            if state.active.is_none() {
                return true;
            }
            let Ok(status) = self.call(state, svc, "status", json!({})).await else {
                break;
            };
            if matches!(status["state"].as_str(), Some("recording" | "paused")) {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        state.active.is_none()
    }

    /// Stops the recording that runs now and saves it.
    pub(super) async fn stop_active(
        &self,
        state: &mut State,
        svc: &AgentService,
        reason: &str,
    ) -> Result<Option<Done>, AgentError> {
        let take = state.active.as_ref().is_some_and(|active| active.take);
        let reason = json!({ "reason": reason });
        let summary = self.call(state, svc, "stop", reason).await?;
        // It was ending by itself already, and its file is not finished yet.
        if summary["state"] == "stopping" && self.ended(state, svc).await {
            return Ok(state.last(take).take());
        }
        Ok(self.finish(state, svc, &summary).await)
    }

    /// Ends the recording `id` and answers its clip like the step stop does. It may have ended
    /// already, by the person or a stop rule.
    pub(crate) async fn end_film(
        &self,
        svc: &AgentService,
        id: &str,
    ) -> Result<(Value, String), AgentError> {
        let mut guard = self.state.lock().await;
        let state = &mut *guard;
        self.finish_if_stopped(state, svc).await;
        let done = if state.films(id) {
            self.stop_active(state, svc, "agent").await?
        } else {
            state.last_take.take_if(|done| done.id == id)
        };
        let done = done.ok_or_else(|| failed("The recording is gone."))?;
        let told = describe_done(&done);
        if done.media_id.is_empty() {
            return Err(failed(told.1));
        }
        Ok(told)
    }

    /// Ends the recording `id` if it still runs, and deletes everything it made.
    pub(crate) async fn throw_away(&self, svc: &AgentService, id: &str) {
        let mut guard = self.state.lock().await;
        let state = &mut *guard;
        if state.films(id) {
            // An error closes the helper, which ends the recording too.
            let reason = json!({ "reason": "agent" });
            let stopped = self.call(state, svc, "stop", reason).await;
            if stopped.is_ok_and(|summary| summary["state"] == "stopping") {
                self.ended(state, svc).await;
            }
            state.active = None;
            self.drop_live();
            svc.emit_event(json!({ "type": "recording", "state": "idle" }));
        }
        if let Some(done) = state.last_take.take_if(|done| done.id == id) {
            let _ = svc.media().drop_made_media(&[done.media_id]);
            state.last_saved = None;
        }
        let _ = std::fs::remove_dir_all(folder_of(svc, id));
    }

    pub(super) async fn start(
        &self,
        state: &mut State,
        svc: &AgentService,
        options: &Value,
        project: Option<String>,
        pointer: PointerSource,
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
        let folder = folder_of(svc, &id);
        std::fs::create_dir_all(folder.with_file_name(""))?;
        let mut params = Map::new();
        params.insert("folder".into(), json!(folder));
        for key in START_FIELDS {
            if let Some(value) = options.get(key) {
                params.insert(key.into(), value.clone());
            }
        }
        if pointer == PointerSource::Given {
            params.insert("pointer".into(), json!("given"));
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
            take: pointer == PointerSource::Given,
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
