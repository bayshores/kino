//! What the app's commands do when the engine refuses, fails or works on another video.

use kino_agent::ServiceConfig;
use kino_agent::timeline_edit::TimelineEditOp;

use super::stage_packs::install_curated_stage_pack;
use super::tests::TempDir;
use super::*;

/// One open video and the bridge's own command handler, without a window.
struct Desk {
    temp: TempDir,
    service: AgentService,
    bridge: BridgeRuntimeState,
    queue: Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: broadcast::Sender<()>,
    project: String,
}

impl Desk {
    async fn new(tag: &str) -> Self {
        Self::open(tag, true).await
    }

    async fn open(tag: &str, no_outside: bool) -> Self {
        let temp = TempDir::new(tag);
        let mut config = ServiceConfig::new(&temp.path);
        config.no_outside = no_outside;
        let service = AgentService::open(config).expect("open service");
        let new = json!({ "action": "new", "name": "Desk", "width": 320, "height": 180, "duration": 1.0 });
        let made = service
            .call(ToolVerb::Project, new, desktop_caller(None))
            .await
            .expect("create project");
        Self {
            project: made.data["project"].as_str().expect("its id").to_string(),
            temp,
            service,
            bridge: BridgeRuntimeState::new(),
            queue: Arc::default(),
            notify: broadcast::channel(16).0,
        }
    }

    /// Runs one command and gives what the window is told.
    async fn run(&mut self, command: UiCommand) -> Vec<LiveEvent> {
        let rt = tokio::runtime::Handle::current();
        Box::pin(handle_ui_command(
            &self.service,
            &rt,
            command,
            &mut self.bridge,
            &self.queue,
            &self.notify,
        ))
        .await;
        self.queue.lock().expect("queue").drain(..).collect()
    }

    async fn job(&self, id: &str, project: &str) {
        let job = json!({ "id": id, "projectId": project, "status": "running" });
        let mut jobs = self.service.render_jobs().write().await;
        jobs.insert(id.to_string(), job);
    }

    /// The jobs that were canceled, by id.
    async fn canceled(&self) -> Vec<String> {
        let jobs = self.service.render_jobs().read().await;
        let gone = jobs.values().filter(|job| job["status"] == "cancelled");
        let mut ids: Vec<_> = gone.map(|job| event_words(job, "id")).collect();
        ids.sort();
        ids
    }
}

fn error_of(events: &[LiveEvent]) -> Option<&str> {
    events.iter().find_map(|event| match event {
        LiveEvent::ErrorFlash(text) => Some(text.as_str()),
        _ => None,
    })
}

fn synced(events: &[LiveEvent]) -> bool {
    (events.iter()).any(|event| matches!(event, LiveEvent::WorkspaceSynced { .. }))
}

#[tokio::test]
async fn a_refused_export_says_why_and_never_that_it_started() {
    let mut desk = Desk::new("refused").await;
    // The check of this very revision found an error, so a final render is refused.
    let layer = json!({ "op": "add_layer", "type": "text", "text": "Hello there", "x": 4000, "y": 4000, "fontSize": 40 });
    let edit = json!({ "project": desk.project, "ops": [layer] });
    let caller = desktop_caller(Some(desk.project.clone()));
    let edited = desk.service.call(ToolVerb::Edit, edit, caller.clone());
    edited.await.expect("add the words");
    let check = json!({ "project": desk.project });
    let checked = desk.service.call(ToolVerb::Check, check, caller);
    checked.await.expect("check it");
    let told = desk
        .run(UiCommand::StartRender {
            format: "MP4".to_string(),
            quality: "final".to_string(),
            out: None,
        })
        .await;
    let started = |event: &LiveEvent| {
        matches!(
            event,
            LiveEvent::StatusFlash(_) | LiveEvent::RenderProgress(_)
        )
    };
    assert!(!told.iter().any(started), "{told:?}");
    let why = error_of(&told).expect("the person is told");
    assert!(why.starts_with("Could not start render: "), "{why}");
    assert!(synced(&told), "the window's own progress goes away");
}

#[tokio::test]
async fn cancel_stops_only_the_render_of_the_open_video() {
    let mut desk = Desk::new("cancel").await;
    for n in 0..8 {
        desk.job(&format!("R-other-{n}"), "another-video").await;
    }
    let mine = desk.project.clone();
    let cancel = |job_id: &str| UiCommand::CancelRender {
        job_id: job_id.to_string(),
        project_id: mine.clone(),
    };
    desk.run(cancel("")).await;
    assert_eq!(desk.canceled().await, Vec::<String>::new());
    desk.job("R-mine", &mine).await;
    desk.run(cancel("")).await;
    assert_eq!(desk.canceled().await, ["R-mine"]);
    // Two renders of the same video: the one the window names stops.
    desk.job("R-draft", &mine).await;
    desk.job("R-export", &mine).await;
    desk.run(cancel("R-export")).await;
    assert_eq!(desk.canceled().await, ["R-export", "R-mine"]);
}

#[tokio::test]
async fn automatic_stays_automatic_after_a_save() {
    let mut desk = Desk::new("encoder").await;
    let mut state = AppState::demo_populated();
    state.settings.export_encoder = "auto".to_string();
    let settings = Box::new(state.settings.clone());
    let told = desk.run(UiCommand::SaveSettings { settings, rev: 1 }).await;
    for event in told {
        if let LiveEvent::WorkspaceSynced { state_patch, .. } = event {
            state_patch.apply_to(&mut state);
        }
    }
    assert_eq!(state.settings.export_encoder, "auto");
}

#[tokio::test]
async fn a_timeline_edit_that_fails_goes_back() {
    let mut desk = Desk::new("timeline").await;
    let told = desk
        .run(UiCommand::TimelineEdit(TimelineEditOp::TrimShot {
            shot_id: "gone".to_string(),
            new_duration: f64::NAN,
        }))
        .await;
    assert!(error_of(&told).is_some(), "{told:?}");
    assert!(synced(&told), "the saved timeline shows again");
}

#[tokio::test]
async fn a_queued_message_that_cannot_be_sent_stays_queued() {
    let mut desk = Desk::new("queued").await;
    let chat = desk.service.chat();
    let thread = chat
        .create_thread(&desk.service, ProviderKind::ClaudeCode, Some(&desk.project))
        .await
        .expect("thread");
    // The note refuses a range without length, so this message cannot be saved.
    let item = chat
        .enqueue_message(
            &desk.service,
            &thread.id,
            "warmer",
            None,
            Some((0.5, 0.5)),
            None,
        )
        .expect("queue it");
    let send = UiCommand::SendQueuedChatNow { queued_id: item.id };
    let told = desk.run(send).await;
    assert!(error_of(&told).is_some(), "{told:?}");
    let kept = desk.service.chat().load_thread(&thread.id).expect("read");
    let words: Vec<_> = kept
        .iter()
        .flat_map(|t| &t.queued)
        .map(|q| &q.text)
        .collect();
    assert_eq!(words, ["warmer"]);
}

/// Send now is pressed while the queue sends the same message itself.
#[tokio::test]
async fn a_queued_message_is_sent_once_when_two_send_it_at_once() {
    let desk = Desk::new("sent-once").await;
    let (service, chat) = (&desk.service, desk.service.chat());
    let thread = chat
        .create_thread(service, ProviderKind::ClaudeCode, Some(&desk.project))
        .await
        .expect("thread");
    let item = chat
        .enqueue_message(service, &thread.id, "warmer", Some(0.5), None, None)
        .expect("queue it");
    let rt = tokio::runtime::Handle::current();
    let send = async || {
        let mut bridge = BridgeRuntimeState::new();
        let queued_id = item.id.clone();
        let now = UiCommand::SendQueuedChatNow { queued_id };
        handle_ui_command(service, &rt, now, &mut bridge, &desk.queue, &desk.notify).await;
    };
    tokio::join!(send(), send());
    let now = chat.load_thread(&thread.id).expect("read").expect("thread");
    assert_eq!((now.messages.len(), now.queued.len()), (1, 0));
    let state = service.agent_state().read(&desk.project).await;
    let state = state.expect("state");
    assert_eq!((state.inbox.len(), state.notes.len()), (1, 1));
}

#[tokio::test]
async fn a_waiting_message_that_cannot_be_taken_out_says_why() {
    let mut desk = Desk::new("not-removed").await;
    let remove = |id: &str| UiCommand::RemoveQueuedChat {
        queued_id: id.to_string(),
    };
    let chat = desk.service.chat();
    let thread = chat
        .create_thread(&desk.service, ProviderKind::ClaudeCode, Some(&desk.project))
        .await
        .expect("thread");
    let item = chat
        .enqueue_message(&desk.service, &thread.id, "warmer", None, None, None)
        .expect("queue it");
    let told = desk.run(remove("q-gone")).await;
    assert!(synced(&told) && error_of(&told).is_some(), "{told:?}");
    // A file in the place of the chat's folder: the change cannot be saved.
    let folder = desk.temp.path.join("agent").join("chat").join(&thread.id);
    let aside = desk.temp.path.join("aside");
    fs::rename(&folder, &aside).expect("move it away");
    fs::write(&folder, "").expect("a file");
    let told = desk.run(remove(&item.id)).await;
    let why = error_of(&told).expect("the person is told");
    assert!(why.starts_with("Could not take the message out: "), "{why}");
    assert!(synced(&told), "the row comes back");
    fs::remove_file(&folder).expect("the file");
    fs::rename(&aside, &folder).expect("the folder is back");
    let told = desk.run(remove(&item.id)).await;
    assert_eq!(error_of(&told), None);
}

/// Only the end of a chat turn sends the queue, so a note waits there for nobody else.
#[tokio::test]
async fn a_note_does_not_queue_behind_another_agents_call() {
    let mut desk = Desk::new("outside").await;
    let crew = desk.service.crew();
    let on = Some(desk.project.as_str());
    let outside = crew.register_or_touch(Some("outside"), None, None, Some("codex"), on);
    crew.presence_start(&desk.service, &outside, on, "edit", None, None, None, None);
    let told = desk
        .run(UiCommand::QueueChat {
            text: "warmer".to_string(),
            frame_time: Some(0.5),
            range: None,
            spot: None,
        })
        .await;
    assert_eq!(error_of(&told), None);
    let chat = desk.service.chat();
    let thread = chat.thread_for_project(&desk.service, &desk.project).await;
    let thread = thread.expect("read").expect("a thread");
    assert!(thread.queued.is_empty(), "nothing would ever send it");
    let state = desk.service.agent_state().read(&desk.project).await;
    let state = state.expect("agent state");
    assert_eq!(state.inbox.len(), 1, "the working agent hears of it");
    assert_eq!(state.notes.len(), 1, "it is pinned");
}

/// The words that go back into the chat box, told after the sync that drops the window's own row.
fn given_back(events: &[LiveEvent]) -> Vec<&str> {
    let shown = events
        .iter()
        .skip_while(|event| !matches!(event, LiveEvent::WorkspaceSynced { .. }));
    shown
        .filter_map(|event| match event {
            LiveEvent::MessageBack(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_new_message_that_cannot_be_sent_goes_back_into_the_chat_box() {
    let mut desk = Desk::new("given-back").await;
    let queue_it = |text: &str| UiCommand::QueueChat {
        text: text.to_string(),
        frame_time: None,
        range: None,
        spot: None,
    };
    let chat = desk.service.chat();
    let thread = chat
        .create_thread(&desk.service, ProviderKind::ClaudeCode, Some(&desk.project))
        .await
        .expect("thread");
    let _run = chat.start_run(&desk.service, &thread.id).expect("a turn");
    for n in 0..kino_agent::chat::MAX_QUEUED_MESSAGES {
        let told = desk.run(queue_it(&format!("note {n}"))).await;
        assert_eq!(error_of(&told), None);
        assert!(given_back(&told).is_empty());
    }
    let told = desk.run(queue_it("one too many")).await;
    assert!(error_of(&told).is_some(), "{told:?}");
    assert_eq!(given_back(&told), ["one too many"]);

    // The note refuses a range without length.
    let told = desk
        .run(UiCommand::SendRangeNote {
            text: "warmer".to_string(),
            start: 0.5,
            end: 0.5,
        })
        .await;
    assert!(error_of(&told).is_some(), "{told:?}");
    assert_eq!(given_back(&told), ["warmer"]);

    // A waiting row that is gone says so.
    let queued_id = "q-local-1".to_string();
    let told = desk.run(UiCommand::SendQueuedChatNow { queued_id }).await;
    assert!(synced(&told) && error_of(&told).is_some(), "{told:?}");
}

/// Opened from Finder the app gets a short PATH, so it asks `media_tool` as the renderer does.
/// The test runs itself again with that PATH.
#[tokio::test]
async fn the_apps_own_ffmpeg_counts_as_found() {
    const NAME: &str = "live_bridge::command_tests::the_apps_own_ffmpeg_counts_as_found";
    if std::env::var_os("KINO_FFMPEG").is_some() {
        let mut desk = Desk::new("tools").await;
        let tools = desk.bridge.storage_snapshot(&desk.temp.path);
        assert!(tools.ffmpeg_ok, "ffmpeg is there");
        assert!(!tools.ffprobe_ok, "this ffprobe is not there");
        return;
    }
    let temp = TempDir::new("tool-file");
    let ffmpeg = temp.path.join("ffmpeg");
    fs::write(&ffmpeg, "").expect("a tool");
    let again = std::process::Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", NAME, "--nocapture"])
        .env("PATH", "/usr/bin:/bin")
        .env("KINO_FFMPEG", &ffmpeg)
        .env("KINO_FFPROBE", temp.path.join("gone"))
        .output()
        .expect("run it again");
    let said = String::from_utf8_lossy(&again.stderr);
    assert!(again.status.success(), "{said}");
}

/// The server takes the call and says nothing yet; then it is gone.
#[tokio::test]
async fn a_background_pack_downloads_beside_the_other_commands() {
    let mut desk = Desk::open("pack-beside", false).await;
    let server = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
    let runtime = kino_store::RuntimeInfo {
        version: 1,
        origin: format!("http://{}", server.local_addr().expect("address")),
        owner_token: "a1".repeat(32),
        pid: None,
    };
    let file = desk.temp.path.join("runtime.json");
    kino_store::write_runtime_file(&file, &runtime).expect("runtime");
    let mut wake = desk.notify.subscribe();
    let install = desk.run(UiCommand::InstallCuratedStageTheme {
        id: "rain-glass".to_string(),
        repo: "owner/packs".to_string(),
        path: "rain".to_string(),
    });
    let told = tokio::time::timeout(Duration::from_secs(3), install).await;
    assert_eq!(told.expect("the next command waits for it").len(), 0);
    drop(server);
    let woken = tokio::time::timeout(Duration::from_secs(10), wake.recv()).await;
    assert!(woken.is_ok(), "the download never ended");
    let told: Vec<_> = desk.queue.lock().expect("queue").drain(..).collect();
    let why = error_of(&told).expect("the person is told");
    assert!(why.contains("rain-glass"), "{why}");
}

/// The local server takes a pack only with its id and from the owner of this kino.
#[tokio::test]
async fn a_background_pack_is_asked_for_by_id_and_as_the_owner() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let temp = TempDir::new("pack");
    let server = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listen");
    let token = "a1".repeat(32);
    let runtime = kino_store::RuntimeInfo {
        version: 1,
        origin: format!("http://{}", server.local_addr().expect("address")),
        owner_token: token.clone(),
        pid: None,
    };
    kino_store::write_runtime_file(&temp.path.join("runtime.json"), &runtime).expect("runtime");
    let answer = async {
        let (mut stream, _) = server.accept().await.expect("a request");
        let mut asked = String::new();
        while !asked.contains("\"path\"") {
            let mut part = [0u8; 2048];
            let n = stream.read(&mut part).await.expect("read");
            assert!(n > 0, "ended early: {asked}");
            asked.push_str(&String::from_utf8_lossy(&part[..n]));
        }
        let body = r#"{"error":"The pack is too large."}"#;
        let reply = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).await.expect("answer");
        asked
    };
    let ask = install_curated_stage_pack(&temp.path, "rain-glass", "owner/packs", "rain");
    let (asked, told) = tokio::join!(answer, ask);
    assert!(asked.contains(r#""id":"rain-glass""#), "{asked}");
    assert!(
        asked
            .to_lowercase()
            .contains(&format!("x-kino-owner: {token}")),
        "{asked}"
    );
    let why = told.expect_err("the server refused");
    assert!(why.contains("The pack is too large."), "{why}");
}
