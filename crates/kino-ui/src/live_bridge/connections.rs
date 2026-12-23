//! The agent apps on this Mac and the `kino` command.

use super::*;

/// Runs `job` beside the bridge.
pub(super) fn run(ctx: &CommandCtx<'_>, job: ConnectionJob) {
    if let Some(links) = ctx.state.links.clone() {
        ctx.rt.spawn(links.run(job));
    }
}

#[derive(Clone, Copy)]
pub(super) enum ConnectionJob {
    /// Replace skill copies from an older kino, and say once what still needs a click.
    Launch,
    Read,
    Connect(SingleClient),
    InstallCommand,
}

/// Runs the jobs on the person's agents and the `kino` command beside the command queue, one
/// at a time.
#[derive(Clone)]
pub(super) struct ConnectionWork {
    data_dir: PathBuf,
    no_outside: bool,
    queue: Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: broadcast::Sender<()>,
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl ConnectionWork {
    pub(super) fn new(
        service: &AgentService,
        queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
        notify: &broadcast::Sender<()>,
    ) -> Self {
        Self {
            data_dir: service.config().data_dir.clone(),
            no_outside: service.config().no_outside || kino_platform::is_outside_blocked(),
            queue: Arc::clone(queue),
            notify: notify.clone(),
            turn: Arc::default(),
        }
    }

    pub(super) async fn run(self, job: ConnectionJob) {
        let _turn = self.turn.lock().await;
        let env: HashMap<String, String> = std::env::vars().collect();
        // An app opened from the Finder does not have Terminal's PATH: ask the login shell.
        let login_path = resolve_login_path(&env)
            .await
            .or_else(|| env.get("PATH").cloned())
            .unwrap_or_default();
        let Ok(opts) = SetupOptions::from_env(SetupClient::All, false, false, false, false) else {
            return;
        };
        // A kino on another data folder (a test, a preview) reads the agents but never
        // changes them.
        let own_data = home_data_dir(&opts.home);
        let is_main =
            !self.no_outside && self.data_dir.canonicalize().ok() == own_data.canonicalize().ok();
        let manager = ConnectionManager::new(opts, &env, &login_path);
        let events = tokio::task::spawn_blocking(move || connection_events(&manager, job, is_main))
            .await
            .unwrap_or_default();
        for event in events {
            push_event(&self.queue, &self.notify, event);
        }
    }
}

fn connection_events(
    manager: &ConnectionManager,
    job: ConnectionJob,
    is_main: bool,
) -> Vec<LiveEvent> {
    let changed = match job {
        ConnectionJob::Read => Ok(None),
        // Only the installed app updates copies by itself, never a build from source.
        ConnectionJob::Launch if is_main && running_app_bundle().is_some() => {
            manager.refresh_copies().map(|updated| {
                let names: Vec<&str> = updated.iter().map(|client| client.label()).collect();
                (!names.is_empty())
                    .then(|| format!("Updated kino's instructions for {}.", join_names(&names)))
            })
        }
        ConnectionJob::Launch => Ok(None),
        _ if !is_main => Err(AgentError::InvalidInput(
            "Test workspace active; agent settings unchanged.".into(),
        )),
        ConnectionJob::Connect(client) => manager.connect(client).map(|outcome| {
            let text = match outcome {
                ConnectOutcome::Connected => format!(
                    "Connected {}. Start a new {} session to use kino there.",
                    client.label(),
                    client.label()
                ),
                ConnectOutcome::Updated => format!(
                    "Updated {}. Start a new {} session to pick up the change.",
                    client.label(),
                    client.label()
                ),
                ConnectOutcome::AlreadyUpToDate => {
                    format!("{} is already connected.", client.label())
                }
            };
            Some(text)
        }),
        ConnectionJob::InstallCommand => manager
            .install_command()
            .map(|_| Some("Open a new Terminal window and type kino.".to_string())),
    };
    let links = manager.read();
    let flash = match changed {
        Err(AgentError::InvalidInput(text)) => Some(LiveEvent::ErrorFlash(text)),
        Err(err) => Some(LiveEvent::ErrorFlash(err.to_string())),
        Ok(Some(text)) => Some(LiveEvent::StatusFlash(text)),
        Ok(None) => {
            let waiting = links.reminders();
            (matches!(job, ConnectionJob::Launch) && is_main && !waiting.is_empty()).then(|| {
                LiveEvent::StatusFlash(format!(
                    "Update kino for {}: Settings > Agents.",
                    join_names(&waiting)
                ))
            })
        }
    };
    std::iter::once(LiveEvent::ConnectionsChanged(links))
        .chain(flash)
        .collect()
}

fn join_names(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::TempDir;
    use super::*;

    #[test]
    fn connection_events_report_connected_updated_and_already_connected() {
        use std::os::unix::fs::PermissionsExt;
        let temp = TempDir::new("conn-events");
        let app_skill = temp.path.join("kino.app/Contents/Resources/skills/kino");
        fs::create_dir_all(app_skill.join("references")).unwrap();
        fs::write(app_skill.join("SKILL.md"), "---\nname: kino\n---\none\n").unwrap();
        let kino_bin = temp.path.join("kino.app/Contents/MacOS/kino");
        fs::create_dir_all(kino_bin.parent().unwrap()).unwrap();
        fs::write(&kino_bin, "").unwrap();
        fs::set_permissions(&kino_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let tools = temp.path.join("tools");
        fs::create_dir_all(&tools).unwrap();
        let agy_bin = tools.join("agy");
        fs::write(&agy_bin, "").unwrap();
        fs::set_permissions(&agy_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let home = temp.path.join("home");
        fs::create_dir_all(&home).unwrap();

        let opts = SetupOptions {
            home: home.clone(),
            kino_bin,
            skill_source: Some(app_skill),
            client: SetupClient::All,
            dry_run: false,
            uninstall: false,
            include_mcp: true,
            include_skill: true,
            backup_dir: temp.path.join("backups"),
        };
        let env = HashMap::from([("SHELL".to_string(), "/bin/zsh".to_string())]);
        let manager = ConnectionManager::new(opts, &env, tools.to_str().unwrap());

        let first_flash = |events: Vec<LiveEvent>| {
            events.into_iter().find_map(|ev| match ev {
                LiveEvent::StatusFlash(s) => Some(s),
                _ => None,
            })
        };

        assert_eq!(
            first_flash(connection_events(
                &manager,
                ConnectionJob::Connect(SingleClient::Agy),
                true
            ))
            .as_deref(),
            Some("Connected Antigravity. Start a new Antigravity session to use kino there.")
        );
        assert_eq!(
            first_flash(connection_events(
                &manager,
                ConnectionJob::Connect(SingleClient::Agy),
                true
            ))
            .as_deref(),
            Some("Antigravity is already connected.")
        );

        let agy_cfg = SingleClient::Agy.mcp_config_path(&home);
        fs::write(
            &agy_cfg,
            r#"{"mcpServers":{"kino":{"command":"/old/kino","args":["mcp"],"disabled":true}}}"#,
        )
        .unwrap();
        assert_eq!(
            first_flash(connection_events(
                &manager,
                ConnectionJob::Connect(SingleClient::Agy),
                true
            ))
            .as_deref(),
            Some("Updated Antigravity. Start a new Antigravity session to pick up the change.")
        );
    }
}
