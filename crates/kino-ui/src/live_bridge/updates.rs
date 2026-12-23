//! Newer versions of kino.

use super::*;

/// Asks whether there is a newer kino.
pub(super) async fn check(ctx: &mut CommandCtx<'_>) {
    let Some(updater) = ctx.state.updater.clone() else {
        return;
    };
    let queue = Arc::clone(ctx.queue);
    let notify = ctx.notify.clone();
    ctx.rt.spawn(async move {
        let event = match updater.check_for_updates().await {
            Ok(update) => {
                let version = update.available_version.unwrap_or_default();
                LiveEvent::StatusFlash(match update.status {
                    UpdateStatus::UpToDate => {
                        format!("kino {} is the newest version.", update.current_version)
                    }
                    UpdateStatus::Available => format!("kino {version} is available."),
                    UpdateStatus::Downloading => format!("Downloading kino {version}."),
                    _ => format!("kino {version} is downloaded."),
                })
            }
            Err(err) => LiveEvent::ErrorFlash(update_error_text(err)),
        };
        push_event(&queue, &notify, event);
    });
}

/// Downloads the newer kino.
pub(super) async fn download(ctx: &mut CommandCtx<'_>) {
    let Some(updater) = ctx.state.updater.clone() else {
        return;
    };
    let queue = Arc::clone(ctx.queue);
    let notify = ctx.notify.clone();
    ctx.rt.spawn(async move {
        let event = match updater.download_update().await {
            Ok(update) => LiveEvent::StatusFlash(format!(
                "kino {} is downloaded. Restart to update.",
                update.available_version.unwrap_or_default()
            )),
            Err(err) => LiveEvent::ErrorFlash(update_error_text(err)),
        };
        push_event(&queue, &notify, event);
    });
}

/// Installs the downloaded kino and opens it again.
pub(super) fn restart(ctx: &mut CommandCtx<'_>) {
    let Some(updater) = ctx.state.updater.clone() else {
        return;
    };
    let event = match updater.install_and_restart() {
        Ok(()) => LiveEvent::QuitForUpdate,
        Err(err) => LiveEvent::ErrorFlash(update_error_text(err)),
    };
    ctx.tell(event);
}

fn update_error_text(err: PlatformError) -> String {
    match err {
        PlatformError::Unavailable(text) | PlatformError::NotAllowed(text) => text,
        other => other.to_string(),
    }
}

/// How often a running app looks for an update again after the check at launch.
const UPDATE_RECHECK: Duration = Duration::from_secs(24 * 60 * 60);

/// Creates the updater, picks up or deletes what the last run left in its folder, reports a
/// failed install, and starts the automatic check: 8 s after launch, then once a day, only
/// while the switch is on.
pub(super) fn start_updater(
    service: &AgentService,
    rt: &tokio::runtime::Handle,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
) -> Arc<AppUpdater> {
    let data_dir = &service.config().data_dir;
    let updater = Arc::new(AppUpdater::for_this_app(
        env!("CARGO_PKG_VERSION"),
        data_dir.join("updates"),
        service.config().no_outside,
        read_persisted_auto_check(data_dir),
    ));
    {
        let queue = Arc::clone(queue);
        let notify = notify.clone();
        updater.set_listener(move |update| {
            push_event(&queue, &notify, LiveEvent::UpdateChanged(update.clone()));
        });
    }
    let checker = Arc::clone(&updater);
    let queue = Arc::clone(queue);
    let notify = notify.clone();
    rt.spawn(async move {
        if checker.state().can_check() {
            if let Some(failure) = checker.resume_or_clear().await {
                push_event(&queue, &notify, LiveEvent::ErrorFlash(failure));
            } else if checker.state().status == UpdateStatus::ReadyToRestart {
                push_event(
                    &queue,
                    &notify,
                    LiveEvent::StatusFlash(
                        "An update is downloaded: Settings > General.".to_string(),
                    ),
                );
            }
        }
        let mut wait = Duration::from_millis(DEFAULT_STARTUP_DELAY_MS);
        loop {
            tokio::time::sleep(wait).await;
            wait = UPDATE_RECHECK;
            if !checker.state().should_schedule_startup_check() {
                continue;
            }
            // A failed automatic check stays quiet: the Updates section shows why.
            if let Ok(update) = checker.check_for_updates().await
                && update.status == UpdateStatus::Available
            {
                let version = update.available_version.unwrap_or_default();
                push_event(
                    &queue,
                    &notify,
                    LiveEvent::StatusFlash(format!(
                        "kino {version} is available: Settings > General."
                    )),
                );
            }
        }
    });
    updater
}
