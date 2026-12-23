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

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, ClipboardItem, Context, ExternalPaths, FocusHandle, Focusable, KeyBinding,
    KeyDownEvent, PathPromptOptions, Render, RenderImage, ScrollHandle, Task, Window, actions, div,
    prelude::*, px,
};
use image::{Frame, RgbaImage};
use kino_agent::AgentService;
use kino_platform::{AmbientLoopPlayer, VideoSurfaceProvider};
use kino_schema::{ApprovalMode, Document};
use kino_store::MediaLibrary;
use smallvec::smallvec;
use tokio::sync::mpsc;

use crate::drawer::DrawerEvent;
use crate::input::{ActiveTextField, TextKeyOutcome, apply_key_down};
use crate::live_bridge::{FilesFor, LiveDesktopBridge, LiveEvent, UiCommand, note_with_files};
use crate::motion::{AnimatedFloat, MotionSpec, SoftValue, SurfaceReveal, sample_overlay_motion};
use crate::new_video::{PromptFocusHandler, locate_stage_theme_loop_path};
use crate::overlays::{OverlayEvent, filter_palette_commands, render_overlay_moving};
use crate::projects::{ProjectsEvent, render_projects_with_focus};
use crate::settings::{SettingsEvent, render_settings_with};
use crate::stage::{StageEvent, StageEventHandler};
use crate::stage_frames::{FrameAsk, StageFrame, StagePainter, ask_size};
use crate::stage_sound::{SoundClock, StageSound};
use crate::state::{
    AboutKino, CloseWindow, HideApp, HideOtherApps, MinimizeWindow, OpenProjectPage,
    OpenReleaseNotes, RedoTurn, ShowAllApps, ToggleFullScreen, ZoomWindow,
};
use crate::state::{
    ActiveRender, AppScreen, AppState, ChatMessage, CheckForUpdates, CloseOverlay, CopyText,
    CutText, DecisionKind, DrawerTab, GoProjects, GoSettings, GoYourVideo, NewVideoPopover,
    OpenLicenses, OpenPalette, OpenPermissions, OpenTools, OverlayState, PasteText, ReactionKind,
    ReactionMark, SelectAll, SettingsSection, StageBackgroundMode, StageMode, StageMotionMode,
    StartRender, StepBack, StepForward, ToggleDrawer, ToggleFollowAgent, TogglePlay,
    ToggleShortcuts, ToggleTheme, ToggleTimeline, UndoTurn, VoiceState, format_moment,
};
use crate::statusbar::{render_crash_notice, render_status_toast_in};
use crate::theme::{Breakpoint, BundledFonts, Geometry, KinoTheme, ThemeMode, ThemePreference};
use crate::timeline::{
    ClipDragKind, TimelineClipDrag, TimelineContextMenu, TimelineEvent, TimelineMarqueeDrag,
    TimelineMarqueeRect, timeline_items_in_marquee,
};
use crate::tool_browser::{
    CLIP_REST, CLIP_STEP, ToolClip, browser_columns, find_tool, matching_tools, message_with_tools,
    move_cursor,
};
use crate::topbar::{TopbarEvent, render_page_strip};

// Parts of this view, in flat files beside this one: `ui_rules` reads only the files right in
// `src/`, so a `shell/` folder would skip its rules.
#[path = "shell_choices.rs"]
mod choices;
#[path = "shell_film.rs"]
mod film;
#[path = "shell_home.rs"]
mod home;
#[path = "shell_layout.rs"]
mod layout;
#[path = "shell_light.rs"]
mod light;
#[path = "shell_pages.rs"]
mod pages;
#[path = "shell_paste.rs"]
mod paste;
#[path = "shell_side.rs"]
mod side;
#[path = "shell_slash.rs"]
mod slash;
#[path = "shell_timeline.rs"]
mod timeline;

pub use pages::HOME_PROMPT_PLACE;
use pages::{Opening, PageMove, page_key_of};
use timeline::SHOT_STRIP_TOTAL_H;

actions!(kino_shell, [GoCrewOrAgents]);

enum ShellSignal {
    Stage(StageEvent),
    FocusField(ActiveTextField),
    /// The mouse button came up. Sent on the same queue as the stage events, so it arrives
    /// after the click that the release produced.
    PressEnded,
}

/// How a note submitted from the chat composer should be delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChatSendIntent {
    /// Normal send when idle (falls back to queuing if a turn is already running).
    Normal,
    /// Queue to run automatically once the active agent turn finishes.
    Queue,
    /// Interrupt the active turn and immediately redirect the agent.
    Steer,
}

/// Which editor split edge is being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelResizeKind {
    DrawerWidth,
    TimelineHeight,
    StackedDrawerHeight,
}

/// Drag payload carried by GPUI's `on_drag` / `on_drag_move` while resizing a panel edge.
#[derive(Clone, Copy, Debug)]
pub struct PanelResizeDrag {
    pub kind: PanelResizeKind,
    pub start_pointer: f32,
    pub start_size: f32,
}

#[derive(Clone, Copy, Debug)]
struct ActiveResize {
    kind: PanelResizeKind,
    start_pointer: f32,
    start_size: f32,
}

#[derive(Clone, Debug)]
struct ActiveTimelineDrag {
    kind: ClipDragKind,
    start_pointer_x: f32,
    track_w: f32,
    view_dur: f64,
    delta_secs: f64,
    snap_time: Option<f64>,
    target_shot_index: Option<usize>,
}

#[derive(Clone, Debug)]
struct ActiveMarquee {
    start_x: f32,
    start_y: f32,
    cur_x: f32,
    cur_y: f32,
    additive: bool,
    base_layers: Vec<String>,
    base_shots: Vec<String>,
}

/// Registers all keyboard shortcuts for `KinoWorkspaceView` on the GPUI `App`.
/// Global `Cmd+*`, `F1..F4`, and `Escape` bindings attach to `None` so they stay active even
/// when a text field (`"KinoTextInput"`) is focused; single-character workspace shortcuts stay
/// scoped to `Some("KinoWorkspace")` so typing never triggers transport or toggles.
pub fn register_workspace_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-shift-t", ToggleTheme, None),
        KeyBinding::new("cmd-z", UndoTurn, None),
        KeyBinding::new("cmd-x", CutText, None),
        KeyBinding::new("cmd-c", CopyText, None),
        KeyBinding::new("cmd-v", PasteText, None),
        KeyBinding::new("cmd-a", SelectAll, None),
        KeyBinding::new("cmd-shift-z", RedoTurn, None),
        KeyBinding::new("cmd-h", HideApp, None),
        KeyBinding::new("cmd-alt-h", HideOtherApps, None),
        KeyBinding::new("cmd-m", MinimizeWindow, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
        KeyBinding::new("cmd-k", OpenPalette, None),
        KeyBinding::new("cmd-p", GoProjects, None),
        KeyBinding::new("cmd-,", GoSettings, None),
        KeyBinding::new("f1", GoYourVideo, None),
        KeyBinding::new("f2", GoCrewOrAgents, None),
        KeyBinding::new("f4", OpenTools, None),
        KeyBinding::new("escape", CloseOverlay, None),
        KeyBinding::new("3", ToggleTimeline, Some("KinoWorkspace")),
        KeyBinding::new("2", ToggleDrawer, Some("KinoWorkspace")),
        KeyBinding::new("f", ToggleFollowAgent, Some("KinoWorkspace")),
        KeyBinding::new("space", TogglePlay, Some("KinoWorkspace")),
        KeyBinding::new("left", StepBack, Some("KinoWorkspace")),
        KeyBinding::new(",", StepBack, Some("KinoWorkspace")),
        KeyBinding::new("right", StepForward, Some("KinoWorkspace")),
        KeyBinding::new(".", StepForward, Some("KinoWorkspace")),
        KeyBinding::new("u", UndoTurn, Some("KinoWorkspace")),
        KeyBinding::new("r", StartRender, Some("KinoWorkspace")),
        KeyBinding::new(":", OpenPalette, Some("KinoWorkspace")),
        KeyBinding::new("?", ToggleShortcuts, Some("KinoWorkspace")),
    ]);
}

/// Puts the launch theme back over a synced one while the window has saved no settings of its
/// own (`settings_rev` 0). After a save the saved theme is the one on screen, so it wins.
fn keep_launch_theme(state: &mut AppState, launch: Option<ThemeMode>, settings_rev: u64) {
    if let Some(mode) = launch.filter(|_| settings_rev == 0) {
        state.settings.theme_mode = mode;
        state.settings.theme_preference = match mode {
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        };
    }
}

/// How long the picture waits for the sound to start before it plays on without it.
const SOUND_START_SECS: f64 = 1.0;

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
    pub share_role_draft: String,
    pub shot_note_draft: String,
    pub pack_path_draft: String,
    pub browse_packs_open: bool,
    /// Whether Settings has asked which agents are connected yet, for its Agents tile.
    settings_asked_connections: bool,
    pub palette_selected_index: usize,
    pub timeline_zoom: f32,
    pub loop_playback: bool,
    pub compare_solo_audio: Option<u8>,
    pending_focus_window: bool,
    /// Gives the keyboard back to the window when the control that had it goes away.
    focus_lost: Option<gpui::Subscription>,
    /// The video whose agent was at work in the last frame, and what it said when it was done: a screen
    /// reader says that once.
    was_working: Option<String>,
    last_reply: Option<gpui::SharedString>,
    edition_click_streak: Vec<Instant>,
    konami_keys: Vec<String>,
    active_document: Option<Arc<Document>>,
    /// Counts the documents set so far, so a changed one is drawn and mixed again.
    document_count: u64,
    /// Draws the stage's frames (see `stage_frames`); `None` without an engine behind the window.
    painter: Option<StagePainter>,
    frame_task: Option<Task<()>>,
    /// The frame asked for last: document count, frame number, drawn size and fade.
    last_ask: Option<(u64, u64, (u32, u32))>,
    /// Pictures no longer shown, given back to the graphics chip with the next frame.
    retired_images: Vec<Arc<RenderImage>>,
    /// The soft light behind everything (see `shell_light.rs`).
    light: crate::light_field::LightField,
    /// Keeps the mood and the agent's controls steady between two steps of an agent.
    mood_hold: crate::light_field::MoodHold,
    mood_task: Option<Task<()>>,
    last_worked: Option<std::time::Instant>,
    /// The word playing over the stage, and the ones that played.
    stage_word: Option<(crate::lettering::Word, crate::lettering::Ink)>,
    words_said: crate::stage_word::WordsSaid,
    word_task: Option<Task<()>>,
    /// How far the page of a narrow window is scrolled.
    narrow_scroll: ScrollHandle,
    /// Where the layout puts the stage's top left corner in the window, and where the picture
    /// sits inside the stage.
    stage_origin: (f32, f32),
    stage_frame_place: Rc<Cell<(f32, f32)>>,
    /// The size the stage last laid the picture out at, and the screen's pixels per point.
    stage_frame_size: Rc<Cell<(f32, f32)>>,
    stage_scale: f32,
    /// Plays the video's sound; `None` in headless runs.
    sound: Option<StageSound>,
    sound_document: u64,
    /// Seconds the picture has waited for the sound to start.
    sound_wait: f64,
    live_bridge: Option<LiveDesktopBridge>,
    /// Played, skipped and replayed stretches for the agent (see `crate::viewing_log`).
    viewing: crate::viewing_log::ViewingLog,
    /// The delayed send of the viewing log, when one waits its turn.
    viewing_task: Option<Task<()>>,
    window_active: bool,
    live_ambient_enabled: bool,
    ambient_player: Option<AmbientLoopPlayer>,
    ambient_theme_id: Option<String>,
    playback_task: Option<Task<()>>,
    /// Steps the working meter in Director notes (see `sync_meter_ticker`).
    meter_task: Option<Task<()>>,
    /// Counts the top bar's recording time once a second while a recording runs.
    rec_task: Option<Task<()>>,
    meter_live: bool,
    /// A video picture is being made for the videos list (one at a time).
    poster_job_running: bool,
    /// The waveform peaks of the timeline's sound clips' files (32 files, oldest out).
    sound_peaks: crate::sound_waves::PeaksCache,
    /// Counts the peaks answers, so the clips' waves are made again when one lands.
    sound_peaks_answers: u64,
    /// One file's peaks are being read or made (one at a time).
    sound_peaks_job: bool,
    /// The document, scene and answers count the waves were made for.
    sound_waves_key: (u64, usize, u64),
    ambient_task: Option<Task<()>>,
    bridge_task: Option<Task<()>>,
    /// Counts this window's settings changes. A sync that includes an older save than this does
    /// not replace the settings on screen (`apply_keeping_newer_settings`).
    settings_rev: Cell<u64>,
    /// The theme asked for at launch (`--theme`): it stays over the saved one until this window
    /// saves settings of its own (`keep_launch_theme`).
    launch_theme: Option<ThemeMode>,
    /// Saves a slider's value shortly after its last move, instead of once per move.
    settings_save_task: Option<Task<()>>,
    /// Active panel-edge drag, if any (cleared on mouse-up, overlay open, or window blur).
    active_resize: Option<ActiveResize>,
    /// True once the user explicitly selects a clip or shot on the timeline.
    timeline_selection_active: bool,
    /// Active timeline clip/shot move, trim, or reorder drag.
    timeline_drag: Option<ActiveTimelineDrag>,
    /// Active marquee highlight box drag over empty timeline track space.
    timeline_marquee: Option<ActiveMarquee>,
    /// Open right-click context menu on the timeline.
    timeline_context_menu: Option<TimelineContextMenu>,
    /// Anchor layer ID for Shift+click range selection.
    selection_anchor_layer: Option<String>,
    /// Anchor shot index for Shift+click range selection.
    selection_anchor_shot: Option<usize>,
    /// Debounced save timer for `state.panel_sizes`.
    panel_save_task: Option<Task<()>>,
    /// Last rendered open-timeline width for exact label-column drag clamping.
    /// Where everything in the timeline is while it moves.
    timeline_glide: crate::timeline_glide::TimelineGlide,
    _signal_task: Task<()>,
    signal_tx: mpsc::UnboundedSender<ShellSignal>,
    preserve_explicit_layout: bool,
    auto_timeline_applied: bool,
    timeline_user_toggled: bool,
    last_play_action_at: Option<Instant>,
    last_step_action_at: Option<Instant>,
    last_undo_action_at: Option<Instant>,
    /// The page on screen, and whether it is Home: a question or a chosen view on the stage
    /// is not another page.
    last_page_key: (AppScreen, bool),
    last_subview_key: (DrawerTab, crate::state::ProjectsFilter, bool),
    /// What the window showed last, compared while motion is reduced (see `shell_pages.rs`).
    last_look: Option<pages::Look>,
    last_drawer_state: (bool, bool),
    /// Text and first-shown time of the status toast on screen, if any.
    toast_shown: Option<(String, Instant)>,
    /// Stage bounds `(left, right, bottom)` for the status toast so it floats above the timeline
    /// and centers over the stage column instead of covering timeline tracks.
    toast_stage_box: Option<(f32, f32, f32)>,
    last_timeline_open: bool,
    /// How much of the timeline shows (0 to 1): none while the open video has nothing built yet.
    timeline_shown_anim: AnimatedFloat,
    /// The video `timeline_shown_anim` was last set for: a different video snaps, no glide.
    timeline_shown_for: String,
    last_overlay: OverlayState,
    /// The old theme's last frame while the new theme opens or closes as a circle.
    theme_wipe: Option<ThemeWipe>,
    /// True when the last rendered frame still had a theme wipe overlay painted into it.
    last_frame_had_theme_wipe: bool,
    drawer_reveal: SurfaceReveal,
    drawer_width_anim: AnimatedFloat,
    timeline_height_anim: AnimatedFloat,
    /// The zoom the timeline is drawn at. It glides to `timeline_zoom`, so a zoom is not a jump.
    timeline_zoom_anim: AnimatedFloat,
    /// How far the film has grown over the timeline and the side panel: 0 = in its place, 1 = over
    /// the whole window.
    stage_max_anim: SoftValue,
    film: film::FilmView,
    /// The versions the agent asks the person to pick from (see `shell_choices.rs`).
    choices: choices::ChoiceView,
    /// How much of the page is there: it leaves while the recorder's page stands in its place.
    recorder_behind: AnimatedFloat,
    /// "Stop and use it" was clicked: the recording goes into the prompt once it is saved.
    use_recording: bool,
    /// What the Mac said about "Reduce transparency" when the window came to the front last.
    mac_reduce_transparency: Option<bool>,
    /// How far Home is on its way to the row of projects and to the tools page (0 to 1).
    home_line: SoftValue,
    home_tools: SoftValue,
    /// The project pictures of Home.
    home_shelf: crate::home_shelf::HomeShelf,
    /// A picked tool's chip on its way into the prompt box.
    chip_flight: Option<crate::home_tools::ChipFlight>,
    /// Redraws Home for the drift of its pictures while nothing else does.
    drift_live: bool,
    drift_task: Option<Task<()>>,
    /// The move from one page to another, while it runs (see `shell_pages.rs`).
    page_move: Option<PageMove>,
    /// What opened a video, set by the click and used on the next frame.
    page_opening: Option<Opening>,
    /// Where the last frame drew the stage's picture, if it did.
    stage_film: Option<pages::StageFilm>,
    /// The last export asked for (label, format, quality), to try the same again.
    last_export: Option<(String, String, String)>,
    redo_popover_anim: AnimatedFloat,
    new_video_popover_anim: AnimatedFloat,
    last_new_video_popover: NewVideoPopover,
    overlay_enter_at: Option<Instant>,
    /// True for the frame that first shows a menu or dialog. Its animation clock restarts on
    /// the next frame, so a slow first frame cannot swallow the opening motion.
    overlay_enter_fresh: bool,
    /// The menu or dialog that was open when the mouse button went down. A menu closes on
    /// that press (click outside), so its own top bar button reads this to know the click
    /// means "close", not "open again".
    overlay_at_press: Option<OverlayState>,
    /// The same, for the Home screen's small menus (frame size, frame rate, agent).
    new_video_popover_at_press: Option<NewVideoPopover>,
    /// Waits out the pointer's rest on an agent menu row before its models show; replaced (and so
    /// cancelled) when the pointer moves to another row.
    agent_hover_task: Option<Task<()>>,
    closing_overlay: Option<(OverlayState, Instant)>,
    /// The tool browser was open when the mouse button went down (see `overlay_at_press`).
    tools_open_at_press: Option<bool>,
    /// The lit row in the list of commands behind "/", and how far that list is scrolled.
    slash_cursor: crate::slash_menu::SlashCursor,
    slash_scroll: ScrollHandle,
    /// The card in the tool browser the arrow keys are on.
    tool_cursor: Option<usize>,
    tool_hovered: Option<&'static str>,
    tool_scroll: ScrollHandle,
    /// The clip playing in the tool browser; at most one is in memory.
    tool_clip: Option<ToolClip>,
    tool_clip_wanted: Option<&'static str>,
    /// Reads the wanted clip and redraws while it plays. Dropping it stops both.
    tool_clip_task: Option<Task<()>>,
    /// Timestamp of the last bare Escape on the video screen, for double-Esc Rewind.
    last_escape_at: Option<Instant>,
    /// Live 1-second macOS permission watcher; only runs while `OverlayState::Permissions` is open.
    permissions_watch_task: Option<Task<()>>,
    /// One-click Allow all autopilot task; cancelled automatically on Close/Skip/manual click.
    permissions_autopilot_task: Option<Task<()>>,
    /// Set by clicking "Next step" to advance past a System Settings wait step immediately.
    permissions_autopilot_skip: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// The note box after Reply on `words`: each line quoted with "> " (long words cut to about
/// 300 characters), a blank line, then whatever was already written.
fn reply_draft(words: &str, draft: &str) -> String {
    const MAX: usize = 300;
    let words = words.trim();
    let mut cut: String = words.chars().take(MAX).collect();
    if cut.len() < words.len() {
        cut = format!("{}...", cut.trim_end());
    }
    let quote: Vec<String> = cut.lines().map(|line| format!("> {line}")).collect();
    let rest = draft.trim_start();
    format!("{}\n\n{rest}", quote.join("\n"))
}

impl KinoWorkspaceView {
    /// Creates a new workspace view for live desktop execution or headless snapshots.
    pub fn new(
        state: AppState,
        fonts: BundledFonts,
        agent_service: Option<Arc<AgentService>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (signal_tx, mut signal_rx) = mpsc::unbounded_channel::<ShellSignal>();
        let signal_task = cx.spawn(async move |weak, cx| {
            while let Some(signal) = signal_rx.recv().await {
                let alive = weak
                    .update(cx, |this, cx| {
                        match signal {
                            ShellSignal::Stage(event) => this.handle_stage_event(event, cx),
                            ShellSignal::FocusField(field) => {
                                this.active_field = field;
                                if field.is_active() {
                                    this.pending_focus_window = true;
                                }
                            }
                            ShellSignal::PressEnded => this.new_video_popover_at_press = None,
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        let initial_page_key = page_key_of(&state);
        let initial_subview_key = (
            state.drawer_tab,
            state.projects_filter,
            state.projects_trash_tab,
        );
        let initial_drawer_state = (
            state.drawer_open,
            state.drawer_idle_rail && !state.drawer_pinned,
        );
        let initial_timeline_open = state.timeline_open;
        let initial_timeline_shown = if state.timeline_ready() { 1.0 } else { 0.0 };
        let initial_timeline_shown_for = state.project.id.clone();
        let initial_overlay = state.overlay.clone();

        let initial_home_vault = state.home_vault_open;
        let initial_tools = state.tools_open;
        let initial_redo_open = state.redo_popover_open;
        let film = film::FilmView::new(&state);
        let choices = choices::ChoiceView::new(state.picks_on_film());
        let initial_stage_max = if film::film_grown(&state) { 1.0 } else { 0.0 };
        let initial_new_video_popover = state.new_video_popover;

        Self {
            state,
            video_image: None,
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
            share_role_draft: "Watch".to_string(),
            shot_note_draft: String::new(),
            pack_path_draft: String::new(),
            browse_packs_open: false,
            settings_asked_connections: false,
            palette_selected_index: 0,
            timeline_zoom: 1.0,
            loop_playback: true,
            compare_solo_audio: None,
            // Shortcuts work from the first frame, before any click.
            pending_focus_window: true,
            focus_lost: None,
            was_working: None,
            last_reply: None,
            edition_click_streak: Vec::new(),
            konami_keys: Vec::new(),
            active_document: None,
            document_count: 0,
            painter: None,
            frame_task: None,
            last_ask: None,
            retired_images: Vec::new(),
            light: crate::light_field::LightField::new(),
            mood_hold: Default::default(),
            mood_task: None,
            last_worked: None,
            stage_word: None,
            words_said: Default::default(),
            word_task: None,
            narrow_scroll: ScrollHandle::new(),
            stage_origin: (0.0, 0.0),
            stage_frame_place: Rc::default(),
            stage_frame_size: Rc::default(),
            stage_scale: 1.0,
            sound: None,
            sound_document: 0,
            sound_wait: 0.0,
            live_bridge: None,
            viewing: crate::viewing_log::ViewingLog::default(),
            viewing_task: None,
            window_active: true,
            choices,
            live_ambient_enabled: false,
            ambient_player: None,
            ambient_theme_id: None,
            playback_task: None,
            poster_job_running: false,
            sound_peaks: Default::default(),
            sound_peaks_answers: 0,
            sound_peaks_job: false,
            sound_waves_key: (0, 0, 0),
            ambient_task: None,
            bridge_task: None,
            settings_rev: Cell::new(0),
            launch_theme: None,
            settings_save_task: None,
            active_resize: None,
            timeline_selection_active: false,
            timeline_drag: None,
            timeline_marquee: None,
            timeline_context_menu: None,
            selection_anchor_layer: None,
            selection_anchor_shot: None,
            panel_save_task: None,
            timeline_glide: Default::default(),
            _signal_task: signal_task,
            signal_tx,
            preserve_explicit_layout: false,
            auto_timeline_applied: false,
            timeline_user_toggled: false,
            last_play_action_at: None,
            last_step_action_at: None,
            last_undo_action_at: None,
            last_page_key: initial_page_key,
            last_subview_key: initial_subview_key,
            last_look: None,
            last_drawer_state: initial_drawer_state,
            toast_shown: None,
            toast_stage_box: None,
            last_timeline_open: initial_timeline_open,
            timeline_shown_anim: AnimatedFloat::settled(
                initial_timeline_shown,
                MotionSpec::PANEL_GLIDE,
            ),
            timeline_shown_for: initial_timeline_shown_for,
            last_overlay: initial_overlay,
            theme_wipe: None,
            last_frame_had_theme_wipe: false,
            drawer_reveal: SurfaceReveal::tab_switch(),
            drawer_width_anim: AnimatedFloat::settled(0.0, MotionSpec::PANEL_GLIDE),
            timeline_height_anim: AnimatedFloat::settled(
                SHOT_STRIP_TOTAL_H,
                MotionSpec::PANEL_GLIDE,
            ),
            timeline_zoom_anim: AnimatedFloat::settled(1.0, MotionSpec::PANEL_GLIDE),
            stage_max_anim: SoftValue::new(initial_stage_max, film::GROW),
            film,
            mac_reduce_transparency: None,
            recorder_behind: AnimatedFloat::settled(1.0, MotionSpec::OVERLAY_ENTER),
            use_recording: false,
            home_line: SoftValue::new(
                if initial_home_vault { 1.0 } else { 0.0 },
                MotionSpec::TRAVEL,
            ),
            home_tools: SoftValue::new(if initial_tools { 1.0 } else { 0.0 }, MotionSpec::TRAVEL),
            home_shelf: crate::home_shelf::HomeShelf::new(),
            chip_flight: None,
            drift_live: false,
            drift_task: None,
            page_move: None,
            page_opening: None,
            stage_film: None,
            last_export: None,
            redo_popover_anim: AnimatedFloat::settled(
                if initial_redo_open { 1.0 } else { 0.0 },
                MotionSpec::POPOVER_ENTER,
            ),
            new_video_popover_anim: AnimatedFloat::settled(
                if initial_new_video_popover != NewVideoPopover::None {
                    1.0
                } else {
                    0.0
                },
                MotionSpec::POPOVER_ENTER,
            ),
            last_new_video_popover: initial_new_video_popover,
            overlay_enter_at: None,
            overlay_enter_fresh: false,
            meter_task: None,
            rec_task: None,
            meter_live: false,
            overlay_at_press: None,
            new_video_popover_at_press: None,
            agent_hover_task: None,
            closing_overlay: None,
            tools_open_at_press: None,
            slash_cursor: Default::default(),
            slash_scroll: ScrollHandle::new(),
            tool_cursor: None,
            tool_hovered: None,
            tool_scroll: ScrollHandle::new(),
            tool_clip: None,
            tool_clip_wanted: None,
            tool_clip_task: None,
            last_escape_at: None,
            permissions_watch_task: None,
            permissions_autopilot_task: None,
            permissions_autopilot_skip: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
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

    /// Shows `mode` now and keeps it over the saved theme the engine syncs, until this window
    /// saves settings of its own (a launch with `--theme`, and every `--snapshot` run).
    pub fn keep_theme(&mut self, mode: ThemeMode) {
        self.launch_theme = Some(mode);
        keep_launch_theme(&mut self.state, self.launch_theme, 0);
    }

    /// Snapshot runs only: shows another whole state in this window, as if the session had got
    /// there, so the change moves the way it does live. The theme and Reduce Motion stay.
    pub(crate) fn swap_state(&mut self, mut state: AppState, cx: &mut Context<Self>) {
        let now = &self.state.settings;
        state.settings.theme_mode = now.theme_mode;
        state.settings.theme_preference = now.theme_preference;
        state.settings.reduce_motion = now.reduce_motion;
        let on_home = |state: &AppState| state.stage_mode == StageMode::NewVideo;
        let prompt = self.state.new_video_prompt.trim();
        if on_home(&self.state) && !on_home(&state) && !prompt.is_empty() {
            // A prompt typed on Home goes the way START sends it.
            self.page_opening = Some(Opening::New(prompt.to_string()));
        }
        self.state = state;
        self.sync_playback_loop(cx);
        cx.notify();
    }

    /// Snapshot runs only: the stage's picture (`None` takes it away).
    pub(crate) fn show_stage_image(&mut self, image: Option<Arc<RenderImage>>) {
        self.retired_images.extend(self.video_image.take());
        self.video_image = image;
    }

    /// Attaches the live Tokio `LiveDesktopBridge` and spawns a zero-poll event-driven GPUI
    /// wakeup task listening on `bridge.subscribe_wake()`.
    ///
    /// Also enables live zero-copy `AmbientLoopPlayer` backdrops when on `NewVideo` with
    /// Reduce Motion disabled (headless `--snapshot` runs never call this, keeping snapshots
    /// deterministic and fast on `poster.webp` + cached `hero.svg`).
    pub fn attach_live_bridge(&mut self, bridge: LiveDesktopBridge, cx: &mut Context<Self>) {
        self.live_bridge = Some(bridge.clone());
        self.settings_rev.set(0);
        self.start_stage((**bridge.service().media()).clone(), cx);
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

    /// True when kino's engine is not connected; it then tells the person so. Actions that
    /// only the engine can finish (make, change, export or delete a video) stop here instead
    /// of showing a result that never happened.
    fn engine_off(&mut self) -> bool {
        let off = self.live_bridge.is_none();
        if off {
            self.state.status_flash = Some(ENGINE_OFF_NOTICE.to_string());
        }
        off
    }

    /// Starts an export and shows its progress pill. Without the engine nothing would ever
    /// finish, so it says so instead of showing a pill that stays at 5%.
    fn begin_render(&mut self, label: String, format: String, quality: String) {
        self.begin_render_to(label, format, quality, None);
    }

    /// As `begin_render`, into the file `out` (without a format's ending) when one is given.
    fn begin_render_to(
        &mut self,
        label: String,
        format: String,
        quality: String,
        out: Option<String>,
    ) {
        if self.engine_off() {
            return;
        }
        self.state.voice.active_render = Some(ActiveRender {
            format_label: label,
            project_id: self.state.project.id.clone(),
            takes_stage: true,
            ..ActiveRender::default()
        });
        self.last_export = Some((
            self.state
                .voice
                .active_render
                .as_ref()
                .map(|render| render.format_label.clone())
                .unwrap_or_default(),
            format.clone(),
            quality.clone(),
        ));
        self.send_bridge_cmd(UiCommand::StartRender {
            format,
            quality,
            out,
        });
    }

    /// True when the video and its controls are showing. Keys that play, step, undo, export
    /// or mark the video only work then.
    fn video_on_screen(&self) -> bool {
        self.state.screen == AppScreen::YourVideo && self.state.stage_mode != StageMode::NewVideo
    }

    fn send_bridge_cmd(&self, cmd: UiCommand) {
        if let Some(bridge) = &self.live_bridge {
            bridge.send(cmd);
        }
    }

    fn send_appearance_sync(&self) {
        self.send_settings_sync();
    }

    fn send_settings_sync(&self) {
        let rev = self.settings_rev.get() + 1;
        self.settings_rev.set(rev);
        self.send_bridge_cmd(UiCommand::SaveSettings {
            settings: Box::new(self.state.settings.clone()),
            rev,
        });
    }

    /// Saves the settings once, shortly after the last call: for a value that changes on every
    /// pointer move (a slider). The screen already shows the new value.
    fn save_settings_soon(&mut self, cx: &mut Context<Self>) {
        self.settings_rev.set(self.settings_rev.get() + 1);
        self.settings_save_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = weak.update(cx, |this, _| {
                this.settings_save_task = None;
                this.send_settings_sync();
            });
        }));
    }

    /// Saves `state.panel_sizes` once, 200ms after the last drag move or reset.
    fn save_panel_sizes_soon(&mut self, cx: &mut Context<Self>) {
        self.panel_save_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = weak.update(cx, |this, _| {
                this.panel_save_task = None;
                this.send_bridge_cmd(UiCommand::SavePanelSizes(this.state.panel_sizes));
            });
        }));
    }

    fn reset_panel_size(&mut self, kind: PanelResizeKind, cx: &mut Context<Self>) {
        match kind {
            PanelResizeKind::DrawerWidth => self.state.panel_sizes.drawer_width = None,
            PanelResizeKind::TimelineHeight => self.state.panel_sizes.timeline_height = None,
            PanelResizeKind::StackedDrawerHeight => {
                self.state.panel_sizes.stacked_drawer_height = None;
            }
        }
        self.active_resize = None;
        self.save_panel_sizes_soon(cx);
    }

    fn set_new_video_popover(&mut self, pop: NewVideoPopover) {
        let open_now = self.state.new_video_popover;
        if pop != NewVideoPopover::None && open_now != NewVideoPopover::None && pop != open_now {
            // One menu replaces another: the new one opens from closed instead of popping in.
            self.new_video_popover_anim.snap(0.0);
        }
        if pop != NewVideoPopover::None {
            self.last_new_video_popover = pop;
        }
        self.state.new_video_popover = pop;
        self.new_video_popover_anim.animate_popover(
            pop != NewVideoPopover::None,
            crate::motion::now(),
            self.state.settings.reduce_motion,
        );
    }

    /// Puts this background on Home. While kino keeps one background, this becomes the kept one:
    /// otherwise the next settings sync would put the old one back.
    fn show_background(&mut self, id: String) {
        let settings = &mut self.state.settings;
        if settings.stage_mode == StageBackgroundMode::Pinned {
            settings.pinned_stage_id = id.clone();
        }
        settings.stage_theme_id = id;
    }

    fn unlock_stage_edition(&mut self, id: &str, banner_msg: &str, cx: &mut Context<Self>) {
        if !self.state.settings.easter_eggs {
            return;
        }
        if !self.state.settings.unlocked_stages.iter().any(|u| u == id) {
            self.state.settings.unlocked_stages.push(id.to_string());
        }
        self.show_background(id.to_string());
        self.state.stage_unlock_banner = Some(banner_msg.to_string());
        self.send_settings_sync();
        self.sync_ambient_player(cx);
    }

    fn open_native_attach_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach footage or files to your video".into()),
        });
        cx.spawn(async move |weak, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = weak.update(cx, |this, cx| {
                    for p in paths {
                        let s = p.display().to_string();
                        if !this.state.new_video_attachments.contains(&s) {
                            this.state.new_video_attachments.push(s);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn add_files(&mut self, paths: Vec<PathBuf>, wanted: FilesFor) {
        if let Some(bridge) = &self.live_bridge {
            bridge.import_files(paths, wanted);
            self.state.status_flash = Some("Adding files.".to_string());
        }
    }

    /// Shows the newest finished render in Finder (the top bar's and the stage's render links).
    fn reveal_newest_render(&mut self) {
        let Some(path) = self
            .state
            .renders
            .iter()
            .find(|render| render.succeeded && !render.output_path.is_empty())
            .map(|render| render.output_path.clone())
        else {
            self.state.status_flash = Some("No finished render yet.".to_string());
            return;
        };
        if self.live_bridge.is_some() {
            self.send_bridge_cmd(UiCommand::RevealInFinder { path });
        } else {
            let _ = kino_platform::reveal_in_finder(std::path::Path::new(&path));
        }
        self.state.status_flash = Some("Opened render in Finder.".to_string());
    }

    fn open_native_project_files_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add footage, audio, or assets to this video".into()),
        });
        cx.spawn(async move |weak, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && !paths.is_empty()
            {
                let _ = weak.update(cx, |this, cx| {
                    this.add_files(paths, FilesFor::Media);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn open_native_pack_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a Home background folder containing manifest.json".into()),
        });
        cx.spawn(async move |weak, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = weak.update(cx, |this, cx| {
                    let path_str = folder.display().to_string();
                    this.pack_path_draft = path_str.clone();
                    this.send_bridge_cmd(UiCommand::InstallStageThemeFolder { path: path_str });
                    this.state.status_flash = Some("Installing background pack...".to_string());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Answers the question on the stage and leaves it. The answer names that question, so one
    /// that was answered or replaced meanwhile is refused instead of landing on another. The
    /// fields mean what they mean in `UiCommand::AnswerDecision`; `flash` shows only when there
    /// was a question to answer.
    fn answer_open_decision(
        &mut self,
        choice_index: Option<usize>,
        approved: Option<bool>,
        note: Option<String>,
        flash: String,
    ) {
        self.send_answer(choice_index, approved, false, note, flash);
    }

    /// `answer_open_decision`, where `always` also allows every later approval of this kind.
    fn send_answer(
        &mut self,
        choice_index: Option<usize>,
        approved: Option<bool>,
        always: bool,
        note: Option<String>,
        flash: String,
    ) {
        self.state.stage_mode = StageMode::Live;
        if let Some(decision) = self.state.decision.take() {
            self.state.status_flash = Some(flash);
            self.send_bridge_cmd(UiCommand::AnswerDecision {
                target: decision.target,
                kind: decision.kind,
                choice_index,
                approved,
                always,
                note,
            });
        }
    }

    /// Opens a project the person asked for outside the window (a notification).
    pub fn open_project_by_id(&mut self, project_id: String, cx: &mut Context<Self>) {
        if self.state.project.id == project_id
            && self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode != StageMode::NewVideo
        {
            return;
        }
        self.handle_projects_event(ProjectsEvent::OpenProject(project_id), cx);
        cx.notify();
    }

    /// Opens the macOS permissions flow on launch when core permissions are missing and the user
    /// has not previously dismissed it.
    pub fn open_permissions_if_needed(&mut self, cx: &mut Context<Self>) {
        if !cfg!(target_os = "macos") || kino_platform::is_outside_blocked() {
            return;
        }
        self.refresh_permissions();
        if !self.state.permissions_prompt_dismissed
            && self.state.permissions.has_missing_core()
            && self.state.overlay == OverlayState::None
        {
            self.open_permissions(cx);
        }
    }

    /// Opens the macOS permissions sheet and starts live detection while it is visible.
    pub fn open_permissions(&mut self, cx: &mut Context<Self>) {
        self.refresh_permissions();
        self.state.overlay = OverlayState::Permissions;
        self.start_permissions_watcher(cx);
        cx.notify();
    }

    fn refresh_permissions(&mut self) -> bool {
        if !cfg!(target_os = "macos") || kino_platform::is_outside_blocked() {
            return false;
        }
        let next = kino_platform::check_permissions(&self.state.permissions_folders_checked);
        let changed = self.state.permissions != next;
        self.state.permissions = next;
        self.state.settings.screen_rec_ok = self.state.permissions.screen_recording.is_ready();
        let notify_now = crate::state::NotifyState::from_platform(
            kino_platform::notify::notification_permission(),
        );
        self.state.settings.notify_permission = notify_now;
        self.state.permissions_pending_restart.retain(|&kind| {
            self.state.permissions.status(kind) != kino_platform::PermissionStatus::Allowed
        });
        changed
    }

    fn stop_permissions_autopilot(&mut self) {
        self.permissions_autopilot_task = None;
        self.state.permissions_autopilot = false;
        self.state.permissions_active_step = None;
        self.state.permissions_active_folder = None;
        self.state.permissions_hint = None;
    }

    /// Merges a fresh `kino-recorder` TCC probe into pending-restart state. Returns `true` when
    /// a newly granted restart-required permission was detected.
    fn apply_fresh_tcc_probe(&mut self, probe: kino_platform::FreshTccProbe) -> bool {
        let mut newly_granted = false;
        for (kind, fresh_on) in [
            (
                kino_platform::PermissionKind::ScreenRecording,
                probe.screen_recording,
            ),
            (
                kino_platform::PermissionKind::InputMonitoring,
                probe.input_monitoring,
            ),
        ] {
            if fresh_on
                && self.state.permissions.status(kind) != kino_platform::PermissionStatus::Allowed
                && !self.state.permissions_pending_restart.contains(&kind)
            {
                self.state.permissions_pending_restart.push(kind);
                newly_granted = true;
            }
        }
        newly_granted
    }

    fn start_permissions_watcher(&mut self, cx: &mut Context<Self>) {
        if !cfg!(target_os = "macos") || kino_platform::is_outside_blocked() {
            return;
        }
        self.permissions_watch_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let need_probe = this
                    .update(cx, |view, cx| {
                        if view.state.overlay != OverlayState::Permissions {
                            view.permissions_watch_task = None;
                            view.stop_permissions_autopilot();
                            return None;
                        }
                        if view.refresh_permissions() {
                            cx.notify();
                        }
                        let need_fresh = !view.state.permissions_autopilot
                            && [
                                kino_platform::PermissionKind::ScreenRecording,
                                kino_platform::PermissionKind::InputMonitoring,
                            ]
                            .into_iter()
                            .any(|k| {
                                view.state.permissions.status(k)
                                    != kino_platform::PermissionStatus::Allowed
                                    && !view.state.permissions_pending_restart.contains(&k)
                            });
                        Some(need_fresh)
                    })
                    .unwrap_or(None);
                let Some(need_fresh) = need_probe else {
                    break;
                };
                if need_fresh {
                    let probe = cx
                        .background_executor()
                        .spawn(async move { kino_platform::probe_tcc_fresh() })
                        .await;
                    if let Some(probe) = probe {
                        let _ = this.update(cx, |view, cx| {
                            if view.apply_fresh_tcc_probe(probe) {
                                kino_platform::bring_app_to_front();
                                cx.notify();
                            }
                        });
                    }
                }
            }
        }));
    }

    /// Walks through every missing permission in the smartest order: instant 1-click popups first
    /// (Notifications, Microphone, Folders), then live Accessibility, then Input Monitoring, then
    /// Screen Recording last so only one relaunch is needed.
    fn start_permissions_autopilot(&mut self, cx: &mut Context<Self>) {
        if !cfg!(target_os = "macos") || kino_platform::is_outside_blocked() {
            return;
        }
        self.stop_permissions_autopilot();
        self.refresh_permissions();
        self.state.permissions_autopilot = true;
        let skip_flag = std::sync::Arc::clone(&self.permissions_autopilot_skip);
        skip_flag.store(false, std::sync::atomic::Ordering::Relaxed);

        self.permissions_autopilot_task = Some(cx.spawn(async move |this, cx| {
            use kino_platform::{FolderKind, FolderStatus, PermissionKind, PermissionStatus};
            use std::sync::atomic::Ordering;

            // Phase 1: Instant 1-click macOS dialogs (Notifications, Microphone).
            for (kind, hint) in [
                (PermissionKind::Notifications, "Click Allow for alerts"),
                (PermissionKind::Microphone, "Click Allow for microphone"),
            ] {
                let should_ask = this
                    .update(cx, |view, cx| {
                        if view.state.overlay != OverlayState::Permissions {
                            return false;
                        }
                        view.refresh_permissions();
                        if view.state.permissions.status(kind) == PermissionStatus::NotAsked {
                            view.state.permissions_active_step = Some(kind);
                            view.state.permissions_active_folder = None;
                            view.state.permissions_hint = Some(hint.to_string());
                            let _ = kino_platform::request_permission(kind);
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if should_ask {
                    skip_flag.store(false, Ordering::Relaxed);
                    for _ in 0..48 {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(250))
                            .await;
                        if skip_flag.swap(false, Ordering::Relaxed) {
                            break;
                        }
                        let done = this
                            .update(cx, |view, cx| {
                                if view.state.overlay != OverlayState::Permissions {
                                    return true;
                                }
                                if view.refresh_permissions() {
                                    cx.notify();
                                }
                                view.state.permissions.status(kind) != PermissionStatus::NotAsked
                            })
                            .unwrap_or(true);
                        if done {
                            break;
                        }
                    }
                }
            }

            // Phase 2: One-click folder prompts (Desktop, Documents, Downloads).
            for folder in FolderKind::ALL {
                let should_probe = this
                    .update(cx, |view, cx| {
                        if view.state.overlay != OverlayState::Permissions {
                            return false;
                        }
                        if view.state.permissions.folder_status(folder) == FolderStatus::NotChecked
                        {
                            view.state.permissions_active_step = None;
                            view.state.permissions_active_folder = Some(folder);
                            view.state.permissions_hint =
                                Some(format!("Click Allow for {}", folder.label()));
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if should_probe {
                    let result = cx
                        .background_executor()
                        .spawn(async move { kino_platform::request_folder_access(folder) })
                        .await;
                    let keep_going = this
                        .update(cx, |view, cx| {
                            if let Ok(status) = result {
                                view.state.permissions.set_folder_status(folder, status);
                                if !view.state.permissions_folders_checked.contains(&folder) {
                                    view.state.permissions_folders_checked.push(folder);
                                    view.persist_permissions_prefs();
                                }
                            }
                            cx.notify();
                            view.state.overlay == OverlayState::Permissions
                        })
                        .unwrap_or(false);
                    if !keep_going {
                        return;
                    }
                }
            }

            // Phase 3: System Settings toggles (Accessibility -> Input Monitoring -> Screen Recording).
            let settings_steps = [
                (
                    PermissionKind::Accessibility,
                    "Flip kino on in Accessibility",
                ),
                (
                    PermissionKind::InputMonitoring,
                    "Flip kino on, click Later if asked",
                ),
                (
                    PermissionKind::ScreenRecording,
                    "Flip kino on, then Relaunch kino",
                ),
            ];

            for (kind, hint) in settings_steps {
                let should_open = this
                    .update(cx, |view, cx| {
                        if view.state.overlay != OverlayState::Permissions {
                            return false;
                        }
                        view.refresh_permissions();
                        let already_done = view.state.permissions.status(kind)
                            == PermissionStatus::Allowed
                            || view.state.permissions_pending_restart.contains(&kind);
                        if already_done {
                            return false;
                        }
                        view.state.permissions_active_step = Some(kind);
                        view.state.permissions_active_folder = None;
                        view.state.permissions_hint = Some(hint.to_string());
                        let _ = kino_platform::request_permission(kind);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);

                if !should_open {
                    continue;
                }

                skip_flag.store(false, Ordering::Relaxed);
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(500))
                        .await;
                    if skip_flag.swap(false, Ordering::Relaxed) {
                        break;
                    }
                    let fresh = if kind.needs_restart_after_grant() {
                        cx.background_executor()
                            .spawn(async move { kino_platform::probe_tcc_fresh() })
                            .await
                    } else {
                        None
                    };
                    let step_done = this
                        .update(cx, |view, cx| {
                            if view.state.overlay != OverlayState::Permissions {
                                return true;
                            }
                            let mut changed = view.refresh_permissions();
                            if let Some(probe) = fresh
                                && view.apply_fresh_tcc_probe(probe)
                            {
                                changed = true;
                            }
                            if changed {
                                cx.notify();
                            }
                            view.state.permissions.status(kind) == PermissionStatus::Allowed
                                || view.state.permissions_pending_restart.contains(&kind)
                        })
                        .unwrap_or(true);
                    if step_done {
                        break;
                    }
                }
            }

            let _ = this.update(cx, |view, cx| {
                view.stop_permissions_autopilot();
                view.refresh_permissions();
                kino_platform::bring_app_to_front();
                cx.notify();
            });
        }));
    }

    fn persist_permissions_prefs(&self) {
        let prefs = crate::live_bridge::PermissionsPrefs {
            dismissed: self.state.permissions_prompt_dismissed,
            checked_folders: self
                .state
                .permissions_folders_checked
                .iter()
                .map(|f| f.id().to_string())
                .collect(),
        };
        self.send_bridge_cmd(UiCommand::SavePermissionsPrefs(prefs));
    }

    /// macOS answers the permission request a moment later: read it again for a few seconds so
    /// the Settings row shows the answer.
    fn watch_notify_permission(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for _ in 0..20 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let changed = this
                    .update(cx, |view, cx| {
                        let now = crate::state::NotifyState::from_platform(
                            kino_platform::notify::notification_permission(),
                        );
                        let changed = now != crate::state::NotifyState::Ask;
                        if view.state.settings.notify_permission != now {
                            view.state.settings.notify_permission = now;
                            cx.notify();
                        }
                        changed
                    })
                    .unwrap_or(true);
                if changed {
                    break;
                }
            }
        })
        .detach();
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
                    let prev_theme = self.state.settings.theme_mode;
                    let prev_project_id = self.state.project.id.clone();
                    state_patch
                        .apply_keeping_newer_settings(&mut self.state, self.settings_rev.get());
                    if self.state.project.id != prev_project_id {
                        self.state.note_files.clear();
                        self.auto_timeline_applied = false;
                        self.timeline_user_toggled = false;
                    }
                    keep_launch_theme(&mut self.state, self.launch_theme, self.settings_rev.get());
                    if self.state.settings.theme_mode != prev_theme {
                        self.clear_theme_wipe(None, cx);
                    }
                    let needs_count = u32::try_from(self.state.needs_items.len()).unwrap_or(999);
                    kino_platform::set_dock_badge((needs_count > 0).then_some(needs_count));
                    kino_platform::set_dock_icon(self.state.settings.app_icon);
                    // The permission as macOS last said, a cheap kept value. The notifications
                    // themselves come from the bridge, which also runs with no window open.
                    self.state.settings.notify_permission =
                        crate::state::NotifyState::from_platform(
                            kino_platform::notify::notification_permission(),
                        );
                    if let Some(doc) = active_document {
                        self.set_active_document(doc);
                    }
                    if self.state.active_scene_index > 0 {
                        // The sync described the first scene; this window shows another.
                        self.project_active_scene();
                    }
                    self.follow_agent_save();
                    let recorded = &self.state.recorder_snapshot;
                    if self.use_recording && !recorded.active && recorded.last_saved_name.is_some()
                    {
                        self.use_recording = false;
                        self.use_last_recording();
                    }
                    crate::turn_review::refresh_marks(&mut self.state);
                    self.sync_ambient_player(cx);
                    self.sync_playback_loop(cx);
                    self.sync_recording_clock(cx);
                }
                LiveEvent::StatusFlash(msg) => {
                    self.state.status_flash = Some(msg);
                }
                LiveEvent::NoteFiles { project_id, files } => {
                    self.show_note_files(&project_id, files);
                }
                LiveEvent::RestoreDraft(text) => {
                    self.chat_draft = text;
                    self.state.drawer_open = true;
                    self.state.drawer_idle_rail = false;
                    self.state.drawer_tab = DrawerTab::Chat;
                    self.active_field = ActiveTextField::ChatComposer;
                    self.pending_focus_window = true;
                }
                LiveEvent::SoundPeaks { src, peaks, beats } => {
                    self.sound_peaks_job = false;
                    self.sound_peaks.put(src, peaks, beats, self.document_count);
                    self.sound_peaks_answers += 1;
                }
                LiveEvent::ListPoster {
                    project_id,
                    rev,
                    path,
                } => {
                    self.poster_job_running = false;
                    for image in crate::projects::store_poster(&project_id, rev, path.as_deref()) {
                        cx.drop_image(image, None);
                    }
                }
                // The next draw collects the pictures (`request_shot_pictures`).
                LiveEvent::ShotPictures => {}
                LiveEvent::RenderProgress(render) => self.take_render(render),
                LiveEvent::RenderFrames {
                    project_id,
                    done,
                    total,
                    secs_left,
                } => self.take_render_frames(&project_id, done, total, secs_left),
                LiveEvent::RenderFinished { path: _, message } => {
                    self.film.watched = self.saving_render().is_some();
                    self.state.voice.active_render = None;
                    self.state.render_failed = None;
                    self.state.status_flash = Some(message);
                }
                LiveEvent::RenderDone(card) => self.show_render_done(card, cx),
                LiveEvent::RenderFailed(card) => self.state.render_failed = Some(card),
                LiveEvent::ErrorFlash(msg) => {
                    self.state.status_flash = Some(msg);
                }
                LiveEvent::UpdateChanged(update) => {
                    crate::live_bridge::apply_update_state(&mut self.state.settings, &update);
                }
                LiveEvent::ConnectionsChanged(connections) => {
                    self.state.connections = Some(connections);
                }
                LiveEvent::AgentModels(lists) => {
                    self.state.agent_model_lists = lists;
                }
                LiveEvent::RecorderProbe {
                    screen_permission,
                    windows,
                    displays,
                    error,
                } => {
                    self.state.recorder_loading = false;
                    self.state.recorder_permission_screen = screen_permission;
                    self.state.recorder_error = error;
                    self.state.recorder_windows = windows;
                    self.state.recorder_displays = displays;
                    let valid = match self.state.recorder_target_mode {
                        crate::state::RecorderTargetMode::Window => self
                            .state
                            .recorder_windows
                            .iter()
                            .any(|t| Some(t.id) == self.state.recorder_selected_target_id),
                        crate::state::RecorderTargetMode::Display => self
                            .state
                            .recorder_displays
                            .iter()
                            .any(|t| Some(t.id) == self.state.recorder_selected_target_id),
                    };
                    if !valid {
                        self.state.recorder_selected_target_id =
                            match self.state.recorder_target_mode {
                                crate::state::RecorderTargetMode::Window => {
                                    self.state.recorder_windows.first().map(|t| t.id)
                                }
                                crate::state::RecorderTargetMode::Display => self
                                    .state
                                    .recorder_displays
                                    .iter()
                                    .find(|d| d.main)
                                    .or_else(|| self.state.recorder_displays.first())
                                    .map(|t| t.id),
                            };
                    }
                }
                LiveEvent::QuitForUpdate => cx.quit(),
            }
        }
    }

    /// Starts the thread that draws the stage, on the media of `library`.
    fn start_stage(&mut self, library: MediaLibrary, cx: &mut Context<Self>) {
        let (painter, mut frames) = StagePainter::start(library);
        self.painter = Some(painter);
        self.last_ask = None;
        self.frame_task = Some(cx.spawn(async move |weak, cx| {
            while let Some(frame) = frames.recv().await {
                let alive = weak.update(cx, |this, cx| {
                    this.take_stage_frame(frame, cx);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    fn take_stage_frame(&mut self, frame: StageFrame, cx: &mut Context<Self>) {
        match frame {
            StageFrame::Drawn { image, project_id } => {
                let shown = self.active_document.as_ref().map(|doc| doc.id.as_str());
                if shown == Some(project_id.as_str()) && !self.choice_on_stage() {
                    self.film_is_back();
                    self.retired_images.extend(self.video_image.replace(image));
                }
                // Each picture takes graphics memory until it is given back.
                for old in self.retired_images.drain(..) {
                    cx.drop_image(old, None);
                }
            }
            StageFrame::ShotPictureKept => {}
            StageFrame::Problem(problem) => self.state.status_flash = Some(problem),
        }
    }

    /// Lets this window play the video's sound. Only the app's own window calls this: headless
    /// runs stay silent.
    pub fn turn_on_sound(&mut self) {
        if let Some(bridge) = &self.live_bridge {
            self.sound = StageSound::start((**bridge.service().media()).clone());
            self.sound_document = 0;
        }
    }

    /// The document the stage shows. The same document again changes nothing.
    pub fn set_active_document(&mut self, doc: Document) {
        if self.active_document.as_deref() == Some(&doc) {
            return;
        }
        if self
            .active_document
            .as_ref()
            .is_none_or(|old| old.id != doc.id)
        {
            self.retired_images.extend(self.video_image.take());
        }
        self.active_document = Some(Arc::new(doc));
        self.document_count += 1;
    }

    /// Asks for the frame at the playhead, at the size the stage shows it, unless it is the one
    /// asked for last. Called on every draw of the window, so nothing else has to remember to.
    fn refresh_preview_frame(&mut self) {
        if self.active_resize.is_some() || self.choice_on_stage() {
            return;
        }
        let Some(document) = self.active_document.clone() else {
            return;
        };
        let shown_height = self.stage_frame_size.get().1 * self.stage_scale;
        // A video with nothing built yet shows the waiting stage, so its blank frame is not drawn.
        if !self.video_on_screen() || shown_height < 1.0 || self.state.video_empty() {
            return;
        }
        if let Some(sound) = &mut self.sound
            && self.sound_document != self.document_count
        {
            self.sound_document = self.document_count;
            sound.set_document(&document, self.state.active_scene_index);
        }
        let Some(painter) = &self.painter else {
            return;
        };
        let scene_index = self.state.active_scene_index;
        let full_quality = self.state.stage_full_quality;
        let Some(scene) = document.scenes.get(scene_index) else {
            return;
        };
        let fps = document.fps.map_or(30.0, |fps| fps.as_f64()).max(1.0);
        let last = (scene.duration * fps).ceil() - 1.0;
        let frame = (self.state.playhead_secs * fps + 1e-3)
            .floor()
            .min(last)
            .max(0.0);
        let size = ask_size(
            scene.width as u32,
            scene.height as u32,
            shown_height,
            full_quality,
        );
        let ask = (self.document_count, frame as u64, size);
        if self.last_ask == Some(ask) {
            return;
        }
        self.last_ask = Some(ask);
        let time_secs = frame / fps;
        let shot_picture = crate::shot_pictures::with_pictures(|pictures| {
            pictures.free_picture(&document, scene_index, time_secs)
        });
        painter.ask(FrameAsk {
            time_secs,
            document,
            shown_height,
            scene_index,
            full_quality,
            shot_picture,
        });
    }

    /// Shows scene `index` on the stage, timeline and storyboard (wrapping around), from the
    /// start of that scene. One scene, or no document, changes nothing.
    fn show_scene(&mut self, index: usize) {
        let count = self.state.scenes.len();
        if count < 2 {
            return;
        }
        let index = index % count;
        if index == self.state.active_scene_index {
            return;
        }
        self.state.active_scene_index = index;
        self.project_active_scene();
        self.state.playing = false;
        self.end_playback();
        self.state.playhead_secs = 0.0;
        self.document_count += 1;
    }

    /// Steps `delta` scenes forward or back, wrapping around (`{` and `}`).
    fn step_scene(&mut self, delta: isize) {
        let count = self.state.scenes.len() as isize;
        if count < 2 {
            return;
        }
        let at = self.state.active_scene_index as isize;
        self.show_scene((at + delta).rem_euclid(count) as usize);
    }

    /// Fills the timeline rows, the size and length, and the storyboard selection from the
    /// active scene of the shown document.
    fn project_active_scene(&mut self) {
        let index = self.state.active_scene_index;
        if let Some(doc) = self.active_document.clone()
            && index < doc.scenes.len()
        {
            self.state.layers = crate::live_bridge::timeline_layers_for_scene(&doc, index);
            self.state.lanes = crate::lanes::build_lanes(
                &doc.scenes[index],
                &self.state.spoken,
                &self.state.held_parts,
            );
            let meta =
                crate::live_bridge::project_meta_for_scene(&doc, self.state.project.rev, index);
            let project = &mut self.state.project;
            project.width = meta.width;
            project.height = meta.height;
            project.duration_secs = meta.duration_secs;
            project.aspect_label = meta.aspect_label;
            self.state.playhead_secs = self.state.playhead_secs.min(meta.duration_secs);
        }
        if let Some(scene) = self.state.scenes.get(index)
            && let Some(shot) = self.state.storyboard.iter().position(|s| s.id == scene.id)
        {
            for (i, s) in self.state.storyboard.iter_mut().enumerate() {
                s.selected = i == shot;
            }
        }
        crate::turn_review::refresh_marks(&mut self.state);
    }

    /// Follow mode: takes the stage to the scene, time and layer of the agent's newest save.
    fn follow_agent_save(&mut self) {
        let Some(doc) = self.active_document.clone() else {
            return;
        };
        let Some(target) = crate::turn_review::follow_move(&mut self.state, &doc) else {
            return;
        };
        if target.scene_index != self.state.active_scene_index
            && target.scene_index < self.state.scenes.len()
        {
            self.state.active_scene_index = target.scene_index;
            self.project_active_scene();
            self.document_count += 1;
        }
        self.seek_to(target.time_secs);
        for layer in &mut self.state.layers {
            layer.selected = layer.id == target.layer_id;
        }
    }

    /// `[` and `]`: reviews the previous or next turn and moves the playhead to what it changed.
    fn step_turn_review(&mut self, older: bool) {
        if let Some(secs) = crate::turn_review::step_review(&mut self.state, older) {
            self.seek_to(secs);
        }
    }

    fn end_playback(&mut self) {
        if self.playback_task.take().is_some()
            && let Some(sound) = &self.sound
        {
            sound.pause();
        }
        if self.viewing.running() {
            self.viewing.stop(self.state.playhead_secs, Instant::now());
            self.send_viewing(false);
        }
        self.tell_now_playing();
    }

    /// Sends what the viewing log holds, at most one call each `viewing_log::SEND_GAP`
    /// (a later one is sent by `schedule_viewing_send`).
    fn send_viewing(&mut self, final_send: bool) {
        use crate::viewing_log::Due;
        if let Due::Send {
            project_id,
            entries,
        } = self.viewing.take_due(Instant::now(), final_send)
        {
            self.viewing_task = None;
            self.send_bridge_cmd(UiCommand::LogViewing {
                project_id,
                entries,
            });
        }
    }

    /// Starts the one timer for a viewing-log send that waits its turn.
    fn schedule_viewing_send(&mut self, cx: &mut Context<Self>) {
        let Some(wait) = self.viewing.retry_after else {
            return;
        };
        if self.viewing_task.is_some() {
            return;
        }
        self.viewing_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |view, _| {
                view.viewing_task = None;
                view.send_viewing(false);
            });
        }));
    }

    /// Playing starts or goes on: the viewing log follows the open scene's time.
    fn viewing_play(&mut self) {
        let Some(scene) = self.shown_scene_id() else {
            return;
        };
        let project = self.state.project.id.clone();
        if let Some(crate::viewing_log::Due::Send {
            project_id,
            entries,
        }) = self.viewing.play(
            &project,
            &scene,
            self.state.playhead_secs,
            self.state.project.duration_secs,
            self.state.project.rev,
            crate::motion::now(),
        ) {
            self.send_bridge_cmd(UiCommand::LogViewing {
                project_id,
                entries,
            });
        }
    }

    /// Shows the open video in the macOS Now Playing panel (name, length, place, playing or
    /// paused). macOS is told only when one of those changed, never every frame.
    fn tell_now_playing(&self) {
        let project = &self.state.project;
        let info = (project.id != "untitled").then(|| kino_platform::NowPlaying {
            title: project.title.clone(),
            duration_secs: project.duration_secs,
            elapsed_secs: self.state.playhead_secs,
            playing: self.state.playing,
        });
        kino_platform::set_now_playing(info);
    }

    /// A media key (play, pause, play/pause) from the keyboard or headphones.
    pub fn handle_media_key(
        &mut self,
        action: kino_platform::MediaKeyAction,
        cx: &mut Context<Self>,
    ) {
        let play = match action {
            kino_platform::MediaKeyAction::Play => true,
            kino_platform::MediaKeyAction::Pause => false,
            kino_platform::MediaKeyAction::Toggle => !self.state.playing,
        };
        if play != self.state.playing {
            self.handle_stage_event(StageEvent::TogglePlay, cx);
        }
    }

    /// Shows the saved film's file in Finder.
    fn reveal_done_render(&mut self) {
        if let Some(card) = &self.state.render_done
            && let Err(e) = kino_platform::reveal_in_finder(std::path::Path::new(&card.path))
        {
            self.state.status_flash = Some(format!("Could not find the film: {e}"));
        }
    }

    /// The playhead's next place while the video plays. The sound's clock leads when there is
    /// sound; without it, or while it takes long to start, the picture keeps its own time.
    fn next_playhead(&mut self, dt: f64) -> f64 {
        let now = self.state.playhead_secs;
        let Some(sound) = &self.sound else {
            return now + dt;
        };
        if let Some(problem) = sound.take_problems().pop() {
            self.state.status_flash = Some(problem);
        }
        match sound.clock() {
            SoundClock::Silent => now + dt,
            SoundClock::Ready => {
                sound.play(now);
                self.sound_wait = 0.0;
                now
            }
            SoundClock::Busy => {
                self.sound_wait += dt;
                if self.sound_wait > SOUND_START_SECS {
                    now + dt
                } else {
                    now
                }
            }
            SoundClock::At(_) if self.sound_wait > SOUND_START_SECS => {
                // The picture went on without the sound: bring the sound to it.
                sound.seek(now + dt);
                self.sound_wait = 0.0;
                now + dt
            }
            SoundClock::At(at) => {
                self.sound_wait = 0.0;
                at
            }
        }
    }

    /// Starts or stops the zero-idle-CPU playback timer matching live or reference preview playback.
    ///
    /// When neither live playback nor reference preview is playing, `self.playback_task` is
    /// dropped immediately so zero timers run.
    fn sync_playback_loop(&mut self, cx: &mut Context<Self>) {
        let ref_playing = self.state.stage_mode == StageMode::Reference
            && self.state.reference.as_ref().is_some_and(|r| r.playing);
        if !self.state.playing && !ref_playing {
            self.end_playback();
            return;
        }
        if self.state.playing && self.state.opened_on_picture {
            self.move_playhead(0.0);
        }
        self.tell_now_playing();
        if self.state.playing && !self.viewing.running() {
            self.viewing_play();
        }
        if self.playback_task.is_some() {
            return;
        }

        let task = cx.spawn(async move |weak, cx| {
            let mut last = crate::motion::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let dt = crate::motion::since(last).as_secs_f64().clamp(0.001, 0.1);
                last = crate::motion::now();

                let keep_running = weak
                    .update(cx, |this, cx| {
                        let ref_active = this.state.stage_mode == StageMode::Reference
                            && this.state.reference.as_ref().is_some_and(|r| r.playing);
                        // Another screen covers the video: it must not sound on behind it.
                        this.state.playing &= this.video_on_screen();
                        if !this.state.playing && !ref_active {
                            this.end_playback();
                            return false;
                        }
                        if ref_active && let Some(reference) = &mut this.state.reference {
                            let dur = reference.duration_secs.max(0.1);
                            let next = reference.playhead_secs + dt;
                            reference.playhead_secs = if next >= dur { next % dur } else { next };
                        }
                        if this.state.playing {
                            let dur = this.state.project.duration_secs.max(0.1);
                            let next = this.next_playhead(dt);
                            if next < dur - 1e-3 {
                                this.state.playhead_secs = next;
                            } else if this.loop_playback && this.state.render_done.is_none() {
                                // The loop wrapping is not a seek: the viewing log sees it as a wrap.
                                this.move_playhead(0.0);
                            } else {
                                this.state.playhead_secs = dur;
                                this.state.playing = false;
                                this.end_playback();
                            }
                            if this.state.playing
                                && let Some(scene) = this.shown_scene_id()
                            {
                                this.viewing.tick(&scene, this.state.playhead_secs, dur);
                            }
                        }
                        cx.notify();
                        this.state.playing || ref_active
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
    /// `surface()`) so it runs ONLY on `NewVideo`, in the front window, when Reduce Motion is off.
    fn ambient_plays(&self) -> bool {
        self.live_ambient_enabled
            && self.window_active
            && self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode == StageMode::NewVideo
            && !self.state.settings.reduce_motion
            && self.state.settings.stage_motion == StageMotionMode::Ambient
            && self.state.settings.stage_mode != StageBackgroundMode::Plain
    }

    fn sync_ambient_player(&mut self, cx: &mut Context<Self>) {
        if !self.ambient_plays() {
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
                        cx.background_executor()
                            .timer(Duration::from_millis(33))
                            .await;
                        let keep_running = weak
                            .update(cx, |this, cx| {
                                if !this.ambient_plays() {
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

    /// Returns the resolved `KinoTheme` for the current state.
    pub fn theme(&self) -> KinoTheme {
        KinoTheme::for_mode(
            self.state.settings.theme_mode,
            self.state.settings.reduce_transparency,
        )
        .with_contrast(self.state.settings.increase_contrast)
    }

    fn focus_text_field(
        &mut self,
        field: ActiveTextField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_field = field;
        crate::input::focus_changed(field);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.active_field.is_active() {
            if matches!(self.state.overlay, OverlayState::Rewind { .. }) {
                let k = event.keystroke.key.as_str();
                if self.handle_rewind_key(k, cx) {
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
            }
            // Track Konami sequence on New Video for secret edition unlock.
            if self.state.screen == AppScreen::YourVideo
                && self.state.stage_mode == StageMode::NewVideo
                && self.state.settings.easter_eggs
            {
                let norm = match event.keystroke.key.as_str() {
                    "up" => "ArrowUp",
                    "down" => "ArrowDown",
                    "left" => "ArrowLeft",
                    "right" => "ArrowRight",
                    other => other,
                };
                self.konami_keys.push(norm.to_string());
                if self.konami_keys.len() > 16 {
                    self.konami_keys.remove(0);
                }
                if kino_schema::matches_konami_sequence(&self.konami_keys) {
                    self.konami_keys.clear();
                    self.unlock_stage_edition(
                        "film-darkroom",
                        "Unlocked secret edition: Film Darkroom.",
                        cx,
                    );
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
            }

            // Global single-key workspace shortcuts (when no text field is focused).
            let mods = &event.keystroke.modifiers;
            let video = self.video_on_screen();
            if video && (mods.platform || mods.control) && !mods.alt {
                let k = event.keystroke.key.as_str();
                let handled = match (k, mods.shift) {
                    ("d", false) if self.timeline_selection_active => {
                        self.handle_timeline_event(TimelineEvent::DuplicateSelected, cx);
                        true
                    }
                    ("b", false) if self.timeline_selection_active => {
                        self.handle_timeline_event(TimelineEvent::SplitSelected, cx);
                        true
                    }
                    _ => false,
                };
                if handled {
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
            }
            if !mods.platform && !mods.control && !mods.alt {
                let k = event.keystroke.key.as_str();
                // Tab and Shift+Tab move the keyboard between the buttons that take it.
                if k == "tab" {
                    if mods.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    self.wake_film_bar(cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if k == "enter"
                    && self.focus_handle.is_focused(window)
                    && self.key_on_project_row(k, cx)
                {
                    cx.stop_propagation();
                    return;
                }
                let handled = match (k, mods.shift) {
                    // Every key but "1" (back to the video) acts on the video, so it does
                    // nothing on Home, Settings or the videos screen.
                    (key, _) if !video && key != "1" => false,
                    ("backspace", false) | ("delete", false) if self.timeline_selection_active => {
                        self.handle_timeline_event(TimelineEvent::DeleteSelected, cx);
                        true
                    }
                    ("0", false) => {
                        self.state.playing = false;
                        self.sync_playback_loop(cx);
                        self.seek_to(0.0);
                        true
                    }
                    ("x", false) => {
                        if self.state.voice.active_render.is_some() {
                            self.handle_stage_event(StageEvent::CancelRender, cx);
                        } else {
                            self.state.voice.working = false;
                            self.state.voice.headline = "Stopped.".to_string();
                            self.send_bridge_cmd(UiCommand::StopAgent);
                        }
                        true
                    }
                    ("h", false) => {
                        self.state.held = !self.state.held;
                        self.send_bridge_cmd(UiCommand::ToggleHold {
                            held: self.state.held,
                        });
                        true
                    }
                    ("s", false) => {
                        let t = self.state.playhead_secs;
                        let can_split = self.timeline_selection_active
                            && self.state.layers.iter().any(|l| {
                                l.selected && t > l.start_secs + 0.05 && t < l.end_secs - 0.05
                            });
                        if can_split {
                            self.handle_timeline_event(TimelineEvent::SplitSelected, cx);
                        } else {
                            self.show_safe_area = !self.show_safe_area;
                        }
                        true
                    }
                    ("g", false) => {
                        self.show_grid = !self.show_grid;
                        true
                    }
                    ("b", false) => {
                        self.show_bounds = !self.show_bounds;
                        true
                    }
                    ("1", false) => {
                        self.state.overlay = OverlayState::None;
                        self.state.screen = AppScreen::YourVideo;
                        self.sync_ambient_player(cx);
                        true
                    }
                    ("t", false) => {
                        self.state.activity_raw_calls = !self.state.activity_raw_calls;
                        self.state.status_flash = Some(if self.state.activity_raw_calls {
                            "Showing raw tool calls.".to_string()
                        } else {
                            "Hiding raw tool calls.".to_string()
                        });
                        true
                    }
                    ("l", false) => {
                        crate::turn_review::mark_seen(&mut self.state);
                        self.state.status_flash = Some("Marked all edits as seen.".to_string());
                        true
                    }
                    ("o", false) => {
                        self.state.stage_full_quality = !self.state.stage_full_quality;
                        self.state.status_flash = Some(if self.state.stage_full_quality {
                            "Full quality".to_string()
                        } else {
                            "Preview quality".to_string()
                        });
                        true
                    }
                    ("a", false) => {
                        if self.state.decision.is_some() {
                            self.handle_stage_event(
                                StageEvent::ApproveDecision { with_note: false },
                                cx,
                            );
                        } else {
                            self.handle_stage_event(StageEvent::MarkGoodFrame, cx);
                        }
                        true
                    }
                    ("d", false) => {
                        if self.state.decision.is_some() {
                            self.handle_stage_event(StageEvent::RejectDecision, cx);
                        } else {
                            self.handle_stage_event(StageEvent::MarkBadFrame, cx);
                        }
                        true
                    }
                    ("a", true) | ("y", false) if self.state.decision.is_some() => {
                        self.handle_stage_event(
                            StageEvent::ApproveDecision { with_note: false },
                            cx,
                        );
                        true
                    }
                    ("d", true) if self.state.decision.is_some() => {
                        self.handle_stage_event(StageEvent::RejectDecision, cx);
                        true
                    }
                    ("n", false) | ("c", false) if self.state.stage_mode == StageMode::Live => {
                        self.handle_stage_event(StageEvent::AddFrameNote, cx);
                        true
                    }
                    ("e", false) if self.state.stage_mode != StageMode::NewVideo => {
                        self.state.overlay = OverlayState::RenderMenu;
                        true
                    }
                    ("[", false) | ("]", false)
                        if self.state.stage_mode != StageMode::Storyboard
                            && !self.state.activity_turns.is_empty() =>
                    {
                        self.step_turn_review(k == "[");
                        true
                    }
                    ("[", false) if !self.state.storyboard.is_empty() => {
                        let cur = self
                            .state
                            .storyboard
                            .iter()
                            .position(|s| s.selected)
                            .unwrap_or(0);
                        let prev = cur.saturating_sub(1);
                        self.handle_stage_event(StageEvent::SelectStoryboardShot(prev), cx);
                        true
                    }
                    ("]", false) if !self.state.storyboard.is_empty() => {
                        let cur = self
                            .state
                            .storyboard
                            .iter()
                            .position(|s| s.selected)
                            .unwrap_or(0);
                        let next = (cur + 1).min(self.state.storyboard.len() - 1);
                        self.handle_stage_event(StageEvent::SelectStoryboardShot(next), cx);
                        true
                    }
                    ("{", _) => {
                        self.step_scene(-1);
                        true
                    }
                    ("}", _) => {
                        self.step_scene(1);
                        true
                    }
                    ("<", _) => {
                        self.zoom_timeline(1.0 / 1.5);
                        true
                    }
                    (">", _) => {
                        self.zoom_timeline(1.5);
                        true
                    }
                    ("+", _) | ("=", false) => {
                        self.state.stage_maximized = true;
                        true
                    }
                    ("_", _) | ("-", true) => {
                        self.state.stage_maximized = false;
                        true
                    }
                    ("/", false) => {
                        self.state.drawer_tab = DrawerTab::Activity;
                        self.state.drawer_open = true;
                        self.state.stage_maximized = false;
                        self.active_field = ActiveTextField::ActivityFilter;
                        true
                    }
                    ("m", false)
                        if self.timeline_selection_active
                            && self.state.layers.iter().any(|l| l.selected) =>
                    {
                        self.handle_timeline_event(TimelineEvent::ToggleMuteSelected, cx);
                        true
                    }
                    ("m", false) if !self.state.reactions.is_empty() => {
                        let cur = self.state.playhead_secs;
                        if let Some(next) = self
                            .state
                            .reactions
                            .iter()
                            .find(|m| m.time_secs > cur + 0.05)
                            .or_else(|| self.state.reactions.first())
                        {
                            self.seek_to(next.time_secs);
                        }
                        true
                    }
                    ("m", true) if !self.state.reactions.is_empty() => {
                        let cur = self.state.playhead_secs;
                        if let Some(prev) = self
                            .state
                            .reactions
                            .iter()
                            .rev()
                            .find(|m| m.time_secs < cur - 0.05)
                            .or_else(|| self.state.reactions.last())
                        {
                            self.seek_to(prev.time_secs);
                        }
                        true
                    }
                    _ => false,
                };
                if handled {
                    cx.stop_propagation();
                    cx.notify();
                }
            }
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
                if !event.keystroke.modifiers.modified()
                    && self.slash_key(event.keystroke.key.as_str(), cx)
                {
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                let res = apply_key_down(field, &mut self.chat_draft, event, clipboard.as_deref());
                if matches!(res, TextKeyOutcome::Changed) {
                    self.note_words_changed();
                }
                res
            }
            ActiveTextField::PaletteQuery => {
                if let OverlayState::Palette { query } = &mut self.state.overlay {
                    let res = apply_key_down(field, query, event, clipboard.as_deref());
                    if matches!(res, TextKeyOutcome::Changed) {
                        self.palette_selected_index = 0;
                    }
                    res
                } else {
                    TextKeyOutcome::Blur
                }
            }
            ActiveTextField::ToolSearch => {
                let mods = &event.keystroke.modifiers;
                if !mods.modified() {
                    let viewport = window.viewport_size();
                    let viewport = (viewport.width.into(), viewport.height.into());
                    let columns = if self.state.stage_mode == StageMode::NewVideo {
                        crate::home_tools::columns(viewport)
                    } else {
                        browser_columns(viewport)
                    };
                    let count = matching_tools(&self.state.tool_query).len();
                    let key = event.keystroke.key.as_str();
                    if let Some(at) = move_cursor(self.tool_cursor, key, count, columns) {
                        self.tool_cursor = Some(at);
                        self.tool_scroll.scroll_to_item(at / columns);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                }
                let query = &mut self.state.tool_query;
                let res = apply_key_down(field, query, event, clipboard.as_deref());
                if matches!(res, TextKeyOutcome::Changed) {
                    // Enter adds the best match, so typing puts the highlight on it.
                    self.tool_cursor = (!query.trim().is_empty()).then_some(0);
                    self.tool_scroll.scroll_to_item(0);
                }
                res
            }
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
            ActiveTextField::DecisionNote => {
                if let Some(dec) = &mut self.state.decision {
                    apply_key_down(field, &mut dec.note_text, event, clipboard.as_deref())
                } else {
                    TextKeyOutcome::Blur
                }
            }
            ActiveTextField::ProjectsSearch => apply_key_down(
                field,
                &mut self.state.projects_query,
                event,
                clipboard.as_deref(),
            ),
            ActiveTextField::StageNote => {
                apply_key_down(field, &mut self.chat_draft, event, clipboard.as_deref())
            }
            ActiveTextField::SettingsPackPath => apply_key_down(
                field,
                &mut self.pack_path_draft,
                event,
                clipboard.as_deref(),
            ),
            ActiveTextField::SettingsExportFolder => apply_key_down(
                field,
                &mut self.state.settings.export_folder,
                event,
                clipboard.as_deref(),
            ),
            ActiveTextField::SettingsFreesoundKey => apply_key_down(
                field,
                &mut self.state.settings.freesound_key,
                event,
                clipboard.as_deref(),
            ),
            ActiveTextField::ActivityFilter => apply_key_down(
                field,
                &mut self.state.activity_filter,
                event,
                clipboard.as_deref(),
            ),
        };

        match outcome {
            TextKeyOutcome::Ignored => {}
            TextKeyOutcome::SelectionChanged => {
                cx.stop_propagation();
                cx.notify();
            }
            TextKeyOutcome::Changed => {
                cx.stop_propagation();
                if field == ActiveTextField::NewVideoPrompt
                    && self.state.settings.easter_eggs
                    && let Some(secret_id) =
                        kino_schema::match_easter_egg_phrase(&self.state.new_video_prompt)
                {
                    let already = self
                        .state
                        .settings
                        .unlocked_stages
                        .iter()
                        .any(|u| u == secret_id);
                    if !already {
                        self.unlock_stage_edition(
                            secret_id,
                            &format!("Unlocked secret edition: {secret_id}."),
                            cx,
                        );
                    }
                }
                cx.notify();
            }
            TextKeyOutcome::MoveList(delta) => {
                cx.stop_propagation();
                if let OverlayState::Palette { query } = &self.state.overlay {
                    let count = filter_palette_commands(&self.state, query).len();
                    if count > 0 {
                        let cur = self.palette_selected_index as i32;
                        self.palette_selected_index =
                            (cur + delta).rem_euclid(count as i32) as usize;
                    }
                }
                cx.notify();
            }
            TextKeyOutcome::Blur => {
                cx.stop_propagation();
                if field == ActiveTextField::PaletteQuery {
                    self.state.overlay = OverlayState::None;
                }
                self.active_field = ActiveTextField::None;
                crate::input::focus_changed(ActiveTextField::None);
                if field == ActiveTextField::ToolSearch {
                    self.close_tools(true);
                } else if field == ActiveTextField::ChatComposer {
                    if self.any_agent_working() {
                        self.stop_active_agent();
                        self.last_escape_at = None;
                    } else if self.video_on_screen() {
                        self.last_escape_at = Some(Instant::now());
                    }
                }
                cx.notify();
            }
            TextKeyOutcome::Submit(submitted) => {
                cx.stop_propagation();
                self.submit_active_field(submitted, false, cx);
                cx.notify();
            }
            TextKeyOutcome::SubmitUrgent(submitted) => {
                cx.stop_propagation();
                self.submit_active_field(submitted, true, cx);
                cx.notify();
            }
        }
    }

    fn submit_active_field(
        &mut self,
        field: ActiveTextField,
        urgent: bool,
        cx: &mut Context<Self>,
    ) {
        match field {
            ActiveTextField::None => {}
            ActiveTextField::NewVideoPrompt => {
                self.active_field = ActiveTextField::None;
                self.submit_new_video(cx);
            }
            ActiveTextField::ChatComposer | ActiveTextField::StageNote => {
                let intent = if self.any_agent_working() {
                    if urgent {
                        ChatSendIntent::Steer
                    } else {
                        ChatSendIntent::Queue
                    }
                } else {
                    ChatSendIntent::Normal
                };
                self.submit_chat(intent, cx);
            }
            ActiveTextField::PaletteQuery => {
                let query = if let OverlayState::Palette { query } = &self.state.overlay {
                    query.clone()
                } else {
                    String::new()
                };
                let cmds = filter_palette_commands(&self.state, &query);
                let chosen_cmd = cmds
                    .get(self.palette_selected_index)
                    .or_else(|| cmds.first())
                    .map(|c| c.id.to_string());
                self.state.overlay = OverlayState::None;
                self.active_field = ActiveTextField::None;
                self.palette_selected_index = 0;
                if let Some(cmd_id) = chosen_cmd {
                    self.run_palette_command(&cmd_id, cx);
                } else if !query.trim().is_empty() {
                    self.run_palette_command(query.trim(), cx);
                }
            }
            ActiveTextField::ToolSearch => {
                let tools = matching_tools(&self.state.tool_query);
                match self.tool_cursor.and_then(|at| tools.get(at)) {
                    Some(tool) => self.toggle_tool(tool.id),
                    // Nothing is highlighted: the person is done here.
                    None => self.close_tools(true),
                }
            }
            ActiveTextField::ProjectsSearch | ActiveTextField::ActivityFilter => {
                self.active_field = ActiveTextField::None;
            }
            ActiveTextField::ShareLabel => {
                let label = std::mem::take(&mut self.share_label_draft);
                let role = self.share_role_draft.clone();
                self.active_field = ActiveTextField::None;
                self.create_share_link(role, label);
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
            ActiveTextField::DecisionNote => {
                self.active_field = ActiveTextField::None;
                // Only a checkpoint has this note box. An approval that took the checkpoint's place
                // while the person typed is never answered by Enter.
                let decision = self.state.decision.as_ref();
                if decision.is_some_and(|d| d.kind == DecisionKind::Stop) {
                    self.handle_stage_event(StageEvent::ApproveDecision { with_note: true }, cx);
                }
            }
            ActiveTextField::SettingsPackPath => {
                let path = self.pack_path_draft.trim().to_string();
                self.active_field = ActiveTextField::None;
                if !path.is_empty() {
                    self.send_bridge_cmd(UiCommand::InstallStageThemeFolder { path });
                }
            }
            ActiveTextField::SettingsExportFolder | ActiveTextField::SettingsFreesoundKey => {
                self.active_field = ActiveTextField::None;
                self.send_settings_sync();
            }
        }
    }

    fn submit_new_video(&mut self, cx: &mut Context<Self>) {
        let mut prompt = self.state.new_video_prompt.trim().to_string();
        if prompt.is_empty() && self.state.new_video_attachments.is_empty() {
            self.active_field = ActiveTextField::NewVideoPrompt;
            self.pending_focus_window = true;
            return;
        }
        // The prompt stays in the field, so nothing typed is lost.
        if self.engine_off() {
            return;
        }
        // The prompt flies from its box into the side panel, where it is the first thing said.
        self.page_opening = Some(Opening::New(prompt.clone()));
        let aspect_label = format!(
            "{} {}",
            self.state.new_video_aspect, self.state.new_video_resolution
        );
        self.state.new_video_format = aspect_label.clone();
        let fps = self.state.new_video_fps;
        self.close_tools(false);
        // The picked tools go under the words, so the project is named after the words.
        let tools = message_with_tools(&std::mem::take(&mut self.state.chat_tools), "");
        if !tools.is_empty() {
            prompt = format!("{prompt}\n\n{tools}").trim().to_string();
        }
        let attachments = std::mem::take(&mut self.state.new_video_attachments);
        self.set_new_video_popover(NewVideoPopover::None);

        self.state.screen = AppScreen::YourVideo;
        self.state.stage_mode = StageMode::Live;
        self.state.drawer_open = true;
        self.state.drawer_idle_rail = false;
        self.state.drawer_tab = DrawerTab::Chat;
        // Clear any leftover state from the previously open video immediately so the new project
        // opens clean and responsive before the bridge sync arrives.
        self.state.chat_messages.clear();
        self.state.queued_messages.clear();
        self.state.live_steps.clear();
        self.state.plan_progress = None;
        self.state.plan_steps.clear();
        self.state.layers.clear();
        self.state.media.clear();
        self.state.storyboard.clear();
        self.state.lanes = Default::default();
        self.state.studying = crate::state::StudyingView::default();
        self.state.scenes = vec![crate::state::SceneSummary {
            id: "scene-1".to_string(),
            name: "Scene 1".to_string(),
            duration_secs: 1.0,
            empty: true,
        }];
        self.auto_timeline_applied = false;
        self.timeline_user_toggled = false;
        self.timeline_shown_anim.snap(0.0);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok());
        let swarm_slots = if self.state.swarm_mode {
            crate::swarm_sheet::ensure_default_slots(&mut self.state);
            Some(self.state.swarm_slots.clone())
        } else {
            None
        };
        let agent_label = self.state.settings.selected_agent_app.trim();
        let start_phase = if let Some(slots) = &swarm_slots {
            format!("Starting {} swarm agents", slots.len())
        } else if agent_label.is_empty() {
            "Starting agent".to_string()
        } else {
            format!("Starting {agent_label}")
        };
        self.state.voice = VoiceState {
            working: true,
            headline: format!("{start_phase}..."),
            can_undo: false,
            inline_confirm_prompt: None,
            active_render: None,
            work_started_at_ms: now_ms,
            work_phase: start_phase,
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
                project_rev: None,
            });
        }
        self.state.swarm_strip_dismissed_id = None;
        self.state.swarm_steer_target = None;
        self.sync_ambient_player(cx);

        self.send_bridge_cmd(UiCommand::CreateProject {
            prompt,
            aspect_label,
            fps,
            starter: None,
            attachments,
            swarm_slots,
        });
    }

    /// A click on Send. With the list of commands open it runs the lit one, as Enter does.
    fn send_from_button(&mut self, intent: ChatSendIntent, cx: &mut Context<Self>) {
        if !self.run_slash_draft(cx) {
            self.submit_chat(intent, cx);
        }
    }

    fn submit_chat(&mut self, intent: ChatSendIntent, cx: &mut Context<Self>) {
        // Checked on the words as typed: the names of the added tools go in front of them below.
        if self.run_whole_slash_draft(cx) {
            return;
        }
        let text = message_with_tools(&self.state.chat_tools, self.chat_draft.trim());
        if text.is_empty() && self.state.note_files.is_empty() {
            return;
        }
        // The note stays in the field: it would reach nobody without the engine.
        if self.engine_off() {
            return;
        }
        let text = note_with_files(&text, &std::mem::take(&mut self.state.note_files));
        self.chat_draft.clear();
        self.state.chat_tools.clear();
        self.close_tools(true);
        // A pointed range makes the note about that stretch ("from 2.1 to 3.4 s").
        let range = self
            .comment_on_frame
            .then(|| self.state.pointed_range.take())
            .flatten();
        let frame_time = match range {
            Some((start, _)) => Some(start),
            None => self.comment_on_frame.then_some(self.state.playhead_secs),
        };
        // A spot clicked on the frame pins the note there.
        let spot = self
            .comment_on_frame
            .then(|| self.state.pointed_spot.take())
            .flatten()
            .filter(|_| range.is_none());
        // Timeline items selected via "Ask Agent" accompany the note so the agent knows which
        // clips/shots to edit, while the user's bubble stays concise.
        let pointed = std::mem::take(&mut self.state.pointed_items);
        let agent_text = if pointed.is_empty() {
            text.clone()
        } else {
            let refs: Vec<String> = pointed
                .iter()
                .map(|p| {
                    let kind = if p.is_shot { "shot" } else { "layer" };
                    format!("\"{}\" ({kind}:{})", p.name, p.id)
                })
                .collect();
            format!("[Selected on timeline: {}]\n{text}", refs.join(", "))
        };
        let (w, h) = (self.state.project.width, self.state.project.height);
        let spot_px =
            spot.map(|(x, y)| ((x * w as f32).round() as i64, (y * h as f32).round() as i64));

        // Unified Swarm submit: when a swarm is active, typing in the bottom composer steers
        // all active agents (or the single selected agent); when Swarm mode is selected and idle,
        // typing launches a fresh swarm with the configured roster.
        let active_swarm = crate::swarm_sheet::active_swarm_count(&self.state);
        if active_swarm > 0 {
            let worker_id = self.state.swarm_steer_target.clone();
            let target_note = crate::swarm_sheet::active_steer_target_label(&self.state);
            let next_id = self.state.chat_messages.len() + 1;
            self.state.chat_messages.push(ChatMessage {
                id: format!("msg-local-{next_id}"),
                sender: "You".to_string(),
                is_user: true,
                text,
                timestamp_label: "Just now".to_string(),
                frame_time_secs: frame_time,
                is_frame_note: frame_time.is_some(),
                work_steps: Vec::new(),
                project_rev: Some(self.state.project.rev),
            });
            self.state.status_flash = Some(match target_note {
                Some(role) => format!("Steered {role}."),
                None => "Steered all active swarm agents.".to_string(),
            });
            self.send_bridge_cmd(UiCommand::SteerSwarm {
                worker_id,
                note: agent_text,
            });
            return;
        }
        if self.state.swarm_mode {
            crate::swarm_sheet::ensure_default_slots(&mut self.state);
            let slots = self.state.swarm_slots.clone();
            let next_id = self.state.chat_messages.len() + 1;
            self.state.chat_messages.push(ChatMessage {
                id: format!("msg-local-{next_id}"),
                sender: "You".to_string(),
                is_user: true,
                text,
                timestamp_label: "Just now".to_string(),
                frame_time_secs: frame_time,
                is_frame_note: frame_time.is_some(),
                work_steps: Vec::new(),
                project_rev: Some(self.state.project.rev),
            });
            self.state.model_switch_open = false;
            self.state.swarm_picker = None;
            self.state.swarm_strip_dismissed_id = None;
            self.state.swarm_steer_target = None;
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|d| i64::try_from(d.as_millis()).ok());
            self.state.voice.working = true;
            self.state.voice.work_started_at_ms = now_ms;
            self.state.voice.work_phase = format!("Launching {} swarm agents", slots.len());
            self.state.voice.headline = format!("Launching {} swarm agents...", slots.len());
            self.send_bridge_cmd(UiCommand::LaunchSwarm {
                goal: agent_text,
                slots,
            });
            return;
        }

        let working = self.any_agent_working();
        let effective = match (intent, working) {
            (ChatSendIntent::Queue, true) | (ChatSendIntent::Normal, true) => ChatSendIntent::Queue,
            (ChatSendIntent::Steer, _) => ChatSendIntent::Steer,
            _ => ChatSendIntent::Normal,
        };

        if effective == ChatSendIntent::Queue {
            let next_id = self.state.queued_messages.len() + 1;
            self.state
                .queued_messages
                .push(crate::state::QueuedChatItem {
                    id: format!("q-local-{next_id}"),
                    text,
                    frame_time_secs: frame_time,
                });
            self.state.status_flash = Some("Queued for after this turn.".to_string());
            self.send_bridge_cmd(UiCommand::QueueChat {
                text: agent_text,
                frame_time,
                range,
                spot: spot_px,
            });
            return;
        }

        let next_id = self.state.chat_messages.len() + 1;
        self.state.chat_messages.push(ChatMessage {
            id: format!("msg-local-{next_id}"),
            sender: "You".to_string(),
            is_user: true,
            text,
            timestamp_label: "Just now".to_string(),
            frame_time_secs: frame_time,
            is_frame_note: frame_time.is_some(),
            work_steps: Vec::new(),
            project_rev: Some(self.state.project.rev),
        });
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok());
        self.state.voice.working = true;
        self.state.voice.work_started_at_ms = now_ms;
        if effective == ChatSendIntent::Steer {
            self.state.voice.work_phase = "Steering agent".to_string();
            self.state.voice.headline = "Steering agent...".to_string();
            self.state.status_flash = Some("Steering agent now.".to_string());
            self.send_bridge_cmd(UiCommand::SteerChat {
                text: agent_text,
                frame_time,
                range,
                spot: spot_px,
            });
            return;
        }
        self.state.voice.work_phase = "Working on your note".to_string();
        self.state.voice.headline = "Working on your note...".to_string();
        match (range, spot_px, frame_time) {
            (Some((start, end)), _, _) => self.send_bridge_cmd(UiCommand::SendRangeNote {
                text: agent_text,
                start,
                end,
            }),
            (None, Some((x, y)), Some(time)) => self.send_bridge_cmd(UiCommand::SendSpotNote {
                text: agent_text,
                time,
                x,
                y,
            }),
            _ => self.send_bridge_cmd(UiCommand::SendChat {
                text: agent_text,
                frame_time,
            }),
        }
    }

    /// Opens the tools: Home's own page, or the browser over the chat box.
    fn open_tools(&mut self) {
        self.state.overlay = OverlayState::None;
        let on_home = self.state.stage_mode == StageMode::NewVideo;
        self.state.screen = AppScreen::YourVideo;
        if on_home {
            self.close_project_row();
            self.set_new_video_popover(NewVideoPopover::None);
        } else {
            self.state.drawer_open = true;
            self.state.drawer_idle_rail = false;
            self.state.drawer_tab = DrawerTab::Chat;
        }
        self.state.tools_open = true;
        self.state.tool_query.clear();
        self.tool_cursor = None;
        self.tool_scroll.scroll_to_item(0);
        self.active_field = ActiveTextField::ToolSearch;
        self.pending_focus_window = true;
    }

    /// Closes the tool browser. `to_note` puts the caret back in the note.
    fn close_tools(&mut self, to_note: bool) {
        if !self.state.tools_open {
            return;
        }
        self.state.tools_open = false;
        self.tool_cursor = None;
        self.tool_hovered = None;
        if to_note {
            self.active_field = self.note_field();
            self.pending_focus_window = true;
        } else if self.active_field == ActiveTextField::ToolSearch {
            self.active_field = ActiveTextField::None;
        }
    }

    /// The field the tools go with: Home's prompt, or the note on a video.
    fn note_field(&self) -> ActiveTextField {
        if self.state.stage_mode == StageMode::NewVideo {
            ActiveTextField::NewVideoPrompt
        } else {
            ActiveTextField::ChatComposer
        }
    }

    /// Adds a tool to the note, or takes it off.
    fn toggle_tool(&mut self, id: &str) {
        let tools = &mut self.state.chat_tools;
        match tools.iter().position(|added| added == id) {
            Some(at) => {
                tools.remove(at);
            }
            None => {
                tools.push(id.to_string());
                self.fly_tool(id);
            }
        }
    }

    fn create_share_link(&mut self, role: String, label: String) {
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
            // No engine, no link: a made-up address would open nothing.
            self.state.status_flash = Some(ENGINE_OFF_NOTICE.to_string());
        }
    }

    /// Handles a parsed `kino://open` desktop deep link (bringing kino forward or opening a project).
    pub fn handle_desktop_link(
        &mut self,
        link: kino_platform::DesktopLink,
        cx: &mut Context<Self>,
    ) {
        match link {
            kino_platform::DesktopLink::BringToFront => {
                self.state.status_flash = Some("kino is ready.".to_string());
            }
            kino_platform::DesktopLink::OpenProject(project_link) => {
                self.handle_projects_event(
                    ProjectsEvent::OpenProject(project_link.project_id.clone()),
                    cx,
                );
                if let Some(layer_id) = project_link.layer_id {
                    self.handle_timeline_event(
                        TimelineEvent::SelectLayer {
                            id: layer_id,
                            toggle: false,
                            range: false,
                        },
                        cx,
                    );
                }
                self.state.status_flash =
                    Some(format!("Opened video {}.", project_link.project_id));
            }
        }
        cx.notify();
    }

    fn seek_to(&mut self, secs: f64) {
        // A seek while playing is a stop where it was and a play where it lands (viewing log).
        let viewed = self.state.playing && self.viewing.running();
        if viewed {
            self.viewing.stop(self.state.playhead_secs, Instant::now());
        }
        self.move_playhead(secs);
        if viewed {
            self.viewing_play();
        }
    }

    fn move_playhead(&mut self, secs: f64) {
        let max_t = self.state.project.duration_secs.max(0.0);
        self.state.playhead_secs = secs.clamp(0.0, max_t);
        self.state.opened_on_picture = false;
        if self.state.playing
            && let Some(sound) = &self.sound
        {
            sound.seek(self.state.playhead_secs);
        }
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
            // The kino name always leads to one place: Home, with the videos panel closed.
            // The videos panel has its own way in (the bar at the bottom of Home).
            TopbarEvent::GoHome => {
                self.state.overlay = OverlayState::None;
                let on_home = self.state.screen == AppScreen::YourVideo
                    && self.state.stage_mode == StageMode::NewVideo;
                if on_home {
                    self.close_project_row();
                    self.close_tools(false);
                } else {
                    self.enter_new_video(cx);
                }
                self.sync_ambient_player(cx);
            }
            TopbarEvent::ToggleProjectSwitcher => {
                let on_home = self.state.screen == AppScreen::YourVideo
                    && self.state.stage_mode == StageMode::NewVideo;
                let switcher_disallowed = on_home || self.state.screen == AppScreen::Projects;
                let was_open = matches!(self.state.overlay, OverlayState::ProjectSwitcher)
                    || matches!(
                        self.overlay_at_press.take(),
                        Some(OverlayState::ProjectSwitcher)
                    );
                self.state.overlay = if was_open || switcher_disallowed {
                    OverlayState::None
                } else {
                    OverlayState::ProjectSwitcher
                };
            }
            TopbarEvent::ToggleTimeline => {
                if !self.state.timeline_ready() {
                    return;
                }
                self.timeline_user_toggled = true;
                self.state.stage_maximized = false;
                self.state.timeline_open = !self.state.timeline_open;
            }
            TopbarEvent::ToggleDrawer => {
                self.state.stage_maximized = false;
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
                self.set_follow(!self.state.follow_agent);
            }
            TopbarEvent::ToggleHold => {
                self.state.held = !self.state.held;
                self.send_bridge_cmd(UiCommand::ToggleHold {
                    held: self.state.held,
                });
            }
            TopbarEvent::StopAgent => self.stop_active_agent(),
            TopbarEvent::ToggleShare => {
                let was_open = matches!(self.state.overlay, OverlayState::Share)
                    || matches!(self.overlay_at_press.take(), Some(OverlayState::Share));
                if was_open {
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
                if matches!(self.state.screen, AppScreen::Settings(_)) {
                    self.state.screen = AppScreen::YourVideo;
                } else {
                    self.state.screen = AppScreen::Settings(SettingsSection::General);
                }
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
            TopbarEvent::ToggleEdits => {
                crate::drawer::toggle_edits_history(&mut self.state);
                // A narrow window shows the panel at the foot of its page.
                self.narrow_scroll.scroll_to_bottom();
            }
            TopbarEvent::ToggleRenderMenu => {
                let was_open = matches!(self.state.overlay, OverlayState::RenderMenu)
                    || matches!(self.overlay_at_press.take(), Some(OverlayState::RenderMenu));
                if was_open {
                    self.state.overlay = OverlayState::None;
                } else {
                    self.state.overlay = OverlayState::RenderMenu;
                }
            }
            TopbarEvent::OpenRenders => {
                self.state.overlay = OverlayState::None;
                self.reveal_newest_render();
            }
            TopbarEvent::ToggleRecorderPopover => {
                self.state.recorder_popover_open = !self.state.recorder_popover_open;
                if self.state.recorder_popover_open {
                    self.state.model_switch_open = false;
                    self.state.recorder_error = None;
                    if !self.state.recorder_snapshot.active && !self.state.recording {
                        self.state.recorder_loading = true;
                        self.send_bridge_cmd(UiCommand::ProbeRecorder);
                    }
                }
            }
            TopbarEvent::StopRecording => {
                self.use_recording = self.state.recorder_snapshot.active;
                self.send_bridge_cmd(UiCommand::StopRecording);
            }
            TopbarEvent::OpenNeeds => {
                self.state.overlay = OverlayState::None;
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                if let Some(dec) = &self.state.decision {
                    self.state.stage_mode = StageMode::Decision(dec.kind);
                } else {
                    self.state.drawer_tab = DrawerTab::Chat;
                }
                self.sync_ambient_player(cx);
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
                crate::drawer::set_chat_notes_only(&mut self.state, notes_only);
            }
            DrawerEvent::ToggleWorkSteps(id) => {
                if id == "edits" {
                    crate::drawer::toggle_edits_history(&mut self.state);
                } else if !self.state.open_steps.remove(&id) {
                    self.state.open_steps.insert(id);
                }
            }
            DrawerEvent::FocusComposer => {
                self.focus_text_field(ActiveTextField::ChatComposer, window, cx);
            }
            DrawerEvent::SendChat => self.send_from_button(ChatSendIntent::Normal, cx),
            DrawerEvent::QueueChat => self.send_from_button(ChatSendIntent::Queue, cx),
            DrawerEvent::SteerChat => self.send_from_button(ChatSendIntent::Steer, cx),
            DrawerEvent::SendQueuedNow(queued_id) => {
                if self.engine_off() {
                    return;
                }
                let was_working = self.any_agent_working();
                if let Some(pos) = self
                    .state
                    .queued_messages
                    .iter()
                    .position(|q| q.id == queued_id)
                {
                    let item = self.state.queued_messages.remove(pos);
                    let next_id = self.state.chat_messages.len() + 1;
                    self.state.chat_messages.push(ChatMessage {
                        id: format!("msg-local-{next_id}"),
                        sender: "You".to_string(),
                        is_user: true,
                        text: item.text,
                        timestamp_label: "Just now".to_string(),
                        frame_time_secs: item.frame_time_secs,
                        is_frame_note: item.frame_time_secs.is_some(),
                        work_steps: Vec::new(),
                        project_rev: Some(self.state.project.rev),
                    });
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .and_then(|d| i64::try_from(d.as_millis()).ok());
                    self.state.voice.working = true;
                    self.state.voice.work_started_at_ms = now_ms;
                    if was_working {
                        self.state.voice.work_phase = "Steering agent".to_string();
                        self.state.voice.headline = "Steering agent...".to_string();
                        self.state.status_flash = Some("Steering agent now.".to_string());
                    } else {
                        self.state.voice.work_phase = "Working on your note".to_string();
                        self.state.voice.headline = "Working on your note...".to_string();
                    }
                }
                self.send_bridge_cmd(UiCommand::SendQueuedChatNow { queued_id });
            }
            DrawerEvent::RemoveQueued(queued_id) => {
                self.state.queued_messages.retain(|q| q.id != queued_id);
                self.send_bridge_cmd(UiCommand::RemoveQueuedChat { queued_id });
            }
            DrawerEvent::ToggleCommentOnFrame => {
                self.comment_on_frame = !self.comment_on_frame;
                if !self.comment_on_frame {
                    self.state.pointed_spot = None;
                }
                self.focus_text_field(ActiveTextField::ChatComposer, window, cx);
            }
            DrawerEvent::ClearPointedItems => {
                self.state.pointed_items.clear();
            }
            DrawerEvent::RemoveNoteFile(index) => {
                if index < self.state.note_files.len() {
                    self.state.note_files.remove(index);
                }
            }
            DrawerEvent::ToggleTools => {
                // The press that led to this click already closed an open browser.
                if self.tools_open_at_press.take().unwrap_or(false) || self.state.tools_open {
                    self.close_tools(true);
                    self.active_field = self.note_field();
                    self.pending_focus_window = true;
                } else {
                    self.open_tools();
                }
            }
            DrawerEvent::CloseTools => self.close_tools(false),
            DrawerEvent::RunSlashCommand(command) => self.run_slash_command(&command, cx),
            DrawerEvent::CloseSlashMenu => {
                self.close_slash_menu();
            }
            DrawerEvent::SwitchApprovalMode(mode) => self.run_palette_command(
                match mode {
                    ApprovalMode::Ask => "ask",
                    ApprovalMode::Auto => "auto",
                },
                cx,
            ),
            DrawerEvent::FocusToolSearch => {
                self.focus_text_field(ActiveTextField::ToolSearch, window, cx);
            }
            DrawerEvent::ToggleTool(id) => self.toggle_tool(id),
            DrawerEvent::HoverTool(id, over) => {
                if over {
                    self.tool_hovered = Some(id);
                } else if self.tool_hovered == Some(id) {
                    self.tool_hovered = None;
                }
            }
            DrawerEvent::OpenNeedsItem(item_id) => {
                if let Some(item) = self
                    .state
                    .needs_items
                    .iter()
                    .find(|n| n.id == item_id)
                    .cloned()
                {
                    if item.elsewhere {
                        // A stop waiting in another project: open that project, where it waits.
                        self.state.status_flash = Some(item.label);
                        self.send_bridge_cmd(UiCommand::OpenProject {
                            project_id: item.project_id,
                        });
                    } else if self.state.decision.is_some() {
                        self.state.screen = AppScreen::YourVideo;
                        let kind = self
                            .state
                            .decision
                            .as_ref()
                            .map(|d| d.kind)
                            .unwrap_or(DecisionKind::Stop);
                        self.state.stage_mode = StageMode::Decision(kind);
                    } else {
                        self.state.drawer_tab = DrawerTab::Chat;
                        self.state.status_flash = Some(item.label);
                    }
                }
            }
            DrawerEvent::NoteAnswer(action) => {
                self.send_bridge_cmd(UiCommand::NoteAction { action });
            }
            DrawerEvent::MarkSound { id, used } => {
                // Shown at once; the next sync reads the saved taste back.
                if let Some(found) = self.state.studying.found.iter_mut().find(|f| f.id == id) {
                    found.taste = Some(used);
                }
                self.send_bridge_cmd(UiCommand::MarkSound { id, used });
            }
            DrawerEvent::FixChecks => {
                let left = self.state.open_check_count().unwrap_or(0);
                if left == 0 || self.engine_off() {
                    return;
                }
                let text = match left {
                    1 => "Fix the 1 thing the check found.".to_string(),
                    n => format!("Fix the {n} things the check found."),
                };
                self.state.chat_messages.push(ChatMessage {
                    id: format!("msg-local-{}", self.state.chat_messages.len() + 1),
                    sender: "You".to_string(),
                    is_user: true,
                    text: text.clone(),
                    timestamp_label: "Just now".to_string(),
                    frame_time_secs: None,
                    is_frame_note: false,
                    work_steps: Vec::new(),
                    project_rev: Some(self.state.project.rev),
                });
                self.state.voice.working = true;
                self.state.voice.work_phase = "Working on your note".to_string();
                self.send_bridge_cmd(UiCommand::SendChat {
                    text,
                    frame_time: None,
                });
            }
            DrawerEvent::RetryAgent => {
                self.state.agent_missing = None;
                self.state.voice.working = true;
                self.state.voice.headline = "Working on your note...".to_string();
                self.send_bridge_cmd(UiCommand::RetryAgent);
            }
            DrawerEvent::OpenAgentSettings => {
                self.state.screen = AppScreen::Settings(SettingsSection::Agents);
                self.sync_ambient_player(cx);
            }
            DrawerEvent::OpenRewind(message_id) => {
                self.open_rewind_picker(Some(message_id));
            }
            DrawerEvent::RewindPick(message_id) => {
                self.state.overlay = OverlayState::Rewind {
                    target_message_id: Some(message_id),
                    selected: 0,
                    direct: false,
                };
            }
            DrawerEvent::RewindBack => {
                self.state.overlay = OverlayState::Rewind {
                    target_message_id: None,
                    selected: 0,
                    direct: false,
                };
            }
            DrawerEvent::RewindConfirm { message_id, scope } => {
                self.confirm_rewind(message_id, scope);
            }
            DrawerEvent::RewindCancel => {
                self.state.overlay = OverlayState::None;
            }
            DrawerEvent::CopyMessage(message_id) => {
                if let Some(text) = self.message_words(&message_id) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.state.status_flash = Some("Copied.".to_string());
                }
            }
            DrawerEvent::ReplyTo(message_id) => {
                if let Some(text) = self.message_words(&message_id) {
                    self.chat_draft = reply_draft(&text, &self.chat_draft);
                    crate::select_text::clear();
                    self.active_field = ActiveTextField::ChatComposer;
                    self.pending_focus_window = true;
                }
            }
            DrawerEvent::OpenLink(url) => {
                if let Some(path) = crate::markdown::parse_file_url(&url) {
                    let result = if path.is_dir() {
                        kino_platform::reveal_in_finder(&path)
                    } else if path.is_file() {
                        kino_platform::open_file(&path)
                    } else {
                        self.state.status_flash = Some("File not found.".to_string());
                        return;
                    };
                    if let Err(err) = result {
                        self.state.status_flash = Some(err.to_string());
                    }
                } else if (url.starts_with("https://") || url.starts_with("http://"))
                    && kino_platform::open_external_url(&url).is_err()
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                    self.state.status_flash = Some("Link copied.".to_string());
                }
            }
            DrawerEvent::ApprovePlan => {
                self.state.status_flash = Some("Approving plan.".to_string());
                self.send_bridge_cmd(UiCommand::ApprovePlan);
            }
            DrawerEvent::ToggleRawCalls => {
                self.state.activity_raw_calls = !self.state.activity_raw_calls;
            }
            DrawerEvent::UndoTurn => {
                self.state.voice.inline_confirm_prompt = None;
                self.state.status_flash = Some("Reverted the last edit.".to_string());
                self.send_bridge_cmd(UiCommand::UndoLastEdit);
            }
            DrawerEvent::ReviewTurn(turn_id) => {
                let open = self.state.reviewed_turn.as_deref() == Some(turn_id.as_str());
                self.state.reviewed_turn = (!open).then_some(turn_id);
                crate::turn_review::refresh_marks(&mut self.state);
            }
            DrawerEvent::RevertTurn(turn_id) => {
                self.state.reviewed_turn = None;
                self.state.status_flash = Some("Reverting edit.".to_string());
                self.send_bridge_cmd(UiCommand::RevertTurn { turn_id });
            }
            DrawerEvent::SeeLooked {
                scene_id,
                time_secs,
            } => {
                if let Some(index) = self.state.scenes.iter().position(|s| s.id == scene_id) {
                    self.show_scene(index);
                }
                self.seek_to(time_secs);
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
                    self.state.status_flash = Some(format!(
                        "Jumped to inspected frame at {}.",
                        format_moment(secs)
                    ));
                } else {
                    self.state.status_flash = Some("Opened inspected frame.".to_string());
                }
            }
            DrawerEvent::CrewWatch(id) => {
                for member in &mut self.state.crew {
                    member.watched = member.id == id;
                }
                self.set_follow(true);
            }
            DrawerEvent::CrewHold(id) => {
                let mut label_out = None;
                let mut member_held = self.state.held;
                let total = self.state.crew.len();
                if let Some(member) = self.state.crew.iter_mut().find(|m| m.id == id) {
                    member.held = !member.held;
                    member_held = member.held;
                    label_out = Some(crate::state::format_agent_label(member.index, total));
                }
                let all_held =
                    !self.state.crew.is_empty() && self.state.crew.iter().all(|m| m.held);
                if all_held || self.state.crew.len() <= 1 {
                    self.state.held = member_held;
                    self.send_bridge_cmd(UiCommand::ToggleHold { held: member_held });
                } else {
                    self.state.held = false;
                }
                if let Some(lbl) = label_out {
                    self.state.status_flash = Some(if member_held {
                        format!("Paused {lbl}.")
                    } else {
                        format!("Resumed {lbl}.")
                    });
                }
            }
            DrawerEvent::CrewStop(id) => {
                let total = self.state.crew.len();
                let mut label_out = None;
                if let Some(member) = self.state.crew.iter_mut().find(|m| m.id == id) {
                    member.working = false;
                    member.status = "Stopped".to_string();
                    label_out = Some(crate::state::format_agent_label(member.index, total));
                }
                let any_working = self.state.crew.iter().any(|m| m.working);
                if !any_working {
                    self.state.voice.working = false;
                    self.send_bridge_cmd(UiCommand::StopAgent);
                }
                if let Some(lbl) = label_out {
                    self.state.status_flash = Some(format!("Stopped {lbl}."));
                }
            }
            DrawerEvent::SeekToTime(secs) => {
                self.seek_to(secs);
            }
            DrawerEvent::FocusActivityFilter => {
                self.focus_text_field(ActiveTextField::ActivityFilter, window, cx);
            }
            DrawerEvent::ModelSwitch(ev) => {
                self.handle_model_switch_event(ev, cx);
            }
            DrawerEvent::Swarm(ev) => {
                self.handle_swarm_event(ev, cx);
            }
        }
    }

    fn handle_model_switch_event(
        &mut self,
        event: crate::model_switch::ModelSwitchEvent,
        cx: &mut Context<Self>,
    ) {
        use crate::model_switch::ModelSwitchEvent;
        match event {
            ModelSwitchEvent::TogglePopover => {
                let next = !self.state.model_switch_open;
                self.state.model_switch_open = next;
                if next {
                    self.state.recorder_popover_open = false;
                    self.state.model_switch_provider =
                        Some(crate::model_switch::active_provider_key(&self.state).to_string());
                    self.state.model_switch_pending = None;
                    self.send_bridge_cmd(UiCommand::RefreshAgentModels);
                } else {
                    self.state.model_switch_pending = None;
                }
            }
            ModelSwitchEvent::ClosePopover => {
                self.state.model_switch_open = false;
                self.state.model_switch_pending = None;
            }
            ModelSwitchEvent::BrowseProvider(key) => {
                self.state.model_switch_provider = Some(key);
                self.state.model_switch_pending = None;
            }
            ModelSwitchEvent::OpenAgentSettings => {
                self.state.model_switch_open = false;
                self.state.model_switch_pending = None;
                self.state.screen = AppScreen::Settings(SettingsSection::Agents);
                self.sync_ambient_player(cx);
            }
            ModelSwitchEvent::PickTarget {
                provider,
                model,
                effort,
            } => {
                let pending = crate::state::PendingModelSwitch {
                    provider: provider.clone(),
                    model: model.clone(),
                    effort: effort.clone(),
                };
                let ctx = crate::model_switch::switch_context_for(&self.state, &pending);
                let advisory = crate::model_switch::analyze_model_switch(&ctx);
                if advisory.is_noop {
                    self.state.model_switch_pending = None;
                    return;
                }
                if !advisory.requires_confirm {
                    self.state.model_switch_pending = None;
                    self.state.model_switch_open = false;
                    self.apply_local_model_choice(&provider, model.as_deref(), effort.as_deref());
                    self.send_bridge_cmd(UiCommand::SwitchChatModel {
                        provider,
                        model,
                        effort,
                        reset_session: advisory.provider_changed,
                        stop_active: false,
                    });
                } else {
                    self.state.model_switch_pending = Some(pending);
                }
            }
            ModelSwitchEvent::ConfirmSwitch {
                reset_session,
                stop_active,
            } => {
                if let Some(target) = self.state.model_switch_pending.take() {
                    self.state.model_switch_open = false;
                    self.apply_local_model_choice(
                        &target.provider,
                        target.model.as_deref(),
                        target.effort.as_deref(),
                    );
                    self.send_bridge_cmd(UiCommand::SwitchChatModel {
                        provider: target.provider,
                        model: target.model,
                        effort: target.effort,
                        reset_session,
                        stop_active,
                    });
                }
            }
            ModelSwitchEvent::CancelPending => {
                self.state.model_switch_pending = None;
            }
            ModelSwitchEvent::Swarm(ev) => {
                self.handle_swarm_event(ev, cx);
            }
        }
    }

    fn apply_local_model_choice(
        &mut self,
        provider_key: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) {
        let key = crate::model_switch::normalize_provider_key(provider_key).to_string();
        self.state.settings.selected_agent_app =
            crate::model_switch::provider_label(&key).to_string();
        self.state.active_chat_provider = Some(key.clone());
        match model.map(str::trim).filter(|m| !m.is_empty()) {
            Some(m) => {
                self.state
                    .settings
                    .agent_models
                    .insert(key.clone(), m.to_string());
            }
            None => {
                self.state.settings.agent_models.remove(&key);
            }
        }
        match effort.map(str::trim).filter(|e| !e.is_empty()) {
            Some(e) => {
                self.state.settings.agent_efforts.insert(key, e.to_string());
            }
            None => {
                self.state.settings.agent_efforts.remove(&key);
            }
        }
    }

    fn handle_swarm_event(
        &mut self,
        event: crate::swarm_sheet::SwarmEvent,
        _cx: &mut Context<Self>,
    ) {
        use crate::swarm_sheet::SwarmEvent;
        match event {
            SwarmEvent::SetSwarmMode(enabled) => {
                self.state.swarm_mode = enabled;
                self.state.swarm_picker = None;
                if enabled {
                    self.state.model_switch_pending = None;
                    crate::swarm_sheet::ensure_default_slots(&mut self.state);
                    self.send_bridge_cmd(UiCommand::RefreshAgentModels);
                }
            }
            SwarmEvent::ApplyPreset(preset) => {
                crate::swarm_sheet::apply_swarm_preset(&mut self.state, preset);
            }
            SwarmEvent::TogglePicker { slot_id, field } => {
                let closing = self
                    .state
                    .swarm_picker
                    .as_ref()
                    .is_some_and(|p| p.slot_id == slot_id && p.field == field);
                self.state.swarm_picker = if closing {
                    None
                } else {
                    Some(crate::state::SwarmSlotPicker { slot_id, field })
                };
            }
            SwarmEvent::SelectRole { slot_id, role } => {
                if let Some(slot) = self.state.swarm_slots.iter_mut().find(|s| s.id == slot_id) {
                    crate::swarm_sheet::select_slot_role(slot, &role);
                }
                self.state.swarm_picker = None;
            }
            SwarmEvent::SelectProvider { slot_id, provider } => {
                if let Some(slot) = self.state.swarm_slots.iter_mut().find(|s| s.id == slot_id) {
                    crate::swarm_sheet::select_slot_provider(slot, &provider);
                }
                self.state.swarm_picker = None;
            }
            SwarmEvent::SelectModel { slot_id, model } => {
                if let Some(slot) = self.state.swarm_slots.iter_mut().find(|s| s.id == slot_id) {
                    crate::swarm_sheet::select_slot_model(slot, model);
                }
                self.state.swarm_picker = None;
            }
            SwarmEvent::AddAgent => {
                crate::swarm_sheet::add_swarm_slot(&mut self.state);
                self.state.swarm_picker = None;
            }
            SwarmEvent::RemoveAgent(slot_id) => {
                crate::swarm_sheet::remove_swarm_slot(&mut self.state, &slot_id);
            }
            SwarmEvent::ToggleExpandWorker(worker_id) => {
                let same = self.state.swarm_expanded_worker.as_deref() == Some(worker_id.as_str());
                self.state.swarm_expanded_worker = if same { None } else { Some(worker_id) };
            }
            SwarmEvent::SetSteerTarget(target) => {
                self.state.swarm_steer_target = target;
            }
            SwarmEvent::PauseWorker(worker_id) => {
                self.send_bridge_cmd(UiCommand::SteerSwarm {
                    worker_id: Some(worker_id),
                    note: "Pause after current step.".to_string(),
                });
            }
            SwarmEvent::StopWorker(worker_id) => {
                if self.state.swarm_steer_target.as_deref() == Some(worker_id.as_str()) {
                    self.state.swarm_steer_target = None;
                }
                self.send_bridge_cmd(UiCommand::StopSwarmWorker { worker_id });
            }
            SwarmEvent::StopAll => {
                self.state.swarm_steer_target = None;
                self.send_bridge_cmd(UiCommand::StopAllSwarm);
            }
            SwarmEvent::DismissFinished => {
                if let Some(session) = &self.state.swarm_session {
                    self.state.swarm_strip_dismissed_id = Some(session.id.clone());
                }
                self.state.swarm_expanded_worker = None;
                self.state.swarm_steer_target = None;
            }
        }
    }

    fn handle_recorder_event(
        &mut self,
        event: crate::recorder_popover::RecorderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::recorder_popover::RecorderEvent;
        match event {
            RecorderEvent::TogglePopover => {
                self.state.recorder_popover_open = !self.state.recorder_popover_open;
                if self.state.recorder_popover_open {
                    self.state.model_switch_open = false;
                    self.state.recorder_error = None;
                    if !self.state.recorder_snapshot.active && !self.state.recording {
                        self.state.recorder_loading = true;
                        self.send_bridge_cmd(UiCommand::ProbeRecorder);
                    }
                }
            }
            RecorderEvent::ClosePopover => {
                self.state.recorder_popover_open = false;
            }
            RecorderEvent::RecheckPermissions => {
                self.state.recorder_loading = true;
                self.state.recorder_error = None;
                self.send_bridge_cmd(UiCommand::ProbeRecorder);
            }
            RecorderEvent::OpenScreenSettings => {
                let _ = kino_platform::open_permission_settings(
                    kino_platform::PermissionKind::ScreenRecording,
                );
            }
            RecorderEvent::SetTargetMode(mode) => {
                self.state.recorder_target_mode = mode;
                self.state.recorder_selected_target_id = match mode {
                    crate::state::RecorderTargetMode::Window => {
                        self.state.recorder_windows.first().map(|t| t.id)
                    }
                    crate::state::RecorderTargetMode::Display => self
                        .state
                        .recorder_displays
                        .iter()
                        .find(|d| d.main)
                        .or_else(|| self.state.recorder_displays.first())
                        .map(|t| t.id),
                };
            }
            RecorderEvent::SelectTarget(id) => {
                self.state.recorder_selected_target_id = Some(id);
            }
            RecorderEvent::ToggleSystemAudio => {
                self.state.recorder_system_audio = !self.state.recorder_system_audio;
            }
            RecorderEvent::ToggleMic => {
                self.state.recorder_mic = !self.state.recorder_mic;
            }
            RecorderEvent::StartRecording => {
                self.use_recording = false;
                let mode = self.state.recorder_target_mode;
                let selected_id = self
                    .state
                    .recorder_selected_target_id
                    .or_else(|| match mode {
                        crate::state::RecorderTargetMode::Window => {
                            self.state.recorder_windows.first().map(|t| t.id)
                        }
                        crate::state::RecorderTargetMode::Display => self
                            .state
                            .recorder_displays
                            .iter()
                            .find(|d| d.main)
                            .or_else(|| self.state.recorder_displays.first())
                            .map(|t| t.id),
                    });
                let target = match (mode, selected_id) {
                    (crate::state::RecorderTargetMode::Window, Some(id)) => {
                        serde_json::json!({ "window": id })
                    }
                    (crate::state::RecorderTargetMode::Display, Some(id)) => {
                        serde_json::json!({ "display": id })
                    }
                    _ => serde_json::json!({ "display": "main" }),
                };
                let name = (!self.state.recorder_name_draft.trim().is_empty())
                    .then(|| self.state.recorder_name_draft.trim().to_string());
                self.send_bridge_cmd(UiCommand::StartRecording {
                    target,
                    audio: self.state.recorder_system_audio,
                    mic: self.state.recorder_mic,
                    name,
                });
            }
            RecorderEvent::SendMark => {
                let label = format!("Mark {}", self.state.recorder_snapshot.marks + 1);
                self.send_bridge_cmd(UiCommand::MarkRecording { label });
            }
            RecorderEvent::PauseResume { pause } => {
                self.send_bridge_cmd(UiCommand::PauseResumeRecording { pause });
            }
            RecorderEvent::StopRecording => {
                self.use_recording = self.state.recorder_snapshot.active;
                self.send_bridge_cmd(UiCommand::StopRecording);
            }
            RecorderEvent::UseLastInChat => {
                self.use_last_recording();
                self.focus_text_field(self.active_field, window, cx);
            }
            RecorderEvent::DismissLastSaved => {
                self.state.recorder_snapshot.last_saved_name = None;
                self.state.recorder_snapshot.last_saved_media_id = None;
                self.state.recorder_snapshot.last_saved_src = None;
                self.send_bridge_cmd(UiCommand::DismissLastRecording);
            }
        }
    }

    /// Names the newest recording in the prompt: Home's for a new video, else the chat's.
    fn use_last_recording(&mut self) {
        let Some(name) = self.state.recorder_snapshot.last_saved_name.clone() else {
            return;
        };
        let on_home = self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode == StageMode::NewVideo;
        let (draft, field) = if on_home {
            let prompt = &mut self.state.new_video_prompt;
            (prompt, ActiveTextField::NewVideoPrompt)
        } else {
            self.state.drawer_open = true;
            self.state.drawer_idle_rail = false;
            (&mut self.chat_draft, ActiveTextField::ChatComposer)
        };
        if !draft.trim().is_empty() {
            draft.push(' ');
        }
        draft.push_str(&format!("Use the screen recording \"{name}\"."));
        self.active_field = field;
        self.pending_focus_window = true;
        self.state.recorder_popover_open = false;
    }

    fn handle_timeline_event(&mut self, event: TimelineEvent, cx: &mut Context<Self>) {
        match event {
            TimelineEvent::SeekTo(secs) => {
                self.seek_to(secs);
            }
            TimelineEvent::DragPlayhead { secs, reach, free } => {
                let rest = (!free).then(|| self.state.cut_near(secs, reach)).flatten();
                if rest.is_some() && rest != self.timeline_glide.rests_on {
                    crate::cinema::tap(crate::cinema::Tap::Align, cx);
                }
                self.timeline_glide.rests_on = rest;
                self.seek_to(rest.unwrap_or(secs));
            }
            TimelineEvent::ZoomBy(by) => self.zoom_timeline(by),
            TimelineEvent::PanBy(delta) => {
                let next = self.state.playhead_secs + delta;
                self.seek_to(next);
            }
            TimelineEvent::SelectLayer { id, toggle, range } => {
                self.timeline_context_menu = None;
                self.timeline_selection_active = true;
                if range
                    && let Some(anchor) = self.selection_anchor_layer.as_deref()
                    && let (Some(a), Some(b)) = (
                        self.state.layers.iter().position(|l| l.id == anchor),
                        self.state.layers.iter().position(|l| l.id == id),
                    )
                {
                    let (lo, hi) = (a.min(b), a.max(b));
                    for (i, layer) in self.state.layers.iter_mut().enumerate() {
                        if i >= lo && i <= hi {
                            layer.selected = true;
                        } else if !toggle {
                            layer.selected = false;
                        }
                    }
                } else if toggle {
                    if let Some(layer) = self.state.layers.iter_mut().find(|l| l.id == id) {
                        layer.selected = !layer.selected;
                    }
                    self.selection_anchor_layer = Some(id);
                } else {
                    for layer in &mut self.state.layers {
                        layer.selected = layer.id == id;
                    }
                    for shot in &mut self.state.storyboard {
                        shot.selected = false;
                    }
                    self.selection_anchor_layer = Some(id);
                }
                self.timeline_selection_active = self.state.layers.iter().any(|l| l.selected)
                    || self.state.storyboard.iter().any(|s| s.selected);
            }
            TimelineEvent::SelectShot { idx, toggle, range } => {
                self.timeline_context_menu = None;
                self.timeline_selection_active = true;
                if range
                    && let Some(a) = self.selection_anchor_shot
                    && a < self.state.storyboard.len()
                    && idx < self.state.storyboard.len()
                {
                    let (lo, hi) = (a.min(idx), a.max(idx));
                    for (i, shot) in self.state.storyboard.iter_mut().enumerate() {
                        if i >= lo && i <= hi {
                            shot.selected = true;
                        } else if !toggle {
                            shot.selected = false;
                        }
                    }
                } else if toggle {
                    if let Some(shot) = self.state.storyboard.get_mut(idx) {
                        shot.selected = !shot.selected;
                    }
                    self.selection_anchor_shot = Some(idx);
                } else {
                    for (i, shot) in self.state.storyboard.iter_mut().enumerate() {
                        shot.selected = i == idx;
                    }
                    for layer in &mut self.state.layers {
                        layer.selected = false;
                    }
                    self.selection_anchor_shot = Some(idx);
                }
                self.timeline_selection_active = self.state.layers.iter().any(|l| l.selected)
                    || self.state.storyboard.iter().any(|s| s.selected);
            }
            TimelineEvent::SelectMarquee {
                layer_ids,
                shot_indices,
                additive,
            } => {
                self.timeline_context_menu = None;
                for layer in &mut self.state.layers {
                    let hit = layer_ids.iter().any(|id| id == &layer.id);
                    layer.selected = if additive { layer.selected || hit } else { hit };
                }
                for (i, shot) in self.state.storyboard.iter_mut().enumerate() {
                    let hit = shot_indices.contains(&i);
                    shot.selected = if additive { shot.selected || hit } else { hit };
                }
                self.timeline_selection_active = self.state.layers.iter().any(|l| l.selected)
                    || self.state.storyboard.iter().any(|s| s.selected);
            }
            TimelineEvent::ClearSelection => {
                self.timeline_context_menu = None;
                self.timeline_selection_active = false;
                for layer in &mut self.state.layers {
                    layer.selected = false;
                }
                for shot in &mut self.state.storyboard {
                    shot.selected = false;
                }
            }
            TimelineEvent::StartClipDrag {
                kind,
                start_pointer_x,
                track_w,
                view_dur,
                ..
            } => {
                self.timeline_context_menu = None;
                self.timeline_drag = Some(ActiveTimelineDrag {
                    kind,
                    start_pointer_x,
                    track_w,
                    view_dur,
                    delta_secs: 0.0,
                    snap_time: None,
                    target_shot_index: None,
                });
            }
            TimelineEvent::StartMarquee {
                start_x,
                start_y,
                additive,
                ..
            } => {
                self.timeline_context_menu = None;
                let base_layers = if additive {
                    self.state
                        .layers
                        .iter()
                        .filter(|l| l.selected)
                        .map(|l| l.id.clone())
                        .collect()
                } else {
                    Vec::new()
                };
                let base_shots = if additive {
                    self.state
                        .storyboard
                        .iter()
                        .filter(|s| s.selected)
                        .map(|s| s.id.clone())
                        .collect()
                } else {
                    Vec::new()
                };
                self.timeline_marquee = Some(ActiveMarquee {
                    start_x,
                    start_y,
                    cur_x: start_x,
                    cur_y: start_y,
                    additive,
                    base_layers,
                    base_shots,
                });
            }
            TimelineEvent::OpenContextMenu {
                pos_x,
                pos_y,
                target_layer,
                target_shot,
            } => {
                if let Some(ref lid) = target_layer {
                    let already = self.state.layers.iter().any(|l| l.id == *lid && l.selected);
                    if !self.timeline_selection_active || !already {
                        for layer in &mut self.state.layers {
                            layer.selected = layer.id == *lid;
                        }
                        for shot in &mut self.state.storyboard {
                            shot.selected = false;
                        }
                    }
                    self.timeline_selection_active = true;
                } else if let Some(idx) = target_shot {
                    let already = self.state.storyboard.get(idx).is_some_and(|s| s.selected);
                    if !self.timeline_selection_active || !already {
                        for (i, shot) in self.state.storyboard.iter_mut().enumerate() {
                            shot.selected = i == idx;
                        }
                        for layer in &mut self.state.layers {
                            layer.selected = false;
                        }
                    }
                    self.timeline_selection_active = true;
                }
                self.timeline_context_menu = Some(TimelineContextMenu {
                    pos_x,
                    pos_y,
                    target_layer,
                    target_shot,
                });
            }
            TimelineEvent::CloseContextMenu => {
                self.timeline_context_menu = None;
            }
            TimelineEvent::DeleteSelected => {
                self.timeline_context_menu = None;
                let layer_ids: Vec<String> = self
                    .state
                    .layers
                    .iter()
                    .filter(|l| l.selected)
                    .map(|l| l.id.clone())
                    .collect();
                let shot_ids: Vec<String> = self
                    .state
                    .storyboard
                    .iter()
                    .filter(|s| s.selected)
                    .map(|s| s.id.clone())
                    .collect();
                if !layer_ids.is_empty() {
                    let count = layer_ids.len();
                    self.state.layers.retain(|l| !layer_ids.contains(&l.id));
                    self.state.status_flash = Some(if count == 1 {
                        "Deleted 1 clip.".to_string()
                    } else {
                        format!("Deleted {count} clips.")
                    });
                    self.send_bridge_cmd(UiCommand::TimelineEdit(
                        kino_agent::timeline_edit::TimelineEditOp::DeleteLayers {
                            scene_index: self.state.active_scene_index,
                            layer_ids,
                        },
                    ));
                    self.timeline_selection_active =
                        self.state.storyboard.iter().any(|s| s.selected);
                } else if !shot_ids.is_empty() {
                    if self.state.storyboard.len() <= shot_ids.len() {
                        self.state.status_flash = Some("Cannot delete the last shot.".to_string());
                    } else {
                        let count = shot_ids.len();
                        self.state.storyboard.retain(|s| !shot_ids.contains(&s.id));
                        self.state.status_flash = Some(if count == 1 {
                            "Deleted 1 shot.".to_string()
                        } else {
                            format!("Deleted {count} shots.")
                        });
                        self.send_bridge_cmd(UiCommand::TimelineEdit(
                            kino_agent::timeline_edit::TimelineEditOp::DeleteShots { shot_ids },
                        ));
                        self.timeline_selection_active = false;
                    }
                }
            }
            TimelineEvent::SplitSelected => {
                self.timeline_context_menu = None;
                let t = self.state.playhead_secs;
                let layer_ids: Vec<String> = self
                    .state
                    .layers
                    .iter()
                    .filter(|l| l.selected && t > l.start_secs + 0.05 && t < l.end_secs - 0.05)
                    .map(|l| l.id.clone())
                    .collect();
                if layer_ids.is_empty() {
                    self.state.status_flash =
                        Some("Move the playhead inside a selected clip to split it.".to_string());
                    return;
                }
                let mut additions = Vec::new();
                for layer in &mut self.state.layers {
                    if layer_ids.contains(&layer.id) {
                        let orig_end = layer.end_secs;
                        layer.end_secs = t;
                        let mut right = layer.clone();
                        right.id = format!("{}-split", layer.id);
                        right.name = format!("{} 2", layer.name);
                        right.start_secs = t;
                        right.end_secs = orig_end;
                        right.selected = true;
                        layer.selected = false;
                        additions.push(right);
                    }
                }
                self.state.layers.extend(additions);
                self.state.status_flash = Some(if layer_ids.len() == 1 {
                    "Split clip.".to_string()
                } else {
                    format!("Split {} clips.", layer_ids.len())
                });
                self.send_bridge_cmd(UiCommand::TimelineEdit(
                    kino_agent::timeline_edit::TimelineEditOp::SplitLayers {
                        scene_index: self.state.active_scene_index,
                        layer_ids,
                        at_secs: t,
                    },
                ));
            }
            TimelineEvent::DuplicateSelected => {
                self.timeline_context_menu = None;
                let layer_ids: Vec<String> = self
                    .state
                    .layers
                    .iter()
                    .filter(|l| l.selected)
                    .map(|l| l.id.clone())
                    .collect();
                let shot_ids: Vec<String> = self
                    .state
                    .storyboard
                    .iter()
                    .filter(|s| s.selected)
                    .map(|s| s.id.clone())
                    .collect();
                if !layer_ids.is_empty() {
                    let count = layer_ids.len();
                    let copies: Vec<_> = self
                        .state
                        .layers
                        .iter()
                        .filter(|l| layer_ids.contains(&l.id))
                        .cloned()
                        .map(|mut c| {
                            c.id = format!("{}-copy", c.id);
                            c.name = format!("{} copy", c.name);
                            c.selected = true;
                            c
                        })
                        .collect();
                    for l in &mut self.state.layers {
                        l.selected = false;
                    }
                    self.state.layers.extend(copies);
                    self.state.status_flash = Some(if count == 1 {
                        "Duplicated clip.".to_string()
                    } else {
                        format!("Duplicated {count} clips.")
                    });
                    self.send_bridge_cmd(UiCommand::TimelineEdit(
                        kino_agent::timeline_edit::TimelineEditOp::DuplicateLayers {
                            scene_index: self.state.active_scene_index,
                            layer_ids,
                        },
                    ));
                } else if !shot_ids.is_empty() {
                    let count = shot_ids.len();
                    self.state.status_flash = Some(if count == 1 {
                        "Duplicated shot.".to_string()
                    } else {
                        format!("Duplicated {count} shots.")
                    });
                    self.send_bridge_cmd(UiCommand::TimelineEdit(
                        kino_agent::timeline_edit::TimelineEditOp::DuplicateShots { shot_ids },
                    ));
                }
            }
            TimelineEvent::ToggleMuteSelected => {
                self.timeline_context_menu = None;
                let layer_ids: Vec<String> = self
                    .state
                    .layers
                    .iter()
                    .filter(|l| l.selected)
                    .map(|l| l.id.clone())
                    .collect();
                if layer_ids.is_empty() {
                    return;
                }
                let all_audio = self
                    .state
                    .layers
                    .iter()
                    .filter(|l| l.selected)
                    .all(|l| l.kind == crate::state::LayerKind::Audio);
                let next_muted = self.state.layers.iter().any(|l| l.selected && !l.muted);
                for layer in &mut self.state.layers {
                    if layer.selected {
                        layer.muted = next_muted;
                    }
                }
                self.state.status_flash = Some(match (all_audio, next_muted) {
                    (true, true) => "Muted selected.".to_string(),
                    (true, false) => "Unmuted selected.".to_string(),
                    (false, true) => "Hidden selected.".to_string(),
                    (false, false) => "Shown selected.".to_string(),
                });
                self.send_bridge_cmd(UiCommand::TimelineEdit(
                    kino_agent::timeline_edit::TimelineEditOp::ToggleMuteLayers {
                        scene_index: self.state.active_scene_index,
                        layer_ids,
                        muted: next_muted,
                    },
                ));
            }
            TimelineEvent::AskAgentAboutSelected => {
                self.timeline_context_menu = None;
                let mut items = Vec::new();
                for layer in &self.state.layers {
                    if layer.selected {
                        items.push(crate::state::PointedTimelineItem {
                            id: layer.id.clone(),
                            name: layer.name.clone(),
                            is_shot: false,
                        });
                    }
                }
                for shot in &self.state.storyboard {
                    if shot.selected {
                        items.push(crate::state::PointedTimelineItem {
                            id: shot.id.clone(),
                            name: shot.title.clone(),
                            is_shot: true,
                        });
                    }
                }
                self.state.pointed_items = items;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                self.active_field = ActiveTextField::ChatComposer;
                self.pending_focus_window = true;
            }
            TimelineEvent::MarkSeen => {
                crate::turn_review::mark_seen(&mut self.state);
            }
            TimelineEvent::PointRange(start, end) => {
                self.state.pointed_range = Some((start, end));
            }
            TimelineEvent::ClearRange => self.state.pointed_range = None,
            TimelineEvent::NoteRange => {
                // The note box opens on the pointed range, as a note on a frame does.
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                self.state.chat_notes_only = true;
                self.comment_on_frame = true;
                self.active_field = ActiveTextField::ChatComposer;
                self.pending_focus_window = true;
            }
        }
    }

    fn commit_timeline_drag(&mut self, drag: ActiveTimelineDrag) {
        if let ClipDragKind::ReorderShot { shot_id, orig_idx } = drag.kind {
            let Some(raw_target) = drag.target_shot_index else {
                return;
            };
            let target_index = if raw_target > orig_idx {
                raw_target.saturating_sub(1)
            } else {
                raw_target
            }
            .min(self.state.storyboard.len().saturating_sub(1));
            if target_index == orig_idx {
                return;
            }
            if let Some(pos) = self.state.storyboard.iter().position(|s| s.id == shot_id) {
                let shot = self.state.storyboard.remove(pos);
                self.state.storyboard.insert(target_index, shot);
            }
            self.state.status_flash = Some("Reordered shot.".to_string());
            self.send_bridge_cmd(UiCommand::TimelineEdit(
                kino_agent::timeline_edit::TimelineEditOp::ReorderShot {
                    shot_id,
                    target_index,
                },
            ));
            return;
        }
        if drag.delta_secs.abs() < 0.01 {
            return;
        }
        match drag.kind {
            ClipDragKind::MoveSelectedLayers => {
                let layer_ids: Vec<String> = self
                    .state
                    .layers
                    .iter()
                    .filter(|l| l.selected)
                    .map(|l| l.id.clone())
                    .collect();
                if layer_ids.is_empty() {
                    return;
                }
                let min_start = self
                    .state
                    .layers
                    .iter()
                    .filter(|l| l.selected)
                    .map(|l| l.start_secs)
                    .fold(f64::INFINITY, f64::min);
                let actual_delta = drag.delta_secs.max(-min_start);
                if actual_delta.abs() < 0.01 {
                    return;
                }
                for layer in &mut self.state.layers {
                    if layer.selected {
                        let dur = (layer.end_secs - layer.start_secs).max(0.1);
                        layer.start_secs = (layer.start_secs + actual_delta).max(0.0);
                        layer.end_secs = layer.start_secs + dur;
                    }
                }
                self.state.status_flash = Some(if layer_ids.len() == 1 {
                    "Moved clip.".to_string()
                } else {
                    format!("Moved {} clips.", layer_ids.len())
                });
                self.send_bridge_cmd(UiCommand::TimelineEdit(
                    kino_agent::timeline_edit::TimelineEditOp::MoveLayers {
                        scene_index: self.state.active_scene_index,
                        layer_ids,
                        delta_secs: actual_delta,
                    },
                ));
            }
            ClipDragKind::TrimLayer {
                layer_id,
                edge,
                orig_start,
                orig_end,
            } => {
                let (new_start, new_end) = match edge {
                    kino_agent::timeline_edit::TrimEdge::Start => {
                        let s =
                            (orig_start + drag.delta_secs).clamp(0.0, (orig_end - 0.1).max(0.0));
                        (s, orig_end)
                    }
                    kino_agent::timeline_edit::TrimEdge::End => {
                        let e = (orig_end + drag.delta_secs).max(orig_start + 0.1);
                        (orig_start, e)
                    }
                };
                if let Some(layer) = self.state.layers.iter_mut().find(|l| l.id == layer_id) {
                    layer.start_secs = new_start;
                    layer.end_secs = new_end;
                }
                self.state.status_flash = Some("Trimmed clip.".to_string());
                self.send_bridge_cmd(UiCommand::TimelineEdit(
                    kino_agent::timeline_edit::TimelineEditOp::TrimLayer {
                        scene_index: self.state.active_scene_index,
                        layer_id,
                        new_start,
                        new_end,
                        edge,
                    },
                ));
            }
            ClipDragKind::TrimShot { shot_id, orig_dur } => {
                let new_duration = (orig_dur + drag.delta_secs).clamp(0.2, 600.0);
                if (new_duration - orig_dur).abs() < 0.01 {
                    return;
                }
                if let Some(shot) = self.state.storyboard.iter_mut().find(|s| s.id == shot_id) {
                    shot.duration_secs = new_duration;
                }
                self.state.status_flash = Some("Trimmed shot.".to_string());
                self.send_bridge_cmd(UiCommand::TimelineEdit(
                    kino_agent::timeline_edit::TimelineEditOp::TrimShot {
                        shot_id,
                        new_duration,
                    },
                ));
            }
            ClipDragKind::ReorderShot { .. } => {}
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
            StageEvent::SeekFraction(frac) => {
                let dur = self.state.project.duration_secs.max(0.1);
                self.seek_to((frac.clamp(0.0, 1.0)) * dur);
            }
            StageEvent::ToggleLoop => {
                self.loop_playback = !self.loop_playback;
                self.state.status_flash = Some(if self.loop_playback {
                    "Loop playback on.".to_string()
                } else {
                    "Loop playback off.".to_string()
                });
            }
            StageEvent::ToggleSafeArea => {
                self.show_safe_area = !self.show_safe_area;
            }
            StageEvent::ToggleGrid => {
                self.show_grid = !self.show_grid;
            }
            StageEvent::ToggleBounds => {
                self.show_bounds = !self.show_bounds;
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
                self.state.status_flash = Some("Stopped saving.".to_string());
                self.send_bridge_cmd(UiCommand::CancelRender);
            }
            StageEvent::PlayFromStart => self.play_from_start(cx),
            StageEvent::FullScreen => self.state.stage_maximized = true,
            StageEvent::LeaveFilm => self.leave_film(cx),
            StageEvent::RevealDoneRender => self.reveal_done_render(),
            StageEvent::OpenShare => {
                self.state.overlay = OverlayState::Share;
                self.active_field = ActiveTextField::ShareLabel;
                self.pending_focus_window = true;
            }
            StageEvent::ReleaseHold => {
                self.state.held = false;
                self.send_bridge_cmd(UiCommand::ToggleHold { held: false });
            }
            StageEvent::AddFrameNote => {
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                self.state.chat_notes_only = true;
                self.comment_on_frame = true;
                self.active_field = ActiveTextField::ChatComposer;
                self.pending_focus_window = true;
            }
            StageEvent::PinSpot(x, y) => {
                // A second click on the same spot takes the pin away.
                let same = self
                    .state
                    .pointed_spot
                    .is_some_and(|(px, py)| (px - x).abs() < 0.01 && (py - y).abs() < 0.01);
                self.state.pointed_spot = (!same).then_some((x, y));
                self.active_field = ActiveTextField::ChatComposer;
                self.pending_focus_window = true;
            }
            StageEvent::MarkGoodFrame => self.mark_reaction(ReactionKind::Good),
            StageEvent::MarkBadFrame => self.mark_reaction(ReactionKind::Bad),
            StageEvent::ToggleLockBeat => {
                let t = self
                    .state
                    .locked_beat_here()
                    .unwrap_or(self.state.playhead_secs);
                let ts = format_moment(t);
                let locked = self.state.toggle_lock_beat(t);
                if locked {
                    self.state.status_flash = Some(format!("Locked the shot at {ts}."));
                    self.send_bridge_cmd(self.reaction_cmd(ReactionKind::Good));
                } else {
                    self.state.status_flash = Some(format!("Unlocked the shot at {ts}."));
                }
            }
            StageEvent::ToggleRedoPopover => {
                self.state.redo_popover_open = !self.state.redo_popover_open;
                self.redo_popover_anim.animate_popover(
                    self.state.redo_popover_open,
                    crate::motion::now(),
                    self.state.settings.reduce_motion,
                );
            }
            StageEvent::RedoWithReason(reason) => {
                let t = self.state.playhead_secs;
                let ts = format_moment(t);
                self.state.redo_popover_open = false;
                self.redo_popover_anim.animate_popover(
                    false,
                    crate::motion::now(),
                    self.state.settings.reduce_motion,
                );
                let msg = format!("Redo around {ts}: {reason}.");
                self.state.status_flash = Some(format!("Asked agent to redo {ts} ({reason})."));
                self.state.chat_messages.push(ChatMessage {
                    id: format!("msg-redo-{}", self.state.chat_messages.len() + 1),
                    sender: "You".to_string(),
                    is_user: true,
                    text: msg.clone(),
                    timestamp_label: "Now".to_string(),
                    frame_time_secs: Some(t),
                    is_frame_note: true,
                    work_steps: Vec::new(),
                    project_rev: Some(self.state.project.rev),
                });
                self.send_bridge_cmd(self.reaction_cmd(ReactionKind::Bad));
                self.send_bridge_cmd(UiCommand::SendChat {
                    text: msg,
                    frame_time: Some(t),
                });
            }
            StageEvent::RedoSayWhy => {
                let ts = format_moment(self.state.playhead_secs);
                self.state.redo_popover_open = false;
                self.redo_popover_anim.animate_popover(
                    false,
                    crate::motion::now(),
                    self.state.settings.reduce_motion,
                );
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                self.comment_on_frame = true;
                if self.chat_draft.trim().is_empty() {
                    self.chat_draft = format!("Redo around {ts}: ");
                }
                self.active_field = ActiveTextField::ChatComposer;
                self.pending_focus_window = true;
            }
            StageEvent::ReturnToYourVideo => {
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::Live;
                self.sync_ambient_player(cx);
            }
            StageEvent::SubmitNewVideo => {
                self.active_field = ActiveTextField::None;
                self.submit_new_video(cx);
            }
            StageEvent::ToggleHomeTool(id) => {
                self.set_new_video_popover(NewVideoPopover::None);
                self.toggle_tool(&id);
                self.active_field = ActiveTextField::NewVideoPrompt;
                self.pending_focus_window = true;
            }
            StageEvent::OpenHomeTools => {
                if self.state.tools_open {
                    self.close_tools(true);
                } else {
                    self.open_tools();
                }
            }
            StageEvent::CycleFormat => {
                self.state.new_video_aspect = match self.state.new_video_aspect.as_str() {
                    "16:9" => "9:16".to_string(),
                    "9:16" => "1:1".to_string(),
                    "1:1" => "4:5".to_string(),
                    _ => "16:9".to_string(),
                };
                self.state.new_video_format = format!(
                    "{} {}",
                    self.state.new_video_aspect, self.state.new_video_resolution
                );
            }
            StageEvent::AttachFile => {
                self.set_new_video_popover(NewVideoPopover::None);
                self.open_native_attach_dialog(cx);
            }
            StageEvent::RemoveAttachment(idx) => {
                if idx < self.state.new_video_attachments.len() {
                    self.state.new_video_attachments.remove(idx);
                }
            }
            StageEvent::ToggleNewVideoPopover(pop) => {
                // The press that began this click already closed the menu (click outside),
                // so a click on the menu's own button means "close", not "open again".
                let was_open = pop != NewVideoPopover::None
                    && self.new_video_popover_at_press.take() == Some(pop);
                let next = if self.state.new_video_popover == pop || was_open {
                    NewVideoPopover::None
                } else {
                    pop
                };
                if next == NewVideoPopover::Agent {
                    // Show the selected app's models; ask the apps for fresh lists if stale.
                    self.state.new_video_model_app =
                        Some(self.state.settings.selected_agent_app.clone());
                    self.send_bridge_cmd(UiCommand::RefreshAgentModels);
                }
                self.set_new_video_popover(next);
            }
            StageEvent::ShowAgentModels(app) => {
                self.agent_hover_task = None;
                self.state.new_video_model_app = Some(app);
            }
            StageEvent::PointAgentModels(app) => {
                if self.state.new_video_model_app.as_deref() == Some(app.as_str()) {
                    self.agent_hover_task = None;
                    return;
                }
                self.agent_hover_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(crate::new_video::AGENT_HOVER_REST)
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.agent_hover_task = None;
                        if view.state.new_video_popover == NewVideoPopover::Agent {
                            view.state.new_video_model_app = Some(app);
                            cx.notify();
                        }
                    });
                }));
            }
            StageEvent::SelectAgentModel { app, model } => {
                let kind = crate::new_video::agent_kind_key(&app);
                match model {
                    Some(model) => self
                        .state
                        .settings
                        .agent_models
                        .insert(kind.to_string(), model),
                    None => self.state.settings.agent_models.remove(kind),
                };
                // A model with effort levels keeps the menu open, so its level is one click on.
                let has_levels = crate::new_video::effort_levels(&self.state, &app).is_some();
                self.state.settings.selected_agent_app = app;
                if !has_levels {
                    self.set_new_video_popover(NewVideoPopover::None);
                }
                self.send_settings_sync();
            }
            StageEvent::SelectAgentEffort { app, effort } => {
                let kind = crate::new_video::agent_kind_key(&app);
                match effort {
                    Some(effort) => self
                        .state
                        .settings
                        .agent_efforts
                        .insert(kind.to_string(), effort),
                    None => self.state.settings.agent_efforts.remove(kind),
                };
                // The menu stays open so the effort slider's knob is seen gliding, and a drag
                // across the stops keeps going.
                self.state.settings.selected_agent_app = app;
                self.send_settings_sync();
                cx.notify();
            }
            StageEvent::SelectAspect(aspect) => {
                self.state.new_video_aspect = aspect;
                self.state.new_video_format = format!(
                    "{} {}",
                    self.state.new_video_aspect, self.state.new_video_resolution
                );
            }
            StageEvent::SelectResolution(res) => {
                self.state.new_video_resolution = res;
                self.state.new_video_format = format!(
                    "{} {}",
                    self.state.new_video_aspect, self.state.new_video_resolution
                );
                self.set_new_video_popover(NewVideoPopover::None);
            }
            StageEvent::SelectFps(fps) => {
                self.state.new_video_fps = fps;
                self.set_new_video_popover(NewVideoPopover::None);
            }
            StageEvent::SelectNewVideoAgent(agent) => {
                // The menu stays open on the picked app's models, so its model and effort are
                // the next click.
                self.state.new_video_model_app = Some(agent.clone());
                self.state.settings.selected_agent_app = agent;
                self.send_settings_sync();
                cx.notify();
            }
            StageEvent::OpenMcpSettings => {
                self.set_new_video_popover(NewVideoPopover::None);
                self.state.screen = AppScreen::Settings(SettingsSection::Agents);
                self.sync_ambient_player(cx);
            }
            StageEvent::Swarm(ev) => {
                self.handle_swarm_event(ev, cx);
                cx.notify();
            }
            StageEvent::DismissUnlockBanner => {
                self.state.stage_unlock_banner = None;
            }
            StageEvent::AlwaysAllowDecision => {
                let flash = "Always allowed.".to_string();
                self.send_answer(None, Some(true), true, None, flash);
            }
            StageEvent::JudgeBothBad => {
                self.answer_open_decision(
                    None,
                    Some(false),
                    Some("both-bad".to_string()),
                    "Marked neither as a fit.".to_string(),
                );
            }
            StageEvent::SkipDecision => {
                self.state.decision = None;
                self.state.stage_mode = StageMode::Live;
                self.state.status_flash = Some("Skipped comparison for now.".to_string());
            }
            StageEvent::DecisionYourCall => {
                self.answer_open_decision(
                    None,
                    None,
                    Some("Your call".to_string()),
                    "Left this choice to the agent.".to_string(),
                );
            }
            StageEvent::FocusDecisionNote => {
                self.active_field = ActiveTextField::DecisionNote;
                self.pending_focus_window = true;
            }
            StageEvent::FocusStoryboardNote => {
                self.active_field = ActiveTextField::ShotNote;
                self.pending_focus_window = true;
            }
            StageEvent::WatchDecisionOption(idx) => {
                self.watch_choice(idx);
            }
            StageEvent::PickDecisionOption(idx) => {
                let picked = self
                    .state
                    .decision
                    .as_ref()
                    .and_then(|d| d.options.get(idx))
                    .map(|o| format!("Picked option {}: {}", o.letter, o.title))
                    .unwrap_or_else(|| "That option is gone.".to_string());
                self.answer_open_decision(Some(idx), Some(true), None, picked);
            }
            StageEvent::ApproveDecision { with_note } => {
                let decision = self.state.decision.as_ref();
                let note = decision
                    .filter(|_| with_note)
                    .map(|d| d.note_text.clone())
                    .filter(|s| !s.trim().is_empty());
                // A yes to a round of options is a yes to the one being watched.
                let choice = decision
                    .filter(|d| !d.options.is_empty())
                    .map(|d| d.watched_index);
                self.answer_open_decision(choice, Some(true), note, "Approved.".to_string());
            }
            StageEvent::RejectDecision => {
                self.answer_open_decision(
                    None,
                    Some(false),
                    None,
                    "Sent feedback to Agent.".to_string(),
                );
            }
            StageEvent::ComparePick(which) => {
                self.answer_open_decision(
                    which.checked_sub(1).map(usize::from),
                    Some(true),
                    None,
                    format!("Picked take {which}."),
                );
            }
            StageEvent::CompareSame => {
                self.answer_open_decision(
                    None,
                    None,
                    Some("equal".to_string()),
                    "Marked both takes equal.".to_string(),
                );
            }
            StageEvent::CompareSoloAudio(which) => {
                if self.compare_solo_audio == Some(which) {
                    self.compare_solo_audio = None;
                    self.state.status_flash = Some("Playing blended comparison audio.".to_string());
                } else {
                    self.compare_solo_audio = Some(which);
                    if let Some(dec) = &mut self.state.decision {
                        dec.watched_index = usize::from(which.saturating_sub(1));
                    }
                    self.state.status_flash = Some(format!("Solo audio on take {which}."));
                }
            }
            StageEvent::ToggleReferencePreview => {
                if let Some(reference) = &mut self.state.reference {
                    reference.playing = !reference.playing;
                }
                self.sync_playback_loop(cx);
            }
            StageEvent::NextScene => self.step_scene(1),
            StageEvent::SelectStoryboardShot(idx) => {
                let mut accum = 0.0_f64;
                for (i, shot) in self.state.storyboard.iter_mut().enumerate() {
                    shot.selected = i == idx;
                    if i < idx {
                        accum += shot.duration_secs;
                    }
                }
                if let Some(shot) = self.state.storyboard.get(idx) {
                    self.shot_note_draft = shot.note.clone().unwrap_or_default();
                }
                // A storyboard made of the scenes themselves: the shot is its scene.
                let scene = self.state.storyboard.get(idx).and_then(|shot| {
                    self.state
                        .scenes
                        .iter()
                        .position(|scene| scene.id == shot.id)
                });
                match scene {
                    Some(scene) if self.state.scenes.len() > 1 => {
                        self.show_scene(scene);
                        self.seek_to(0.0);
                    }
                    _ => self.seek_to(accum),
                }
            }
            StageEvent::AddStoryboardShotNote(idx) => {
                for (i, shot) in self.state.storyboard.iter_mut().enumerate() {
                    shot.selected = i == idx;
                }
                let trimmed = self.shot_note_draft.trim().to_string();
                if !trimmed.is_empty() {
                    if let Some(shot) = self.state.storyboard.get_mut(idx) {
                        shot.note = Some(trimmed.clone());
                        self.state.status_flash =
                            Some(format!("Saved note on shot {}.", shot.index));
                    }
                    self.shot_note_draft.clear();
                    self.active_field = ActiveTextField::None;
                    self.send_bridge_cmd(UiCommand::SendChat {
                        text: trimmed,
                        frame_time: Some(self.state.playhead_secs),
                    });
                } else if let Some(shot) = self.state.storyboard.get(idx) {
                    self.shot_note_draft = shot.note.clone().unwrap_or_default();
                    self.active_field = ActiveTextField::ShotNote;
                    self.pending_focus_window = true;
                    self.state.status_flash =
                        Some(format!("Note for shot {}: {}", shot.index, shot.title));
                }
            }
        }
    }

    fn handle_projects_event(&mut self, event: ProjectsEvent, cx: &mut Context<Self>) {
        match event {
            ProjectsEvent::SetTrashTab(trashed) => {
                self.state.projects_trash_tab = trashed;
                self.state.projects_filter = if trashed {
                    crate::state::ProjectsFilter::Trash
                } else {
                    crate::state::ProjectsFilter::Mine
                };
            }
            ProjectsEvent::SetFilter(filter) => {
                self.state.projects_filter = filter;
                self.state.projects_trash_tab = filter == crate::state::ProjectsFilter::Trash;
            }
            ProjectsEvent::FocusSearch => {
                self.active_field = ActiveTextField::ProjectsSearch;
                self.pending_focus_window = true;
            }
            ProjectsEvent::ClearSearch => {
                self.state.projects_query.clear();
            }
            ProjectsEvent::NewVideo => {
                self.enter_new_video(cx);
            }
            ProjectsEvent::CloseVault => {
                self.state.home_vault_open = false;
                if self.state.screen == AppScreen::Projects {
                    self.state.screen = AppScreen::YourVideo;
                }
            }
            ProjectsEvent::OpenProject(id) => {
                self.timeline_selection_active = false;
                self.timeline_context_menu = None;
                self.timeline_drag = None;
                self.timeline_marquee = None;
                self.state.pointed_items.clear();
                // The video's picture flies from its card (or the menu row, `SwitchProject`).
                self.page_opening.get_or_insert(Opening::Card);
                // The stage never shows the last video's frame for this one.
                if self
                    .active_document
                    .as_ref()
                    .is_some_and(|document| document.id != id)
                {
                    self.active_document = None;
                    self.last_ask = None;
                    self.retired_images.extend(self.video_image.take());
                }
                self.state.playing = false;
                if let Some(found) = self.state.projects.iter().find(|p| p.id == id).cloned() {
                    self.state.show_project(found);
                }
                // Space plays the video now; it no longer types in Home's prompt.
                self.active_field = ActiveTextField::None;
                self.pending_focus_window = true;
                self.state.home_vault_open = false;
                // Home closes the side panel; a video opened from there shows its chat again.
                if self.state.stage_mode == StageMode::NewVideo {
                    self.state.drawer_open = true;
                    self.state.drawer_idle_rail = false;
                }
                self.state.screen = AppScreen::YourVideo;
                self.state.stage_mode = StageMode::Live;
                self.auto_timeline_applied = false;
                self.timeline_user_toggled = false;
                self.sync_playback_loop(cx);
                self.sync_ambient_player(cx);
                self.send_bridge_cmd(UiCommand::OpenProject { project_id: id });
            }
            ProjectsEvent::DuplicateProject(id) => {
                // No engine, no copy: a card with no project behind it would open nothing.
                if !self.engine_off() {
                    self.state.status_flash = Some("Duplicated video.".to_string());
                    self.send_bridge_cmd(UiCommand::DuplicateProject { project_id: id });
                }
            }
            ProjectsEvent::TrashProject(id) => {
                if self.engine_off() {
                    return;
                }
                if let Some(proj) = self.state.projects.iter_mut().find(|p| p.id == id) {
                    proj.trashed = true;
                }
                self.state.status_flash = Some("Moved video to Trash.".to_string());
                self.send_bridge_cmd(UiCommand::TrashProject { project_id: id });
            }
            ProjectsEvent::RestoreProject(id) => {
                if self.engine_off() {
                    return;
                }
                if let Some(proj) = self.state.projects.iter_mut().find(|p| p.id == id) {
                    proj.trashed = false;
                }
                self.state.status_flash = Some("Restored video.".to_string());
                self.send_bridge_cmd(UiCommand::RestoreProject { project_id: id });
            }
            ProjectsEvent::DeleteProjectForever(id) => {
                if self.engine_off() {
                    return;
                }
                self.state.projects.retain(|p| p.id != id);
                self.state.status_flash = Some("Deleted video permanently.".to_string());
                self.send_bridge_cmd(UiCommand::DeleteProjectForever { project_id: id });
            }
        }
    }

    fn handle_settings_event(
        &mut self,
        event: SettingsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SettingsEvent::SelectSection(sec) => {
                self.state.screen = AppScreen::Settings(sec);
                if sec == SettingsSection::Agents {
                    self.send_bridge_cmd(UiCommand::ReadConnections);
                }
            }
            SettingsEvent::SetThemePreference(pref) => {
                let next_mode = match pref {
                    ThemePreference::Dark => ThemeMode::Dark,
                    ThemePreference::Light => ThemeMode::Light,
                    ThemePreference::System => {
                        let a11y = kino_platform::read_display_accessibility();
                        if a11y.is_dark_appearance {
                            ThemeMode::Dark
                        } else {
                            ThemeMode::Light
                        }
                    }
                };
                if next_mode != self.state.settings.theme_mode {
                    // Capture the current theme frame before switching modes.
                    self.begin_theme_wipe(window, cx);
                }
                self.state.settings.theme_preference = pref;
                self.state.settings.theme_mode = next_mode;
                self.send_settings_sync();
            }
            SettingsEvent::SetStageMode(mode) => {
                self.state.settings.stage_mode = mode;
                // "Keep one" keeps the background on screen now.
                let shown = self.state.settings.stage_theme_id.clone();
                self.show_background(shown);
                self.sync_ambient_player(cx);
                self.send_settings_sync();
            }
            SettingsEvent::SetStageMotion(motion) => {
                self.state.settings.stage_motion = motion;
                self.sync_ambient_player(cx);
                self.send_settings_sync();
            }
            SettingsEvent::PickBackground(id) => {
                // Seven picks within 3 seconds unlock a secret background, if Easter eggs are on.
                let now = crate::motion::now();
                self.edition_click_streak
                    .retain(|t| now.duration_since(*t) < Duration::from_secs(3));
                self.edition_click_streak.push(now);
                if self.edition_click_streak.len() >= 7 && self.state.settings.easter_eggs {
                    self.edition_click_streak.clear();
                    self.unlock_stage_edition(
                        "glass-refraction",
                        "Unlocked secret edition: Glass Refraction.",
                        cx,
                    );
                    return;
                }
                self.state.settings.stage_mode = StageBackgroundMode::Pinned;
                self.show_background(id);
                self.sync_ambient_player(cx);
                self.send_settings_sync();
            }
            SettingsEvent::PickAppIcon(icon) => {
                self.state.settings.app_icon = icon;
                kino_platform::set_dock_icon(icon);
                self.send_settings_sync();
            }
            SettingsEvent::ToggleEasterEggs => {
                self.state.settings.easter_eggs = !self.state.settings.easter_eggs;
                self.send_settings_sync();
            }
            SettingsEvent::SetScrimPct(pct) => {
                let pct = pct.min(70);
                if self.state.settings.scrim_pct != pct {
                    self.state.settings.scrim_pct = pct;
                    self.save_settings_soon(cx);
                }
            }
            SettingsEvent::ToggleReduceMotion => {
                self.state.settings.reduce_motion = !self.state.settings.reduce_motion;
                self.sync_ambient_player(cx);
            }
            SettingsEvent::ToggleReduceTransparency => {
                self.state.settings.reduce_transparency = !self.state.settings.reduce_transparency;
            }
            SettingsEvent::InstallPackFromFolder => {
                self.open_native_pack_folder_dialog(cx);
            }
            SettingsEvent::ToggleBrowsePacks => {
                self.browse_packs_open = !self.browse_packs_open;
            }
            SettingsEvent::InstallCuratedPack(pack_id) => {
                if let Some(pack) = kino_schema::CURATED_STAGE_PACKS
                    .iter()
                    .find(|p| p.id == pack_id)
                {
                    self.state.status_flash = Some(format!("Installing {}...", pack.name));
                    self.send_bridge_cmd(UiCommand::InstallCuratedStageTheme {
                        id: pack.id.to_string(),
                        repo: pack.repo.to_string(),
                        path: pack.path.to_string(),
                    });
                }
            }
            SettingsEvent::UninstallPack(pack_id) => {
                self.state
                    .settings
                    .installed_stage_packs
                    .retain(|p| p.id != pack_id);
                let settings = &self.state.settings;
                if settings.stage_theme_id == pack_id || settings.pinned_stage_id == pack_id {
                    self.show_background("rain-glass".to_string());
                    self.send_settings_sync();
                }
                self.send_bridge_cmd(UiCommand::UninstallStageTheme { id: pack_id });
            }
            SettingsEvent::SelectAgentApp(app) => {
                self.state.settings.selected_agent_app = app;
                self.send_settings_sync();
            }
            SettingsEvent::ToggleAgentToolsRead => {
                self.state.settings.agent_tools_read = !self.state.settings.agent_tools_read;
                self.send_settings_sync();
            }
            SettingsEvent::ToggleChannels => {
                self.state.settings.channels_enabled = !self.state.settings.channels_enabled;
                self.send_settings_sync();
            }
            SettingsEvent::ToggleWebMediaSearch => {
                self.state.settings.web_media_search = !self.state.settings.web_media_search;
                self.send_settings_sync();
            }
            SettingsEvent::CopyMcpConfig => {
                let config = kino_platform::kino_mcp_config(kino_platform::own_program());
                cx.write_to_clipboard(ClipboardItem::new_string(format!("{config:#}")));
                self.state.status_flash = Some("Copied local MCP server config.".to_string());
            }
            SettingsEvent::SaveClaudeDesktopBundle => {
                // Only a click reaches here; Finder stays shut under KINO_NO_OUTSIDE=1.
                let downloads = std::env::var_os("HOME")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_default()
                    .join("Downloads");
                self.state.status_flash = Some(
                    match kino_platform::save_claude_desktop_bundle(&downloads) {
                        Ok(file) => {
                            let _ = kino_platform::reveal_in_finder(&file);
                            "Saved kino.mcpb to Downloads. Open it to add kino to Claude Desktop."
                                .to_string()
                        }
                        Err(err) => format!("Could not save the extension: {err}"),
                    },
                );
            }
            SettingsEvent::OpenMcpInstallLink { app, link } => {
                self.state.status_flash = Some(match kino_platform::open_external_url(&link) {
                    Ok(()) => format!("Opened {app}."),
                    Err(kino_platform::PlatformError::NotAllowed(why)) => why,
                    Err(_) => format!("{app} could not open the link. Is it installed?"),
                });
            }
            SettingsEvent::OpenTerminalSignIn(agent) => {
                let kind = match agent.to_ascii_lowercase().as_str() {
                    s if s.contains("codex") => kino_platform::AgentAppKind::Codex,
                    s if s.contains("antigravity") || s.contains("agy") => {
                        kino_platform::AgentAppKind::Agy
                    }
                    _ => kino_platform::AgentAppKind::ClaudeCode,
                };
                match kino_platform::launch_agent_sign_in(
                    std::path::Path::new(&self.state.settings.storage_path),
                    kind,
                ) {
                    Ok(_) => {
                        self.state.status_flash =
                            Some(format!("Opened Terminal to sign in to {agent}."));
                    }
                    Err(err) => {
                        self.state.status_flash = Some(format!("Could not open Terminal: {err}"));
                    }
                }
            }
            SettingsEvent::OpenExternalInstall(url) => {
                if let Err(err) = kino_platform::open_external_url(&url) {
                    self.state.status_flash = Some(format!("Could not open link: {err}"));
                }
            }
            SettingsEvent::RecheckReadiness => {
                self.state.status_flash = Some("Rechecking connected agents...".to_string());
                self.send_bridge_cmd(UiCommand::RefreshAll);
                self.send_bridge_cmd(UiCommand::ReadConnections);
            }
            SettingsEvent::ConnectAgent(client) => {
                self.send_bridge_cmd(UiCommand::ConnectAgent(client));
            }
            SettingsEvent::InstallCommand => {
                self.send_bridge_cmd(UiCommand::InstallCommand);
            }
            SettingsEvent::SetPerformancePreset(preset) => {
                let (frames, free_mem, helpers) = preset.values();
                self.state.settings.render_frames_at_once = frames;
                self.state.settings.render_free_mem_pct = free_mem;
                self.state.settings.max_helper_agents = helpers;
                self.send_settings_sync();
            }
            SettingsEvent::SetMaxHelperAgents(max_helpers) => {
                self.state.settings.max_helper_agents = max_helpers.clamp(1, 6);
                self.send_settings_sync();
            }
            SettingsEvent::ToggleStopStoryboard => {
                self.state.settings.stop_on_storyboard = !self.state.settings.stop_on_storyboard;
                self.send_settings_sync();
            }
            SettingsEvent::ToggleStopRoughCut => {
                self.state.settings.stop_on_rough_cut = !self.state.settings.stop_on_rough_cut;
                self.send_settings_sync();
            }
            SettingsEvent::ToggleStopColor => {
                self.state.settings.stop_on_color = !self.state.settings.stop_on_color;
                self.send_settings_sync();
            }
            SettingsEvent::ToggleStopSound => {
                self.state.settings.stop_on_sound = !self.state.settings.stop_on_sound;
                self.send_settings_sync();
            }
            SettingsEvent::StepSkipUnder { stop, delta } => {
                let target = match stop.as_str() {
                    "board" => &mut self.state.settings.skip_board_under,
                    "rough" => &mut self.state.settings.skip_rough_under,
                    "color" => &mut self.state.settings.skip_color_under,
                    _ => &mut self.state.settings.skip_sound_under,
                };
                *target = (*target as i32 + delta).clamp(0, 3600) as u32;
                self.send_settings_sync();
            }
            SettingsEvent::SetApprovalPolicy { key, policy } => {
                match key.as_str() {
                    "final-render" => self.state.settings.approval_final_render = policy,
                    "large-import" => self.state.settings.approval_large_import = policy,
                    "delete-scene" => self.state.settings.approval_delete_scene = policy,
                    "delete-project" => self.state.settings.approval_delete_project = policy,
                    "overwrite-export" => self.state.settings.approval_overwrite_export = policy,
                    "share-link" => self.state.settings.approval_share_link = policy,
                    "crew-budget" => self.state.settings.approval_crew_budget = policy,
                    "film-site" => self.state.settings.approval_film_site = policy,
                    "film-app" => self.state.settings.approval_film_app = policy,
                    "film-risky" => self.state.settings.approval_film_risky = policy,
                    _ => {}
                }
                self.send_settings_sync();
            }
            SettingsEvent::StepFinalRenderFrames(delta) => {
                let next = (self.state.settings.limit_final_render_frames as i32 + delta)
                    .clamp(100, 100_000) as u32;
                self.state.settings.limit_final_render_frames = next;
                self.send_settings_sync();
            }
            SettingsEvent::StepImportMegabytes(delta) => {
                let next =
                    (self.state.settings.limit_import_mb as i32 + delta).clamp(25, 100_000) as u32;
                self.state.settings.limit_import_mb = next;
                self.send_settings_sync();
            }
            SettingsEvent::SetExportFormat(fmt) => {
                self.state.settings.export_format = fmt;
                self.send_settings_sync();
            }
            SettingsEvent::SetExportAspect(aspect) => {
                self.state.settings.export_aspect = aspect;
                self.send_settings_sync();
            }
            SettingsEvent::SetExportResolution(res) => {
                self.state.settings.export_resolution = res;
                self.send_settings_sync();
            }
            SettingsEvent::SetExportFps(fps) => {
                self.state.settings.export_fps = fps;
                self.send_settings_sync();
            }
            SettingsEvent::SetExportQuality(q) => {
                self.state.settings.export_quality = q;
                self.send_settings_sync();
            }
            SettingsEvent::SetExportEncoder(enc) => {
                self.state.settings.export_encoder = enc;
                self.send_settings_sync();
            }
            SettingsEvent::SetExportPreset(preset) => {
                self.state.settings.export_preset = preset;
                self.send_settings_sync();
            }
            SettingsEvent::SetRenderGpu(gpu) => {
                self.state.settings.render_gpu = gpu;
                self.send_settings_sync();
            }
            SettingsEvent::SetRenderFramesAtOnce(n) => {
                self.state.settings.render_frames_at_once = n.min(8);
                self.send_settings_sync();
            }
            SettingsEvent::StepRenderFreeMemPct(delta) => {
                let next =
                    (self.state.settings.render_free_mem_pct as i32 + delta).clamp(5, 60) as u8;
                self.state.settings.render_free_mem_pct = next;
                self.send_settings_sync();
            }
            SettingsEvent::SetRenderDraftSize(w) => {
                self.state.settings.render_draft_size = w;
                self.send_settings_sync();
            }
            SettingsEvent::OpenSystemScreenRecording => {
                let _ = kino_platform::open_external_url(
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
                );
            }
            SettingsEvent::OpenPermissions => {
                self.open_permissions(cx);
            }
            SettingsEvent::CopyBrewInstallCommand => {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    "brew install ffmpeg gifski".to_string(),
                ));
                self.state.status_flash = Some("Copied brew install ffmpeg gifski.".to_string());
            }
            SettingsEvent::ToggleNotifyNeedsYou => {
                self.state.settings.notify_needs_you = !self.state.settings.notify_needs_you;
                self.send_settings_sync();
            }
            SettingsEvent::ToggleTaps => {
                self.state.settings.trackpad_taps = !self.state.settings.trackpad_taps;
                kino_platform::set_taps_wanted(self.state.settings.trackpad_taps);
                self.send_settings_sync();
            }
            SettingsEvent::ToggleNotifyQuiet => {
                self.state.settings.notify_quiet = !self.state.settings.notify_quiet;
                self.send_settings_sync();
            }
            SettingsEvent::RequestNotifyPermission => {
                kino_platform::notify::request_notifications();
                self.watch_notify_permission(cx);
            }
            SettingsEvent::OpenStorageFolder => {
                let path = self.state.settings.storage_path.clone();
                if self.live_bridge.is_some() {
                    self.send_bridge_cmd(UiCommand::RevealInFinder { path });
                } else {
                    let _ = kino_platform::reveal_in_finder(std::path::Path::new(&path));
                }
                self.state.status_flash = Some("Opened storage folder in Finder.".to_string());
            }
            SettingsEvent::CopyStoragePath => {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    self.state.settings.storage_path.clone(),
                ));
                self.state.status_flash = Some("Copied storage path.".to_string());
            }
            SettingsEvent::ClearCache(target) => {
                self.state.status_flash = Some(format!("Clearing {target} cache..."));
                self.send_bridge_cmd(UiCommand::ClearCacheTarget { target });
            }
            SettingsEvent::TogglePreviewCache => {
                self.state.settings.preview_cache_enabled =
                    !self.state.settings.preview_cache_enabled;
                self.send_settings_sync();
            }
            SettingsEvent::StepCacheLimitMb { kind, delta } => {
                let field = match kind.as_str() {
                    "preview" => &mut self.state.settings.preview_cache_mb,
                    "frame" | "frames" => &mut self.state.settings.frame_cache_mb,
                    _ => &mut self.state.settings.render_cache_mb,
                };
                *field = (*field as i32 + delta).clamp(64, 65536) as u32;
                self.send_settings_sync();
            }
            SettingsEvent::OpenShortcuts => {
                self.state.overlay = OverlayState::Shortcuts;
            }
            SettingsEvent::ToggleAutoCheckUpdates => {
                self.state.settings.auto_check_updates = !self.state.settings.auto_check_updates;
                self.send_settings_sync();
            }
            SettingsEvent::CheckForUpdates => {
                self.send_bridge_cmd(UiCommand::CheckForUpdates);
            }
            SettingsEvent::DownloadUpdate => {
                self.send_bridge_cmd(UiCommand::DownloadUpdate);
            }
            SettingsEvent::RestartToUpdate => {
                if self.state.voice.active_render.is_some() {
                    self.state.status_flash =
                        Some("A render is running. Restart when it is done.".to_string());
                } else {
                    self.send_bridge_cmd(UiCommand::RestartToUpdate);
                }
            }
        }
    }

    fn handle_overlay_event(&mut self, event: OverlayEvent, cx: &mut Context<Self>) {
        match event {
            // Rows of the title menu: `render` hands them to `handle_topbar_event`.
            OverlayEvent::Topbar(_) => {}
            OverlayEvent::Close => {
                self.state.overlay = OverlayState::None;
                self.permissions_watch_task = None;
                self.stop_permissions_autopilot();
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
            OverlayEvent::SelectShareRole(role) => {
                self.state.share_role = role.clone();
                self.share_role_draft = role;
            }
            OverlayEvent::FocusShareLabel => {
                self.active_field = ActiveTextField::ShareLabel;
                self.pending_focus_window = true;
            }
            OverlayEvent::CreateShareLink { role } => {
                let label = std::mem::take(&mut self.share_label_draft);
                self.create_share_link(role, label);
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
                self.page_opening = Some(Opening::Menu);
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
            OverlayEvent::AddFiles => {
                self.state.overlay = OverlayState::None;
                self.open_native_project_files_dialog(cx);
            }
            OverlayEvent::StartExport(choice_id) => {
                self.state.overlay = OverlayState::None;
                let (format, quality) = parse_export_choice(&choice_id);
                let label = crate::overlays::export_choice_label(&choice_id).to_string();
                self.begin_render(label, format, quality);
            }
            OverlayEvent::ConfirmAction(action_id) => {
                self.state.overlay = OverlayState::None;
                if let Some(pid) = action_id.strip_prefix("trash:") {
                    self.handle_projects_event(ProjectsEvent::TrashProject(pid.to_string()), cx);
                } else if let Some(pid) = action_id.strip_prefix("delete:") {
                    self.handle_projects_event(
                        ProjectsEvent::DeleteProjectForever(pid.to_string()),
                        cx,
                    );
                } else if action_id == "clear_caches" {
                    self.send_bridge_cmd(UiCommand::ClearCaches);
                    self.state.status_flash = Some("Cleared caches.".to_string());
                } else {
                    self.state.status_flash = Some(format!("Confirmed {action_id}."));
                }
            }
            OverlayEvent::RequestPermission(kind) => {
                self.stop_permissions_autopilot();
                self.state.permissions_active_step = Some(kind);
                match kino_platform::request_permission(kind) {
                    Ok(_) => {
                        self.refresh_permissions();
                        if self.permissions_watch_task.is_none() {
                            self.start_permissions_watcher(cx);
                        }
                    }
                    Err(err) => {
                        self.state.status_flash = Some(err.to_string());
                    }
                }
            }
            OverlayEvent::OpenPermissionSettings(kind) => {
                self.stop_permissions_autopilot();
                self.state.permissions_active_step = Some(kind);
                if let Err(err) = kino_platform::open_permission_settings(kind) {
                    self.state.status_flash = Some(err.to_string());
                }
            }
            OverlayEvent::RequestFolderAccess(folder) => {
                self.stop_permissions_autopilot();
                self.state.permissions_active_folder = Some(folder);
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { kino_platform::request_folder_access(folder) })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.state.permissions_active_folder = None;
                        match result {
                            Ok(status) => {
                                view.state.permissions.set_folder_status(folder, status);
                                if !view.state.permissions_folders_checked.contains(&folder) {
                                    view.state.permissions_folders_checked.push(folder);
                                    view.persist_permissions_prefs();
                                }
                            }
                            Err(err) => {
                                view.state.status_flash = Some(err.to_string());
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            OverlayEvent::OpenFolderSettings => {
                if let Err(err) = kino_platform::open_folder_settings() {
                    self.state.status_flash = Some(err.to_string());
                }
            }
            OverlayEvent::RecheckPermissions => {
                self.refresh_permissions();
            }
            OverlayEvent::RelaunchApp => match kino_platform::relaunch_current_app() {
                Ok(()) => cx.quit(),
                Err(err) => {
                    self.state.status_flash = Some(err.to_string());
                }
            },
            OverlayEvent::SkipPermissions => {
                self.state.permissions_prompt_dismissed = true;
                self.persist_permissions_prefs();
                self.state.overlay = OverlayState::None;
                self.permissions_watch_task = None;
                self.stop_permissions_autopilot();
            }
            OverlayEvent::StartPermissionsAutopilot => {
                self.start_permissions_autopilot(cx);
            }
            OverlayEvent::AdvancePermissionsAutopilot => {
                self.permissions_autopilot_skip
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            OverlayEvent::RevealAppBundle => {
                if let Err(err) = kino_platform::reveal_running_app() {
                    self.state.status_flash = Some(err.to_string());
                }
            }
        }
    }

    fn any_agent_working(&self) -> bool {
        self.state.voice.working || self.state.crew.iter().any(|c| c.working)
    }

    fn stop_active_agent(&mut self) {
        self.state.voice.working = false;
        self.state.voice.headline = "Stopped.".to_string();
        for member in &mut self.state.crew {
            member.working = false;
        }
        self.state.status_flash = Some("Stopped agent.".to_string());
        self.send_bridge_cmd(UiCommand::StopAgent);
        // Stop means everyone: a team works beside the agent of the conversation.
        if crate::swarm_sheet::active_swarm_count(&self.state) > 0 {
            self.state.swarm_steer_target = None;
            self.send_bridge_cmd(UiCommand::StopAllSwarm);
        }
    }

    fn open_rewind_picker(&mut self, direct_message_id: Option<String>) {
        let checkpoints = crate::overlays::rewindable_messages(&self.state);
        if checkpoints.is_empty() {
            self.state.status_flash = Some("No earlier notes to rewind to.".to_string());
            return;
        }
        if self.state.tools_open {
            self.close_tools(true);
        }
        self.set_new_video_popover(NewVideoPopover::None);
        self.active_field = ActiveTextField::None;
        // The rewind steps sit in the chat, in place of the note box.
        self.state.drawer_idle_rail = false;
        self.state.drawer_open = true;
        self.state.drawer_tab = DrawerTab::Chat;
        let direct = direct_message_id.is_some();
        self.state.overlay = OverlayState::Rewind {
            target_message_id: direct_message_id,
            selected: 0,
            direct,
        };
    }

    fn confirm_rewind(&mut self, message_id: String, scope: crate::state::RewindScope) {
        use crate::state::RewindScope;
        self.state.overlay = OverlayState::None;
        if self.any_agent_working() {
            self.stop_active_agent();
        }
        if self.live_bridge.is_none() {
            // Local fallback for detached previews/tests.
            if matches!(scope, RewindScope::VideoAndChat | RewindScope::ChatOnly)
                && let Some(idx) = self
                    .state
                    .chat_messages
                    .iter()
                    .position(|m| m.id == message_id)
            {
                let removed = self.state.chat_messages[idx].text.clone();
                self.state.chat_messages.truncate(idx);
                self.chat_draft = removed;
                self.active_field = ActiveTextField::ChatComposer;
                self.pending_focus_window = true;
            }
            self.state.status_flash = Some(
                match scope {
                    RewindScope::VideoAndChat => "Rewound video and chat.",
                    RewindScope::VideoOnly => "Restored video to that point.",
                    RewindScope::ChatOnly => "Rewound chat.",
                }
                .to_string(),
            );
            return;
        }
        self.send_bridge_cmd(UiCommand::RewindChat { message_id, scope });
    }

    fn handle_rewind_key(&mut self, key: &str, _cx: &mut Context<Self>) -> bool {
        let OverlayState::Rewind {
            target_message_id,
            selected,
            direct,
        } = self.state.overlay.clone()
        else {
            return false;
        };
        let checkpoints: Vec<(String, Option<u64>)> =
            crate::overlays::rewindable_messages(&self.state)
                .into_iter()
                .map(|m| (m.id.clone(), m.project_rev))
                .collect();
        match target_message_id {
            None => {
                if checkpoints.is_empty() {
                    return false;
                }
                // The list reads as the chat does, newest at the bottom (index 0), so Up goes
                // to an older note.
                match key {
                    "down" => {
                        let next =
                            (selected as i32 - 1).rem_euclid(checkpoints.len() as i32) as usize;
                        self.state.overlay = OverlayState::Rewind {
                            target_message_id: None,
                            selected: next,
                            direct: false,
                        };
                        true
                    }
                    "up" => {
                        let next = (selected + 1) % checkpoints.len();
                        self.state.overlay = OverlayState::Rewind {
                            target_message_id: None,
                            selected: next,
                            direct: false,
                        };
                        true
                    }
                    "enter" => {
                        let idx = selected.min(checkpoints.len() - 1);
                        self.state.overlay = OverlayState::Rewind {
                            target_message_id: Some(checkpoints[idx].0.clone()),
                            selected: 0,
                            direct: false,
                        };
                        true
                    }
                    _ => false,
                }
            }
            Some(msg_id) => {
                let Some(target) = self.state.chat_messages.iter().find(|m| m.id == msg_id) else {
                    return false;
                };
                let options = crate::overlays::rewind_options_for(target, self.state.project.rev);
                if options.is_empty() {
                    return false;
                }
                match key {
                    "up" => {
                        let next = (selected as i32 - 1).rem_euclid(options.len() as i32) as usize;
                        self.state.overlay = OverlayState::Rewind {
                            target_message_id: Some(msg_id),
                            selected: next,
                            direct,
                        };
                        true
                    }
                    "down" => {
                        let next = (selected + 1) % options.len();
                        self.state.overlay = OverlayState::Rewind {
                            target_message_id: Some(msg_id),
                            selected: next,
                            direct,
                        };
                        true
                    }
                    "enter" => {
                        let idx = selected.min(options.len() - 1);
                        self.confirm_rewind(msg_id, options[idx].scope);
                        true
                    }
                    "backspace" | "left" if !direct => {
                        self.state.overlay = OverlayState::Rewind {
                            target_message_id: None,
                            selected: 0,
                            direct: false,
                        };
                        true
                    }
                    "1" | "2" | "3" => {
                        let idx = key.parse::<usize>().unwrap_or(1).saturating_sub(1);
                        if let Some(opt) = options.get(idx) {
                            self.confirm_rewind(msg_id, opt.scope);
                            true
                        } else {
                            false
                        }
                    }
                    _ => false,
                }
            }
        }
    }

    fn run_palette_command(&mut self, cmd_id: &str, cx: &mut Context<Self>) {
        match cmd_id {
            "theme" => {
                self.state.settings.theme_mode = self.state.settings.theme_mode.toggle();
                self.state.settings.theme_preference = match self.state.settings.theme_mode {
                    ThemeMode::Dark => ThemePreference::Dark,
                    ThemeMode::Light => ThemePreference::Light,
                };
                self.clear_theme_wipe(None, cx);
                self.send_appearance_sync();
            }
            "dark" => {
                if self.state.settings.theme_mode != ThemeMode::Dark {
                    self.clear_theme_wipe(None, cx);
                }
                self.state.settings.theme_mode = ThemeMode::Dark;
                self.state.settings.theme_preference = ThemePreference::Dark;
                self.send_appearance_sync();
            }
            "light" => {
                if self.state.settings.theme_mode != ThemeMode::Light {
                    self.clear_theme_wipe(None, cx);
                }
                self.state.settings.theme_mode = ThemeMode::Light;
                self.state.settings.theme_preference = ThemePreference::Light;
                self.send_appearance_sync();
            }
            "timeline" => {
                if self.state.timeline_ready() {
                    self.timeline_user_toggled = true;
                    self.state.timeline_open = !self.state.timeline_open;
                }
            }
            "chat" => self.show_chat(cx),
            "notes" => {
                self.state.screen = AppScreen::YourVideo;
                self.state.drawer_open = true;
                self.state.drawer_idle_rail = false;
                self.state.drawer_tab = DrawerTab::Chat;
                crate::drawer::set_chat_notes_only(&mut self.state, true);
                self.sync_ambient_player(cx);
            }
            "activity" | "agent" | "log" => self.show_edits(cx),
            "seen" => self.show_looked_frames(cx),
            "inspire" | "references" => self.show_references(cx),
            "transcript" => self.show_transcript(cx),
            "checks" => self.say_checks(),
            "auto" => self.switch_approval_mode(ApprovalMode::Auto),
            "ask" => self.switch_approval_mode(ApprovalMode::Ask),
            "projects" => {
                self.state.screen = AppScreen::Projects;
                self.sync_ambient_player(cx);
            }
            "settings" => {
                self.state.screen = AppScreen::Settings(SettingsSection::General);
                self.sync_ambient_player(cx);
            }
            "tools" => {
                self.open_tools();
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
                let open = self.state.decision.as_ref().map(|open| open.kind);
                if let Some(kind) = open.filter(|kind| kind.compares_options()) {
                    self.state.screen = AppScreen::YourVideo;
                    self.state.stage_mode = StageMode::Decision(kind);
                    self.sync_ambient_player(cx);
                } else {
                    self.state.status_flash = Some("No options to compare now.".to_string());
                }
            }
            "render" | "export" => {
                let label = self.state.settings.export_preset.clone();
                let (format, quality) = parse_export_choice(&label);
                self.begin_render(label, format, quality);
            }
            "draft" => {
                self.begin_render(
                    "Draft MP4".to_string(),
                    "mp4".to_string(),
                    "draft".to_string(),
                );
            }
            "cancel" => {
                if self.state.voice.active_render.take().is_some() {
                    self.state.status_flash = Some("Stopped saving.".to_string());
                    self.send_bridge_cmd(UiCommand::CancelRender);
                } else {
                    self.state.status_flash = Some("No export is running now.".to_string());
                }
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
            "follow" => self.set_follow(!self.state.follow_agent),
            "shares" => self.state.overlay = OverlayState::Share,
            "safe" => self.show_safe_area = !self.show_safe_area,
            "grid" => self.show_grid = !self.show_grid,
            "boxes" => self.show_bounds = !self.show_bounds,
            "rewind" => self.open_rewind_picker(None),
            "shortcuts" => self.state.overlay = OverlayState::Shortcuts,
            "permissions" => self.open_permissions(cx),
            typed => {
                if let Some(note) = crate::overlays::hold_note(typed) {
                    // "hold keep the logo": hold agent writes with the person's note for them.
                    self.state.held = true;
                    self.send_bridge_cmd(UiCommand::HoldWithNote { note });
                } else {
                    self.state.status_flash = Some(format!("Ran command {cmd_id}."));
                }
            }
        }
    }

    /// The person's good or bad mark at the playhead: a tick on the scrub bar now, kept for the
    /// agent as a reaction on the viewing log.
    fn mark_reaction(&mut self, kind: ReactionKind) {
        let cmd = self.reaction_cmd(kind);
        let t = self.state.playhead_secs;
        let lag = if self.state.playing {
            crate::state::REACTION_MARK_LAG_SECS
        } else {
            0.0
        };
        self.state.reactions.push(ReactionMark {
            id: format!("rx-{}", self.state.reactions.len() + 1),
            time_secs: (t - lag).max(0.0),
            end_secs: (lag > 0.0).then_some(t),
            kind,
            scene_id: self.shown_scene_id().unwrap_or_default(),
        });
        let ts = format_moment(t);
        self.state.status_flash = Some(match kind {
            ReactionKind::Good => format!("Marked {ts} good."),
            ReactionKind::Bad => format!("Marked {ts} to fix."),
        });
        self.send_bridge_cmd(cmd);
    }

    fn reaction_cmd(&self, kind: ReactionKind) -> UiCommand {
        UiCommand::MarkReaction {
            time_secs: self.state.playhead_secs,
            kind,
            playing: self.state.playing,
            scene_id: self.shown_scene_id(),
        }
    }

    fn shown_scene_id(&self) -> Option<String> {
        self.state
            .scenes
            .get(self.state.active_scene_index)
            .map(|scene| scene.id.clone())
    }

    fn go_crew_or_agents(&mut self) {
        self.state.screen = AppScreen::Settings(SettingsSection::Agents);
    }

    // --- GPUI action handlers ---

    fn on_toggle_theme(&mut self, _: &ToggleTheme, window: &mut Window, cx: &mut Context<Self>) {
        self.flip_theme(window, cx);
        self.send_appearance_sync();
        cx.notify();
    }

    fn drop_theme_wipe(wipe: ThemeWipe, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        cx.drop_image(wipe.outer_picture, window.as_deref_mut());
        if let Some(inner) = wipe.inner_picture {
            cx.drop_image(inner, window);
        }
    }

    fn clear_theme_wipe(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(wipe) = self.theme_wipe.take() {
            Self::drop_theme_wipe(wipe, window, cx);
        }
    }

    fn start_fresh_theme_wipe(&mut self, window: &mut Window) {
        let size = window.viewport_size();
        let origin = window.mouse_position();
        let picture = window
            .render_to_image()
            .ok()
            .and_then(|frame| rgba_to_render_image(frame.width(), frame.height(), frame.as_raw()));
        if let Some(outer_picture) = picture {
            self.theme_wipe = Some(ThemeWipe {
                outer_picture,
                inner_picture: None,
                origin,
                size,
                dir: ThemeWipeDir::Expand,
                start_radius: 0.0,
                last_painted_radius: 0.0,
                started: crate::motion::now(),
                duration: Duration::from_millis(Geometry::THEME_REVEAL_MS),
            });
        }
    }

    /// Captures the current theme frame and starts (or cleanly reverses) the circular wipe
    /// overlay expanding from the pointer. Must be called before mutating `theme_mode`.
    fn begin_theme_wipe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.settings.reduce_motion {
            self.clear_theme_wipe(Some(window), cx);
        } else if let Some(mut wipe) = self.theme_wipe.take() {
            let size = window.viewport_size();
            let band = 1.0 / window.scale_factor().max(1.0);
            if size != wipe.size {
                Self::drop_theme_wipe(wipe, Some(window), cx);
            } else {
                let origin = gpui::point(
                    wipe.origin.x.clamp(px(0.0), size.width),
                    wipe.origin.y.clamp(px(0.0), size.height),
                );
                let reach = crate::motion::theme_wipe_reach(size, origin);
                match plan_theme_wipe_reverse(wipe.dir, wipe.last_painted_radius, reach, band) {
                    ThemeWipeTogglePlan::SnapCancel => {
                        Self::drop_theme_wipe(wipe, Some(window), cx);
                    }
                    ThemeWipeTogglePlan::FreshExpand => {
                        Self::drop_theme_wipe(wipe, Some(window), cx);
                        self.start_fresh_theme_wipe(window);
                    }
                    ThemeWipeTogglePlan::ReverseToRetract { start_radius } => {
                        let inner = window.render_to_image().ok().and_then(|frame| {
                            rgba_to_render_image(frame.width(), frame.height(), frame.as_raw())
                        });
                        if let Some(inner) = inner {
                            if let Some(old_inner) = wipe.inner_picture.replace(inner) {
                                cx.drop_image(old_inner, Some(window));
                            }
                            wipe.dir = ThemeWipeDir::Retract;
                            wipe.start_radius = start_radius;
                            wipe.last_painted_radius = start_radius;
                            wipe.started = crate::motion::now();
                            wipe.duration = crate::motion::theme_wipe_duration(
                                Geometry::THEME_REVEAL_MS,
                                start_radius,
                                reach,
                            );
                            self.theme_wipe = Some(wipe);
                        } else {
                            Self::drop_theme_wipe(wipe, Some(window), cx);
                        }
                    }
                    ThemeWipeTogglePlan::ReverseToExpand { start_radius } => {
                        if let Some(old_inner) = wipe.inner_picture.take() {
                            cx.drop_image(old_inner, Some(window));
                        }
                        wipe.dir = ThemeWipeDir::Expand;
                        wipe.start_radius = start_radius;
                        wipe.last_painted_radius = start_radius;
                        wipe.started = crate::motion::now();
                        wipe.duration = crate::motion::theme_wipe_duration(
                            Geometry::THEME_REVEAL_MS,
                            (reach - start_radius).max(0.0),
                            reach,
                        );
                        self.theme_wipe = Some(wipe);
                    }
                }
            }
        } else if !self.last_frame_had_theme_wipe {
            self.start_fresh_theme_wipe(window);
        }
    }

    /// Switches dark and light. The new theme opens as a circle from the pointer over the old
    /// theme's clean frame. Toggling again mid-wipe reverses the same single circle cleanly
    /// without capturing a half-wiped overlay frame. With Reduce Motion, or if the frame cannot
    /// be read, it changes at once.
    fn flip_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_theme_wipe(window, cx);
        self.state.settings.theme_mode = self.state.settings.theme_mode.toggle();
        self.state.settings.theme_preference = match self.state.settings.theme_mode {
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        };
    }

    /// While the theme circle opens or retracts: paints only the single clean picture inside or
    /// outside the active radius.
    fn theme_wipe_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let size = window.viewport_size();
        let (done, origin, radius, dir, picture) = {
            let wipe = self.theme_wipe.as_mut()?;
            if self.state.settings.reduce_motion || size != wipe.size {
                (true, wipe.origin, 0.0, wipe.dir, None)
            } else {
                let dur = wipe.duration.as_secs_f32().max(0.001);
                let t = crate::motion::since(wipe.started).as_secs_f32() / dur;
                if t >= 1.0 {
                    (true, wipe.origin, 0.0, wipe.dir, None)
                } else {
                    let origin = gpui::point(
                        wipe.origin.x.clamp(px(0.0), size.width),
                        wipe.origin.y.clamp(px(0.0), size.height),
                    );
                    let reach = crate::motion::theme_wipe_reach(size, origin);
                    let radius = match wipe.dir {
                        ThemeWipeDir::Expand => {
                            crate::motion::theme_wipe_radius(wipe.start_radius, reach, t)
                        }
                        ThemeWipeDir::Retract => {
                            crate::motion::theme_wipe_radius(wipe.start_radius, 0.0, t)
                        }
                    };
                    wipe.last_painted_radius = radius;
                    let pic = match wipe.dir {
                        ThemeWipeDir::Expand => Some(wipe.outer_picture.clone()),
                        ThemeWipeDir::Retract => wipe.inner_picture.clone(),
                    };
                    (false, origin, radius, wipe.dir, pic)
                }
            }
        };
        if done {
            self.clear_theme_wipe(Some(window), cx);
            return None;
        }
        let Some(picture) = picture else {
            self.clear_theme_wipe(Some(window), cx);
            return None;
        };
        window.request_animation_frame();
        let band = 1.0 / window.scale_factor().max(1.0);
        let whole = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size,
        };
        Some(
            gpui::canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    let parts = match dir {
                        ThemeWipeDir::Expand => {
                            crate::motion::theme_wipe_bands(size, origin, radius, band)
                        }
                        ThemeWipeDir::Retract => {
                            crate::motion::theme_wipe_inner_bands(size, origin, radius, band)
                        }
                    };
                    for part in parts {
                        let _ = window.paint_image(
                            part,
                            whole,
                            gpui::Corners::default(),
                            picture.clone(),
                            0,
                            false,
                        );
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element(),
        )
    }

    fn on_toggle_timeline(&mut self, _: &ToggleTimeline, _: &mut Window, cx: &mut Context<Self>) {
        if !self.video_on_screen() || !self.state.timeline_ready() {
            return;
        }
        self.timeline_user_toggled = true;
        self.state.stage_maximized = false;
        self.state.timeline_open = !self.state.timeline_open;
        cx.notify();
    }

    fn on_toggle_drawer(&mut self, _: &ToggleDrawer, _: &mut Window, cx: &mut Context<Self>) {
        if !self.video_on_screen() {
            return;
        }
        self.state.stage_maximized = false;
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
        if !self.video_on_screen() {
            return;
        }
        self.set_follow(!self.state.follow_agent);
        cx.notify();
    }

    /// Turns follow mode on (going to the agent's newest save right away) or off.
    fn set_follow(&mut self, on: bool) {
        self.state.follow_agent = on;
        if on {
            self.state.followed_rev = 0;
            self.follow_agent_save();
            crate::turn_review::refresh_marks(&mut self.state);
        }
        self.state.status_flash = Some(
            if on {
                "Following the agent"
            } else {
                "Stopped following"
            }
            .to_string(),
        );
    }

    fn on_toggle_play(&mut self, _: &TogglePlay, _: &mut Window, cx: &mut Context<Self>) {
        if !self.video_on_screen() {
            return;
        }
        self.last_play_action_at = Some(Instant::now());
        self.state.playing = !self.state.playing;
        self.sync_playback_loop(cx);
        cx.notify();
    }

    fn on_step_back(&mut self, _: &StepBack, _: &mut Window, cx: &mut Context<Self>) {
        if self.key_on_project_row("left", cx) {
            return;
        }
        if !self.video_on_screen() {
            return;
        }
        self.last_step_action_at = Some(Instant::now());
        self.state.playing = false;
        self.sync_playback_loop(cx);
        let step = -1.0 / (self.state.project.fps.max(1) as f64);
        self.seek_to(self.state.playhead_secs + step);
        cx.notify();
    }

    fn on_step_forward(&mut self, _: &StepForward, _: &mut Window, cx: &mut Context<Self>) {
        if self.key_on_project_row("right", cx) {
            return;
        }
        if !self.video_on_screen() {
            return;
        }
        self.last_step_action_at = Some(Instant::now());
        self.state.playing = false;
        self.sync_playback_loop(cx);
        let step = 1.0 / (self.state.project.fps.max(1) as f64);
        self.seek_to(self.state.playhead_secs + step);
        cx.notify();
    }

    /// The text of the focused field, or `None` when no field has the focus.
    fn active_text_mut(&mut self) -> Option<&mut String> {
        Some(match self.active_field {
            ActiveTextField::None => return None,
            ActiveTextField::NewVideoPrompt => &mut self.state.new_video_prompt,
            ActiveTextField::ChatComposer | ActiveTextField::StageNote => &mut self.chat_draft,
            ActiveTextField::PaletteQuery => match &mut self.state.overlay {
                OverlayState::Palette { query } => query,
                _ => return None,
            },
            ActiveTextField::ToolSearch => &mut self.state.tool_query,
            ActiveTextField::ShareLabel => &mut self.share_label_draft,
            ActiveTextField::ShotNote => &mut self.shot_note_draft,
            ActiveTextField::DecisionNote => &mut self.state.decision.as_mut()?.note_text,
            ActiveTextField::ProjectsSearch => &mut self.state.projects_query,
            ActiveTextField::SettingsPackPath => &mut self.pack_path_draft,
            ActiveTextField::SettingsExportFolder => &mut self.state.settings.export_folder,
            ActiveTextField::SettingsFreesoundKey => &mut self.state.settings.freesound_key,
            ActiveTextField::ActivityFilter => &mut self.state.activity_filter,
        })
    }

    /// The words a message's Copy or Reply acts on: those selected in it, or all of it.
    fn message_words(&self, message_id: &str) -> Option<String> {
        crate::select_text::selected_in(message_id).or_else(|| {
            self.state
                .chat_messages
                .iter()
                .find(|m| m.id == message_id)
                .map(|m| m.text.clone())
                .filter(|t| !t.trim().is_empty())
        })
    }

    /// What a list behind a field does when its text changes by cut or paste, as by typing.
    fn after_text_edit(&mut self) {
        match self.active_field {
            ActiveTextField::PaletteQuery => self.palette_selected_index = 0,
            ActiveTextField::ToolSearch => {
                self.tool_cursor = (!self.state.tool_query.trim().is_empty()).then_some(0);
                self.tool_scroll.scroll_to_item(0);
            }
            ActiveTextField::ChatComposer => self.note_words_changed(),
            _ => {}
        }
    }

    /// Select All (Cmd+A or Edit > Select All): selects all text inside the focused field, or
    /// all timeline layers when no text field is focused and the timeline is open.
    fn on_select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if self.active_field.is_active() {
            let field = self.active_field;
            if let Some(text) = self.active_text_mut() {
                let text_ref: &str = text.as_str();
                crate::input::select_all(field, text_ref);
                cx.notify();
            }
            return;
        }
        if self.video_on_screen() && self.state.timeline_open && self.state.timeline_ready() {
            for layer in &mut self.state.layers {
                layer.selected = true;
            }
            for shot in &mut self.state.storyboard {
                shot.selected = false;
            }
            self.timeline_selection_active = !self.state.layers.is_empty();
            cx.notify();
        }
    }

    /// Copy (Cmd+C or Edit > Copy): copies the active text selection from chat or the focused
    /// field to the clipboard.
    fn on_copy_text(&mut self, _: &CopyText, _: &mut Window, cx: &mut Context<Self>) {
        // Words selected in the chat come first.
        if let Some(words) = crate::select_text::selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(words));
            return;
        }
        let field = self.active_field;
        if !field.is_active() {
            cx.propagate();
            return;
        }
        let Some(selected) = self
            .active_text_mut()
            .and_then(|t| crate::input::selected_text(field, t.as_str()))
        else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(selected));
    }

    /// Cut (Cmd+X or Edit > Cut): cuts only the active selection from the focused field to the
    /// clipboard.
    fn on_cut_text(&mut self, _: &CutText, _: &mut Window, cx: &mut Context<Self>) {
        let field = self.active_field;
        if !field.is_active() {
            cx.propagate();
            return;
        }
        let Some(cut) = self
            .active_text_mut()
            .and_then(|t| crate::input::cut_selected(field, t))
        else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(cut));
        self.after_text_edit();
        cx.notify();
    }

    /// Paste (Cmd+V or Edit > Paste): copied media goes into the video (`paste_media`), words
    /// go at the caret of the focused field, replacing any active selection; a one-line field turns line breaks into spaces.
    fn on_paste_text(&mut self, _: &PasteText, _: &mut Window, cx: &mut Context<Self>) {
        let field = self.active_field;
        let copied = cx.read_from_clipboard();
        if copied
            .as_ref()
            .is_some_and(|item| self.paste_media(item, cx))
        {
            return;
        }
        let pasted = copied.and_then(|item| item.text());
        if !field.is_active() {
            cx.propagate();
            return;
        }
        let Some(raw) = pasted else {
            return;
        };
        let changed = self
            .active_text_mut()
            .is_some_and(|text| crate::input::paste_into(field, text, &raw));
        if changed {
            self.after_text_edit();
            cx.notify();
        }
    }

    fn on_undo_turn(&mut self, _: &UndoTurn, _: &mut Window, cx: &mut Context<Self>) {
        if !self.video_on_screen() {
            return;
        }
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
        if !self.video_on_screen() {
            return;
        }
        if self.state.voice.active_render.is_some() {
            self.state.voice.active_render = None;
            self.state.status_flash = Some("Render canceled.".to_string());
            self.send_bridge_cmd(UiCommand::CancelRender);
        } else {
            let label = self.state.settings.export_preset.clone();
            let (format, quality) = parse_export_choice(&label);
            self.begin_render(label, format, quality);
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

    fn on_open_permissions(&mut self, _: &OpenPermissions, _: &mut Window, cx: &mut Context<Self>) {
        self.open_permissions(cx);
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

    fn on_open_tools(&mut self, _: &OpenTools, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.tools_open {
            self.close_tools(true);
        } else {
            self.open_tools();
        }
        self.sync_ambient_player(cx);
        cx.notify();
    }

    fn on_go_settings(&mut self, _: &GoSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Settings(SettingsSection::General);
        self.sync_ambient_player(cx);
        cx.notify();
    }

    fn on_redo_turn(&mut self, _: &RedoTurn, _: &mut Window, cx: &mut Context<Self>) {
        if !self.video_on_screen() {
            return;
        }
        self.state.voice.inline_confirm_prompt = None;
        self.send_bridge_cmd(UiCommand::RedoLastEdit);
        cx.notify();
    }

    /// Closes the What's new card and keeps its day as seen, so it shows again only for a
    /// newer day.
    fn close_whats_new(&mut self) {
        if !self.state.whats_new_card {
            return;
        }
        self.state.whats_new_card = false;
        if let Some(day) = crate::whats_new::newest() {
            self.send_bridge_cmd(UiCommand::MarkWhatsNewSeen(day.id.clone()));
        }
    }

    /// "About kino": the Updates section names the version that is running.
    fn on_about(&mut self, _: &AboutKino, _: &mut Window, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Settings(SettingsSection::Updates);
        self.sync_ambient_player(cx);
        cx.notify();
    }

    /// The menu bar's app, window and help commands. They change no project state.
    fn on_window_command<A: gpui::Action>(
        &mut self,
        action: &A,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action = action as &dyn std::any::Any;
        let link = if action.is::<OpenReleaseNotes>() {
            Some("https://github.com/bayshores/kino/releases")
        } else if action.is::<OpenProjectPage>() {
            Some("https://github.com/bayshores/kino")
        } else {
            None
        };
        if let Some(url) = link {
            if let Err(err) = kino_platform::open_external_url(url) {
                self.state.status_flash = Some(format!("Could not open link: {err}"));
                cx.notify();
            }
        } else if action.is::<OpenLicenses>() {
            let shown = licenses_file()
                .ok_or_else(|| "License files were not found in this app.".to_string())
                .and_then(|file| kino_platform::reveal_in_finder(&file).map_err(|e| e.to_string()));
            if let Err(err) = shown {
                self.state.status_flash = Some(format!("Could not show the licenses: {err}"));
                cx.notify();
            }
        } else if action.is::<HideApp>() {
            cx.hide();
        } else if action.is::<HideOtherApps>() {
            cx.hide_other_apps();
        } else if action.is::<ShowAllApps>() {
            cx.unhide_other_apps();
        } else if action.is::<MinimizeWindow>() {
            window.minimize_window();
        } else if action.is::<CloseWindow>() {
            // As the red button: kino keeps running and the Dock icon opens the window again.
            window.remove_window();
        } else if action.is::<ZoomWindow>() {
            window.zoom_window();
        } else if action.is::<ToggleFullScreen>() {
            window.toggle_fullscreen();
        }
    }

    /// The "Check for Updates..." menu item: shows the Updates section and checks.
    fn on_check_for_updates(
        &mut self,
        _: &CheckForUpdates,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::Settings(SettingsSection::Updates);
        self.sync_ambient_player(cx);
        self.send_bridge_cmd(UiCommand::CheckForUpdates);
        cx.notify();
    }

    fn on_close_overlay(&mut self, _: &CloseOverlay, _: &mut Window, cx: &mut Context<Self>) {
        // A text field of the stage keeps no hold on Escape once another screen is showing.
        let stale_stage_field = self.state.screen != AppScreen::YourVideo
            && matches!(
                self.active_field,
                ActiveTextField::NewVideoPrompt
                    | ActiveTextField::ChatComposer
                    | ActiveTextField::StageNote
            );
        if stale_stage_field {
            self.active_field = ActiveTextField::None;
        }
        if crate::select_text::clear() {
            cx.notify();
            return;
        }
        if self.timeline_context_menu.take().is_some()
            || self.timeline_drag.take().is_some()
            || self.timeline_marquee.take().is_some()
        {
            cx.notify();
        } else if self.state.tools_open {
            self.close_tools(true);
            cx.notify();
        } else if self.close_slash_menu() {
            // Only the list: the words stay and the agent goes on.
            cx.notify();
        } else if film::film_grown(&self.state) && self.state.overlay == OverlayState::None {
            // The film over the window closes before anything under it is touched or stopped.
            self.leave_film(cx);
            cx.notify();
        } else if self.active_field.is_active() {
            let field = self.active_field;
            self.active_field = ActiveTextField::None;
            if matches!(self.state.overlay, OverlayState::Palette { .. }) {
                self.state.overlay = OverlayState::None;
            } else if field == ActiveTextField::ChatComposer {
                if self.any_agent_working() {
                    self.stop_active_agent();
                    self.last_escape_at = None;
                } else if self.video_on_screen() {
                    self.last_escape_at = Some(Instant::now());
                }
            }
            cx.notify();
        } else if self.state.recorder_popover_open {
            self.state.recorder_popover_open = false;
            cx.notify();
        } else if self.state.new_video_popover != NewVideoPopover::None {
            self.set_new_video_popover(NewVideoPopover::None);
            cx.notify();
        } else if self.state.redo_popover_open {
            self.state.redo_popover_open = false;
            self.redo_popover_anim.animate_popover(
                false,
                crate::motion::now(),
                self.state.settings.reduce_motion,
            );
            cx.notify();
        } else if self.state.home_vault_open {
            self.close_project_row();
            cx.notify();
        } else if matches!(
            self.state.overlay,
            OverlayState::Rewind {
                target_message_id: Some(_),
                direct: false,
                ..
            }
        ) {
            self.state.overlay = OverlayState::Rewind {
                target_message_id: None,
                selected: 0,
                direct: false,
            };
            cx.notify();
        } else if self.state.overlay != OverlayState::None {
            self.state.overlay = OverlayState::None;
            cx.notify();
        } else if self.state.screen == AppScreen::YourVideo
            && self.state.voice.inline_confirm_prompt.is_some()
        {
            // Escape answers "Undo last edit?" with Cancel.
            self.state.voice.inline_confirm_prompt = None;
            cx.notify();
        } else if self.state.screen == AppScreen::YourVideo && self.video_on_screen() {
            if self.any_agent_working() {
                self.stop_active_agent();
                self.last_escape_at = None;
            } else if !self.state.pointed_items.is_empty() || self.timeline_selection_active {
                self.state.pointed_items.clear();
                self.timeline_selection_active = false;
                for layer in &mut self.state.layers {
                    layer.selected = false;
                }
                for shot in &mut self.state.storyboard {
                    shot.selected = false;
                }
                self.last_escape_at = None;
            } else if self
                .last_escape_at
                .is_some_and(|at| at.elapsed() <= Duration::from_millis(600))
            {
                self.last_escape_at = None;
                self.open_rewind_picker(None);
            } else {
                self.last_escape_at = Some(Instant::now());
            }
            cx.notify();
        } else if let AppScreen::Settings(section) = self.state.screen
            && section != SettingsSection::General
        {
            // An open Settings panel shrinks back into its tile first.
            self.state.screen = AppScreen::Settings(SettingsSection::General);
            cx.notify();
        } else if !matches!(self.state.screen, AppScreen::YourVideo) {
            // Nothing is open on top: Escape leaves Settings or the videos screen.
            self.state.screen = AppScreen::YourVideo;
            self.sync_ambient_player(cx);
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

    fn render_body(
        &mut self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        body_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.state.screen {
            AppScreen::Projects => {
                let entity = cx.entity().clone();
                render_projects_with_focus(
                    &self.state,
                    theme,
                    &self.fonts,
                    viewport_w,
                    self.active_field == ActiveTextField::ProjectsSearch,
                    move |event, _window, cx| {
                        entity.update(cx, |view, cx| {
                            view.handle_projects_event(event, cx);
                            cx.notify();
                        });
                    },
                )
                .into_any_element()
            }
            AppScreen::Settings(_) => {
                if !self.settings_asked_connections && self.state.connections.is_none() {
                    self.settings_asked_connections = true;
                    self.send_bridge_cmd(UiCommand::ReadConnections);
                }
                let entity = cx.entity().clone();
                render_settings_with(
                    &self.state,
                    theme,
                    &self.fonts,
                    viewport_w,
                    body_h,
                    self.browse_packs_open,
                    move |event, window, cx| {
                        entity.update(cx, |view, cx| {
                            view.handle_settings_event(event, window, cx);
                            cx.notify();
                        });
                    },
                )
                .into_any_element()
            }
            AppScreen::YourVideo => {
                if self.state.stage_mode == StageMode::NewVideo {
                    return self.render_home(theme, viewport_w, viewport_h, window, cx);
                }

                match Geometry::breakpoint_for_width(viewport_w) {
                    Breakpoint::Narrow => {
                        self.render_narrow_stage(theme, viewport_w, viewport_h, window, cx)
                    }
                    Breakpoint::Medium | Breakpoint::Wide => {
                        self.render_wide_stage(theme, viewport_w, viewport_h, window, cx)
                    }
                }
            }
        }
    }
}

/// How long a status toast stays fully visible, and how long it takes to fade out (seconds).
const TOAST_HOLD_SECS: f32 = 2.4;
const TOAST_FADE_SECS: f32 = 0.35;

impl KinoWorkspaceView {
    /// Returns the status message to show as a toast and its opacity, or `None` once it has
    /// faded. An expired message is cleared, so the same text can show again later.
    /// The working meter in Director notes steps a few times a second. Nothing else moves on
    /// an otherwise still screen, so this redraws the workspace at that low rate, and only
    /// while the meter is on screen and moving: an agent is working and not paused, a project
    /// is on screen (the meter is in the notes panel, or in the stage caption when that panel
    /// is closed), the window is the active one, and Reduce Motion is off.
    /// While a screen recording runs, the top bar's time goes up once a second (each sync
    /// sets it exactly again); the task ends when the recording does.
    fn sync_recording_clock(&mut self, cx: &mut Context<Self>) {
        if !self.state.recording || self.rec_task.is_some() {
            return;
        }
        self.rec_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = weak
                    .update(cx, |this, cx| {
                        if this.state.recording {
                            this.state.recording_elapsed_secs += 1;
                            cx.notify();
                        } else {
                            this.rec_task = None;
                        }
                        this.state.recording
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    fn sync_meter_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let working =
            self.state.voice.working || self.state.crew.iter().any(|member| member.working);
        self.meter_live = working
            && !self.state.held
            && self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode != StageMode::NewVideo
            && !self.state.settings.reduce_motion
            && window.is_window_active();
        if !self.meter_live || self.meter_task.is_some() {
            return;
        }
        self.meter_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                // The side panel shows only the seconds; the stage's caption has the meter.
                let panel_open = weak
                    .update(cx, |this, _| this.state.drawer_open)
                    .unwrap_or(true);
                let step = Duration::from_millis(if panel_open {
                    1000
                } else {
                    crate::components::WORKING_ANIM_TICK_MS
                });
                cx.background_executor().timer(step).await;
                let keep = weak
                    .update(cx, |this, cx| {
                        if this.meter_live {
                            cx.notify();
                        } else {
                            this.meter_task = None;
                        }
                        this.meter_live
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    /// Plays the clip of the one card the pointer or the arrow keys are on. Nothing plays, and no
    /// clip stays in memory, while the browser is closed or covered, the window is not the active
    /// one, or Reduce Motion is on.
    fn sync_tool_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.tools_open && self.tool_clip_wanted.is_none() {
            return;
        }
        let chat_box_shows = self.state.screen == AppScreen::YourVideo
            && self.state.overlay == OverlayState::None
            && (self.state.stage_mode == StageMode::NewVideo
                || self.state.drawer_open
                    && !(self.state.drawer_idle_rail && !self.state.drawer_pinned));
        if !chat_box_shows {
            self.close_tools(false);
        }
        let playing = self.state.tools_open
            && !self.state.settings.reduce_motion
            && window.is_window_active();
        let wanted = playing
            .then(|| {
                let cursor = self
                    .tool_cursor
                    .and_then(|at| matching_tools(&self.state.tool_query).get(at).copied());
                self.tool_hovered.and_then(find_tool).or(cursor)
            })
            .flatten();
        let wanted_id = wanted.map(|tool| tool.id);
        if wanted_id == self.tool_clip_wanted {
            return;
        }
        self.tool_clip_wanted = wanted_id;
        if let Some(clip) = self.tool_clip.take() {
            cx.drop_image(clip.picture, Some(window));
        }
        self.tool_clip_task = wanted.map(|tool| {
            cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(CLIP_REST).await;
                let read = cx
                    .background_executor()
                    .spawn(async move { ToolClip::read(tool) });
                let Some(clip) = read.await else { return };
                let mut alive = weak.update(cx, |this, _| this.tool_clip = Some(clip.start()));
                while alive.is_ok() {
                    alive = weak.update(cx, |_, cx| cx.notify());
                    cx.background_executor().timer(CLIP_STEP).await;
                }
            })
        });
    }

    /// Asks the engine for the picture of the first video drawn in this pass that has none.
    /// One request at a time, and only for videos on screen: the list of wanted pictures is
    /// filled while the videos page and Home's dock are drawn, and emptied here.
    fn request_wanted_poster(&mut self) {
        let wanted = crate::projects::take_wanted_poster();
        if self.poster_job_running {
            return;
        }
        if let (Some((project_id, rev)), Some(bridge)) = (wanted, &self.live_bridge) {
            bridge.request_list_poster(project_id, rev);
            self.poster_job_running = true;
        }
    }

    /// Asks for the waveform peaks of the first sound clip the open timeline shows (nearest the
    /// playhead first) whose file has none here yet. One file at a time, and only while the
    /// window is in front with the timeline open; the answer redraws the clips
    /// (`LiveEvent::SoundPeaks`).
    fn request_sound_peaks(&mut self) {
        if self.sound_peaks_job || !self.window_active {
            return;
        }
        // A song on the stage's desk first: the desk shows it while there is no picture yet.
        // Skip songs whose peaks were already populated (for example from soundtrack measure.energy).
        let desk_song = self.state.desk.iter().find_map(|entry| match &entry.item {
            crate::desk::DeskItem::Sound { src, peaks, .. }
                if peaks.is_empty()
                    && !src.starts_with("soundtrack:")
                    && !self.sound_peaks.has(src) =>
            {
                Some(src.clone())
            }
            _ => None,
        });
        if let (Some(src), Some(bridge)) = (desk_song, &self.live_bridge) {
            bridge.request_sound_peaks(src);
            self.sound_peaks_job = true;
            return;
        }
        if !self.state.timeline_open || !self.state.timeline_ready() || !self.video_on_screen() {
            return;
        }
        let (Some(bridge), Some(doc)) = (&self.live_bridge, &self.active_document) else {
            return;
        };
        let Some(scene) = doc.scenes.get(self.state.active_scene_index) else {
            return;
        };
        let view = self.timeline_glide.view(
            self.state.project.duration_secs,
            self.timeline_zoom,
            crate::motion::now(),
        );
        // No more files than are kept, so a scene with many never asks for the same ones again.
        let wanted = crate::sound_waves::shown_sources(
            scene,
            &self.state.lanes.voice_ids,
            self.state.playhead_secs,
            view,
        )
        .into_iter()
        .take(crate::sound_waves::KEPT_FILES)
        .find(|src| !self.sound_peaks.has(src))
        // A song's beats may be measured after its wave was read: one more look per revision.
        .or_else(|| {
            let music = &self.state.lanes.music_ids;
            scene
                .layers
                .iter()
                .filter(|layer| music.contains(&layer.id))
                .map(|layer| &layer.src)
                .find(|src| self.sound_peaks.lacks_beats(src, self.document_count))
                .cloned()
        });
        if let Some(src) = wanted {
            bridge.request_sound_peaks(src);
            self.sound_peaks_job = true;
        }
    }

    /// Keeps the small pictures of the open video's shots (`shot_pictures`) up to date. They are
    /// made in the background only while the window is in front, playback stands still and the
    /// stage has drawn its own first frame.
    fn request_shot_pictures(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.active_document.clone() else {
            return;
        };
        let may_make = self.window_active
            && !self.state.playing
            && self.video_on_screen()
            && self.video_image.is_some();
        let timeline_shown = self.state.timeline_open && self.state.timeline_ready();
        let (job, released) = crate::shot_pictures::with_pictures(|pictures| {
            let job = pictures.plan(
                &document,
                self.state.active_scene_index,
                self.state.playhead_secs,
                may_make && self.live_bridge.is_some(),
                timeline_shown,
            );
            (job, pictures.take_released())
        });
        for image in released {
            cx.drop_image(image, None);
        }
        if let (Some(desk), Some(bridge)) = (job, &self.live_bridge) {
            bridge.request_shot_pictures(document, desk);
        }
    }

    /// Gives each song on the stage's desk its wave from the kept peaks (the bridge sends them
    /// without, so this runs again after each sync; at most `DESK_MAX` songs).
    fn refresh_desk_sounds(&mut self) {
        for entry in &mut self.state.desk {
            if let crate::desk::DeskItem::Sound { src, peaks, .. } = &mut entry.item
                && peaks.is_empty()
                && let Some(kept) = self.sound_peaks.peaks(src)
            {
                *peaks = crate::desk::wave_bars(&kept.peaks, crate::desk::WAVE_BARS);
            }
        }
    }

    /// Makes the shown scene's sound clip waves from the kept peaks when the document, the scene
    /// or the peaks changed, or the lanes were built again without them.
    fn refresh_sound_waves(&mut self) {
        if !self.state.timeline_open || !self.state.timeline_ready() {
            return;
        }
        let key = (
            self.document_count,
            self.state.active_scene_index,
            self.sound_peaks_answers,
        );
        if key == self.sound_waves_key && !self.state.lanes.waves.is_empty() {
            return;
        }
        let Some(doc) = self.active_document.clone() else {
            return;
        };
        let Some(scene) = doc.scenes.get(self.state.active_scene_index) else {
            return;
        };
        self.state.lanes.waves =
            crate::sound_waves::waves_for(scene, &self.state.lanes.voice_ids, &self.sound_peaks);
        self.state.lanes.beats =
            crate::sound_waves::beats_for(scene, &self.state.lanes.music_ids, &self.sound_peaks);
        self.sound_waves_key = key;
    }

    /// The agent's answer, from the moment it is done until its next turn. An old answer in a
    /// video that was just opened is not news.
    fn fresh_reply(&mut self) -> Option<gpui::SharedString> {
        let working = self.any_agent_working();
        if working {
            self.last_reply = None;
        } else if self.was_working.as_ref() == Some(&self.state.project.id) {
            let last = self.state.chat_messages.last().filter(|m| !m.is_user);
            self.last_reply = last.map(|m| m.text.clone().into());
        }
        self.was_working = working.then(|| self.state.project.id.clone());
        self.last_reply.clone()
    }

    fn sample_status_toast(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, f32)> {
        let text = self.state.status_flash.clone().filter(|t| !t.is_empty())?;
        let now = crate::motion::now();
        let started = match &self.toast_shown {
            Some((shown, at)) if *shown == text => *at,
            _ => {
                self.toast_shown = Some((text.clone(), now));
                // One wake-up when the hold ends, so the held toast needs no frames.
                cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(Duration::from_secs_f32(TOAST_HOLD_SECS))
                        .await;
                    weak.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
                now
            }
        };
        let age = now.duration_since(started).as_secs_f32();
        if age >= TOAST_HOLD_SECS + TOAST_FADE_SECS {
            self.state.status_flash = None;
            self.toast_shown = None;
            return None;
        }
        if toast_needs_frames(age) {
            window.request_animation_frame();
        }
        let alpha = if self.state.settings.reduce_motion {
            1.0
        } else if age < TOAST_ARRIVE_SECS {
            age / TOAST_ARRIVE_SECS
        } else if age > TOAST_HOLD_SECS {
            1.0 - (age - TOAST_HOLD_SECS) / TOAST_FADE_SECS
        } else {
            1.0
        };
        Some((text, alpha.clamp(0.0, 1.0)))
    }
}

/// How long the toast takes to arrive: it rises a few points and settles.
const TOAST_ARRIVE_SECS: f32 = 0.24;

/// True while a toast of this age is arriving or leaving. While it is held it does not change,
/// so it asks for no frames; a timer wakes the window when the hold ends.
fn toast_needs_frames(age: f32) -> bool {
    age < TOAST_ARRIVE_SECS || age >= TOAST_HOLD_SECS - 0.05
}

/// Shown when an action needs kino's engine and the app started without it.
const ENGINE_OFF_NOTICE: &str = "kino's engine is not running. Restart kino.";

fn parse_export_choice(label: &str) -> (String, String) {
    let lower = label.to_ascii_lowercase();
    let format = if lower.contains("webm") {
        "webm"
    } else if lower.contains("mov") || lower.contains("prores") {
        "mov"
    } else if lower.contains("gif") {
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
        let was_active = self.window_active;
        self.window_active = window.is_window_active();
        if was_active && !self.window_active {
            // The window goes to the back: what the viewing log holds goes now, open jump too.
            self.send_viewing(true);
            if self.active_resize.take().is_some() {
                self.save_panel_sizes_soon(cx);
            }
        }
        if !was_active && self.window_active {
            self.follow_mac_accessibility();
        }
        self.schedule_viewing_send(cx);
        self.settle_mood(cx);
        self.refresh_desk_sounds();
        self.refresh_sound_waves();
        self.request_sound_peaks();
        self.request_shot_pictures(cx);
        self.focus_lost.get_or_insert_with(|| {
            cx.on_focus_lost(window, |view, window, cx| {
                window.focus(&view.focus_handle, cx);
            })
        });
        if self.pending_focus_window {
            self.pending_focus_window = false;
            window.focus(&self.focus_handle, cx);
        }

        let viewport = window.viewport_size();
        let viewport_w = f32::from(viewport.width).max(320.0);
        let viewport_h = f32::from(viewport.height).max(320.0);

        if !self.auto_timeline_applied
            && self.state.stage_mode != StageMode::NewVideo
            && self.state.timeline_ready()
        {
            self.auto_timeline_applied = true;
            if !self.preserve_explicit_layout && !self.timeline_user_toggled {
                self.state.timeline_open = true;
                self.last_timeline_open = true;
            }
        }

        let reduce_motion = self.state.settings.reduce_motion;
        self.sync_meter_ticker(window, cx);
        self.sync_tool_browser(window, cx);

        let motion_prefs = crate::motion::MotionPrefs {
            reduce: reduce_motion,
        };
        if cx
            .try_global::<crate::motion::MotionPrefs>()
            .map(|prefs| prefs.reduce)
            != Some(reduce_motion)
        {
            cx.set_global(motion_prefs);
        }
        self.sync_page_change((viewport_w, viewport_h), window, cx);

        // Track overlay open and smooth exit transitions.
        let overlay_changed = std::mem::discriminant(&self.state.overlay)
            != std::mem::discriminant(&self.last_overlay);
        if overlay_changed {
            let prev = std::mem::replace(&mut self.last_overlay, self.state.overlay.clone());
            if matches!(self.state.overlay, OverlayState::None) {
                // A page that changes with it takes the menu along in its picture.
                if !matches!(prev, OverlayState::None) && !self.old_page_just_taken() {
                    self.closing_overlay = Some((prev, crate::motion::now()));
                }
                self.overlay_enter_at = None;
            } else {
                // One overlay replaces another: the old one fades out under the new one.
                if self.active_resize.take().is_some() {
                    self.save_panel_sizes_soon(cx);
                }
                self.closing_overlay =
                    (!matches!(prev, OverlayState::None)).then(|| (prev, crate::motion::now()));
                self.overlay_enter_at = Some(crate::motion::now());
                self.overlay_enter_fresh = true;
            }
        } else {
            self.last_overlay = self.state.overlay.clone();
            if self.overlay_enter_fresh {
                self.overlay_enter_fresh = false;
                self.overlay_enter_at = Some(crate::motion::now());
            }
        }

        self.timeline_zoom_anim
            .animate_to(self.zoom_aim(), crate::motion::now(), reduce_motion);
        self.timeline_zoom_anim.sample(window, reduce_motion);
        self.aim_choices(window, reduce_motion, cx);
        self.aim_film(window, reduce_motion, cx);

        let recorder_page = self.state.recorder_popover_open
            && !self.state.recorder_snapshot.active
            && !self.state.recording;
        if recorder_page == (self.recorder_behind.target() > 0.5) {
            // The control that had the keyboard goes with its page; Escape must still arrive.
            window.focus(&self.focus_handle, cx);
        }
        self.recorder_behind.animate_to(
            if recorder_page { 0.0 } else { 1.0 },
            crate::motion::now(),
            reduce_motion,
        );
        // One page is gone before the other comes, so their words never stand over each other.
        let gone_by = if recorder_page { 0.5 } else { 0.55 };
        let behind = ((self.recorder_behind.sample(window, reduce_motion) - gone_by)
            / (1.0 - gone_by))
            .max(0.0);

        let theme = self.theme();
        let is_new_video = self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode == StageMode::NewVideo;
        let audit_screen = match self.state.screen {
            AppScreen::YourVideo if is_new_video && self.state.home_vault_open => "Home (vault)",
            AppScreen::YourVideo if is_new_video => "Home",
            AppScreen::YourVideo => "YourVideo",
            AppScreen::Projects => "Projects",
            AppScreen::Settings(_) => "Settings",
        };
        crate::ui_rules::begin_screen_audit(audit_screen);
        // No bottom status band: project facts and checks live in Director notes, and short
        // confirmations show as a toast that leaves on its own.
        // The editor takes the whole window; the other pages have a strip of buttons on top.
        // Settings takes it too: an open panel stands over the strip.
        let in_editor = self.state.screen == AppScreen::YourVideo && !is_new_video;
        let in_settings = matches!(self.state.screen, AppScreen::Settings(_));
        let body_h = if in_editor || in_settings {
            viewport_h
        } else {
            (viewport_h - Geometry::TOPBAR_H).max(200.0)
        };
        let toast = self.sample_status_toast(window, cx);

        let on_photo = is_new_video;
        let strip = (!in_editor).then(|| {
            let entity = cx.entity().clone();
            // Home's photo is dark in both themes.
            let theme = if on_photo {
                KinoTheme::for_mode(ThemeMode::Dark, self.state.settings.reduce_transparency)
                    .with_contrast(self.state.settings.increase_contrast)
            } else {
                theme
            };
            div().opacity(behind).child(render_page_strip(
                &self.state,
                &theme,
                viewport_w,
                self.fullscreen,
                move |event, window, cx| {
                    entity.update(cx, |view, cx| {
                        view.handle_topbar_event(event, window, cx);
                        cx.notify();
                    });
                },
            ))
        });
        self.toast_stage_box = None;
        let raw_body = self.render_body(&theme, viewport_w, viewport_h, body_h, window, cx);
        // The body just laid the picture out, so its size is known here.
        self.stage_scale = window.scale_factor();
        self.refresh_preview_frame();
        let page_opacity = self.page_opacity();
        let body = div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .when(page_opacity * behind < 1.0, |el| {
                el.opacity(page_opacity * behind)
            })
            .child(raw_body);
        let page_move = self.page_move_layer(&theme, (viewport_w, viewport_h), window);
        let light = self.light_layer(&theme, window, cx);

        let overlay_entity = cx.entity().clone();
        let active_overlay_el = if !matches!(self.state.overlay, OverlayState::None) {
            let is_dialog = matches!(
                self.state.overlay,
                OverlayState::Palette { .. }
                    | OverlayState::Shortcuts
                    | OverlayState::Confirm { .. }
                    | OverlayState::Rewind { .. }
                    | OverlayState::DropTarget
            );
            let (motion, _) = sample_overlay_motion(
                self.overlay_enter_at,
                false,
                is_dialog,
                window,
                reduce_motion,
            );
            render_overlay_moving(
                &self.state,
                &theme,
                &self.fonts,
                viewport_w,
                viewport_h,
                &self.share_label_draft,
                self.active_field == ActiveTextField::ShareLabel,
                self.palette_selected_index,
                motion.offset_y,
                move |event, window, cx| {
                    overlay_entity.update(cx, |view, cx| {
                        if let OverlayEvent::Topbar(event) = event {
                            view.state.overlay = OverlayState::None;
                            view.handle_topbar_event(event, window, cx);
                        } else {
                            view.handle_overlay_event(event, cx);
                        }
                        cx.notify();
                    });
                },
            )
            .map(|el| {
                // Keep the full-screen overlay container flush at `inset_0()` so backdrop scrims
                // never detach from the top window edge during enter/exit animations.
                div()
                    .absolute()
                    .inset_0()
                    .opacity(motion.surface_alpha)
                    .child(el)
            })
        } else {
            None
        };
        let (closing_overlay_el, clear_closing) =
            if let Some((closing_state, started)) = self.closing_overlay.clone() {
                let is_dialog = matches!(
                    closing_state,
                    OverlayState::Palette { .. }
                        | OverlayState::Shortcuts
                        | OverlayState::Confirm { .. }
                        | OverlayState::Rewind { .. }
                        | OverlayState::DropTarget
                );
                let (motion, done) =
                    sample_overlay_motion(Some(started), true, is_dialog, window, reduce_motion);
                if done {
                    (None, true)
                } else {
                    let mut temp_state = self.state.clone();
                    temp_state.overlay = closing_state;
                    // Its controls only fade out, so they are not a second copy of the page's own.
                    let rendered = crate::ui_rules::without_claims(|| {
                        render_overlay_moving(
                            &temp_state,
                            &theme,
                            &self.fonts,
                            viewport_w,
                            viewport_h,
                            &self.share_label_draft,
                            false,
                            self.palette_selected_index,
                            motion.offset_y,
                            move |_, _, _| {},
                        )
                    })
                    .map(|el| {
                        div()
                            .absolute()
                            .inset_0()
                            .opacity(motion.surface_alpha)
                            .child(el)
                    });
                    (rendered, false)
                }
            } else {
                (None, false)
            };
        if clear_closing {
            self.closing_overlay = None;
        }
        let overlay = match (closing_overlay_el, active_overlay_el) {
            (Some(closing), Some(active)) => {
                Some(div().absolute().inset_0().child(closing).child(active))
            }
            (closing, active) => active.or(closing),
        };

        let key_ctx = if self.active_field.is_active() {
            "KinoTextInput"
        } else {
            "KinoWorkspace"
        };

        let drop_entity = cx.entity().clone();
        let mut root = div()
            .id("kino-workspace-root")
            .role(gpui::Role::Group)
            .aria_label("kino")
            .key_context(key_ctx)
            .track_focus(&self.focus_handle)
            // Remember which menu was open when the press began (see `overlay_at_press`).
            .capture_any_mouse_down(cx.listener(|view, _, _, _| {
                view.overlay_at_press = Some(view.state.overlay.clone());
                view.tools_open_at_press = Some(view.state.tools_open);
                view.new_video_popover_at_press = Some(view.state.new_video_popover);
            }))
            .on_drag_move::<PanelResizeDrag>(cx.listener(
                |view, drag: &gpui::DragMoveEvent<PanelResizeDrag>, window, cx| {
                    let Some(active) = view.active_resize else {
                        return;
                    };
                    if active.kind != drag.drag(cx).kind {
                        return;
                    }
                    let viewport = window.viewport_size();
                    let vw = f32::from(viewport.width).max(320.0);
                    let vh = f32::from(viewport.height).max(320.0);
                    let pointer = match active.kind {
                        PanelResizeKind::DrawerWidth => f32::from(drag.event.position.x),
                        PanelResizeKind::TimelineHeight | PanelResizeKind::StackedDrawerHeight => {
                            f32::from(drag.event.position.y)
                        }
                    };
                    let next = match active.kind {
                        PanelResizeKind::DrawerWidth
                        | PanelResizeKind::TimelineHeight
                        | PanelResizeKind::StackedDrawerHeight => {
                            active.start_size - (pointer - active.start_pointer)
                        }
                    };
                    view.apply_panel_resize(active.kind, next, vw, vh);
                    cx.notify();
                },
            ))
            .on_drag_move::<TimelineClipDrag>(cx.listener(
                |view, drag: &gpui::DragMoveEvent<TimelineClipDrag>, _, cx| {
                    let Some(active) = &mut view.timeline_drag else {
                        return;
                    };
                    let px_now = f32::from(drag.event.position.x);
                    let raw_delta = ((px_now - active.start_pointer_x) / active.track_w.max(1.0))
                        as f64
                        * active.view_dur;
                    let disable_snap = drag.event.modifiers.alt;
                    let snap_tol = (6.0 / active.track_w.max(1.0)) as f64 * active.view_dur;

                    // Moving a cut moves every shot after it, so only what stays is snapped to.
                    let trimmed = match &active.kind {
                        ClipDragKind::TrimShot { shot_id, .. } => view
                            .state
                            .storyboard
                            .iter()
                            .position(|shot| shot.id == *shot_id),
                        _ => None,
                    };
                    let mut snap_points = vec![0.0, view.state.playhead_secs];
                    snap_points.extend_from_slice(&view.state.locked_beats);
                    for l in &view.state.layers {
                        if !l.selected {
                            snap_points.push(l.start_secs);
                            snap_points.push(l.end_secs);
                        }
                    }

                    let mut delta = raw_delta;
                    let mut snapped = None;
                    if !disable_snap {
                        let edge_time = match &active.kind {
                            ClipDragKind::MoveSelectedLayers => {
                                view.state
                                    .layers
                                    .iter()
                                    .filter(|l| l.selected)
                                    .map(|l| l.start_secs)
                                    .fold(f64::INFINITY, f64::min)
                                    + raw_delta
                            }
                            ClipDragKind::TrimLayer {
                                edge: kino_agent::timeline_edit::TrimEdge::Start,
                                orig_start,
                                ..
                            } => orig_start + raw_delta,
                            ClipDragKind::TrimLayer {
                                edge: kino_agent::timeline_edit::TrimEdge::End,
                                orig_end,
                                ..
                            } => orig_end + raw_delta,
                            ClipDragKind::TrimShot { orig_dur, .. } => {
                                trimmed.map_or(f64::NAN, |index| {
                                    let before = &view.state.storyboard[..index];
                                    let start: f64 =
                                        before.iter().map(|s| s.duration_secs.max(0.2)).sum();
                                    start + orig_dur + raw_delta
                                })
                            }
                            ClipDragKind::ReorderShot { .. } => f64::NAN,
                        };
                        if edge_time.is_finite()
                            && let Some(&target) = snap_points.iter().min_by(|a, b| {
                                (**a - edge_time).abs().total_cmp(&(**b - edge_time).abs())
                            })
                            && (target - edge_time).abs() <= snap_tol
                        {
                            delta = raw_delta + (target - edge_time);
                            snapped = Some(target);
                        }
                    }
                    active.delta_secs = delta;
                    if snapped.is_some() && snapped != active.snap_time {
                        crate::cinema::tap(crate::cinema::Tap::Align, cx);
                    }
                    active.snap_time = snapped;

                    if let ClipDragKind::ReorderShot { orig_idx, .. } = &active.kind {
                        let orig_mid = {
                            let mut c = 0.0_f64;
                            let mut m = 0.0_f64;
                            for (i, shot) in view.state.storyboard.iter().enumerate() {
                                let d = shot.duration_secs.max(0.2);
                                if i == *orig_idx {
                                    m = c + d * 0.5;
                                    break;
                                }
                                c += d;
                            }
                            m
                        };
                        let t_now = (orig_mid + delta).max(0.0);
                        let mut cursor = 0.0_f64;
                        let mut idx = view.state.storyboard.len();
                        for (i, shot) in view.state.storyboard.iter().enumerate() {
                            let mid = cursor + shot.duration_secs.max(0.2) * 0.5;
                            if t_now < mid {
                                idx = i;
                                break;
                            }
                            cursor += shot.duration_secs.max(0.2);
                        }
                        active.target_shot_index = Some(idx);
                    }
                    cx.notify();
                },
            ))
            .on_drag_move::<TimelineMarqueeDrag>(cx.listener(
                |view, drag: &gpui::DragMoveEvent<TimelineMarqueeDrag>, _, cx| {
                    let Some(m) = &mut view.timeline_marquee else {
                        return;
                    };
                    m.cur_x = f32::from(drag.event.position.x);
                    m.cur_y = f32::from(drag.event.position.y);
                    let rect = TimelineMarqueeRect {
                        left: m.start_x.min(m.cur_x),
                        top: m.start_y.min(m.cur_y),
                        right: m.start_x.max(m.cur_x),
                        bottom: m.start_y.max(m.cur_y),
                    };
                    if (rect.right - rect.left) >= 4.0 || (rect.bottom - rect.top) >= 4.0 {
                        let (hit_layers, hit_shots) = timeline_items_in_marquee(rect);
                        for layer in &mut view.state.layers {
                            let hit = hit_layers.iter().any(|id| id == &layer.id);
                            layer.selected = if m.additive {
                                m.base_layers.iter().any(|id| id == &layer.id) || hit
                            } else {
                                hit
                            };
                        }
                        for (i, shot) in view.state.storyboard.iter_mut().enumerate() {
                            let hit = hit_shots.contains(&i);
                            shot.selected = if m.additive {
                                m.base_shots.iter().any(|id| id == &shot.id) || hit
                            } else {
                                hit
                            };
                        }
                        view.timeline_selection_active =
                            view.state.layers.iter().any(|l| l.selected)
                                || view.state.storyboard.iter().any(|s| s.selected);
                    }
                    cx.notify();
                },
            ))
            .on_mouse_move(cx.listener(|view, ev: &gpui::MouseMoveEvent, window, cx| {
                view.film_pointer_moved(ev.position, cx);
                if crate::input::drag_to(
                    ev.position,
                    ev.pressed_button == Some(gpui::MouseButton::Left),
                ) {
                    window.refresh();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    crate::input::stop_drag();
                    view.overlay_at_press = None;
                    view.tools_open_at_press = None;
                    if let Some(drag) = view.timeline_drag.take() {
                        view.commit_timeline_drag(drag);
                        cx.notify();
                    }
                    if view.timeline_marquee.take().is_some() {
                        cx.notify();
                    }
                    if view.active_resize.take().is_some() {
                        view.refresh_preview_frame();
                        view.save_panel_sizes_soon(cx);
                        cx.notify();
                    }
                    // Stage events are queued, so the Home menus clear theirs in queue order.
                    let _ = view.signal_tx.send(ShellSignal::PressEnded);
                }),
            )
            .on_drop::<ExternalPaths>(move |paths, _window, cx| {
                drop_entity.update(cx, |view, cx| {
                    let dropped: Vec<String> = paths
                        .paths()
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect();
                    if !dropped.is_empty() {
                        if view.state.stage_mode == StageMode::NewVideo {
                            for p in dropped {
                                if !view.state.new_video_attachments.contains(&p) {
                                    view.state.new_video_attachments.push(p);
                                }
                            }
                        } else {
                            view.add_files(paths.paths().to_vec(), FilesFor::AgentNow);
                        }
                        cx.notify();
                    }
                });
            })
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_toggle_timeline))
            .on_action(cx.listener(Self::on_toggle_drawer))
            .on_action(cx.listener(Self::on_toggle_follow))
            .on_action(cx.listener(Self::on_toggle_play))
            .on_action(cx.listener(Self::on_step_back))
            .on_action(cx.listener(Self::on_step_forward))
            .on_action(cx.listener(Self::on_undo_turn))
            .on_action(cx.listener(Self::on_cut_text))
            .on_action(cx.listener(Self::on_copy_text))
            .on_action(cx.listener(Self::on_paste_text))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_redo_turn))
            .on_action(cx.listener(Self::on_about))
            .on_action(cx.listener(Self::on_window_command::<HideApp>))
            .on_action(cx.listener(Self::on_window_command::<HideOtherApps>))
            .on_action(cx.listener(Self::on_window_command::<ShowAllApps>))
            .on_action(cx.listener(Self::on_window_command::<MinimizeWindow>))
            .on_action(cx.listener(Self::on_window_command::<CloseWindow>))
            .on_action(cx.listener(Self::on_window_command::<ZoomWindow>))
            .on_action(cx.listener(Self::on_window_command::<ToggleFullScreen>))
            .on_action(cx.listener(Self::on_window_command::<OpenReleaseNotes>))
            .on_action(cx.listener(Self::on_window_command::<OpenLicenses>))
            .on_action(cx.listener(Self::on_window_command::<OpenProjectPage>))
            .on_action(cx.listener(Self::on_start_render))
            .on_action(cx.listener(Self::on_open_palette))
            .on_action(cx.listener(Self::on_toggle_shortcuts))
            .on_action(cx.listener(Self::on_open_permissions))
            .on_action(cx.listener(Self::on_go_your_video))
            .on_action(cx.listener(Self::on_go_crew_or_agents))
            .on_action(cx.listener(Self::on_go_projects))
            .on_action(cx.listener(Self::on_open_tools))
            .on_action(cx.listener(Self::on_go_settings))
            .on_action(cx.listener(Self::on_check_for_updates))
            .on_action(cx.listener(Self::on_close_overlay))
            .w_full()
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .relative()
            .bg(theme.bg0)
            .text_color(theme.fg0)
            .font_family(self.fonts.ui_sans.clone());

        root = root.child(light);
        if is_new_video {
            root = root
                .child(body)
                .child(div().absolute().top_0().left_0().right_0().children(strip));
        } else if in_settings {
            root = root
                .child(div().absolute().top_0().left_0().right_0().children(strip))
                .child(body);
        } else {
            root = root.children(strip).child(body);
        }
        root = root.children(page_move);
        // The Mac's window buttons stand in their pill on every page; full screen hides them.
        if !self.fullscreen {
            let over_picture = on_photo || self.picture_under_window_buttons();
            root = root.child(crate::cinema::traffic_pill(&theme, over_picture));
        }

        self.request_wanted_poster();

        let on_home = self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode == StageMode::NewVideo;
        let crash_base = if on_home { 96.0 } else { 28.0 };
        {
            // The notice fades in and out (it keeps its look while it fades away).
            let notice_theme = theme;
            let on_show = cx.listener(|view, _, _, cx| {
                if let Some(log) = view.state.crash_log.take()
                    && let Err(err) = kino_platform::reveal_in_finder(&log)
                {
                    view.state.status_flash = Some(format!("Could not show the log: {err}"));
                }
                cx.notify();
            });
            let on_dismiss = cx.listener(|view, _, _, cx| {
                view.state.crash_log = None;
                cx.notify();
            });
            root = root.child(crate::motion::presence_keep(
                "crash-notice",
                self.state.crash_log.clone(),
                move |_, t| {
                    div()
                        .absolute()
                        .inset_0()
                        .opacity(t)
                        .child(render_crash_notice(
                            crash_base,
                            &notice_theme,
                            on_show,
                            on_dismiss,
                        ))
                },
            ));
        }
        let said = [
            (
                "spoken-news",
                crate::reach::news(&self.state).map(Into::into),
            ),
            ("spoken-reply", self.fresh_reply()),
            (
                "spoken-commands",
                self.slash_view().map(|list| list.spoken().into()),
            ),
            (
                "spoken-toast",
                toast.as_ref().map(|(text, _)| text.clone().into()),
            ),
        ];
        for (id, words) in said {
            root = root
                .children(words.map(|words| kino_platform::LiveRegionElement::unseen(id, words)));
        }
        if let Some((text, alpha)) = toast {
            let (left, right, floor) = match self.toast_stage_box {
                Some((l, r, b)) => (l, r, Some(b)),
                None => (0.0, 0.0, None),
            };
            // A toast shown while the crash notice is up sits just above it; it glides up and
            // down when the notice comes and goes instead of jumping 46 points.
            let toast_theme = theme;
            root = root.child(crate::motion::tween_on(
                "crash-lift",
                self.state.crash_log.is_some(),
                move |t| {
                    let lifted = crash_base + 46.0 * t;
                    let bottom = floor.map_or(lifted, |b| b.max(lifted));
                    render_status_toast_in(&text, alpha, left, right, bottom, &toast_theme)
                },
            ));
        }
        root = root.children(self.chip_in_flight(window));
        if on_home {
            let size = window.viewport_size();
            let compact =
                !crate::whats_new::card_fits(f32::from(size.width), f32::from(size.height));
            root = root.child(crate::whats_new::render_whats_new_card(
                // One question at a time: the news waits behind the permissions.
                self.state.whats_new_card && self.state.overlay != OverlayState::Permissions,
                compact,
                &theme,
                &self.fonts,
                cx.listener(|view, _, _, cx| {
                    view.close_whats_new();
                    view.state.screen = AppScreen::Settings(SettingsSection::Updates);
                    view.sync_ambient_player(cx);
                    cx.notify();
                }),
                cx.listener(|view, _, _, cx| {
                    view.close_whats_new();
                    cx.notify();
                }),
            ));
        }

        if let Some(menu) = self.timeline_context_menu.as_ref() {
            let ctx_entity = cx.entity().clone();
            root = root.child(crate::timeline::render_timeline_context_menu(
                &self.state,
                menu,
                viewport_w,
                viewport_h,
                &theme,
                &self.fonts,
                move |event, _window, cx| {
                    ctx_entity.update(cx, |view, cx| {
                        view.handle_timeline_event(event, cx);
                        cx.notify();
                    });
                },
            ));
        }
        if let Some(overlay_el) = overlay {
            root = root.child(overlay_el);
        }
        let rec_entity = cx.entity().clone();
        root = root.child(crate::recorder_popover::render_recorder_popover(
            &self.state,
            &theme,
            &self.fonts,
            viewport_w,
            viewport_h,
            on_photo,
            move |event, window, cx| {
                rec_entity.update(cx, |view, cx| {
                    view.handle_recorder_event(event, window, cx);
                    cx.notify();
                });
            },
        ));
        let wipe = self.theme_wipe_overlay(window, cx);
        self.last_frame_had_theme_wipe = wipe.is_some();
        if let Some(wipe) = wipe {
            root = root.child(wipe);
        }

        let duplicates = crate::ui_rules::finish_screen_audit();
        debug_assert!(
            duplicates.is_empty(),
            "UI rule R6 failed:\n{}",
            duplicates
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        );

        root
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThemeWipeDir {
    Expand,
    Retract,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ThemeWipeTogglePlan {
    SnapCancel,
    FreshExpand,
    ReverseToRetract { start_radius: f32 },
    ReverseToExpand { start_radius: f32 },
}

fn plan_theme_wipe_reverse(
    dir: ThemeWipeDir,
    last_painted_radius: f32,
    reach: f32,
    band: f32,
) -> ThemeWipeTogglePlan {
    match dir {
        ThemeWipeDir::Expand => {
            if last_painted_radius <= band {
                ThemeWipeTogglePlan::SnapCancel
            } else if last_painted_radius >= reach - band {
                ThemeWipeTogglePlan::FreshExpand
            } else {
                ThemeWipeTogglePlan::ReverseToRetract {
                    start_radius: (last_painted_radius - band).max(0.0),
                }
            }
        }
        ThemeWipeDir::Retract => ThemeWipeTogglePlan::ReverseToExpand {
            start_radius: last_painted_radius.clamp(0.0, reach),
        },
    }
}

/// Interruptible circular theme reveal. Holds the clean starting theme outside the circle and,
/// when reversed mid-wipe, holds a clean snapshot of the inner circle so fast toggling never
/// captures concentric half-wiped bands.
struct ThemeWipe {
    outer_picture: Arc<RenderImage>,
    inner_picture: Option<Arc<RenderImage>>,
    origin: gpui::Point<gpui::Pixels>,
    size: gpui::Size<gpui::Pixels>,
    dir: ThemeWipeDir,
    start_radius: f32,
    last_painted_radius: f32,
    started: Instant,
    duration: Duration,
}

/// Converts tightly-packed RGBA8 pixel bytes into a GPUI BGRA `RenderImage`.
pub fn rgba_to_render_image(width: u32, height: u32, rgba: &[u8]) -> Option<Arc<RenderImage>> {
    bgra_to_render_image(width, height, rgba_to_bgra(rgba))
}

pub(crate) fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = rgba.to_vec();
    for px_chunk in bgra.as_chunks_mut::<4>().0 {
        px_chunk.swap(0, 2);
    }
    bgra
}

/// A picture from its own bytes; `None` when they do not fit the size.
pub(crate) fn bgra_to_render_image(
    width: u32,
    height: u32,
    bgra: Vec<u8>,
) -> Option<Arc<RenderImage>> {
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if bgra.len() != expected || expected == 0 {
        return None;
    }
    let buffer = RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(buffer)])))
}

/// The third-party notices: in the app's `Contents/Resources/licenses`, or, run from the source
/// folder, the repository's own `THIRD_PARTY_NOTICES.md`.
fn licenses_file() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    exe.ancestors().skip(1).find_map(|folder| {
        [
            folder.join("Resources/licenses/THIRD_PARTY_NOTICES.md"),
            folder.join("THIRD_PARTY_NOTICES.md"),
        ]
        .into_iter()
        .find(|file| file.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::pages::{POINTER_GROW_H, POINTER_GROW_W, pointer_rect};
    use super::side::gliding_drawer_layout;
    use super::*;

    #[test]
    fn the_licenses_are_found_beside_kino() {
        // Run from the source folder, the repository's notices are the ones shown.
        let file = licenses_file().expect("notices");
        assert!(
            file.ends_with("THIRD_PARTY_NOTICES.md"),
            "{}",
            file.display()
        );
    }

    #[gpui::test]
    fn keys_add_tools_to_the_note(cx: &mut gpui::TestAppContext) {
        cx.update(register_workspace_keybindings);
        let mut state = AppState::demo_populated();
        state.settings.reduce_motion = true;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.focus(&view);
        let tools = |view: &KinoWorkspaceView| view.state.chat_tools.clone();

        // F4 opens the browser with the caret in its search.
        cx.simulate_keystrokes("f4");
        view.read_with(cx, |v, _| {
            assert!(v.state.tools_open);
            assert_eq!(v.active_field, ActiveTextField::ToolSearch);
        });
        // Arrows highlight a card and Enter adds it. Typing highlights the best match.
        cx.simulate_keystrokes("down right enter");
        cx.simulate_keystrokes("c h a r t enter");
        view.read_with(cx, |v, _| assert_eq!(tools(v), ["type", "chart"]));
        // Enter again takes it off.
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |v, _| assert_eq!(tools(v), ["type"]));

        // Escape goes back to the note. Without the engine nothing is sent, and the tool stays.
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| {
            assert!(!v.state.tools_open);
            assert_eq!(v.active_field, ActiveTextField::ChatComposer);
        });
        // Cut, copy and paste in the note: Cmd+A selects all, Cmd+X cuts into the clipboard,
        // Cmd+V puts it back at the caret.
        view.update(cx, |v, _| v.chat_draft = "warmer colors".to_string());
        cx.simulate_keystrokes("cmd-a cmd-x");
        view.read_with(cx, |v, _| assert_eq!(v.chat_draft, ""));
        cx.simulate_keystrokes("cmd-v cmd-v");
        view.read_with(cx, |v, _| {
            assert_eq!(v.chat_draft, "warmer colorswarmer colors")
        });
        view.update(cx, |v, _| v.chat_draft = "slower".to_string());
        cx.simulate_keystrokes("cmd-a cmd-c");
        view.read_with(cx, |v, _| assert_eq!(v.chat_draft, "slower"));
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("slower")
        );
        view.update(cx, |v, _| v.chat_draft.clear());
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.status_flash.as_deref(), Some(ENGINE_OFF_NOTICE));
            assert_eq!(tools(v), ["type"]);
        });

        // So does closing it with its + button, where the press already closed the browser.
        view.update_in(cx, |v, window, cx| {
            v.open_tools();
            v.tools_open_at_press = Some(true);
            v.close_tools(false);
            v.handle_drawer_event(DrawerEvent::ToggleTools, window, cx);
            assert!(!v.state.tools_open);
            assert_eq!(v.active_field, ActiveTextField::ChatComposer);
        });
    }

    #[gpui::test]
    fn one_click_picks_the_home_background(cx: &mut gpui::TestAppContext) {
        let mut state = AppState::demo_populated();
        state.screen = AppScreen::Settings(SettingsSection::Home);
        state.settings.stage_mode = StageBackgroundMode::Rotate;
        state.settings.reduce_motion = true;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.simulate_resize(gpui::size(px(1280.0), px(1400.0)));
        let kept = |view: &KinoWorkspaceView| {
            let s = &view.state.settings;
            (
                s.stage_mode,
                s.stage_theme_id.clone(),
                s.pinned_stage_id.clone(),
            )
        };
        let keep = |id: &str| (StageBackgroundMode::Pinned, id.to_string(), id.to_string());

        let card = cx
            .debug_bounds("background-seascape")
            .expect("the Seascape card is on screen");
        cx.simulate_click(card.center(), gpui::Modifiers::default());
        view.read_with(cx, |v, _| assert_eq!(kept(v), keep("seascape")));
    }

    #[gpui::test]
    fn picking_an_agent_keeps_its_menu_open_on_its_models(cx: &mut gpui::TestAppContext) {
        let mut state = AppState::demo_populated();
        state.new_video_popover = NewVideoPopover::Agent;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        view.update(cx, |v, cx| {
            v.handle_stage_event(StageEvent::SelectNewVideoAgent("Codex".into()), cx);
            assert_eq!(v.state.settings.selected_agent_app, "Codex");
            assert_eq!(v.state.new_video_popover, NewVideoPopover::Agent);
            assert_eq!(v.state.new_video_model_app.as_deref(), Some("Codex"));
        });
    }

    #[gpui::test]
    fn keys_step_scenes_zoom_the_stage_filter_the_log_and_close(cx: &mut gpui::TestAppContext) {
        cx.update(register_workspace_keybindings);
        let mut doc = kino_schema::create_document();
        let mut outro = kino_schema::create_scene();
        outro.id = "outro".to_string();
        outro.duration = 2.0;
        outro.width = 1080.0;
        outro.height = 1920.0;
        outro.layers = vec![kino_schema::create_layer(kino_schema::LayerType::Text)];
        doc.scenes.push(outro);
        let mut state = AppState::demo_populated();
        state.settings.reduce_motion = true;
        state.scenes = crate::live_bridge::scenes_from_document(&doc);
        // A new scene counts as empty; the video is not empty while any scene has a layer.
        assert!(state.scenes[0].empty && !state.scenes[1].empty && !state.video_empty());
        state.storyboard = crate::live_bridge::storyboard_from_document(&doc);
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view =
                KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx);
            view.set_active_document(doc);
            view
        });
        cx.focus(&view);

        // `}` shows the next scene on the stage, timeline and storyboard; `{` wraps back around.
        cx.simulate_keystrokes("}");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.active_scene_index, 1);
            assert_eq!(
                (v.state.project.width, v.state.project.height),
                (1080, 1920)
            );
            assert_eq!(v.state.project.duration_secs, 2.0);
            assert_eq!(v.state.layers.len(), 1);
            assert!(v.state.storyboard[1].selected && !v.state.storyboard[0].selected);
        });
        cx.simulate_keystrokes("{ {");
        view.read_with(cx, |v, _| assert_eq!(v.state.active_scene_index, 1));
        // Timeline zoom moved to `<` and `>`.
        cx.simulate_keystrokes(">");
        view.read_with(cx, |v, _| assert_eq!(v.timeline_zoom, 1.5));

        // `o` draws the stage at full quality; `+` zooms the stage over the panes, `_` restores.
        cx.simulate_keystrokes("o +");
        view.read_with(cx, |v, _| {
            assert!(v.state.stage_full_quality);
            assert!(v.state.stage_maximized);
        });
        cx.simulate_keystrokes("_");
        view.read_with(cx, |v, _| assert!(!v.state.stage_maximized));

        // `/` opens the Activity log with the caret in its filter.
        cx.simulate_keystrokes("/ t i t l e");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.drawer_tab, DrawerTab::Activity);
            assert_eq!(v.active_field, ActiveTextField::ActivityFilter);
            assert_eq!(v.state.activity_filter, "title");
            // Every word must be in the turn's summary or one of its calls.
            let turn = &v.state.activity_turns[0];
            assert!(crate::drawer::turn_matches_filter(turn, "TITLE frames"));
            assert!(!crate::drawer::turn_matches_filter(turn, "title zebra"));
        });

        // Cmd+W closes the window.
        cx.simulate_keystrokes("cmd-w");
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
    }

    #[gpui::test]
    fn tab_and_return_mark_a_found_sound(cx: &mut gpui::TestAppContext) {
        cx.update(register_workspace_keybindings);
        let mut state = AppState::demo_populated();
        state.settings.reduce_motion = true;
        state.drawer_open = true;
        state.crew.clear();
        state.drawer_tab = DrawerTab::Activity;
        state.studying.found = vec![crate::state::FoundRef {
            id: "yt:c".into(),
            title: "Whoosh".into(),
            sound: true,
            ..Default::default()
        }];
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.focus(&view);
        let taste = |v: &KinoWorkspaceView| v.state.studying.found[0].taste;
        // A key press is a key down and a key up; the button acts on the key up.
        let press = |keys: &str, cx: &mut gpui::VisualTestContext| {
            cx.simulate_keystrokes(keys);
            cx.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse("enter").expect("enter"),
            });
        };
        // Tab passes the title and Export, then reaches Use in the panel, and Return presses it;
        // the next Tab reaches No. The buttons under the film come after the panel.
        press("tab tab tab enter", cx);
        view.read_with(cx, |v, _| assert_eq!(taste(v), Some(true)));
        press("tab enter", cx);
        view.read_with(cx, |v, _| assert_eq!(taste(v), Some(false)));
    }

    #[gpui::test]
    fn enter_in_the_note_box_answers_a_checkpoint_but_never_an_approval(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(register_workspace_keybindings);
        for (kind, answered) in [(DecisionKind::Stop, true), (DecisionKind::Approval, false)] {
            let mut state = AppState::demo_populated();
            state.stage_mode = StageMode::Decision(kind);
            state.decision = Some(crate::state::DecisionPayload {
                kind,
                target: Default::default(),
                question: "Allow overwriting reel.mp4 with rev 3?".to_string(),
                context_detail: None,
                options: Vec::new(),
                watched_index: 0,
                span_start_secs: None,
                span_end_secs: None,
                note_text: String::new(),
                primary_label: String::new(),
                secondary_label: None,
                reject_label: None,
            });
            let (view, cx) = cx.add_window_view(|_, cx| {
                KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
            });
            // The approval case: it took a checkpoint's place while the person wrote the note.
            view.update_in(cx, |v, window, cx| {
                v.focus_text_field(ActiveTextField::DecisionNote, window, cx);
            });
            cx.simulate_keystrokes("enter");
            view.read_with(cx, |v, _| {
                assert_eq!(v.state.decision.is_none(), answered, "{kind:?}");
            });
        }
    }

    #[test]
    fn the_launch_theme_stays_until_the_window_saves() {
        let mut state = AppState::demo_populated();
        keep_launch_theme(&mut state, Some(ThemeMode::Light), 0);
        assert_eq!(state.settings.theme_mode, ThemeMode::Light);
        assert_eq!(state.settings.theme_preference, ThemePreference::Light);
        // Once this window saved its own settings, the synced theme is the person's choice.
        state.settings.theme_mode = ThemeMode::Dark;
        keep_launch_theme(&mut state, Some(ThemeMode::Light), 1);
        assert_eq!(state.settings.theme_mode, ThemeMode::Dark);
    }

    #[test]
    fn held_toast_asks_for_no_frames() {
        assert!(toast_needs_frames(0.0));
        assert!(!toast_needs_frames(TOAST_HOLD_SECS / 2.0));
        assert!(toast_needs_frames(TOAST_HOLD_SECS));
    }

    #[test]
    fn an_opened_video_grows_from_the_pointer_when_its_card_was_not_drawn() {
        let rect = pointer_rect(gpui::point(px(10.0), px(890.0)), (1440.0, 900.0));
        assert_eq!(
            rect.origin,
            gpui::point(px(0.0), px(900.0 - POINTER_GROW_H))
        );
        assert_eq!(
            rect.size,
            gpui::size(px(POINTER_GROW_W), px(POINTER_GROW_H))
        );
    }

    #[gpui::test]
    fn opening_a_video_from_home_draws_the_page_it_leaves(cx: &mut gpui::TestAppContext) {
        let clock = crate::motion::hold_clock();
        let mut state = AppState::demo_populated();
        state.stage_mode = StageMode::NewVideo;
        let id = state.projects.first().expect("a video").id.clone();
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        view.update(cx, |v, cx| {
            v.handle_projects_event(ProjectsEvent::OpenProject(id), cx);
            cx.notify();
        });
        // Home still shows under the growing editor. Both have a video picker, and Home's is
        // only a picture by now, so the one-control-per-job check (R6) must not count it.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |v, _| assert!(v.page_move.is_some()));
        // Once it is over nothing of the move is left, so the window draws no more frames.
        for _ in 0..12 {
            clock.advance(std::time::Duration::from_millis(250));
            cx.update(|window, cx| {
                view.update(cx, |_, cx| cx.notify());
                window.draw(cx).clear(cx);
            });
        }
        view.read_with(cx, |v, _| assert!(v.page_move.is_none()));
    }

    #[test]
    fn gliding_side_panel_keeps_its_full_layout_width() {
        // Half open: laid out at the full width, half faded. The rail keeps the box width.
        assert_eq!(gliding_drawer_layout(180.0, 360.0, false), (360.0, 0.5));
        assert_eq!(gliding_drawer_layout(360.0, 360.0, false), (360.0, 1.0));
        assert_eq!(gliding_drawer_layout(120.0, 360.0, true), (120.0, 1.0));
    }

    #[test]
    fn rgba_to_render_image_swaps_red_and_blue_for_gpui_bgra() {
        let rgba = [0xf7u8, 0xd4, 0x17, 0xff];
        let image = rgba_to_render_image(1, 1, &rgba).expect("valid 1x1 image");
        let bytes = image.as_bytes(0).expect("frame bytes");
        assert_eq!(bytes, &[0x17, 0xd4, 0xf7, 0xff]);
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
        // The progress pill names the export as the menu does, never by its id.
        assert_eq!(
            crate::overlays::export_choice_label("final-mp4"),
            "Final MP4"
        );
    }

    #[test]
    fn theme_wipe_reverse_plan_handles_fast_toggles_cleanly() {
        let reach = 1000.0;
        let band = 0.5;
        // Same-frame double click before the circle opened snaps cleanly.
        assert_eq!(
            plan_theme_wipe_reverse(ThemeWipeDir::Expand, 0.0, reach, band),
            ThemeWipeTogglePlan::SnapCancel
        );
        assert_eq!(
            plan_theme_wipe_reverse(ThemeWipeDir::Expand, 0.5, reach, band),
            ThemeWipeTogglePlan::SnapCancel
        );
        // Mid-expand reverses to retract strictly inside last painted radius.
        assert_eq!(
            plan_theme_wipe_reverse(ThemeWipeDir::Expand, 320.0, reach, band),
            ThemeWipeTogglePlan::ReverseToRetract {
                start_radius: 319.5
            }
        );
        // Nearly finished expand starts a fresh clean expand.
        assert_eq!(
            plan_theme_wipe_reverse(ThemeWipeDir::Expand, 999.5, reach, band),
            ThemeWipeTogglePlan::FreshExpand
        );
        // Mid-retract reverses back to expand reusing the clean outer snapshot.
        assert_eq!(
            plan_theme_wipe_reverse(ThemeWipeDir::Retract, 180.0, reach, band),
            ThemeWipeTogglePlan::ReverseToExpand {
                start_radius: 180.0
            }
        );
        assert_eq!(
            plan_theme_wipe_reverse(ThemeWipeDir::Retract, 1200.0, reach, band),
            ThemeWipeTogglePlan::ReverseToExpand {
                start_radius: 1000.0
            }
        );
    }

    #[gpui::test]
    fn escape_stops_running_agent_and_double_escape_opens_rewind(cx: &mut gpui::TestAppContext) {
        cx.update(register_workspace_keybindings);
        let mut state = AppState::demo_populated();
        state.settings.reduce_motion = true;
        state.project.rev = 5;
        state.voice.working = true;
        state.voice.headline = "Editing intro...".to_string();
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.focus(&view);

        // Escape while focused in the chat composer stops the active agent immediately.
        view.update(cx, |v, _| v.active_field = ActiveTextField::ChatComposer);
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| {
            assert!(!v.state.voice.working);
            assert_eq!(v.state.voice.headline, "Stopped.");
            assert_eq!(v.state.overlay, OverlayState::None);
        });

        // Escape when unfocused and working also stops the agent without opening Rewind.
        view.update(cx, |v, _| {
            v.state.voice.working = true;
            v.active_field = ActiveTextField::None;
            v.last_escape_at = Some(Instant::now());
        });
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| {
            assert!(!v.state.voice.working);
            assert_eq!(v.state.overlay, OverlayState::None);
        });

        // Double Escape when idle opens Rewind step 1; down + enter picks m-1; enter confirms.
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| assert_eq!(v.state.overlay, OverlayState::None));
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.state.overlay,
                OverlayState::Rewind {
                    target_message_id: None,
                    selected: 0,
                    direct: false,
                }
            );
        });
        // Rewind shows in the chat, so the chat opens.
        view.read_with(cx, |v, _| {
            assert!(v.state.drawer_open && v.state.drawer_tab == DrawerTab::Chat);
        });
        // The list reads newest at the bottom: [m-1, m-3]. Up selects m-1, Enter opens step 2.
        cx.simulate_keystrokes("up enter");
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.state.overlay,
                OverlayState::Rewind {
                    target_message_id: Some("m-1".to_string()),
                    selected: 0,
                    direct: false,
                }
            );
        });
        // Enter confirms VideoAndChat (local fallback truncates chat & restores draft).
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.overlay, OverlayState::None);
            assert!(v.state.chat_messages.is_empty());
            assert!(v.chat_draft.contains("18-second launch teaser"));
        });
    }

    #[gpui::test]
    fn open_rewind_from_message_opens_scope_step_directly(cx: &mut gpui::TestAppContext) {
        cx.update(register_workspace_keybindings);
        let mut state = AppState::demo_populated();
        state.settings.reduce_motion = true;
        state.project.rev = 5;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.focus(&view);
        view.update_in(cx, |v, window, cx| {
            v.handle_drawer_event(DrawerEvent::OpenRewind("m-3".to_string()), window, cx);
        });
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.state.overlay,
                OverlayState::Rewind {
                    target_message_id: Some("m-3".to_string()),
                    selected: 0,
                    direct: true,
                }
            );
        });
        // Escape closes directly instead of stepping back to the list.
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| assert_eq!(v.state.overlay, OverlayState::None));

        // Reply quotes the message in the note box and puts the caret there.
        view.update_in(cx, |v, window, cx| {
            v.chat_draft = "and".to_string();
            v.handle_drawer_event(DrawerEvent::ReplyTo("m-1".to_string()), window, cx);
        });
        view.read_with(cx, |v, _| {
            assert!(v.chat_draft.starts_with("> "));
            assert!(v.chat_draft.ends_with("\n\nand"));
            assert_eq!(v.active_field, ActiveTextField::ChatComposer);
        });
        assert_eq!(reply_draft("a\nb", ""), "> a\n> b\n\n");
        assert!(reply_draft(&"x".repeat(400), "").ends_with("x...\n\n"));
    }

    #[gpui::test]
    fn dragging_panel_splitters_updates_sizes_and_double_click_resets(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point};
        cx.update(register_workspace_keybindings);
        let mut state = AppState::demo_populated();
        state.settings.reduce_motion = true;
        state.stage_mode = StageMode::Live;
        state.drawer_open = true;
        state.drawer_idle_rail = false;
        state.timeline_open = true;

        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let (vw, vh) = cx.update(|window, _| {
            let vp = window.viewport_size();
            (f32::from(vp.width), f32::from(vp.height))
        });
        // The editor has no page margin and no gap: the panel ends at the window's edge.
        let (margin, gap, inner_w) = (0.0, 0.0, vw);
        let default_drawer_w = match Geometry::breakpoint_for_width(vw) {
            Breakpoint::Wide => Geometry::drawer_width_beside_film(vw, vh),
            _ => Geometry::clamp_drawer_width_medium(None, inner_w, gap),
        };
        let handle_x = vw - margin - default_drawer_w;
        let handle_y = Geometry::TOPBAR_H + 160.0;

        // Drag the drawer splitter left by 80px to widen the drawer.
        cx.update(|window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(handle_x), px(handle_y)),
                    pressed_button: None,
                    modifiers: gpui::Modifiers::default(),
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(MouseDownEvent {
                    position: point(px(handle_x), px(handle_y)),
                    modifiers: gpui::Modifiers::default(),
                    button: MouseButton::Left,
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(handle_x - 4.0), px(handle_y)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: gpui::Modifiers::default(),
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(handle_x - 80.0), px(handle_y)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: gpui::Modifiers::default(),
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseUp(MouseUpEvent {
                    position: point(px(handle_x - 80.0), px(handle_y)),
                    modifiers: gpui::Modifiers::default(),
                    button: MouseButton::Left,
                    click_count: 1,
                }),
                cx,
            );
            window.draw(cx).clear(cx);
        });

        let expected_w = match Geometry::breakpoint_for_width(vw) {
            Breakpoint::Wide => {
                Geometry::clamp_drawer_width_wide(Some(default_drawer_w + 80.0), inner_w, gap)
            }
            _ => Geometry::clamp_drawer_width_medium(Some(default_drawer_w + 80.0), inner_w, gap),
        };
        view.read_with(cx, |v, _| {
            let got = v.state.panel_sizes.drawer_width.expect("drawer_width set");
            assert!(
                (got - expected_w).abs() < 2.0,
                "expected drawer_width ~{expected_w} on {vw}x{vh}, got {got}"
            );
            assert!(v.active_resize.is_none());
        });

        // Double-click at the new splitter position resets drawer_width back to None.
        let new_handle_x = vw - margin - expected_w;
        cx.update(|window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(new_handle_x), px(handle_y)),
                    pressed_button: None,
                    modifiers: gpui::Modifiers::default(),
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(MouseDownEvent {
                    position: point(px(new_handle_x), px(handle_y)),
                    modifiers: gpui::Modifiers::default(),
                    button: MouseButton::Left,
                    click_count: 2,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseUp(MouseUpEvent {
                    position: point(px(new_handle_x), px(handle_y)),
                    modifiers: gpui::Modifiers::default(),
                    button: MouseButton::Left,
                    click_count: 2,
                }),
                cx,
            );
        });

        view.read_with(cx, |v, _| {
            assert_eq!(v.state.panel_sizes.drawer_width, None);
        });
    }

    #[gpui::test]
    fn drawer_splitter_works_on_empty_project_before_first_clip(cx: &mut gpui::TestAppContext) {
        use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point};
        cx.update(register_workspace_keybindings);
        let mut state = AppState::demo_agent_working(false);
        state.scenes = vec![crate::state::SceneSummary {
            id: "s1".into(),
            name: "Scene 1".into(),
            duration_secs: 5.0,
            empty: true,
        }];
        state.settings.reduce_motion = true;
        state.stage_mode = StageMode::Live;
        state.drawer_open = true;
        state.drawer_idle_rail = false;
        state.timeline_open = true;
        assert!(state.video_empty());

        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let (vw, vh) = cx.update(|window, _| {
            let vp = window.viewport_size();
            (f32::from(vp.width), f32::from(vp.height))
        });
        // The editor has no page margin and no gap: the panel ends at the window's edge.
        let (margin, gap, inner_w) = (0.0, 0.0, vw);
        let default_drawer_w = match Geometry::breakpoint_for_width(vw) {
            Breakpoint::Wide => Geometry::drawer_width_beside_film(vw, vh),
            _ => Geometry::clamp_drawer_width_medium(None, inner_w, gap),
        };
        // Drag starting from the middle of the gap seam between stage and sidebar.
        let handle_x = vw - margin - default_drawer_w - gap * 0.5;
        let handle_y = Geometry::TOPBAR_H + 160.0;

        cx.update(|window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(handle_x), px(handle_y)),
                    pressed_button: None,
                    modifiers: gpui::Modifiers::default(),
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(MouseDownEvent {
                    position: point(px(handle_x), px(handle_y)),
                    modifiers: gpui::Modifiers::default(),
                    button: MouseButton::Left,
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(handle_x - 4.0), px(handle_y)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: gpui::Modifiers::default(),
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(handle_x - 60.0), px(handle_y)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: gpui::Modifiers::default(),
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseUp(MouseUpEvent {
                    position: point(px(handle_x - 60.0), px(handle_y)),
                    modifiers: gpui::Modifiers::default(),
                    button: MouseButton::Left,
                    click_count: 1,
                }),
                cx,
            );
            window.draw(cx).clear(cx);
        });

        let expected_w = match Geometry::breakpoint_for_width(vw) {
            Breakpoint::Wide => {
                Geometry::clamp_drawer_width_wide(Some(default_drawer_w + 60.0), inner_w, gap)
            }
            _ => Geometry::clamp_drawer_width_medium(Some(default_drawer_w + 60.0), inner_w, gap),
        };
        view.read_with(cx, |v, _| {
            let got = v
                .state
                .panel_sizes
                .drawer_width
                .expect("drawer_width set even when video_empty");
            assert!(
                (got - expected_w).abs() < 2.0,
                "expected drawer_width ~{expected_w}, got {got}"
            );
        });
    }

    #[gpui::test]
    fn timeline_multi_select_and_shortcuts_edit_layers_and_shots(cx: &mut gpui::TestAppContext) {
        use crate::state::{LayerKind, TimelineLayer};
        cx.update(register_workspace_keybindings);
        let mk = |id: &str, name: &str, kind: LayerKind, start: f64, end: f64, selected: bool| {
            TimelineLayer {
                id: id.into(),
                name: name.into(),
                kind,
                start_secs: start,
                end_secs: end,
                selected,
                muted: false,
                active_agent_index: None,
                changed: false,
                frame_box: None,
            }
        };
        let mut state = AppState::demo_populated();
        state.settings.reduce_motion = true;
        state.stage_mode = StageMode::Live;
        state.timeline_open = true;
        state.voice.working = false;
        for c in &mut state.crew {
            c.working = false;
        }
        state.layers = vec![
            mk("l1", "Title", LayerKind::Text, 0.0, 4.0, true),
            mk("l2", "Voiceover", LayerKind::Audio, 1.0, 5.0, false),
            mk("l3", "Caption", LayerKind::Text, 2.0, 6.0, false),
        ];
        state.playhead_secs = 2.0;

        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.run_until_parked();

        // Resting state keeps the floating selection bar hidden.
        view.read_with(cx, |v, _| {
            assert!(!v.timeline_selection_active);
        });

        // Select l1, then Shift-select l3 to select the full range [l1, l2, l3].
        view.update(cx, |v, cx| {
            v.handle_timeline_event(
                TimelineEvent::SelectLayer {
                    id: "l1".into(),
                    toggle: false,
                    range: false,
                },
                cx,
            );
            v.handle_timeline_event(
                TimelineEvent::SelectLayer {
                    id: "l3".into(),
                    toggle: false,
                    range: true,
                },
                cx,
            );
        });
        view.read_with(cx, |v, _| {
            assert!(v.timeline_selection_active);
            let sel: Vec<&str> = v
                .state
                .layers
                .iter()
                .filter(|l| l.selected)
                .map(|l| l.id.as_str())
                .collect();
            assert_eq!(sel, vec!["l1", "l2", "l3"]);
        });

        // Cmd-toggle l2 off.
        view.update(cx, |v, cx| {
            v.handle_timeline_event(
                TimelineEvent::SelectLayer {
                    id: "l2".into(),
                    toggle: true,
                    range: false,
                },
                cx,
            );
        });
        view.read_with(cx, |v, _| {
            let sel: Vec<&str> = v
                .state
                .layers
                .iter()
                .filter(|l| l.selected)
                .map(|l| l.id.as_str())
                .collect();
            assert_eq!(sel, vec!["l1", "l3"]);
        });

        // Escape clears the active timeline selection.
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| {
            assert!(!v.timeline_selection_active);
            assert!(v.state.layers.iter().all(|l| !l.selected));
        });

        // Cmd+A selects all layers again.
        cx.simulate_keystrokes("cmd-a");
        view.read_with(cx, |v, _| {
            assert!(v.timeline_selection_active);
            assert!(v.state.layers.iter().all(|l| l.selected));
        });

        // Select l1 alone, split at playhead (2.0s) via S, mute via M, duplicate via Cmd+D, delete via Backspace.
        view.update(cx, |v, cx| {
            v.handle_timeline_event(
                TimelineEvent::SelectLayer {
                    id: "l1".into(),
                    toggle: false,
                    range: false,
                },
                cx,
            );
            v.state.playhead_secs = 2.0;
        });
        cx.simulate_keystrokes("s");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.layers.len(), 4);
            let parts: Vec<(f64, f64)> = v
                .state
                .layers
                .iter()
                .filter(|l| l.name.starts_with("Title"))
                .map(|l| (l.start_secs, l.end_secs))
                .collect();
            assert_eq!(parts.len(), 2);
            assert!((parts[0].1 - 2.0).abs() < 0.01);
            assert!((parts[1].0 - 2.0).abs() < 0.01);
        });

        cx.simulate_keystrokes("m");
        view.read_with(cx, |v, _| {
            let sel_layer = v.state.layers.iter().find(|l| l.selected).expect("sel");
            assert!(sel_layer.muted);
        });

        cx.simulate_keystrokes("cmd-d");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.layers.len(), 5);
        });

        cx.simulate_keystrokes("backspace");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.layers.len(), 4);
        });
    }

    #[gpui::test]
    fn timeline_context_menu_and_ask_agent_chip_flow(cx: &mut gpui::TestAppContext) {
        use crate::state::{LayerKind, TimelineLayer};
        cx.update(register_workspace_keybindings);
        let mut state = AppState::demo_populated();
        state.settings.reduce_motion = true;
        state.stage_mode = StageMode::Live;
        state.timeline_open = true;
        state.drawer_open = false;
        state.layers = vec![TimelineLayer {
            id: "l1".into(),
            name: "Hero Title".into(),
            kind: LayerKind::Text,
            start_secs: 0.0,
            end_secs: 4.0,
            selected: false,
            muted: false,
            active_agent_index: None,
            changed: false,
            frame_box: None,
        }];

        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.run_until_parked();

        // Opening the context menu selects its target clip and stores window position.
        view.update(cx, |v, cx| {
            v.handle_timeline_event(
                TimelineEvent::OpenContextMenu {
                    pos_x: 320.0,
                    pos_y: 680.0,
                    target_layer: Some("l1".into()),
                    target_shot: None,
                },
                cx,
            );
        });
        view.read_with(cx, |v, _| {
            assert!(v.timeline_context_menu.is_some());
            assert!(v.timeline_selection_active);
            assert!(v.state.layers[0].selected);
        });

        // Escape closes the context menu first without dropping selection.
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| {
            assert!(v.timeline_context_menu.is_none());
            assert!(v.timeline_selection_active);
            assert!(v.state.layers[0].selected);
        });

        // Ask Agent populates pointed_items and opens the Notes drawer.
        view.update(cx, |v, cx| {
            v.handle_timeline_event(TimelineEvent::AskAgentAboutSelected, cx);
        });
        view.read_with(cx, |v, _| {
            assert!(v.state.drawer_open);
            assert_eq!(v.state.pointed_items.len(), 1);
            assert_eq!(v.state.pointed_items[0].id, "l1");
            assert_eq!(v.state.pointed_items[0].name, "Hero Title");
        });

        // Removing the chip clears pointed_items.
        view.update_in(cx, |v, window, cx| {
            v.handle_drawer_event(DrawerEvent::ClearPointedItems, window, cx);
        });
        view.read_with(cx, |v, _| {
            assert!(v.state.pointed_items.is_empty());
        });

        // Re-adding and submitting a chat clears pointed_items even in offline test mode?
        // Only when live bridge is present; verify Ask Agent re-populates cleanly.
        view.update(cx, |v, cx| {
            v.handle_timeline_event(TimelineEvent::AskAgentAboutSelected, cx);
        });
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.pointed_items.len(), 1);
        });
    }

    #[gpui::test]
    fn settings_theme_preference_switches_mode_and_handles_wipe_safely(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut state = AppState::demo_populated();
        state.screen = AppScreen::Settings(SettingsSection::General);
        state.settings.theme_mode = ThemeMode::Dark;
        state.settings.theme_preference = ThemePreference::Dark;
        state.settings.reduce_motion = true;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });

        // Picking the active mode leaves state unchanged.
        view.update_in(cx, |v, window, cx| {
            v.handle_settings_event(
                SettingsEvent::SetThemePreference(ThemePreference::Dark),
                window,
                cx,
            );
        });
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.settings.theme_mode, ThemeMode::Dark);
            assert_eq!(v.state.settings.theme_preference, ThemePreference::Dark);
            assert!(v.theme_wipe.is_none());
        });

        // Switching to Light updates both fields; with reduce_motion no wipe is kept.
        view.update_in(cx, |v, window, cx| {
            v.handle_settings_event(
                SettingsEvent::SetThemePreference(ThemePreference::Light),
                window,
                cx,
            );
        });
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.settings.theme_mode, ThemeMode::Light);
            assert_eq!(v.state.settings.theme_preference, ThemePreference::Light);
            assert!(v.theme_wipe.is_none());
        });

        // With motion on, switching mode runs the wipe path without panicking even offscreen.
        view.update_in(cx, |v, window, cx| {
            v.state.settings.reduce_motion = false;
            v.handle_settings_event(
                SettingsEvent::SetThemePreference(ThemePreference::Dark),
                window,
                cx,
            );
        });
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.settings.theme_mode, ThemeMode::Dark);
            assert_eq!(v.state.settings.theme_preference, ThemePreference::Dark);
        });
    }

    #[gpui::test]
    fn timeline_auto_opens_when_ready_and_ignores_toggle_before_ready(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut state = AppState::demo_empty_1s();
        state.stage_mode = StageMode::Live;
        state.timeline_open = false;
        state.settings.reduce_motion = true;
        state.voice.working = true;
        state.scenes = vec![crate::state::SceneSummary {
            id: "scene-1".into(),
            name: "Scene 1".into(),
            duration_secs: 5.0,
            empty: true,
        }];
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::new(state, BundledFonts::default(), None, cx)
        });

        cx.refresh().ok();
        // While the project is still empty, timeline stays closed and toggle does nothing.
        view.read_with(cx, |v, _| {
            assert!(!v.state.timeline_ready());
            assert!(!v.state.timeline_open);
            assert!(!v.auto_timeline_applied);
        });
        view.update_in(cx, |v, window, cx| {
            v.handle_topbar_event(TopbarEvent::ToggleTimeline, window, cx);
        });
        view.read_with(cx, |v, _| {
            assert!(!v.state.timeline_open);
            assert!(!v.timeline_user_toggled);
        });

        // Once the first layer arrives, the timeline becomes ready and opens automatically.
        view.update(cx, |v, cx| {
            v.state.scenes[0].empty = false;
            v.state.layers.push(crate::state::TimelineLayer {
                id: "l1".into(),
                name: "Title".into(),
                kind: crate::state::LayerKind::Text,
                start_secs: 0.0,
                end_secs: 3.0,
                selected: false,
                muted: false,
                active_agent_index: None,
                changed: true,
                frame_box: None,
            });
            cx.notify();
        });
        cx.refresh().ok();
        view.read_with(cx, |v, _| {
            assert!(v.state.timeline_ready());
            assert!(v.state.timeline_open);
            assert!(v.auto_timeline_applied);
        });

        // Pressing the hide button hides it and keeps it hidden across re-renders.
        view.update_in(cx, |v, window, cx| {
            v.handle_topbar_event(TopbarEvent::ToggleTimeline, window, cx);
        });
        cx.refresh().ok();
        view.read_with(cx, |v, _| {
            assert!(!v.state.timeline_open);
            assert!(v.timeline_user_toggled);
        });

        // Going Home and opening another video resets the default so it opens automatically again.
        view.update(cx, |v, cx| {
            v.enter_new_video(cx);
            v.state.stage_mode = StageMode::Live;
            cx.notify();
        });
        cx.refresh().ok();
        view.read_with(cx, |v, _| {
            assert!(v.state.timeline_open);
            assert!(v.auto_timeline_applied);
            assert!(!v.timeline_user_toggled);
        });
    }

    #[gpui::test]
    fn prompt_box_supports_select_all_range_cut_copy_paste_and_replace(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(register_workspace_keybindings);
        let mut state = AppState::demo_populated();
        state.screen = AppScreen::YourVideo;
        state.stage_mode = StageMode::NewVideo;
        state.new_video_prompt = "make me a trailer".to_string();
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        view.update_in(cx, |v, window, cx| {
            v.focus_text_field(ActiveTextField::NewVideoPrompt, window, cx);
        });
        cx.refresh().ok();

        // Cmd+A selects the entire prompt and Cmd+C copies it.
        cx.simulate_keystrokes("cmd-a cmd-c");
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("make me a trailer")
        );

        // With no selection, Cmd+C and Cmd+X leave the prompt and clipboard untouched.
        cx.write_to_clipboard(ClipboardItem::new_string("keep".to_string()));
        cx.simulate_keystrokes("right cmd-c cmd-x");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.new_video_prompt, "make me a trailer");
        });
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("keep")
        );

        // Select just the last word ("trailer"), cut it, jump to start, paste it there.
        cx.simulate_keystrokes("alt-shift-left cmd-x");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.new_video_prompt, "make me a ");
        });
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("trailer")
        );
        cx.simulate_keystrokes("home cmd-v");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.new_video_prompt, "trailermake me a ");
        });

        // Cmd+A followed by typing replaces the whole prompt.
        cx.simulate_keystrokes("cmd-a n e w");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.new_video_prompt, "new");
        });

        // Cmd+A followed by Backspace clears the whole prompt.
        cx.simulate_keystrokes("cmd-a backspace");
        view.read_with(cx, |v, _| {
            assert!(v.state.new_video_prompt.is_empty());
        });
    }

    #[gpui::test]
    fn a_slash_in_the_note_runs_commands_and_other_words_are_sent(cx: &mut gpui::TestAppContext) {
        cx.update(register_workspace_keybindings);
        let tmp = std::env::temp_dir().join(format!("kino-shell-slash-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        let mut cfg = kino_agent::ServiceConfig::new(&tmp);
        cfg.no_outside = true;
        let service = std::sync::Arc::new(kino_agent::AgentService::open(cfg).expect("service"));
        let (bridge, mut cmd_rx) =
            LiveDesktopBridge::new_test_capture(service, rt.handle().clone());

        let mut state = AppState::demo_populated();
        state.screen = AppScreen::YourVideo;
        state.stage_mode = StageMode::Live;
        state.drawer_open = true;
        state.settings.reduce_motion = true;
        state.held = false;
        state.decision = None;
        state.voice.working = true;
        state.voice.active_render = None;
        state.chat_tools = vec!["chart".to_string()];
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut v =
                KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx);
            v.live_bridge = Some(bridge);
            v
        });
        view.update_in(cx, |v, window, cx| {
            v.focus_text_field(ActiveTextField::ChatComposer, window, cx);
        });
        let list = |v: &KinoWorkspaceView| {
            v.slash_view().map_or(Vec::new(), |view| {
                view.rows.iter().map(|row| row.word).collect::<Vec<_>>()
            })
        };
        let lit = |v: &KinoWorkspaceView| {
            let view = v.slash_view().expect("the list is open");
            view.rows[view.lit].word
        };
        let mut sent = || std::iter::from_fn(|| cmd_rx.try_recv().ok()).collect::<Vec<_>>();

        // "/" opens the list. The arrows go around its ends.
        cx.simulate_keystrokes("/");
        view.read_with(cx, |v, _| assert_eq!(lit(v), "render"));
        cx.simulate_keystrokes("up");
        view.read_with(cx, |v, _| assert_eq!(lit(v), "boxes"));
        cx.simulate_keystrokes("down down");
        view.read_with(cx, |v, _| assert_eq!(lit(v), "draft"));
        // More letters start at the best match.
        cx.simulate_keystrokes("r e n");
        view.read_with(cx, |v, _| assert_eq!(lit(v), "render"));

        // Escape closes only the list. One more key opens it again.
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| {
            assert!(list(v).is_empty());
            assert_eq!(v.chat_draft, "/ren");
            assert_eq!(v.active_field, ActiveTextField::ChatComposer);
            assert!(v.state.voice.working, "the agent goes on");
        });
        cx.simulate_keystrokes("backspace");
        view.read_with(cx, |v, _| assert_eq!(lit(v), "render"));
        // Only one of the note box's menus is open at once.
        view.update(cx, |v, cx| {
            v.handle_model_switch_event(crate::model_switch::ModelSwitchEvent::TogglePopover, cx);
            assert!(v.state.model_switch_open && list(v).is_empty());
        });
        cx.simulate_keystrokes("n");
        view.read_with(cx, |v, _| {
            assert!(!v.state.model_switch_open && !list(v).is_empty())
        });
        assert!(
            !sent().iter().any(|cmd| matches!(cmd, UiCommand::StopAgent)),
            "Escape stopped the agent"
        );

        // Enter runs the lit command. The note empties, and the added tool stays.
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |v, _| {
            assert!(v.state.voice.active_render.is_some());
            assert_eq!(v.chat_draft, "");
            assert_eq!(v.state.chat_tools, ["chart"]);
        });
        let commands = sent();
        assert!(!commands.iter().any(|cmd| matches!(
            cmd,
            UiCommand::SendChat { .. } | UiCommand::QueueChat { .. } | UiCommand::SteerChat { .. }
        )));

        // Tab writes the command out, and a hold takes a note.
        view.update(cx, |v, _| v.state.voice.active_render = None);
        cx.simulate_keystrokes("/ h o tab k e e p enter");
        view.read_with(cx, |v, _| assert!(v.state.held));
        assert!(matches!(
            &sent()[..],
            [UiCommand::HoldWithNote { note }] if note == "keep"
        ));

        // A click on Send runs the lit command too, and one that has nothing to do says why.
        view.update_in(cx, |v, window, cx| {
            v.chat_draft = "/canc".to_string();
            v.handle_drawer_event(DrawerEvent::SteerChat, window, cx);
            assert_eq!(v.chat_draft, "");
            assert_eq!(
                v.state.status_flash.as_deref(),
                Some("No export is running now.")
            );
        });
        assert!(sent().is_empty());

        // "/auto" and the button switch the same thing, by the same command.
        cx.simulate_keystrokes("/ a u t o enter");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.approval_mode, ApprovalMode::Auto)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let button = cx.debug_bounds("chat-mode").expect("the mode button");
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        // The keyboard stays with the note: a space is typed there and presses nothing.
        cx.simulate_keystrokes("space");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("space").expect("space"),
        });
        view.update(cx, |v, _| {
            assert_eq!(v.state.approval_mode, ApprovalMode::Ask);
            assert_eq!(std::mem::take(&mut v.chat_draft), " ");
        });
        // Each switch says which project was on screen.
        let shown = view.read_with(cx, |v, _| v.state.project.id.clone());
        let switched: Vec<_> = (sent().into_iter())
            .map(|cmd| match cmd {
                UiCommand::SetApprovalMode { mode, project_id } => (mode, project_id),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            switched,
            [
                (ApprovalMode::Auto, Some(shown.clone())),
                (ApprovalMode::Ask, Some(shown)),
            ]
        );

        // A permission has no options to compare.
        view.update_in(cx, |v, _, cx| {
            let asked = crate::fixtures::fixture("waiting")
                .expect("fixture")
                .decision;
            v.state.decision = asked.map(|open| crate::state::DecisionPayload {
                kind: crate::state::DecisionKind::Approval,
                ..open
            });
            assert!(v.state.decision.is_some());
            v.run_slash_command("try", cx);
            let told = v.state.status_flash.as_deref();
            assert_eq!(told, Some("No options to compare now."));
            assert_eq!(v.state.stage_mode, StageMode::Live);
            v.state.decision = None;

            // "/agents" is a page also when a team works; "/seen" and "/transcript" say what is
            // missing and change nothing.
            assert!(v.state.show_crew_bar());
            v.run_slash_command("agents", cx);
            assert_eq!(v.state.screen, AppScreen::Settings(SettingsSection::Agents));
            v.state.screen = AppScreen::YourVideo;
            v.state.activity_raw_calls = false;
            let turns = std::mem::take(&mut v.state.activity_turns);
            v.run_slash_command("transcript", cx);
            assert!(!v.state.activity_raw_calls);
            v.run_slash_command("seen", cx);
            let told = v.state.status_flash.as_deref();
            assert_eq!(told, Some("The agent has not looked at any frames yet."));
            v.state.activity_turns = turns;
            v.show_chat(cx);
        });

        // A path or an unknown word is a note, sent as typed.
        view.update(cx, |v, _| v.state.chat_tools.clear());
        for note in ["/Users/x/clip.mp4 use this", "/foo bar"] {
            view.update(cx, |v, _| v.chat_draft = note.to_string());
            view.read_with(cx, |v, _| assert!(list(v).is_empty()));
            cx.simulate_keystrokes("enter");
            assert!(matches!(
                &sent()[..],
                [UiCommand::QueueChat { text, .. }] if text == note
            ));
        }

        // A command for another page leaves the note, so its keys do nothing there.
        cx.simulate_keystrokes("/ s e t t enter");
        view.read_with(cx, |v, _| {
            assert!(matches!(v.state.screen, AppScreen::Settings(_)));
            assert_eq!(v.active_field, ActiveTextField::None);
        });
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[gpui::test]
    fn composer_queues_on_enter_and_steers_on_cmd_enter_while_working(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(register_workspace_keybindings);
        let tmp =
            std::env::temp_dir().join(format!("kino-shell-queue-steer-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        let mut cfg = kino_agent::ServiceConfig::new(&tmp);
        cfg.no_outside = true;
        let service = std::sync::Arc::new(kino_agent::AgentService::open(cfg).expect("service"));
        let (bridge, mut cmd_rx) =
            LiveDesktopBridge::new_test_capture(service, rt.handle().clone());

        let mut state = AppState::demo_populated();
        state.screen = AppScreen::YourVideo;
        state.stage_mode = StageMode::Live;
        state.drawer_open = true;
        state.drawer_tab = DrawerTab::Chat;
        state.voice.working = true;
        state.voice.headline = "Working...".to_string();
        let initial_msgs = state.chat_messages.len();

        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut v =
                KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx);
            v.live_bridge = Some(bridge);
            v
        });
        view.update_in(cx, |v, window, cx| {
            v.focus_text_field(ActiveTextField::ChatComposer, window, cx);
            v.chat_draft = "add punchy beat cuts".to_string();
            cx.notify();
        });
        cx.refresh().ok();

        // Enter while working queues the prompt without interrupting the active turn.
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |v, _| {
            assert!(v.chat_draft.is_empty());
            assert_eq!(v.state.chat_messages.len(), initial_msgs);
            assert_eq!(v.state.queued_messages.len(), 1);
            assert_eq!(v.state.queued_messages[0].text, "add punchy beat cuts");
        });
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(UiCommand::QueueChat { ref text, .. }) if text == "add punchy beat cuts"
        ));

        // Typing a second prompt and pressing Cmd+Enter immediately steers instead of queuing.
        view.update(cx, |v, cx| {
            v.chat_draft = "switch to darker lighting now".to_string();
            // Files pasted for another video never reach this note; those of this one go with it.
            let file = |name: &str| crate::state::NoteFile {
                name: name.to_string(),
                src: format!("/api/media/{name}"),
            };
            v.show_note_files("another-video", vec![file("other.png")]);
            let here = v.state.project.id.clone();
            v.show_note_files(&here, vec![file("light.png")]);
            cx.notify();
        });
        let with_file =
            "switch to darker lighting now\nAttached files: light.png (/api/media/light.png)";
        cx.simulate_keystrokes("cmd-enter");
        view.read_with(cx, |v, _| {
            assert!(v.chat_draft.is_empty());
            assert_eq!(v.state.chat_messages.len(), initial_msgs + 1);
            assert_eq!(v.state.chat_messages.last().unwrap().text, with_file);
            assert!(v.state.note_files.is_empty());
            assert_eq!(v.state.voice.work_phase, "Steering agent");
            // The previously queued item remains waiting in the queue.
            assert_eq!(v.state.queued_messages.len(), 1);
        });
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(UiCommand::SteerChat { ref text, .. }) if text == with_file
        ));

        // Promoting the queued item removes it from queued_messages and sends SendQueuedChatNow.
        let queued_id = view.read_with(cx, |v, _| v.state.queued_messages[0].id.clone());
        view.update_in(cx, |v, window, cx| {
            v.handle_drawer_event(DrawerEvent::SendQueuedNow(queued_id.clone()), window, cx);
        });
        view.read_with(cx, |v, _| {
            assert!(v.state.queued_messages.is_empty());
            assert_eq!(v.state.chat_messages.len(), initial_msgs + 2);
            assert_eq!(
                v.state.chat_messages.last().unwrap().text,
                "add punchy beat cuts"
            );
        });
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(UiCommand::SendQueuedChatNow { queued_id: ref id }) if id == &queued_id
        ));

        // Queueing and then removing drops the queued item cleanly and emits RemoveQueuedChat.
        view.update_in(cx, |v, window, cx| {
            v.chat_draft = "throwaway idea".to_string();
            v.handle_drawer_event(DrawerEvent::QueueChat, window, cx);
        });
        let _ = cmd_rx.try_recv(); // QueueChat
        let remove_id = view.read_with(cx, |v, _| v.state.queued_messages[0].id.clone());
        view.update_in(cx, |v, window, cx| {
            v.handle_drawer_event(DrawerEvent::RemoveQueued(remove_id.clone()), window, cx);
        });
        view.read_with(cx, |v, _| {
            assert!(v.state.queued_messages.is_empty());
        });
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(UiCommand::RemoveQueuedChat { queued_id: ref id }) if id == &remove_id
        ));

        // One click asks the agent to fix what the check found, and the draft stays.
        view.update_in(cx, |v, window, cx| {
            v.chat_draft = "half a thought".to_string();
            v.state.checks = Some(vec![crate::state::QualityCheck {
                id: "loud".to_string(),
                severity: crate::state::CheckSeverity::Warning,
                title: "Too loud".to_string(),
                detail: String::new(),
                frame_time_secs: 1.0,
            }]);
            v.handle_drawer_event(DrawerEvent::FixChecks, window, cx);
            assert_eq!(v.chat_draft, "half a thought");
            assert!(v.state.voice.working);
        });
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(UiCommand::SendChat { ref text, .. }) if text == "Fix the 1 thing the check found."
        ));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
