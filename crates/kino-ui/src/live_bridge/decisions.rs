//! The person's answers to what waits for them.

use kino_store::ApprovalResult;
use serde::Deserialize;

use super::shares::keep_share_links;
use super::*;

/// Approves the open video's plan.
pub(super) async fn approve_plan(ctx: &mut CommandCtx<'_>) {
    let Some(pid) = ctx.service.current_project().read() else {
        ctx.fail("No open project to approve.".to_string());
        return;
    };
    let res = ask_engine(
        ctx.service,
        ToolVerb::Notes,
        json!({ "project": pid, "action": "approve_plan" }),
        Some(pid.clone()),
    )
    .await;
    ctx.sync().await;
    match res {
        Ok(_) => ctx.say("Plan approved. Agent can build now.".to_string()),
        Err(err) => ctx.fail(err),
    }
}

/// Switches between Ask and Auto.
pub(super) async fn set_mode(
    ctx: &mut CommandCtx<'_>,
    mode: ApprovalMode,
    project_id: Option<String>,
) {
    // The mode is saved here; what waits goes on beside the bridge.
    let saved = set_approval_mode(ctx.service, mode, None).await;
    // After a failed save too: the window goes back to the mode that is saved.
    ctx.sync().await;
    if let Err(why) = saved {
        let text = format!("Could not switch to {}: {why}", approval_mode_name(mode));
        ctx.fail(text);
        return;
    }
    if let Some(project_id) = project_id {
        release_beside(ctx.service, ctx.rt, project_id, ctx.queue, ctx.notify);
    }
}

/// Answers one waiting question.
pub(super) async fn answer(ctx: &mut CommandCtx<'_>, answer: AnswerWork) {
    // An allowed call can take minutes, and the window sends every setting it knows: so it runs
    // beside the bridge, and "Always allow" reaches the window while it runs.
    let back = ctx.state.cmd_tx.clone().and_then(|tx| tx.upgrade());
    if let (DecisionKind::Approval, Some(true), Some(back)) = (answer.kind, answer.approved, back) {
        let (service, rt) = (ctx.service.clone(), ctx.rt.clone());
        let (queue, notify) = (Arc::clone(ctx.queue), ctx.notify.clone());
        ctx.rt.spawn(async move {
            let flash = answer.run(&service, &rt, &queue, &notify).await;
            // Brings the sync, and keeps the address of a share link that was allowed.
            let _ = back.send(UiCommand::KeepShareLinks);
            push_event(&queue, &notify, flash);
        });
        return;
    }
    let flash = answer.run(ctx.service, ctx.rt, ctx.queue, ctx.notify).await;
    keep_share_links(ctx.service, ctx.state);
    ctx.state.mark_storage_dirty();
    // After a refusal too: the window already left the question, so it shows what waits.
    ctx.sync().await;
    ctx.tell(flash);
}

/// One answer of the person, as `UiCommand::AnswerDecision` brings it.
pub(super) struct AnswerWork {
    pub(super) target: DecisionTarget,
    pub(super) kind: DecisionKind,
    pub(super) choice_index: Option<usize>,
    pub(super) approved: Option<bool>,
    pub(super) always: bool,
    pub(super) note: Option<String>,
}

impl AnswerWork {
    /// Answers, and gives what the person is told. An answered checkpoint also lets go on the
    /// permissions that waited behind it, in Auto mode.
    async fn run(
        self,
        service: &AgentService,
        rt: &tokio::runtime::Handle,
        queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
        notify: &broadcast::Sender<()>,
    ) -> LiveEvent {
        let answered = Box::pin(answer_decision_live(
            service,
            &self.target,
            self.kind,
            self.choice_index,
            self.approved,
            self.always,
            self.note,
        ))
        .await;
        match answered {
            Ok(done) => {
                if self.kind == DecisionKind::Stop {
                    release_beside(service, rt, self.target.project_id, queue, notify);
                }
                LiveEvent::StatusFlash(done)
            }
            Err(why) => LiveEvent::ErrorFlash(why.to_string()),
        }
    }
}

/// Why an answer was not taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AnswerError {
    /// The question was already answered, replaced, or belongs to another project.
    Stale,
    Failed(String),
}

impl std::fmt::Display for AnswerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stale => f.write_str("That question no longer waits."),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

/// Answers exactly the question `target` names, in its own project whichever one is open. A
/// question that no longer waits is `Stale` and nothing changes; an answer that says neither yes,
/// no nor which option is refused. `always` also saves "Allow" for the kinds of an approval.
pub(super) async fn answer_decision_live(
    service: &AgentService,
    target: &DecisionTarget,
    kind: DecisionKind,
    choice_index: Option<usize>,
    approved: Option<bool>,
    always: bool,
    note: Option<String>,
) -> Result<String, AnswerError> {
    let failed = |what: &str, why: &dyn std::fmt::Display| {
        AnswerError::Failed(format!("{what} failed: {why}"))
    };
    let unclear = || AnswerError::Failed("That answer did not say which one.".to_string());
    let pid = target.project_id.as_str();
    if pid.is_empty() || (target.item_id.is_empty() && kind != DecisionKind::Judge) {
        return Err(AnswerError::Stale);
    }
    let note_str = note.unwrap_or_default().trim().to_string();
    let decide = |id: &str, yes: bool| {
        json!({
            "action": if yes { "approve" } else { "reject" },
            "project": pid,
            "id": id,
            "note": note_str,
        })
    };

    match kind {
        DecisionKind::Stop => {
            let yes = approved.ok_or_else(unclear)?;
            let done = if yes {
                "Approved checkpoint."
            } else {
                "Sent revision request for checkpoint."
            };
            let state = service
                .agent_state()
                .read(pid)
                .await
                .map_err(|e| failed("Read agent state", &e))?;

            // Path 1: `stops::StopRecord` with `status == "waiting"`.
            if waiting_stop(&state).is_some_and(|stop| stop.id == target.item_id) {
                let decision = match (yes, note_str.is_empty()) {
                    (false, _) => StopDecision::Reject,
                    (true, false) => StopDecision::ApproveWithNotes,
                    (true, true) => StopDecision::Approve,
                };
                answer_in_app(
                    service,
                    pid,
                    &target.item_id,
                    decision,
                    &note_str,
                    &desktop_caller(Some(pid.to_string())),
                )
                .await
                .map_err(AnswerError::Failed)?;
                return Ok(done.to_string());
            }

            // Path 2: `notes` verb stop (`status == "open"`, id `"S1"`).
            if open_notes_stop(&state)
                .and_then(|stop| stop.get("id"))
                .and_then(Value::as_str)
                != Some(target.item_id.as_str())
            {
                return Err(AnswerError::Stale);
            }
            ask_engine(
                service,
                ToolVerb::Notes,
                decide(&target.item_id, yes),
                Some(pid.to_string()),
            )
            .await
            .map_err(|e| failed("Answer stop", &e))?;
            Ok(done.to_string())
        }

        DecisionKind::Approval => {
            let yes = approved.ok_or_else(unclear)?;
            service
                .dashboard_state()
                .get_approval(&target.item_id)
                .filter(|a| a.status == "pending" && a.project_id.as_deref() == Some(pid))
                .ok_or(AnswerError::Stale)?;
            let always = yes && always;
            let mut answer = decide(&target.item_id, yes);
            answer["always"] = json!(always);
            let answered = ask_engine(service, ToolVerb::Notes, answer, Some(pid.to_string()))
                .await
                .map_err(|e| failed("Answer approval", &e))?;
            // The answer is saved, and the call it let go has run: it can still have failed.
            let ran = ApprovalResult::deserialize(&answered.data["approval"]["result"]).ok();
            if let Some(ran) = ran.filter(|ran| yes && ran.is_error) {
                let allowed = if always {
                    "Always allowed from now on, but this call failed"
                } else {
                    "Allowed, but the call failed"
                };
                return Err(AnswerError::Failed(format!("{allowed}: {}", ran.text)));
            }
            let done = match (yes, always) {
                (_, true) => "Always allowed.",
                (true, false) => "Approved.",
                (false, _) => "Denied.",
            };
            Ok(done.to_string())
        }

        DecisionKind::TrySketch
        | DecisionKind::TryQuestion
        | DecisionKind::Variants
        | DecisionKind::Pick => {
            let state = service
                .agent_state()
                .read(pid)
                .await
                .map_err(|e| failed("Read agent state", &e))?;
            let round = list_tries(&state)
                .into_iter()
                .find(|r| {
                    r.get("id").and_then(Value::as_str) == Some(target.item_id.as_str())
                        && r.get("status").and_then(Value::as_str) == Some("waiting")
                })
                .ok_or(AnswerError::Stale)?;
            let (pick, done) = match (choice_index, approved) {
                (_, Some(false)) if kind == DecisionKind::TryQuestion && !note_str.is_empty() => {
                    ("other".to_string(), "Sent your answer.".to_string())
                }
                (_, Some(false)) => (
                    "none".to_string(),
                    "Asked Agent to try another direction.".to_string(),
                ),
                (Some(index), _) => {
                    let letter = round
                        .get("options")
                        .and_then(|options| options.get(index))
                        .and_then(|option| option.get("letter"))
                        .and_then(Value::as_str)
                        .ok_or_else(unclear)?;
                    (letter.to_string(), format!("Picked option {letter}."))
                }
                (None, None) => (
                    "yours".to_string(),
                    "Left this choice to the agent.".to_string(),
                ),
                (None, Some(true)) => return Err(unclear()),
            };
            let mut input = json!({
                "action": "pick",
                "project": pid,
                "id": target.item_id,
                "pick": pick,
            });
            if !note_str.is_empty() {
                input["note"] = json!(note_str);
            }
            ask_engine(service, ToolVerb::Notes, input, Some(pid.to_string()))
                .await
                .map_err(|e| failed("Send pick", &e))?;
            Ok(done)
        }

        DecisionKind::Judge => {
            let (winner, done) = match (choice_index, approved) {
                (Some(0), Some(true)) => ("a", "Picked take A."),
                (Some(1), Some(true)) => ("b", "Picked take B."),
                (None, None | Some(false)) => ("same", "Marked both takes equal."),
                _ => return Err(unclear()),
            };
            ask_engine(
                service,
                ToolVerb::Notes,
                json!({
                    "action": "judge",
                    "project": pid,
                    "winner": winner,
                    "note": note_str,
                }),
                Some(pid.to_string()),
            )
            .await
            .map_err(|e| failed("Record comparison verdict", &e))?;
            Ok(done.to_string())
        }
    }
}

/// In Auto mode, lets go on what waits in the project and Auto covers; nothing in Ask mode. It
/// runs beside the bridge, because an approved call can take minutes. The service's own events
/// bring the next sync.
pub(super) fn release_beside(
    service: &AgentService,
    rt: &tokio::runtime::Handle,
    project_id: String,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
) {
    if service.dashboard_state().settings().approval_mode != ApprovalMode::Auto {
        return;
    }
    let (service, queue, notify) = (service.clone(), Arc::clone(queue), notify.clone());
    rt.spawn(async move {
        if let Err(why) = release_waiting(&service, &project_id).await {
            let text = format!("Auto is on, but what waits could not go on: {why}");
            push_event(&queue, &notify, LiveEvent::ErrorFlash(text));
        }
    });
}

#[cfg(test)]
mod tests {
    use kino_agent::ServiceConfig;

    use super::super::tests::{TempDir, wait_for_sync_until};
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_mode_shown_is_the_saved_one_also_when_a_save_fails() {
        let temp = TempDir::new("approval-mode");
        let mut cfg = ServiceConfig::new(&temp.path);
        cfg.no_outside = true;
        let service = Arc::new(AgentService::open(cfg).expect("open AgentService"));
        let bridge =
            LiveDesktopBridge::start(Arc::clone(&service), tokio::runtime::Handle::current());
        let mut wake = bridge.subscribe_wake();
        let mut state = AppState::demo_populated();

        let mode = ApprovalMode::Auto;
        bridge.send(UiCommand::SetApprovalMode {
            mode,
            project_id: None,
        });
        let saved = |p: &WorkspaceSyncPayload, _: Option<&Document>| p.approval_mode == mode;
        let (patch, _) = wait_for_sync_until(&bridge, &mut wake, saved).await;
        patch.apply_to(&mut state);
        assert_eq!(state.approval_mode, mode);
        // The rows in Settings keep what the person saved: Auto writes no rule of its own.
        assert_eq!(state.settings.approval_final_render, "ask");

        // A folder in the place of the settings file: the next save fails.
        let file = temp.path.join("agent").join("dashboard.json");
        fs::remove_file(&file).expect("settings file");
        fs::create_dir_all(file.join("full")).expect("folder");
        state.approval_mode = ApprovalMode::Ask;
        let ask = ApprovalMode::Ask;
        bridge.send(UiCommand::SetApprovalMode {
            mode: ask,
            project_id: None,
        });
        let mut told = None;
        for _ in 0..40 {
            for event in bridge.drain_events() {
                match event {
                    LiveEvent::WorkspaceSynced { state_patch, .. } => {
                        state_patch.apply_to(&mut state);
                    }
                    LiveEvent::ErrorFlash(text) => told = Some(text),
                    _ => {}
                }
            }
            if told.is_some() {
                break;
            }
            let _ = tokio::time::timeout(Duration::from_millis(150), wake.recv()).await;
        }
        let told = told.expect("the person is told");
        assert!(told.starts_with("Could not switch to Ask: "), "{told}");
        assert_eq!(state.approval_mode, mode);

        // The same for a setting that could not be saved.
        state.settings.approval_final_render = "deny".to_string();
        bridge.send(UiCommand::SaveSettings {
            settings: Box::new(state.settings.clone()),
            rev: 1,
        });
        let back = |p: &WorkspaceSyncPayload, _: Option<&Document>| p.settings_rev == 1;
        let (patch, _) = wait_for_sync_until(&bridge, &mut wake, back).await;
        patch.apply_to(&mut state);
        assert_eq!(state.settings.approval_final_render, "ask");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn auto_lets_go_in_the_shown_project_only_and_after_a_hold() {
        let temp = TempDir::new("auto-lets-go");
        let mut cfg = ServiceConfig::new(&temp.path);
        cfg.no_outside = true;
        let service = Arc::new(AgentService::open(cfg).expect("open AgentService"));
        service
            .call(
                ToolVerb::Project,
                json!({ "action": "new", "name": "Shown", "duration": 5.0 }),
                desktop_caller(None),
            )
            .await
            .expect("new project");
        let shown = service.current_project().read().expect("open project");
        let ask = |kind: &str, project: &str| {
            let (service, project) = (Arc::clone(&service), project.to_string());
            let kinds = vec![kino_agent::approvals::ask(kind, "a call".to_string(), None)];
            async move {
                let request = kino_store::ApprovalRequest {
                    project_id: Some(project),
                    verb: "status".to_string(),
                    input: json!({ "full": kinds[0].kind == "share-link" }),
                    kinds,
                    client: None,
                    agent: None,
                    rev: None,
                    nobody: None,
                };
                (service.dashboard_state().request_approval(request).await).expect("ask");
            }
        };
        ask("final-render", &shown).await;
        ask("final-render", "elsewhere").await;
        ask("share-link", &shown).await;
        let waits = |project: &str| pending_approvals(&service, Some(project)).len();

        let bridge =
            LiveDesktopBridge::start(Arc::clone(&service), tokio::runtime::Handle::current());
        let mut wake = bridge.subscribe_wake();
        let mode = ApprovalMode::Auto;
        // On hold nothing goes on, whatever the mode says.
        bridge.send(UiCommand::ToggleHold { held: true });
        bridge.send(UiCommand::SetApprovalMode {
            mode,
            project_id: Some(shown.clone()),
        });
        let on = |p: &WorkspaceSyncPayload, _: Option<&Document>| p.approval_mode == mode;
        wait_for_sync_until(&bridge, &mut wake, on).await;
        assert_eq!(waits(&shown), 2);
        // The end of the hold lets go what waited here. What Auto never covers still waits.
        bridge.send(UiCommand::ToggleHold { held: false });
        for _ in 0..40 {
            if waits(&shown) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!((waits(&shown), waits("elsewhere")), (1, 1));

        // "Always allow" runs beside the bridge, and the window gets the rule: the next setting
        // it saves keeps it.
        let left = pending_approvals(&service, Some(&shown));
        bridge.send(UiCommand::AnswerDecision {
            target: DecisionTarget::new(shown.clone(), left[0].id.clone()),
            kind: DecisionKind::Approval,
            choice_index: None,
            approved: Some(true),
            always: true,
            note: None,
        });
        let ruled = |p: &WorkspaceSyncPayload, _: Option<&Document>| {
            p.synced_settings.approval_share_link == "allow"
        };
        wait_for_sync_until(&bridge, &mut wake, ruled).await;
        assert_eq!(waits(&shown), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_answered_in_the_app_settles_first_and_tells_the_agent() {
        let temp = TempDir::new("stop-answer");
        let mut cfg = ServiceConfig::new(&temp.path);
        cfg.no_outside = true;
        let service = AgentService::open(cfg).expect("open AgentService");
        service
            .call(
                ToolVerb::Project,
                json!({ "action": "new", "name": "Stops", "duration": 5.0 }),
                desktop_caller(None),
            )
            .await
            .expect("new project");
        let pid = service.current_project().read().expect("open project");
        let rev = service
            .store()
            .get_project_readonly(&pid)
            .await
            .expect("read")
            .expect("project")
            .revision;
        let ask = |id: &str, rev: u64| {
            json!({ "id": id, "kind": "rough", "status": "waiting", "question": "Approve the rough cut?",
                "askedAt": "2026-12-16T00:00:00Z", "rev": rev })
        };
        service
            .agent_state()
            .update(&pid, |state| {
                state.brief = Some(json!({ "controls": { "skipUnder": { "rough": 0 } } }));
                state.stops.push(ask("C1", rev));
            })
            .await
            .expect("ask C1");
        let (first, second) = (
            DecisionTarget::new(pid.clone(), "C1"),
            DecisionTarget::new(pid.clone(), "C2"),
        );
        let redo = |target, note: &str| {
            answer_decision_live(
                &service,
                target,
                DecisionKind::Stop,
                None,
                Some(false),
                false,
                Some(note.to_string()),
            )
        };
        assert_eq!(redo(&second, "early").await, Err(AnswerError::Stale));
        assert_eq!(
            redo(&first, "warmer").await.as_deref(),
            Ok("Sent revision request for checkpoint.")
        );
        assert_eq!(redo(&first, "again").await, Err(AnswerError::Stale));
        let state = service.agent_state().read(&pid).await.expect("state");
        assert_eq!(
            state.inbox.last().expect("told")["text"],
            "C1 rough: the person asked for a redo in kino: \"warmer\". Fix only what they named, check, then ask again: notes {action:\"checkpoint\", id:\"rough\"}."
        );
        // Asked at a revision the work has moved on from: it lapses, and the answer says why.
        service
            .agent_state()
            .update(&pid, |state| state.stops.push(ask("C2", rev + 5)))
            .await
            .expect("ask C2");
        assert_eq!(
            redo(&second, "cooler").await,
            Err(AnswerError::Failed(format!(
                "C2 no longer waits: the work changed after it was asked (rev {}, now rev {rev}). The agent asks again.",
                rev + 5
            )))
        );
        let state = service.agent_state().read(&pid).await.expect("state");
        assert_eq!(state.stops[1]["status"], "lapsed");
    }

    #[tokio::test]
    async fn a_permission_is_answered_only_by_its_own_id_in_its_own_project() {
        let temp = TempDir::new("allow-target");
        let service = AgentService::open(ServiceConfig::new(&temp.path)).expect("open");
        let answer = |project: &str, id: &str, always: bool| {
            let target = DecisionTarget::new(project, id);
            let service = &service;
            async move {
                answer_decision_live(
                    service,
                    &target,
                    DecisionKind::Approval,
                    None,
                    Some(true),
                    always,
                    None,
                )
                .await
            }
        };
        let ask = |kind: &str, summary: &str| {
            let request = kino_store::ApprovalRequest {
                kinds: vec![kino_store::ApprovalKindSpec {
                    kind: kind.to_string(),
                    summary: summary.to_string(),
                    targets: None,
                    spec: None,
                }],
                project_id: Some("p1".to_string()),
                verb: "edit".to_string(),
                input: json!({}),
                client: None,
                agent: None,
                rev: None,
                nobody: None,
            };
            service.dashboard_state().request_approval(request)
        };
        ask("test-kind", "a test call").await.expect("ask");
        for (project, id) in [("p2", "Q1"), ("p1", "Q9"), ("p1", ""), ("", "Q1")] {
            let refused = answer(project, id, true).await;
            assert_eq!(refused, Err(AnswerError::Stale));
        }
        let waits = pending_approvals(&service, None);
        assert_eq!((waits.len(), waits[0].id.as_str()), (1, "Q1"));
        assert_eq!(waits[0].project_id, "p1");
        // "Always allow" saves the rule and answers, in one call.
        let rule = || service.dashboard_state().settings().policy_for("test-kind");
        assert_eq!(rule(), ApprovalPolicy::Ask);
        // The allowed call fails (there is no video "p1"), so the answer says that.
        let Err(AnswerError::Failed(why)) = answer("p1", "Q1", true).await else {
            panic!("a failed call never says it was done");
        };
        let start = "Always allowed from now on, but this call failed: ";
        assert!(why.starts_with(start) && why.len() > start.len(), "{why}");
        assert_eq!(rule(), ApprovalPolicy::Allow);
        assert!(pending_approvals(&service, None).is_empty());
        // "Export anyway" asks in the engine's words, and its yes is never a rule.
        let words = "Export \"Reel\" anyway? Stand-in text is still there.";
        let kind = kino_store::EXPORT_ANYWAY;
        ask(kind, words).await.expect("ask");
        let shown = project_open_decision(&service, "p1", &AgentState::default()).expect("shown");
        assert_eq!(
            (shown.question.as_str(), shown.primary_label.as_str()),
            (words, "Export anyway")
        );
        assert_eq!(shown.secondary_label, None);
        let _ = answer("p1", "Q2", true).await;
        let settings = service.dashboard_state().settings();
        assert_eq!(settings.policy_for(kind), ApprovalPolicy::Ask);
    }
}
