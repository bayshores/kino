//! The person's notes, marks and holds.

use super::decisions::release_beside;
use super::*;

/// Pauses the agents' edits, or lets them go on.
pub(super) async fn toggle_hold(ctx: &mut CommandCtx<'_>, held: bool) {
    let action = if held { "hold" } else { "unhold" };
    match ask_engine(
        ctx.service,
        ToolVerb::Notes,
        json!({ "action": action }),
        ctx.service.current_project().read(),
    )
    .await
    {
        Ok(_) => {
            ctx.sync().await;
            let msg = if held {
                "Agent edits paused.".to_string()
            } else {
                "Agent edits resumed.".to_string()
            };
            ctx.say(msg);
            // What waited through the hold may go on now.
            if !held && let Some(project_id) = ctx.service.current_project().read() {
                release_beside(ctx.service, ctx.rt, project_id, ctx.queue, ctx.notify);
            }
        }
        Err(err) => {
            ctx.fail(format!("Could not update hold state: {err}"));
        }
    }
}

/// Pauses the agents' edits with the person's note for them.
pub(super) async fn hold_with_note(ctx: &mut CommandCtx<'_>, note: String) {
    match ask_engine(
        ctx.service,
        ToolVerb::Notes,
        json!({ "action": "hold", "note": note }),
        ctx.service.current_project().read(),
    )
    .await
    {
        Ok(_) => {
            ctx.sync().await;
            ctx.say(format!("On hold: {note}"));
        }
        Err(err) => ctx.fail(format!("Could not update hold state: {err}")),
    }
}

/// The person's answer on a note, a stopped edit or a material need.
pub(super) async fn act_on_note(ctx: &mut CommandCtx<'_>, action: NoteActionKind) {
    let Some(pid) = ctx.service.current_project().read() else {
        ctx.fail("No open project.".to_string());
        return;
    };
    match ask_engine(
        ctx.service,
        ToolVerb::Notes,
        action.input(&pid),
        Some(pid.clone()),
    )
    .await
    {
        Ok(_) => {
            ctx.sync().await;
            ctx.say(action.done_words());
        }
        Err(err) => ctx.fail(format!("Could not save that: {err}")),
    }
}

/// Keeps whether the person would use a found sound.
pub(super) async fn mark_sound(ctx: &mut CommandCtx<'_>, id: String, used: bool) {
    let Some(pid) = ctx.service.current_project().read() else {
        ctx.fail("No open project.".to_string());
        return;
    };
    let word = if used { "use" } else { "no" };
    let input = json!({ "topic": "inspire", "name": format!("{word} {id}"), "project": pid });
    match ask_engine(ctx.service, ToolVerb::Library, input, Some(pid.clone())).await {
        Ok(reply) => {
            ctx.sync().await;
            ctx.say(reply.text);
        }
        Err(err) => {
            ctx.sync().await;
            ctx.fail(format!("Could not save that: {err}"));
        }
    }
}

/// Saves a good or bad mark on the film.
pub(super) async fn mark_reaction(
    ctx: &mut CommandCtx<'_>,
    time_secs: f64,
    kind: ReactionKind,
    playing: bool,
    scene_id: Option<String>,
) {
    if let Some(pid) = ctx.service.current_project().read() {
        let input = reaction_input(&pid, time_secs, kind, playing, scene_id.as_deref());
        if let Err(err) = ask_engine(ctx.service, ToolVerb::Notes, input, Some(pid)).await {
            ctx.fail(format!("Mark not saved: {err}"));
        }
        ctx.sync().await;
    }
}

/// Saves a batch of the viewing log. The person never sees it, so it needs no sync.
pub(super) async fn log_viewing(ctx: &mut CommandCtx<'_>, project_id: String, entries: Vec<Value>) {
    let input = json!({
        "action": "reactions",
        "project": project_id,
        "quiet": true,
        "entries": entries,
    });
    if let Err(err) = ask_engine(ctx.service, ToolVerb::Notes, input, Some(project_id)).await {
        ctx.fail(format!("Viewing log not saved: {err}"));
    }
}
