//! Renders: starting and stopping one for the person, and what the window hears about each.

use super::*;
use crate::state::{RenderDoneCard, RenderFailedCard};

/// How a render ended.
#[derive(Clone, Debug, PartialEq)]
pub enum RenderOutcome {
    /// It wrote its file: the card with open, show in Finder, size and length. `None` when the
    /// engine named no file.
    Saved(Option<RenderDoneCard>),
    /// It did not save, and why.
    Failed(RenderFailedCard),
    Canceled,
}

/// The engine's record of each render, by job id.
pub(super) type RenderJobs = Arc<tokio::sync::RwLock<HashMap<String, Value>>>;

/// Starts a render of the open video.
pub(super) async fn start_render(
    ctx: &mut CommandCtx<'_>,
    format: &str,
    quality: &str,
    out: Option<String>,
) {
    let Some(pid) = ctx.service.current_project().read() else {
        let text = "Open a project before rendering.".to_string();
        ctx.fail(text);
        return;
    };
    let fmt = normalize_render_format(format);
    let qual = normalize_render_quality(quality);
    let mut input = json!({
        "action": "start",
        "project": pid,
        "format": fmt,
        "quality": qual,
    });
    if let Some(out) = out {
        input["out"] = Value::String(out);
    }
    let flash = match ask_engine(ctx.service, ToolVerb::Render, input, Some(pid.clone())).await {
        Ok(resp) => {
            let job = &resp.data["job"];
            let job_id = event_words(job, "id");
            if !job_id.is_empty() {
                while ctx.state.asked_renders.len() >= MAX_ASKED_RENDERS {
                    ctx.state.asked_renders.pop_front();
                }
                ctx.state.asked_renders.push_back(job_id.clone());
            }
            let render = ActiveRender {
                format_label: format!("{} {}", qual_label(&qual), fmt.to_ascii_uppercase()),
                project_id: pid,
                path: event_words(job, "outputPath"),
                takes_stage: true,
                job_id,
                ..ActiveRender::default()
            };
            ctx.tell(LiveEvent::RenderProgress(render));
            LiveEvent::StatusFlash(format!("Started {qual} {fmt} render."))
        }
        Err(why) => LiveEvent::ErrorFlash(format!("Could not start render: {why}")),
    };
    // After a refusal too: the window already shows a render, which goes away again.
    ctx.sync().await;
    ctx.tell(flash);
}

/// Stops the render `job_id`. The window does not know the id of a render it just asked for: then
/// the one that runs for `project_id` stops, first of all one the person started. Never a render
/// of another video.
pub(super) async fn cancel_render(ctx: &mut CommandCtx<'_>, job_id: String, project_id: String) {
    let job_id = if job_id.is_empty() {
        let jobs = ctx.service.render_jobs().read().await;
        let asked = &ctx.state.asked_renders;
        jobs.values()
            .filter(|job| event_words(job, "projectId") == project_id)
            .filter(|job| matches!(job["status"].as_str(), Some("queued" | "running")))
            .map(|job| event_words(job, "id"))
            .max_by_key(|id| asked.contains(id))
    } else {
        Some(job_id)
    };
    let Some(job_id) = job_id else {
        let text = "No active render job to cancel.".to_string();
        ctx.say(text);
        return;
    };
    let input = json!({ "action": "cancel", "id": job_id });
    // The engine's own event tells the window that the render ended.
    let canceled = ask_engine(ctx.service, ToolVerb::Render, input, Some(project_id)).await;
    ctx.sync().await;
    if let Err(why) = canceled {
        let text = format!("Could not cancel render: {why}");
        ctx.fail(text);
    }
}

/// Tells the window what the engine says about a render.
pub(super) async fn forward_render_event(
    event: &Value,
    jobs: &RenderJobs,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
) {
    let mut project_id = event_words(event, "projectId");
    let outcome = match event.get("type").and_then(Value::as_str) {
        Some("render_completed") => {
            let path = event.get("outputPath").and_then(Value::as_str);
            RenderOutcome::Saved(path.map(|path| {
                let bytes = event.get("bytes").and_then(Value::as_u64);
                let secs = event.get("durationSecs").and_then(Value::as_f64);
                let side = |key: &str| event.get(key).and_then(Value::as_u64).unwrap_or(0);
                let short_side = side("width").min(side("height"));
                let mut card = RenderDoneCard::new(path.to_string(), bytes, secs);
                if short_side > 0 {
                    card.picture_label = format!("{short_side}p");
                }
                card.project_id = project_id.clone();
                card.is_final = event_words(event, "quality") == "final";
                card
            }))
        }
        Some("render_failed") => {
            let error = event.get("error").and_then(Value::as_str);
            let error = error.unwrap_or("Render failed.");
            RenderOutcome::Failed(RenderFailedCard::new(&project_id, error))
        }
        Some("render_cancelled") => {
            // This event names only the job.
            if let Some(job) = jobs.read().await.get(&event_words(event, "jobId"))
                && project_id.is_empty()
            {
                project_id = event_words(job, "projectId");
            }
            RenderOutcome::Canceled
        }
        Some("render_queued") => {
            let format = event.get("format").and_then(Value::as_str);
            let render = ActiveRender {
                format_label: format.unwrap_or("MP4").to_ascii_uppercase(),
                project_id,
                path: event_words(event, "outputPath"),
                takes_stage: event_words(event, "quality") == "final",
                job_id: event_words(event, "jobId"),
                ..ActiveRender::default()
            };
            push_event(queue, notify, LiveEvent::RenderProgress(render));
            follow_render(event, jobs, queue, notify);
            return;
        }
        _ => return,
    };
    let ended = LiveEvent::RenderEnded {
        project_id,
        job_id: event_words(event, "jobId"),
        outcome,
    };
    push_event(queue, notify, ended);
}

/// How often the window hears how far a render is.
pub(super) const RENDER_FOLLOW_EVERY: Duration = Duration::from_millis(500);

/// Tells the window the engine's frame count while the render of a `render_queued` event runs.
/// Waits while the film is checked before it is drawn, ends with the render, and says nothing
/// while the count stands still.
fn follow_render(
    event: &Value,
    jobs: &RenderJobs,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
) {
    let job_id = event_words(event, "jobId");
    let project_id = event_words(event, "projectId");
    let (jobs, queue, notify) = (Arc::clone(jobs), Arc::clone(queue), notify.clone());
    tokio::spawn(async move {
        let mut told = None;
        loop {
            tokio::time::sleep(RENDER_FOLLOW_EVERY).await;
            let Some(now) = kino_agent::render::running_progress(&job_id) else {
                let jobs = jobs.read().await;
                let status = jobs.get(&job_id).and_then(|job| job["status"].as_str());
                if matches!(status, Some("queued" | "running")) {
                    continue;
                }
                break;
            };
            let count = (now.completed as u64, now.total as u64, now.eta_seconds);
            if now.total == 0 || told == Some(count) {
                continue;
            }
            told = Some(count);
            push_event(
                &queue,
                &notify,
                LiveEvent::RenderFrames {
                    project_id: project_id.clone(),
                    job_id: job_id.clone(),
                    done: count.0,
                    total: count.1,
                    secs_left: count.2,
                },
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_failed_render_leaves_a_card_with_its_reason() {
        use crate::state::RenderFailReason;
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let (notify, _keep) = broadcast::channel(4);
        let reason = async |error: &str| {
            let event = json!({ "type": "render_failed", "projectId": "p1", "error": error });
            forward_render_event(&event, &renders::RenderJobs::default(), &queue, &notify).await;
            match queue.lock().expect("queue").pop_back() {
                Some(LiveEvent::RenderEnded {
                    project_id,
                    outcome: RenderOutcome::Failed(card),
                    ..
                }) if project_id == "p1" && card.project_id == "p1" => card.reason,
                other => panic!("no failed card: {other:?}"),
            }
        };
        let full = "write /x.mp4: No space left on device (os error 28)";
        assert_eq!(reason(full).await, RenderFailReason::DiskFull);
        assert_eq!(
            reason("the encoder stopped early").await,
            RenderFailReason::Other
        );
    }

    #[tokio::test]
    async fn an_export_is_followed_while_its_film_is_still_being_checked() {
        let (queue, (notify, _keep)) = (Arc::default(), broadcast::channel(4));
        let jobs = renders::RenderJobs::default();
        let set = |status: &str| (String::from("R-check"), json!({ "status": status }));
        jobs.write().await.extend([set("queued")]);
        let event = json!({ "type": "render_queued", "jobId": "R-check", "projectId": "p1" });
        forward_render_event(&event, &jobs, &queue, &notify).await;
        // The follower holds the jobs for as long as it runs.
        tokio::time::sleep(renders::RENDER_FOLLOW_EVERY * 3 / 2).await;
        assert_eq!(Arc::strong_count(&jobs), 2, "nothing is drawn yet");
        jobs.write().await.extend([set("completed")]);
        tokio::time::sleep(renders::RENDER_FOLLOW_EVERY).await;
        assert_eq!(Arc::strong_count(&jobs), 1);
    }
}
