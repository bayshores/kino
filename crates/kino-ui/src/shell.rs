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

use gpui::{
    AnyElement, App, Context, FocusHandle, Focusable, KeyBinding, Render, RenderImage, Window,
    actions, div, prelude::*, px,
};
use image::{Frame, RgbaImage};
use kino_agent::AgentService;
use kino_render_gpu::{GpuCompositor, RenderFrameOptions};
use kino_schema::Document;
use smallvec::smallvec;

use crate::drawer::render_drawer;
use crate::overlays::{OverlayEvent, render_overlay_with};
use crate::projects::{ProjectsEvent, render_projects_with};
use crate::settings::{SettingsEvent, render_settings_with};
use crate::stage::{
    StageEvent, StageEventHandler, StageOptions, compute_video_frame_size,
    render_stage_with_options,
};
use crate::state::{
    ActiveRender, AppScreen, AppState, CloseOverlay, DecisionKind, DrawerTab, GoProjects,
    GoSettings, GoStudioLibrary, GoStudioReferences, GoYourVideo, OpenPalette, OverlayState,
    ProjectMeta, SettingsSection, ShareLinkItem, StageMode, StartRender, StepBack, StepForward,
    StudioTab, ToggleDrawer, ToggleFollowAgent, TogglePlay, ToggleShortcuts, ToggleTheme,
    ToggleTimeline, UndoTurn, VoiceState,
};
use crate::statusbar::render_statusbar;
use crate::studio::{StudioEvent, render_studio_with};
use crate::theme::{Breakpoint, BundledFonts, Geometry, KinoTheme, ThemeMode};
use crate::timeline::render_timeline;
use crate::topbar::render_topbar_with_fullscreen;

actions!(kino_shell, [GoCrewOrAgents]);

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
    active_document: Option<Document>,
    preserve_explicit_layout: bool,
    auto_timeline_applied: bool,
    pending_stage_events: Arc<Mutex<Vec<StageEvent>>>,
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
            active_document: None,
            preserve_explicit_layout: false,
            auto_timeline_applied: false,
            pending_stage_events: Arc::new(Mutex::new(Vec::new())),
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

    /// Attaches a live `kino_schema::Document` and renders its current preview frame on GPU.
    pub fn set_active_document(&mut self, doc: Document) {
        let preview = render_document_preview_image(&doc, self.state.playhead_secs, 640, 360);
        self.active_document = Some(doc);
        if let Some(img) = preview {
            self.video_image = Some(img);
        }
    }

    /// Re-renders the active GPU preview frame at the current `playhead_secs` (or refreshes
    /// the deterministic synthetic preview when no live document is attached).
    pub fn refresh_preview_frame(&mut self) {
        if let Some(doc) = &self.active_document
            && let Some(img) =
                render_document_preview_image(doc, self.state.playhead_secs, 640, 360)
        {
            self.video_image = Some(img);
            return;
        }
        if self.state.stage_mode != StageMode::NewVideo {
            self.video_image = Some(build_synthetic_preview_image(&self.state, 640, 360));
        }
    }

    /// Returns the resolved `KinoTheme` for the current state.
    pub fn theme(&self) -> KinoTheme {
        KinoTheme::for_mode(
            self.state.settings.theme_mode,
            self.state.settings.reduce_transparency,
        )
    }

    fn drain_stage_events(&mut self) {
        let events: Vec<StageEvent> = if let Ok(mut queue) = self.pending_stage_events.lock() {
            queue.drain(..).collect()
        } else {
            Vec::new()
        };
        for event in events {
            self.handle_stage_event(event);
        }
    }

    fn handle_stage_event(&mut self, event: StageEvent) {
        match event {
            StageEvent::TogglePlay => {
                self.state.playing = !self.state.playing;
            }
            StageEvent::StepFrame(delta) => {
                let step = (delta as f64) / (self.state.project.fps.max(1) as f64);
                let max_t = self.state.project.duration_secs.max(0.0);
                self.state.playhead_secs = (self.state.playhead_secs + step).clamp(0.0, max_t);
                self.refresh_preview_frame();
            }
            StageEvent::Undo => {
                if self.state.voice.can_undo {
                    self.state.voice.inline_confirm_prompt = Some("Undo last edit?".to_string());
                }
            }
            StageEvent::ConfirmUndo => {
                self.state.voice.inline_confirm_prompt = None;
                self.state.status_flash = Some("Reverted the last edit.".to_string());
            }
            StageEvent::CancelUndo => {
                self.state.voice.inline_confirm_prompt = None;
            }
            StageEvent::CancelRender => {
                self.state.voice.active_render = None;
                self.state.status_flash = Some("Render canceled.".to_string());
            }
            StageEvent::AddFrameNote => {
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                self.state.chat_notes_only = true;
            }
            StageEvent::MarkGoodFrame => {
                self.state.status_flash = Some("Marked frame as good.".to_string());
            }
            StageEvent::ReturnToYourVideo => {
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::Live;
                self.refresh_preview_frame();
            }
            StageEvent::SubmitNewVideo => {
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
                self.refresh_preview_frame();
            }
            StageEvent::SelectStarter(starter) => {
                self.state.new_video_prompt = format!("Build a {starter} video: ");
            }
            StageEvent::CycleFormat => {
                self.state.new_video_format = match self.state.new_video_format.as_str() {
                    "16:9 1080p" => "9:16 Vertical".to_string(),
                    "9:16 Vertical" => "1:1 Square".to_string(),
                    _ => "16:9 1080p".to_string(),
                };
            }
            StageEvent::SelectDockLayout(dock) => {
                self.state.settings.dock_layout = dock;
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
            }
            StageEvent::ApproveDecision { .. } => {
                self.state.decision = None;
                self.state.stage_mode = StageMode::Live;
                self.state.status_flash = Some("Approved.".to_string());
                self.refresh_preview_frame();
            }
            StageEvent::RejectDecision => {
                self.state.decision = None;
                self.state.stage_mode = StageMode::Live;
                self.state.status_flash = Some("Sent feedback to Agent.".to_string());
                self.refresh_preview_frame();
            }
            StageEvent::ComparePick(which) => {
                self.state.decision = None;
                self.state.stage_mode = StageMode::Live;
                self.state.status_flash = Some(format!("Picked take {which}."));
                self.refresh_preview_frame();
            }
            StageEvent::CompareSame => {
                self.state.decision = None;
                self.state.stage_mode = StageMode::Live;
                self.state.status_flash = Some("Marked both takes equal.".to_string());
                self.refresh_preview_frame();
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
                if let Some(shot) = self.state.storyboard.get(idx) {
                    self.state.status_flash =
                        Some(format!("Opened note for shot {}: {}", shot.index, shot.title));
                }
            }
        }
    }

    fn handle_projects_event(&mut self, event: ProjectsEvent) {
        match event {
            ProjectsEvent::SetTrashTab(trashed) => {
                self.state.projects_trash_tab = trashed;
            }
            ProjectsEvent::NewVideo => {
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::NewVideo;
                self.state.drawer_open = false;
                self.state.timeline_open = false;
            }
            ProjectsEvent::OpenProject(id) => {
                if let Some(found) = self.state.projects.iter().find(|p| p.id == id).cloned() {
                    self.state.project = found;
                }
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::Live;
                self.refresh_preview_frame();
            }
            ProjectsEvent::DuplicateProject(id) => {
                if let Some(orig) = self.state.projects.iter().find(|p| p.id == id).cloned() {
                    let copy = ProjectMeta {
                        id: format!("{}-copy", orig.id),
                        title: format!("{} copy", orig.title),
                        updated_label: "Just now".to_string(),
                        trashed: false,
                        ..orig
                    };
                    self.state.projects.push(copy);
                    self.state.status_flash = Some("Duplicated project.".to_string());
                }
            }
            ProjectsEvent::TrashProject(id) => {
                if let Some(proj) = self.state.projects.iter_mut().find(|p| p.id == id) {
                    proj.trashed = true;
                    self.state.status_flash = Some("Moved project to Trash.".to_string());
                }
            }
            ProjectsEvent::RestoreProject(id) => {
                if let Some(proj) = self.state.projects.iter_mut().find(|p| p.id == id) {
                    proj.trashed = false;
                    self.state.status_flash = Some("Restored project.".to_string());
                }
            }
            ProjectsEvent::DeleteProjectForever(id) => {
                self.state.projects.retain(|p| p.id != id);
                self.state.status_flash = Some("Deleted project.".to_string());
            }
        }
    }

    fn handle_studio_event(&mut self, event: StudioEvent) {
        match event {
            StudioEvent::SelectTab(tab) => {
                self.state.screen = AppScreen::Studio(tab);
            }
            StudioEvent::ClearQuery => {
                self.state.studio_query.clear();
            }
            StudioEvent::AskForLibraryItem { starter_prompt, .. } => {
                self.state.new_video_prompt = starter_prompt;
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
            }
            StudioEvent::PreviewReference(id) => {
                if let Some(item) = self.state.studio_references.iter().find(|r| r.id == id) {
                    self.state.status_flash = Some(format!("Previewing {}.", item.title));
                }
            }
            StudioEvent::UseReference(id) => {
                if let Some(item) = self.state.studio_references.iter().find(|r| r.id == id) {
                    self.state.status_flash = Some(format!("Attached {} to project.", item.title));
                    self.state.screen = AppScreen::YourVideo;
                }
            }
        }
    }

    fn handle_settings_event(&mut self, event: SettingsEvent) {
        match event {
            SettingsEvent::SelectSection(sec) => {
                self.state.screen = AppScreen::Settings(sec);
            }
            SettingsEvent::SetThemeMode(mode) => {
                self.state.settings.theme_mode = mode;
            }
            SettingsEvent::SelectStageTheme(id) => {
                self.state.settings.stage_theme_id = id;
            }
            SettingsEvent::SelectDockLayout(dock) => {
                self.state.settings.dock_layout = dock;
            }
            SettingsEvent::SetScrimPct(pct) => {
                self.state.settings.scrim_pct = pct.min(70);
            }
            SettingsEvent::ToggleReduceMotion => {
                self.state.settings.reduce_motion = !self.state.settings.reduce_motion;
            }
            SettingsEvent::ToggleReduceTransparency => {
                self.state.settings.reduce_transparency = !self.state.settings.reduce_transparency;
            }
            SettingsEvent::SelectAgentApp(app) => {
                self.state.settings.selected_agent_app = app;
            }
            SettingsEvent::CopyExternalAgentConfig => {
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
                let path = std::path::Path::new(&self.state.settings.storage_path);
                let _ = kino_platform::reveal_in_finder(path);
                self.state.status_flash = Some("Opened storage folder in Finder.".to_string());
            }
            SettingsEvent::ClearCaches => {
                self.state.status_flash = Some("Cleared preview caches.".to_string());
            }
            SettingsEvent::ToggleAutoCheckUpdates => {
                self.state.settings.auto_check_updates = !self.state.settings.auto_check_updates;
            }
            SettingsEvent::CheckForUpdates => {
                self.state.status_flash = Some("Checking for updates...".to_string());
            }
            SettingsEvent::DownloadUpdate => {
                self.state.status_flash = Some("Downloading update...".to_string());
            }
            SettingsEvent::RestartToUpdate => {
                self.state.status_flash = Some("Ready to restart and install update.".to_string());
            }
            SettingsEvent::OpenStudio => {
                self.state.screen = AppScreen::Studio(StudioTab::Library);
            }
            SettingsEvent::OpenShortcuts => {
                self.state.overlay = OverlayState::Shortcuts;
            }
        }
    }

    fn handle_overlay_event(&mut self, event: OverlayEvent) {
        match event {
            OverlayEvent::Close => {
                self.state.overlay = OverlayState::None;
            }
            OverlayEvent::RunCommand(cmd_id) => {
                self.state.overlay = OverlayState::None;
                self.run_palette_command(&cmd_id);
            }
            OverlayEvent::CreateShareLink { role } => {
                let next_idx = self.state.settings.share_links.len() + 1;
                self.state.settings.share_links.push(ShareLinkItem {
                    id: format!("share-{next_idx}"),
                    label: format!("Review link {next_idx}"),
                    role_label: role,
                    url: format!("http://127.0.0.1:4317/s/review-{next_idx}"),
                });
                self.state.status_flash = Some("Created and copied share link.".to_string());
            }
            OverlayEvent::CopyShareLink(_) => {
                self.state.status_flash = Some("Copied share link.".to_string());
            }
            OverlayEvent::RevokeShareLink(id) => {
                self.state.settings.share_links.retain(|s| s.id != id);
                self.state.status_flash = Some("Revoked share link.".to_string());
            }
            OverlayEvent::SwitchProject(id) => {
                self.state.overlay = OverlayState::None;
                self.handle_projects_event(ProjectsEvent::OpenProject(id));
            }
            OverlayEvent::NewVideo => {
                self.state.overlay = OverlayState::None;
                self.handle_projects_event(ProjectsEvent::NewVideo);
            }
            OverlayEvent::AllProjects => {
                self.state.overlay = OverlayState::None;
                self.state.screen = AppScreen::Projects;
            }
            OverlayEvent::OpenStudio => {
                self.state.overlay = OverlayState::None;
                self.state.screen = AppScreen::Studio(StudioTab::Library);
            }
            OverlayEvent::StartExport(format_label) => {
                self.state.overlay = OverlayState::None;
                self.state.voice.active_render = Some(ActiveRender {
                    format_label,
                    progress_pct: 12,
                    eta_label: "14s".to_string(),
                });
            }
            OverlayEvent::ConfirmAction(action_id) => {
                self.state.overlay = OverlayState::None;
                self.state.status_flash = Some(format!("Confirmed {action_id}."));
            }
        }
    }

    fn run_palette_command(&mut self, cmd_id: &str) {
        match cmd_id {
            "theme" => {
                self.state.settings.theme_mode = self.state.settings.theme_mode.toggle();
            }
            "dark" => self.state.settings.theme_mode = ThemeMode::Dark,
            "light" => self.state.settings.theme_mode = ThemeMode::Light,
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
            }
            "notes" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                self.state.chat_notes_only = true;
            }
            "activity" | "agent" | "log" | "seen" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Activity;
            }
            "transcript" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Activity;
                self.state.activity_raw_calls = !self.state.activity_raw_calls;
            }
            "project" | "brief" | "session" | "checks" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Project;
            }
            "projects" => self.state.screen = AppScreen::Projects,
            "settings" => self.state.screen = AppScreen::Settings(SettingsSection::Appearance),
            "library" => self.state.screen = AppScreen::Studio(StudioTab::Library),
            "inspire" | "references" => self.state.screen = AppScreen::Studio(StudioTab::References),
            "crew" => self.go_crew_or_agents(),
            "board" | "storyboard" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::Storyboard;
            }
            "try" | "variants" | "picks" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::Decision(DecisionKind::TrySketch);
            }
            "render" | "export" => {
                self.state.voice.active_render = Some(ActiveRender {
                    format_label: self.state.settings.export_preset.clone(),
                    progress_pct: 10,
                    eta_label: "16s".to_string(),
                });
            }
            "cancel" => self.state.voice.active_render = None,
            "hold" => self.state.held = !self.state.held,
            "release" => self.state.held = false,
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
        self.state.playing = !self.state.playing;
        cx.notify();
    }

    fn on_step_back(&mut self, _: &StepBack, _: &mut Window, cx: &mut Context<Self>) {
        self.handle_stage_event(StageEvent::StepFrame(-1));
        cx.notify();
    }

    fn on_step_forward(&mut self, _: &StepForward, _: &mut Window, cx: &mut Context<Self>) {
        self.handle_stage_event(StageEvent::StepFrame(1));
        cx.notify();
    }

    fn on_undo_turn(&mut self, _: &UndoTurn, _: &mut Window, cx: &mut Context<Self>) {
        self.handle_stage_event(StageEvent::Undo);
        cx.notify();
    }

    fn on_start_render(&mut self, _: &StartRender, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.voice.active_render.is_some() {
            self.state.voice.active_render = None;
        } else {
            self.state.voice.active_render = Some(ActiveRender {
                format_label: self.state.settings.export_preset.clone(),
                progress_pct: 18,
                eta_label: "12s".to_string(),
            });
        }
        cx.notify();
    }

    fn on_open_palette(&mut self, _: &OpenPalette, _: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.state.overlay, OverlayState::Palette { .. }) {
            self.state.overlay = OverlayState::None;
        } else {
            self.state.overlay = OverlayState::Palette {
                query: String::new(),
            };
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
        cx.notify();
    }

    fn on_go_crew_or_agents(&mut self, _: &GoCrewOrAgents, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.go_crew_or_agents();
        cx.notify();
    }

    fn on_go_projects(&mut self, _: &GoProjects, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Projects;
        cx.notify();
    }

    fn on_go_studio_library(&mut self, _: &GoStudioLibrary, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Studio(StudioTab::Library);
        cx.notify();
    }

    fn on_go_studio_refs(&mut self, _: &GoStudioReferences, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Studio(StudioTab::References);
        cx.notify();
    }

    fn on_go_settings(&mut self, _: &GoSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Settings(SettingsSection::Appearance);
        cx.notify();
    }

    fn on_close_overlay(&mut self, _: &CloseOverlay, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.overlay != OverlayState::None {
            self.state.overlay = OverlayState::None;
            cx.notify();
        }
    }

    fn stage_event_handler(&self) -> StageEventHandler {
        let queue = Arc::clone(&self.pending_stage_events);
        Arc::new(move |event| {
            if let Ok(mut guard) = queue.lock() {
                guard.push(event);
            }
        })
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
                            view.handle_projects_event(event);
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
                            view.handle_studio_event(event);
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
                            view.handle_settings_event(event);
                            cx.notify();
                        });
                    },
                )
                .into_any_element()
            }
            AppScreen::YourVideo => {
                if self.state.stage_mode == StageMode::NewVideo {
                    return render_stage_with_options(
                        &self.state,
                        theme,
                        &self.fonts,
                        viewport_w,
                        body_h,
                        None,
                        StageOptions {
                            window_w: viewport_w,
                            compact_under_stage: false,
                            show_safe_area: false,
                            show_grid: false,
                            show_bounds: false,
                            ambient_surface: None,
                            on_event: Some(self.stage_event_handler()),
                        },
                    );
                }

                match Geometry::breakpoint_for_width(viewport_w) {
                    Breakpoint::Wide => self.render_wide_stage(theme, viewport_w, viewport_h, body_h),
                    Breakpoint::Medium => {
                        self.render_medium_stage(theme, viewport_w, viewport_h, body_h)
                    }
                    Breakpoint::Narrow => {
                        self.render_narrow_stage(theme, viewport_w, viewport_h, body_h)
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
        let timeline_el = render_timeline(
            &self.state,
            theme,
            &self.fonts,
            left_col_w,
            viewport_w,
            viewport_h,
        );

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
            let drawer_el = render_drawer(&self.state, theme, &self.fonts, drawer_w);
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
        let timeline_el = render_timeline(
            &self.state,
            theme,
            &self.fonts,
            col_w,
            viewport_w,
            viewport_h,
        );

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
            col = col.child(
                div()
                    .w(px(col_w))
                    .h(px(drawer_h))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(render_drawer(&self.state, theme, &self.fonts, col_w)),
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
        let timeline_el = render_timeline(
            &self.state,
            theme,
            &self.fonts,
            col_w,
            viewport_w,
            viewport_h,
        );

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
            scroll_body = scroll_body.child(
                div()
                    .w(px(col_w))
                    .h(px(320.0))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(render_drawer(&self.state, theme, &self.fonts, col_w)),
            );
        }

        scroll_body.into_any_element()
    }
}

const SHOT_STRIP_TOTAL_H: f32 = 50.0;

impl Focusable for KinoWorkspaceView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for KinoWorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_stage_events();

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

        let topbar = render_topbar_with_fullscreen(
            &self.state,
            &theme,
            &self.fonts,
            viewport_w,
            self.fullscreen,
        );
        let body = self.render_body(&theme, viewport_w, viewport_h, body_h, cx);
        let statusbar = if is_new_video {
            None
        } else {
            Some(render_statusbar(&self.state, &theme, &self.fonts, viewport_w))
        };

        let entity = cx.entity().clone();
        let overlay = render_overlay_with(
            &self.state,
            &theme,
            &self.fonts,
            viewport_w,
            viewport_h,
            move |event, _window, cx| {
                entity.update(cx, |view, cx| {
                    view.handle_overlay_event(event);
                    cx.notify();
                });
            },
        );

        let mut root = div()
            .id("kino-workspace-root")
            .key_context("KinoWorkspace")
            .track_focus(&self.focus_handle)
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

/// Renders a real GPU preview frame from a live `kino_schema::Document` via `GpuCompositor`.
pub fn render_document_preview_image(
    doc: &Document,
    time_secs: f64,
    width: u32,
    height: u32,
) -> Option<Arc<RenderImage>> {
    let scene_id = doc.scenes.first()?.id.as_str();
    let mut compositor = GpuCompositor::new().ok()?;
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
}
