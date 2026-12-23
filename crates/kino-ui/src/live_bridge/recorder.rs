//! The screen recorder's buttons.

use super::*;

/// Stops the recording and saves it.
pub(super) async fn stop(ctx: &mut CommandCtx<'_>) {
    let stop = json!({ "step": "stop" });
    let flash = match ctx
        .service
        .recorder()
        .step(ctx.service, &stop, None, true)
        .await
    {
        Ok((data, _)) => match data.get("seconds").and_then(Value::as_f64) {
            Some(secs) => LiveEvent::StatusFlash(format!(
                "Recording saved ({}s). It is in your prompt.",
                secs.round()
            )),
            None => LiveEvent::StatusFlash("Nothing was recording.".to_string()),
        },
        Err(err) => LiveEvent::ErrorFlash(format!("Could not stop the recording: {err}")),
    };
    ctx.sync().await;
    ctx.tell(flash);
}

/// Tells the window whether kino may record, and which windows and displays there are.
pub(super) async fn probe(ctx: &mut CommandCtx<'_>) {
    let mut probe_err: Option<String> = None;
    let screen_permission = match ctx
        .service
        .recorder()
        .step(ctx.service, &json!({ "step": "permissions" }), None, true)
        .await
    {
        Ok((data, _)) => data.get("screen").and_then(Value::as_bool),
        Err(err) => {
            probe_err = Some(err.to_string());
            None
        }
    };
    let mut windows = Vec::new();
    let mut displays = Vec::new();
    if screen_permission != Some(false) && probe_err.is_none() {
        if let Ok((data, _)) = ctx
            .service
            .recorder()
            .step(ctx.service, &json!({ "step": "windows" }), None, true)
            .await
            && let Some(items) = data.get("windows").and_then(Value::as_array)
        {
            for item in items {
                let Some(id) = item.get("id").and_then(Value::as_u64).or_else(|| {
                    item.get("id")
                        .and_then(Value::as_f64)
                        .map(|v| v.round() as u64)
                }) else {
                    continue;
                };
                let app = item
                    .get("app")
                    .and_then(Value::as_str)
                    .unwrap_or("Window")
                    .trim();
                let win_title = item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let title = if win_title.is_empty() {
                    app.to_string()
                } else {
                    format!("{app} - {win_title}")
                };
                let w = item.get("width").and_then(Value::as_f64).unwrap_or(0.0);
                let h = item.get("height").and_then(Value::as_f64).unwrap_or(0.0);
                let subtitle = if w > 0.0 && h > 0.0 {
                    format!("{}x{}", w.round() as u64, h.round() as u64)
                } else {
                    String::new()
                };
                windows.push(crate::state::RecorderTargetOption {
                    id,
                    is_display: false,
                    title,
                    subtitle,
                    main: false,
                });
            }
        }
        if let Ok((data, _)) = ctx
            .service
            .recorder()
            .step(ctx.service, &json!({ "step": "displays" }), None, true)
            .await
            && let Some(items) = data.get("displays").and_then(Value::as_array)
        {
            for item in items {
                let Some(id) = item.get("id").and_then(Value::as_u64).or_else(|| {
                    item.get("id")
                        .and_then(Value::as_f64)
                        .map(|v| v.round() as u64)
                }) else {
                    continue;
                };
                let main = item.get("main").and_then(Value::as_bool) == Some(true);
                let w = item.get("width").and_then(Value::as_f64).unwrap_or(0.0);
                let h = item.get("height").and_then(Value::as_f64).unwrap_or(0.0);
                let title = if main {
                    format!("Display {id} (Main)")
                } else {
                    format!("Display {id}")
                };
                let subtitle = if w > 0.0 && h > 0.0 {
                    format!("{}x{}", w.round() as u64, h.round() as u64)
                } else {
                    String::new()
                };
                displays.push(crate::state::RecorderTargetOption {
                    id,
                    is_display: true,
                    title,
                    subtitle,
                    main,
                });
            }
        }
    }
    ctx.tell(LiveEvent::RecorderProbe {
        screen_permission,
        windows,
        displays,
        error: probe_err,
    });
    ctx.sync().await;
}

/// Starts a screen recording.
pub(super) async fn start(
    ctx: &mut CommandCtx<'_>,
    target: Value,
    audio: bool,
    mic: bool,
    name: Option<String>,
) {
    let pid = ctx.service.current_project().read();
    let mut opts = json!({
        "step": "start",
        "target": target,
        "audio": audio,
        "mic": mic,
    });
    if let Some(clean_name) = name.filter(|s| !s.trim().is_empty())
        && let Some(obj) = opts.as_object_mut()
    {
        obj.insert("name".to_string(), json!(clean_name.trim()));
    }
    let flash = match ctx
        .service
        .recorder()
        .step(ctx.service, &opts, pid, true)
        .await
    {
        Ok(_) => LiveEvent::StatusFlash("Recording started.".to_string()),
        Err(err) => LiveEvent::ErrorFlash(format!("Could not start recording: {err}")),
    };
    ctx.sync().await;
    ctx.tell(flash);
}

/// Pauses the recording, or lets it go on.
pub(super) async fn pause_or_resume(ctx: &mut CommandCtx<'_>, pause: bool) {
    let step = if pause { "pause" } else { "resume" };
    let flash = match ctx
        .service
        .recorder()
        .step(ctx.service, &json!({ "step": step }), None, true)
        .await
    {
        Ok(_) => LiveEvent::StatusFlash(
            if pause {
                "Recording paused."
            } else {
                "Recording resumed."
            }
            .to_string(),
        ),
        Err(err) => LiveEvent::ErrorFlash(format!("Could not {step} recording: {err}")),
    };
    ctx.sync().await;
    ctx.tell(flash);
}

/// Puts a named mark into the recording.
pub(super) async fn mark(ctx: &mut CommandCtx<'_>, label: String) {
    let clean = label.trim();
    if clean.is_empty() {
        return;
    }
    let flash = match ctx
        .service
        .recorder()
        .step(
            ctx.service,
            &json!({ "step": "mark", "label": clean }),
            None,
            true,
        )
        .await
    {
        Ok(_) => LiveEvent::StatusFlash(format!("Marked \"{clean}\".")),
        Err(err) => LiveEvent::ErrorFlash(format!("Could not add mark: {err}")),
    };
    ctx.sync().await;
    ctx.tell(flash);
}

/// Takes the note about the last recording away.
pub(super) async fn dismiss_last(ctx: &mut CommandCtx<'_>) {
    ctx.service.recorder().clear_last_saved();
    ctx.sync().await;
}
