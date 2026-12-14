//! GPUI Workspace Shell (`KinoWorkspaceView`) orchestrating the consolidated 1 + 1 + 3
//! desktop architecture across Wide, Medium, and Narrow responsive breakpoints.
//!
//! Layout invariants enforced here:
//! - Root container is `w_full().h_full().overflow_hidden().flex().flex_col()` so the
//!   window itself NEVER scrolls.
//! - Everything under the live video frame (Voice line, Transport, Timeline / ShotStrip)
//!   locks strictly to the video frame's left and right edges (zero side-margin controls).
//! - On Wide windows (`w >= 1160px`), the 3-View Drawer docks on the right (`400..520px`,
//!   `32px` gap, or `36px` idle rail when folded) sharing the exact top edge of the video
//!   frame and bottom edge of the timeline.
//! - Timeline opens automatically on windows `>= 1160 x 760` and starts folded to the
//!   compact shot strip on Medium windows (`720..1159px`).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, ClipboardItem, Context, FocusHandle, Focusable, KeyBinding, KeyDownEvent,
    ObjectFit, Render, RenderImage, Task, Window, actions, div, prelude::*, px,
};
use image::{Frame, RgbaImage};
use kino_agent::AgentService;
use kino_platform::{AmbientLoopPlayer, VideoSurfaceProvider};
use kino_render_gpu::{GpuCompositor, RenderFrameOptions};
use kino_schema::Document;
use smallvec::smallvec;
use tokio::sync::mpsc;

use crate::drawer::{DrawerEvent, DrawerInputState, render_drawer_with};
use crate::input::{ActiveTextField, TextKeyOutcome, apply_key_down};
use crate::live_bridge::{LiveDesktopBridge, LiveEvent, UiCommand};
use crate::new_video::{
    PromptFocusHandler, locate_stage_theme_loop_path, render_new_video_interactive,
};
use crate::overlays::{OverlayEvent, filter_palette_commands, render_overlay_with};
use crate::projects::{ProjectsEvent, render_projects_with};
use crate::settings::{SettingsEvent, render_settings_with};
use crate::stage::{
    StageEvent, StageEventHandler, StageOptions, compute_video_frame_size,
    render_stage_with_options,
};
use crate::state::{
    ActiveRender, AppScreen, AppState, ChatMessage, CloseOverlay, DecisionKind, DrawerTab,
    GoProjects, GoSettings, GoStudioLibrary, GoStudioReferences, GoYourVideo, OpenPalette,
    OverlayState, ProjectMeta, SettingsSection, ShareLinkItem, StageMode, StartRender, StepBack,
    StepForward, StudioTab, ToggleDrawer, ToggleFollowAgent, TogglePlay, ToggleShortcuts,
    ToggleTheme, ToggleTimeline, UndoTurn, VoiceState, format_short_time,
};
use crate::statusbar::render_statusbar;
use crate::studio::{StudioEvent, render_studio_with};
use crate::theme::{Breakpoint, BundledFonts, Geometry, KinoTheme, ThemeMode};
use crate::timeline::{TimelineEvent, render_timeline_with};
use crate::topbar::{TopbarEvent, render_topbar_with};

actions!(kino_shell, [GoCrewOrAgents]);

enum ShellSignal {
    Stage(StageEvent),
    FocusField(ActiveTextField),
}

/// Registers all keyboard shortcuts for `KinoWorkspaceView` on the GPUI `App`.
pub fn register_workspace_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-shift-t", ToggleTheme, Some("KinoWorkspace")),
        KeyBinding::new("3", ToggleTimeline, Some("KinoWorkspace")),
        KeyBinding::new("2", ToggleDrawer, Some("KinoWorkspace")),
        KeyBinding::new("f", ToggleFollowAgent, Some("KinoWorkspace")),
        KeyBinding::new("space", TogglePlay, Some("KinoWorkspace")),
        KeyBinding::new("left", StepBack, Some("KinoWorkspace")),
        KeyBinding::new(",", StepBack, Some("KinoWorkspace")),
        KeyBinding::new("right", StepForward, Some("KinoWorkspace")),
        KeyBinding::new(".", StepForward, Some("KinoWorkspace")),
        KeyBinding::new("cmd-z", UndoTurn, Some("KinoWorkspace")),
        KeyBinding::new("u", UndoTurn, Some("KinoWorkspace")),
        KeyBinding::new("r", StartRender, Some("KinoWorkspace")),
        KeyBinding::new("cmd-k", OpenPalette, Some("KinoWorkspace")),
        KeyBinding::new(":", OpenPalette, Some("KinoWorkspace")),
        KeyBinding::new("?", ToggleShortcuts, Some("KinoWorkspace")),
        KeyBinding::new("f1", GoYourVideo, Some("KinoWorkspace")),
        KeyBinding::new("f2", GoCrewOrAgents, Some("KinoWorkspace")),
        KeyBinding::new("f3", GoStudioReferences, Some("KinoWorkspace")),
        KeyBinding::new("f4", GoStudioLibrary, Some("KinoWorkspace")),
        KeyBinding::new("cmd-p", GoProjects, Some("KinoWorkspace")),
        KeyBinding::new("cmd-,", GoSettings, Some("KinoWorkspace")),
        KeyBinding::new("escape", CloseOverlay, Some("KinoWorkspace")),
    ]);
}

/// Top-level GPUI workspace view hosting Topbar, Morphing Stage, 3-View Drawer,
/// TimelineDock, StatusBar, Secondary Screens, and Overlays.
pub struct KinoWorkspaceView {
    pub state: AppState,
    pub video_image: Option<Arc<RenderImage>>,
    pub agent_service: Option<Arc<AgentService>>,
    pub fonts: BundledFonts,
    pub focus_handle: FocusHandle,
    pub fullscreen: bool,
    pub show_safe_area: bool,
    pub show_grid: bool,
    pub show_bounds: bool,
    pub active_field: ActiveTextField,
    pub chat_draft: String,
    pub comment_on_frame: bool,
    pub share_label_draft: String,
    pub shot_note_draft: String,
    pub timeline_zoom: f32,
    selected_starter: Option<String>,
    active_document: Option<Document>,
    compositor: Option<Arc<Mutex<GpuCompositor>>>,
    live_bridge: Option<LiveDesktopBridge>,
    live_ambient_enabled: bool,
    ambient_player: Option<AmbientLoopPlayer>,
    ambient_theme_id: Option<String>,
    playback_task: Option<Task<()>>,
    ambient_task: Option<Task<()>>,
    bridge_task: Option<Task<()>>,
    _signal_task: Task<()>,
    signal_tx: mpsc::UnboundedSender<ShellSignal>,
    preserve_explicit_layout: bool,
    auto_timeline_applied: bool,
    last_play_action_at: Option<Instant>,
    last_step_action_at: Option<Instant>,
    last_undo_action_at: Option<Instant>,
}

impl KinoWorkspaceView {
    /// Creates a new workspace view for live desktop execution or headless snapshots.
    pub fn new(
        state: AppState,
        fonts: BundledFonts,
        agent_service: Option<Arc<AgentService>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let video_image = if state.stage_mode != StageMode::NewVideo {
            Some(build_synthetic_preview_image(&state, 640, 360))
        } else {
            None
        };

        let (signal_tx, mut signal_rx) = mpsc::unbounded_channel::<ShellSignal>();
        let signal_task = cx.spawn(async move |weak, cx| {
            while let Some(signal) = signal_rx.recv().await {
                let alive = weak
                    .update(cx, |this, cx| {
                        match signal {
                            ShellSignal::Stage(event) => this.handle_stage_event(event, cx),
                            ShellSignal::FocusField(field) => {
                                this.active_field = field;
                            }
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        Self {
            state,
            video_image,
            agent_service,
            fonts,
            focus_handle: cx.focus_handle(),
            fullscreen: false,
            show_safe_area: false,
            show_grid: false,
            show_bounds: false,
            active_field: ActiveTextField::None,
            chat_draft: String::new(),
            comment_on_frame: false,
            share_label_draft: String::new(),
            shot_note_draft: String::new(),
            timeline_zoom: 1.0,
            selected_starter: None,
            active_document: None,
            compositor: None,
            live_bridge: None,
            live_ambient_enabled: false,
            ambient_player: None,
            ambient_theme_id: None,
            playback_task: None,
            ambient_task: None,
            bridge_task: None,
            _signal_task: signal_task,
            signal_tx,
            preserve_explicit_layout: false,
            auto_timeline_applied: false,
            last_play_action_at: None,
            last_step_action_at: None,
            last_undo_action_at: None,
        }
    }

    /// Creates a workspace view preserving the caller's exact `timeline_open` / `drawer_open`
    /// flags without overriding them on first layout (useful for targeted layout snapshots).
    pub fn with_exact_state(
        state: AppState,
        fonts: BundledFonts,
        agent_service: Option<Arc<AgentService>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new(state, fonts, agent_service, cx);
        view.preserve_explicit_layout = true;
        view
    }

    /// Attaches the live Tokio `LiveDesktopBridge` and spawns a zero-poll event-driven GPUI
    /// wakeup task listening on `bridge.subscribe_wake()`.
    ///
    /// Also enables live zero-copy `AmbientLoopPlayer` backdrops when on `NewVideo` with
    /// Reduce Motion disabled (headless `--snapshot` runs never call this, keeping snapshots
    /// deterministic and fast on `poster.webp` + cached `hero.svg`).
    pub fn attach_live_bridge(&mut self, bridge: LiveDesktopBridge, cx: &mut Context<Self>) {
        self.live_bridge = Some(bridge.clone());
        self.live_ambient_enabled = true;
        self.drain_live_events(cx);
        self.sync_ambient_player(cx);
        self.sync_playback_loop(cx);

        let mut wake_rx = bridge.subscribe_wake();
        let task = cx.spawn(async move |weak, cx| {
            while !matches!(
                wake_rx.recv().await,
                Err(tokio::sync::broadcast::error::RecvError::Closed)
            ) {
                let alive = weak
                    .update(cx, |this, cx| {
                        this.drain_live_events(cx);
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        self.bridge_task = Some(task);
    }

    fn send_bridge_cmd(&self, cmd: UiCommand) {
        if let Some(bridge) = &self.live_bridge {
            bridge.send(cmd);
        }
    }

    fn send_appearance_sync(&self) {
        self.send_bridge_cmd(UiCommand::SaveAppearance {
            theme_mode: self.state.settings.theme_mode,
            stage_theme_id: self.state.settings.stage_theme_id.clone(),
            dock_layout: self.state.settings.dock_layout,
            scrim_pct: self.state.settings.scrim_pct,
        });
    }

    fn drain_live_events(&mut self, cx: &mut Context<Self>) {
        let events = match &self.live_bridge {
            Some(bridge) => bridge.drain_events(),
            None => return,
        };

        for event in events {
            match event {
                LiveEvent::WorkspaceSynced {
                    state_patch,
                    active_document,
                } => {
                    state_patch.apply_to(&mut self.state);
                    if let Some(doc) = active_document {
                        self.set_active_document(doc);
                    } else {
                        self.refresh_preview_frame();
                    }
                    self.sync_ambient_player(cx);
                    self.sync_playback_loop(cx);
                }
                LiveEvent::StatusFlash(msg) => {
                    self.state.status_flash = Some(msg);
                }
                LiveEvent::RenderProgress(render) => {
                    self.state.voice.active_render = Some(render);
                }
                LiveEvent::RenderFinished { path: _, message } => {
                    self.state.voice.active_render = None;
                    self.state.status_flash = Some(message);
                }
                LiveEvent::ErrorFlash(msg) => {
                    self.state.status_flash = Some(msg);
                }
            }
        }
    }

    /// Lazily initializes and reuses a single Metal `GpuCompositor` for the lifetime of this window.
    fn get_or_init_compositor(&mut self) -> Option<Arc<Mutex<GpuCompositor>>> {
        if self.compositor.is_none()
            && let Ok(comp) = GpuCompositor::new()
        {
            self.compositor = Some(Arc::new(Mutex::new(comp)));
        }
        self.compositor.clone()
    }

    /// Attaches a live `kino_schema::Document` and renders its current preview frame on the
    /// persistent Metal `GpuCompositor`.
    pub fn set_active_document(&mut self, doc: Document) {
        let preview = self.render_doc_on_persistent_gpu(&doc, self.state.playhead_secs, 640, 360);
        self.active_document = Some(doc);
        if let Some(img) = preview {
            self.video_image = Some(img);
        }
    }

    fn render_doc_on_persistent_gpu(
        &mut self,
        doc: &Document,
        time_secs: f64,
        width: u32,
        height: u32,
    ) -> Option<Arc<RenderImage>> {
        let compositor = self.get_or_init_compositor()?;
        let mut guard = compositor.lock().ok()?;
        render_document_preview_with_compositor(&mut guard, doc, time_secs, width, height)
    }

    /// Re-renders the active GPU preview frame at the current `playhead_secs` (or refreshes
    /// the deterministic synthetic preview when no live document is attached).
    pub fn refresh_preview_frame(&mut self) {
        if let Some(doc) = self.active_document.clone()
            && let Some(img) =
                self.render_doc_on_persistent_gpu(&doc, self.state.playhead_secs, 640, 360)
        {
            self.video_image = Some(img);
            return;
        }
        if self.state.stage_mode != StageMode::NewVideo {
            self.video_image = Some(build_synthetic_preview_image(&self.state, 640, 360));
        }
    }

    /// Starts or stops the zero-idle-CPU playback timer matching `self.state.playing`.
    ///
    /// When `playing == false`, `self.playback_task` is dropped immediately so zero timers run.
    fn sync_playback_loop(&mut self, cx: &mut Context<Self>) {
        if !self.state.playing {
            self.playback_task = None;
            return;
        }
        if self.playback_task.is_some() {
            return;
        }

        let task = cx.spawn(async move |weak, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let dt = last.elapsed().as_secs_f64().clamp(0.001, 0.1);
                last = Instant::now();

                let keep_running = weak
                    .update(cx, |this, cx| {
                        if !this.state.playing {
                            this.playback_task = None;
                            return false;
                        }
                        let dur = this.state.project.duration_secs.max(0.1);
                        let next = this.state.playhead_secs + dt;
                        this.state.playhead_secs = if next >= dur { next % dur } else { next };
                        this.refresh_preview_frame();
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);

                if !keep_running {
                    break;
                }
            }
        });
        self.playback_task = Some(task);
    }

    /// Starts or drops the zero-copy macOS `AmbientLoopPlayer` (`AVPlayerLooper` -> GPUI
    /// `surface()`) so it runs ONLY on `NewVideo` when Reduce Motion is off.
    fn sync_ambient_player(&mut self, cx: &mut Context<Self>) {
        let should_play = self.live_ambient_enabled
            && self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode == StageMode::NewVideo
            && !self.state.settings.reduce_motion;

        if !should_play {
            self.ambient_player = None;
            self.ambient_theme_id = None;
            self.ambient_task = None;
            return;
        }

        #[cfg(target_os = "macos")]
        {
            let theme_id = self.state.settings.stage_theme_id.clone();
            if self.ambient_theme_id.as_deref() != Some(theme_id.as_str())
                || self.ambient_player.is_none()
            {
                self.ambient_player = None;
                self.ambient_theme_id = None;

                if let Some(loop_path) = locate_stage_theme_loop_path(&theme_id)
                    && let Some(mtm) = objc2::MainThreadMarker::new()
                    && let Ok(mut player) = AmbientLoopPlayer::new(&loop_path, mtm)
                {
                    let _ = player.poll_frame();
                    self.ambient_player = Some(player);
                    self.ambient_theme_id = Some(theme_id);
                }
            }

            if self.ambient_player.is_some() && self.ambient_task.is_none() {
                let task = cx.spawn(async move |weak, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_millis(33)).await;
                        let keep_running = weak
                            .update(cx, |this, cx| {
                                let active = this.live_ambient_enabled
                                    && this.state.screen == AppScreen::YourVideo
                                    && this.state.stage_mode == StageMode::NewVideo
                                    && !this.state.settings.reduce_motion;
                                if !active {
                                    this.ambient_player = None;
                                    this.ambient_theme_id = None;
                                    this.ambient_task = None;
                                    return false;
                                }
                                if let Some(player) = &mut this.ambient_player {
                                    if player.poll_frame() {
                                        cx.notify();
                                    }
                                    true
                                } else {
                                    this.ambient_task = None;
                                    false
                                }
                            })
                            .unwrap_or(false);
                        if !keep_running {
                            break;
                        }
                    }
                });
                self.ambient_task = Some(task);
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
        }
    }

    fn current_ambient_surface(&self) -> Option<AnyElement> {
        #[cfg(target_os = "macos")]
        {
            if self.state.settings.reduce_motion {
                return None;
            }
            self.ambient_player
                .as_ref()
                .and_then(|p| p.surface_element(ObjectFit::Cover))
                .map(|surface| surface.size_full().into_any_element())
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    /// Returns the resolved `KinoTheme` for the current state.
    pub fn theme(&self) -> KinoTheme {
        KinoTheme::for_mode(
            self.state.settings.theme_mode,
            self.state.settings.reduce_transparency,
        )
    }

    fn focus_text_field(
        &mut self,
        field: ActiveTextField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_field = field;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.active_field.is_active() {
            return;
        }

        let is_paste = (event.keystroke.modifiers.platform || event.keystroke.modifiers.control)
            && event.keystroke.key.eq_ignore_ascii_case("v");
        let clipboard = if is_paste {
            cx.read_from_clipboard().and_then(|item| item.text())
        } else {
            None
        };

        let field = self.active_field;
        let outcome = match field {
            ActiveTextField::None => TextKeyOutcome::Ignored,
            ActiveTextField::NewVideoPrompt => apply_key_down(
                field,
                &mut self.state.new_video_prompt,
                event,
                clipboard.as_deref(),
            ),
            ActiveTextField::ChatComposer => {
                apply_key_down(field, &mut self.chat_draft, event, clipboard.as_deref())
            }
            ActiveTextField::PaletteQuery => {
                if let OverlayState::Palette { query } = &mut self.state.overlay {
                    apply_key_down(field, query, event, clipboard.as_deref())
                } else {
                    TextKeyOutcome::Blur
                }
            }
            ActiveTextField::StudioSearch => apply_key_down(
                field,
                &mut self.state.studio_query,
                event,
                clipboard.as_deref(),
            ),
            ActiveTextField::ShareLabel => apply_key_down(
                field,
                &mut self.share_label_draft,
                event,
                clipboard.as_deref(),
            ),
            ActiveTextField::ShotNote => apply_key_down(
                field,
                &mut self.shot_note_draft,
                event,
                clipboard.as_deref(),
            ),
        };

        match outcome {
            TextKeyOutcome::Ignored => {}
            TextKeyOutcome::Changed => {
                cx.stop_propagation();
                cx.notify();
            }
            TextKeyOutcome::Blur => {
                cx.stop_propagation();
                if field == ActiveTextField::PaletteQuery {
                    self.state.overlay = OverlayState::None;
                }
                self.active_field = ActiveTextField::None;
                cx.notify();
            }
            TextKeyOutcome::Submit(submitted) => {
                cx.stop_propagation();
                self.submit_active_field(submitted, cx);
                cx.notify();
            }
        }
    }

    fn submit_active_field(&mut self, field: ActiveTextField, cx: &mut Context<Self>) {
        match field {
            ActiveTextField::None => {}
            ActiveTextField::NewVideoPrompt => {
                self.active_field = ActiveTextField::None;
                self.submit_new_video(cx);
            }
            ActiveTextField::ChatComposer => {
                self.submit_chat(cx);
            }
            ActiveTextField::PaletteQuery => {
                let query = if let OverlayState::Palette { query } = &self.state.overlay {
                    query.clone()
                } else {
                    String::new()
                };
                let first_cmd = filter_palette_commands(&self.state, &query)
                    .into_iter()
                    .next()
                    .map(|c| c.id.to_string());
                self.state.overlay = OverlayState::None;
                self.active_field = ActiveTextField::None;
                if let Some(cmd_id) = first_cmd {
                    self.run_palette_command(&cmd_id, cx);
                }
            }
            ActiveTextField::StudioSearch => {
                self.active_field = ActiveTextField::None;
            }
            ActiveTextField::ShareLabel => {
                let label = std::mem::take(&mut self.share_label_draft);
                self.active_field = ActiveTextField::None;
                self.create_share_link("Watch".to_string(), label, cx);
            }
            ActiveTextField::ShotNote => {
                let note = std::mem::take(&mut self.shot_note_draft);
                self.active_field = ActiveTextField::None;
                let trimmed = note.trim();
                if !trimmed.is_empty() {
                    if let Some(shot) = self.state.storyboard.iter_mut().find(|s| s.selected) {
                        shot.note = Some(trimmed.to_string());
                        self.state.status_flash =
                            Some(format!("Saved note on shot {}.", shot.index));
                    }
                    self.send_bridge_cmd(UiCommand::SendChat {
                        text: trimmed.to_string(),
                        frame_time: Some(self.state.playhead_secs),
                    });
                }
            }
        }
    }

    fn submit_new_video(&mut self, cx: &mut Context<Self>) {
        let prompt = self.state.new_video_prompt.trim().to_string();
        let aspect_label = self.state.new_video_format.clone();
        let starter = self.selected_starter.take();

        self.state.screen = AppScreen::YourVideo;
        self.state.stage_mode = StageMode::Live;
        self.state.drawer_open = true;
        self.state.drawer_idle_rail = false;
        self.state.drawer_tab = DrawerTab::Chat;
        self.state.voice = VoiceState {
            working: true,
            headline: "Building your first scene...".to_string(),
            can_undo: false,
            inline_confirm_prompt: None,
            active_render: None,
        };
        if !prompt.is_empty() {
            let next_id = self.state.chat_messages.len() + 1;
            self.state.chat_messages.push(ChatMessage {
                id: format!("msg-local-{next_id}"),
                sender: "You".to_string(),
                is_user: true,
                text: prompt.clone(),
                timestamp_label: "Just now".to_string(),
                frame_time_secs: None,
                is_frame_note: false,
                work_steps: Vec::new(),
            });
        }
        self.sync_ambient_player(cx);
        self.refresh_preview_frame();

        self.send_bridge_cmd(UiCommand::CreateProject {
            prompt,
            aspect_label,
            starter,
        });
    }

    fn submit_chat(&mut self, _cx: &mut Context<Self>) {
        let text = self.chat_draft.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.chat_draft.clear();
        let frame_time = self.comment_on_frame.then_some(self.state.playhead_secs);
        let next_id = self.state.chat_messages.len() + 1;
        self.state.chat_messages.push(ChatMessage {
            id: format!("msg-local-{next_id}"),
            sender: "You".to_string(),
            is_user: true,
            text: text.clone(),
            timestamp_label: "Just now".to_string(),
            frame_time_secs: frame_time,
            is_frame_note: frame_time.is_some(),
            work_steps: Vec::new(),
        });
        if self.live_bridge.is_some() {
            self.state.voice.working = true;
            self.state.voice.headline = "Working on your note...".to_string();
        }
        self.send_bridge_cmd(UiCommand::SendChat { text, frame_time });
    }

    fn create_share_link(&mut self, role: String, label: String, cx: &mut Context<Self>) {
        let next_idx = self.state.settings.share_links.len() + 1;
        let final_label = if label.trim().is_empty() {
            format!("Review link {next_idx}")
        } else {
            label.trim().to_string()
        };
        if self.live_bridge.is_some() {
            self.send_bridge_cmd(UiCommand::CreateShare {
                role,
                label: final_label,
            });
            self.state.status_flash = Some("Creating share link...".to_string());
        } else {
            let url = format!("http://127.0.0.1:4317/s/review-{next_idx}");
            cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
            self.state.settings.share_links.push(ShareLinkItem {
                id: format!("share-{next_idx}"),
                label: final_label,
                role_label: role,
                url,
            });
            self.state.status_flash = Some("Created and copied share link.".to_string());
        }
    }

    fn seek_to(&mut self, secs: f64) {
        let max_t = self.state.project.duration_secs.max(0.0);
        self.state.playhead_secs = secs.clamp(0.0, max_t);
        self.refresh_preview_frame();
    }

    fn handle_topbar_event(
        &mut self,
        event: TopbarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TopbarEvent::GoYourVideo => {
                self.state.overlay = OverlayState::None;
                self.state.screen = AppScreen::YourVideo;
                self.sync_ambient_player(cx);
            }
            TopbarEvent::ToggleProjectSwitcher => {
                self.state.overlay = if matches!(self.state.overlay, OverlayState::ProjectSwitcher)
                {
                    OverlayState::None
                } else {
                    OverlayState::ProjectSwitcher
                };
            }
            TopbarEvent::ToggleTimeline => {
                self.preserve_explicit_layout = true;
                self.state.timeline_open = !self.state.timeline_open;
            }
            TopbarEvent::ToggleDrawer => {
                if self.state.drawer_idle_rail {
                    self.state.drawer_idle_rail = false;
                    self.state.drawer_open = true;
                    self.state.drawer_pinned = true;
                } else {
                    self.state.drawer_open = !self.state.drawer_open;
                    self.state.drawer_pinned = self.state.drawer_open;
                }
            }
            TopbarEvent::ToggleFollowAgent => {
                self.state.follow_agent = !self.state.follow_agent;
            }
            TopbarEvent::ToggleHold => {
                self.state.held = !self.state.held;
                self.send_bridge_cmd(UiCommand::ToggleHold {
                    held: self.state.held,
                });
            }
            TopbarEvent::ToggleShare => {
                if matches!(self.state.overlay, OverlayState::Share) {
                    self.state.overlay = OverlayState::None;
                    if self.active_field == ActiveTextField::ShareLabel {
                        self.active_field = ActiveTextField::None;
                    }
                } else {
                    self.state.overlay = OverlayState::Share;
                    self.focus_text_field(ActiveTextField::ShareLabel, window, cx);
                }
            }
            TopbarEvent::OpenSettings => {
                self.state.overlay = OverlayState::None;
                self.state.screen = AppScreen::Settings(SettingsSection::Appearance);
                self.sync_ambient_player(cx);
            }
            TopbarEvent::OpenUpdates => {
                self.state.overlay = OverlayState::None;
                self.state.screen = AppScreen::Settings(SettingsSection::Updates);
                self.sync_ambient_player(cx);
            }
            TopbarEvent::OpenCrewActivity => {
                self.state.overlay = OverlayState::None;
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Activity;
                self.sync_ambient_player(cx);
            }
            TopbarEvent::ToggleTheme => {
                self.state.settings.theme_mode = self.state.settings.theme_mode.toggle();
                self.send_appearance_sync();
            }
            TopbarEvent::ToggleRenderMenu => {
                if self.state.voice.active_render.is_some() {
                    self.state.voice.active_render = None;
                    self.state.status_flash = Some("Render canceled.".to_string());
                    self.send_bridge_cmd(UiCommand::CancelRender);
                } else if matches!(self.state.overlay, OverlayState::RenderMenu) {
                    self.state.overlay = OverlayState::None;
                } else {
                    self.state.overlay = OverlayState::RenderMenu;
                }
            }
        }
    }

    fn handle_drawer_event(
        &mut self,
        event: DrawerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            DrawerEvent::ExpandRail => {
                self.state.drawer_idle_rail = false;
                self.state.drawer_open = true;
                self.state.drawer_pinned = true;
            }
            DrawerEvent::SelectTab(tab) => {
                self.state.drawer_tab = tab;
                if tab != DrawerTab::Chat && self.active_field == ActiveTextField::ChatComposer {
                    self.active_field = ActiveTextField::None;
                }
            }
            DrawerEvent::SetChatNotesOnly(notes_only) => {
                self.state.chat_notes_only = notes_only;
            }
            DrawerEvent::FocusComposer => {
                self.focus_text_field(ActiveTextField::ChatComposer, window, cx);
            }
            DrawerEvent::SendChat => {
                self.submit_chat(cx);
            }
            DrawerEvent::ToggleCommentOnFrame => {
                self.comment_on_frame = !self.comment_on_frame;
                self.focus_text_field(ActiveTextField::ChatComposer, window, cx);
            }
            DrawerEvent::OpenStudio => {
                self.state.screen = AppScreen::Studio(StudioTab::Library);
                self.sync_ambient_player(cx);
            }
            DrawerEvent::StopAgent => {
                self.state.voice.working = false;
                self.state.voice.headline = "Stopped.".to_string();
                for member in &mut self.state.crew {
                    member.working = false;
                }
                self.state.status_flash = Some("Stopped agent.".to_string());
                self.send_bridge_cmd(UiCommand::StopAgent);
            }
            DrawerEvent::ToggleRawCalls => {
                self.state.activity_raw_calls = !self.state.activity_raw_calls;
            }
            DrawerEvent::UndoTurn => {
                self.state.voice.inline_confirm_prompt = None;
                self.state.status_flash = Some("Reverted the last edit.".to_string());
                self.send_bridge_cmd(UiCommand::UndoLastEdit);
            }
            DrawerEvent::SeeCall(call_id) => {
                let target_time = self.state.activity_turns.iter().find_map(|turn| {
                    turn.calls
                        .iter()
                        .find(|c| c.id == call_id)
                        .and_then(|c| c.inspected_frames.first())
                        .map(|f| f.time_secs)
                });
                if let Some(secs) = target_time {
                    self.seek_to(secs);
                    self.state.status_flash =
                        Some(format!("Jumped to inspected frame at {}.", format_short_time(secs)));
                } else {
                    self.state.status_flash = Some("Opened inspected frame.".to_string());
                }
            }
            DrawerEvent::CrewWatch(id) => {
                for member in &mut self.state.crew {
                    member.watched = member.id == id;
                }
                self.state.follow_agent = true;
            }
            DrawerEvent::CrewHold(id) => {
                let mut next_held = self.state.held;
                if let Some(member) = self.state.crew.iter_mut().find(|m| m.id == id) {
                    member.held = !member.held;
                    next_held = member.held;
                }
                self.state.held = next_held;
                self.send_bridge_cmd(UiCommand::ToggleHold { held: next_held });
            }
            DrawerEvent::CrewStop(id) => {
                if let Some(member) = self.state.crew.iter_mut().find(|m| m.id == id) {
                    member.working = false;
                    member.status = "Stopped".to_string();
                }
                self.send_bridge_cmd(UiCommand::StopAgent);
            }
            DrawerEvent::AddFiles => {
                self.state.overlay = OverlayState::DropTarget;
            }
            DrawerEvent::MessageAgent => {
                self.state.drawer_tab = DrawerTab::Chat;
                self.focus_text_field(ActiveTextField::ChatComposer, window, cx);
            }
            DrawerEvent::SeekToTime(secs) => {
                self.seek_to(secs);
            }
            DrawerEvent::RevealRender(path) => {
                if self.live_bridge.is_some() {
                    self.send_bridge_cmd(UiCommand::RevealInFinder { path });
                } else {
                    let _ = kino_platform::reveal_in_finder(std::path::Path::new(&path));
                }
                self.state.status_flash = Some("Opened render in Finder.".to_string());
            }
        }
    }

    fn handle_timeline_event(&mut self, event: TimelineEvent) {
        match event {
            TimelineEvent::SeekTo(secs) => {
                self.seek_to(secs);
            }
            TimelineEvent::ZoomIn => {
                self.timeline_zoom = (self.timeline_zoom * 1.5).clamp(1.0, 8.0);
            }
            TimelineEvent::ZoomOut => {
                self.timeline_zoom = (self.timeline_zoom / 1.5).clamp(1.0, 8.0);
            }
            TimelineEvent::ZoomFit => {
                self.timeline_zoom = 1.0;
            }
            TimelineEvent::SelectLayer(layer_id) => {
                for layer in &mut self.state.layers {
                    layer.selected = layer.id == layer_id;
                }
            }
            TimelineEvent::SelectShot(idx) => {
                for (i, shot) in self.state.storyboard.iter_mut().enumerate() {
                    shot.selected = i == idx;
                }
            }
        }
    }

    fn handle_stage_event(&mut self, event: StageEvent, cx: &mut Context<Self>) {
        match event {
            StageEvent::TogglePlay => {
                if self
                    .last_play_action_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(80))
                {
                    return;
                }
                self.state.playing = !self.state.playing;
                self.sync_playback_loop(cx);
            }
            StageEvent::StepFrame(delta) => {
                if self
                    .last_step_action_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(80))
                {
                    return;
                }
                self.state.playing = false;
                self.sync_playback_loop(cx);
                let step = (delta as f64) / (self.state.project.fps.max(1) as f64);
                self.seek_to(self.state.playhead_secs + step);
            }
            StageEvent::Undo => {
                if self
                    .last_undo_action_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(80))
                {
                    return;
                }
                if self.state.voice.can_undo {
                    self.state.voice.inline_confirm_prompt = Some("Undo last edit?".to_string());
                }
            }
            StageEvent::ConfirmUndo => {
                self.state.voice.inline_confirm_prompt = None;
                self.state.status_flash = Some("Reverted the last edit.".to_string());
                self.send_bridge_cmd(UiCommand::UndoLastEdit);
            }
            StageEvent::CancelUndo => {
                self.state.voice.inline_confirm_prompt = None;
            }
            StageEvent::CancelRender => {
                self.state.voice.active_render = None;
                self.state.status_flash = Some("Render canceled.".to_string());
                self.send_bridge_cmd(UiCommand::CancelRender);
            }
            StageEvent::AddFrameNote => {
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                self.state.chat_notes_only = true;
                self.comment_on_frame = true;
                self.active_field = ActiveTextField::ChatComposer;
            }
            StageEvent::MarkGoodFrame => {
                let ts = format_short_time(self.state.playhead_secs);
                self.state.status_flash = Some(format!("Marked frame at {ts} as good."));
                self.send_bridge_cmd(UiCommand::SendChat {
                    text: format!("Frame at {ts} looks good."),
                    frame_time: Some(self.state.playhead_secs),
                });
            }
            StageEvent::ReturnToYourVideo => {
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::Live;
                self.sync_ambient_player(cx);
                self.refresh_preview_frame();
            }
            StageEvent::SubmitNewVideo => {
                self.active_field = ActiveTextField::None;
                self.submit_new_video(cx);
            }
            StageEvent::SelectStarter(starter) => {
                self.selected_starter = Some(starter.clone());
                self.state.new_video_prompt = format!("Build a {starter} video: ");
                self.active_field = ActiveTextField::NewVideoPrompt;
            }
            StageEvent::CycleFormat => {
                self.state.new_video_format = match self.state.new_video_format.as_str() {
                    "16:9 1080p" => "9:16 1080p".to_string(),
                    "9:16 1080p" | "9:16 Vertical" => "1:1 1080p".to_string(),
                    _ => "16:9 1080p".to_string(),
                };
            }
            StageEvent::SelectDockLayout(dock) => {
                self.state.settings.dock_layout = dock;
                self.send_appearance_sync();
            }
            StageEvent::AttachFile => {
                self.state.overlay = OverlayState::DropTarget;
            }
            StageEvent::WatchDecisionOption(idx) => {
                if let Some(decision) = &mut self.state.decision
                    && idx < decision.options.len()
                {
                    decision.watched_index = idx;
                }
            }
            StageEvent::PickDecisionOption(idx) => {
                let decision_kind = self
                    .state
                    .decision
                    .as_ref()
                    .map(|d| d.kind)
                    .unwrap_or(DecisionKind::TrySketch);
                let picked = self
                    .state
                    .decision
                    .as_ref()
                    .and_then(|d| d.options.get(idx))
                    .map(|o| format!("Picked option {}: {}", o.letter, o.title));
                self.state.decision = None;
                self.state.stage_mode = StageMode::Live;
                self.state.status_flash = picked;
                self.refresh_preview_frame();
                self.send_bridge_cmd(UiCommand::AnswerDecision {
                    kind: decision_kind,
                    choice_index: Some(idx),
                    approved: Some(true),
                    note: None,
                });
            }
            StageEvent::ApproveDecision { with_note } => {
                let decision_kind = self
                    .state
                    .decision
                    .as_ref()
                    .map(|d| d.kind)
                    .unwrap_or(DecisionKind::Approval);
                let note = if with_note {
                    self.state
                        .decision
                        .as_ref()
                        .map(|d| d.note_text.clone())
                        .filter(|s| !s.trim().is_empty())
                } else {
                    None
                };
                self.state.decision = None;
                self.state.stage_mode = StageMode::Live;
                self.state.status_flash = Some("Approved.".to_string());
                self.refresh_preview_frame();
                self.send_bridge_cmd(UiCommand::AnswerDecision {
                    kind: decision_kind,
                    choice_index: None,
                    approved: Some(true),
                    note,
                });
            }
            StageEvent::RejectDecision => {
                let decision_kind = self
                    .state
                    .decision
                    .as_ref()
                    .map(|d| d.kind)
                    .unwrap_or(DecisionKind::Approval);
                self.state.decision = None;
                self.state.stage_mode = StageMode::Live;
                self.state.status_flash = Some("Sent feedback to Agent.".to_string());
                self.refresh_preview_frame();
                self.send_bridge_cmd(UiCommand::AnswerDecision {
                    kind: decision_kind,
                    choice_index: None,
                    approved: Some(false),
                    note: None,
                });
            }
            StageEvent::ComparePick(which) => {
                let decision_kind = self
                    .state
                    .decision
                    .as_ref()
                    .map(|d| d.kind)
                    .unwrap_or(DecisionKind::Pick);
                self.state.decision = None;
                self.state.stage_mode = StageMode::Live;
                self.state.status_flash = Some(format!("Picked take {which}."));
                self.refresh_preview_frame();
                self.send_bridge_cmd(UiCommand::AnswerDecision {
                    kind: decision_kind,
                    choice_index: Some(which.saturating_sub(1) as usize),
                    approved: Some(true),
                    note: None,
                });
            }
            StageEvent::CompareSame => {
                let decision_kind = self
                    .state
                    .decision
                    .as_ref()
                    .map(|d| d.kind)
                    .unwrap_or(DecisionKind::Judge);
                self.state.decision = None;
                self.state.stage_mode = StageMode::Live;
                self.state.status_flash = Some("Marked both takes equal.".to_string());
                self.refresh_preview_frame();
                self.send_bridge_cmd(UiCommand::AnswerDecision {
                    kind: decision_kind,
                    choice_index: None,
                    approved: None,
                    note: Some("equal".to_string()),
                });
            }
            StageEvent::CompareSoloAudio(which) => {
                self.state.status_flash = Some(format!("Solo audio on take {which}."));
            }
            StageEvent::ToggleReferencePreview => {
                if let Some(reference) = &mut self.state.reference {
                    reference.playing = !reference.playing;
                }
            }
            StageEvent::SelectStoryboardShot(idx) => {
                for (i, shot) in self.state.storyboard.iter_mut().enumerate() {
                    shot.selected = i == idx;
                }
            }
            StageEvent::AddStoryboardShotNote(idx) => {
                for (i, shot) in self.state.storyboard.iter_mut().enumerate() {
                    shot.selected = i == idx;
                }
                if let Some(shot) = self.state.storyboard.get(idx) {
                    self.shot_note_draft = shot.note.clone().unwrap_or_default();
                    self.active_field = ActiveTextField::ShotNote;
                    self.state.status_flash = Some(format!(
                        "Typing note for shot {}: {} (Enter to save)",
                        shot.index, shot.title
                    ));
                }
            }
        }
    }

    fn handle_projects_event(&mut self, event: ProjectsEvent, cx: &mut Context<Self>) {
        match event {
            ProjectsEvent::SetTrashTab(trashed) => {
                self.state.projects_trash_tab = trashed;
            }
            ProjectsEvent::NewVideo => {
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::NewVideo;
                self.state.drawer_open = false;
                self.state.timeline_open = false;
                self.state.playing = false;
                self.sync_playback_loop(cx);
                self.sync_ambient_player(cx);
            }
            ProjectsEvent::OpenProject(id) => {
                if let Some(found) = self.state.projects.iter().find(|p| p.id == id).cloned() {
                    self.state.project = found;
                }
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::Live;
                self.state.playhead_secs = 0.0;
                self.state.playing = false;
                self.sync_playback_loop(cx);
                self.sync_ambient_player(cx);
                self.refresh_preview_frame();
                self.send_bridge_cmd(UiCommand::OpenProject { project_id: id });
            }
            ProjectsEvent::DuplicateProject(id) => {
                if self.live_bridge.is_none()
                    && let Some(orig) = self.state.projects.iter().find(|p| p.id == id).cloned()
                {
                    let copy = ProjectMeta {
                        id: format!("{}-copy", orig.id),
                        title: format!("{} copy", orig.title),
                        updated_label: "Just now".to_string(),
                        trashed: false,
                        ..orig
                    };
                    self.state.projects.push(copy);
                }
                self.state.status_flash = Some("Duplicated project.".to_string());
                self.send_bridge_cmd(UiCommand::DuplicateProject { project_id: id });
            }
            ProjectsEvent::TrashProject(id) => {
                if let Some(proj) = self.state.projects.iter_mut().find(|p| p.id == id) {
                    proj.trashed = true;
                }
                self.state.status_flash = Some("Moved project to Trash.".to_string());
                self.send_bridge_cmd(UiCommand::TrashProject { project_id: id });
            }
            ProjectsEvent::RestoreProject(id) => {
                if let Some(proj) = self.state.projects.iter_mut().find(|p| p.id == id) {
                    proj.trashed = false;
                }
                self.state.status_flash = Some("Restored project.".to_string());
                self.send_bridge_cmd(UiCommand::RestoreProject { project_id: id });
            }
            ProjectsEvent::DeleteProjectForever(id) => {
                self.state.projects.retain(|p| p.id != id);
                self.state.status_flash = Some("Deleted project.".to_string());
                self.send_bridge_cmd(UiCommand::TrashProject { project_id: id });
            }
        }
    }

    fn handle_studio_event(&mut self, event: StudioEvent, cx: &mut Context<Self>) {
        match event {
            StudioEvent::SelectTab(tab) => {
                self.state.screen = AppScreen::Studio(tab);
                self.active_field = ActiveTextField::StudioSearch;
            }
            StudioEvent::ClearQuery => {
                self.state.studio_query.clear();
            }
            StudioEvent::AskForLibraryItem { starter_prompt, .. } => {
                self.chat_draft = starter_prompt.clone();
                self.state.new_video_prompt = starter_prompt;
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                self.active_field = ActiveTextField::ChatComposer;
                self.sync_ambient_player(cx);
            }
            StudioEvent::PreviewReference(id) => {
                if let Some(item) = self.state.studio_references.iter().find(|r| r.id == id) {
                    self.state.status_flash = Some(format!("Previewing {}.", item.title));
                }
            }
            StudioEvent::UseReference(id) => {
                if let Some(item) = self.state.studio_references.iter().find(|r| r.id == id) {
                    let title = item.title.clone();
                    self.state.status_flash = Some(format!("Attached {title} to project."));
                    self.state.screen = AppScreen::YourVideo;
                    self.sync_ambient_player(cx);
                    self.send_bridge_cmd(UiCommand::SendChat {
                        text: format!("Use reference {title} in this video."),
                        frame_time: None,
                    });
                }
            }
        }
    }

    fn handle_settings_event(&mut self, event: SettingsEvent, cx: &mut Context<Self>) {
        match event {
            SettingsEvent::SelectSection(sec) => {
                self.state.screen = AppScreen::Settings(sec);
            }
            SettingsEvent::SetThemeMode(mode) => {
                self.state.settings.theme_mode = mode;
                self.send_appearance_sync();
            }
            SettingsEvent::SelectStageTheme(id) => {
                self.state.settings.stage_theme_id = id;
                self.sync_ambient_player(cx);
                self.send_appearance_sync();
            }
            SettingsEvent::SelectDockLayout(dock) => {
                self.state.settings.dock_layout = dock;
                self.send_appearance_sync();
            }
            SettingsEvent::SetScrimPct(pct) => {
                self.state.settings.scrim_pct = pct.min(70);
                self.send_appearance_sync();
            }
            SettingsEvent::ToggleReduceMotion => {
                self.state.settings.reduce_motion = !self.state.settings.reduce_motion;
                self.sync_ambient_player(cx);
            }
            SettingsEvent::ToggleReduceTransparency => {
                self.state.settings.reduce_transparency = !self.state.settings.reduce_transparency;
            }
            SettingsEvent::SelectAgentApp(app) => {
                self.state.settings.selected_agent_app = app;
            }
            SettingsEvent::CopyExternalAgentConfig => {
                let snippet = "{\n  \"mcpServers\": {\n    \"kino\": {\n      \"command\": \"kino\",\n      \"args\": [\"mcp\"]\n    }\n  }\n}";
                cx.write_to_clipboard(ClipboardItem::new_string(snippet.to_string()));
                self.state.status_flash = Some("Copied local tool server config.".to_string());
            }
            SettingsEvent::SetMaxHelperAgents(max_helpers) => {
                self.state.settings.max_helper_agents = max_helpers.clamp(1, 6);
            }
            SettingsEvent::ToggleStopStoryboard => {
                self.state.settings.stop_on_storyboard = !self.state.settings.stop_on_storyboard;
            }
            SettingsEvent::ToggleStopRoughCut => {
                self.state.settings.stop_on_rough_cut = !self.state.settings.stop_on_rough_cut;
            }
            SettingsEvent::ToggleStopColor => {
                self.state.settings.stop_on_color = !self.state.settings.stop_on_color;
            }
            SettingsEvent::ToggleStopSound => {
                self.state.settings.stop_on_sound = !self.state.settings.stop_on_sound;
            }
            SettingsEvent::SetExportEncoder(enc) => {
                self.state.settings.export_encoder = enc;
            }
            SettingsEvent::SetExportPreset(preset) => {
                self.state.settings.export_preset = preset;
            }
            SettingsEvent::RevealStorageInFinder => {
                let path = self.state.settings.storage_path.clone();
                if self.live_bridge.is_some() {
                    self.send_bridge_cmd(UiCommand::RevealInFinder { path });
                } else {
                    let _ = kino_platform::reveal_in_finder(std::path::Path::new(&path));
                }
                self.state.status_flash = Some("Opened storage folder in Finder.".to_string());
            }
            SettingsEvent::ClearCaches => {
                self.state.status_flash = Some("Cleared preview caches.".to_string());
                self.send_bridge_cmd(UiCommand::ClearCaches);
            }
            SettingsEvent::ToggleAutoCheckUpdates => {
                self.state.settings.auto_check_updates = !self.state.settings.auto_check_updates;
            }
            SettingsEvent::CheckForUpdates => {
                self.state.status_flash = Some("Checking for updates...".to_string());
                self.send_bridge_cmd(UiCommand::CheckForUpdates);
            }
            SettingsEvent::DownloadUpdate => {
                self.state.status_flash = Some("Downloading update...".to_string());
            }
            SettingsEvent::RestartToUpdate => {
                self.state.status_flash = Some("Ready to restart and install update.".to_string());
            }
            SettingsEvent::OpenStudio => {
                self.state.screen = AppScreen::Studio(StudioTab::Library);
                self.sync_ambient_player(cx);
            }
            SettingsEvent::OpenShortcuts => {
                self.state.overlay = OverlayState::Shortcuts;
            }
        }
    }

    fn handle_overlay_event(&mut self, event: OverlayEvent, cx: &mut Context<Self>) {
        match event {
            OverlayEvent::Close => {
                self.state.overlay = OverlayState::None;
                if matches!(
                    self.active_field,
                    ActiveTextField::PaletteQuery | ActiveTextField::ShareLabel
                ) {
                    self.active_field = ActiveTextField::None;
                }
            }
            OverlayEvent::RunCommand(cmd_id) => {
                self.state.overlay = OverlayState::None;
                self.active_field = ActiveTextField::None;
                self.run_palette_command(&cmd_id, cx);
            }
            OverlayEvent::CreateShareLink { role } => {
                let label = std::mem::take(&mut self.share_label_draft);
                self.create_share_link(role, label, cx);
            }
            OverlayEvent::CopyShareLink(url) => {
                cx.write_to_clipboard(ClipboardItem::new_string(url));
                self.state.status_flash = Some("Copied share link.".to_string());
            }
            OverlayEvent::RevokeShareLink(id) => {
                self.state.settings.share_links.retain(|s| s.id != id);
                self.state.status_flash = Some("Revoked share link.".to_string());
                self.send_bridge_cmd(UiCommand::RevokeShare { share_id: id });
            }
            OverlayEvent::SwitchProject(id) => {
                self.state.overlay = OverlayState::None;
                self.handle_projects_event(ProjectsEvent::OpenProject(id), cx);
            }
            OverlayEvent::NewVideo => {
                self.state.overlay = OverlayState::None;
                self.handle_projects_event(ProjectsEvent::NewVideo, cx);
            }
            OverlayEvent::AllProjects => {
                self.state.overlay = OverlayState::None;
                self.state.screen = AppScreen::Projects;
                self.sync_ambient_player(cx);
            }
            OverlayEvent::OpenStudio => {
                self.state.overlay = OverlayState::None;
                self.state.screen = AppScreen::Studio(StudioTab::Library);
                self.sync_ambient_player(cx);
            }
            OverlayEvent::StartExport(format_label) => {
                self.state.overlay = OverlayState::None;
                let (format, quality) = parse_export_choice(&format_label);
                self.state.voice.active_render = Some(ActiveRender {
                    format_label,
                    progress_pct: 5,
                    eta_label: "Starting".to_string(),
                });
                self.send_bridge_cmd(UiCommand::StartRender { format, quality });
            }
            OverlayEvent::ConfirmAction(action_id) => {
                self.state.overlay = OverlayState::None;
                self.state.status_flash = Some(format!("Confirmed {action_id}."));
            }
        }
    }

    fn run_palette_command(&mut self, cmd_id: &str, cx: &mut Context<Self>) {
        match cmd_id {
            "theme" => {
                self.state.settings.theme_mode = self.state.settings.theme_mode.toggle();
                self.send_appearance_sync();
            }
            "dark" => {
                self.state.settings.theme_mode = ThemeMode::Dark;
                self.send_appearance_sync();
            }
            "light" => {
                self.state.settings.theme_mode = ThemeMode::Light;
                self.send_appearance_sync();
            }
            "timeline" => {
                self.preserve_explicit_layout = true;
                self.state.timeline_open = !self.state.timeline_open;
            }
            "chat" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                self.state.chat_notes_only = false;
                self.active_field = ActiveTextField::ChatComposer;
                self.sync_ambient_player(cx);
            }
            "notes" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                self.state.chat_notes_only = true;
                self.sync_ambient_player(cx);
            }
            "activity" | "agent" | "log" | "seen" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Activity;
                self.sync_ambient_player(cx);
            }
            "transcript" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Activity;
                self.state.activity_raw_calls = !self.state.activity_raw_calls;
                self.sync_ambient_player(cx);
            }
            "project" | "brief" | "session" | "checks" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Project;
                self.sync_ambient_player(cx);
            }
            "projects" => {
                self.state.screen = AppScreen::Projects;
                self.sync_ambient_player(cx);
            }
            "settings" => {
                self.state.screen = AppScreen::Settings(SettingsSection::Appearance);
                self.sync_ambient_player(cx);
            }
            "library" => {
                self.state.screen = AppScreen::Studio(StudioTab::Library);
                self.sync_ambient_player(cx);
            }
            "inspire" | "references" => {
                self.state.screen = AppScreen::Studio(StudioTab::References);
                self.sync_ambient_player(cx);
            }
            "crew" | "agents" => {
                self.go_crew_or_agents();
                self.sync_ambient_player(cx);
            }
            "board" | "storyboard" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::Storyboard;
                self.sync_ambient_player(cx);
            }
            "try" | "variants" | "picks" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::Decision(DecisionKind::TrySketch);
                self.sync_ambient_player(cx);
            }
            "render" | "export" => {
                let label = self.state.settings.export_preset.clone();
                let (format, quality) = parse_export_choice(&label);
                self.state.voice.active_render = Some(ActiveRender {
                    format_label: label,
                    progress_pct: 5,
                    eta_label: "Starting".to_string(),
                });
                self.send_bridge_cmd(UiCommand::StartRender { format, quality });
            }
            "draft" => {
                self.state.voice.active_render = Some(ActiveRender {
                    format_label: "Draft MP4".to_string(),
                    progress_pct: 5,
                    eta_label: "Starting".to_string(),
                });
                self.send_bridge_cmd(UiCommand::StartRender {
                    format: "mp4".to_string(),
                    quality: "draft".to_string(),
                });
            }
            "cancel" => {
                self.state.voice.active_render = None;
                self.send_bridge_cmd(UiCommand::CancelRender);
            }
            "hold" => {
                self.state.held = !self.state.held;
                self.send_bridge_cmd(UiCommand::ToggleHold {
                    held: self.state.held,
                });
            }
            "release" => {
                self.state.held = false;
                self.send_bridge_cmd(UiCommand::ToggleHold { held: false });
            }
            "follow" => self.state.follow_agent = !self.state.follow_agent,
            "shares" => self.state.overlay = OverlayState::Share,
            "safe" => self.show_safe_area = !self.show_safe_area,
            "grid" => self.show_grid = !self.show_grid,
            "boxes" => self.show_bounds = !self.show_bounds,
            "shortcuts" => self.state.overlay = OverlayState::Shortcuts,
            _ => {
                self.state.status_flash = Some(format!("Ran command {cmd_id}."));
            }
        }
    }

    fn go_crew_or_agents(&mut self) {
        if self.state.show_crew_bar() {
            self.state.screen = AppScreen::YourVideo;
            self.state.drawer_open = true;
            self.state.drawer_idle_rail = false;
            self.state.drawer_tab = DrawerTab::Activity;
        } else {
            self.state.screen = AppScreen::Settings(SettingsSection::Agents);
        }
    }

    // --- GPUI action handlers ---

    fn on_toggle_theme(&mut self, _: &ToggleTheme, _: &mut Window, cx: &mut Context<Self>) {
        self.state.settings.theme_mode = self.state.settings.theme_mode.toggle();
        self.send_appearance_sync();
        cx.notify();
    }

    fn on_toggle_timeline(&mut self, _: &ToggleTimeline, _: &mut Window, cx: &mut Context<Self>) {
        self.preserve_explicit_layout = true;
        self.state.timeline_open = !self.state.timeline_open;
        cx.notify();
    }

    fn on_toggle_drawer(&mut self, _: &ToggleDrawer, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.drawer_idle_rail {
            self.state.drawer_idle_rail = false;
            self.state.drawer_open = true;
            self.state.drawer_pinned = true;
        } else {
            self.state.drawer_open = !self.state.drawer_open;
            self.state.drawer_pinned = self.state.drawer_open;
        }
        cx.notify();
    }

    fn on_toggle_follow(&mut self, _: &ToggleFollowAgent, _: &mut Window, cx: &mut Context<Self>) {
        self.state.follow_agent = !self.state.follow_agent;
        cx.notify();
    }

    fn on_toggle_play(&mut self, _: &TogglePlay, _: &mut Window, cx: &mut Context<Self>) {
        self.last_play_action_at = Some(Instant::now());
        self.state.playing = !self.state.playing;
        self.sync_playback_loop(cx);
        cx.notify();
    }

    fn on_step_back(&mut self, _: &StepBack, _: &mut Window, cx: &mut Context<Self>) {
        self.last_step_action_at = Some(Instant::now());
        self.state.playing = false;
        self.sync_playback_loop(cx);
        let step = -1.0 / (self.state.project.fps.max(1) as f64);
        self.seek_to(self.state.playhead_secs + step);
        cx.notify();
    }

    fn on_step_forward(&mut self, _: &StepForward, _: &mut Window, cx: &mut Context<Self>) {
        self.last_step_action_at = Some(Instant::now());
        self.state.playing = false;
        self.sync_playback_loop(cx);
        let step = 1.0 / (self.state.project.fps.max(1) as f64);
        self.seek_to(self.state.playhead_secs + step);
        cx.notify();
    }

    fn on_undo_turn(&mut self, _: &UndoTurn, _: &mut Window, cx: &mut Context<Self>) {
        self.last_undo_action_at = Some(Instant::now());
        if self.state.voice.inline_confirm_prompt.is_some() {
            self.state.voice.inline_confirm_prompt = None;
            self.state.status_flash = Some("Reverted the last edit.".to_string());
            self.send_bridge_cmd(UiCommand::UndoLastEdit);
        } else if self.state.voice.can_undo {
            self.state.voice.inline_confirm_prompt = Some("Undo last edit?".to_string());
        } else {
            self.send_bridge_cmd(UiCommand::UndoLastEdit);
        }
        cx.notify();
    }

    fn on_start_render(&mut self, _: &StartRender, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.voice.active_render.is_some() {
            self.state.voice.active_render = None;
            self.state.status_flash = Some("Render canceled.".to_string());
            self.send_bridge_cmd(UiCommand::CancelRender);
        } else {
            let label = self.state.settings.export_preset.clone();
            let (format, quality) = parse_export_choice(&label);
            self.state.voice.active_render = Some(ActiveRender {
                format_label: label,
                progress_pct: 5,
                eta_label: "Starting".to_string(),
            });
            self.send_bridge_cmd(UiCommand::StartRender { format, quality });
        }
        cx.notify();
    }

    fn on_open_palette(&mut self, _: &OpenPalette, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.state.overlay, OverlayState::Palette { .. }) {
            self.state.overlay = OverlayState::None;
            self.active_field = ActiveTextField::None;
        } else {
            self.state.overlay = OverlayState::Palette {
                query: String::new(),
            };
            self.active_field = ActiveTextField::PaletteQuery;
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    fn on_toggle_shortcuts(&mut self, _: &ToggleShortcuts, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.overlay == OverlayState::Shortcuts {
            self.state.overlay = OverlayState::None;
        } else {
            self.state.overlay = OverlayState::Shortcuts;
        }
        cx.notify();
    }

    fn on_go_your_video(&mut self, _: &GoYourVideo, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::YourVideo;
        self.sync_ambient_player(cx);
        cx.notify();
    }

    fn on_go_crew_or_agents(&mut self, _: &GoCrewOrAgents, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.go_crew_or_agents();
        self.sync_ambient_player(cx);
        cx.notify();
    }

    fn on_go_projects(&mut self, _: &GoProjects, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Projects;
        self.sync_ambient_player(cx);
        cx.notify();
    }

    fn on_go_studio_library(
        &mut self,
        _: &GoStudioLibrary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Studio(StudioTab::Library);
        self.sync_ambient_player(cx);
        self.focus_text_field(ActiveTextField::StudioSearch, window, cx);
    }

    fn on_go_studio_refs(
        &mut self,
        _: &GoStudioReferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Studio(StudioTab::References);
        self.sync_ambient_player(cx);
        self.focus_text_field(ActiveTextField::StudioSearch, window, cx);
    }

    fn on_go_settings(&mut self, _: &GoSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Settings(SettingsSection::Appearance);
        self.sync_ambient_player(cx);
        cx.notify();
    }

    fn on_close_overlay(&mut self, _: &CloseOverlay, _: &mut Window, cx: &mut Context<Self>) {
        if self.active_field.is_active() {
            self.active_field = ActiveTextField::None;
            if matches!(self.state.overlay, OverlayState::Palette { .. }) {
                self.state.overlay = OverlayState::None;
            }
            cx.notify();
        } else if self.state.overlay != OverlayState::None {
            self.state.overlay = OverlayState::None;
            cx.notify();
        }
    }

    fn stage_event_handler(&self) -> StageEventHandler {
        let tx = self.signal_tx.clone();
        Arc::new(move |event| {
            let _ = tx.send(ShellSignal::Stage(event));
        })
    }

    fn prompt_focus_handler(&self) -> PromptFocusHandler {
        let tx = self.signal_tx.clone();
        Arc::new(move || {
            let _ = tx.send(ShellSignal::FocusField(ActiveTextField::NewVideoPrompt));
        })
    }

    fn render_drawer_interactive(
        &self,
        theme: &KinoTheme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity().clone();
        render_drawer_with(
            &self.state,
            theme,
            &self.fonts,
            width,
            DrawerInputState {
                composer_text: &self.chat_draft,
                composer_focused: self.active_field == ActiveTextField::ChatComposer,
                comment_on_frame: self.comment_on_frame,
            },
            move |event, window, cx| {
                entity.update(cx, |view, cx| {
                    view.handle_drawer_event(event, window, cx);
                    cx.notify();
                });
            },
        )
    }

    fn render_timeline_interactive(
        &self,
        theme: &KinoTheme,
        available_w: f32,
        viewport_w: f32,
        viewport_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity().clone();
        render_timeline_with(
            &self.state,
            theme,
            &self.fonts,
            available_w,
            viewport_w,
            viewport_h,
            self.timeline_zoom,
            move |event, _window, cx| {
                entity.update(cx, |view, cx| {
                    view.handle_timeline_event(event);
                    cx.notify();
                });
            },
        )
    }

    fn render_body(
        &self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        body_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.state.screen {
            AppScreen::Projects => {
                let entity = cx.entity().clone();
                render_projects_with(
                    &self.state,
                    theme,
                    &self.fonts,
                    viewport_w,
                    move |event, _window, cx| {
                        entity.update(cx, |view, cx| {
                            view.handle_projects_event(event, cx);
                            cx.notify();
                        });
                    },
                )
                .into_any_element()
            }
            AppScreen::Studio(_) => {
                let entity = cx.entity().clone();
                render_studio_with(
                    &self.state,
                    theme,
                    &self.fonts,
                    viewport_w,
                    move |event, _window, cx| {
                        entity.update(cx, |view, cx| {
                            view.handle_studio_event(event, cx);
                            cx.notify();
                        });
                    },
                )
                .into_any_element()
            }
            AppScreen::Settings(_) => {
                let entity = cx.entity().clone();
                render_settings_with(
                    &self.state,
                    theme,
                    &self.fonts,
                    viewport_w,
                    move |event, _window, cx| {
                        entity.update(cx, |view, cx| {
                            view.handle_settings_event(event, cx);
                            cx.notify();
                        });
                    },
                )
                .into_any_element()
            }
            AppScreen::YourVideo => {
                if self.state.stage_mode == StageMode::NewVideo {
                    let focus_handler = self.prompt_focus_handler();
                    let stage_handler = self.stage_event_handler();
                    return render_new_video_interactive(
                        &self.state,
                        theme,
                        &self.fonts,
                        viewport_w,
                        body_h,
                        self.current_ambient_surface(),
                        self.active_field == ActiveTextField::NewVideoPrompt,
                        Some(&focus_handler),
                        Some(&stage_handler),
                    );
                }

                match Geometry::breakpoint_for_width(viewport_w) {
                    Breakpoint::Wide => {
                        self.render_wide_stage(theme, viewport_w, viewport_h, body_h, cx)
                    }
                    Breakpoint::Medium => {
                        self.render_medium_stage(theme, viewport_w, viewport_h, body_h, cx)
                    }
                    Breakpoint::Narrow => {
                        self.render_narrow_stage(theme, viewport_w, viewport_h, body_h, cx)
                    }
                }
            }
        }
    }

    /// Wide breakpoint (`w >= 1160px`): left column (`Stage + Voice + Transport + Timeline`)
    /// paired with right-docked 3-View Drawer (`400..520px`, `32px` gap, or `36px` idle rail),
    /// sharing the exact top edge of the video frame and bottom edge of the timeline.
    fn render_wide_stage(
        &self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        body_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let gutter = Geometry::gutter_for_width(viewport_w);
        let pad_y = Geometry::INSET;
        let inner_w = (viewport_w - 2.0 * gutter).max(400.0);
        let inner_h = (body_h - 2.0 * pad_y).max(260.0);
        let stack_gap = 10.0_f32;
        let timeline_h = if self.state.timeline_open {
            Geometry::timeline_height_for_window(viewport_h)
        } else {
            SHOT_STRIP_TOTAL_H
        };

        let show_drawer = self.state.drawer_open;
        let idle_rail = self.state.drawer_idle_rail && !self.state.drawer_pinned;

        let max_stage_h = (inner_h - timeline_h - stack_gap).max(200.0);

        let (left_col_w, stage_h, drawer_w) = if self.state.stage_mode == StageMode::Live {
            let min_drawer_reserve = if !show_drawer {
                0.0
            } else if idle_rail {
                Geometry::SIDE_GAP + Geometry::DRAWER_RAIL_W
            } else {
                Geometry::SIDE_GAP + 400.0
            };
            let max_left_w = (inner_w - min_drawer_reserve).max(320.0);
            let max_frame_h =
                (max_stage_h - Geometry::VOICE_MIN_H - Geometry::TRANSPORT_H - 4.0).max(120.0);
            let (frame_w, frame_h) = compute_video_frame_size(
                max_left_w,
                max_frame_h,
                self.state.project.width,
                self.state.project.height,
            );
            let col_w = frame_w.max(max_left_w.min(440.0)).min(max_left_w);
            let resolved_drawer_w = if !show_drawer {
                0.0
            } else if idle_rail {
                Geometry::DRAWER_RAIL_W
            } else {
                let target = Geometry::drawer_width_for_window(viewport_w, col_w);
                let remaining = (inner_w - Geometry::SIDE_GAP - col_w).max(360.0);
                target.min(remaining)
            };
            let exact_stage_h =
                (frame_h + Geometry::VOICE_MIN_H + Geometry::TRANSPORT_H + 4.0).min(max_stage_h);
            (col_w, exact_stage_h, resolved_drawer_w)
        } else {
            let resolved_drawer_w = if !show_drawer {
                0.0
            } else if idle_rail {
                Geometry::DRAWER_RAIL_W
            } else {
                let target = Geometry::drawer_width_for_window(viewport_w, inner_w * 0.6);
                target.min((inner_w - Geometry::SIDE_GAP - 480.0).max(360.0))
            };
            let col_w = if resolved_drawer_w > 0.0 {
                (inner_w - Geometry::SIDE_GAP - resolved_drawer_w).max(480.0)
            } else {
                inner_w
            };
            (col_w, max_stage_h, resolved_drawer_w)
        };

        let aligned_row_h = (stage_h + stack_gap + timeline_h).min(inner_h);
        let stage_el = render_stage_with_options(
            &self.state,
            theme,
            &self.fonts,
            left_col_w,
            stage_h,
            self.video_image.clone(),
            StageOptions {
                window_w: viewport_w,
                compact_under_stage: false,
                show_safe_area: self.show_safe_area,
                show_grid: self.show_grid,
                show_bounds: self.show_bounds,
                ambient_surface: None,
                on_event: Some(self.stage_event_handler()),
            },
        );
        let timeline_el =
            self.render_timeline_interactive(theme, left_col_w, viewport_w, viewport_h, cx);

        let left_column = div()
            .w(px(left_col_w))
            .h(px(aligned_row_h))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(stack_gap))
            .overflow_hidden()
            .child(stage_el)
            .child(
                div()
                    .w(px(left_col_w))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(timeline_el),
            );

        let mut row = div()
            .h(px(aligned_row_h))
            .flex()
            .flex_row()
            .items_start()
            .justify_center()
            .gap(px(Geometry::SIDE_GAP))
            .child(left_column);

        if show_drawer && drawer_w > 0.0 {
            let drawer_el = self.render_drawer_interactive(theme, drawer_w, cx);
            row = row.child(
                div()
                    .w(px(drawer_w))
                    .h(px(aligned_row_h))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(drawer_el),
            );
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .px(px(gutter))
            .py(px(pad_y))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(row)
            .into_any_element()
    }

    /// Medium breakpoint (`720px <= w < 1160px`): centered single column locking Stage,
    /// Voice, Transport, optional below-stage 3-View Drawer, and ShotStrip/Timeline to the
    /// exact same left and right edges.
    fn render_medium_stage(
        &self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        body_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let gutter = Geometry::gutter_for_width(viewport_w);
        let pad_y = 6.0_f32;
        let inner_w = (viewport_w - 2.0 * gutter).max(360.0);
        let inner_h = (body_h - 2.0 * pad_y).max(240.0);
        let gap = Geometry::GAP;

        let show_drawer = self.state.drawer_open && !self.state.drawer_idle_rail;
        let timeline_h = if self.state.timeline_open {
            Geometry::timeline_height_for_window(viewport_h).min(inner_h * 0.30)
        } else {
            SHOT_STRIP_TOTAL_H
        };
        let gaps_total = if show_drawer { gap * 2.0 } else { gap };

        let (col_w, stage_h, drawer_h) = if self.state.stage_mode == StageMode::Live {
            let voice_h = if show_drawer {
                Geometry::VOICE_MIN_H_COMPACT
            } else {
                Geometry::VOICE_MIN_H
            };
            let transport_h = if show_drawer {
                Geometry::TRANSPORT_H_COMPACT
            } else {
                Geometry::TRANSPORT_H
            };
            let target_drawer_h = if show_drawer {
                (inner_h * 0.44).clamp(260.0, 310.0)
            } else {
                0.0
            };
            let avail_stage_h = (inner_h - timeline_h - target_drawer_h - gaps_total).max(180.0);
            let max_frame_h = (avail_stage_h - voice_h - transport_h - 4.0)
                .clamp(140.0, if show_drawer { 200.0 } else { avail_stage_h });
            let (frame_w, frame_h) = compute_video_frame_size(
                inner_w,
                max_frame_h,
                self.state.project.width,
                self.state.project.height,
            );
            let exact_stage_h = frame_h + voice_h + transport_h + 4.0;
            let resolved_drawer_h = if show_drawer {
                (inner_h - exact_stage_h - timeline_h - gaps_total).max(220.0)
            } else {
                0.0
            };
            (frame_w, exact_stage_h, resolved_drawer_h)
        } else {
            let resolved_drawer_h = if show_drawer {
                (inner_h * 0.38).clamp(220.0, 270.0)
            } else {
                0.0
            };
            let stage_h = (inner_h - timeline_h - resolved_drawer_h - gaps_total).max(180.0);
            (inner_w, stage_h, resolved_drawer_h)
        };

        let stage_el = render_stage_with_options(
            &self.state,
            theme,
            &self.fonts,
            col_w,
            stage_h,
            self.video_image.clone(),
            StageOptions {
                window_w: viewport_w,
                compact_under_stage: show_drawer,
                show_safe_area: self.show_safe_area,
                show_grid: self.show_grid,
                show_bounds: self.show_bounds,
                ambient_surface: None,
                on_event: Some(self.stage_event_handler()),
            },
        );
        let timeline_el =
            self.render_timeline_interactive(theme, col_w, viewport_w, viewport_h, cx);

        let mut col = div()
            .w(px(col_w))
            .h(px(inner_h))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(gap))
            .overflow_hidden()
            .child(stage_el);

        if show_drawer {
            let drawer_el = self.render_drawer_interactive(theme, col_w, cx);
            col = col.child(
                div()
                    .w(px(col_w))
                    .h(px(drawer_h))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(drawer_el),
            );
        }

        col = col.child(
            div()
                .w(px(col_w))
                .flex_shrink_0()
                .overflow_hidden()
                .child(timeline_el),
        );

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .px(px(gutter))
            .py(px(pad_y))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(col)
            .into_any_element()
    }

    /// Narrow breakpoint (`w < 720px`): single vertical scrolling inner body while Topbar,
    /// StatusBar, and the root window container remain completely fixed (window never scrolls).
    fn render_narrow_stage(
        &self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        body_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let gutter = Geometry::gutter_for_width(viewport_w);
        let col_w = (viewport_w - 2.0 * gutter).max(280.0);
        let frame_h = (col_w * (self.state.project.height.max(1) as f32)
            / (self.state.project.width.max(1) as f32))
            .clamp(160.0, (body_h * 0.48).max(200.0));
        let stage_h =
            frame_h + Geometry::VOICE_MIN_H_COMPACT + Geometry::TRANSPORT_H_COMPACT + 8.0;

        let stage_el = render_stage_with_options(
            &self.state,
            theme,
            &self.fonts,
            col_w,
            stage_h,
            self.video_image.clone(),
            StageOptions {
                window_w: viewport_w,
                compact_under_stage: true,
                show_safe_area: self.show_safe_area,
                show_grid: self.show_grid,
                show_bounds: self.show_bounds,
                ambient_surface: None,
                on_event: Some(self.stage_event_handler()),
            },
        );
        let timeline_el =
            self.render_timeline_interactive(theme, col_w, viewport_w, viewport_h, cx);

        let mut scroll_body = div()
            .id("narrow-workspace-scroll")
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_y_scroll()
            .px(px(gutter))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(stage_el)
            .child(
                div()
                    .w(px(col_w))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(timeline_el),
            );

        if self.state.drawer_open {
            let drawer_el = self.render_drawer_interactive(theme, col_w, cx);
            scroll_body = scroll_body.child(
                div()
                    .w(px(col_w))
                    .h(px(320.0))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(drawer_el),
            );
        }

        scroll_body.into_any_element()
    }
}

const SHOT_STRIP_TOTAL_H: f32 = 50.0;

fn parse_export_choice(label: &str) -> (String, String) {
    let lower = label.to_ascii_lowercase();
    let format = if lower.contains("gif") {
        "gif"
    } else if lower.contains("png") {
        "png"
    } else if lower.contains("lottie") {
        "lottie"
    } else {
        "mp4"
    };
    let quality = if lower.contains("draft") || lower.contains("preview") {
        "draft"
    } else {
        "final"
    };
    (format.to_string(), quality.to_string())
}

impl Focusable for KinoWorkspaceView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for KinoWorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let viewport_w = f32::from(viewport.width).max(320.0);
        let viewport_h = f32::from(viewport.height).max(320.0);

        if !self.auto_timeline_applied && self.state.stage_mode != StageMode::NewVideo {
            self.auto_timeline_applied = true;
            if !self.preserve_explicit_layout {
                self.state.timeline_open = Geometry::timeline_starts_open(viewport_w, viewport_h);
            }
        }

        let theme = self.theme();
        let is_new_video = self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode == StageMode::NewVideo;
        let statusbar_h = if is_new_video {
            0.0
        } else {
            Geometry::STATUSBAR_H
        };
        let body_h = (viewport_h - Geometry::TOPBAR_H - statusbar_h).max(200.0);

        let topbar_entity = cx.entity().clone();
        let topbar = render_topbar_with(
            &self.state,
            &theme,
            &self.fonts,
            viewport_w,
            self.fullscreen,
            move |event, window, cx| {
                topbar_entity.update(cx, |view, cx| {
                    view.handle_topbar_event(event, window, cx);
                    cx.notify();
                });
            },
        );
        let body = self.render_body(&theme, viewport_w, viewport_h, body_h, cx);
        let statusbar = if is_new_video {
            None
        } else {
            Some(render_statusbar(&self.state, &theme, &self.fonts, viewport_w))
        };

        let overlay_entity = cx.entity().clone();
        let overlay = render_overlay_with(
            &self.state,
            &theme,
            &self.fonts,
            viewport_w,
            viewport_h,
            move |event, _window, cx| {
                overlay_entity.update(cx, |view, cx| {
                    view.handle_overlay_event(event, cx);
                    cx.notify();
                });
            },
        );

        let key_ctx = if self.active_field.is_active() {
            "KinoTextInput"
        } else {
            "KinoWorkspace"
        };

        let mut root = div()
            .id("kino-workspace-root")
            .key_context(key_ctx)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_toggle_timeline))
            .on_action(cx.listener(Self::on_toggle_drawer))
            .on_action(cx.listener(Self::on_toggle_follow))
            .on_action(cx.listener(Self::on_toggle_play))
            .on_action(cx.listener(Self::on_step_back))
            .on_action(cx.listener(Self::on_step_forward))
            .on_action(cx.listener(Self::on_undo_turn))
            .on_action(cx.listener(Self::on_start_render))
            .on_action(cx.listener(Self::on_open_palette))
            .on_action(cx.listener(Self::on_toggle_shortcuts))
            .on_action(cx.listener(Self::on_go_your_video))
            .on_action(cx.listener(Self::on_go_crew_or_agents))
            .on_action(cx.listener(Self::on_go_projects))
            .on_action(cx.listener(Self::on_go_studio_library))
            .on_action(cx.listener(Self::on_go_studio_refs))
            .on_action(cx.listener(Self::on_go_settings))
            .on_action(cx.listener(Self::on_close_overlay))
            .w_full()
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .relative()
            .bg(theme.bg0)
            .text_color(theme.fg0)
            .font_family(self.fonts.ui_sans.clone())
            .child(topbar)
            .child(body);

        if let Some(sb) = statusbar {
            root = root.child(sb);
        }

        if let Some(overlay_el) = overlay {
            root = root.child(overlay_el);
        }

        root
    }
}

/// Converts tightly-packed RGBA8 pixel bytes into a GPUI BGRA `RenderImage`.
pub fn rgba_to_render_image(width: u32, height: u32, rgba: &[u8]) -> Option<Arc<RenderImage>> {
    let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if rgba.len() != expected || width == 0 || height == 0 {
        return None;
    }
    let mut bgra = rgba.to_vec();
    for px_chunk in bgra.as_chunks_mut::<4>().0 {
        px_chunk.swap(0, 2);
    }
    let buffer = RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(buffer)])))
}

/// Renders a real GPU preview frame from a live `kino_schema::Document` using an existing
/// persistent `GpuCompositor` (avoids re-creating a `wgpu::Device` per frame).
pub fn render_document_preview_with_compositor(
    compositor: &mut GpuCompositor,
    doc: &Document,
    time_secs: f64,
    width: u32,
    height: u32,
) -> Option<Arc<RenderImage>> {
    let scene_id = doc.scenes.first()?.id.as_str();
    let opts = RenderFrameOptions {
        width: Some(width.max(1)),
        height: Some(height.max(1)),
        fps: doc.fps.map(|f| f.as_f64()).unwrap_or(30.0),
        no_grain: true,
        ..RenderFrameOptions::default()
    };
    let rgba = compositor
        .render_frame_rgba(doc, scene_id, time_secs.max(0.0), &opts, None)
        .ok()?;
    rgba_to_render_image(width, height, &rgba)
}

/// Renders a real GPU preview frame from a live `kino_schema::Document` via a standalone `GpuCompositor`.
pub fn render_document_preview_image(
    doc: &Document,
    time_secs: f64,
    width: u32,
    height: u32,
) -> Option<Arc<RenderImage>> {
    let mut compositor = GpuCompositor::new().ok()?;
    render_document_preview_with_compositor(&mut compositor, doc, time_secs, width, height)
}

/// Generates a deterministic dark studio preview frame when rendering headless fixtures
/// without an active GPU `Document` (zero purple, brand yellow kinetic bar accent).
pub fn build_synthetic_preview_image(
    state: &AppState,
    width: u32,
    height: u32,
) -> Arc<RenderImage> {
    let w = width.max(64);
    let h = height.max(36);
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    let has_layers = !state.layers.is_empty();
    let progress = (state.playhead_secs / state.project.duration_secs.max(0.1)).clamp(0.0, 1.0);

    for y in 0..h {
        let ny = y as f32 / h as f32;
        for x in 0..w {
            let nx = x as f32 / w as f32;
            let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;

            // Warm obsidian studio floor gradient (zero purple).
            let dx = nx - 0.5;
            let dy = ny - 0.44;
            let vignette = (1.0 - (dx * dx * 1.4 + dy * dy * 1.6)).clamp(0.15, 1.0);
            let base = if has_layers { 26.0 } else { 18.0 } * vignette;
            let mut r = (base + 5.0 * (1.0 - ny)).clamp(8.0, 44.0) as u8;
            let mut g = (base + 4.0 * (1.0 - ny)).clamp(8.0, 42.0) as u8;
            let mut b = (base + 2.0 * (1.0 - ny)).clamp(7.0, 38.0) as u8;

            if has_layers {
                // Studio architectural pedestal block.
                if (0.14..0.86).contains(&nx) && (0.24..0.76).contains(&ny) {
                    r = r.saturating_add(12);
                    g = g.saturating_add(11);
                    b = b.saturating_add(10);
                }
                // Crisp brand-yellow kinetic underline responding to playhead progress.
                let bar_right = 0.18 + 0.58 * (0.35 + 0.65 * progress as f32);
                if nx >= 0.18 && nx <= bar_right && (0.64..0.675).contains(&ny) {
                    r = 0xf7;
                    g = 0xd4;
                    b = 0x17;
                }
                // Subtle light-cream title bars.
                if (0.18..0.62).contains(&nx) && (0.36..0.44).contains(&ny) {
                    r = 0xf2;
                    g = 0xf0;
                    b = 0xea;
                }
                if (0.18..0.48).contains(&nx) && (0.48..0.54).contains(&ny) {
                    r = 0xc9;
                    g = 0xc6;
                    b = 0xbe;
                }
            } else {
                // Subtle center crosshair for empty 1-second canvas.
                let on_h = (ny - 0.5).abs() < 0.004 && (nx - 0.5).abs() < 0.03;
                let on_v = (nx - 0.5).abs() < 0.0025 && (ny - 0.5).abs() < 0.05;
                if on_h || on_v {
                    r = 0x55;
                    g = 0x52;
                    b = 0x4d;
                }
            }

            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }

    rgba_to_render_image(w, h, &rgba).expect("synthetic preview buffer valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_to_render_image_swaps_red_and_blue_for_gpui_bgra() {
        let rgba = [0xf7u8, 0xd4, 0x17, 0xff];
        let image = rgba_to_render_image(1, 1, &rgba).expect("valid 1x1 image");
        let bytes = image.as_bytes(0).expect("frame bytes");
        assert_eq!(bytes, &[0x17, 0xd4, 0xf7, 0xff]);
    }

    #[test]
    fn synthetic_preview_renders_non_empty_bgra_frame() {
        let state = AppState::demo_populated();
        let img = build_synthetic_preview_image(&state, 320, 180);
        let bytes = img.as_bytes(0).expect("preview frame bytes");
        assert_eq!(bytes.len(), 320 * 180 * 4);
    }

    #[test]
    fn parse_export_choice_maps_format_and_quality() {
        assert_eq!(
            parse_export_choice("Final MP4 (1080p)"),
            ("mp4".to_string(), "final".to_string())
        );
        assert_eq!(
            parse_export_choice("Draft MP4 (720p)"),
            ("mp4".to_string(), "draft".to_string())
        );
        assert_eq!(
            parse_export_choice("Animated GIF"),
            ("gif".to_string(), "final".to_string())
        );
    }
}
