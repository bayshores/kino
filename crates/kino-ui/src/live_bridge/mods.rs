//! The mods: what the window shows of them, and installing and removing one.

use kino_agent::mods::{self, ModState};

use super::*;

/// Time between two looks at a mod that is on its way.
const LOOK: Duration = Duration::from_millis(400);

/// Sends the window the mods now, and again each time one that is on its way got further.
pub(super) fn watch(ctx: &mut CommandCtx<'_>) {
    let config = ctx.service.config().clone();
    let (queue, notify) = (Arc::clone(ctx.queue), ctx.notify.clone());
    let watch = ctx.rt.spawn(async move {
        let mut told = None;
        loop {
            let config = config.clone();
            let Ok(now) = tokio::task::spawn_blocking(move || mods::list(&config)).await else {
                return;
            };
            let moving = (now.iter()).any(|one| matches!(one.state, ModState::Installing(_)));
            if told.as_ref() != Some(&now) {
                push_event(&queue, &notify, LiveEvent::ModsChanged(now.clone()));
                told = Some(now);
            }
            if !moving {
                return;
            }
            tokio::time::sleep(LOOK).await;
        }
    });
    if let Some(before) = ctx.state.mods_watch.replace(watch.abort_handle()) {
        before.abort();
    }
}

pub(super) fn install(ctx: &mut CommandCtx<'_>, key: &str) {
    if let Err(err) = mods::install(key, ctx.service.config()) {
        ctx.fail(err.to_string());
    }
    watch(ctx);
}

pub(super) async fn remove(ctx: &mut CommandCtx<'_>, key: &'static str) {
    let config = ctx.service.config().clone();
    let done = tokio::task::spawn_blocking(move || mods::remove(key, &config)).await;
    if let Ok(Err(err)) = done {
        ctx.fail(err.to_string());
    }
    ctx.state.mark_storage_dirty();
    watch(ctx);
}
