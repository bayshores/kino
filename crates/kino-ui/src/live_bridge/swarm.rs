//! Several agents at once on one video.

use super::*;

/// Starts a swarm on the open video.
pub(super) async fn launch(
    ctx: &mut CommandCtx<'_>,
    goal: String,
    slots: Vec<crate::state::SwarmSlotDraft>,
) {
    let Some(pid) = ctx.service.current_project().read() else {
        ctx.fail("Open a project before launching a swarm.".to_string());
        return;
    };
    match launch_swarm_on_project(ctx.service, ctx.rt, &pid, &goal, slots).await {
        Ok(count) => {
            ctx.sync().await;
            ctx.say(format!("Launched swarm with {count} agents."));
        }
        Err(err) => {
            ctx.fail(err);
        }
    }
}

/// Sends the swarm a note.
pub(super) async fn steer(ctx: &mut CommandCtx<'_>, worker_id: Option<String>, note: String) {
    let Some(pid) = ctx.service.current_project().read() else {
        return;
    };
    let clean = note.trim();
    if clean.is_empty() {
        return;
    }
    let sent = ask_engine(
        ctx.service,
        ToolVerb::Notes,
        json!({
            "action": "add",
            "project": pid,
            "text": format!("Swarm steer: {clean}"),
        }),
        Some(pid.clone()),
    )
    .await;
    if let Err(why) = sent {
        let text = format!("Could not send that to the swarm: {why}");
        ctx.fail(text);
        return;
    }
    let shoot = ctx.service.shoot_screen();
    if shoot.is_some_and(|screen| screen.project == pid) {
        // kino stops filming for the person's own words only, and it looks for them here.
        let line = json!({ "id": "swarm-steer", "from": "You", "text": clean, "steer": true });
        let told = ctx.service.agent_state();
        let told = told.update(&pid, |st| st.inbox.push(line)).await;
        if let Err(why) = told {
            ctx.fail(format!("Could not stop the filming for that: {why}"));
            return;
        }
    }
    if let Some(wid) = worker_id {
        ctx.service.swarm().update_worker_status(
            &pid,
            &wid,
            kino_agent::swarm::SwarmWorkerStatus::Running,
            Some(clean),
            None,
            None,
        );
    }
    ctx.sync().await;
    ctx.say("Sent steer note to swarm.".to_string());
}

/// Stops one agent of the swarm.
pub(super) async fn stop_worker(ctx: &mut CommandCtx<'_>, worker_id: String) {
    if let Some(pid) = ctx.service.current_project().read() {
        ctx.service.swarm().cancel_worker(&pid, &worker_id);
        ctx.sync().await;
        ctx.say("Stopped swarm worker.".to_string());
    }
}

/// Stops the whole swarm.
pub(super) async fn stop_all(ctx: &mut CommandCtx<'_>) {
    if let Some(pid) = ctx.service.current_project().read() {
        let count = ctx.service.swarm().cancel_all(&pid);
        ctx.sync().await;
        ctx.say(format!("Stopped {count} swarm workers."));
    }
}

pub(super) async fn launch_swarm_on_project(
    service: &AgentService,
    rt: &tokio::runtime::Handle,
    pid: &str,
    goal: &str,
    slots: Vec<crate::state::SwarmSlotDraft>,
) -> Result<usize, String> {
    let clean_goal = goal.trim().to_string();
    if clean_goal.is_empty() {
        return Err("Enter a goal for the swarm first.".to_string());
    }
    let specs: Vec<kino_agent::swarm::SwarmWorkerSpec> = slots
        .into_iter()
        .map(|slot| {
            let provider = ProviderKind::parse(&slot.provider).unwrap_or(ProviderKind::ClaudeCode);
            let focus = if slot.focus.trim().is_empty() {
                kino_agent::swarm::SwarmRolePreset::parse(&slot.role)
                    .map(|p| p.ownership_hint().to_string())
                    .unwrap_or_default()
            } else {
                slot.focus
            };
            kino_agent::swarm::SwarmWorkerSpec {
                id: slot.id,
                role: slot.role,
                provider,
                model: slot.model.filter(|m| !m.trim().is_empty()),
                effort: slot.effort.filter(|e| !e.trim().is_empty()),
                focus,
            }
        })
        .collect();
    let (session, receivers) = service
        .swarm()
        .create_session(pid, &clean_goal, specs)
        .map_err(|err| format!("Could not start swarm: {err}"))?;
    let all_specs: Vec<_> = session.workers.iter().map(|w| w.spec.clone()).collect();
    let agent_env = service.ready_probe().effective_env().await;
    let model_cache = ModelCache::load(&ModelCache::path_in(&service.config().data_dir));
    let settings = service.dashboard_state().settings();
    let kino_bin = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(ToString::to_string))
        .unwrap_or_else(|| "kino".to_string());
    let mut cancel_map: std::collections::HashMap<_, _> = receivers.into_iter().collect();

    for worker in &session.workers {
        let Some(cancel_rx) = cancel_map.remove(&worker.spec.id) else {
            continue;
        };
        let Some(program) = find_provider_binary(worker.spec.provider, &agent_env) else {
            service.swarm().update_worker_status(
                pid,
                &worker.spec.id,
                kino_agent::swarm::SwarmWorkerStatus::Failed,
                Some("App not installed"),
                None,
                Some(&format!(
                    "{} is not installed on this Mac.",
                    worker.spec.provider.label()
                )),
            );
            continue;
        };
        let launch = model_cache.launch(
            worker.spec.provider,
            worker.spec.model.as_deref(),
            worker.spec.effort.as_deref(),
        );
        let watches_video = model_cache.watches_video(
            worker.spec.provider,
            launch.model.as_deref(),
            worker.spec.model.as_deref(),
        );
        let prompt = kino_agent::swarm::build_worker_prompt(&clean_goal, &worker.spec, &all_specs);
        let worker_dir = service
            .config()
            .data_dir
            .join("agent")
            .join("swarms")
            .join(format!("{}-{}", session.id, worker.spec.id));
        let _ = std::fs::create_dir_all(&worker_dir);
        let mut env_overrides = agent_process_env(&service.config().data_dir, &agent_env);
        env_overrides.insert("KINO_AGENT_NAME".to_string(), worker.agent_name.clone());
        env_overrides.insert(
            "KINO_AGENT_APP".to_string(),
            worker.spec.provider.label().to_string(),
        );
        env_overrides.insert("KINO_AGENT_ROLE".to_string(), worker.spec.role.clone());
        if let Some(m) = launch.model.as_deref().or(worker.spec.model.as_deref()) {
            env_overrides.insert("KINO_AGENT_MODEL".to_string(), m.to_string());
        }
        let config = ProviderConfig {
            kind: worker.spec.provider,
            program,
            cwd: worker_dir.clone(),
            folder: worker_dir,
            mcp: McpServerSpec {
                command: kino_bin.clone(),
                args: agent_mcp_args(&service.config().data_dir, agent_env.get("HOME")),
                env: env_overrides.clone(),
            },
            session: None,
            model: launch.model,
            effort: launch.effort,
            tools: match settings.agents.tools {
                kino_schema::AgentTools::Read => ProviderToolsMode::Read,
                kino_schema::AgentTools::Kino => ProviderToolsMode::KinoOnly,
            },
            stream: true,
            watches_video,
            env_overrides,
        };
        service.swarm().update_worker_status(
            pid,
            &worker.spec.id,
            kino_agent::swarm::SwarmWorkerStatus::Running,
            Some("Starting"),
            None,
            None,
        );
        let svc_bg = service.clone();
        let pid_bg = pid.to_string();
        let wid_bg = worker.spec.id.clone();
        rt.spawn(async move {
            let outcome = run_provider_turn(
                &config,
                &prompt,
                |ev| {
                    if let ChatStreamEvent::Tool { name, said, .. } = ev {
                        let brief = said.unwrap_or(name);
                        svc_bg.swarm().update_worker_status(
                            &pid_bg,
                            &wid_bg,
                            kino_agent::swarm::SwarmWorkerStatus::Running,
                            Some(&brief),
                            None,
                            None,
                        );
                    }
                },
                cancel_rx,
                &mut tokio::sync::mpsc::unbounded_channel().1,
            )
            .await;
            match outcome {
                Ok(res) if res.cancelled => {
                    svc_bg.swarm().update_worker_status(
                        &pid_bg,
                        &wid_bg,
                        kino_agent::swarm::SwarmWorkerStatus::Stopped,
                        Some("Stopped"),
                        None,
                        None,
                    );
                }
                Ok(res) if res.ok => {
                    let summary = if res.text.trim().is_empty() {
                        "Finished"
                    } else {
                        res.text.lines().next().unwrap_or("Finished")
                    };
                    svc_bg.swarm().update_worker_status(
                        &pid_bg,
                        &wid_bg,
                        kino_agent::swarm::SwarmWorkerStatus::Done,
                        Some(summary),
                        Some(&res.text),
                        None,
                    );
                }
                Ok(res) => {
                    svc_bg.swarm().update_worker_status(
                        &pid_bg,
                        &wid_bg,
                        kino_agent::swarm::SwarmWorkerStatus::Failed,
                        Some("Failed"),
                        Some(&res.text),
                        Some("Worker exited with an error."),
                    );
                }
                Err(err) => {
                    svc_bg.swarm().update_worker_status(
                        &pid_bg,
                        &wid_bg,
                        kino_agent::swarm::SwarmWorkerStatus::Failed,
                        Some("Failed"),
                        None,
                        Some(&err.to_string()),
                    );
                }
            }
            svc_bg.emit_event(json!({ "type": "swarm", "project": pid_bg }));
        });
    }
    Ok(session.workers.len())
}
