//! Live Desktop-to-`AgentService` bridge for the native GPUI app (`crates/kino-ui`).
//!
//! Connects UI commands directly to real `AgentService` verb calls (`project`, `edit`,
//! `history`, `notes`, `render`, `check`), `kino_store` persistence (`dashboard_state`,
//! `shares`, `pruner`), and `kino_platform` integrations (`reveal_in_finder`,
//! `SparkleUpdater`). Subscribes to `AgentService::subscribe_events()` so external
//! CLI / MCP agent calls (`claude`, `codex`, `agy`) update the open desktop window
//! immediately with zero busy polling.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kino_agent::approval_mode::{release_waiting, set_approval_mode};
use kino_agent::chat::{ChatRole, ChatRunState};
use kino_agent::check::handle_check;
use kino_agent::connections::{ConnectOutcome, ConnectionManager, Connections};
use kino_agent::media_import::import_for_project;
use kino_agent::provider_models::{BinaryKey, ModelCache, ask_models, now_secs};
use kino_agent::providers::{
    ChatStreamEvent, McpServerSpec, ProviderConfig, ProviderKind, ProviderToolsMode, restart_note,
    run_provider_turn,
};
use kino_agent::ready::resolve_login_path;
use kino_agent::setup::{SetupClient, SetupOptions, SingleClient, home_data_dir};
use kino_agent::stops::{AnsweredOn, StopDecision, dashboard_answer, parse_stops, waiting_stop};
use kino_agent::tries::list_tries;
use kino_agent::{AgentError, AgentService, CallerContext, ToolVerb};
use kino_platform::{
    AppUpdater, AppUpdaterState, DEFAULT_STARTUP_DELAY_MS, DisplayAccessibilityState,
    PlatformError, UpdateStatus, running_app_bundle,
};
use kino_schema::{
    AgentTools, ApprovalMode, ApprovalPolicy, DashboardSettings, DockLayoutId, Document,
    ExportFormat, FrameRate, FramesAtOnce, FramesAtOnceAuto, LayerType,
    StageMode as SchemaStageMode, StageMotion as SchemaStageMotion, VideoEncoder, VideoQuality,
};
use kino_store::{
    AccessRole, AgentState, CachePruner, DraftRenderPruneOptions, EXPORT_ANYWAY, FILE_MODE,
    read_runtime_file, write_atomic_fast,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::approval_words::approval_question;
use crate::lanes::{HeldPart, SpokenLine, TimelineLanes};
use crate::notices::{NoticeChange, NoticeSource, NoticeStep, NoticeView, Notices};
use crate::state::{
    ActiveRender, ActivityTurn, AppScreen, AppState, CREW_RECENT_SHOWN, ChatMessage, CheckSeverity,
    CrewCallChip, CrewMember, DecisionKind, DecisionOption, DecisionPayload, DecisionTarget,
    DockLayout, DrawerTab, FoundRef, InspectedFrame, InstalledStagePack, LayerKind, MaterialNeed,
    MediaItem, NeedOption, NeedsItem, NewVideoPopover, NoteFile, NoteRow, NoteStatus, NotesView,
    OverlayState, PinnedStageNote, PlanProgress, PlanStepItem, ProjectMeta, ProjectsFilter,
    QualityCheck, QueuedChatItem, REACTION_MARK_LAG_SECS, ReactionKind, ReactionMark, RenderRecord,
    SavedRefView, SceneSummary, SettingsState, ShareLinkItem, StageBackgroundMode, StageMode,
    StageMotionMode, StopCheckpoint, StoppedEdit, StoryboardShot, StudyingView, TimelineLayer,
    ToolCallItem, ViewerComment, VoiceState, WorkStep, approval_mode_name, format_moment,
    format_short_time,
};
use crate::theme::{ThemeMode, ThemePreference};

/// Maximum queued `LiveEvent` items buffered before dropping oldest unread events.
const MAX_QUEUED_EVENTS: usize = 256;

/// Maximum cached `(project_id, revision)` quality check lists kept in memory.
const MAX_CHECK_CACHE_ENTRIES: usize = 16;

/// Maximum cached `(project_id -> (revision, ProjectMeta))` entries kept in memory.
const MAX_PROJECT_META_CACHE_ENTRIES: usize = 64;

/// Minimum interval between full `data_dir` disk usage scans when nothing dirtied storage.
const STORAGE_SCAN_TTL: Duration = Duration::from_secs(30);

/// Commands sent from GPUI controls into the live background Tokio bridge.
#[derive(Clone, Debug, PartialEq)]
pub enum UiCommand {
    /// The person closed the What's new card for this day (YYYY-MM-DD).
    MarkWhatsNewSeen(String),
    /// Saves the user's dragged panel sizes in the app's UI preferences.
    SavePanelSizes(crate::state::PanelSizes),
    /// Saves the macOS permissions onboarding dismissal and checked folder list.
    SavePermissionsPrefs(PermissionsPrefs),
    /// The agent menu opened: send each app's kept model list, and ask the apps whose list is
    /// missing, a day old or from an older binary, in the background.
    RefreshAgentModels,
    CreateProject {
        prompt: String,
        aspect_label: String,
        fps: u32,
        starter: Option<String>,
        attachments: Vec<String>,
        /// When set, launches a multi-provider swarm immediately after creating the project.
        swarm_slots: Option<Vec<crate::state::SwarmSlotDraft>>,
    },
    OpenProject {
        project_id: String,
    },
    DuplicateProject {
        project_id: String,
    },
    TrashProject {
        project_id: String,
    },
    DeleteProjectForever {
        project_id: String,
    },
    RestoreProject {
        project_id: String,
    },
    SendChat {
        text: String,
        frame_time: Option<f64>,
    },
    /// Queue a prompt to run automatically once the active agent turn finishes.
    QueueChat {
        text: String,
        frame_time: Option<f64>,
        range: Option<(f64, f64)>,
        spot: Option<(i64, i64)>,
    },
    /// Interrupt the active turn and immediately steer the agent with this prompt.
    SteerChat {
        text: String,
        frame_time: Option<f64>,
        range: Option<(f64, f64)>,
        spot: Option<(i64, i64)>,
    },
    /// Promote a queued prompt to run now (steering if the agent is working).
    SendQueuedChatNow {
        queued_id: String,
    },
    /// Remove a queued prompt without sending it.
    RemoveQueuedChat {
        queued_id: String,
    },
    /// A note about the stretch of time the person pointed at on the timeline.
    SendRangeNote {
        text: String,
        start: f64,
        end: f64,
    },
    /// Rewind the open project's chat, video, or both back to before `message_id`.
    RewindChat {
        message_id: String,
        scope: crate::state::RewindScope,
    },
    StopAgent,
    /// Approves the active project's draft plan so the agent may tick steps done and build.
    ApprovePlan,
    /// Start the agent app again on the open video's last note (after it was not found).
    RetryAgent,
    UndoLastEdit,
    /// Take back one turn the person reviewed, newest or older (`history` undo of that turn).
    RevertTurn {
        turn_id: String,
    },
    /// Bring back the edit the last undo removed.
    RedoLastEdit,
    ToggleHold {
        held: bool,
    },
    /// Hold agent writes with the person's note for them ("hold keep the logo").
    HoldWithNote {
        note: String,
    },
    /// The person's answer on a note, a stopped edit or a material need (`notes` actions
    /// `resolve`, `reopen`, `always`, `stopped`, `needs`).
    NoteAction {
        action: NoteActionKind,
    },
    /// The person marks a found sound effect use or no (`library {topic:"inspire",
    /// name:"use <id>"}` or `"no <id>"`): kept as their sound taste.
    MarkSound {
        id: String,
        used: bool,
    },
    StartRender {
        format: String,
        quality: String,
        /// The file to write, without a format's ending; `None` writes into kino's own folder.
        out: Option<String>,
    },
    CancelRender,
    /// Answers one waiting question. An answer whose `target` no longer waits is refused.
    AnswerDecision {
        target: DecisionTarget,
        kind: DecisionKind,
        /// The option picked, counted from 0.
        choice_index: Option<usize>,
        /// Yes, or no with `Some(false)`. `None` with no `choice_index` leaves a round of
        /// options to the agent; for a stop or an approval it is refused.
        approved: Option<bool>,
        /// Yes to this approval and to every later one of its kind ("Always allow"): the rule is
        /// saved with the answer. Only an approval reads it.
        always: bool,
        note: Option<String>,
    },
    /// A permission was answered beside the bridge or outside the window: keep the address of a
    /// share link it made, and show what changed.
    KeepShareLinks,
    /// Switches between Ask and Auto. The next `WorkspaceSynced` says which mode is saved.
    SetApprovalMode {
        mode: ApprovalMode,
        /// The project shown at the click: Auto lets go on what waits there, and nowhere else.
        project_id: Option<String>,
    },
    /// A good or bad mark on the viewing log; made while playing, it covers the seconds before.
    MarkReaction {
        time_secs: f64,
        kind: ReactionKind,
        playing: bool,
        scene_id: Option<String>,
    },
    /// A batch of the viewing log (played, again, skip, pause, through) for one project.
    LogViewing {
        project_id: String,
        entries: Vec<Value>,
    },
    /// A frame note pinned on a spot of the picture (`x`, `y` in scene pixels).
    SendSpotNote {
        text: String,
        time: f64,
        x: i64,
        y: i64,
    },
    /// The person's Stop on the top bar's recording button: the agent is told at its next step.
    StopRecording,
    /// Probes macOS Screen Recording permission and open windows/displays.
    ProbeRecorder,
    /// Starts a screen recording from the topbar popover.
    StartRecording {
        target: Value,
        audio: bool,
        mic: bool,
        name: Option<String>,
    },
    /// Pauses or resumes the active screen recording.
    PauseResumeRecording {
        pause: bool,
    },
    /// Drops a named cue mark into the active screen recording.
    MarkRecording {
        label: String,
    },
    /// Dismisses the last saved recording notice inside the popover.
    DismissLastRecording,
    /// Safely switches the active chat thread's provider, model, effort, or session.
    SwitchChatModel {
        provider: String,
        model: Option<String>,
        effort: Option<String>,
        reset_session: bool,
        stop_active: bool,
    },
    /// Launches a concurrent multi-provider Swarm session on the open project.
    LaunchSwarm {
        goal: String,
        slots: Vec<crate::state::SwarmSlotDraft>,
    },
    /// Sends a steer coordination note to active swarm workers.
    SteerSwarm {
        worker_id: Option<String>,
        note: String,
    },
    /// Cancels a single worker in the open project's active swarm.
    StopSwarmWorker {
        worker_id: String,
    },
    /// Cancels every active worker in the open project's swarm.
    StopAllSwarm,
    CreateShare {
        role: String,
        label: String,
    },
    RevokeShare {
        share_id: String,
    },
    SaveAppearance {
        theme_mode: ThemeMode,
        stage_theme_id: String,
        dock_layout: DockLayout,
        scrim_pct: u8,
    },
    SaveSettings {
        settings: Box<SettingsState>,
        /// The window's count of settings changes at this save; syncs carry it back
        /// (`WorkspaceSyncPayload::settings_rev`).
        rev: u64,
    },
    InstallStageThemeFolder {
        path: String,
    },
    UninstallStageTheme {
        id: String,
    },
    InstallCuratedStageTheme {
        id: String,
        repo: String,
        path: String,
    },
    RevealInFinder {
        path: String,
    },
    ClearCaches,
    ClearCacheTarget {
        target: String,
    },
    CheckForUpdates,
    /// The person asked for the update the last check found.
    DownloadUpdate,
    /// The person asked to quit, install the downloaded update and open kino again.
    RestartToUpdate,
    /// Look again at the agents and the `kino` command on this Mac.
    ReadConnections,
    /// The person asked to connect this agent, or to bring it up to date.
    ConnectAgent(SingleClient),
    /// The person asked for the `kino` command in Terminal.
    InstallCommand,
    RefreshAll,
    /// Direct user modification on the timeline (Layers, Sound, or Film shots).
    TimelineEdit(kino_agent::timeline_edit::TimelineEditOp),
}

/// The person's answers in the notes lifecycle, each one `notes` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteActionKind {
    /// "Looks good" (or done): the note is closed.
    Resolve { id: String },
    /// "Not yet": the note goes back to the agent.
    Reopen { id: String },
    /// The note holds for every later edit, or not.
    Always { id: String, on: bool },
    /// A stopped edit: keep what it would remove, or let the agent remove it.
    Stopped { id: String, keep: bool },
    /// A material need: "have", "drop" or "option N".
    Need { id: String, answer: String },
}

impl NoteActionKind {
    /// The `notes` call input for this answer.
    pub fn input(&self, project_id: &str) -> Value {
        match self {
            Self::Resolve { id } => json!({ "action": "resolve", "id": id, "project": project_id }),
            Self::Reopen { id } => json!({ "action": "reopen", "id": id, "project": project_id }),
            Self::Always { id, on } => {
                json!({ "action": "always", "id": id, "on": on, "project": project_id })
            }
            Self::Stopped { id, keep } => json!({
                "action": "stopped", "id": id, "project": project_id,
                "answer": if *keep { "keep" } else { "let" },
            }),
            Self::Need { id, answer } => {
                json!({ "action": "needs", "id": id, "answer": answer, "project": project_id })
            }
        }
    }

    /// The short line flashed after it is saved.
    fn done_words(&self) -> String {
        match self {
            Self::Resolve { .. } => "Marked note done.".to_string(),
            Self::Reopen { .. } => "Reopened note.".to_string(),
            Self::Always { on, .. } => if *on {
                "Rule pinned for future edits."
            } else {
                "Rule unpinned."
            }
            .to_string(),
            Self::Stopped { keep: true, .. } => "Kept.".to_string(),
            Self::Stopped { keep: false, .. } => "Allowed edit.".to_string(),
            Self::Need { .. } => "Response sent.".to_string(),
        }
    }
}

/// Complete live workspace projection applied to `AppState` on startup and on every sync.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceSyncPayload {
    pub projects: Vec<ProjectMeta>,
    /// Folder names in the order agents made them.
    pub folders: Vec<String>,
    pub active_project: Option<ProjectMeta>,
    pub layers: Vec<TimelineLayer>,
    /// The open video's spoken sentences, read once per revision.
    pub spoken: Vec<SpokenLine>,
    /// The parts the agents hold now.
    pub held_parts: Vec<HeldPart>,
    /// The first scene's lanes (a window on another scene builds its own).
    pub lanes: TimelineLanes,
    pub scenes: Vec<SceneSummary>,
    pub brief_summary: String,
    pub plan_steps: Vec<String>,
    pub live_steps: Vec<WorkStep>,
    /// What the agent opened this turn, for the stage before the first picture.
    pub desk: Vec<crate::desk::DeskEntry>,
    pub plan_progress: Option<PlanProgress>,
    pub chat_messages: Vec<ChatMessage>,
    pub queued_messages: Vec<QueuedChatItem>,
    pub activity_turns: Vec<ActivityTurn>,
    pub crew: Vec<CrewMember>,
    /// `None` until this revision has been checked.
    pub checks: Option<Vec<QualityCheck>>,
    pub stops: Vec<StopCheckpoint>,
    pub needs_items: Vec<NeedsItem>,
    pub notes_view: NotesView,
    /// Open notes pinned on a spot of the frame.
    pub stage_notes: Vec<PinnedStageNote>,
    /// The person's saved good and bad marks.
    pub reactions: Vec<ReactionMark>,
    pub viewer_comments: Vec<ViewerComment>,
    pub media: Vec<MediaItem>,
    pub studying: StudyingView,
    pub renders: Vec<RenderRecord>,
    pub storyboard: Vec<StoryboardShot>,
    pub cuts: Vec<f64>,
    pub decision: Option<DecisionPayload>,
    pub voice: VoiceState,
    /// The agent app (its name) that was not found for the open video's last note.
    pub agent_missing: Option<String>,
    pub held: bool,
    /// Seconds the screen recording has run, while one runs (`project {action:"record"}`).
    pub recording_secs: Option<u64>,
    /// Live snapshot of the screen recorder (active/paused/clock/marks/last saved).
    pub recording_snapshot: kino_agent::recorder::RecordingSnapshot,
    /// Provider key that owns the active chat thread (`claude-code`, `codex`, `agy`).
    pub active_chat_provider: Option<String>,
    /// True when the active chat thread holds a CLI resume session id.
    pub active_chat_has_session: bool,
    /// Message count in the active chat thread.
    pub active_chat_message_count: usize,
    /// Active or most recent persisted swarm session for the open project.
    pub swarm_session: Option<kino_agent::swarm::SwarmSession>,
    pub share_links: Vec<ShareLinkItem>,
    pub last_created_share_url: Option<String>,
    pub stage_theme_id: String,
    pub dock_layout: DockLayout,
    pub scrim_pct: u8,
    pub persisted_theme_mode: Option<ThemeMode>,
    pub persisted_theme_preference: Option<ThemePreference>,
    pub storage_path: String,
    pub storage_used_label: String,
    pub stop_on_storyboard: bool,
    pub stop_on_rough_cut: bool,
    pub stop_on_color: bool,
    pub stop_on_sound: bool,
    pub selected_agent_app: String,
    pub export_encoder: String,
    pub export_preset: String,
    pub synced_settings: SettingsState,
    /// The saved mode: Ask, or Auto.
    pub approval_mode: ApprovalMode,
    /// The `rev` of the last `UiCommand::SaveSettings` this snapshot includes (0 before any).
    pub settings_rev: u64,
}

impl WorkspaceSyncPayload {
    /// `apply_to`, but keeps the window's own settings when it has changed them since the save
    /// this snapshot includes (`local_settings_rev` is newer). Without this, the reply to an older
    /// save would undo what the person just set, for example while dragging a slider.
    pub fn apply_keeping_newer_settings(&self, state: &mut AppState, local_settings_rev: u64) {
        let newer_local = (self.settings_rev < local_settings_rev).then(|| state.settings.clone());
        self.apply_to(state);
        if let Some(local) = newer_local {
            state.settings = local;
        }
    }

    /// Applies this live workspace snapshot onto an existing `AppState` without discarding
    /// local UI navigation state unless a project opened, closed, or entered a decision gate.
    pub fn apply_to(&self, state: &mut AppState) {
        state.projects = self.projects.clone();
        state.folders = self.folders.clone();
        state.held = self.held;
        state.approval_mode = self.approval_mode;
        state.agent_missing = self.agent_missing.clone();
        state.recording = self.recording_secs.is_some() || self.recording_snapshot.active;
        state.recording_elapsed_secs = if self.recording_snapshot.active {
            self.recording_snapshot.elapsed_secs
        } else {
            self.recording_secs.unwrap_or(0)
        };
        state.recorder_snapshot = self.recording_snapshot.clone();
        state.active_chat_provider = self.active_chat_provider.clone();
        state.active_chat_has_session = self.active_chat_has_session;
        state.active_chat_message_count = self.active_chat_message_count;
        state.swarm_session = self.swarm_session.clone();

        let prev_reduce_motion = state.settings.reduce_motion;
        let prev_reduce_transparency = state.settings.reduce_transparency;
        let prev_increase_contrast = state.settings.increase_contrast;

        state.settings = self.synced_settings.clone();
        state.settings.reduce_motion = prev_reduce_motion;
        state.settings.reduce_transparency = prev_reduce_transparency;
        state.settings.increase_contrast = prev_increase_contrast;

        state.settings.share_links = self.share_links.clone();
        state.settings.stage_theme_id = self.stage_theme_id.clone();
        state.settings.dock_layout = self.dock_layout;
        state.settings.scrim_pct = self.scrim_pct;
        if let Some(theme_mode) = self.persisted_theme_mode {
            state.settings.theme_mode = theme_mode;
        }
        if let Some(pref) = self.persisted_theme_preference {
            state.settings.theme_preference = pref;
        }
        state.settings.storage_path = self.storage_path.clone();
        state.settings.storage_used_label = self.storage_used_label.clone();
        state.settings.stop_on_storyboard = self.stop_on_storyboard;
        state.settings.stop_on_rough_cut = self.stop_on_rough_cut;
        state.settings.stop_on_color = self.stop_on_color;
        state.settings.stop_on_sound = self.stop_on_sound;
        state.settings.selected_agent_app = self.selected_agent_app.clone();
        state.settings.export_encoder = self.export_encoder.clone();
        state.settings.export_preset = self.export_preset.clone();
        state.studying = self.studying.clone();
        if let Some(url) = &self.last_created_share_url {
            state.share_last_created_url = Some(url.clone());
        }

        if let Some(proj) = &self.active_project {
            let switched_project = state.project.id != proj.id;
            let prev_selected_layers: Vec<String> = if switched_project {
                Vec::new()
            } else {
                state
                    .layers
                    .iter()
                    .filter(|l| l.selected)
                    .map(|l| l.id.clone())
                    .collect()
            };
            let prev_selected_shots: Vec<String> = if switched_project {
                Vec::new()
            } else {
                state
                    .storyboard
                    .iter()
                    .filter(|s| s.selected)
                    .map(|s| s.id.clone())
                    .collect()
            };
            let prev_shot_notes: HashMap<String, String> = if switched_project {
                HashMap::new()
            } else {
                state
                    .storyboard
                    .iter()
                    .filter_map(|s| s.note.clone().map(|n| (s.id.clone(), n)))
                    .collect()
            };

            state.project = proj.clone();
            state.layers = self.layers.clone();
            state.spoken = self.spoken.clone();
            state.held_parts = self.held_parts.clone();
            state.lanes = self.lanes.clone();
            if !prev_selected_layers.is_empty()
                && state
                    .layers
                    .iter()
                    .any(|l| prev_selected_layers.iter().any(|id| id == &l.id))
            {
                for layer in &mut state.layers {
                    layer.selected = prev_selected_layers.iter().any(|id| id == &layer.id);
                }
            }
            state.scenes = self.scenes.clone();
            state.brief_summary = self.brief_summary.clone();
            state.plan_steps = self.plan_steps.clone();
            state.live_steps = self.live_steps.clone();
            state.desk = self.desk.clone();
            state.plan_progress = self.plan_progress.clone();
            state.chat_messages = self.chat_messages.clone();
            state.queued_messages = self.queued_messages.clone();
            state.activity_turns = self.activity_turns.clone();
            state.crew = self.crew.clone();
            state.checks = self.checks.clone();
            state.stops = self.stops.clone();
            state.needs_items = self.needs_items.clone();
            state.notes_view = self.notes_view.clone();
            state.stage_notes = self.stage_notes.clone();
            state.reactions = self.reactions.clone();
            state.viewer_comments = self.viewer_comments.clone();
            state.media = self.media.clone();
            state.renders = self.renders.clone();
            state.storyboard = self.storyboard.clone();
            state.cuts = self.cuts.clone();
            if !switched_project && !state.storyboard.is_empty() {
                if !prev_selected_shots.is_empty()
                    && state
                        .storyboard
                        .iter()
                        .any(|s| prev_selected_shots.iter().any(|id| id == &s.id))
                {
                    for shot in &mut state.storyboard {
                        shot.selected = prev_selected_shots.iter().any(|id| id == &shot.id);
                    }
                }
                for shot in &mut state.storyboard {
                    if shot.note.is_none()
                        && let Some(local_note) = prev_shot_notes.get(&shot.id)
                    {
                        shot.note = Some(local_note.clone());
                    }
                }
            }
            // A question the window already knows does not pull the person off Home.
            let known_decision = !switched_project
                && matches!((&state.decision, &self.decision), (Some(old), Some(new))
                    if old.kind == new.kind && old.question == new.question);
            state.decision = self.decision.clone();
            state.voice = self.voice.clone();

            let max_t = proj.duration_secs.max(0.0);
            if switched_project {
                state.open_on_picture(&proj.id, max_t);
                state.playing = false;
                state.active_scene_index = 0;
                // Opening a video shows nothing as new and does not jump to an old change.
                state.seen_rev = proj.rev;
                state.followed_rev = proj.rev;
                state.reviewed_turn = None;
            } else if state.active_scene_index > 0 {
                // The window follows its own scene; `KinoWorkspaceView` projects it again.
                state.active_scene_index = state
                    .active_scene_index
                    .min(state.scenes.len().saturating_sub(1));
            } else if state.playhead_secs > max_t {
                state.playhead_secs = max_t;
            }

            if let Some(dec) = &self.decision {
                if state.stage_mode != StageMode::NewVideo || !known_decision {
                    state.stage_mode = StageMode::Decision(dec.kind);
                }
                if !known_decision && state.asks_in_panel() {
                    state.drawer_open = true;
                    state.drawer_idle_rail = false;
                }
            } else if matches!(state.stage_mode, StageMode::Decision(_))
                || (state.stage_mode == StageMode::NewVideo && switched_project)
            {
                state.stage_mode = StageMode::Live;
                state.drawer_open = true;
                state.drawer_idle_rail = false;
            }
        } else {
            state.project = ProjectMeta {
                id: String::new(),
                title: "Untitled video".to_string(),
                width: 1920,
                height: 1080,
                fps: 30,
                duration_secs: 0.0,
                rev: 0,
                updated_label: String::new(),
                aspect_label: "16:9 1080p".to_string(),
                trashed: false,
                folder: None,
            };
            state.layers.clear();
            state.scenes.clear();
            state.active_scene_index = 0;
            state.brief_summary.clear();
            state.plan_steps.clear();
            state.live_steps.clear();
            state.desk.clear();
            state.plan_progress = None;
            state.chat_messages.clear();
            state.queued_messages.clear();
            state.activity_turns.clear();
            state.crew = self.crew.clone();
            state.checks = None;
            state.stops.clear();
            // Stops waiting in other projects still need the person.
            state.needs_items = self.needs_items.clone();
            state.notes_view = NotesView::default();
            state.stage_notes.clear();
            state.reactions.clear();
            state.viewer_comments.clear();
            state.media.clear();
            state.renders.clear();
            state.storyboard.clear();
            state.cuts.clear();
            state.decision = None;
            state.voice = self.voice.clone();
            state.playhead_secs = 0.0;
            state.playing = false;
            state.stage_mode = StageMode::NewVideo;
            state.drawer_open = false;
            state.timeline_open = false;
        }
    }
}

/// Live events emitted from the background Tokio bridge to the GPUI workspace view.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum LiveEvent {
    WorkspaceSynced {
        state_patch: WorkspaceSyncPayload,
        active_document: Option<Document>,
    },
    StatusFlash(String),
    /// Restores a rewound note's text back into the chat composer and focuses it.
    RestoreDraft(String),
    RenderProgress(ActiveRender),
    /// The engine's own count of the render that runs now.
    RenderFrames {
        project_id: String,
        done: u64,
        total: u64,
        secs_left: Option<u64>,
    },
    RenderFinished {
        path: Option<String>,
        message: String,
    },
    /// A render wrote its file: the card with open, show in Finder, size and length.
    RenderDone(crate::state::RenderDoneCard),
    /// A render did not save, and why.
    RenderFailed(crate::state::RenderFailedCard),
    ErrorFlash(String),
    /// Files for the note reached the media of this video.
    NoteFiles {
        project_id: String,
        files: Vec<NoteFile>,
    },
    /// The updater moved on (a check ended, a download percent, an error).
    UpdateChanged(AppUpdaterState),
    /// The agents and the `kino` command were looked at, at launch or after a change.
    ConnectionsChanged(Connections),
    /// Each installed agent app's own models and effort levels, by app (`claude-code`, `codex`,
    /// `agy`).
    AgentModels(BTreeMap<String, crate::state::AgentModelList>),
    /// The downloaded update installs as soon as this app has quit: quit now.
    QuitForUpdate,
    /// The waveform peaks of a sound clip's file (`None`: outside the library, or no sound).
    SoundPeaks {
        src: String,
        peaks: Option<Arc<kino_audio::AudioPeaksSidecar>>,
        /// The song's measured beats, in seconds into the file.
        beats: Vec<f64>,
    },
    /// The picture for a video in the videos list is ready (`path` is `None` when it has no
    /// picture: every sampled frame was blank, or it could not be made).
    ListPoster {
        project_id: String,
        rev: u64,
        path: Option<PathBuf>,
    },
    /// Small pictures of the open video's shots were made: the next draw collects them.
    ShotPictures,
    /// Results of probing macOS Screen Recording permissions and capture targets.
    RecorderProbe {
        screen_permission: Option<bool>,
        windows: Vec<crate::state::RecorderTargetOption>,
        displays: Vec<crate::state::RecorderTargetOption>,
        error: Option<String>,
    },
}

/// Persisted macOS permissions onboarding state (`<data_dir>/agent/ui-prefs.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsPrefs {
    /// True once the user finished or skipped the launch permissions flow.
    #[serde(default)]
    pub dismissed: bool,
    /// Folder ids (`"desktop"`, `"documents"`, `"downloads"`) already probed by the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checked_folders: Vec<String>,
}

/// Lightweight persisted UI preference file (`<data_dir>/agent/ui-prefs.json`) for fields
/// not stored inside `DashboardSettings` (theme override and active Rotate-mode stage edition).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UiPrefsFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    theme_preference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_stage_theme_id: Option<String>,
    /// The "Check automatically" switch for updates; on when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto_check_updates: Option<bool>,
    /// The newest What's new day the person closed (YYYY-MM-DD).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    whats_new_seen: Option<String>,
    /// User-adjusted editor panel sizes (in logical pixels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    panel_sizes: Option<crate::state::PanelSizes>,
    /// macOS permissions onboarding dismissal and previously probed folders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permissions: Option<PermissionsPrefs>,
}

/// Live event-driven bridge between GPUI (`KinoWorkspaceView`) and `AgentService`.
#[derive(Clone)]
pub struct LiveDesktopBridge {
    service: Arc<AgentService>,
    rt: tokio::runtime::Handle,
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
    event_rx: Arc<Mutex<VecDeque<LiveEvent>>>,
    notify_tx: broadcast::Sender<()>,
}

#[cfg(test)]
impl LiveDesktopBridge {
    /// Lightweight test bridge that captures outgoing `UiCommand`s without running background tasks.
    pub(crate) fn new_test_capture(
        service: Arc<AgentService>,
        rt: tokio::runtime::Handle,
    ) -> (Self, mpsc::UnboundedReceiver<UiCommand>) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (notify_tx, _) = broadcast::channel(8);
        (
            Self {
                service,
                rt,
                cmd_tx,
                event_rx: Arc::new(Mutex::new(VecDeque::new())),
                notify_tx,
            },
            cmd_rx,
        )
    }
}

#[derive(Clone, Debug)]
struct CachedStorageSnapshot {
    measured_at: Instant,
    storage_bytes: u64,
    preview_cache_used_bytes: u64,
    frame_cache_used_bytes: u64,
    render_cache_used_bytes: u64,
    installed_stage_packs: Vec<InstalledStagePack>,
    ffmpeg_ok: bool,
    ffprobe_ok: bool,
    gifski_ok: bool,
}

#[derive(Clone, Debug)]
struct CachedProjectDimensions {
    rev: u64,
    width: u32,
    height: u32,
    fps: u32,
    duration_secs: f64,
    aspect_label: String,
}

struct BridgeRuntimeState {
    /// Findings by project and revision; `None` for a revision that could not be checked.
    check_cache: VecDeque<CheckedRevision>,
    /// Checks the open video beside the bridge; `None` for a one-off snapshot.
    check_worker: Option<CheckWorker>,
    /// Spoken sentences by project and revision (at most `MAX_CHECK_CACHE_ENTRIES`, oldest out).
    spoken_cache: VecDeque<((String, u64), Vec<SpokenLine>)>,
    project_meta_cache: HashMap<String, CachedProjectDimensions>,
    storage_cache: Option<CachedStorageSnapshot>,
    storage_dirty: bool,
    session_share_urls: HashMap<String, String>,
    last_created_share_url: Option<String>,
    active_stage_theme_id: Option<String>,
    /// `rev` of the last `UiCommand::SaveSettings` handled.
    settings_rev: u64,
    /// The app's updater; `None` for a one-off snapshot that never checks.
    updater: Option<Arc<AppUpdater>>,
    /// The agents and the `kino` command; `None` for a one-off snapshot.
    links: Option<ConnectionWork>,
    /// Lets work beside the bridge send a command back to it; `None` for a one-off snapshot. Weak:
    /// it must not keep the bridge running after the window let go of it.
    cmd_tx: Option<mpsc::WeakUnboundedSender<UiCommand>>,
    /// Each other project's waiting questions, keyed by its agent-state file's size and modified
    /// time.
    elsewhere_needs: HashMap<String, CachedElsewhereNeeds>,
    /// What the system notifications have told so far.
    notices: Notices,
    /// Notifications to post or take away after the current command or event.
    notice_outbox: NoticeChange,
    /// When macOS was asked whether kino may notify, until it answers.
    notice_asked_at: Option<Instant>,
    /// Renders the person started in the window (at most `MAX_ASKED_RENDERS`, oldest dropped).
    asked_renders: VecDeque<String>,
    /// Projects whose last note found no agent app to run it, with that app's name (at most
    /// `MAX_ELSEWHERE_ENTRIES`, cleared when full; one leaves when a turn starts there).
    agent_missing: HashMap<String, String>,
    /// True while a background task asks the agent apps for their models (one at a time).
    asking_models: Arc<std::sync::atomic::AtomicBool>,
    /// The desk's file previews, kept by path, size and modified time.
    desk_files: crate::desk::FileCache,
    /// When the desk first saw a song or reference.
    desk_seen: crate::desk::SeenClock,
    /// Bounded cache of measured waveform bars for `DeskItem::Sound` keyed by path, size and mtime.
    desk_sound_peaks: DeskSoundPeaksCache,
    /// Non-blocking background peak extractor for desk audio files without a `.peaks` sidecar yet.
    desk_peaks_worker: Option<DeskPeaksWorker>,
    /// Bounded cache of saved reference strips and sound marks under `inspire/` keyed by file mtime.
    studying_cache: StudyingCache,
}

/// Checks one revision at a time away from the bridge's own task: a long film takes many seconds,
/// and the timeline, the chat and every click wait for that task.
struct CheckWorker {
    service: Arc<AgentService>,
    rt: tokio::runtime::Handle,
    done: mpsc::UnboundedSender<CheckedRevision>,
    running: bool,
}

/// A project's id and revision with its findings (`None` when it could not be checked).
type CheckedRevision = ((String, u64), Option<Vec<QualityCheck>>);

impl CheckWorker {
    /// Starts a check unless one runs. The sync after that one asks again for the newest revision.
    fn schedule(&mut self, project_id: &str, rev: u64) {
        if std::mem::replace(&mut self.running, true) {
            return;
        }
        let key = (project_id.to_string(), rev);
        let service = Arc::clone(&self.service);
        let done = self.done.clone();
        let rt = self.rt.clone();
        self.rt.spawn(async move {
            let project_id = key.0.clone();
            let checks = tokio::task::spawn_blocking(move || {
                rt.block_on(Box::pin(run_readonly_checks(&service, &project_id)))
            })
            .await
            .ok()
            .flatten();
            let _ = done.send((key, checks));
        });
    }
}

/// Maximum number of desk sound waveform peak entries kept in memory.
const MAX_DESK_SOUND_PEAKS: usize = 32;

/// Non-blocking background worker that runs `kino_agent::audio_peaks::sound_peaks` (off the
/// 2-worker Tokio runtime via `spawn_blocking`, one decode at a time, low OS priority) when a
/// desk audio file has no `.peaks` sidecar on disk yet.
#[derive(Clone)]
struct DeskPeaksWorker {
    service: Arc<AgentService>,
    rt: tokio::runtime::Handle,
    queue: Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: broadcast::Sender<()>,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl DeskPeaksWorker {
    fn new(
        service: &Arc<AgentService>,
        rt: &tokio::runtime::Handle,
        queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
        notify: &broadcast::Sender<()>,
    ) -> Self {
        Self {
            service: Arc::clone(service),
            rt: rt.clone(),
            queue: Arc::clone(queue),
            notify: notify.clone(),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    fn schedule(&self, src: String) {
        {
            let Ok(mut set) = self.in_flight.lock() else {
                return;
            };
            if set.contains(&src) || set.len() >= MAX_DESK_SOUND_PEAKS {
                return;
            }
            set.insert(src.clone());
        }
        let service = Arc::clone(&self.service);
        let queue = Arc::clone(&self.queue);
        let notify = self.notify.clone();
        let in_flight = Arc::clone(&self.in_flight);
        self.rt.spawn(async move {
            let (peaks, beats) =
                kino_agent::audio_peaks::sound_peaks_and_beats(&service, &src).await;
            let peaks = peaks.map(Arc::new);
            if let Ok(mut set) = in_flight.lock() {
                set.remove(&src);
            }
            push_event(&queue, &notify, LiveEvent::SoundPeaks { src, peaks, beats });
        });
    }
}

#[derive(Clone, Debug, PartialEq)]
enum PeaksLookup {
    /// Fresh sidecar read (or cached); empty means no audio or unavailable sidecar.
    Ready(Vec<f32>),
    /// Managed audio file exists on disk with no fresh `.peaks` sidecar yet; decode async.
    NeedsAsync,
    /// Missing file, symlink escaping `data_dir`, or macOS-guarded folder.
    Blocked,
}

#[derive(Clone, Debug)]
struct CachedDeskSoundPeaks {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    bars: Vec<f32>,
}

/// Bounded cache for measured waveform peaks shown on the stage's desk (`DeskItem::Sound`).
/// Keyed by `(path, size, mtime)`, canonicalizes paths to block symlink escapes and macOS-guarded
/// folders, and never runs blocking audio decodes on the Tokio sync path.
#[derive(Default)]
struct DeskSoundPeaksCache {
    entries: VecDeque<CachedDeskSoundPeaks>,
}

impl DeskSoundPeaksCache {
    fn get_cached(&self, path: &Path, len: u64, modified: Option<SystemTime>) -> Option<Vec<f32>> {
        self.entries
            .iter()
            .find(|e| e.path == path && e.len == len && e.modified == modified)
            .map(|e| e.bars.clone())
    }

    fn put(&mut self, path: PathBuf, len: u64, modified: Option<SystemTime>, bars: Vec<f32>) {
        self.entries.retain(|e| e.path != path);
        self.entries.push_back(CachedDeskSoundPeaks {
            path,
            len,
            modified,
            bars,
        });
        while self.entries.len() > MAX_DESK_SOUND_PEAKS {
            self.entries.pop_front();
        }
    }

    /// Reads real measured waveform bars (`0.0..=1.0`) from `<media_path>.peaks` when fresh and
    /// safely confined inside `data_dir` outside macOS-guarded folders. Never blocks on audio
    /// decoding: returns `PeaksLookup::NeedsAsync` when no fresh `.peaks` sidecar exists yet.
    fn peaks_for(&mut self, data_dir: &Path, media_path: &Path) -> PeaksLookup {
        let Some(canon_data_dir) = canonical_dir_outside_guarded(data_dir) else {
            return PeaksLookup::Blocked;
        };
        let Some(canon_media) = canonical_file_within(&canon_data_dir, media_path) else {
            return PeaksLookup::Blocked;
        };
        let Ok(media_meta) = std::fs::metadata(&canon_media) else {
            return PeaksLookup::Blocked;
        };
        let media_mtime = media_meta.modified().ok();

        let sidecar_raw = PathBuf::from(format!("{}.peaks", canon_media.display()));
        let Some(canon_sidecar) = canonical_file_within(&canon_data_dir, &sidecar_raw) else {
            return PeaksLookup::NeedsAsync;
        };
        let Ok(sc_meta) = std::fs::metadata(&canon_sidecar) else {
            return PeaksLookup::NeedsAsync;
        };
        let sc_len = sc_meta.len();
        let sc_mtime = sc_meta.modified().ok();
        let fresh = match (sc_mtime, media_mtime) {
            (Some(s), Some(m)) => s >= m,
            _ => true,
        };
        if !fresh {
            return PeaksLookup::NeedsAsync;
        }
        if let Some(hit) = self.get_cached(&canon_sidecar, sc_len, sc_mtime) {
            return PeaksLookup::Ready(hit);
        }
        let bars = read_peaks_sidecar_bars(&canon_sidecar).unwrap_or_default();
        self.put(canon_sidecar, sc_len, sc_mtime, bars.clone());
        PeaksLookup::Ready(bars)
    }
}

fn canonical_dir_outside_guarded(dir: &Path) -> Option<PathBuf> {
    let canon = fs::canonicalize(dir).ok()?;
    let text = canon.to_string_lossy();
    kino_agent::tool_target::protected_places(&text)
        .is_empty()
        .then_some(canon)
}

fn canonical_file_within(canon_root: &Path, candidate: &Path) -> Option<PathBuf> {
    let canon = fs::canonicalize(candidate).ok()?;
    if !canon.is_file() || !canon.starts_with(canon_root) {
        return None;
    }
    let text = canon.to_string_lossy();
    kino_agent::tool_target::protected_places(&text)
        .is_empty()
        .then_some(canon)
}

fn read_peaks_sidecar_bars(sidecar_path: &Path) -> Option<Vec<f32>> {
    let bytes = std::fs::read(sidecar_path).ok()?;
    let env: kino_audio::AudioPeaksEnvelope = serde_json::from_slice(&bytes).ok()?;
    if !env.data.available || env.data.peaks.is_empty() {
        return None;
    }
    Some(crate::desk::wave_bars(
        &env.data.peaks,
        crate::desk::WAVE_BARS,
    ))
}

/// Maximum number of saved reference metadata entries kept in memory.
const MAX_STUDYING_REF_CACHE: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

fn dir_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .ok()
        .filter(|m| m.is_dir())
        .and_then(|m| m.modified().ok())
}

#[derive(Clone, Debug)]
struct CachedStudyingRef {
    id: String,
    record_stamp: Option<FileStamp>,
    strips_dir_mtime: Option<SystemTime>,
    key_strips_dir_mtime: Option<SystemTime>,
    title: Option<String>,
    strip_path: Option<String>,
}

#[derive(Clone, Debug)]
struct CachedSoundMarks {
    sound_ids: Vec<String>,
    taste_stamp: Option<FileStamp>,
    record_stamps: Vec<Option<FileStamp>>,
    marks: Vec<(bool, Option<bool>)>,
}

/// Bounded cache for `studying_view` so repeated bridge ticks do zero extra JSON parses
/// when reference records and strip folders under `inspire/` have not changed.
#[derive(Default)]
struct StudyingCache {
    refs: VecDeque<CachedStudyingRef>,
    sound_marks: Option<CachedSoundMarks>,
    #[cfg(test)]
    record_parses: usize,
}

impl StudyingCache {
    fn resolve_ref(
        &mut self,
        data_dir: &Path,
        id: &str,
        key: Option<&str>,
    ) -> (Option<String>, Option<String>) {
        let safe_id = safe_ref_name(id);
        let record_path = data_dir
            .join("inspire")
            .join("records")
            .join(format!("{safe_id}.json"));
        let strips_dir = data_dir.join("inspire").join("strips").join(&safe_id);
        let key_strips_dir = key
            .map(safe_ref_name)
            .filter(|k| k != &safe_id)
            .map(|k| data_dir.join("inspire").join("strips").join(k));

        let record_stamp = file_stamp(&record_path);
        let strips_dir_mtime = dir_mtime(&strips_dir);
        let key_strips_dir_mtime = key_strips_dir.as_deref().and_then(dir_mtime);

        if let Some(hit) = self.refs.iter().find(|entry| {
            entry.id == id
                && entry.record_stamp == record_stamp
                && entry.strips_dir_mtime == strips_dir_mtime
                && entry.key_strips_dir_mtime == key_strips_dir_mtime
                && entry
                    .strip_path
                    .as_deref()
                    .is_none_or(|p| Path::new(p).is_file())
        }) {
            return (hit.title.clone(), hit.strip_path.clone());
        }

        let (title, strip_path) = parse_ref_title_and_strip(
            data_dir,
            &record_path,
            &strips_dir,
            key_strips_dir.as_deref(),
            #[cfg(test)]
            &mut self.record_parses,
        );

        self.refs.retain(|e| e.id != id);
        self.refs.push_back(CachedStudyingRef {
            id: id.to_string(),
            record_stamp,
            strips_dir_mtime,
            key_strips_dir_mtime,
            title: title.clone(),
            strip_path: strip_path.clone(),
        });
        while self.refs.len() > MAX_STUDYING_REF_CACHE {
            self.refs.pop_front();
        }
        (title, strip_path)
    }

    fn sound_marks_for(
        &mut self,
        data_dir: &Path,
        sound_ids: &[String],
    ) -> Vec<(bool, Option<bool>)> {
        if sound_ids.is_empty() {
            return Vec::new();
        }
        let taste_stamp = file_stamp(&data_dir.join("sound-taste.json"));
        let sounds_dir = data_dir.join("inspire").join("sounds");
        let record_stamps: Vec<Option<FileStamp>> = sound_ids
            .iter()
            .map(|id| {
                let stem = id.strip_prefix("yt:").unwrap_or(id);
                let safe = safe_ref_name(stem);
                file_stamp(&sounds_dir.join(format!("{safe}.json")))
            })
            .collect();
        if let Some(cached) = &self.sound_marks
            && cached.sound_ids == sound_ids
            && cached.taste_stamp == taste_stamp
            && cached.record_stamps == record_stamps
        {
            return cached.marks.clone();
        }
        let marks = kino_agent::inspire::sound_marks(data_dir, sound_ids);
        self.sound_marks = Some(CachedSoundMarks {
            sound_ids: sound_ids.to_vec(),
            taste_stamp,
            record_stamps,
            marks: marks.clone(),
        });
        marks
    }
}

fn safe_ref_name(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn is_strip_image_path(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    matches!(ext.as_deref(), Some("jpg" | "jpeg" | "png" | "webp"))
}

fn first_strip_in_dir(canon_data_dir: &Path, dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_strip_image_path(p))
        .filter_map(|p| canonical_file_within(canon_data_dir, &p))
        .collect();
    files.sort();
    files.into_iter().next()
}

fn has_parent_dir_component(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

fn validated_strip_path(canon_data_dir: &Path, candidate: &Path) -> Option<PathBuf> {
    if !is_strip_image_path(candidate) {
        return None;
    }
    let canon = canonical_file_within(canon_data_dir, candidate)?;
    is_strip_image_path(&canon).then_some(canon)
}

fn resolve_strip_candidate(
    data_dir: &Path,
    canon_data_dir: &Path,
    strips_dir: &Path,
    raw_file: &str,
) -> Option<PathBuf> {
    let trimmed = raw_file.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = PathBuf::from(trimmed);
    if direct.is_absolute() {
        if let Some(valid) = validated_strip_path(canon_data_dir, &direct) {
            return Some(valid);
        }
        // Relocated data_dir fallback: look up only the file's basename inside `strips_dir`.
        if let Some(file_name) = direct.file_name() {
            return validated_strip_path(canon_data_dir, &strips_dir.join(file_name));
        }
        return None;
    }
    if has_parent_dir_component(&direct) {
        return None;
    }
    if let Some(valid) = validated_strip_path(canon_data_dir, &data_dir.join(&direct)) {
        return Some(valid);
    }
    if let Some(valid) = validated_strip_path(canon_data_dir, &strips_dir.join(&direct)) {
        return Some(valid);
    }
    direct
        .file_name()
        .and_then(|name| validated_strip_path(canon_data_dir, &strips_dir.join(name)))
}

fn parse_ref_title_and_strip(
    data_dir: &Path,
    record_path: &Path,
    strips_dir: &Path,
    key_strips_dir: Option<&Path>,
    #[cfg(test)] record_parses: &mut usize,
) -> (Option<String>, Option<String>) {
    #[derive(Deserialize)]
    struct MinimalStrip {
        #[serde(default)]
        file: String,
    }
    #[derive(Deserialize)]
    struct MinimalRefRecord {
        #[serde(default)]
        title: String,
        #[serde(default)]
        strips: Vec<MinimalStrip>,
    }

    let canon_data_dir = canonical_dir_outside_guarded(data_dir);
    let mut title = None;
    let mut strip = None;

    if let Ok(bytes) = fs::read(record_path) {
        #[cfg(test)]
        {
            *record_parses += 1;
        }
        if let Ok(rec) = serde_json::from_slice::<MinimalRefRecord>(&bytes) {
            let trimmed = rec.title.trim();
            if !trimmed.is_empty() {
                title = Some(trimmed.to_string());
            }
            if let Some(ref canon_root) = canon_data_dir {
                strip = rec.strips.iter().find_map(|s| {
                    resolve_strip_candidate(data_dir, canon_root, strips_dir, &s.file)
                });
            }
        }
    }

    if strip.is_none()
        && let Some(ref canon_root) = canon_data_dir
    {
        strip = first_strip_in_dir(canon_root, strips_dir)
            .or_else(|| key_strips_dir.and_then(|d| first_strip_in_dir(canon_root, d)));
    }

    (title, strip.map(|p| p.display().to_string()))
}

/// Maximum other projects whose waiting questions are remembered (cleared when full).
const MAX_ELSEWHERE_ENTRIES: usize = 256;

/// The most renders remembered as started in the window.
const MAX_ASKED_RENDERS: usize = 16;

/// The longest a notification waits for its picture.
const NOTICE_PICTURE_WAIT: Duration = Duration::from_secs(4);

/// A project's waiting questions as read from its agent-state file of this size and modified time.
#[derive(Clone, Debug)]
struct CachedElsewhereNeeds {
    len: u64,
    modified: Option<SystemTime>,
    needs: Vec<NeedsItem>,
}

/// The waiting questions in an agent-state file, reading only its `stops` and `tries`.
fn needs_in_file(path: &Path, project_id: &str) -> Vec<NeedsItem> {
    #[derive(Default, Deserialize)]
    struct QuestionsOnly {
        #[serde(default)]
        stops: Vec<Value>,
        #[serde(default)]
        tries: Value,
    }
    let parsed: QuestionsOnly = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let state = AgentState {
        stops: parsed.stops,
        extra: BTreeMap::from([("tries".to_string(), parsed.tries)]),
        ..AgentState::default()
    };
    waiting_questions(project_id, &state)
}

impl BridgeRuntimeState {
    /// The questions waiting in another project, read again only when its agent-state file
    /// changed.
    fn elsewhere_needs(&mut self, path: &Path, project_id: &str) -> Vec<NeedsItem> {
        let Ok(meta) = std::fs::metadata(path) else {
            return Vec::new();
        };
        let (len, modified) = (meta.len(), meta.modified().ok());
        if let Some(hit) = self.elsewhere_needs.get(project_id)
            && hit.len == len
            && hit.modified == modified
        {
            return hit.needs.clone();
        }
        let needs = needs_in_file(path, project_id);
        if self.elsewhere_needs.len() >= MAX_ELSEWHERE_ENTRIES {
            self.elsewhere_needs.clear();
        }
        self.elsewhere_needs.insert(
            project_id.to_string(),
            CachedElsewhereNeeds {
                len,
                modified,
                needs: needs.clone(),
            },
        );
        needs
    }

    /// Remembers whether `project_id`'s note found its agent app, for the Notes panel's row.
    fn note_agent_start(&mut self, project_id: &str, start: &AgentStart) {
        match start {
            AgentStart::Missing(label) => {
                if self.agent_missing.len() >= MAX_ELSEWHERE_ENTRIES {
                    self.agent_missing.clear();
                }
                self.agent_missing
                    .insert(project_id.to_string(), label.clone());
            }
            AgentStart::Started(_) | AgentStart::Off => {
                self.agent_missing.remove(project_id);
            }
        }
    }

    fn new() -> Self {
        Self {
            elsewhere_needs: HashMap::new(),
            notices: Notices::default(),
            notice_outbox: NoticeChange::default(),
            notice_asked_at: None,
            asked_renders: VecDeque::new(),
            agent_missing: HashMap::new(),
            asking_models: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            settings_rev: 0,
            check_cache: VecDeque::new(),
            check_worker: None,
            cmd_tx: None,
            spoken_cache: VecDeque::new(),
            project_meta_cache: HashMap::new(),
            storage_cache: None,
            storage_dirty: true,
            session_share_urls: HashMap::new(),
            last_created_share_url: None,
            active_stage_theme_id: None,
            updater: None,
            links: None,
            desk_files: Default::default(),
            desk_seen: Default::default(),
            desk_sound_peaks: Default::default(),
            desk_peaks_worker: None,
            studying_cache: Default::default(),
        }
    }

    fn mark_storage_dirty(&mut self) {
        self.storage_dirty = true;
    }

    fn storage_snapshot(&mut self, data_dir: &Path) -> CachedStorageSnapshot {
        let fresh = self
            .storage_cache
            .as_ref()
            .filter(|c| !self.storage_dirty && c.measured_at.elapsed() < STORAGE_SCAN_TTL);
        if let Some(cached) = fresh {
            return cached.clone();
        }
        let snap = CachedStorageSnapshot {
            measured_at: Instant::now(),
            storage_bytes: directory_size_bytes(data_dir),
            preview_cache_used_bytes: directory_size_bytes(
                &data_dir.join("cache").join("segments"),
            ),
            frame_cache_used_bytes: directory_size_bytes(&data_dir.join("cache").join("flow")),
            render_cache_used_bytes: directory_size_bytes(&data_dir.join("renders")),
            installed_stage_packs: scan_installed_stage_packs(data_dir),
            ffmpeg_ok: command_exists_in_path("ffmpeg"),
            ffprobe_ok: command_exists_in_path("ffprobe"),
            gifski_ok: command_exists_in_path("gifski"),
        };
        self.storage_cache = Some(snap.clone());
        self.storage_dirty = false;
        snap
    }

    fn get_cached_project_dims(
        &self,
        project_id: &str,
        rev: u64,
    ) -> Option<&CachedProjectDimensions> {
        self.project_meta_cache
            .get(project_id)
            .filter(|entry| entry.rev == rev)
    }

    fn insert_cached_project_dims(&mut self, project_id: String, dims: CachedProjectDimensions) {
        if self.project_meta_cache.len() >= MAX_PROJECT_META_CACHE_ENTRIES
            && !self.project_meta_cache.contains_key(&project_id)
            && let Some(evict_key) = self.project_meta_cache.keys().next().cloned()
        {
            self.project_meta_cache.remove(&evict_key);
        }
        self.project_meta_cache.insert(project_id, dims);
    }

    /// The findings of this revision, once known. Asks for the check when nobody has.
    fn checks_of(&mut self, project_id: &str, rev: u64) -> Option<Vec<QualityCheck>> {
        let kept = self
            .check_cache
            .iter()
            .find(|((pid, r), _)| pid == project_id && *r == rev);
        if let Some((_, checks)) = kept {
            return checks.clone();
        }
        if let Some(worker) = &mut self.check_worker {
            worker.schedule(project_id, rev);
        }
        None
    }

    /// Keeps a finished check, so the next one may start.
    fn keep_checks(&mut self, checked: CheckedRevision) {
        if let Some(worker) = &mut self.check_worker {
            worker.running = false;
        }
        while self.check_cache.len() >= MAX_CHECK_CACHE_ENTRIES {
            self.check_cache.pop_front();
        }
        self.check_cache.push_back(checked);
    }

    fn get_cached_spoken(&self, project_id: &str, rev: u64) -> Option<Vec<SpokenLine>> {
        self.spoken_cache
            .iter()
            .find(|((pid, r), _)| pid == project_id && *r == rev)
            .map(|(_, lines)| lines.clone())
    }

    fn insert_cached_spoken(&mut self, project_id: String, rev: u64, lines: Vec<SpokenLine>) {
        self.spoken_cache
            .retain(|((pid, r), _)| !(pid == &project_id && *r == rev));
        while self.spoken_cache.len() >= MAX_CHECK_CACHE_ENTRIES {
            self.spoken_cache.pop_front();
        }
        self.spoken_cache.push_back(((project_id, rev), lines));
    }
}

/// The open video's spoken sentences for the voice lane, from its voices' kept transcripts.
fn spoken_lines(service: &AgentService, doc: &Document, brief: Option<&Value>) -> Vec<SpokenLine> {
    kino_agent::voice_lane::spoken_sentences(service, doc, brief)
        .into_iter()
        .map(|s| SpokenLine {
            scene_id: s.scene_id,
            block: crate::lanes::LaneBlock {
                start: s.start,
                end: s.end,
                text: s.text,
                layer_id: s.layer_id,
            },
        })
        .collect()
}

impl LiveDesktopBridge {
    /// Starts the single background Tokio bridge task subscribed to both `UiCommand`s
    /// and live `AgentService::subscribe_events()`.
    pub fn start(service: Arc<AgentService>, rt: tokio::runtime::Handle) -> Self {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<UiCommand>();
        let (notify_tx, _) = broadcast::channel::<()>(64);
        let event_queue: Arc<Mutex<VecDeque<LiveEvent>>> = Arc::new(Mutex::new(VecDeque::new()));

        let svc_bg = Arc::clone(&service);
        let queue_bg = Arc::clone(&event_queue);
        let notify_bg = notify_tx.clone();
        let rt_bg = rt.clone();
        let commands_back = cmd_tx.downgrade();

        rt.spawn(async move {
            svc_bg.app_seen(1);
            let mut agent_events = svc_bg.subscribe_events();
            let mut bridge_state = BridgeRuntimeState::new();
            let updater = start_updater(&svc_bg, &rt_bg, &queue_bg, &notify_bg);
            bridge_state.updater = Some(updater);
            let links = ConnectionWork::new(&svc_bg, &queue_bg, &notify_bg);
            rt_bg.spawn(links.clone().run(ConnectionJob::Launch));
            bridge_state.links = Some(links);
            bridge_state.cmd_tx = Some(commands_back);
            bridge_state.desk_peaks_worker =
                Some(DeskPeaksWorker::new(&svc_bg, &rt_bg, &queue_bg, &notify_bg));
            let (checks_done, mut checked) = mpsc::unbounded_channel();
            bridge_state.check_worker = Some(CheckWorker {
                service: Arc::clone(&svc_bg),
                rt: rt_bg.clone(),
                done: checks_done,
                running: false,
            });
            // The kept model lists, so the agent button names a chosen model before the menu
            // opens (one small file read; no agent app is asked here).
            let kept = ModelCache::load(&ModelCache::path_in(&svc_bg.config().data_dir));
            push_event(
                &queue_bg,
                &notify_bg,
                LiveEvent::AgentModels(model_lists(&kept)),
            );
            // What already waits when kino opens is not told in a notification.
            let waiting = waiting_at_launch(&svc_bg, &mut bridge_state).await;
            bridge_state.notices.observe(
                &NoticeView {
                    projects: &[],
                    needs: &waiting,
                    crew: &[],
                    held: false,
                    open_project_id: "",
                },
                Instant::now(),
            );

            loop {
                let quiet_at = bridge_state.notices.quiet_at();
                tokio::select! {
                    // Only while an agent has just stopped: an idle app sets no timer.
                    () = tokio::time::sleep_until(quiet_at.unwrap_or_else(Instant::now).into()),
                        if quiet_at.is_some() =>
                    {
                        let due = bridge_state.notices.due_quiet(Instant::now());
                        bridge_state.notice_outbox.post.extend(due);
                    }
                    // Only while macOS asks whether kino may tell what already waits here.
                    () = tokio::time::sleep(NOTICE_PERMISSION_POLL),
                        if !bridge_state.notice_outbox.post.is_empty() => {}
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else {
                            break;
                        };
                        // Kept on the heap: the command's calls run deep (renders, checks).
                        Box::pin(handle_ui_command(
                            &svc_bg,
                            &rt_bg,
                            cmd,
                            &mut bridge_state,
                            &queue_bg,
                            &notify_bg,
                        ))
                        .await;
                        // Drain self-emitted service events already accounted for by
                        // handle_ui_command's sync while forwarding any render updates.
                        while let Ok(ev) = agent_events.try_recv() {
                            forward_render_event(&ev, svc_bg.render_jobs(), &queue_bg, &notify_bg);
                            tell_export(&svc_bg, &mut bridge_state, &ev).await;
                        }
                    }
                    Some(revision) = checked.recv() => {
                        bridge_state.keep_checks(revision);
                        emit_full_sync(&svc_bg, &mut bridge_state, &queue_bg, &notify_bg).await;
                    }
                    event_res = agent_events.recv() => {
                        match event_res {
                            Ok(event) => {
                                forward_render_event(&event, svc_bg.render_jobs(), &queue_bg, &notify_bg);
                                tell_export(&svc_bg, &mut bridge_state, &event).await;
                                // Coalesce bursts of simultaneous service events into one sync.
                                while let Ok(extra) = agent_events.try_recv() {
                                    forward_render_event(&extra, svc_bg.render_jobs(), &queue_bg, &notify_bg);
                                    tell_export(&svc_bg, &mut bridge_state, &extra).await;
                                }
                                emit_full_sync(&svc_bg, &mut bridge_state, &queue_bg, &notify_bg)
                                    .await;
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                emit_full_sync(&svc_bg, &mut bridge_state, &queue_bg, &notify_bg)
                                    .await;
                            }
                            Err(broadcast::error::RecvError::Closed) => {
                                break;
                            }
                        }
                    }
                }
                send_notices(&svc_bg, &rt_bg, &mut bridge_state);
            }

            svc_bg.app_seen(-1);
        });

        Self {
            service,
            rt,
            cmd_tx,
            event_rx: event_queue,
            notify_tx,
        }
    }

    /// Sends a `UiCommand` to the background Tokio bridge (non-blocking, safe on GPUI main thread).
    pub fn send(&self, cmd: UiCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Carries out a click on a notification, with or without a window. `open` is called with a
    /// project id when kino should come forward on that project: a click on the notification
    /// itself, an answer whose question no longer waits, and anything that did not work. The id
    /// is empty when the notification names no project.
    pub fn answer_notice(
        &self,
        answer: kino_platform::notify::NotifyAnswer,
        open: impl FnOnce(String) + Send + 'static,
    ) {
        let service = Arc::clone(&self.service);
        let cmd_tx = self.cmd_tx.clone();
        let (rt, queue) = (self.rt.clone(), Arc::clone(&self.event_rx));
        let notify = self.notify_tx.clone();
        self.rt.spawn(async move {
            let Some(step) = crate::notices::read_answer(&answer) else {
                open(String::new());
                return;
            };
            let project_id = step.project_id().to_string();
            let done = match step {
                NoticeStep::Open { .. } => false,
                NoticeStep::Play { path, .. } => kino_platform::open_file(&path).is_ok(),
                NoticeStep::ShowInFinder { path, .. } => {
                    kino_platform::reveal_in_finder(&path).is_ok()
                }
                NoticeStep::Answer {
                    target,
                    kind,
                    choice_index,
                    approved,
                    note,
                } => {
                    let answered = Box::pin(answer_decision_live(
                        &service,
                        &target,
                        kind,
                        choice_index,
                        approved,
                        false,
                        note,
                    ))
                    .await;
                    if answered.is_ok() && kind == DecisionKind::Approval && approved == Some(true)
                    {
                        let _ = cmd_tx.send(UiCommand::KeepShareLinks);
                    }
                    if answered.is_ok() && kind == DecisionKind::Stop {
                        release_beside(&service, &rt, project_id.clone(), &queue, &notify);
                    }
                    answered.is_ok()
                }
            };
            if !done {
                open(project_id);
            }
        });
    }

    /// Asks for the picture of one video in the videos list. It runs beside the command
    /// queue, so a slow render never holds up a click; the answer is `LiveEvent::ListPoster`.
    /// The shell sends one request at a time, for videos on screen only.
    pub fn request_list_poster(&self, project_id: String, rev: u64) {
        let service = Arc::clone(&self.service);
        let queue = Arc::clone(&self.event_rx);
        let notify = self.notify_tx.clone();
        self.rt.spawn(async move {
            let path = kino_agent::look::list_poster(&service, &project_id)
                .await
                .ok()
                .flatten();
            push_event(
                &queue,
                &notify,
                LiveEvent::ListPoster {
                    project_id,
                    rev,
                    path,
                },
            );
        });
    }

    /// The waveform peaks of the library file a timeline sound clip plays: the kept ones, else
    /// made once on a blocking thread (one decode at a time, low priority). The answer is
    /// `LiveEvent::SoundPeaks`.
    pub fn request_sound_peaks(&self, src: String) {
        let service = Arc::clone(&self.service);
        let queue = Arc::clone(&self.event_rx);
        let notify = self.notify_tx.clone();
        self.rt.spawn(async move {
            let (peaks, beats) =
                kino_agent::audio_peaks::sound_peaks_and_beats(&service, &src).await;
            let peaks = peaks.map(Arc::new);
            push_event(&queue, &notify, LiveEvent::SoundPeaks { src, peaks, beats });
        });
    }

    /// Makes the small pictures `desk` asks for on one low-priority thread
    /// (`shot_pictures::ShotPictures::plan` starts one job at a time). Each
    /// `LiveEvent::ShotPictures` redraws the window, at most five times a second.
    pub fn request_shot_pictures(
        &self,
        document: Arc<Document>,
        desk: crate::shot_pictures::PictureDesk,
    ) {
        const REDRAW_EVERY: Duration = Duration::from_millis(200);
        let queue = Arc::clone(&self.event_rx);
        let notify = self.notify_tx.clone();
        let (asks, asked) = (desk.clone(), Arc::clone(&document));
        let answers = JobEnd {
            desk: desk.clone(),
            wake: Box::new(move || push_event(&queue, &notify, LiveEvent::ShotPictures)),
        };
        let shown = Arc::clone(&document);
        let mut told = Instant::now();
        let started = kino_agent::look::shot_pictures(
            self.service.media(),
            document,
            move || asks.next(&asked),
            move |ask, answer| {
                answers.desk.answer(&shown, ask, answer);
                if told.elapsed() >= REDRAW_EVERY {
                    told = Instant::now();
                    (answers.wake)();
                }
            },
        );
        if let Err(error) = started {
            eprintln!("kino: the shot pictures cannot be made: {error}");
        }
    }

    /// Brings files into the open video's media, beside the command queue: a long clip that has
    /// to be converted never holds up a click.
    pub fn import_files(&self, paths: Vec<PathBuf>, wanted: FilesFor) {
        let service = Arc::clone(&self.service);
        let queue = Arc::clone(&self.event_rx);
        let notify = self.notify_tx.clone();
        let commands = self.cmd_tx.clone();
        self.rt.spawn(async move {
            let Some(project_id) = service.current_project().read() else {
                let text = "Create or open a video before adding files.".to_string();
                push_event(&queue, &notify, LiveEvent::ErrorFlash(text));
                return;
            };
            let added = add_files(&service, &project_id, &paths).await;
            let count = added.files.len();
            match wanted {
                _ if count == 0 => {}
                FilesFor::Media => {}
                FilesFor::AgentNow => {
                    let _ = commands.send(UiCommand::SendChat {
                        text: format!("Use these files in this video: {}", named(&added.files)),
                        frame_time: None,
                    });
                }
                FilesFor::Note => {
                    let files = added.files;
                    push_event(&queue, &notify, LiveEvent::NoteFiles { project_id, files });
                }
            }
            let event = match added.refusal {
                Some(refusal) => LiveEvent::ErrorFlash(refusal),
                None => LiveEvent::StatusFlash(match count {
                    1 => "Added 1 file.".to_string(),
                    n => format!("Added {n} files."),
                }),
            };
            push_event(&queue, &notify, event);
        });
    }

    /// Drains all pending `LiveEvent`s accumulated since the last UI wake.
    pub fn drain_events(&self) -> Vec<LiveEvent> {
        let Ok(mut guard) = self.event_rx.lock() else {
            return Vec::new();
        };
        guard.drain(..).collect()
    }

    /// Subscribes to zero-poll wake notifications fired whenever a `LiveEvent` is queued.
    pub fn subscribe_wake(&self) -> broadcast::Receiver<()> {
        self.notify_tx.subscribe()
    }

    /// Accesses the backing `AgentService`.
    pub fn service(&self) -> &Arc<AgentService> {
        &self.service
    }

    /// Accesses the Tokio runtime handle driving this bridge.
    pub fn runtime_handle(&self) -> &tokio::runtime::Handle {
        &self.rt
    }
}

/// Builds a genuinely clean, empty real `AppState` with zero seeded projects, zero fake
/// chat messages, and zero placeholder renders.
pub fn build_clean_empty_state(
    a11y: &DisplayAccessibilityState,
    theme_override: Option<ThemeMode>,
    storage_path: String,
) -> AppState {
    let theme_mode = theme_override.unwrap_or(if a11y.is_dark_appearance {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    });

    let theme_preference = match theme_override {
        Some(ThemeMode::Dark) => ThemePreference::Dark,
        Some(ThemeMode::Light) => ThemePreference::Light,
        None => ThemePreference::System,
    };

    let settings = SettingsState {
        theme_mode,
        theme_preference,
        reduce_motion: a11y.reduce_motion,
        reduce_transparency: a11y.reduce_transparency,
        increase_contrast: a11y.increase_contrast,
        storage_path,
        storage_used_label: "0 MB".to_string(),
        ..SettingsState::default()
    };

    AppState {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        connections: None,
        screen: AppScreen::YourVideo,
        stage_mode: StageMode::NewVideo,
        drawer_tab: DrawerTab::Chat,
        drawer_open: false,
        drawer_pinned: false,
        drawer_idle_rail: false,
        timeline_open: false,
        panel_sizes: crate::state::PanelSizes::default(),
        follow_agent: true,
        playing: false,
        playhead_secs: 0.0,
        held: false,
        approval_mode: ApprovalMode::Ask,
        agent_missing: None,
        recording: false,
        chat_notes_only: false,
        shown_mood: None,
        just_worked: false,
        activity_raw_calls: false,
        projects_trash_tab: false,
        overlay: OverlayState::None,
        project: ProjectMeta {
            id: String::new(),
            title: "Untitled video".to_string(),
            width: 1920,
            height: 1080,
            fps: 30,
            duration_secs: 0.0,
            rev: 0,
            updated_label: String::new(),
            aspect_label: "16:9 1080p".to_string(),
            trashed: false,
            folder: None,
        },
        brief_summary: String::new(),
        plan_steps: Vec::new(),
        live_steps: Vec::new(),
        desk: Vec::new(),
        plan_progress: None,
        open_steps: std::collections::HashSet::new(),
        layers: Vec::new(),
        spoken: Vec::new(),
        held_parts: Vec::new(),
        lanes: Default::default(),
        voice: VoiceState {
            working: false,
            headline: "Ready when you are.".to_string(),
            can_undo: false,
            inline_confirm_prompt: None,
            active_render: None,
            work_started_at_ms: None,
            work_phase: String::new(),
        },
        chat_messages: Vec::new(),
        queued_messages: Vec::new(),
        activity_turns: Vec::new(),
        crew: Vec::new(),
        checks: None,
        stops: Vec::new(),
        media: Vec::new(),
        renders: Vec::new(),
        decision: None,
        reference: None,
        storyboard: Vec::new(),
        cuts: Vec::new(),
        opened_on_picture: false,
        new_video_prompt: String::new(),
        new_video_format: "16:9 1080p".to_string(),
        new_video_aspect: "16:9".to_string(),
        new_video_resolution: "1080p".to_string(),
        new_video_fps: 30,
        new_video_popover: NewVideoPopover::None,
        agent_model_lists: BTreeMap::new(),
        new_video_model_app: None,
        new_video_attachments: Vec::new(),
        stage_unlock_banner: None,
        last_stage_edition_id: None,
        scenes: Vec::new(),
        active_scene_index: 0,
        stage_zoom_pct: 100,
        stage_full_quality: false,
        stage_maximized: false,
        recording_elapsed_secs: 0,
        stage_notes: Vec::new(),
        reactions: Vec::new(),
        locked_beats: Vec::new(),
        redo_popover_open: false,
        home_vault_open: false,
        needs_items: Vec::new(),
        notes_view: NotesView::default(),
        viewer_comments: Vec::new(),
        unread_changes_count: 0,
        seen_rev: 0,
        reviewed_turn: None,
        followed_rev: 0,
        looked_times: Vec::new(),
        projects: Vec::new(),
        folders: Vec::new(),
        render_done: None,
        render_failed: None,
        pointed_range: None,
        pointed_items: Vec::new(),
        note_files: Vec::new(),
        pointed_spot: None,
        projects_filter: ProjectsFilter::Mine,
        projects_query: String::new(),
        selected_project_index: 0,
        activity_filter: String::new(),
        studying: StudyingView::default(),
        chat_tools: Vec::new(),
        tools_open: false,
        tool_query: String::new(),
        palette_selected_index: 0,
        share_role: "Watch".to_string(),
        share_last_created_url: None,
        settings,
        status_flash: None,
        crash_log: None,
        whats_new_card: false,
        permissions: kino_platform::MacPermissionsSnapshot::not_required(),
        permissions_pending_restart: Vec::new(),
        permissions_prompt_dismissed: false,
        permissions_folders_checked: Vec::new(),
        permissions_can_relaunch: false,
        permissions_autopilot: false,
        permissions_active_step: None,
        permissions_active_folder: None,
        permissions_hint: None,
        model_switch_open: false,
        model_switch_provider: None,
        model_switch_pending: None,
        active_chat_provider: None,
        active_chat_has_session: false,
        active_chat_message_count: 0,
        swarm_mode: false,
        swarm_picker: None,
        swarm_slots: Vec::new(),
        swarm_session: None,
        swarm_expanded_worker: None,
        swarm_steer_target: None,
        swarm_strip_dismissed_id: None,
        recorder_popover_open: false,
        recorder_snapshot: kino_agent::recorder::RecordingSnapshot::default(),
        recorder_permission_screen: None,
        recorder_target_mode: crate::state::RecorderTargetMode::Window,
        recorder_windows: Vec::new(),
        recorder_displays: Vec::new(),
        recorder_selected_target_id: None,
        recorder_system_audio: true,
        recorder_mic: false,
        recorder_name_draft: String::new(),
        recorder_loading: false,
        recorder_error: None,
    }
}

/// Builds a complete live `WorkspaceSyncPayload` and optional active `Document` directly from
/// persisted `AgentService` / `kino_store` state. Used both on desktop launch and live syncs.
pub async fn build_workspace_snapshot(
    service: &AgentService,
) -> (WorkspaceSyncPayload, Option<Document>) {
    let mut ephemeral = BridgeRuntimeState::new();
    build_workspace_snapshot_inner(service, &mut ephemeral).await
}

/// Maps a persisted `Document` + revision into `ProjectMeta`.
pub fn project_meta_from_document(doc: &Document, rev: u64) -> ProjectMeta {
    project_meta_for_scene(doc, rev, 0)
}

/// Like [`project_meta_from_document`], sized and timed by scene `scene_index`.
pub fn project_meta_for_scene(doc: &Document, rev: u64, scene_index: usize) -> ProjectMeta {
    let scene = doc.scenes.get(scene_index).or(doc.scenes.first());
    let width = scene
        .map(|s| s.width.round().max(1.0) as u32)
        .unwrap_or(1920);
    let height = scene
        .map(|s| s.height.round().max(1.0) as u32)
        .unwrap_or(1080);
    let duration_secs = scene.map(|s| s.duration.max(0.1)).unwrap_or(1.0);
    let fps = doc
        .fps
        .map(|f| f.as_f64().round().max(1.0) as u32)
        .unwrap_or(30);
    let aspect_label = format_aspect_label(width, height);

    ProjectMeta {
        id: doc.id.clone(),
        title: if doc.name.trim().is_empty() {
            "Untitled video".to_string()
        } else {
            doc.name.clone()
        },
        width,
        height,
        fps,
        duration_secs,
        rev,
        updated_label: "Just now".to_string(),
        aspect_label,
        trashed: false,
        folder: None,
    }
}

/// Projects the first scene's layers from a `Document` into `TimelineLayer` rows.
pub fn timeline_layers_from_document(doc: &Document) -> Vec<TimelineLayer> {
    timeline_layers_for_scene(doc, 0)
}

/// Projects scene `scene_index`'s layers into `TimelineLayer` rows (none past the last scene).
pub fn timeline_layers_for_scene(doc: &Document, scene_index: usize) -> Vec<TimelineLayer> {
    let Some(scene) = doc.scenes.get(scene_index) else {
        return Vec::new();
    };
    let scene_dur = scene.duration.max(0.1);
    scene
        .layers
        .iter()
        .enumerate()
        .map(|(idx, layer)| {
            let kind = match layer.layer_type {
                LayerType::Text => LayerKind::Text,
                LayerType::Video => LayerKind::Video,
                LayerType::Audio => LayerKind::Audio,
                LayerType::Script => {
                    if layer.src.ends_with(".riv") {
                        LayerKind::VectorRig
                    } else {
                        LayerKind::Scene3D
                    }
                }
                _ => LayerKind::Shape,
            };
            let (start_secs, end_secs) =
                kino_agent::timeline_edit::layer_time_span(layer, scene_dur);
            TimelineLayer {
                id: layer.id.clone(),
                name: if layer.name.trim().is_empty() {
                    format!("Layer {}", idx + 1)
                } else {
                    layer.name.clone()
                },
                kind,
                start_secs,
                end_secs,
                selected: idx == 0,
                muted: !layer.visible,
                active_agent_index: None,
                changed: false,
                frame_box: layer_frame_box(layer, scene.width, scene.height),
            }
        })
        .collect()
}

/// A layer's saved box as fractions of its scene (left, top, width, height). Sound has no box,
/// and a grouped child is placed by its group, so neither gets one here.
fn layer_frame_box(layer: &kino_schema::Layer, scene_w: f64, scene_h: f64) -> Option<[f32; 4]> {
    if layer.layer_type == LayerType::Audio
        || layer.parent_id.is_some()
        || scene_w <= 0.0
        || scene_h <= 0.0
        || layer.width <= 0.0
        || layer.height <= 0.0
    {
        return None;
    }
    let w = layer.width * layer.scale_x.abs();
    let h = layer.height * layer.scale_y.abs();
    // Scale grows the box around its middle.
    let left = layer.x + (layer.width - w) / 2.0;
    let top = layer.y + (layer.height - h) / 2.0;
    Some([
        (left / scene_w) as f32,
        (top / scene_h) as f32,
        (w / scene_w) as f32,
        (h / scene_h) as f32,
    ])
}

fn read_ui_prefs_file(data_dir: &Path) -> Option<UiPrefsFile> {
    let path = data_dir.join("agent").join("ui-prefs.json");
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Reads persisted light/dark theme override from `<data_dir>/agent/ui-prefs.json` if present.
pub fn read_persisted_theme_mode(data_dir: &Path) -> Option<ThemeMode> {
    let prefs = read_ui_prefs_file(data_dir)?;
    match prefs.theme.as_deref() {
        Some("light") => Some(ThemeMode::Light),
        Some("dark") => Some(ThemeMode::Dark),
        _ => None,
    }
}

pub fn read_persisted_theme_preference(data_dir: &Path) -> Option<ThemePreference> {
    let prefs = read_ui_prefs_file(data_dir)?;
    match prefs.theme_preference.as_deref().or(prefs.theme.as_deref()) {
        Some("light") => Some(ThemePreference::Light),
        Some("dark") => Some(ThemePreference::Dark),
        Some("system") => Some(ThemePreference::System),
        _ => None,
    }
}

fn read_persisted_stage_theme_id(data_dir: &Path) -> Option<String> {
    let prefs = read_ui_prefs_file(data_dir)?;
    prefs
        .active_stage_theme_id
        .filter(|id| !id.trim().is_empty())
}

/// The newest What's new day the person closed, if any.
pub fn read_whats_new_seen(data_dir: &Path) -> Option<String> {
    read_ui_prefs_file(data_dir)?
        .whats_new_seen
        .filter(|id| !id.trim().is_empty())
}

/// Keeps `id` as the newest What's new day the person has seen; the other preferences stay.
pub fn save_whats_new_seen(data_dir: &Path, id: &str) -> Result<(), String> {
    let path = data_dir.join("agent").join("ui-prefs.json");
    let mut prefs = read_ui_prefs_file(data_dir).unwrap_or_default();
    prefs.whats_new_seen = Some(id.to_string());
    let bytes = serde_json::to_vec(&prefs).map_err(|e| format!("encode ui-prefs failed: {e}"))?;
    write_atomic_fast(&path, &bytes, FILE_MODE)
        .map(|_| ())
        .map_err(|e| format!("save ui-prefs failed: {e}"))
}

/// Reads the user's saved editor panel sizes, if any.
pub fn read_panel_sizes(data_dir: &Path) -> crate::state::PanelSizes {
    read_ui_prefs_file(data_dir)
        .and_then(|prefs| prefs.panel_sizes)
        .unwrap_or_default()
}

/// Keeps `sizes` in `<data_dir>/agent/ui-prefs.json`; the other preferences stay.
pub fn save_panel_sizes(data_dir: &Path, sizes: &crate::state::PanelSizes) -> Result<(), String> {
    let path = data_dir.join("agent").join("ui-prefs.json");
    let mut prefs = read_ui_prefs_file(data_dir).unwrap_or_default();
    prefs.panel_sizes = Some(*sizes);
    let bytes = serde_json::to_vec(&prefs).map_err(|e| format!("encode ui-prefs failed: {e}"))?;
    write_atomic_fast(&path, &bytes, FILE_MODE)
        .map(|_| ())
        .map_err(|e| format!("save ui-prefs failed: {e}"))
}

/// Reads saved macOS permissions onboarding preferences, if any.
pub fn read_permissions_prefs(data_dir: &Path) -> PermissionsPrefs {
    read_ui_prefs_file(data_dir)
        .and_then(|prefs| prefs.permissions)
        .unwrap_or_default()
}

/// Keeps `perms` in `<data_dir>/agent/ui-prefs.json`; the other preferences stay.
pub fn save_permissions_prefs(data_dir: &Path, perms: &PermissionsPrefs) -> Result<(), String> {
    let path = data_dir.join("agent").join("ui-prefs.json");
    let mut prefs = read_ui_prefs_file(data_dir).unwrap_or_default();
    prefs.permissions = Some(perms.clone());
    let bytes = serde_json::to_vec(&prefs).map_err(|e| format!("encode ui-prefs failed: {e}"))?;
    write_atomic_fast(&path, &bytes, FILE_MODE)
        .map(|_| ())
        .map_err(|e| format!("save ui-prefs failed: {e}"))
}

/// The saved "Check automatically" switch for updates (on unless the person turned it off).
fn read_persisted_auto_check(data_dir: &Path) -> bool {
    read_ui_prefs_file(data_dir)
        .and_then(|prefs| prefs.auto_check_updates)
        .unwrap_or(true)
}

fn write_persisted_ui_prefs(
    data_dir: &Path,
    mode: ThemeMode,
    pref: ThemePreference,
    active_stage_theme_id: Option<&str>,
    auto_check_updates: Option<bool>,
) -> Result<(), String> {
    let path = data_dir.join("agent").join("ui-prefs.json");
    let existing = read_ui_prefs_file(data_dir).unwrap_or_default();
    let stage_id = active_stage_theme_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(existing.active_stage_theme_id);
    let prefs = UiPrefsFile {
        theme: Some(match mode {
            ThemeMode::Light => "light".to_string(),
            ThemeMode::Dark => "dark".to_string(),
        }),
        theme_preference: Some(match pref {
            ThemePreference::Light => "light".to_string(),
            ThemePreference::Dark => "dark".to_string(),
            ThemePreference::System => "system".to_string(),
        }),
        active_stage_theme_id: stage_id,
        auto_check_updates: auto_check_updates.or(existing.auto_check_updates),
        whats_new_seen: existing.whats_new_seen,
        panel_sizes: existing.panel_sizes,
        permissions: existing.permissions,
    };
    let bytes = serde_json::to_vec(&prefs).map_err(|e| format!("encode ui-prefs failed: {e}"))?;
    write_atomic_fast(&path, &bytes, FILE_MODE)
        .map_err(|e| format!("save ui-prefs failed: {e}"))?;
    Ok(())
}

/// Copies the updater's state into the settings the Updates section shows.
pub fn apply_update_state(settings: &mut SettingsState, update: &AppUpdaterState) {
    settings.update_status = update.status;
    settings.update_progress_pct = update.download_percent.unwrap_or(0);
    settings.update_ready_version = update.available_version.clone();
    settings.update_error = match update.status {
        UpdateStatus::Disabled if update.is_packaged => {
            Some("Updates are off in this session.".to_string())
        }
        UpdateStatus::Disabled => Some("Updates work in the installed app.".to_string()),
        _ => update.error.clone(),
    };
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
fn start_updater(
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

#[derive(Clone, Copy)]
enum ConnectionJob {
    /// Replace skill copies from an older kino, and say once what still needs a click.
    Launch,
    Read,
    Connect(SingleClient),
    InstallCommand,
}

/// Runs the jobs on the person's agents and the `kino` command beside the command queue, one
/// at a time.
#[derive(Clone)]
struct ConnectionWork {
    data_dir: PathBuf,
    no_outside: bool,
    queue: Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: broadcast::Sender<()>,
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl ConnectionWork {
    fn new(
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

    async fn run(self, job: ConnectionJob) {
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

/// Tells the window when a shot pictures job is over, however it ended.
struct JobEnd {
    desk: crate::shot_pictures::PictureDesk,
    wake: Box<dyn Fn() + Send>,
}

impl Drop for JobEnd {
    fn drop(&mut self) {
        self.desk.job_ended();
        (self.wake)();
    }
}

fn push_event(
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
    event: LiveEvent,
) {
    if let Ok(mut guard) = queue.lock() {
        while guard.len() >= MAX_QUEUED_EVENTS {
            guard.pop_front();
        }
        guard.push_back(event);
    }
    let _ = notify.send(());
}

/// What the files a person gives an open video are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilesFor {
    /// Its media, and nothing else happens.
    Media,
    /// The agent is asked to use them right away.
    AgentNow,
    /// The note being written: they go to the agent with it.
    Note,
}

/// Files as an agent needs them: each name with its address in the media library.
pub(crate) fn named(files: &[NoteFile]) -> String {
    let files: Vec<String> = files
        .iter()
        .map(|file| format!("{} ({})", file.name, file.src))
        .collect();
    files.join(", ")
}

/// The note as the agent gets it: its words, then the files that go with it.
pub(crate) fn note_with_files(words: &str, files: &[NoteFile]) -> String {
    match (words.is_empty(), files.is_empty()) {
        (_, true) => words.to_string(),
        (true, false) => format!("Use these files in this video: {}", named(files)),
        (false, false) => format!("{words}\nAttached files: {}", named(files)),
    }
}

/// A message as people read it: its files by name, without their addresses (`named`).
pub(crate) fn without_addresses(text: &str) -> Cow<'_, str> {
    if !text.contains(" (/api/media/") {
        return Cow::Borrowed(text);
    }
    let mut shown = String::new();
    let mut rest = text;
    while let Some((before, address)) = rest.split_once(" (/api/media/") {
        let Some((id, after)) = address.split_once(')') else {
            break;
        };
        shown.push_str(before);
        if id.contains(char::is_whitespace) {
            shown.push_str(&format!(" (/api/media/{id})"));
        }
        rest = after;
    }
    Cow::Owned(shown + rest)
}

/// What became of files a person gave a video.
#[derive(Default)]
struct AddedFiles {
    files: Vec<NoteFile>,
    /// The files that could not be added and why, in one sentence.
    refusal: Option<String>,
}

async fn add_files(service: &AgentService, project_id: &str, paths: &[PathBuf]) -> AddedFiles {
    let mut added = AddedFiles::default();
    let mut refused = Vec::new();
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        match import_for_project(service, path, None, Some(project_id.to_string())).await {
            Ok(made) => {
                added.files.push(NoteFile {
                    name: name.to_string(),
                    src: made.record.src.unwrap_or_default(),
                });
            }
            Err(error) => refused.push(format!("{name} was not added: {error}")),
        }
    }
    if !refused.is_empty() {
        added.refusal = Some(refused.join(" "));
    }
    added
}

fn desktop_caller(project_id: Option<String>) -> CallerContext {
    CallerContext {
        channel: "desktop".to_string(),
        agent_name: Some("Desktop".to_string()),
        client: Some("kino-app".to_string()),
        project_id,
        allow_held: true,
        force_stop: true,
        ..CallerContext::default()
    }
}

async fn emit_full_sync(
    service: &AgentService,
    bridge_state: &mut BridgeRuntimeState,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
) {
    let (state_patch, active_document) =
        Box::pin(build_workspace_snapshot_inner(service, bridge_state)).await;
    let change = bridge_state.notices.observe(
        &NoticeView {
            projects: &state_patch.projects,
            needs: &state_patch.needs_items,
            crew: &state_patch.crew,
            held: state_patch.held,
            open_project_id: state_patch
                .active_project
                .as_ref()
                .map_or("", |p| p.id.as_str()),
        },
        Instant::now(),
    );
    bridge_state.notice_outbox.post.extend(change.post);
    bridge_state.notice_outbox.answered.extend(change.answered);
    push_event(
        queue,
        notify,
        LiveEvent::WorkspaceSynced {
            state_patch,
            active_document,
        },
    );
}

/// Everything that waits for the person as kino opens, in every project.
async fn waiting_at_launch(
    service: &AgentService,
    bridge_state: &mut BridgeRuntimeState,
) -> Vec<NeedsItem> {
    let projects = service.store().list_projects().await.unwrap_or_default();
    let mut out = pending_approvals(service, None);
    for project in &projects {
        let path = service.agent_state().state_file_path(&project.id);
        out.extend(bridge_state.elsewhere_needs(&path, &project.id));
    }
    // What the open video also lists: material an agent asked for and edits it may not make.
    let open_id = service
        .current_project()
        .read()
        .or_else(|| projects.first().map(|p| p.id.clone()));
    if let Some(pid) = open_id
        && let Ok(state) = service.agent_state().read(&pid).await
    {
        out.extend(notes_needs(&pid, &project_notes_view(&state, &[])));
    }
    out
}

/// Posts what the last command or event brought and takes answered questions away. Nothing is
/// posted with its setting off, without macOS's permission, or while kino is the front app.
const NOTICE_PERMISSION_POLL: Duration = Duration::from_secs(1);
/// How long a notice waits for the person to answer macOS.
const NOTICE_WAITS: Duration = Duration::from_secs(300);

fn send_notices(
    service: &Arc<AgentService>,
    rt: &tokio::runtime::Handle,
    bridge_state: &mut BridgeRuntimeState,
) {
    use kino_platform::notify;
    let mut out = std::mem::take(&mut bridge_state.notice_outbox);
    notify::withdraw_notifications(&out.answered);
    if out.post.is_empty() {
        return;
    }
    let wanted = service.dashboard_state().settings().notify;
    out.post
        .retain(|notice| notice_wanted(notice.kind, &wanted));
    if out.post.is_empty() {
        return;
    }
    // The first thing worth telling is when macOS asks the person whether kino may; what is to
    // be told waits here for the answer.
    let permission = notify::notification_permission();
    if out.waits_for(permission) {
        let asked = bridge_state.notice_asked_at;
        if permission == notify::NotifyPermission::NotAsked && asked.is_none() {
            notify::request_notifications();
        }
        let asked = *bridge_state
            .notice_asked_at
            .get_or_insert_with(Instant::now);
        if asked.elapsed() < NOTICE_WAITS {
            bridge_state.notice_outbox.post = out.post;
        }
        return;
    }
    bridge_state.notice_asked_at = None;
    if !notify::can_notify() {
        return;
    }
    let service = Arc::clone(service);
    rt.spawn(async move {
        for mut notice in out.post {
            // The film as the videos list shows it: kept per revision, so mostly a file lookup.
            if notice.kind != notify::NotifyKind::Quiet
                && let Some(source) = NoticeSource::read(&notice.source)
            {
                let poster = kino_agent::look::list_poster(&service, source.project_id());
                notice.picture = tokio::time::timeout(NOTICE_PICTURE_WAIT, poster)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten();
            }
            notify::post_notification(notice);
        }
    });
}

/// Questions, saved films and failed renders follow one switch, on unless the person turned it
/// off. A finished agent that needs nothing has its own.
fn notice_wanted(
    kind: kino_platform::notify::NotifyKind,
    wanted: &kino_schema::NotifySettings,
) -> bool {
    match kind {
        kino_platform::notify::NotifyKind::Quiet => wanted.quiet,
        _ => wanted.needs_you,
    }
}

/// Queues the notification a finished or failed render brings, if it is one the person waits for.
async fn tell_export(service: &AgentService, bridge_state: &mut BridgeRuntimeState, event: &Value) {
    let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
    if !matches!(kind, "render_completed" | "render_failed") {
        return;
    }
    let text = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or("");
    let (job_id, project_id) = (text("jobId"), text("projectId"));
    let asked_here = bridge_state.asked_renders.iter().any(|id| id == job_id);
    let job = service.render_jobs().read().await.get(job_id).cloned();
    let project = service
        .store()
        .get_project_readonly(project_id)
        .await
        .ok()
        .flatten();
    let name = project.as_ref().map_or("", |p| p.document.name.as_str());
    let renders_dir = service.config().data_dir.join("renders");
    let notice = export_notice(event, job.as_ref(), name, &renders_dir, asked_here);
    bridge_state.notice_outbox.post.extend(notice);
}

/// The notification of a render that ended. An agent's own draft tells nothing: only a final
/// render, one saved outside kino's renders folder, and one the person started count.
fn export_notice(
    event: &Value,
    job: Option<&Value>,
    project: &str,
    renders_dir: &Path,
    asked_here: bool,
) -> Option<kino_platform::notify::Notification> {
    let text = |from: &Value, key: &str| {
        from.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let project_id = text(event, "projectId");
    let job = job.unwrap_or(&Value::Null);
    if job.get("previewFast").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let mut path = PathBuf::from(text(event, "outputPath"));
    if path.as_os_str().is_empty() {
        path = PathBuf::from(text(job, "outputPath"));
    }
    let outside = !path.as_os_str().is_empty() && !path.starts_with(renders_dir);
    if !(asked_here || outside || text(job, "quality") == "final") {
        return None;
    }
    if text(event, "type") == "render_failed" {
        let error = text(event, "error");
        return Some(crate::notices::failed_notice(&project_id, project, &error));
    }
    if path.as_os_str().is_empty() {
        return None;
    }
    let folder = path
        .parent()
        .filter(|_| outside)
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned());
    let secs = event
        .get("durationSecs")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    Some(crate::notices::saved_notice(
        &project_id,
        project,
        &path,
        folder.as_deref(),
        secs,
    ))
}

/// The engine's record of each render, by job id.
type RenderJobs = Arc<tokio::sync::RwLock<HashMap<String, Value>>>;

fn forward_render_event(
    event: &Value,
    jobs: &RenderJobs,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
) {
    let ev_type = event.get("type").and_then(Value::as_str).unwrap_or("");

    match ev_type {
        "render_completed" => {
            let path = event
                .get("outputPath")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let message = match &path {
                Some(p) => format!("Render finished: {p}"),
                None => "Render finished.".to_string(),
            };
            push_event(
                queue,
                notify,
                LiveEvent::RenderFinished {
                    path: path.clone(),
                    message,
                },
            );
            if let Some(path) = path {
                let bytes = event.get("bytes").and_then(Value::as_u64);
                let secs = event.get("durationSecs").and_then(Value::as_f64);
                let mut card = crate::state::RenderDoneCard::new(path, bytes, secs);
                let side = |key: &str| event.get(key).and_then(Value::as_u64).unwrap_or(0);
                let short_side = side("width").min(side("height"));
                if short_side > 0 {
                    card.picture_label = format!("{short_side}p");
                }
                card.project_id = event_words(event, "projectId");
                card.is_final = event_words(event, "quality") == "final";
                push_event(queue, notify, LiveEvent::RenderDone(card));
            }
        }
        "render_failed" => {
            let err = event
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Render failed.");
            push_event(
                queue,
                notify,
                LiveEvent::RenderFinished {
                    path: None,
                    message: format!("Render failed: {err}"),
                },
            );
            push_event(
                queue,
                notify,
                LiveEvent::ErrorFlash(format!("Render failed: {err}")),
            );
            let project = event.get("projectId").and_then(Value::as_str);
            push_event(
                queue,
                notify,
                LiveEvent::RenderFailed(crate::state::RenderFailedCard::new(
                    project.unwrap_or(""),
                    err,
                )),
            );
        }
        "render_cancelled" => {
            push_event(
                queue,
                notify,
                LiveEvent::RenderFinished {
                    path: None,
                    message: "Render canceled.".to_string(),
                },
            );
        }
        "render_queued" => {
            let format = event
                .get("format")
                .and_then(Value::as_str)
                .unwrap_or("MP4")
                .to_ascii_uppercase();
            push_event(
                queue,
                notify,
                LiveEvent::RenderProgress(ActiveRender {
                    format_label: format,
                    project_id: event_words(event, "projectId"),
                    path: event_words(event, "outputPath"),
                    takes_stage: event_words(event, "quality") == "final",
                    ..ActiveRender::default()
                }),
            );
            follow_render(event, jobs, queue, notify);
        }
        _ => {}
    }
}

fn event_words(event: &Value, key: &str) -> String {
    let words = event.get(key).and_then(Value::as_str);
    words.unwrap_or_default().to_string()
}

/// How often the window hears how far a render is.
const RENDER_FOLLOW_EVERY: Duration = Duration::from_millis(500);

/// Tells the window the engine's frame count while the render of a `render_queued` event runs.
/// Waits while the film is checked before it is drawn, ends with the render, and says nothing
/// while the count stands still.
fn follow_render(
    event: &Value,
    jobs: &RenderJobs,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
) {
    let job_id = event_words(event, "jobId");
    let project_id = event_words(event, "projectId");
    let (jobs, queue, notify) = (Arc::clone(jobs), Arc::clone(queue), notify.clone());
    tokio::spawn(async move {
        let mut told = None;
        loop {
            tokio::time::sleep(RENDER_FOLLOW_EVERY).await;
            let Some(now) = kino_agent::render::running_progress(&job_id) else {
                let jobs = jobs.read().await;
                let status = jobs.get(&job_id).and_then(|job| job["status"].as_str());
                if matches!(status, Some("queued" | "running")) {
                    continue;
                }
                break;
            };
            let count = (now.completed as u64, now.total as u64, now.eta_seconds);
            if now.total == 0 || told == Some(count) {
                continue;
            }
            told = Some(count);
            push_event(
                &queue,
                &notify,
                LiveEvent::RenderFrames {
                    project_id: project_id.clone(),
                    done: count.0,
                    total: count.1,
                    secs_left: count.2,
                },
            );
        }
    });
}

async fn handle_timeline_edit(
    service: &AgentService,
    op: kino_agent::timeline_edit::TimelineEditOp,
    bridge_state: &mut BridgeRuntimeState,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
) {
    let Some(pid) = service.current_project().read() else {
        push_event(
            queue,
            notify,
            LiveEvent::ErrorFlash("Open a video first to edit the timeline.".to_string()),
        );
        return;
    };
    match kino_agent::timeline_edit::commit_timeline_edit(service, &pid, &op).await {
        Ok(committed) => {
            emit_full_sync(service, bridge_state, queue, notify).await;
            if !committed.summary.is_empty() && committed.summary != "No change." {
                push_event(queue, notify, LiveEvent::StatusFlash(committed.summary));
            }
        }
        Err(err) => {
            push_event(queue, notify, LiveEvent::ErrorFlash(err.to_string()));
        }
    }
}

async fn launch_swarm_on_project(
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

/// In Auto mode, lets go on what waits in the project and Auto covers; nothing in Ask mode. It
/// runs beside the bridge, because an approved call can take minutes. The service's own events
/// bring the next sync.
fn release_beside(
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

async fn handle_ui_command(
    service: &AgentService,
    rt: &tokio::runtime::Handle,
    cmd: UiCommand,
    bridge_state: &mut BridgeRuntimeState,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
) {
    match cmd {
        UiCommand::CreateProject {
            prompt,
            aspect_label,
            fps,
            starter,
            attachments,
            swarm_slots,
        } => {
            let (width, height) = parse_aspect_dimensions(&aspect_label);
            let mut full_prompt = combine_prompt(&prompt, starter.as_deref());
            // The line with the picked tools is not part of the name.
            let words = full_prompt.split("\n\nUse: ").next().unwrap_or_default();
            let title = derive_project_title(words, starter.as_deref());
            let res = service
                .call(
                    ToolVerb::Project,
                    json!({
                        "action": "new",
                        "name": title,
                        "width": width,
                        "height": height,
                        "fps": fps.max(12),
                        "duration": 5.0,
                    }),
                    desktop_caller(None),
                )
                .await;

            match res {
                Ok(resp) => {
                    let pid = resp
                        .data
                        .get("project")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .or_else(|| service.current_project().read());
                    let mut flash = format!("Created \"{title}\".");
                    if let Some(pid) = &pid
                        && !attachments.is_empty()
                    {
                        let paths: Vec<_> = attachments.iter().map(PathBuf::from).collect();
                        let added = add_files(service, pid, &paths).await;
                        if let Some(refusal) = added.refusal {
                            push_event(queue, notify, LiveEvent::ErrorFlash(refusal));
                        }
                        if !added.files.is_empty() {
                            let list = named(&added.files);
                            if full_prompt.is_empty() {
                                full_prompt = format!("Make a video with these files: {list}");
                            } else {
                                full_prompt.push_str(&format!("\nAttached files: {list}"));
                            }
                        }
                    }
                    if let Some(pid) = pid
                        && !full_prompt.is_empty()
                    {
                        let _ = service
                            .call(
                                ToolVerb::Notes,
                                json!({
                                    "action": "brief",
                                    "project": pid,
                                    "fields": { "ask": full_prompt },
                                }),
                                desktop_caller(Some(pid.clone())),
                            )
                            .await;
                        if let Some(slots) = swarm_slots.filter(|s| !s.is_empty()) {
                            match launch_swarm_on_project(service, rt, &pid, &full_prompt, slots)
                                .await
                            {
                                Ok(count) => {
                                    flash = format!(
                                        "Created \"{title}\". Launched swarm with {count} agents."
                                    );
                                }
                                Err(err) => {
                                    push_event(queue, notify, LiveEvent::ErrorFlash(err));
                                }
                            }
                        } else {
                            match send_chat_message_live(
                                service,
                                rt,
                                &pid,
                                &full_prompt,
                                None,
                                None,
                                None,
                                false,
                            )
                            .await
                            {
                                Ok((note, start)) => {
                                    bridge_state.note_agent_start(&pid, &start);
                                    flash = format!("Created \"{title}\". {note}");
                                }
                                Err(err) => {
                                    push_event(queue, notify, LiveEvent::ErrorFlash(err));
                                }
                            }
                        }
                    }
                    bridge_state.mark_storage_dirty();
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(queue, notify, LiveEvent::StatusFlash(flash));
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not create project: {err}")),
                    );
                }
            }
        }

        UiCommand::OpenProject { project_id } => {
            match service
                .call(
                    ToolVerb::Project,
                    json!({ "action": "open", "id": project_id }),
                    desktop_caller(Some(project_id.clone())),
                )
                .await
            {
                Ok(_) => emit_full_sync(service, bridge_state, queue, notify).await,
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not open project: {err}")),
                    );
                }
            }
        }

        UiCommand::DuplicateProject { project_id } => {
            match service
                .call(
                    ToolVerb::Project,
                    json!({ "action": "duplicate", "id": project_id, "open": true }),
                    desktop_caller(Some(project_id.clone())),
                )
                .await
            {
                Ok(resp) => {
                    let name = resp
                        .data
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("copy");
                    bridge_state.mark_storage_dirty();
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash(format!("Duplicated as \"{name}\".")),
                    );
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not duplicate project: {err}")),
                    );
                }
            }
        }

        UiCommand::TrashProject { project_id } => {
            match service
                .call(
                    ToolVerb::Project,
                    json!({ "action": "delete", "id": project_id, "permanent": false }),
                    desktop_caller(Some(project_id.clone())),
                )
                .await
            {
                Ok(_) => {
                    // If current project was trashed, fall back to the first remaining active project if any.
                    if service.current_project().read().is_none()
                        && let Ok(remaining) = service.store().list_projects().await
                        && let Some(first) = remaining.first()
                    {
                        let _ = service.current_project().set(Some(first.id.clone()));
                    }
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash("Moved project to Trash.".to_string()),
                    );
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not trash project: {err}")),
                    );
                }
            }
        }

        UiCommand::DeleteProjectForever { project_id } => {
            match service
                .call(
                    ToolVerb::Project,
                    json!({ "action": "delete", "id": project_id, "permanent": true }),
                    desktop_caller(Some(project_id.clone())),
                )
                .await
            {
                Ok(_) => {
                    bridge_state.project_meta_cache.remove(&project_id);
                    bridge_state.mark_storage_dirty();
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash("Deleted project permanently.".to_string()),
                    );
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not delete project: {err}")),
                    );
                }
            }
        }

        UiCommand::RestoreProject { project_id } => {
            match service.store().restore_project(&project_id).await {
                Ok(restored) => {
                    let _ = service
                        .current_project()
                        .set(Some(restored.document.id.clone()));
                    service.emit_event(json!({
                        "type": "project_restored",
                        "projectId": restored.document.id,
                    }));
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash(format!("Restored \"{}\".", restored.document.name)),
                    );
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not restore project: {err}")),
                    );
                }
            }
        }

        UiCommand::SendChat { .. }
        | UiCommand::SendRangeNote { .. }
        | UiCommand::SendSpotNote { .. }
        | UiCommand::SteerChat { .. } => {
            let (text, frame_time, range, spot, steer) = match cmd {
                UiCommand::SendRangeNote { text, start, end } => {
                    (text, Some(start), Some((start, end)), None, false)
                }
                UiCommand::SendChat { text, frame_time } => (text, frame_time, None, None, false),
                UiCommand::SendSpotNote { text, time, x, y } => {
                    (text, Some(time), None, Some((x, y)), false)
                }
                UiCommand::SteerChat {
                    text,
                    frame_time,
                    range,
                    spot,
                } => (text, frame_time, range, spot, true),
                _ => return,
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return;
            }
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash(
                        "Create or open a video before sending a message.".to_string(),
                    ),
                );
                return;
            };
            match send_chat_message_live(service, rt, &pid, trimmed, frame_time, range, spot, steer)
                .await
            {
                Ok((flash, start)) => {
                    bridge_state.note_agent_start(&pid, &start);
                    bridge_state.mark_storage_dirty();
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(queue, notify, LiveEvent::StatusFlash(flash));
                }
                Err(err) => {
                    push_event(queue, notify, LiveEvent::ErrorFlash(err));
                }
            }
        }

        UiCommand::QueueChat {
            text,
            frame_time,
            range,
            spot,
        } => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return;
            }
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash(
                        "Create or open a video before queueing a message.".to_string(),
                    ),
                );
                return;
            };
            match queue_chat_message_live(service, rt, &pid, trimmed, frame_time, range, spot).await
            {
                Ok((flash, maybe_start)) => {
                    if let Some(start) = maybe_start {
                        bridge_state.note_agent_start(&pid, &start);
                    }
                    bridge_state.mark_storage_dirty();
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(queue, notify, LiveEvent::StatusFlash(flash));
                }
                Err(err) => {
                    push_event(queue, notify, LiveEvent::ErrorFlash(err));
                }
            }
        }

        UiCommand::SendQueuedChatNow { queued_id } => {
            let Some(pid) = service.current_project().read() else {
                return;
            };
            let thread = match service.chat().thread_for_project(service, &pid).await {
                Ok(Some(t)) => t,
                _ => return,
            };
            let was_running = thread.state.is_alive() || service.chat().is_running(&thread.id);
            let removed = match service
                .chat()
                .remove_queued(service, &thread.id, &queued_id)
            {
                Ok(Some(item)) => item,
                Ok(None) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    return;
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not send queued message: {err}")),
                    );
                    return;
                }
            };
            match send_chat_message_live(
                service,
                rt,
                &pid,
                &removed.text,
                removed.frame_time_secs(),
                removed.range_secs(),
                removed.spot,
                was_running,
            )
            .await
            {
                Ok((flash, start)) => {
                    bridge_state.note_agent_start(&pid, &start);
                    bridge_state.mark_storage_dirty();
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(queue, notify, LiveEvent::StatusFlash(flash));
                }
                Err(err) => {
                    push_event(queue, notify, LiveEvent::ErrorFlash(err));
                }
            }
        }

        UiCommand::RemoveQueuedChat { queued_id } => {
            let Some(pid) = service.current_project().read() else {
                return;
            };
            if let Ok(Some(thread)) = service.chat().thread_for_project(service, &pid).await {
                let _ = service
                    .chat()
                    .remove_queued(service, &thread.id, &queued_id);
            }
            emit_full_sync(service, bridge_state, queue, notify).await;
        }

        UiCommand::RetryAgent => {
            // Boxed: its awaits would otherwise grow every command's future.
            Box::pin(retry_agent(service, rt, bridge_state, queue, notify)).await;
        }

        UiCommand::RewindChat { message_id, scope } => {
            Box::pin(rewind_chat_live(
                service,
                bridge_state,
                queue,
                notify,
                &message_id,
                scope,
            ))
            .await;
        }

        UiCommand::ApprovePlan => {
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash("No open project to approve.".to_string()),
                );
                return;
            };
            let res = service
                .call(
                    ToolVerb::Notes,
                    json!({ "project": pid, "action": "approve_plan" }),
                    desktop_caller(Some(pid.clone())),
                )
                .await;
            emit_full_sync(service, bridge_state, queue, notify).await;
            match res {
                Ok(_) => push_event(
                    queue,
                    notify,
                    LiveEvent::StatusFlash("Plan approved. Agent can build now.".to_string()),
                ),
                Err(err) => push_event(queue, notify, LiveEvent::ErrorFlash(err.to_string())),
            }
        }

        UiCommand::StopAgent => {
            let mut stopped_any = false;
            if let Some(pid) = service.current_project().read()
                && let Ok(Some(thread)) = service.chat().thread_for_project(service, &pid).await
                && let Ok(cancelled) = service.chat().cancel_run(service, &thread.id)
            {
                stopped_any = cancelled;
            }
            emit_full_sync(service, bridge_state, queue, notify).await;
            let msg = if stopped_any {
                "Stopped the active agent turn.".to_string()
            } else {
                "No active agent turn is running.".to_string()
            };
            push_event(queue, notify, LiveEvent::StatusFlash(msg));
        }

        UiCommand::UndoLastEdit | UiCommand::RevertTurn { .. } => {
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash("No open project to undo.".to_string()),
                );
                return;
            };
            let mut input = json!({ "action": "undo", "project": pid });
            if let UiCommand::RevertTurn { turn_id } = &cmd {
                input["turn"] = json!(turn_id);
            }
            match service
                .call(ToolVerb::History, input, desktop_caller(Some(pid.clone())))
                .await
            {
                Ok(resp) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    let msg = resp
                        .text
                        .lines()
                        .next()
                        .unwrap_or("Reverted the last edit.")
                        .to_string();
                    push_event(queue, notify, LiveEvent::StatusFlash(msg));
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not undo: {err}")),
                    );
                }
            }
        }

        UiCommand::RedoLastEdit => {
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash("No open project to redo.".to_string()),
                );
                return;
            };
            match service
                .call(
                    ToolVerb::History,
                    json!({ "action": "redo", "project": pid }),
                    desktop_caller(Some(pid.clone())),
                )
                .await
            {
                Ok(resp) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    let msg = resp
                        .text
                        .lines()
                        .next()
                        .unwrap_or("Redid the last edit.")
                        .to_string();
                    push_event(queue, notify, LiveEvent::StatusFlash(msg));
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not redo: {err}")),
                    );
                }
            }
        }

        UiCommand::ToggleHold { held } => {
            let action = if held { "hold" } else { "unhold" };
            match service
                .call(
                    ToolVerb::Notes,
                    json!({ "action": action }),
                    desktop_caller(service.current_project().read()),
                )
                .await
            {
                Ok(_) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    let msg = if held {
                        "Agent edits paused.".to_string()
                    } else {
                        "Agent edits resumed.".to_string()
                    };
                    push_event(queue, notify, LiveEvent::StatusFlash(msg));
                    // What waited through the hold may go on now.
                    if !held && let Some(project_id) = service.current_project().read() {
                        release_beside(service, rt, project_id, queue, notify);
                    }
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not update hold state: {err}")),
                    );
                }
            }
        }

        UiCommand::HoldWithNote { note } => {
            match service
                .call(
                    ToolVerb::Notes,
                    json!({ "action": "hold", "note": note }),
                    desktop_caller(service.current_project().read()),
                )
                .await
            {
                Ok(_) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash(format!("On hold: {note}")),
                    );
                }
                Err(err) => push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash(format!("Could not update hold state: {err}")),
                ),
            }
        }

        UiCommand::NoteAction { action } => {
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash("No open project.".to_string()),
                );
                return;
            };
            match service
                .call(
                    ToolVerb::Notes,
                    action.input(&pid),
                    desktop_caller(Some(pid.clone())),
                )
                .await
            {
                Ok(_) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(queue, notify, LiveEvent::StatusFlash(action.done_words()));
                }
                Err(err) => push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash(format!("Could not save that: {err}")),
                ),
            }
        }

        UiCommand::MarkSound { id, used } => {
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash("No open project.".to_string()),
                );
                return;
            };
            let word = if used { "use" } else { "no" };
            let input =
                json!({ "topic": "inspire", "name": format!("{word} {id}"), "project": pid });
            match service
                .call(ToolVerb::Library, input, desktop_caller(Some(pid.clone())))
                .await
            {
                Ok(reply) if reply.ok => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(queue, notify, LiveEvent::StatusFlash(reply.text));
                }
                Ok(reply) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(queue, notify, LiveEvent::ErrorFlash(reply.text));
                }
                Err(err) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not save that: {err}")),
                    );
                }
            }
        }

        UiCommand::StartRender {
            format,
            quality,
            out,
        } => {
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash("Open a project before rendering.".to_string()),
                );
                return;
            };
            let fmt = normalize_render_format(&format);
            let qual = normalize_render_quality(&quality);
            let mut input = json!({
                "action": "start",
                "project": pid,
                "format": fmt,
                "quality": qual,
            });
            if let Some(out) = out {
                input["out"] = Value::String(out);
            }
            match service
                .call(ToolVerb::Render, input, desktop_caller(Some(pid.clone())))
                .await
            {
                Ok(resp) => {
                    if let Some(id) = resp.data.pointer("/job/id").and_then(Value::as_str) {
                        while bridge_state.asked_renders.len() >= MAX_ASKED_RENDERS {
                            bridge_state.asked_renders.pop_front();
                        }
                        bridge_state.asked_renders.push_back(id.to_string());
                    }
                    let path = resp.data.pointer("/job/outputPath");
                    push_event(
                        queue,
                        notify,
                        LiveEvent::RenderProgress(ActiveRender {
                            format_label: format!(
                                "{} {}",
                                qual_label(&qual),
                                fmt.to_ascii_uppercase()
                            ),
                            project_id: pid.clone(),
                            path: path.and_then(Value::as_str).unwrap_or("").to_string(),
                            takes_stage: true,
                            ..ActiveRender::default()
                        }),
                    );
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash(format!("Started {qual} {fmt} render.")),
                    );
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not start render: {err}")),
                    );
                }
            }
        }

        UiCommand::CancelRender => {
            let active_job_id = {
                let jobs = service.render_jobs().read().await;
                jobs.values().find_map(|j| {
                    let st = j.get("status").and_then(Value::as_str).unwrap_or("");
                    if matches!(st, "queued" | "running") {
                        j.get("id").and_then(Value::as_str).map(ToString::to_string)
                    } else {
                        None
                    }
                })
            };
            let Some(job_id) = active_job_id else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::StatusFlash("No active render job to cancel.".to_string()),
                );
                return;
            };
            match service
                .call(
                    ToolVerb::Render,
                    json!({ "action": "cancel", "id": job_id }),
                    desktop_caller(service.current_project().read()),
                )
                .await
            {
                Ok(_) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::RenderFinished {
                            path: None,
                            message: "Render canceled.".to_string(),
                        },
                    );
                    emit_full_sync(service, bridge_state, queue, notify).await;
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not cancel render: {err}")),
                    );
                }
            }
        }

        UiCommand::AnswerDecision {
            target,
            kind,
            choice_index,
            approved,
            always,
            note,
        } => {
            let answer = AnswerWork {
                target,
                kind,
                choice_index,
                approved,
                always,
                note,
            };
            // An allowed call can take minutes, and the window sends every setting it knows: so
            // it runs beside the bridge, and "Always allow" reaches the window while it runs.
            let back = bridge_state.cmd_tx.clone().and_then(|tx| tx.upgrade());
            if let (DecisionKind::Approval, Some(true), Some(back)) = (kind, approved, back) {
                let (service, rt) = (service.clone(), rt.clone());
                let (queue, notify) = (Arc::clone(queue), notify.clone());
                rt.clone().spawn(async move {
                    let flash = answer.run(&service, &rt, &queue, &notify).await;
                    // Brings the sync, and keeps the address of a share link that was allowed.
                    let _ = back.send(UiCommand::KeepShareLinks);
                    push_event(&queue, &notify, flash);
                });
                return;
            }
            let flash = answer.run(service, rt, queue, notify).await;
            keep_share_links(service, bridge_state);
            bridge_state.mark_storage_dirty();
            // After a refusal too: the window already left the question, so it shows what waits.
            emit_full_sync(service, bridge_state, queue, notify).await;
            push_event(queue, notify, flash);
        }

        UiCommand::KeepShareLinks => {
            keep_share_links(service, bridge_state);
            bridge_state.mark_storage_dirty();
            emit_full_sync(service, bridge_state, queue, notify).await;
        }

        UiCommand::SetApprovalMode { mode, project_id } => {
            // The mode is saved here; what waits goes on beside the bridge.
            let saved = set_approval_mode(service, mode, None).await;
            // After a failed save too: the window goes back to the mode that is saved.
            emit_full_sync(service, bridge_state, queue, notify).await;
            if let Err(why) = saved {
                let text = format!("Could not switch to {}: {why}", approval_mode_name(mode));
                push_event(queue, notify, LiveEvent::ErrorFlash(text));
                return;
            }
            if let Some(project_id) = project_id {
                release_beside(service, rt, project_id, queue, notify);
            }
        }

        UiCommand::MarkReaction {
            time_secs,
            kind,
            playing,
            scene_id,
        } => {
            if let Some(pid) = service.current_project().read() {
                let input = reaction_input(&pid, time_secs, kind, playing, scene_id.as_deref());
                if let Err(err) = service
                    .call(ToolVerb::Notes, input, desktop_caller(Some(pid)))
                    .await
                {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Mark not saved: {err}")),
                    );
                }
                emit_full_sync(service, bridge_state, queue, notify).await;
            }
        }

        // The person never sees the viewing log, so a batch needs no sync afterwards.
        UiCommand::LogViewing {
            project_id,
            entries,
        } => {
            let input = json!({
                "action": "reactions",
                "project": project_id,
                "quiet": true,
                "entries": entries,
            });
            if let Err(err) = service
                .call(ToolVerb::Notes, input, desktop_caller(Some(project_id)))
                .await
            {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash(format!("Viewing log not saved: {err}")),
                );
            }
        }

        UiCommand::StopRecording => {
            let stop = json!({ "step": "stop" });
            let flash = match service.recorder().step(service, &stop, None, true).await {
                Ok((data, _)) => match data.get("seconds").and_then(Value::as_f64) {
                    Some(secs) => LiveEvent::StatusFlash(format!(
                        "Recording saved ({}s). It is in your prompt.",
                        secs.round()
                    )),
                    None => LiveEvent::StatusFlash("Nothing was recording.".to_string()),
                },
                Err(err) => LiveEvent::ErrorFlash(format!("Could not stop the recording: {err}")),
            };
            emit_full_sync(service, bridge_state, queue, notify).await;
            push_event(queue, notify, flash);
        }

        UiCommand::ProbeRecorder => {
            let mut probe_err: Option<String> = None;
            let screen_permission = match service
                .recorder()
                .step(service, &json!({ "step": "permissions" }), None, true)
                .await
            {
                Ok((data, _)) => data.get("screen").and_then(Value::as_bool),
                Err(err) => {
                    probe_err = Some(err.to_string());
                    None
                }
            };
            let mut windows = Vec::new();
            let mut displays = Vec::new();
            if screen_permission != Some(false) && probe_err.is_none() {
                if let Ok((data, _)) = service
                    .recorder()
                    .step(service, &json!({ "step": "windows" }), None, true)
                    .await
                    && let Some(items) = data.get("windows").and_then(Value::as_array)
                {
                    for item in items {
                        let Some(id) = item.get("id").and_then(Value::as_u64).or_else(|| {
                            item.get("id")
                                .and_then(Value::as_f64)
                                .map(|v| v.round() as u64)
                        }) else {
                            continue;
                        };
                        let app = item
                            .get("app")
                            .and_then(Value::as_str)
                            .unwrap_or("Window")
                            .trim();
                        let win_title = item
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        let title = if win_title.is_empty() {
                            app.to_string()
                        } else {
                            format!("{app} - {win_title}")
                        };
                        let w = item.get("width").and_then(Value::as_f64).unwrap_or(0.0);
                        let h = item.get("height").and_then(Value::as_f64).unwrap_or(0.0);
                        let subtitle = if w > 0.0 && h > 0.0 {
                            format!("{}x{}", w.round() as u64, h.round() as u64)
                        } else {
                            String::new()
                        };
                        windows.push(crate::state::RecorderTargetOption {
                            id,
                            is_display: false,
                            title,
                            subtitle,
                            main: false,
                        });
                    }
                }
                if let Ok((data, _)) = service
                    .recorder()
                    .step(service, &json!({ "step": "displays" }), None, true)
                    .await
                    && let Some(items) = data.get("displays").and_then(Value::as_array)
                {
                    for item in items {
                        let Some(id) = item.get("id").and_then(Value::as_u64).or_else(|| {
                            item.get("id")
                                .and_then(Value::as_f64)
                                .map(|v| v.round() as u64)
                        }) else {
                            continue;
                        };
                        let main = item.get("main").and_then(Value::as_bool) == Some(true);
                        let w = item.get("width").and_then(Value::as_f64).unwrap_or(0.0);
                        let h = item.get("height").and_then(Value::as_f64).unwrap_or(0.0);
                        let title = if main {
                            format!("Display {id} (Main)")
                        } else {
                            format!("Display {id}")
                        };
                        let subtitle = if w > 0.0 && h > 0.0 {
                            format!("{}x{}", w.round() as u64, h.round() as u64)
                        } else {
                            String::new()
                        };
                        displays.push(crate::state::RecorderTargetOption {
                            id,
                            is_display: true,
                            title,
                            subtitle,
                            main,
                        });
                    }
                }
            }
            push_event(
                queue,
                notify,
                LiveEvent::RecorderProbe {
                    screen_permission,
                    windows,
                    displays,
                    error: probe_err,
                },
            );
            emit_full_sync(service, bridge_state, queue, notify).await;
        }

        UiCommand::StartRecording {
            target,
            audio,
            mic,
            name,
        } => {
            let pid = service.current_project().read();
            let mut opts = json!({
                "step": "start",
                "target": target,
                "audio": audio,
                "mic": mic,
            });
            if let Some(clean_name) = name.filter(|s| !s.trim().is_empty())
                && let Some(obj) = opts.as_object_mut()
            {
                obj.insert("name".to_string(), json!(clean_name.trim()));
            }
            let flash = match service.recorder().step(service, &opts, pid, true).await {
                Ok(_) => LiveEvent::StatusFlash("Recording started.".to_string()),
                Err(err) => LiveEvent::ErrorFlash(format!("Could not start recording: {err}")),
            };
            emit_full_sync(service, bridge_state, queue, notify).await;
            push_event(queue, notify, flash);
        }

        UiCommand::PauseResumeRecording { pause } => {
            let step = if pause { "pause" } else { "resume" };
            let flash = match service
                .recorder()
                .step(service, &json!({ "step": step }), None, true)
                .await
            {
                Ok(_) => LiveEvent::StatusFlash(
                    if pause {
                        "Recording paused."
                    } else {
                        "Recording resumed."
                    }
                    .to_string(),
                ),
                Err(err) => LiveEvent::ErrorFlash(format!("Could not {step} recording: {err}")),
            };
            emit_full_sync(service, bridge_state, queue, notify).await;
            push_event(queue, notify, flash);
        }

        UiCommand::MarkRecording { label } => {
            let clean = label.trim();
            if clean.is_empty() {
                return;
            }
            let flash = match service
                .recorder()
                .step(
                    service,
                    &json!({ "step": "mark", "label": clean }),
                    None,
                    true,
                )
                .await
            {
                Ok(_) => LiveEvent::StatusFlash(format!("Marked \"{clean}\".")),
                Err(err) => LiveEvent::ErrorFlash(format!("Could not add mark: {err}")),
            };
            emit_full_sync(service, bridge_state, queue, notify).await;
            push_event(queue, notify, flash);
        }

        UiCommand::DismissLastRecording => {
            service.recorder().clear_last_saved();
            emit_full_sync(service, bridge_state, queue, notify).await;
        }

        UiCommand::SwitchChatModel {
            provider,
            model,
            effort,
            reset_session,
            stop_active,
        } => {
            let Some(new_provider) = ProviderKind::parse(&provider) else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash(format!("Unknown agent app: {provider}.")),
                );
                return;
            };
            let app_key = new_provider.as_str().to_string();
            let mut next = service.dashboard_state().settings();
            next.agents.app = app_key.clone();
            match model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                Some(m) => {
                    next.agents.models.insert(app_key.clone(), m.to_string());
                }
                None => {
                    next.agents.models.remove(&app_key);
                }
            }
            match effort.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
                Some(e) => {
                    next.agents.efforts.insert(app_key.clone(), e.to_string());
                }
                None => {
                    next.agents.efforts.remove(&app_key);
                }
            }
            if let Err(err) = service.dashboard_state().replace_settings(next).await {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash(format!("Could not save model settings: {err}")),
                );
                return;
            }
            if let Some(pid) = service.current_project().read()
                && let Ok(Some(thread)) = service.chat().thread_for_project(service, &pid).await
            {
                if stop_active {
                    let _ = service.chat().cancel_run(service, &thread.id);
                }
                let model_word = model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .unwrap_or("Default");
                let effort_word = effort
                    .as_deref()
                    .map(str::trim)
                    .filter(|e| !e.is_empty())
                    .map(|e| format!(", {e}"))
                    .unwrap_or_default();
                let note = if reset_session || thread.app != new_provider {
                    format!(
                        "Switched to {} ({model_word}{effort_word}) in a fresh session.",
                        new_provider.label()
                    )
                } else {
                    format!(
                        "Switched to {} ({model_word}{effort_word}).",
                        new_provider.label()
                    )
                };
                if let Err(err) = service.chat().switch_thread_provider_or_session(
                    service,
                    &thread.id,
                    new_provider,
                    reset_session,
                    Some(&note),
                ) {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not switch chat model: {err}")),
                    );
                    return;
                }
            }
            emit_full_sync(service, bridge_state, queue, notify).await;
            push_event(
                queue,
                notify,
                LiveEvent::StatusFlash(format!("Switched to {}.", new_provider.label())),
            );
        }

        UiCommand::LaunchSwarm { goal, slots } => {
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash("Open a project before launching a swarm.".to_string()),
                );
                return;
            };
            match launch_swarm_on_project(service, rt, &pid, &goal, slots).await {
                Ok(count) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash(format!("Launched swarm with {count} agents.")),
                    );
                }
                Err(err) => {
                    push_event(queue, notify, LiveEvent::ErrorFlash(err));
                }
            }
        }

        UiCommand::SteerSwarm { worker_id, note } => {
            let Some(pid) = service.current_project().read() else {
                return;
            };
            let clean = note.trim();
            if clean.is_empty() {
                return;
            }
            let _ = service
                .call(
                    ToolVerb::Notes,
                    json!({
                        "action": "add",
                        "project": pid,
                        "text": format!("Swarm steer: {clean}"),
                    }),
                    desktop_caller(Some(pid.clone())),
                )
                .await;
            if let Some(wid) = worker_id {
                service.swarm().update_worker_status(
                    &pid,
                    &wid,
                    kino_agent::swarm::SwarmWorkerStatus::Running,
                    Some(clean),
                    None,
                    None,
                );
            }
            emit_full_sync(service, bridge_state, queue, notify).await;
            push_event(
                queue,
                notify,
                LiveEvent::StatusFlash("Sent steer note to swarm.".to_string()),
            );
        }

        UiCommand::StopSwarmWorker { worker_id } => {
            if let Some(pid) = service.current_project().read() {
                service.swarm().cancel_worker(&pid, &worker_id);
                emit_full_sync(service, bridge_state, queue, notify).await;
                push_event(
                    queue,
                    notify,
                    LiveEvent::StatusFlash("Stopped swarm worker.".to_string()),
                );
            }
        }

        UiCommand::StopAllSwarm => {
            if let Some(pid) = service.current_project().read() {
                let count = service.swarm().cancel_all(&pid);
                emit_full_sync(service, bridge_state, queue, notify).await;
                push_event(
                    queue,
                    notify,
                    LiveEvent::StatusFlash(format!("Stopped {count} swarm workers.")),
                );
            }
        }

        UiCommand::CreateShare { role, label } => {
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash(
                        "Open a project before creating a share link.".to_string(),
                    ),
                );
                return;
            };
            let access_role = match role.trim().to_ascii_lowercase().as_str() {
                "edit" => AccessRole::Edit,
                "comment" => AccessRole::Comment,
                _ => AccessRole::View,
            };
            let clean_label = if label.trim().is_empty() {
                format!("{} link", role_display_label(access_role))
            } else {
                label.trim().chars().take(100).collect()
            };
            match service
                .shares()
                .create(&pid, access_role, &clean_label)
                .await
            {
                Ok(created) => {
                    let origin = runtime_origin(&service.config().data_dir);
                    let url = format!("{origin}/s/{}", created.token);
                    bridge_state
                        .session_share_urls
                        .insert(created.grant.id.clone(), url.clone());
                    bridge_state.last_created_share_url = Some(url);
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash(format!(
                            "Created share link \"{}\".",
                            created.grant.label
                        )),
                    );
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not create share link: {err}")),
                    );
                }
            }
        }

        UiCommand::RevokeShare { share_id } => {
            let Some(pid) = service.current_project().read() else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash("No open project for share revocation.".to_string()),
                );
                return;
            };
            match service.shares().revoke(&pid, &share_id).await {
                Ok(_) => {
                    bridge_state.session_share_urls.remove(&share_id);
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash("Revoked share link.".to_string()),
                    );
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not revoke share link: {err}")),
                    );
                }
            }
        }

        UiCommand::SaveAppearance {
            theme_mode,
            stage_theme_id,
            dock_layout,
            scrim_pct,
        } => {
            let mut next = service.dashboard_state().settings();
            next.appearance.pinned_stage_id = stage_theme_id.clone();
            next.appearance.dock_layout = dock_layout_to_schema(dock_layout);
            next.appearance.scrim_opacity = u64::from(scrim_pct.min(70));
            bridge_state.active_stage_theme_id = Some(stage_theme_id.clone());

            let save_dashboard = service.dashboard_state().replace_settings(next).await;
            let pref = match theme_mode {
                ThemeMode::Dark => ThemePreference::Dark,
                ThemeMode::Light => ThemePreference::Light,
            };
            let save_theme = write_persisted_ui_prefs(
                &service.config().data_dir,
                theme_mode,
                pref,
                Some(&stage_theme_id),
                None,
            );

            match (save_dashboard, save_theme) {
                (Ok(_), Ok(())) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash("Saved appearance settings.".to_string()),
                    );
                }
                (Err(err), _) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not save settings: {err}")),
                    );
                }
                (_, Err(err)) => {
                    push_event(queue, notify, LiveEvent::ErrorFlash(err));
                }
            }
        }

        UiCommand::MarkWhatsNewSeen(id) => {
            if let Err(err) = save_whats_new_seen(&service.config().data_dir, &id) {
                push_event(queue, notify, LiveEvent::ErrorFlash(err));
            }
        }

        UiCommand::SavePanelSizes(sizes) => {
            if let Err(err) = save_panel_sizes(&service.config().data_dir, &sizes) {
                push_event(queue, notify, LiveEvent::ErrorFlash(err));
            }
        }

        UiCommand::SavePermissionsPrefs(perms) => {
            if let Err(err) = save_permissions_prefs(&service.config().data_dir, &perms) {
                push_event(queue, notify, LiveEvent::ErrorFlash(err));
            }
        }

        UiCommand::TimelineEdit(op) => {
            Box::pin(handle_timeline_edit(
                service,
                op,
                bridge_state,
                queue,
                notify,
            ))
            .await;
        }

        UiCommand::RefreshAgentModels => {
            let path = ModelCache::path_in(&service.config().data_dir);
            let mut cache = ModelCache::load(&path);
            push_event(queue, notify, LiveEvent::AgentModels(model_lists(&cache)));
            if service.config().no_outside || kino_platform::is_outside_blocked() {
                return;
            }
            let now = now_secs();
            // The login shell's wide PATH, so a Finder-opened app still finds the agent apps.
            let agent_env = service.ready_probe().effective_env().await;
            let stale: Vec<(ProviderKind, PathBuf, BinaryKey)> = ProviderKind::ALL
                .iter()
                .filter_map(|&kind| {
                    let program = find_provider_binary(kind, &agent_env)?;
                    let key = BinaryKey::of(&program)?;
                    cache
                        .needs_refresh(kind, &key, now)
                        .then_some((kind, program, key))
                })
                .collect();
            let asking = Arc::clone(&bridge_state.asking_models);
            if stale.is_empty() || asking.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            // An empty private folder, so no app picks up a project's own settings or hooks.
            let cwd = service.config().data_dir.join("agent").join("models-ask");
            // The same wide PATH the agent runs with, so node-based apps start from Finder too.
            let path_env: BTreeMap<String, String> = agent_env
                .get("PATH")
                .map(|p| BTreeMap::from([("PATH".to_string(), p.clone())]))
                .unwrap_or_default();
            let queue = Arc::clone(queue);
            let notify = notify.clone();
            rt.spawn(async move {
                // One app at a time, each at low priority (`ask_models`).
                for (kind, program, key) in stale {
                    let models = match ask_models(kind, &program, &cwd, &path_env).await {
                        Ok(models) => models,
                        // A failed ask keeps the last list and is tried again the next day.
                        Err(_) => cache.list(kind),
                    };
                    cache.put(kind, key, now_secs(), models);
                }
                let _ = cache.save(&path);
                asking.store(false, std::sync::atomic::Ordering::SeqCst);
                push_event(&queue, &notify, LiveEvent::AgentModels(model_lists(&cache)));
            });
        }

        UiCommand::SaveSettings { settings, rev } => {
            bridge_state.settings_rev = rev;
            let mut next = service.dashboard_state().settings();
            apply_ui_settings_to_schema(&settings, &mut next);
            bridge_state.active_stage_theme_id = Some(settings.stage_theme_id.clone());
            let save_dashboard = service.dashboard_state().replace_settings(next).await;
            let save_theme = write_persisted_ui_prefs(
                &service.config().data_dir,
                settings.theme_mode,
                settings.theme_preference,
                Some(&settings.stage_theme_id),
                Some(settings.auto_check_updates),
            );
            if let Some(updater) = &bridge_state.updater {
                updater.set_auto_check(settings.auto_check_updates);
            }
            match (save_dashboard, save_theme) {
                // No toast on success: the changed setting on screen is the confirmation.
                (Ok(_), Ok(())) => {
                    emit_full_sync(service, bridge_state, queue, notify).await;
                }
                (Err(err), _) => {
                    // The window goes back to the settings that are saved.
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not save settings: {err}")),
                    );
                }
                (_, Err(err)) => {
                    push_event(queue, notify, LiveEvent::ErrorFlash(err));
                }
            }
        }

        UiCommand::InstallStageThemeFolder { path } => {
            match install_stage_theme_from_folder(&service.config().data_dir, Path::new(&path)) {
                Ok(pack_name) => {
                    crate::new_video::clear_stage_theme_asset_cache();
                    bridge_state.mark_storage_dirty();
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash(format!(
                            "Installed background pack \"{pack_name}\"."
                        )),
                    );
                }
                Err(err) => {
                    push_event(queue, notify, LiveEvent::ErrorFlash(err));
                }
            }
        }

        UiCommand::UninstallStageTheme { id } => {
            let dir = service.config().data_dir.join("stage-themes").join(&id);
            if !kino_schema::is_valid_stage_id(&id) {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash("Invalid background pack id.".to_string()),
                );
                return;
            }
            if dir.exists() {
                match fs::remove_dir_all(&dir) {
                    Ok(()) => {
                        crate::new_video::clear_stage_theme_asset_cache();
                        if bridge_state.active_stage_theme_id.as_deref() == Some(id.as_str()) {
                            bridge_state.active_stage_theme_id = Some("rain-glass".to_string());
                        }
                        bridge_state.mark_storage_dirty();
                        emit_full_sync(service, bridge_state, queue, notify).await;
                        push_event(
                            queue,
                            notify,
                            LiveEvent::StatusFlash(format!("Removed background pack \"{id}\".")),
                        );
                    }
                    Err(err) => {
                        push_event(
                            queue,
                            notify,
                            LiveEvent::ErrorFlash(format!(
                                "Could not remove background pack: {err}"
                            )),
                        );
                    }
                }
            } else {
                push_event(
                    queue,
                    notify,
                    LiveEvent::StatusFlash(format!("Background pack \"{id}\" is not installed.")),
                );
            }
        }

        UiCommand::InstallCuratedStageTheme { id, repo, path } => {
            if service.config().no_outside || kino_platform::is_outside_blocked() {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash(
                        "Offline mode is active; install a local folder instead.".to_string(),
                    ),
                );
                return;
            }
            match install_curated_stage_pack(&service.config().data_dir, &id, &repo, &path).await {
                Ok(name) => {
                    crate::new_video::clear_stage_theme_asset_cache();
                    bridge_state.mark_storage_dirty();
                    emit_full_sync(service, bridge_state, queue, notify).await;
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash(format!("Installed background pack \"{name}\".")),
                    );
                }
                Err(err) => {
                    push_event(queue, notify, LiveEvent::ErrorFlash(err));
                }
            }
        }

        UiCommand::ClearCacheTarget { target } => {
            let (total_files, total_bytes) =
                clear_cache_target(&service.config().data_dir, &target);
            bridge_state.mark_storage_dirty();
            emit_full_sync(service, bridge_state, queue, notify).await;
            let msg = if total_files == 0 {
                format!("{target} cache is already empty.")
            } else {
                format!(
                    "Cleared {} file(s) ({}) from {target} cache.",
                    total_files,
                    format_bytes(total_bytes)
                )
            };
            push_event(queue, notify, LiveEvent::StatusFlash(msg));
        }

        UiCommand::RevealInFinder { path } => {
            let resolved = resolve_user_path(&path, &service.config().data_dir);
            if service.config().no_outside || kino_platform::is_outside_blocked() {
                push_event(
                    queue,
                    notify,
                    LiveEvent::StatusFlash(format!("Path: {}", resolved.display())),
                );
                return;
            }
            match kino_platform::reveal_in_finder(&resolved) {
                Ok(()) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::StatusFlash(format!(
                            "Revealed {} in Finder.",
                            resolved.display()
                        )),
                    );
                }
                Err(err) => {
                    push_event(
                        queue,
                        notify,
                        LiveEvent::ErrorFlash(format!("Could not reveal in Finder: {err}")),
                    );
                }
            }
        }

        UiCommand::ClearCaches => {
            let pruner = CachePruner::new(&service.config().data_dir);
            let now_ms = now_epoch_ms();
            let mut total_files = 0usize;
            let mut total_bytes = 0u64;

            for report in [
                pruner
                    .prune_flow(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner
                    .prune_check_proxy(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner
                    .prune_look(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner.prune_posters(Some(0), now_ms).unwrap_or_default(),
                pruner
                    .prune_shot_pictures(Some(0), now_ms)
                    .unwrap_or_default(),
                pruner.prune_renders(&DraftRenderPruneOptions {
                    limit_bytes: 0,
                    ..DraftRenderPruneOptions::default()
                }),
            ] {
                total_files = total_files.saturating_add(report.count);
                total_bytes = total_bytes.saturating_add(report.bytes);
            }

            // Also clear segment cache files if present.
            let seg_dir = service.config().data_dir.join("cache").join("segments");
            if let Ok(entries) = fs::read_dir(&seg_dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if let Ok(meta) = fs::metadata(&p)
                        && meta.is_file()
                        && fs::remove_file(&p).is_ok()
                    {
                        total_files += 1;
                        total_bytes = total_bytes.saturating_add(meta.len());
                    }
                }
            }

            bridge_state.mark_storage_dirty();
            emit_full_sync(service, bridge_state, queue, notify).await;
            let msg = if total_files == 0 {
                "Caches are already empty.".to_string()
            } else {
                format!(
                    "Cleared {} cached file(s) ({}).",
                    total_files,
                    format_bytes(total_bytes)
                )
            };
            push_event(queue, notify, LiveEvent::StatusFlash(msg));
        }

        // The three update commands run beside the command queue, so a slow network never
        // holds up a click. The updater reports each step as `LiveEvent::UpdateChanged`.
        UiCommand::CheckForUpdates => {
            let Some(updater) = bridge_state.updater.clone() else {
                return;
            };
            let queue = Arc::clone(queue);
            let notify = notify.clone();
            rt.spawn(async move {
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

        UiCommand::DownloadUpdate => {
            let Some(updater) = bridge_state.updater.clone() else {
                return;
            };
            let queue = Arc::clone(queue);
            let notify = notify.clone();
            rt.spawn(async move {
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

        UiCommand::RestartToUpdate => {
            let Some(updater) = bridge_state.updater.clone() else {
                return;
            };
            let event = match updater.install_and_restart() {
                Ok(()) => LiveEvent::QuitForUpdate,
                Err(err) => LiveEvent::ErrorFlash(update_error_text(err)),
            };
            push_event(queue, notify, event);
        }

        UiCommand::ReadConnections => {
            if let Some(links) = bridge_state.links.clone() {
                rt.spawn(links.run(ConnectionJob::Read));
            }
        }

        UiCommand::ConnectAgent(client) => {
            if let Some(links) = bridge_state.links.clone() {
                rt.spawn(links.run(ConnectionJob::Connect(client)));
            }
        }

        UiCommand::InstallCommand => {
            if let Some(links) = bridge_state.links.clone() {
                rt.spawn(links.run(ConnectionJob::InstallCommand));
            }
        }

        UiCommand::RefreshAll => {
            bridge_state.mark_storage_dirty();
            emit_full_sync(service, bridge_state, queue, notify).await;
        }
    }
}

/// Starts the agent app again on the open video's last note, after it was not found.
async fn retry_agent(
    service: &AgentService,
    rt: &tokio::runtime::Handle,
    bridge_state: &mut BridgeRuntimeState,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
) {
    let Some(pid) = service.current_project().read() else {
        return;
    };
    let thread = service
        .chat()
        .thread_for_project(service, &pid)
        .await
        .ok()
        .flatten();
    let last_note = thread.as_ref().and_then(|t| {
        t.messages
            .iter()
            .rev()
            .find(|m| m.role == ChatRole::User)
            .map(|m| m.text.clone())
    });
    let (Some(thread), Some(note)) = (thread, last_note) else {
        bridge_state.agent_missing.remove(&pid);
        emit_full_sync(service, bridge_state, queue, notify).await;
        return;
    };
    match Box::pin(start_agent_run(service, rt, &thread, &note)).await {
        Ok(start) => {
            bridge_state.note_agent_start(&pid, &start);
            emit_full_sync(service, bridge_state, queue, notify).await;
            let flash = match start {
                AgentStart::Started(label) => format!("Sent to {label}."),
                AgentStart::Missing(label) => format!("{label} is still not found."),
                AgentStart::Off => "External agents are off.".to_string(),
            };
            push_event(queue, notify, LiveEvent::StatusFlash(flash));
        }
        Err(err) => push_event(queue, notify, LiveEvent::ErrorFlash(err)),
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_chat_message_live(
    service: &AgentService,
    rt: &tokio::runtime::Handle,
    project_id: &str,
    text: &str,
    frame_time: Option<f64>,
    range: Option<(f64, f64)>,
    spot: Option<(i64, i64)>,
    steer: bool,
) -> Result<(String, AgentStart), String> {
    // A pointed range starts where the note's time is.
    let frame_time = range.map(|(start, _)| start).or(frame_time);
    // A spot clicked on the frame: the note points at that 1x1 area of the scene.
    let area = spot.map(|(x, y)| json!({ "x": x, "y": y, "width": 1, "height": 1 }));
    // 1. If pinned to a frame timestamp, persist as a real frame-pinned note + store comment.
    let mut note_id: Option<String> = None;
    if let Some(t) = frame_time {
        let mut note = json!({
            "action": "add",
            "project": project_id,
            "text": text,
            "time": t,
            "author": "You",
            "comment": true,
        });
        if let Some((start, end)) = range {
            note["range"] = json!([start, end]);
        }
        if let (Some(area), Some((x, y))) = (&area, spot) {
            note["area"] = area.clone();
            note["point"] = json!({ "x": x, "y": y });
        }
        let added = service
            .call(
                ToolVerb::Notes,
                note,
                desktop_caller(Some(project_id.to_string())),
            )
            .await
            .map_err(|e| format!("Could not save frame note: {e}"))?;
        note_id = added
            .data
            .get("note")
            .and_then(|n| n.get("id"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
    }

    // 2. Ensure a persisted ChatThread exists for this project.
    let settings = service.dashboard_state().settings();
    let provider = ProviderKind::parse(&settings.agents.app).unwrap_or(ProviderKind::ClaudeCode);
    let mut thread = match service.chat().thread_for_project(service, project_id).await {
        Ok(Some(existing)) => existing,
        Ok(None) => service
            .chat()
            .create_thread(service, provider, Some(project_id))
            .await
            .map_err(|e| format!("Could not create chat thread: {e}"))?,
        Err(err) => return Err(format!("Could not load chat thread: {err}")),
    };

    let display_text = match (range, frame_time) {
        (Some((start, end)), _) => format!("[from {start:.1} to {end:.1} s] {text}"),
        (None, Some(t)) => format!("[{}] {}", format_moment(t), text),
        (None, None) => text.to_string(),
    };

    // Steering hands the note to the working agent, which keeps its place. An app that cannot
    // listen mid-turn is stopped, and its chat starts again with the note.
    let heard = steer && service.chat().tell_running_agent(&thread.id, &display_text);
    let mut stopped = false;
    if steer && !heard {
        stopped = matches!(service.chat().cancel_run(service, &thread.id), Ok(true));
        if let Ok(Some(fresh)) = service.chat().load_thread(&thread.id) {
            thread = fresh;
        }
    }

    let project_rev = service
        .store()
        .get_project_readonly(project_id)
        .await
        .ok()
        .flatten()
        .map(|entry| entry.revision);
    service
        .chat()
        .append_user_message_at_rev(service, &thread.id, &display_text, project_rev)
        .map_err(|e| format!("Could not save chat message: {e}"))?;

    // 3. Enqueue an inbox message so any connected external MCP/CLI agent sees it immediately.
    let inbox_text = match spot {
        Some((x, y)) => format!("{display_text} (pinned at {x},{y} on the frame)"),
        None => display_text.clone(),
    };
    let _ = service
        .agent_state()
        .update(project_id, |st| {
            kino_agent::nobody::person_is_here(st);
            let id = format!("M{}", st.inbox.len() + 1);
            // noteId lets the agent's next call mark the note as being worked on.
            let mut entry = json!({
                "id": id,
                "from": "You",
                "text": inbox_text,
                "time": frame_time,
                "range": range.map(|(start, end)| json!([start, end])),
                "area": area,
                "noteId": note_id,
            });
            if steer {
                entry["steer"] = json!(true);
            }
            st.inbox.push(entry);
        })
        .await;

    if heard {
        let label = thread.routing.target_provider.unwrap_or(provider).label();
        let flash = format!("{label} has your note and keeps working.");
        return Ok((flash, AgentStart::Started(label.to_string())));
    }

    // 4. Start the agent app's turn on this note, when it can run here.
    let prompt = if stopped {
        restart_note(&display_text)
    } else {
        display_text
    };
    let start = start_agent_run(service, rt, &thread, &prompt).await?;
    let flash = match (&start, frame_time, steer) {
        (AgentStart::Started(label), _, true) => format!("Steering {label} now."),
        (AgentStart::Started(label), _, false) => format!("Sent to {label}."),
        (AgentStart::Missing(label), _, _) => format!("{label} is not set up on this Mac."),
        (AgentStart::Off, _, true) => "Steer note saved for Agent.".to_string(),
        (AgentStart::Off, Some(t), false) => format!("Pinned note at {}.", format_moment(t)),
        (AgentStart::Off, None, false) => "Message saved for Agent.".to_string(),
    };
    Ok((flash, start))
}

/// Queue a prompt to run automatically once the active agent turn finishes. If the agent already
/// became idle before the command arrived, sends it right away so nothing gets stranded.
async fn queue_chat_message_live(
    service: &AgentService,
    rt: &tokio::runtime::Handle,
    project_id: &str,
    text: &str,
    frame_time: Option<f64>,
    range: Option<(f64, f64)>,
    spot: Option<(i64, i64)>,
) -> Result<(String, Option<AgentStart>), String> {
    let settings = service.dashboard_state().settings();
    let provider = ProviderKind::parse(&settings.agents.app).unwrap_or(ProviderKind::ClaudeCode);
    let thread = match service.chat().thread_for_project(service, project_id).await {
        Ok(Some(existing)) => existing,
        Ok(None) => service
            .chat()
            .create_thread(service, provider, Some(project_id))
            .await
            .map_err(|e| format!("Could not create chat thread: {e}"))?,
        Err(err) => return Err(format!("Could not load chat thread: {err}")),
    };
    let crew_working = service.crew().snapshot().live.iter().any(|p| {
        p.name != "Desktop"
            && p.project_id.as_deref() == Some(project_id)
            && (p.running > 0 || p.phase == "working")
    });
    let agent_busy =
        thread.state.is_alive() || service.chat().is_running(&thread.id) || crew_working;
    if !agent_busy {
        let (flash, start) = send_chat_message_live(
            service, rt, project_id, text, frame_time, range, spot, false,
        )
        .await?;
        return Ok((flash, Some(start)));
    }
    service
        .chat()
        .enqueue_message(service, &thread.id, text, frame_time, range, spot)
        .map_err(|e| format!("Could not queue message: {e}"))?;
    Ok(("Queued for after this turn.".to_string(), None))
}

/// What happened to the agent app when a note was sent.
#[derive(Clone, Debug, PartialEq, Eq)]
enum AgentStart {
    /// A turn runs in the agent app (its name).
    Started(String),
    /// The agent app (its name) was not found on this Mac, so nothing works on the note yet.
    Missing(String),
    /// Outside agents are switched off: an agent connected to kino reads the note itself.
    Off,
}

/// Starts a background turn of the chosen agent app on `prompt`, streaming into `ChatManager`.
/// The app is looked up across the login shell's PATH and common tool folders, because an app
/// opened from Finder gets only `/usr/bin:/bin:/usr/sbin:/sbin`.
fn start_agent_run<'a>(
    service: &'a AgentService,
    rt: &'a tokio::runtime::Handle,
    thread: &'a kino_agent::chat::ChatThread,
    prompt: &'a str,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<AgentStart, String>> + Send + 'a>> {
    Box::pin(async move {
        if service.config().no_outside || kino_platform::is_outside_blocked() {
            return Ok(AgentStart::Off);
        }
        let settings = service.dashboard_state().settings();
        let provider =
            ProviderKind::parse(&settings.agents.app).unwrap_or(ProviderKind::ClaudeCode);
        let target_provider = thread.routing.target_provider.unwrap_or(provider);
        let agent_env = service.ready_probe().effective_env().await;
        let Some(program) = find_provider_binary(target_provider, &agent_env) else {
            return Ok(AgentStart::Missing(target_provider.label().to_string()));
        };
        let (run_id, cancel_rx) = service
            .chat()
            .start_run_tracked(service, &thread.id)
            .map_err(|e| format!("Could not start agent turn: {e}"))?;
        let mut notes = service
            .chat()
            .open_notes(&thread.id, run_id, target_provider);

        let chat_dir = service
            .config()
            .data_dir
            .join("agent")
            .join("chat")
            .join(&thread.id);
        let work_dir = chat_dir.join("work");
        let kino_bin = std::env::current_exe()
            .ok()
            .and_then(|p| p.to_str().map(ToString::to_string))
            .unwrap_or_else(|| "kino".to_string());
        let app_key = target_provider.as_str();
        let model_cache = ModelCache::load(&ModelCache::path_in(&service.config().data_dir));
        let saved_model = settings.agents.models.get(app_key).map(String::as_str);
        let launch = model_cache.launch(
            target_provider,
            saved_model,
            settings.agents.efforts.get(app_key).map(String::as_str),
        );
        let watches_video =
            model_cache.watches_video(target_provider, launch.model.as_deref(), saved_model);

        let config = ProviderConfig {
            kind: target_provider,
            program,
            cwd: work_dir,
            folder: chat_dir,
            mcp: McpServerSpec {
                command: kino_bin,
                args: agent_mcp_args(&service.config().data_dir, agent_env.get("HOME")),
                env: std::collections::BTreeMap::new(),
            },
            session: thread.session.clone(),
            // The chosen model and effort while the app still lists them; otherwise its own.
            model: launch.model,
            effort: launch.effort,
            tools: match settings.agents.tools {
                kino_schema::AgentTools::Read => ProviderToolsMode::Read,
                kino_schema::AgentTools::Kino => ProviderToolsMode::KinoOnly,
            },
            stream: true,
            watches_video,
            env_overrides: agent_process_env(&service.config().data_dir, &agent_env),
        };

        let svc_bg = service.clone();
        let rt_bg = rt.clone();
        let thread_id = thread.id.clone();
        let project_id = thread.project_id.clone();
        let prompt_owned = prompt.to_string();
        rt.spawn(async move {
            let mut ended_cleanly = false;
            let outcome = run_provider_turn(
                &config,
                &prompt_owned,
                |ev| {
                    let is_ok_end = matches!(ev, ChatStreamEvent::End { ok: true, .. });
                    if let Ok(applied) = svc_bg
                        .chat()
                        .apply_provider_event_for_run(&svc_bg, &thread_id, run_id, &ev)
                        && applied
                        && is_ok_end
                    {
                        ended_cleanly = true;
                    }
                },
                cancel_rx,
                &mut notes,
            )
            .await;
            match outcome {
                Ok(result) => {
                    // Guard against providers that exit cleanly without emitting an End event.
                    if result.ok
                        && !result.cancelled
                        && !ended_cleanly
                        && svc_bg.chat().is_active_run(&thread_id, run_id)
                        && let Ok(Some(_)) = svc_bg.chat().finish_run_for_run(
                            &svc_bg,
                            &thread_id,
                            run_id,
                            true,
                            (!result.text.is_empty()).then_some(result.text.as_str()),
                            None,
                        )
                    {
                        ended_cleanly = true;
                    }
                    if result.cancelled {
                        ended_cleanly = false;
                    }
                }
                Err(err) => {
                    ended_cleanly = false;
                    let _ = svc_bg.chat().finish_run_for_run(
                        &svc_bg,
                        &thread_id,
                        run_id,
                        false,
                        None,
                        Some(&err.to_string()),
                    );
                }
            }
            // A note that arrived just as the turn ended was not read: it gets the next turn.
            notes.close();
            let mut missed = Vec::new();
            while let Ok(text) = notes.try_recv() {
                missed.push(text);
            }
            if ended_cleanly
                && !missed.is_empty()
                && !svc_bg.chat().is_running(&thread_id)
                && let Ok(Some(thread)) = svc_bg.chat().load_thread(&thread_id)
            {
                let _ = start_agent_run(&svc_bg, &rt_bg, &thread, &missed.join("\n\n")).await;
                return;
            }
            // Auto-drain the next queued prompt only after a clean, uncancelled completion.
            if ended_cleanly
                && let Some(pid) = project_id
                && !svc_bg.chat().is_running(&thread_id)
                && matches!(
                    svc_bg.chat().load_thread(&thread_id),
                    Ok(Some(ref t)) if t.state == ChatRunState::Ended
                )
                && let Ok(Some(next)) = svc_bg.chat().take_next_queued(&svc_bg, &thread_id)
            {
                let _ = send_chat_message_live(
                    &svc_bg,
                    &rt_bg,
                    &pid,
                    &next.text,
                    next.frame_time_secs(),
                    next.range_secs(),
                    next.spot,
                    false,
                )
                .await;
            }
        });
        Ok(AgentStart::Started(target_provider.label().to_string()))
    })
}

/// Removes a leading frame timestamp or range tag added when a note was pinned.
fn strip_frame_tag(text: &str) -> String {
    if let Some(rest) = text.strip_prefix("[from ")
        && let Some((_, tail)) = rest.split_once(" s] ")
    {
        return tail.to_string();
    }
    if let Some(rest) = text.strip_prefix('[')
        && let Some((tag, tail)) = rest.split_once("] ")
        && !tag.is_empty()
        && tag
            .chars()
            .all(|c| c.is_ascii_digit() || c == ':' || c == '.')
    {
        return tail.to_string();
    }
    text.to_string()
}

async fn rewind_chat_live(
    service: &AgentService,
    bridge_state: &mut BridgeRuntimeState,
    queue: &Arc<Mutex<VecDeque<LiveEvent>>>,
    notify: &broadcast::Sender<()>,
    message_id: &str,
    scope: crate::state::RewindScope,
) {
    use crate::state::RewindScope;

    let Some(pid) = service.current_project().read() else {
        push_event(
            queue,
            notify,
            LiveEvent::ErrorFlash("No open project to rewind.".to_string()),
        );
        return;
    };
    let thread = match service.chat().thread_for_project(service, &pid).await {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            push_event(
                queue,
                notify,
                LiveEvent::ErrorFlash("No chat history to rewind.".to_string()),
            );
            return;
        }
        Err(err) => {
            push_event(
                queue,
                notify,
                LiveEvent::ErrorFlash(format!("Could not load chat history: {err}")),
            );
            return;
        }
    };
    let Some(target_msg) = thread.messages.iter().find(|m| m.id == message_id).cloned() else {
        push_event(
            queue,
            notify,
            LiveEvent::ErrorFlash("That note is no longer in this chat.".to_string()),
        );
        return;
    };
    if target_msg.role != ChatRole::User {
        push_event(
            queue,
            notify,
            LiveEvent::ErrorFlash("Can only rewind to one of your own notes.".to_string()),
        );
        return;
    }

    let _ = service.chat().cancel_run(service, &thread.id);

    let restore_video = matches!(scope, RewindScope::VideoAndChat | RewindScope::VideoOnly);
    let rewind_chat = matches!(scope, RewindScope::VideoAndChat | RewindScope::ChatOnly);

    if restore_video {
        let Some(target_rev) = target_msg.project_rev else {
            push_event(
                queue,
                notify,
                LiveEvent::ErrorFlash(
                    "No video snapshot is saved for that older note.".to_string(),
                ),
            );
            return;
        };
        let current_rev = service
            .store()
            .get_project_readonly(&pid)
            .await
            .ok()
            .flatten()
            .map(|e| e.revision);
        if current_rev != Some(target_rev)
            && let Err(err) = service
                .call(
                    ToolVerb::History,
                    json!({ "action": "restore", "project": pid, "rev": target_rev }),
                    desktop_caller(Some(pid.clone())),
                )
                .await
        {
            push_event(
                queue,
                notify,
                LiveEvent::ErrorFlash(format!("Could not restore video: {err}")),
            );
            return;
        }
    }

    let mut draft_to_restore: Option<String> = None;
    if rewind_chat {
        match service
            .chat()
            .rewind_to_message(service, &thread.id, message_id)
        {
            Ok(removed) => {
                draft_to_restore = Some(strip_frame_tag(&removed.text));
                let _ = service
                    .agent_state()
                    .update(&pid, |st| st.inbox.clear())
                    .await;
            }
            Err(err) => {
                push_event(
                    queue,
                    notify,
                    LiveEvent::ErrorFlash(format!("Could not rewind chat: {err}")),
                );
                return;
            }
        }
    }

    emit_full_sync(service, bridge_state, queue, notify).await;
    if let Some(draft) = draft_to_restore {
        push_event(queue, notify, LiveEvent::RestoreDraft(draft));
    }
    let flash = match scope {
        RewindScope::VideoAndChat => "Rewound video and chat.",
        RewindScope::VideoOnly => "Restored video to that point.",
        RewindScope::ChatOnly => "Rewound chat.",
    };
    push_event(queue, notify, LiveEvent::StatusFlash(flash.to_string()));
}

/// Keeps the address of each share link the person allowed for an agent (told once, in memory).
fn keep_share_links(service: &AgentService, bridge_state: &mut BridgeRuntimeState) {
    for entry in service.dashboard_state().approvals(None) {
        if entry.kind == "share-link"
            && let Some(link) = service.dashboard_state().take_share_link(&entry.id)
            && let Some(grant) = link
                .url
                .rsplit("/s/")
                .next()
                .and_then(|token| token.split('.').next())
        {
            bridge_state
                .session_share_urls
                .insert(grant.to_string(), link.url.clone());
            bridge_state.last_created_share_url = Some(link.url.clone());
        }
    }
}

/// One answer of the person, as `UiCommand::AnswerDecision` brings it.
struct AnswerWork {
    target: DecisionTarget,
    kind: DecisionKind,
    choice_index: Option<usize>,
    approved: Option<bool>,
    always: bool,
    note: Option<String>,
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
enum AnswerError {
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
async fn answer_decision_live(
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
    let caller = || desktop_caller(Some(pid.to_string()));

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
                let note_opt = (!note_str.is_empty()).then_some(note_str.as_str());
                // The project as it is now, as the agent's answer reads it: a waiting round that
                // no longer stands settles first, and a board answer freezes the board it showed.
                let entry = service
                    .store()
                    .get_project_readonly(pid)
                    .await
                    .map_err(|e| failed("Read project", &e))?;
                let doc = entry.as_ref().map(|entry| entry.document.as_ref());
                let work = doc.map(kino_agent::stops::work_print);
                let on = AnsweredOn {
                    doc,
                    rev: entry.as_ref().map_or(0, |entry| entry.revision),
                    work: work.as_deref(),
                };
                let settings = service.dashboard_state().settings();
                service
                    .agent_state()
                    .update(pid, |draft| {
                        dashboard_answer(draft, &settings, &on, &target.item_id, decision, note_opt)
                    })
                    .await
                    .map_err(|e| failed("Save stop answer", &e))?
                    .map_err(AnswerError::Failed)?;
                service.emit_event(json!({
                    "type": "stop_answered",
                    "projectId": pid,
                    "id": target.item_id,
                    "approved": yes,
                }));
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
            service
                .call(ToolVerb::Notes, decide(&target.item_id, yes), caller())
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
            service
                .call(ToolVerb::Notes, answer, caller())
                .await
                .map_err(|e| failed("Answer approval", &e))?;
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
            service
                .call(ToolVerb::Notes, input, caller())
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
            service
                .call(
                    ToolVerb::Notes,
                    json!({
                        "action": "judge",
                        "project": pid,
                        "winner": winner,
                        "note": note_str,
                    }),
                    caller(),
                )
                .await
                .map_err(|e| failed("Record comparison verdict", &e))?;
            Ok(done.to_string())
        }
    }
}

/// The newest stop an agent opened with `notes {action:"stop"}` that nobody answered yet.
fn open_notes_stop(state: &AgentState) -> Option<&Value> {
    state
        .stops
        .iter()
        .rev()
        .find(|s| s.get("status").and_then(Value::as_str) == Some("open"))
}

async fn build_workspace_snapshot_inner(
    service: &AgentService,
    bridge_state: &mut BridgeRuntimeState,
) -> (WorkspaceSyncPayload, Option<Document>) {
    let data_dir = &service.config().data_dir;
    let dash_settings = service.dashboard_state().settings();
    let hold_state = service.dashboard_state().hold();
    let persisted_theme_mode = read_persisted_theme_mode(data_dir);
    let persisted_theme_preference = read_persisted_theme_preference(data_dir);

    let active_summaries = service.store().list_projects().await.unwrap_or_default();
    let trashed_summaries = service
        .store()
        .list_trashed_projects()
        .await
        .unwrap_or_default();
    // Folder names, so the Projects screen groups videos the way agents filed them.
    let folders = service.store().list_folders().await.unwrap_or_default();
    let folder_name = |id: &Option<String>| -> Option<String> {
        let id = id.as_deref()?;
        folders.iter().find(|f| f.id == id).map(|f| f.name.clone())
    };

    let mut projects: Vec<ProjectMeta> =
        Vec::with_capacity(active_summaries.len() + trashed_summaries.len());
    for (idx, summary) in active_summaries.iter().enumerate() {
        let mut meta = ProjectMeta {
            id: summary.id.clone(),
            title: summary.name.clone(),
            width: 1920,
            height: 1080,
            fps: 30,
            duration_secs: 1.0,
            rev: summary.revision,
            updated_label: friendly_updated_label(&summary.updated_at, now_epoch_ms() / 1000),
            aspect_label: "16:9 1080p".to_string(),
            trashed: false,
            folder: folder_name(&summary.folder_id),
        };
        if let Some(cached) = bridge_state.get_cached_project_dims(&summary.id, summary.revision) {
            meta.width = cached.width;
            meta.height = cached.height;
            meta.fps = cached.fps;
            meta.duration_secs = cached.duration_secs;
            meta.aspect_label = cached.aspect_label.clone();
        } else if idx < 24
            && let Ok(Some(stored)) = service.store().get_project(&summary.id).await
        {
            let doc_meta = project_meta_from_document(&stored.document, stored.revision);
            meta.width = doc_meta.width;
            meta.height = doc_meta.height;
            meta.fps = doc_meta.fps;
            meta.duration_secs = doc_meta.duration_secs;
            meta.aspect_label = doc_meta.aspect_label.clone();
            bridge_state.insert_cached_project_dims(
                summary.id.clone(),
                CachedProjectDimensions {
                    rev: stored.revision,
                    width: doc_meta.width,
                    height: doc_meta.height,
                    fps: doc_meta.fps,
                    duration_secs: doc_meta.duration_secs,
                    aspect_label: doc_meta.aspect_label,
                },
            );
        }
        projects.push(meta);
    }
    for summary in &trashed_summaries {
        projects.push(ProjectMeta {
            id: summary.id.clone(),
            title: summary.name.clone(),
            width: 1920,
            height: 1080,
            fps: 30,
            duration_secs: 1.0,
            rev: summary.revision,
            updated_label: friendly_updated_label(&summary.updated_at, now_epoch_ms() / 1000),
            aspect_label: "16:9 1080p".to_string(),
            trashed: true,
            folder: folder_name(&summary.folder_id),
        });
    }

    // Resolve the currently open active project (never auto-opening a trashed project).
    let current_id = service
        .current_project()
        .read()
        .filter(|id| active_summaries.iter().any(|p| p.id == *id))
        .or_else(|| active_summaries.first().map(|p| p.id.clone()));
    // The agent app the open video's last note did not find (shown until a turn starts).
    let missing_agent = current_id
        .as_ref()
        .and_then(|pid| bridge_state.agent_missing.get(pid).cloned());

    let mut active_doc: Option<Document> = None;
    let mut active_chat_provider_sync: Option<String> = None;
    let mut active_chat_has_session_sync = false;
    let mut active_chat_message_count_sync = 0usize;
    let mut swarm_session_sync: Option<kino_agent::swarm::SwarmSession> = None;
    let mut active_project: Option<ProjectMeta> = None;
    let mut layers = Vec::new();
    let mut spoken: Vec<SpokenLine> = Vec::new();
    let mut scenes = Vec::new();
    let mut brief_summary = String::new();
    let mut plan_steps = Vec::new();
    let mut chat_messages = Vec::new();
    let mut queued_messages = Vec::new();
    let mut activity_turns = Vec::new();
    let mut checks = None;
    let mut stops = Vec::new();
    let mut needs_items = Vec::new();
    let mut notes_view = NotesView::default();
    let mut stage_notes = Vec::new();
    let mut reactions = Vec::new();
    let mut viewer_comments = Vec::new();
    let mut media = Vec::new();
    let mut studying = StudyingView::default();
    let mut renders = Vec::new();
    let mut storyboard = Vec::new();
    let mut cuts = Vec::new();
    let mut decision = None;
    let mut share_links = Vec::new();
    let mut active_render: Option<ActiveRender> = None;
    let mut chat_working = false;
    let mut chat_headline: Option<String> = None;
    let mut work_started_at_ms: Option<i64> = None;
    let mut work_phase = String::new();
    let mut live_steps = Vec::new();
    let mut desk = Vec::new();
    let mut plan_progress = None;
    // kino's own record of every call, whichever agent app made it (in memory, at most 48).
    let crew_snap = service.crew().snapshot();

    if let Some(pid) = current_id
        && let Ok(Some(stored)) = service.store().get_project(&pid).await
    {
        let doc = stored.document;
        let rev = stored.revision;
        let meta = project_meta_from_document(&doc, rev);
        if let Some(existing) = projects.iter_mut().find(|p| p.id == meta.id) {
            existing.width = meta.width;
            existing.height = meta.height;
            existing.fps = meta.fps;
            existing.duration_secs = meta.duration_secs;
            existing.aspect_label = meta.aspect_label.clone();
            existing.rev = meta.rev;
        }
        layers = timeline_layers_from_document(&doc);
        scenes = scenes_from_document(&doc);
        storyboard = storyboard_from_document(&doc);
        cuts = kino_agent::look::film_cuts(&doc);

        let agent_state = service.agent_state().read(&pid).await.unwrap_or_default();
        // The voice lane's sentences: kept transcripts, read once per revision.
        spoken = match bridge_state.get_cached_spoken(&pid, rev) {
            Some(cached) => cached,
            None => {
                let fresh = spoken_lines(service, &doc, agent_state.brief.as_ref());
                bridge_state.insert_cached_spoken(pid.clone(), rev, fresh.clone());
                fresh
            }
        };
        brief_summary = extract_brief_summary(&agent_state);
        plan_steps = extract_plan_steps(&agent_state);
        plan_progress = extract_plan_progress(&agent_state);
        activity_turns = project_activity_turns(&agent_state, &doc);
        stops = project_stops(&agent_state, &dash_settings);
        needs_items = project_needs_items(service, &pid, &agent_state);
        viewer_comments = project_viewer_comments(&agent_state);
        stage_notes = project_stage_notes(&agent_state, meta.width, meta.height);
        reactions = project_reaction_marks(&agent_state);
        studying = studying_view_cached(&mut bridge_state.studying_cache, data_dir, &agent_state);

        let thread = service
            .chat()
            .thread_for_project(service, &pid)
            .await
            .ok()
            .flatten();
        if let Some(ref t) = thread {
            active_chat_provider_sync = Some(t.app.as_str().to_string());
            active_chat_has_session_sync = t.session.is_some();
            active_chat_message_count_sync = t.messages.len();
        }
        swarm_session_sync = service.swarm().list_recent_summaries(&pid);
        if let Some(ref t) = thread
            && t.state.is_alive()
        {
            chat_working = true;
            work_started_at_ms = t
                .run_started_at_ms
                .or_else(|| last_user_at_ms(thread.as_ref()));
            let running_kino = running_call_line(&crew_snap, &pid);
            let running_kino_verb = running_call_verb(&crew_snap, &pid);
            // The running agent-app call in the agent's own words ("Look for the song"), else
            // the plain words for its tool.
            let running_said = t
                .live_tools
                .iter()
                .rev()
                .find(|tc| tc.status == "running" && !is_kino_wrapper_tool(&tc.name))
                .and_then(|tc| tc.summary.clone())
                .filter(|said| !said.trim().is_empty());
            let active_provider_verb = t
                .active_tool
                .as_deref()
                .filter(|name| !is_kino_wrapper_tool(name))
                .and_then(known_tool_words)
                .map(str::to_string);
            let active_provider = running_said.or_else(|| active_provider_verb.clone());
            // Keep the header status pill compact (verb only, <= 24 chars) so long tool reasons
            // never wrap `Edits` onto a second row and bounce the chat feed.
            work_phase = running_kino_verb
                .or(active_provider_verb)
                .or_else(|| active_provider.as_deref().map(|s| truncate_line(s, 24)))
                .unwrap_or_else(|| match t.state {
                    ChatRunState::Starting => format!("Starting {}", t.app.label()),
                    _ => "Thinking".to_string(),
                });
            // Some agent apps name every kino call alike ("call_mcp_tool"): kino's own record of
            // the running call says which tool it is and why.
            chat_headline = running_kino
                .or_else(|| active_provider.map(|words| format!("{words}...")))
                .or_else(|| {
                    (!t.streaming_words.trim().is_empty())
                        .then(|| truncate_line(&t.streaming_words, 96))
                })
                .or_else(|| match t.state {
                    ChatRunState::Starting => Some(format!("Starting {}...", t.app.label())),
                    _ => Some("Thinking...".to_string()),
                });
        }
        let agent_active_work = !hold_state.on
            && (chat_working
                || crew_snap.live.iter().any(|p| {
                    p.name != "Desktop"
                        && p.project_id.as_deref() == Some(pid.as_str())
                        && (p.running > 0 || p.phase == "working")
                }));
        live_steps = live_work_steps(
            &crew_snap,
            thread.as_ref(),
            &pid,
            last_user_at_ms(thread.as_ref()),
        );
        append_soundtrack_steps(&mut live_steps, &agent_state, agent_active_work);

        chat_messages =
            project_chat_messages(thread.as_ref(), &agent_state, &crew_snap.calls, &pid);
        queued_messages = thread
            .as_ref()
            .map(|t| {
                t.queued
                    .iter()
                    .map(|q| QueuedChatItem {
                        id: q.id.clone(),
                        text: q.text.clone(),
                        frame_time_secs: q.frame_time_secs(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        notes_view = project_notes_view(&agent_state, &chat_messages);
        needs_items.extend(notes_needs(&pid, &notes_view));

        // Checked beside this task: the count joins the panel once it is known.
        checks = bridge_state.checks_of(&pid, rev);

        // Open decision priority: pending approval -> waiting stop -> waiting try round.
        decision = project_open_decision(service, &pid, &agent_state);

        // Media records used in this project.
        let media_records = service.media().read_all_records().unwrap_or_default();
        if stage_awaiting_visuals(&layers) {
            desk = desk_entries(
                bridge_state,
                &crew_snap,
                thread.as_ref(),
                &pid,
                &agent_state,
                agent_active_work,
                &studying,
                &media_records,
                service,
            );
        }
        media = project_media_items(media_records, &pid);
        // A check that points at a file says the file's name, not its internal address.
        if let Some(checks) = &mut checks
            && checks.iter().any(|c| c.detail.contains("/api/media/"))
        {
            let names: Vec<(String, String)> = media
                .iter()
                .map(|m| (m.id.clone(), m.name.clone()))
                .collect();
            for check in checks {
                check.detail = plain_check_detail(&check.detail, &names);
            }
        }

        // Render jobs for this project.
        let (job_records, running_render) =
            project_renders(service, &pid, &bridge_state.asked_renders).await;
        renders = job_records;
        active_render = running_render;

        // Share grants for this project.
        share_links = project_share_links(service, &pid, &bridge_state.session_share_urls).await;

        active_project = Some(meta);
        active_doc = Some(doc);
    }

    // Questions waiting in the other projects: one stat each, a read only when a file changed.
    let open_id = active_project.as_ref().map(|p| p.id.as_str());
    let asked = pending_approvals(service, None);
    for summary in active_summaries
        .iter()
        .filter(|p| Some(p.id.as_str()) != open_id)
    {
        let path = service.agent_state().state_file_path(&summary.id);
        let waiting = asked
            .iter()
            .filter(|need| need.project_id == summary.id)
            .cloned()
            .chain(bridge_state.elsewhere_needs(&path, &summary.id));
        needs_items.extend(waiting.map(|need| NeedsItem {
            detail: summary.name.clone(),
            elsewhere: true,
            ..need
        }));
    }

    // Active crew presence across the workspace.
    let active_pid_ref = active_project.as_ref().map(|p| p.id.as_str());
    let mut crew: Vec<CrewMember> = Vec::new();
    let live_list: Vec<_> = crew_snap
        .live
        .iter()
        .filter(|p| {
            p.name != "Desktop"
                && active_pid_ref.is_none_or(|pid| p.project_id.as_deref() == Some(pid))
        })
        .collect();
    for (idx, presence) in live_list.iter().enumerate() {
        let busy = presence.running > 0 || presence.phase == "working";
        crew.push(CrewMember {
            id: presence.agent_id.clone(),
            index: idx,
            status: presence
                .active_tool
                .as_deref()
                .map(|v| format!("Running {v}"))
                .unwrap_or_else(|| "Idle".to_string()),
            working: busy,
            held: hold_state.on,
            watched: idx == 0,
            task_summary: presence
                .why
                .clone()
                .or_else(|| presence.focused_layer.clone())
                .unwrap_or_default(),
            app: agent_app_label(&presence.kind).to_string(),
            model: presence.model.clone().unwrap_or_default(),
            role: presence.role.clone().unwrap_or_default(),
            recent: recent_call_chips(&crew_snap.calls, &presence.agent_id),
        });
    }

    // The parts of the open video each agent holds, and the first scene's lanes.
    let held_parts: Vec<HeldPart> = crew_snap
        .locks
        .iter()
        .filter(|lock| active_pid_ref == Some(lock.project_id.as_str()))
        .map(|lock| HeldPart {
            holder: crew_snap
                .live
                .iter()
                .find(|p| p.agent_id == lock.holder)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| lock.holder.clone()),
            key: lock.key.clone(),
        })
        .collect();
    let lanes = active_doc
        .as_ref()
        .and_then(|doc| doc.scenes.first())
        .map(|scene| crate::lanes::build_lanes(scene, &spoken, &held_parts))
        .unwrap_or_default();

    let any_crew_working = crew.iter().any(|c| c.working);
    let working = chat_working || any_crew_working || active_render.is_some();
    let headline = if let Some(ref dec) = decision {
        dec.question.clone()
    } else if let Some(h) = chat_headline {
        h
    } else if let Some(ref r) = active_render {
        format!("Rendering {} ({}%)...", r.format_label, r.progress_pct)
    } else if hold_state.on {
        "On hold. Agent edits are paused.".to_string()
    } else if any_crew_working {
        crew.iter()
            .find(|c| c.working)
            .map(|c| format!("{}...", c.status))
            .unwrap_or_else(|| "Agent is working...".to_string())
    } else {
        "Ready when you are.".to_string()
    };

    let can_undo = active_project.as_ref().is_some_and(|p| p.rev > 1);
    if work_phase.is_empty() && any_crew_working {
        work_phase = crew
            .iter()
            .find(|c| c.working)
            .map(|c| c.status.clone())
            .unwrap_or_else(|| "Working".to_string());
    }
    let voice = VoiceState {
        working,
        headline,
        can_undo,
        inline_confirm_prompt: None,
        active_render,
        work_started_at_ms,
        work_phase,
    };

    let stop_enabled = |key: &str| {
        dash_settings
            .approvals
            .get(key)
            .copied()
            .unwrap_or(ApprovalPolicy::Ask)
            == ApprovalPolicy::Ask
    };

    let selected_agent_app = ProviderKind::parse(&dash_settings.agents.app)
        .map(|p| p.label().to_string())
        .unwrap_or_else(|| "Claude Code".to_string());
    let export_encoder = match dash_settings.exports.video_encoder {
        VideoEncoder::Auto | VideoEncoder::Videotoolbox => "Apple hardware".to_string(),
        VideoEncoder::Software => "Software (CPU)".to_string(),
        other => format!("{other:?}"),
    };
    let export_preset = format!(
        "{} {} ({})",
        match dash_settings.exports.video_quality {
            VideoQuality::High => "Final",
            VideoQuality::Small => "Compact",
            VideoQuality::Standard => "Standard",
        },
        format!("{:?}", dash_settings.exports.format).to_ascii_uppercase(),
        dash_settings.exports.resolution
    );

    let storage_snap = bridge_state.storage_snapshot(data_dir);
    let active_stage_theme_id = match dash_settings.appearance.stage_mode {
        SchemaStageMode::Pinned => dash_settings.appearance.pinned_stage_id.clone(),
        SchemaStageMode::Rotate | SchemaStageMode::Plain => bridge_state
            .active_stage_theme_id
            .clone()
            .or_else(|| read_persisted_stage_theme_id(data_dir))
            .unwrap_or_else(|| dash_settings.appearance.pinned_stage_id.clone()),
    };
    let mut synced_settings = build_synced_settings(
        &dash_settings,
        data_dir,
        &storage_snap,
        &active_stage_theme_id,
        persisted_theme_mode,
        persisted_theme_preference,
        &share_links,
    );
    synced_settings.auto_check_updates = read_persisted_auto_check(data_dir);
    if let Some(updater) = &bridge_state.updater {
        apply_update_state(&mut synced_settings, &updater.state());
    }

    let payload = WorkspaceSyncPayload {
        projects,
        folders: folders.into_iter().map(|f| f.name).collect(),
        active_project,
        layers,
        spoken,
        held_parts,
        lanes,
        scenes,
        brief_summary,
        plan_steps,
        live_steps,
        desk,
        plan_progress,
        chat_messages,
        queued_messages,
        activity_turns,
        crew,
        checks,
        stops,
        needs_items,
        notes_view,
        stage_notes,
        reactions,
        viewer_comments,
        media,
        studying,
        renders,
        storyboard,
        cuts,
        decision,
        agent_missing: missing_agent.filter(|_| !voice.working),
        voice,
        held: hold_state.on,
        recording_secs: service.recorder().active_seconds(),
        recording_snapshot: service.recorder().snapshot(),
        active_chat_provider: active_chat_provider_sync,
        active_chat_has_session: active_chat_has_session_sync,
        active_chat_message_count: active_chat_message_count_sync,
        swarm_session: swarm_session_sync,
        share_links,
        last_created_share_url: bridge_state.last_created_share_url.clone(),
        stage_theme_id: active_stage_theme_id,
        dock_layout: dock_layout_from_schema(dash_settings.appearance.dock_layout),
        scrim_pct: dash_settings.appearance.scrim_opacity.min(70) as u8,
        persisted_theme_mode,
        persisted_theme_preference,
        storage_path: data_dir.display().to_string(),
        storage_used_label: format_bytes(storage_snap.storage_bytes),
        stop_on_storyboard: stop_enabled("checkpoint-board"),
        stop_on_rough_cut: stop_enabled("checkpoint-rough"),
        stop_on_color: stop_enabled("checkpoint-color"),
        stop_on_sound: stop_enabled("checkpoint-sound"),
        selected_agent_app,
        export_encoder,
        export_preset,
        synced_settings,
        approval_mode: dash_settings.approval_mode,
        settings_rev: bridge_state.settings_rev,
    };

    (payload, active_doc)
}

async fn run_readonly_checks(
    service: &AgentService,
    project_id: &str,
) -> Option<Vec<QualityCheck>> {
    let caller = desktop_caller(Some(project_id.to_string()));
    // Only the findings are read here, and none of them needs the whole mix measured.
    let resp = handle_check(
        service,
        &json!({ "project": project_id, "pixels": false, "listen": false, "limit": 20 }),
        &caller,
    )
    .await
    .ok()?;
    let findings = resp.data.get("findings").and_then(Value::as_array)?;
    Some(checks_from_findings(findings))
}

/// The drawer's rows for a check's findings. The engine names each scene's finding on its own (an
/// agent needs each scene's ref), but a row names no scene: a project's format variants repeat
/// the same layers, so the same rule, words and time would show once per scene. Shown once.
fn checks_from_findings(findings: &[Value]) -> Vec<QualityCheck> {
    let mut seen: HashSet<(String, String, u64)> = HashSet::new();
    findings
        .iter()
        .filter(|f| {
            let text = |key: &str| f.get(key).and_then(Value::as_str).unwrap_or("").to_string();
            let at = f.get("at").and_then(Value::as_f64).unwrap_or(0.0);
            seen.insert((text("rule"), text("message"), at.to_bits()))
        })
        .enumerate()
        .map(|(idx, f)| {
            let severity = match f.get("severity").and_then(Value::as_str).unwrap_or("info") {
                "error" => CheckSeverity::Error,
                "warn" | "warning" => CheckSeverity::Warning,
                _ => CheckSeverity::Ok,
            };
            let rule = f.get("rule").and_then(Value::as_str).unwrap_or("check");
            let message = f.get("message").and_then(Value::as_str).unwrap_or("");
            let at = f.get("at").and_then(Value::as_f64).unwrap_or(0.0);
            QualityCheck {
                id: format!("chk-{idx}-{rule}"),
                severity,
                title: plain_rule_title(rule),
                detail: message.to_string(),
                frame_time_secs: at,
            }
        })
        .collect()
}

/// The stage headline of a waiting stop: a few words, never the whole ask (the ask is written
/// for the agent and can run past a thousand characters). A storyboard reads "Storyboard: 14
/// shots, 0:30"; another stop keeps the first sentence of its ask.
pub(crate) fn stop_headline(kind: &str, ask: &str) -> String {
    let first = ask.lines().next().unwrap_or("").trim();
    if kind == "board" || first.starts_with("The storyboard is ready") {
        // The ask opens "The storyboard is ready (C1): 14 shots, 30 s, 1920x1080, ...".
        let words: Vec<&str> = first
            .split([' ', ','])
            .filter(|word| !word.is_empty())
            .collect();
        let number_before = |unit: &str| {
            words
                .windows(2)
                .find(|pair| pair[1] == unit)
                .and_then(|pair| pair[0].parse::<f64>().ok())
        };
        let mut facts = Vec::new();
        if let Some(shots) = number_before("shots") {
            facts.push(format!("{shots} shots"));
        }
        if let Some(secs) = number_before("s") {
            facts.push(format_short_time(secs));
        }
        return if facts.is_empty() {
            "Storyboard".to_string()
        } else {
            format!("Storyboard: {}", facts.join(", "))
        };
    }
    let sentence = first.split(". ").next().unwrap_or(first);
    if sentence.chars().count() > 80 {
        let cut: String = sentence.chars().take(79).collect();
        format!("{}\u{2026}", cut.trim_end())
    } else {
        sentence.to_string()
    }
}

/// The lines of a stop's ask only the person can answer (the shape kino guessed, the bans the
/// agent guessed), shown under the headline; the rest stays the agent's.
fn stop_person_lines(ask: &str) -> Option<String> {
    let lines: Vec<&str> = ask
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("Shape:") || line.starts_with("Bans I guessed"))
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn project_open_decision(
    service: &AgentService,
    project_id: &str,
    agent_state: &AgentState,
) -> Option<DecisionPayload> {
    // 1. Pending dashboard approval
    if let Some(approval) = service
        .dashboard_state()
        .approvals(Some(project_id))
        .into_iter()
        .find(|a| a.status == "pending")
    {
        return Some(DecisionPayload {
            kind: DecisionKind::Approval,
            target: DecisionTarget::new(project_id, approval.id.clone()),
            question: approval_question(&approval),
            context_detail: None,
            options: Vec::new(),
            watched_index: 0,
            span_start_secs: None,
            span_end_secs: None,
            note_text: String::new(),
            primary_label: if approval.all_kinds().iter().any(|k| k == EXPORT_ANYWAY) {
                crate::decision::EXPORT_ANYWAY
            } else {
                "Allow"
            }
            .to_string(),
            secondary_label: None,
            reject_label: Some("Deny".to_string()),
        });
    }

    // 2. Waiting checkpoint stop (`stops::StopRecord` or `notes` open stop)
    if let Some(stop) = waiting_stop(agent_state) {
        return Some(DecisionPayload {
            kind: DecisionKind::Stop,
            target: DecisionTarget::new(project_id, stop.id.clone()),
            question: stop_headline(stop.kind.as_str(), &stop.question),
            context_detail: stop_person_lines(&stop.question),
            options: Vec::new(),
            watched_index: 0,
            span_start_secs: None,
            span_end_secs: None,
            note_text: String::new(),
            primary_label: "Approve".to_string(),
            secondary_label: Some("Approve with note".to_string()),
            reject_label: Some("Redo".to_string()),
        });
    }
    if let Some(open_stop) = open_notes_stop(agent_state) {
        let reason = notes_stop_ask(open_stop);
        let kind_str = open_stop
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("checkpoint");
        return Some(DecisionPayload {
            kind: DecisionKind::Stop,
            target: DecisionTarget::new(project_id, value_id(open_stop)),
            question: stop_headline(kind_str, reason),
            context_detail: stop_person_lines(reason),
            options: Vec::new(),
            watched_index: 0,
            span_start_secs: None,
            span_end_secs: None,
            note_text: String::new(),
            primary_label: "Approve".to_string(),
            secondary_label: Some("Approve with note".to_string()),
            reject_label: Some("Redo".to_string()),
        });
    }

    // 3. Waiting try / sketch / question round
    if let Some(round) = list_tries(agent_state)
        .into_iter()
        .rev()
        .find(|r| r.get("status").and_then(Value::as_str) == Some("waiting"))
    {
        let kind = match round.get("kind").and_then(Value::as_str).unwrap_or("try") {
            "question" => DecisionKind::TryQuestion,
            "variants" => DecisionKind::Variants,
            "pick" => DecisionKind::Pick,
            _ => DecisionKind::TrySketch,
        };
        let question = round
            .get("question")
            .and_then(Value::as_str)
            .unwrap_or("Choose a direction")
            .to_string();
        let recommend = round.get("recommend").and_then(Value::as_str);
        let options: Vec<DecisionOption> = round
            .get("options")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .enumerate()
                    .map(|(idx, item)| {
                        let letter_str = item.get("letter").and_then(Value::as_str).unwrap_or("A");
                        let letter = letter_str.chars().next().unwrap_or('A');
                        let title = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("Option")
                            .to_string();
                        let detail = item
                            .get("detail")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let is_rec = recommend.is_some_and(|r| r.eq_ignore_ascii_case(letter_str));
                        DecisionOption {
                            id: format!("opt-{idx}-{letter}"),
                            letter,
                            title,
                            detail,
                            recommended: is_rec,
                            pick_label: format!("Pick {letter}"),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let watched_index = options.iter().position(|o| o.recommended).unwrap_or(0);
        let primary_label = options
            .get(watched_index)
            .map(|o| o.pick_label.clone())
            .unwrap_or_else(|| "Pick A".to_string());

        return Some(DecisionPayload {
            kind,
            target: DecisionTarget::new(project_id, value_id(&round)),
            question,
            context_detail: None,
            options,
            watched_index,
            span_start_secs: round.get("from").and_then(Value::as_f64),
            span_end_secs: round.get("to").and_then(Value::as_f64),
            note_text: String::new(),
            primary_label,
            secondary_label: None,
            reject_label: Some("Try another".to_string()),
        });
    }

    None
}

/// Plain words for a tool the agent runs (`mcp__kino__look` is "Looking at frames").
/// The kino verb inside a call's name, however the agent app spells it
/// (`mcp__kino__edit`, `kino.edit`, `mcp_kino_app_edit`); `None` when the name has no kino prefix.
fn kino_verb(name: &str) -> Option<&str> {
    const PREFIXES: [&str; 6] = [
        "mcp__plugin_kino_kino__",
        "mcp__kino__",
        "mcp_kino_app_",
        "mcp_kino_",
        "kino.",
        "kino_",
    ];
    let name = name.trim();
    PREFIXES.iter().find_map(|p| name.strip_prefix(p))
}

/// Plain words for a call the app knows; `None` for a name that says nothing (`call_mcp_tool`).
fn known_tool_words(name: &str) -> Option<&'static str> {
    let verb = kino_verb(name).unwrap_or(name.trim());
    Some(match verb {
        "status" => "Reading the video",
        "edit" => "Editing",
        "check" => "Checking the video",
        "look" => "Looking at frames",
        "render" => "Rendering",
        "project" => "Setting up the project",
        "library" => "Searching library",
        "inspect" => "Inspecting layers",
        "history" => "Checking history",
        "notes" => "Writing the plan",
        "Bash" | "shell" | "run_shell" | "run_command" => "Running a command",
        "Read" | "read_file" | "view_file" | "read_resource" => "Reading a file",
        "Write" | "Edit" | "write_file" | "edit_file" | "file change" => "Writing a file",
        "Grep" | "Glob" | "grep_search" | "find_by_name" | "list_dir" | "list_resources" => {
            "Searching files"
        }
        "WebSearch" | "WebFetch" | "web search" | "search_web" | "read_url_content" => {
            "Searching the web"
        }
        "ToolSearch" => "Loading tools",
        "invoke_subagent" => "Running helper",
        _ => return None,
    })
}

/// True when a provider tool name is a kino MCP wrapper already tracked in detail by `crew_snap`.
fn is_kino_wrapper_tool(name: &str) -> bool {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    trimmed == "call_mcp_tool"
        || trimmed == "tool"
        || kino_verb(trimmed).is_some()
        || lower.starts_with("mcp__kino")
        || lower.starts_with("mcp_kino")
        || lower
            .strip_prefix("mcp tool ")
            .is_some_and(|rest| kino_verb(rest.trim()).is_some() || !rest.trim().is_empty())
}

/// Plain words for a call: the known words, else its name without underscores.
fn tool_words(name: &str) -> String {
    known_tool_words(name)
        .map(str::to_string)
        .unwrap_or_else(|| name.replace("__", " ").replace('_', " "))
}

/// A UTC RFC 3339 time (kino writes them all in UTC) in Unix milliseconds.
fn iso_ms(iso: &str) -> Option<i64> {
    let secs = i64::try_from(iso_epoch_secs(iso)?).ok()?;
    let millis = iso
        .get(19..)
        .and_then(|rest| rest.strip_prefix('.'))
        .map(|frac| {
            let digits: String = frac
                .chars()
                .take_while(char::is_ascii_digit)
                .take(3)
                .collect();
            format!("{digits:0<3}").parse::<i64>().unwrap_or(0)
        })
        .unwrap_or(0);
    Some(secs * 1000 + millis)
}

/// One finished kino call as a step in `Notes`.
fn call_step(call: &kino_agent::crew::CrewCall) -> WorkStep {
    WorkStep {
        summary: tool_words(&call.verb),
        done: true,
        detail: call.why.clone().unwrap_or_default(),
        result: call.result.clone().unwrap_or_default(),
        failed: !call.ok,
        at_ms: iso_ms(&call.at),
        ..Default::default()
    }
}

/// One agent-app tool call as a step: the plain words for the tool, the agent's own reason, what
/// it touched and the macOS-guarded places it reached. `None` for kino's own calls (tracked by
/// `call_step`) and for a call that names nothing.
fn provider_step(tc: &kino_agent::chat::ToolCallSummary) -> Option<WorkStep> {
    if is_kino_wrapper_tool(&tc.name) {
        return None;
    }
    let mut said = tc.summary.clone().unwrap_or_default();
    let mut target = tc.target.clone().unwrap_or_default();
    let summary = match known_tool_words(&tc.name) {
        Some(words) => words.to_string(),
        None if !said.is_empty() || !target.is_empty() => tool_words(&tc.name),
        None => return None,
    };
    let summary_norm = summary.trim().to_ascii_lowercase();
    if said.trim().to_ascii_lowercase() == summary_norm {
        said.clear();
    }
    if target.trim().to_ascii_lowercase() == summary_norm
        || (!said.is_empty() && target.trim().eq_ignore_ascii_case(said.trim()))
    {
        target.clear();
    }
    let places = kino_agent::tool_target::protected_places(&target)
        .into_iter()
        .map(str::to_string)
        .collect();
    Some(WorkStep {
        summary,
        done: tc.finished_at.is_some() || tc.status != "running",
        detail: said,
        result: String::new(),
        failed: tc.status == "failed",
        at_ms: tc
            .finished_at
            .as_deref()
            .or(Some(&tc.started_at))
            .and_then(iso_ms),
        target,
        places,
    })
}

/// Whether the open video has no layer that draws a picture yet (the stage shows the desk).
fn stage_awaiting_visuals(layers: &[TimelineLayer]) -> bool {
    !layers.iter().any(|l| l.kind != LayerKind::Audio)
}

/// Real status of one candidate in `agent_state.extra["soundtrack"]["candidates"]`.
#[derive(Clone, Debug, PartialEq)]
struct SoundtrackCandidateStatus {
    id: String,
    title: String,
    named: Option<String>,
    failed: Option<String>,
    queued: bool,
    measured_bpm: Option<u32>,
    picked: bool,
    energy: Vec<f32>,
}

fn extract_soundtrack_candidates(agent_state: &AgentState) -> Vec<SoundtrackCandidateStatus> {
    let Some(list) = agent_state
        .extra
        .get("soundtrack")
        .and_then(|s| s.get("candidates"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in list {
        let Some(id) = entry
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let failed = entry
            .get("failed")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_line(s, 140));
        let rejected = match entry.get("rejected") {
            Some(Value::Bool(b)) => *b,
            Some(Value::String(s)) => !s.trim().is_empty(),
            _ => false,
        };
        if rejected && failed.is_none() {
            continue;
        }
        let title = entry
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let named = entry
            .get("named")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let queued = entry
            .get("queued")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let measured_bpm = entry
            .get("measure")
            .and_then(|m| m.get("bpm"))
            .and_then(Value::as_f64)
            .filter(|b| b.is_finite() && *b > 0.0)
            .map(|b| b.round() as u32);
        let picked = entry
            .get("picked")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let energy = entry
            .get("measure")
            .and_then(|m| m.get("energy"))
            .and_then(Value::as_array)
            .map(|arr| {
                let raw: Vec<f32> = arr
                    .iter()
                    .filter_map(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .map(|v| (v as f32 / 100.0).clamp(0.0, 1.0))
                    .collect();
                crate::desk::wave_bars(&raw, 72)
            })
            .unwrap_or_default();
        out.push(SoundtrackCandidateStatus {
            id: id.to_string(),
            title,
            named,
            failed,
            queued,
            measured_bpm,
            picked,
            energy,
        });
    }
    out
}

/// Appends real soundtrack candidate errors and active background measurements to `live_steps`
/// so failures like `yt-dlp failed: ...` are never hidden behind silence. `queued` candidates
/// only render as running (`done: false`) while the agent is actively working and not held.
fn append_soundtrack_steps(
    steps: &mut Vec<WorkStep>,
    agent_state: &AgentState,
    agent_active_work: bool,
) {
    let candidates = extract_soundtrack_candidates(agent_state);
    if candidates.is_empty() {
        return;
    }
    let mut added = 0usize;
    for cand in candidates.iter().filter(|c| c.failed.is_some()) {
        if added >= 3 {
            break;
        }
        let err = cand.failed.as_deref().unwrap_or_default();
        let detail = if cand.title.eq_ignore_ascii_case(&cand.id) {
            err.to_string()
        } else {
            format!("{}: {err}", cand.title)
        };
        steps.push(WorkStep {
            summary: "Soundtrack".to_string(),
            done: true,
            detail,
            result: "Failed".to_string(),
            failed: true,
            ..Default::default()
        });
        added += 1;
    }
    if agent_active_work {
        for cand in candidates
            .iter()
            .filter(|c| c.failed.is_none() && c.queued && c.measured_bpm.is_none())
        {
            if added >= 3 {
                break;
            }
            steps.push(WorkStep {
                summary: "Measuring soundtrack".to_string(),
                done: false,
                detail: format!("Measuring {}", cand.title),
                ..Default::default()
            });
            added += 1;
        }
    }
}

/// The desk for this turn: the person's note, then each file, picture, command or search the
/// agent app opened, each kino call, and the songs, pictures and references brought in.
#[allow(clippy::too_many_arguments)]
fn desk_entries(
    bridge_state: &mut BridgeRuntimeState,
    snap: &kino_agent::crew::CrewSnapshot,
    thread: Option<&kino_agent::chat::ChatThread>,
    project_id: &str,
    agent_state: &AgentState,
    agent_active_work: bool,
    studying: &StudyingView,
    media: &[kino_store::MediaRecord],
    service: &AgentService,
) -> Vec<crate::desk::DeskEntry> {
    use crate::desk::{DeskEntry, DeskItem};
    let since = last_user_at_ms(thread);
    let now = now_epoch_ms() as i64;
    let brief = thread
        .and_then(|t| t.messages.iter().rev().find(|m| m.role == ChatRole::User))
        .map(|m| DeskEntry {
            key: format!("brief-{}", m.id),
            item: DeskItem::Brief {
                text: m.text.clone(),
            },
        });
    let mut moments: Vec<(i64, DeskEntry)> = Vec::new();
    if let Some(t) = thread.filter(|t| t.state.is_alive()) {
        for tc in &t.live_tools {
            let Some(step) = provider_step(tc) else {
                continue;
            };
            let key = format!("tool-{}-{}", tc.started_at, tc.name);
            let at = iso_ms(&tc.started_at).unwrap_or(now);
            if let Some(entry) = crate::desk::tool_entry(
                key,
                &step.summary,
                &step.detail,
                &step.target,
                !step.done,
                &mut bridge_state.desk_files,
            ) {
                moments.push((at, entry));
            }
        }
    }
    for call in snap.calls.iter().filter(|c| {
        c.project_id.as_deref() == Some(project_id)
            && since.is_none_or(|s| iso_ms(&c.at).unwrap_or(0) >= s)
    }) {
        let words = tool_words(&call.verb);
        let said = call.why.clone().filter(|w| !w.trim().is_empty());
        moments.push((
            iso_ms(&call.at).unwrap_or(now),
            DeskEntry {
                key: format!("call-{}-{}", call.at, call.verb),
                item: DeskItem::Words {
                    target: if said.is_some() {
                        words.clone()
                    } else {
                        String::new()
                    },
                    said: said.unwrap_or(words),
                },
            },
        ));
    }
    // Surface only active soundtrack failures (e.g. `yt-dlp failed: ...`) and active queued
    // measurements on the desk so stale measured/picked candidates never hijack the stage headline.
    let soundtrack_cands = extract_soundtrack_candidates(agent_state);
    let mut st_added = 0usize;
    for cand in soundtrack_cands.iter().filter(|c| c.failed.is_some()) {
        if st_added >= 2 {
            break;
        }
        let err = cand.failed.as_deref().unwrap_or_default();
        let key = format!("soundtrack-failed-{}", cand.id);
        let at = bridge_state.desk_seen.at(&key, now);
        let said = if cand.title.eq_ignore_ascii_case(&cand.id) {
            err.to_string()
        } else {
            format!("{}: {err}", cand.title)
        };
        moments.push((
            at,
            DeskEntry {
                key,
                item: DeskItem::Words {
                    said,
                    target: "Soundtrack".to_string(),
                },
            },
        ));
        st_added += 1;
    }
    if agent_active_work {
        for cand in soundtrack_cands
            .iter()
            .filter(|c| c.failed.is_none() && c.queued && c.measured_bpm.is_none())
        {
            if st_added >= 2 {
                break;
            }
            let key = format!("soundtrack-measuring-{}", cand.id);
            let at = bridge_state.desk_seen.at(&key, now);
            moments.push((
                at,
                DeskEntry {
                    key,
                    item: DeskItem::Words {
                        said: format!("Measuring {}", cand.title),
                        target: "Soundtrack".to_string(),
                    },
                },
            ));
            st_added += 1;
        }
    }
    let data_dir = &service.config().data_dir;
    for rec in media
        .iter()
        .filter(|rec| kino_store::media_allowed_in(rec, project_id))
    {
        let mime = rec.mime.as_deref().unwrap_or_default();
        let name = rec.name.clone().unwrap_or_else(|| rec.id.clone());
        let key = format!("media-{}", rec.id);
        let media_path = service.media().media_path(&rec.id);
        let item = if mime.starts_with("audio/") {
            let src = format!("/api/media/{}", rec.id);
            let peaks = match bridge_state
                .desk_sound_peaks
                .peaks_for(data_dir, &media_path)
            {
                PeaksLookup::Ready(bars) => bars,
                PeaksLookup::NeedsAsync => {
                    if let Some(worker) = &bridge_state.desk_peaks_worker {
                        worker.schedule(src.clone());
                    }
                    Vec::new()
                }
                PeaksLookup::Blocked => Vec::new(),
            };
            DeskItem::Sound { name, src, peaks }
        } else if mime.starts_with("image/") && !mime.contains("svg") {
            DeskItem::Picture {
                name,
                path: media_path.to_string_lossy().into_owned(),
            }
        } else {
            continue;
        };
        let at = bridge_state.desk_seen.at(&key, now);
        moments.push((at, DeskEntry { key, item }));
    }
    // Surface picked or measured soundtrack candidates with real `measure.energy` bars directly
    // onto the desk as `DeskItem::Sound`, so the Spatial Light Table shows the real song waveform
    // even before the track is imported into `project.media`.
    let has_media_sound = moments
        .iter()
        .any(|(_, e)| matches!(e.item, DeskItem::Sound { .. }));
    if !has_media_sound
        && let Some(cand) = soundtrack_cands
            .iter()
            .rev()
            .find(|c| c.picked && !c.energy.is_empty())
            .or_else(|| {
                soundtrack_cands
                    .iter()
                    .rev()
                    .find(|c| c.failed.is_none() && !c.energy.is_empty())
            })
    {
        let key = format!("soundtrack-wave-{}", cand.id);
        let at = bridge_state.desk_seen.at(&key, now);
        let label = cand.named.clone().unwrap_or_else(|| cand.title.clone());
        moments.push((
            at,
            DeskEntry {
                key,
                item: DeskItem::Sound {
                    name: label,
                    src: format!("soundtrack:{}", cand.id),
                    peaks: cand.energy.clone(),
                },
            },
        ));
    }
    let mut has_ref_strip = false;
    for saved in &studying.saved {
        let Some(strip) = saved.strip_path.clone() else {
            continue;
        };
        has_ref_strip = true;
        let key = format!("ref-{}", saved.id);
        let at = bridge_state.desk_seen.at(&key, now);
        moments.push((
            at,
            DeskEntry {
                key,
                item: DeskItem::Reference {
                    title: saved.title.clone(),
                    strip,
                },
            },
        ));
    }
    // If the agent is browsing references (`Searching library`) and a found item already has a
    // local strip file cached in kino's library, surface it on the stage right away.
    if !has_ref_strip {
        for found in &studying.found {
            let (record_title, strip_path) = bridge_state
                .studying_cache
                .resolve_ref(data_dir, &found.id, None);
            let Some(strip) = strip_path else {
                continue;
            };
            let key = format!("found-ref-{}", found.id);
            let at = bridge_state.desk_seen.at(&key, now);
            moments.push((
                at,
                DeskEntry {
                    key,
                    item: DeskItem::Reference {
                        title: record_title.unwrap_or_else(|| found.title.clone()),
                        strip,
                    },
                },
            ));
            break;
        }
    }
    crate::desk::arrange(brief, moments)
}

/// The project's finished calls after `after_ms` and up to `until_ms`, oldest first.
fn call_steps(
    calls: &[kino_agent::crew::CrewCall],
    project_id: &str,
    after_ms: Option<i64>,
    until_ms: Option<i64>,
) -> Vec<WorkStep> {
    calls
        .iter()
        .filter(|c| c.project_id.as_deref() == Some(project_id))
        .map(call_step)
        .filter(|s| {
            let at = s.at_ms.unwrap_or(0);
            after_ms.is_none_or(|a| at >= a) && until_ms.is_none_or(|u| at <= u)
        })
        .collect()
}

/// When the person last wrote in the chat, so the live list starts with this turn.
fn last_user_at_ms(thread: Option<&kino_agent::chat::ChatThread>) -> Option<i64> {
    thread?
        .messages
        .iter()
        .rev()
        .find(|m| m.role == ChatRole::User)
        .and_then(|m| iso_ms(&m.at))
}

/// The steps of this turn: finished kino calls and non-kino provider tool calls since `since_ms`,
/// followed by each call currently running.
fn live_work_steps(
    snap: &kino_agent::crew::CrewSnapshot,
    thread: Option<&kino_agent::chat::ChatThread>,
    project_id: &str,
    since_ms: Option<i64>,
) -> Vec<WorkStep> {
    let mut finished = call_steps(&snap.calls, project_id, since_ms, None);
    let mut running = Vec::new();

    if let Some(t) = thread
        && t.state.is_alive()
    {
        for tc in &t.live_tools {
            let Some(step) = provider_step(tc) else {
                continue;
            };
            if step.done {
                finished.push(step);
            } else {
                running.push(step);
            }
        }
    }

    finished.sort_by_key(|s| s.at_ms.unwrap_or(0));

    for presence in snap.live.iter().filter(|p| {
        p.name != "Desktop" && p.project_id.as_deref() == Some(project_id) && p.running > 0
    }) {
        if let Some(tool) = presence.active_tool.as_deref() {
            running.push(WorkStep {
                summary: tool_words(tool),
                done: false,
                detail: presence.why.clone().unwrap_or_default(),
                ..Default::default()
            });
        }
    }

    finished.extend(running);
    finished
}

/// The running kino call on the project as one line ("Editing: fade the title in...").
fn running_call_verb(snap: &kino_agent::crew::CrewSnapshot, project_id: &str) -> Option<String> {
    let presence = snap.live.iter().find(|p| {
        p.name != "Desktop"
            && p.project_id.as_deref() == Some(project_id)
            && p.running > 0
            && p.active_tool.is_some()
    })?;
    Some(tool_words(presence.active_tool.as_deref()?))
}

fn running_call_line(snap: &kino_agent::crew::CrewSnapshot, project_id: &str) -> Option<String> {
    let presence = snap.live.iter().find(|p| {
        p.name != "Desktop"
            && p.project_id.as_deref() == Some(project_id)
            && p.running > 0
            && p.active_tool.is_some()
    })?;
    let words = tool_words(presence.active_tool.as_deref()?);
    Some(
        match presence.why.as_deref().filter(|w| !w.trim().is_empty()) {
            Some(why) => truncate_line(&format!("{words}: {why}..."), 96),
            None => format!("{words}..."),
        },
    )
}

fn project_chat_messages(
    thread: Option<&kino_agent::chat::ChatThread>,
    agent_state: &AgentState,
    calls: &[kino_agent::crew::CrewCall],
    project_id: &str,
) -> Vec<ChatMessage> {
    let mut out = Vec::new();
    if let Some(t) = thread {
        // A reply's steps are the kino calls made between the message before it and the reply.
        let mut prev_at_ms: Option<i64> = None;
        for m in &t.messages {
            let at_ms = iso_ms(&m.at);
            let after_ms = prev_at_ms;
            prev_at_ms = at_ms.or(prev_at_ms);
            let is_user = m.role == ChatRole::User;
            let sender = if is_user {
                "You".to_string()
            } else {
                m.agent_name
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Agent".to_string())
            };
            let mut work_steps = if is_user || at_ms.is_none() {
                Vec::new()
            } else {
                call_steps(calls, project_id, after_ms, at_ms)
            };
            // The agent app's calls kept with the reply (those that reached guarded places).
            if !is_user {
                work_steps.extend(m.tool_calls.iter().filter_map(provider_step));
                work_steps.sort_by_key(|s| s.at_ms.unwrap_or(0));
            }
            out.push(ChatMessage {
                id: m.id.clone(),
                sender,
                is_user,
                text: m.text.clone(),
                timestamp_label: format_iso_hhmm(&m.at),
                frame_time_secs: None,
                is_frame_note: false,
                work_steps,
                project_rev: m.project_rev,
            });
        }
        if t.state.is_alive() && !t.streaming_words.trim().is_empty() {
            out.push(ChatMessage {
                id: "streaming".to_string(),
                sender: "Agent".to_string(),
                is_user: false,
                text: t.streaming_words.clone(),
                timestamp_label: "Now".to_string(),
                frame_time_secs: None,
                is_frame_note: false,
                // The live step list under the feed shows the running call.
                work_steps: Vec::new(),
                project_rev: None,
            });
        }
    }

    // Merge frame-pinned notes that are not already represented in the chat thread.
    for note in &agent_state.notes {
        let Some(frame_time) = note.get("time").and_then(Value::as_f64) else {
            continue;
        };
        let id = note
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("note")
            .to_string();
        let text = note
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let author = note
            .get("author")
            .and_then(Value::as_str)
            .unwrap_or("You")
            .to_string();
        let created = note.get("createdAt").and_then(Value::as_str).unwrap_or("");
        let tagged = format!("[{}] {}", format_moment(frame_time), text);
        if let Some(existing) = out.iter_mut().find(|m| m.text == tagged) {
            existing.frame_time_secs = Some(frame_time);
            existing.is_frame_note = true;
            existing.text = text;
            continue;
        }
        out.push(ChatMessage {
            id: format!("note-{id}"),
            sender: author.clone(),
            is_user: author.eq_ignore_ascii_case("you"),
            text,
            timestamp_label: format_iso_hhmm(created),
            frame_time_secs: Some(frame_time),
            is_frame_note: true,
            work_steps: Vec::new(),
            project_rev: None,
        });
    }

    out
}

/// The `notes {action:"reactions"}` call for one good or bad mark. A mark made while playing
/// covers the seconds before the press, as people mark a moment after it passed.
fn reaction_input(
    project_id: &str,
    time_secs: f64,
    kind: ReactionKind,
    playing: bool,
    scene_id: Option<&str>,
) -> Value {
    let lag = if playing { REACTION_MARK_LAG_SECS } else { 0.0 };
    let mut entry = json!({
        "kind": match kind {
            ReactionKind::Good => "good",
            ReactionKind::Bad => "bad",
        },
        "a": (time_secs - lag).max(0.0),
        "b": time_secs,
        "playing": playing,
    });
    if let Some(scene) = scene_id {
        entry["scene"] = json!(scene);
    }
    json!({ "action": "reactions", "project": project_id, "quiet": true, "entries": [entry] })
}

/// The person's saved good and bad marks, as ticks on the scrub bar (never the viewing log).
fn project_reaction_marks(agent_state: &AgentState) -> Vec<ReactionMark> {
    kino_agent::reactions::reaction_marks(agent_state)
        .iter()
        .filter_map(|mark| {
            let kind = match mark.get("kind").and_then(Value::as_str)? {
                "good" => ReactionKind::Good,
                "bad" => ReactionKind::Bad,
                _ => return None,
            };
            let start = mark.get("a").and_then(Value::as_f64)?;
            let end = mark.get("b").and_then(Value::as_f64).unwrap_or(start);
            Some(ReactionMark {
                id: mark.get("id").and_then(Value::as_str)?.to_string(),
                time_secs: start,
                end_secs: (end > start).then_some(end),
                kind,
                scene_id: mark
                    .get("scene")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        })
        .collect()
}

/// Open notes pinned on a spot of the frame, placed as 0..1 of a `width` x `height` picture.
fn project_stage_notes(agent_state: &AgentState, width: u32, height: u32) -> Vec<PinnedStageNote> {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    agent_state
        .notes
        .iter()
        .filter(|note| note.get("status").and_then(Value::as_str) != Some("resolved"))
        .filter_map(|note| {
            let time_secs = note.get("time").and_then(Value::as_f64)?;
            let coord = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64);
            let area = note.get("area");
            let (x, y) = match note.get("point") {
                Some(p) => (coord(p, "x")?, coord(p, "y")?),
                None => {
                    let a = area?;
                    (
                        coord(a, "x")? + coord(a, "width").unwrap_or(1.0) / 2.0,
                        coord(a, "y")? + coord(a, "height").unwrap_or(1.0) / 2.0,
                    )
                }
            };
            // A layer's box (wider than the clicked spot) is outlined; a bare spot is not.
            let size = area
                .and_then(|a| Some((coord(a, "width")?, coord(a, "height")?)))
                .filter(|(aw, ah)| *aw > 1.0 || *ah > 1.0);
            Some(PinnedStageNote {
                id: note.get("id").and_then(Value::as_str)?.to_string(),
                time_secs,
                x_norm: (x as f32 / w).clamp(0.0, 1.0),
                y_norm: (y as f32 / h).clamp(0.0, 1.0),
                w_norm: size.map(|(aw, _)| (aw as f32 / w).clamp(0.0, 1.0)),
                h_norm: size.map(|(_, ah)| (ah as f32 / h).clamp(0.0, 1.0)),
                layer_name: None,
                text: note
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                status: note
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("open")
                    .to_string(),
                urgent: note.get("urgent").and_then(Value::as_bool) == Some(true),
            })
        })
        .collect()
}

/// The notes lifecycle for the chat view: each frame note's state (linked to its chat message),
/// the stopped edits and the material needs not finished yet.
fn project_notes_view(agent_state: &AgentState, messages: &[ChatMessage]) -> NotesView {
    let str_of = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
    let mut notes = Vec::new();
    for note in &agent_state.notes {
        let (Some(id), Some(time)) = (str_of(note, "id"), note.get("time").and_then(Value::as_f64))
        else {
            continue;
        };
        let text = str_of(note, "text").unwrap_or_default();
        let own = format!("note-{id}");
        let Some(message) = messages.iter().find(|m| {
            m.id == own || (m.is_frame_note && m.frame_time_secs == Some(time) && m.text == text)
        }) else {
            continue;
        };
        notes.push(NoteRow {
            id,
            message_id: message.id.clone(),
            status: NoteStatus::of(
                note.get("status").and_then(Value::as_str),
                note.get("channelAt").is_some_and(|v| !v.is_null()),
            ),
            always: note.get("always").and_then(Value::as_bool) == Some(true),
        });
    }

    let stopped = agent_state
        .stopped
        .iter()
        .filter_map(|item| {
            let id = str_of(item, "id")?;
            let note_text = str_of(item, "noteId").and_then(|nid| {
                agent_state
                    .notes
                    .iter()
                    .find(|n| n.get("id").and_then(Value::as_str) == Some(nid.as_str()))
                    .and_then(|n| str_of(n, "text"))
            });
            Some(StoppedEdit {
                id,
                summary: str_of(item, "summary").unwrap_or_else(|| "an edit".to_string()),
                agent: str_of(item, "agent")
                    .filter(|a| !a.trim().is_empty())
                    .unwrap_or_else(|| "the agent".to_string()),
                note_text,
            })
        })
        .collect();

    let needs = kino_agent::needs::open_needs(agent_state)
        .iter()
        .filter_map(|need| {
            let id = str_of(need, "id")?;
            let mut options: Vec<NeedOption> = need
                .get("options")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .enumerate()
                        .map(|(i, o)| NeedOption {
                            number: i + 1,
                            label: str_of(o, "do").unwrap_or_default(),
                            cost: str_of(o, "cost").unwrap_or_default(),
                            recommended: o.get("recommended").and_then(Value::as_bool)
                                == Some(true),
                        })
                        .collect()
                })
                .unwrap_or_default();
            options.sort_by_key(|o| !o.recommended);
            let answer = need.get("answer");
            let answered = match answer.and_then(|a| a.get("kind")).and_then(Value::as_str) {
                None => None,
                Some("have") => Some("Provided".to_string()),
                Some("drop") => Some("Skipped".to_string()),
                Some(_) => {
                    let n = answer
                        .and_then(|a| a.get("option"))
                        .and_then(Value::as_u64)
                        .unwrap_or(1) as usize;
                    Some(
                        options
                            .iter()
                            .find(|o| o.number == n)
                            .map(|o| o.label.clone())
                            .unwrap_or_else(|| format!("Option {n}")),
                    )
                }
            };
            Some(MaterialNeed {
                id,
                ask: str_of(need, "ask").unwrap_or_default(),
                options,
                answered,
            })
        })
        .collect();

    NotesView {
        notes,
        stopped,
        needs,
    }
}

/// One plain line for a turn: how much it changed, or that it only looked.
fn turn_summary(changes: u64, saves: usize, reverted: bool) -> String {
    let line = match (changes, saves) {
        (0, 0) => "No changes".to_string(),
        (0, 1) | (1, _) => "1 change".to_string(),
        (0, n) => format!("{n} changes"),
        (n, _) => format!("{n} changes"),
    };
    if reverted {
        format!("{line}, undone")
    } else {
        line
    }
}

/// The frames the agent rendered to look at, by turn index: each saved look (`look` keeps the
/// newest per scene, with when it looked) goes to the last turn that started before it.
fn looks_by_turn(agent_state: &AgentState, doc: &Document) -> HashMap<usize, Vec<InspectedFrame>> {
    let starts: Vec<u64> = agent_state
        .turns
        .iter()
        .map(|t| iso_epoch_secs(&t.started_at).unwrap_or(0) * 1000)
        .collect();
    let scene_name = |id: &str| {
        doc.scenes
            .iter()
            .position(|s| s.id == id)
            .map(|i| {
                let name = doc.scenes[i].name.trim();
                if name.is_empty() {
                    format!("Scene {}", i + 1)
                } else {
                    name.to_string()
                }
            })
            .unwrap_or_default()
    };
    let mut by_turn: HashMap<usize, Vec<InspectedFrame>> = HashMap::new();
    for look in agent_state.looks.values() {
        let Some(at) = look.get("at").and_then(Value::as_u64) else {
            continue;
        };
        let Some(turn_idx) = starts.iter().rposition(|start| *start <= at) else {
            continue;
        };
        let mode = look.get("mode").and_then(Value::as_str).unwrap_or("look");
        let frames = look.get("frames").and_then(Value::as_array);
        let list = by_turn.entry(turn_idx).or_default();
        for frame in frames.into_iter().flatten().take(12) {
            let (Some(scene_id), Some(time)) = (
                frame.get("scene").and_then(Value::as_str),
                frame.get("time").and_then(Value::as_f64),
            ) else {
                continue;
            };
            list.push(InspectedFrame {
                label: scene_name(scene_id),
                time_secs: time,
                note: mode.to_string(),
                scene_id: scene_id.to_string(),
            });
        }
    }
    for list in by_turn.values_mut() {
        list.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
        list.truncate(12);
    }
    by_turn
}

/// The ids of the layers a turn's saves added or changed, each once, in save order.
fn turn_layer_ids(turn: &kino_store::AgentTurn) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in turn
        .edits
        .iter()
        .filter_map(|e| e.get("layers").and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
    {
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_string());
        }
    }
    ids
}

fn project_activity_turns(agent_state: &AgentState, doc: &Document) -> Vec<ActivityTurn> {
    let now = now_epoch_ms() / 1000;
    // Undo takes back the newest turn that changed the video, so only that row offers it.
    let undo_idx = agent_state
        .turns
        .iter()
        .rposition(|t| !t.edits.is_empty() && t.reverted != Some(true));
    let mut looks = looks_by_turn(agent_state, doc);
    agent_state
        .turns
        .iter()
        .enumerate()
        .rev()
        .take(24)
        .map(|(idx, turn)| {
            let changes: u64 = turn
                .edits
                .iter()
                .filter_map(|e| e.get("ops").and_then(Value::as_u64))
                .sum();
            let calls: Vec<ToolCallItem> = turn
                .edits
                .iter()
                .enumerate()
                .map(|(cidx, edit)| {
                    let summary = edit
                        .get("summary")
                        .or_else(|| edit.get("verb"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| match edit.get("ops").and_then(Value::as_u64) {
                            Some(1) => "Saved 1 change".to_string(),
                            Some(n) => format!("Saved {n} changes"),
                            None => "Saved the video".to_string(),
                        });
                    let tool_name = edit
                        .get("verb")
                        .and_then(Value::as_str)
                        .unwrap_or("edit")
                        .to_string();
                    let detail = edit
                        .get("detail")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    ToolCallItem {
                        id: format!("{}-{}", turn.id, cidx),
                        agent_index: 0,
                        summary,
                        tool_name,
                        detail,
                        duration_label: String::new(),
                        can_see: false,
                        can_undo: turn.reverted != Some(true),
                        inspected_frames: Vec::new(),
                    }
                })
                .collect();

            ActivityTurn {
                id: turn.id.clone(),
                number: (idx + 1) as u32,
                summary: turn_summary(changes, turn.edits.len(), turn.reverted == Some(true)),
                timestamp_label: friendly_updated_label(&turn.last_call_at, now),
                // Open only a turn whose saves say what they did; a bare count adds nothing.
                expanded: idx + 1 == agent_state.turns.len()
                    && turn.edits.iter().any(|e| e.get("summary").is_some()),
                can_undo: undo_idx == Some(idx),
                calls,
                can_revert: !turn.edits.is_empty() && turn.reverted != Some(true),
                changed_layer_ids: turn_layer_ids(turn),
                after_rev: turn
                    .edits
                    .last()
                    .and_then(|e| e.get("after"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                looked: looks.remove(&idx).unwrap_or_default(),
            }
        })
        .collect()
}

fn project_stops(agent_state: &AgentState, settings: &DashboardSettings) -> Vec<StopCheckpoint> {
    let parsed = parse_stops(agent_state);
    let defs = [
        ("checkpoint-board", "board", "Storyboard"),
        ("checkpoint-rough", "rough", "Rough cut"),
        ("checkpoint-color", "color", "Color"),
        ("checkpoint-sound", "sound", "Sound"),
    ];
    defs.iter()
        .map(|(policy_key, kind_str, label)| {
            let enabled = settings.policy_for(policy_key) == ApprovalPolicy::Ask;
            let reached = parsed.iter().any(|s| s.kind.as_str() == *kind_str)
                || agent_state.stops.iter().any(|s| {
                    s.get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(|k| k.eq_ignore_ascii_case(kind_str))
                });
            StopCheckpoint {
                id: format!("stop-{kind_str}"),
                label: (*label).to_string(),
                enabled,
                reached,
            }
        })
        .collect()
}

fn project_media_items(records: Vec<kino_store::MediaRecord>, project_id: &str) -> Vec<MediaItem> {
    records
        .into_iter()
        .filter(|rec| kino_store::media_allowed_in(rec, project_id))
        .map(|rec| {
            let name = rec.name.clone().unwrap_or_else(|| rec.id.clone());
            let kind_label = if name.ends_with(".riv") {
                "Animated vector (.riv)".to_string()
            } else if let Some(mime) = &rec.mime {
                if mime.starts_with("audio/") {
                    "Audio".to_string()
                } else if mime.starts_with("video/") {
                    "Video".to_string()
                } else if mime.starts_with("image/") {
                    "Image".to_string()
                } else {
                    "Media".to_string()
                }
            } else {
                "Media".to_string()
            };
            // A picture has no length, and a length under a second is not worth a "0:00".
            let dur = rec
                .extra
                .get("duration")
                .and_then(Value::as_f64)
                .filter(|d| *d >= 1.0 && kind_label != "Image")
                .map(format_short_time)
                .unwrap_or_default();
            let size_label = rec.size.map(format_bytes).unwrap_or_default();
            MediaItem {
                id: rec.id,
                name,
                kind_label,
                duration_label: dur,
                size_label,
            }
        })
        .collect()
}

async fn project_renders(
    service: &AgentService,
    project_id: &str,
    asked: &VecDeque<String>,
) -> (Vec<RenderRecord>, Option<ActiveRender>) {
    let jobs = service.render_jobs().read().await;
    let mut records = Vec::new();
    let mut active: Option<ActiveRender> = None;

    for job in jobs.values() {
        if job.get("projectId").and_then(Value::as_str) != Some(project_id) {
            continue;
        }
        let id = job
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let format = job
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("mp4")
            .to_ascii_uppercase();
        let quality = job
            .get("quality")
            .and_then(Value::as_str)
            .unwrap_or("draft");
        let format_label = format!("{} {}", qual_label(quality), format);
        let status = job.get("status").and_then(Value::as_str).unwrap_or("");
        if matches!(status, "queued" | "running") {
            let mut render = ActiveRender {
                format_label: format_label.clone(),
                project_id: project_id.to_string(),
                path: event_words(job, "outputPath"),
                takes_stage: quality == "final" || asked.contains(&id),
                ..ActiveRender::default()
            };
            if let Some(now) = kino_agent::render::running_progress(&id) {
                render.set_frames(now.completed as u64, now.total as u64, now.eta_seconds);
            }
            active = Some(render);
            continue;
        }
        let output_path = job
            .get("outputPath")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let bytes = job
            .get("artifact")
            .and_then(|a| a.get("bytes"))
            .and_then(Value::as_u64)
            .or_else(|| fs::metadata(&output_path).ok().map(|m| m.len()));
        let at = job
            .get("finishedAt")
            .or_else(|| job.get("queuedAt"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let created_label = if at.is_empty() {
            String::new()
        } else {
            format_iso_hhmm(&at)
        };

        records.push((
            at,
            RenderRecord {
                id,
                format_label,
                output_path,
                size_label: bytes.map(format_bytes).unwrap_or_default(),
                created_label,
                succeeded: status == "completed",
            },
        ));
    }
    // Newest first: a render link opens the latest file.
    records.sort_by(|a, b| b.0.cmp(&a.0));

    (
        records.into_iter().map(|(_, record)| record).collect(),
        active,
    )
}

async fn project_share_links(
    service: &AgentService,
    project_id: &str,
    session_urls: &HashMap<String, String>,
) -> Vec<ShareLinkItem> {
    let Ok(grants) = service.shares().list(project_id).await else {
        return Vec::new();
    };
    grants
        .into_iter()
        .filter(|g| g.revoked_at.is_none())
        .map(|g| ShareLinkItem {
            id: g.id.clone(),
            label: if g.label.is_empty() {
                "Share link".to_string()
            } else {
                g.label
            },
            role_label: role_display_label(g.role).to_string(),
            url: session_urls
                .get(&g.id)
                .cloned()
                .unwrap_or_else(|| format!("Share link {}", &g.id[..g.id.len().min(8)])),
        })
        .collect()
}

pub(crate) fn storyboard_from_document(doc: &Document) -> Vec<StoryboardShot> {
    if let Some(board) = &doc.board {
        return board
            .shots
            .iter()
            .enumerate()
            .map(|(idx, shot)| StoryboardShot {
                id: shot.id.clone(),
                index: idx + 1,
                title: if shot.why.trim().is_empty() {
                    format!("Shot {}", idx + 1)
                } else {
                    shot.why.clone()
                },
                duration_secs: shot.dur.max(0.1),
                note: None,
                selected: idx == 0,
            })
            .collect();
    }
    // Hide the auto-created empty starter scene until a storyboard, a second scene, or a real
    // layer exists so the timeline tracks stay cleanly empty before editing starts.
    if doc.scenes.len() <= 1 && doc.scenes.iter().all(|s| s.layers.is_empty()) {
        return Vec::new();
    }
    doc.scenes
        .iter()
        .enumerate()
        .map(|(idx, scene)| StoryboardShot {
            id: scene.id.clone(),
            index: idx + 1,
            title: if scene.name.trim().is_empty() {
                format!("Scene {}", idx + 1)
            } else {
                scene.name.clone()
            },
            duration_secs: scene.duration.max(0.1),
            note: None,
            selected: idx == 0,
        })
        .collect()
}

fn extract_brief_summary(state: &AgentState) -> String {
    // The person's newest message (brief.fields.ask), else the message line.
    let brief = kino_agent::brief::load_brief(state);
    brief
        .asks
        .last()
        .map(|ask| ask.text.clone())
        .or_else(|| brief.fields.get("message").map(|line| line.text.clone()))
        .unwrap_or_default()
}

/// How far the plan has come: steps ticked off, all steps, and the first step not done.
fn extract_plan_progress(state: &AgentState) -> Option<PlanProgress> {
    let steps = &state.plan.steps;
    let total = steps.len();
    if total == 0 {
        return None;
    }
    let done_flags: Vec<bool> = steps.iter().map(|s| s["done"] == true).collect();
    let done = done_flags.iter().filter(|d| **d).count();
    let names = extract_plan_steps(state);
    let current = done_flags
        .iter()
        .position(|d| !d)
        .and_then(|i| names.get(i).cloned())
        .unwrap_or_default();
    let items: Vec<PlanStepItem> = names
        .iter()
        .enumerate()
        .map(|(i, text)| PlanStepItem {
            text: text.clone(),
            done: done_flags.get(i).copied().unwrap_or(false),
        })
        .collect();
    let board_passed = state.stops.iter().any(|s| {
        s.get("kind").and_then(Value::as_str) == Some("board")
            && matches!(
                s.get("status").and_then(Value::as_str),
                Some("approved" | "approved_with_notes" | "allowed" | "no_person")
            )
    });
    let has_brief = state.brief.as_ref().is_some_and(|b| {
        b.get("rev")
            .and_then(Value::as_f64)
            .is_some_and(|r| r != 0.0)
    });
    let awaiting_approval =
        has_brief && done == 0 && state.plan.approved_at.is_none() && !board_passed;
    Some(PlanProgress {
        done,
        total,
        current,
        awaiting_approval,
        steps: items,
    })
}

fn extract_plan_steps(state: &AgentState) -> Vec<String> {
    state
        .plan
        .steps
        .iter()
        .filter_map(|step| {
            step.as_str()
                .map(ToString::to_string)
                .or_else(|| {
                    step.get("text")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .or_else(|| {
                    step.get("title")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
        })
        .collect()
}

pub(crate) fn scenes_from_document(doc: &Document) -> Vec<SceneSummary> {
    doc.scenes
        .iter()
        .enumerate()
        .map(|(idx, s)| SceneSummary {
            id: s.id.clone(),
            name: if s.name.trim().is_empty() {
                format!("Scene {}", idx + 1)
            } else {
                s.name.clone()
            },
            duration_secs: s.duration.max(0.1),
            empty: s.layers.is_empty()
                && matches!(&s.background, kino_schema::Paint::Solid(c) if c.eq_ignore_ascii_case("#ffffff")),
        })
        .collect()
}

fn project_needs_items(
    service: &AgentService,
    project_id: &str,
    agent_state: &AgentState,
) -> Vec<NeedsItem> {
    let mut out = pending_approvals(service, Some(project_id));
    out.extend(waiting_questions(project_id, agent_state));
    out
}

/// The permissions agents wait for, in one project or in all (kept in memory by the engine).
fn pending_approvals(service: &AgentService, project_id: Option<&str>) -> Vec<NeedsItem> {
    service
        .dashboard_state()
        .approvals(project_id)
        .into_iter()
        .filter(|a| a.status == "pending")
        .filter_map(|a| Some((a.project_id.clone()?, a)))
        .map(|(project_id, a)| NeedsItem {
            label: approval_question(&a),
            id: a.id,
            detail: String::new(),
            kind: "approval".to_string(),
            project_id,
            elsewhere: false,
            options: Vec::new(),
        })
        .collect()
}

/// Material an agent asked for and edits it was stopped from making, in the open project.
fn notes_needs(project_id: &str, notes_view: &NotesView) -> Vec<NeedsItem> {
    let item = |id: &str, label: &str, kind: &str, detail: &str| NeedsItem {
        id: id.to_string(),
        label: label.to_string(),
        detail: detail.to_string(),
        kind: kind.to_string(),
        project_id: project_id.to_string(),
        elsewhere: false,
        options: Vec::new(),
    };
    let asked = notes_view.needs.iter().filter(|n| n.answered.is_none());
    asked
        .map(|need| item(&need.id, &need.ask, "material", "Material"))
        .chain(
            notes_view
                .stopped
                .iter()
                .map(|edit| item(&edit.id, &edit.summary, "stopped", "Stopped")),
        )
        .collect()
}

fn value_id(item: &Value) -> &str {
    item.get("id").and_then(Value::as_str).unwrap_or("")
}

fn notes_stop_ask(stop: &Value) -> &str {
    stop.get("reason")
        .or_else(|| stop.get("question"))
        .and_then(Value::as_str)
        .unwrap_or("Checkpoint review requested")
}

/// The stop and the rounds of options one project waits on.
fn waiting_questions(project_id: &str, agent_state: &AgentState) -> Vec<NeedsItem> {
    let item = |id: String, label: String, detail: String, kind: &str| NeedsItem {
        id,
        label,
        detail,
        kind: kind.to_string(),
        project_id: project_id.to_string(),
        elsewhere: false,
        options: Vec::new(),
    };
    let mut out = Vec::new();
    if let Some(stop) = waiting_stop(agent_state) {
        let detail = format!("Checkpoint: {}", stop.kind.as_str());
        out.push(item(stop.id, stop.question, detail, "stop"));
    } else if let Some(stop) = open_notes_stop(agent_state) {
        out.push(item(
            value_id(stop).to_string(),
            notes_stop_ask(stop).to_string(),
            "Checkpoint".to_string(),
            "stop",
        ));
    }
    for round in list_tries(agent_state)
        .into_iter()
        .filter(|r| r.get("status").and_then(Value::as_str) == Some("waiting"))
    {
        let text = |key: &str, or: &str| {
            round
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or(or)
                .to_string()
        };
        let options = round
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|option| {
                option
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Option")
                    .to_string()
            })
            .collect();
        out.push(NeedsItem {
            options,
            ..item(
                value_id(&round).to_string(),
                text("question", "Pick a direction"),
                "Waiting for your pick".to_string(),
                &text("kind", "try"),
            )
        });
    }
    out
}

fn project_viewer_comments(agent_state: &AgentState) -> Vec<ViewerComment> {
    agent_state
        .notes
        .iter()
        .enumerate()
        .filter(|(_, n)| {
            n.get("comment").and_then(Value::as_bool).unwrap_or(false)
                || n.get("author")
                    .and_then(Value::as_str)
                    .is_some_and(|a| !a.eq_ignore_ascii_case("you"))
        })
        .map(|(idx, n)| ViewerComment {
            id: n
                .get("id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("vc-{idx}")),
            author: n
                .get("author")
                .and_then(Value::as_str)
                .unwrap_or("Reviewer")
                .to_string(),
            text: n
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            time_secs: n.get("time").and_then(Value::as_f64).unwrap_or(0.0),
            resolved: n.get("resolved").and_then(Value::as_bool).unwrap_or(false),
        })
        .collect()
}

/// The app an agent runs in, from the MCP client name it connected with ("claude-code",
/// "codex-mcp-client", "Antigravity"); empty for any other client.
fn agent_app_label(kind: &str) -> &'static str {
    let kind = kind.to_ascii_lowercase();
    if kind.contains("claude") {
        "Claude Code"
    } else if kind.contains("codex") {
        "Codex"
    } else if kind == "agy" || kind.contains("antigravity") {
        "Antigravity"
    } else {
        ""
    }
}

/// An agent's newest finished calls, newest first, for its crew card.
fn recent_call_chips(calls: &[kino_agent::crew::CrewCall], agent_id: &str) -> Vec<CrewCallChip> {
    calls
        .iter()
        .rev()
        .filter(|call| call.agent_id == agent_id)
        .take(CREW_RECENT_SHOWN)
        .map(|call| CrewCallChip {
            verb: call.verb.clone(),
            ok: call.ok,
            why: call.why.clone().unwrap_or_default(),
        })
        .collect()
}

/// Saved references shown while the agent studies (each reads one small record file).
const STUDYING_SAVED_SHOWN: usize = 4;

/// What the agent studies: the newest turn's inspire finds, and the project's saved references.
#[cfg(test)]
fn studying_view(data_dir: &Path, agent_state: &AgentState) -> StudyingView {
    studying_view_cached(&mut StudyingCache::default(), data_dir, agent_state)
}

/// Cached version of `studying_view` used on every bridge sync tick: reuses parsed reference
/// records and strip paths keyed by file size/mtime so idle ticks perform zero extra JSON parses.
fn studying_view_cached(
    cache: &mut StudyingCache,
    data_dir: &Path,
    agent_state: &AgentState,
) -> StudyingView {
    let mut found: Vec<FoundRef> = agent_state
        .turns
        .last()
        .and_then(|turn| turn.extra.get(kino_agent::inspire::TURN_FOUND_KEY))
        .and_then(Value::as_array)
        .map(|searches| {
            let mut seen = HashSet::new();
            searches
                .iter()
                .rev()
                .filter_map(|search| search.get("refs").and_then(Value::as_array))
                .flatten()
                .filter_map(|r| {
                    let id = r.get("id").and_then(Value::as_str)?;
                    seen.insert(id.to_string()).then(|| FoundRef {
                        id: id.to_string(),
                        title: r
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or(id)
                            .to_string(),
                        maker: r
                            .get("maker")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        length_label: r
                            .get("duration")
                            .and_then(Value::as_f64)
                            .filter(|d| *d > 0.0)
                            .map(format_short_time)
                            .unwrap_or_default(),
                        sound: r.get("sound").and_then(Value::as_bool).unwrap_or(false),
                        taste: None,
                    })
                })
                .take(6)
                .collect()
        })
        .unwrap_or_default();
    // A found sound can be marked use or no once it is measured; its mark comes from the taste.
    let sound_ids: Vec<String> = found
        .iter()
        .filter(|f| f.sound)
        .map(|f| f.id.clone())
        .collect();
    if !sound_ids.is_empty() {
        let marks = cache.sound_marks_for(data_dir, &sound_ids);
        for (found, (measured, taste)) in found.iter_mut().filter(|f| f.sound).zip(marks) {
            found.sound = measured;
            found.taste = taste;
        }
    }

    let refs_obj = agent_state.extra.get("references");
    let saved_ids: Vec<String> = refs_obj
        .and_then(|r| r.get("saved"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default();
    let keys_map = refs_obj
        .and_then(|r| r.get("keys"))
        .and_then(Value::as_object);
    let takes_map = refs_obj
        .and_then(|r| r.get("takes"))
        .and_then(Value::as_object);
    let studied_list = refs_obj
        .and_then(|r| r.get("studied"))
        .and_then(Value::as_array);

    let saved = saved_ids
        .iter()
        .rev()
        .take(STUDYING_SAVED_SHOWN)
        .map(|id| {
            let key = keys_map.and_then(|map| {
                map.iter()
                    .find(|(_, v)| v.as_str() == Some(id.as_str()))
                    .map(|(k, _)| k.as_str())
            });
            let (record_title, strip_path) = cache.resolve_ref(data_dir, id, key);
            let title = record_title
                .or_else(|| key.map(ToString::to_string))
                .unwrap_or_else(|| id.clone());
            let take = takes_map
                .and_then(|map| map.get(id))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let studied = studied_list
                .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(id.as_str())));
            SavedRefView {
                id: id.clone(),
                title,
                take,
                strip_path,
                studied,
            }
        })
        .collect();
    StudyingView { found, saved }
}

fn scan_installed_stage_packs(data_dir: &Path) -> Vec<InstalledStagePack> {
    let root = data_dir.join("stage-themes");
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let manifest_path = dir.join("manifest.json");
        let Ok(raw) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let id = val
            .get("id")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                dir.file_name()
                    .and_then(|s| s.to_str())
                    .map(ToString::to_string)
            })
            .unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let name = val
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_string();
        let tagline = val
            .get("tagline")
            .and_then(Value::as_str)
            .unwrap_or("Installed stage theme")
            .to_string();
        let placeholder = val
            .get("placeholder")
            .and_then(Value::as_str)
            .unwrap_or("describe what you want to make...")
            .to_string();
        let cta = val
            .get("cta")
            .and_then(Value::as_str)
            .unwrap_or("Roll")
            .to_string();
        let dock = val
            .get("dock")
            .and_then(Value::as_str)
            .map(|d| match d {
                "split-islands" => DockLayout::SplitIslands,
                "two-tier-console" => DockLayout::TwoTierConsole,
                "sculpted-cradle" => DockLayout::SculptedCradle,
                "whisper-rail" => DockLayout::WhisperRail,
                _ => DockLayout::TahoeGlass,
            })
            .unwrap_or(DockLayout::TahoeGlass);
        let size_bytes = directory_size_bytes(&dir);
        out.push(InstalledStagePack {
            id,
            name,
            tagline,
            placeholder,
            cta,
            dock,
            left_aligned: false,
            accent_hex: 0x8ab4f8,
            scrim_pct: 22,
            builtin: false,
            easter_egg: false,
            size_bytes,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn build_synced_settings(
    dash: &kino_schema::DashboardSettings,
    data_dir: &Path,
    storage: &CachedStorageSnapshot,
    active_stage_theme_id: &str,
    persisted_theme_mode: Option<ThemeMode>,
    persisted_theme_preference: Option<ThemePreference>,
    share_links: &[ShareLinkItem],
) -> SettingsState {
    let mut s = SettingsState::default();
    if let Some(m) = persisted_theme_mode {
        s.theme_mode = m;
    }
    if let Some(p) = persisted_theme_preference {
        s.theme_preference = p;
    }
    s.app_icon = dash.appearance.app_icon;
    s.stage_theme_id = active_stage_theme_id.to_string();
    s.pinned_stage_id = dash.appearance.pinned_stage_id.clone();
    s.dock_layout = dock_layout_from_schema(dash.appearance.dock_layout);
    s.scrim_pct = dash.appearance.scrim_opacity.min(70) as u8;
    s.stage_mode = match dash.appearance.stage_mode {
        SchemaStageMode::Rotate => StageBackgroundMode::Rotate,
        SchemaStageMode::Pinned => StageBackgroundMode::Pinned,
        SchemaStageMode::Plain => StageBackgroundMode::Plain,
    };
    s.stage_motion = match dash.appearance.stage_motion {
        SchemaStageMotion::Ambient => StageMotionMode::Ambient,
        SchemaStageMotion::Still => StageMotionMode::Still,
    };
    s.easter_eggs = dash.appearance.easter_eggs;
    s.unlocked_stages = dash.appearance.unlocked_stages.clone();
    s.disabled_stages = dash.appearance.disabled_stages.clone();
    s.installed_stage_packs = storage.installed_stage_packs.clone();

    s.selected_agent_app = ProviderKind::parse(&dash.agents.app)
        .map(|p| p.label().to_string())
        .unwrap_or_else(|| "Claude Code".to_string());
    s.agent_tools_read = dash.agents.tools == AgentTools::Read;
    s.agent_models = dash.agents.models.clone();
    s.agent_efforts = dash.agents.efforts.clone();
    s.channels_enabled = dash.channels;
    s.web_media_search = dash.sounds.search;
    s.freesound_key = dash.sounds.freesound_key.clone().unwrap_or_default();

    let stop_enabled = |key: &str| {
        dash.approvals
            .get(key)
            .copied()
            .unwrap_or(ApprovalPolicy::Ask)
            == ApprovalPolicy::Ask
    };
    s.stop_on_storyboard = stop_enabled("checkpoint-board");
    s.stop_on_rough_cut = stop_enabled("checkpoint-rough");
    s.stop_on_color = stop_enabled("checkpoint-color");
    s.stop_on_sound = stop_enabled("checkpoint-sound");
    s.skip_board_under = dash.limits.skip_board_under as u32;
    s.skip_rough_under = dash.limits.skip_rough_under as u32;
    s.skip_color_under = dash.limits.skip_color_under as u32;
    s.skip_sound_under = dash.limits.skip_sound_under as u32;

    let pol_str = |key: &str| -> String {
        match dash
            .approvals
            .get(key)
            .copied()
            .unwrap_or(ApprovalPolicy::Ask)
        {
            ApprovalPolicy::Allow => "allow",
            ApprovalPolicy::Deny => "deny",
            ApprovalPolicy::Ask => "ask",
        }
        .to_string()
    };
    s.approval_final_render = pol_str("final-render");
    s.approval_large_import = pol_str("large-import");
    s.approval_delete_scene = pol_str("delete-scene");
    s.approval_delete_project = pol_str("delete-project");
    s.approval_overwrite_export = pol_str("overwrite-export");
    s.approval_share_link = pol_str("share-link");
    s.approval_crew_budget = pol_str("crew-budget");
    s.limit_final_render_frames = dash.limits.final_render_frames as u32;
    s.limit_import_mb = dash.limits.import_megabytes as u32;

    s.export_format = match dash.exports.format {
        ExportFormat::Mp4 => "mp4",
        ExportFormat::Webm => "webm",
        ExportFormat::Mov => "mov",
        ExportFormat::Gif => "gif",
    }
    .to_string();
    s.export_aspect = dash.exports.aspect.clone();
    s.export_resolution = dash.exports.resolution.clone();
    s.export_fps = dash.exports.fps.as_f64().round().max(1.0) as u32;
    s.export_folder = dash.exports.folder.clone();
    s.export_quality = match dash.exports.video_quality {
        VideoQuality::Small => "small",
        VideoQuality::Standard => "standard",
        VideoQuality::High => "high",
    }
    .to_string();
    s.export_encoder = match dash.exports.video_encoder {
        VideoEncoder::Auto => "auto".to_string(),
        VideoEncoder::Videotoolbox => "videotoolbox".to_string(),
        VideoEncoder::Software => "software".to_string(),
        other => format!("{other:?}").to_ascii_lowercase(),
    };
    s.export_preset = format!(
        "{} {} ({})",
        match dash.exports.video_quality {
            VideoQuality::High => "Final",
            VideoQuality::Small => "Compact",
            VideoQuality::Standard => "Standard",
        },
        s.export_format.to_ascii_uppercase(),
        s.export_resolution
    );

    s.render_gpu = dash.compute.graphics.clone();
    s.render_frames_at_once = match dash.compute.frames_at_once {
        FramesAtOnce::Auto(_) => 0,
        FramesAtOnce::Count(n) => n as u8,
    };
    s.render_free_mem_pct = dash.compute.keep_free_percent as u8;
    s.max_helper_agents = dash.compute.max_helper_agents.clamp(1, 6);
    s.render_draft_size = dash.compute.draft_width as u16;
    s.preview_cache_enabled = dash.compute.preview_cache;
    s.frame_cache_mb = dash.compute.frame_cache_megabytes as u32;
    s.render_cache_mb = dash.compute.render_cache_megabytes as u32;
    s.preview_cache_mb = dash.compute.preview_cache_megabytes as u32;
    s.ffmpeg_ok = storage.ffmpeg_ok;
    s.ffprobe_ok = storage.ffprobe_ok;
    s.gifski_ok = storage.gifski_ok;

    s.notify_quiet = dash.notify.quiet;
    s.notify_needs_you = dash.notify.needs_you;
    s.trackpad_taps = dash.notify.taps;
    kino_platform::set_taps_wanted(s.trackpad_taps);

    s.storage_path = data_dir.display().to_string();
    s.storage_used_label = format_bytes(storage.storage_bytes);
    s.preview_cache_used_bytes = storage.preview_cache_used_bytes;
    s.frame_cache_used_bytes = storage.frame_cache_used_bytes;
    s.render_cache_used_bytes = storage.render_cache_used_bytes;
    s.share_links = share_links.to_vec();
    s
}

fn apply_ui_settings_to_schema(ui: &SettingsState, dst: &mut kino_schema::DashboardSettings) {
    dst.appearance.app_icon = ui.app_icon;
    dst.appearance.pinned_stage_id = ui.pinned_stage_id.clone();
    dst.appearance.dock_layout = dock_layout_to_schema(ui.dock_layout);
    dst.appearance.scrim_opacity = u64::from(ui.scrim_pct.min(70));
    dst.appearance.stage_mode = match ui.stage_mode {
        StageBackgroundMode::Rotate => SchemaStageMode::Rotate,
        StageBackgroundMode::Pinned => SchemaStageMode::Pinned,
        StageBackgroundMode::Plain => SchemaStageMode::Plain,
    };
    dst.appearance.stage_motion = match ui.stage_motion {
        StageMotionMode::Ambient => SchemaStageMotion::Ambient,
        StageMotionMode::Still => SchemaStageMotion::Still,
    };
    dst.appearance.easter_eggs = ui.easter_eggs;
    dst.appearance.unlocked_stages = ui.unlocked_stages.clone();
    dst.appearance.disabled_stages = ui.disabled_stages.clone();

    dst.agents.app = match ui.selected_agent_app.to_ascii_lowercase().as_str() {
        s if s.contains("codex") => "codex".to_string(),
        s if s.contains("antigravity") || s.contains("agy") => "agy".to_string(),
        _ => "claude-code".to_string(),
    };
    dst.agents.tools = if ui.agent_tools_read {
        AgentTools::Read
    } else {
        AgentTools::Kino
    };
    dst.agents.models = ui.agent_models.clone();
    dst.agents.efforts = ui.agent_efforts.clone();
    dst.channels = ui.channels_enabled;

    let set_stop =
        |map: &mut std::collections::BTreeMap<String, ApprovalPolicy>, key: &str, on: bool| {
            map.insert(
                key.to_string(),
                if on {
                    ApprovalPolicy::Ask
                } else {
                    ApprovalPolicy::Allow
                },
            );
        };
    set_stop(
        &mut dst.approvals,
        "checkpoint-board",
        ui.stop_on_storyboard,
    );
    set_stop(&mut dst.approvals, "checkpoint-rough", ui.stop_on_rough_cut);
    set_stop(&mut dst.approvals, "checkpoint-color", ui.stop_on_color);
    set_stop(&mut dst.approvals, "checkpoint-sound", ui.stop_on_sound);

    let parse_pol = |raw: &str| match raw {
        "allow" => ApprovalPolicy::Allow,
        "deny" => ApprovalPolicy::Deny,
        _ => ApprovalPolicy::Ask,
    };
    dst.approvals.insert(
        "final-render".to_string(),
        parse_pol(&ui.approval_final_render),
    );
    dst.approvals.insert(
        "large-import".to_string(),
        parse_pol(&ui.approval_large_import),
    );
    dst.approvals.insert(
        "delete-scene".to_string(),
        parse_pol(&ui.approval_delete_scene),
    );
    dst.approvals.insert(
        "delete-project".to_string(),
        parse_pol(&ui.approval_delete_project),
    );
    dst.approvals.insert(
        "overwrite-export".to_string(),
        parse_pol(&ui.approval_overwrite_export),
    );
    dst.approvals
        .insert("share-link".to_string(), parse_pol(&ui.approval_share_link));
    dst.approvals.insert(
        "crew-budget".to_string(),
        parse_pol(&ui.approval_crew_budget),
    );

    dst.limits.skip_board_under = u64::from(ui.skip_board_under).min(3600);
    dst.limits.skip_rough_under = u64::from(ui.skip_rough_under).min(3600);
    dst.limits.skip_color_under = u64::from(ui.skip_color_under).min(3600);
    dst.limits.skip_sound_under = u64::from(ui.skip_sound_under).min(3600);
    dst.limits.final_render_frames = u64::from(ui.limit_final_render_frames.clamp(1, 100_000));
    dst.limits.import_megabytes = u64::from(ui.limit_import_mb.clamp(1, 100_000));

    dst.exports.format = match ui.export_format.as_str() {
        "webm" => ExportFormat::Webm,
        "mov" => ExportFormat::Mov,
        "gif" => ExportFormat::Gif,
        _ => ExportFormat::Mp4,
    };
    dst.exports.aspect = ui.export_aspect.clone();
    dst.exports.resolution = ui.export_resolution.clone();
    dst.exports.fps =
        FrameRate::from_f64(f64::from(ui.export_fps.max(1))).unwrap_or(FrameRate::FPS_30);
    dst.exports.folder = ui.export_folder.clone();
    dst.exports.video_quality = match ui.export_quality.to_ascii_lowercase().as_str() {
        "small" | "smaller" => VideoQuality::Small,
        "high" => VideoQuality::High,
        _ => VideoQuality::Standard,
    };
    dst.exports.video_encoder = match ui.export_encoder.to_ascii_lowercase().as_str() {
        "software" | "software (cpu)" => VideoEncoder::Software,
        "videotoolbox" | "apple" | "apple hardware" => VideoEncoder::Videotoolbox,
        _ => VideoEncoder::Auto,
    };

    dst.compute.graphics = ui.render_gpu.clone();
    dst.compute.frames_at_once = if ui.render_frames_at_once == 0 {
        FramesAtOnce::Auto(FramesAtOnceAuto::Auto)
    } else {
        FramesAtOnce::Count(u32::from(ui.render_frames_at_once.clamp(1, 8)))
    };
    dst.compute.keep_free_percent = u64::from(ui.render_free_mem_pct.clamp(5, 60));
    dst.compute.max_helper_agents = ui.max_helper_agents.clamp(1, 6);
    dst.compute.draft_width = u32::from(ui.render_draft_size);
    dst.compute.preview_cache = ui.preview_cache_enabled;
    dst.compute.frame_cache_megabytes = u64::from(ui.frame_cache_mb.clamp(64, 65536));
    dst.compute.render_cache_megabytes = u64::from(ui.render_cache_mb.clamp(64, 65536));
    dst.compute.preview_cache_megabytes = u64::from(ui.preview_cache_mb.clamp(64, 65536));

    dst.notify.quiet = ui.notify_quiet;
    dst.notify.needs_you = ui.notify_needs_you;
    dst.notify.taps = ui.trackpad_taps;
    dst.sounds.search = ui.web_media_search;
    if !ui.freesound_key.trim().is_empty() {
        dst.sounds.freesound_key = Some(ui.freesound_key.trim().to_string());
    }
}

fn command_exists_in_path(bin: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        if dir.join(bin).is_file() {
            return true;
        }
    }
    false
}

fn install_stage_theme_from_folder(data_dir: &Path, src: &Path) -> Result<String, String> {
    if !src.is_dir() {
        return Err(format!("Folder not found: {}", src.display()));
    }
    let manifest_path = src.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|_| "That folder does not contain a manifest.json file.".to_string())?;
    let val: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid manifest.json: {e}"))?;
    let id = val
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "manifest.json is missing an id field.".to_string())?;
    if !kino_schema::is_valid_stage_id(id) {
        return Err(format!("Background pack id \"{id}\" is not valid."));
    }
    let name = val
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();

    let dest = data_dir.join("stage-themes").join(id);
    fs::create_dir_all(&dest).map_err(|e| format!("Could not create pack folder: {e}"))?;
    for entry in fs::read_dir(src).map_err(|e| format!("Could not read folder: {e}"))? {
        let entry = entry.map_err(|e| format!("Read entry error: {e}"))?;
        let p = entry.path();
        if p.is_file()
            && let Some(fname) = p.file_name()
        {
            fs::copy(&p, dest.join(fname))
                .map_err(|e| format!("Could not copy {}: {e}", p.display()))?;
        }
    }
    Ok(name)
}

async fn install_curated_stage_pack(
    data_dir: &Path,
    id: &str,
    repo: &str,
    subpath: &str,
) -> Result<String, String> {
    if !kino_schema::is_valid_stage_id(id) {
        return Err("Invalid curated pack id.".to_string());
    }
    let origin = runtime_origin(data_dir);
    let url = format!("{origin}/api/stage-themes/install-pack");
    let output = tokio::process::Command::new("curl")
        .args([
            "-fsSL",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-d",
            &json!({ "repo": repo, "path": subpath }).to_string(),
            &url,
        ])
        .output()
        .await
        .map_err(|e| format!("Could not run installer: {e}"))?;
    if output.status.success() {
        Ok(id.to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!(
            "Could not download \"{id}\" right now ({}). You can also install a local pack folder.",
            stderr.trim()
        ))
    }
}

fn clear_cache_target(data_dir: &Path, target: &str) -> (usize, u64) {
    let pruner = CachePruner::new(data_dir);
    let now_ms = now_epoch_ms();
    let mut files = 0usize;
    let mut bytes = 0u64;

    let clear_dir_files = |dir: &Path, f: &mut usize, b: &mut u64| {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Ok(meta) = fs::metadata(&p)
                    && meta.is_file()
                    && fs::remove_file(&p).is_ok()
                {
                    *f += 1;
                    *b = b.saturating_add(meta.len());
                }
            }
        }
    };

    match target {
        "preview" | "previews" => {
            clear_dir_files(
                &data_dir.join("cache").join("segments"),
                &mut files,
                &mut bytes,
            );
        }
        "frame" | "frames" => {
            for report in [
                pruner
                    .prune_flow(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner
                    .prune_check_proxy(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner
                    .prune_look(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner.prune_posters(Some(0), now_ms).unwrap_or_default(),
                pruner
                    .prune_shot_pictures(Some(0), now_ms)
                    .unwrap_or_default(),
            ] {
                files = files.saturating_add(report.count);
                bytes = bytes.saturating_add(report.bytes);
            }
        }
        "render" | "renders" => {
            let report = pruner.prune_renders(&DraftRenderPruneOptions {
                limit_bytes: 0,
                ..DraftRenderPruneOptions::default()
            });
            files = files.saturating_add(report.count);
            bytes = bytes.saturating_add(report.bytes);
        }
        _ => {
            for report in [
                pruner
                    .prune_flow(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner
                    .prune_check_proxy(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner
                    .prune_look(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner.prune_posters(Some(0), now_ms).unwrap_or_default(),
                pruner
                    .prune_shot_pictures(Some(0), now_ms)
                    .unwrap_or_default(),
                pruner.prune_renders(&DraftRenderPruneOptions {
                    limit_bytes: 0,
                    ..DraftRenderPruneOptions::default()
                }),
            ] {
                files = files.saturating_add(report.count);
                bytes = bytes.saturating_add(report.bytes);
            }
            clear_dir_files(
                &data_dir.join("cache").join("segments"),
                &mut files,
                &mut bytes,
            );
        }
    }
    (files, bytes)
}

fn dock_layout_to_schema(dock: DockLayout) -> DockLayoutId {
    match dock {
        DockLayout::TahoeGlass => DockLayoutId::TahoeGlass,
        DockLayout::SplitIslands => DockLayoutId::SplitIslands,
        DockLayout::TwoTierConsole => DockLayoutId::TwoTierConsole,
        DockLayout::SculptedCradle => DockLayoutId::SculptedCradle,
        DockLayout::WhisperRail => DockLayoutId::WhisperRail,
    }
}

fn dock_layout_from_schema(dock: DockLayoutId) -> DockLayout {
    match dock {
        DockLayoutId::TahoeGlass => DockLayout::TahoeGlass,
        DockLayoutId::SplitIslands => DockLayout::SplitIslands,
        DockLayoutId::TwoTierConsole => DockLayout::TwoTierConsole,
        DockLayoutId::SculptedCradle => DockLayout::SculptedCradle,
        DockLayoutId::WhisperRail => DockLayout::WhisperRail,
    }
}

fn parse_aspect_dimensions(label: &str) -> (f64, f64) {
    let lower = label.to_ascii_lowercase();
    if lower.contains("9:16") || lower.contains("vertical") {
        (1080.0, 1920.0)
    } else if lower.contains("1:1") || lower.contains("square") {
        (1080.0, 1080.0)
    } else if lower.contains("4:5") {
        (1080.0, 1350.0)
    } else if lower.contains("4k") || lower.contains("2160") {
        (3840.0, 2160.0)
    } else if lower.contains("720") {
        (1280.0, 720.0)
    } else {
        (1920.0, 1080.0)
    }
}

fn format_aspect_label(width: u32, height: u32) -> String {
    if height > width {
        format!("9:16 {}p", width)
    } else if width == height {
        format!("1:1 {}p", height)
    } else {
        format!("16:9 {}p", height)
    }
}

fn combine_prompt(prompt: &str, starter: Option<&str>) -> String {
    let p = prompt.trim();
    let s = starter.map(str::trim).unwrap_or("");
    if !p.is_empty() {
        p.to_string()
    } else if !s.is_empty() {
        format!("Build a {s} video")
    } else {
        String::new()
    }
}

fn derive_project_title(prompt: &str, starter: Option<&str>) -> String {
    let candidate = if !prompt.trim().is_empty() {
        prompt.trim()
    } else if let Some(s) = starter.map(str::trim).filter(|s| !s.is_empty()) {
        s
    } else {
        return "New video".to_string();
    };
    let normalized = candidate.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return "New video".to_string();
    }
    let first_sentence = normalized
        .split(['.', '!', '?', '\n'])
        .next()
        .map(str::trim)
        .filter(|s| s.chars().count() >= 10)
        .unwrap_or(&normalized);
    if first_sentence.chars().count() <= 48 {
        return first_sentence.to_string();
    }
    let mut out = String::new();
    for word in first_sentence.split_whitespace() {
        let next_len = out.chars().count() + usize::from(!out.is_empty()) + word.chars().count();
        if next_len > 48 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        first_sentence.chars().take(48).collect()
    } else {
        out
    }
}

fn normalize_render_format(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("webm") {
        "webm".to_string()
    } else if lower.contains("mov") || lower.contains("prores") {
        "mov".to_string()
    } else if lower.contains("gif") {
        "gif".to_string()
    } else if lower.contains("apng") {
        "apng".to_string()
    } else if lower.contains("png-zip") || lower.contains("zip") {
        "png-zip".to_string()
    } else if lower.contains("lottie") {
        "lottie".to_string()
    } else if lower.contains("still") || lower.contains("png") {
        "still".to_string()
    } else {
        "mp4".to_string()
    }
}

fn normalize_render_quality(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("final") || lower.contains("high") {
        "final".to_string()
    } else {
        "draft".to_string()
    }
}

fn qual_label(quality: &str) -> &'static str {
    if quality.eq_ignore_ascii_case("final") {
        "Final"
    } else {
        "Draft"
    }
}

fn role_display_label(role: AccessRole) -> &'static str {
    match role {
        AccessRole::Edit => "Can edit",
        AccessRole::Comment => "Can comment",
        AccessRole::View => "Can view",
        AccessRole::Owner => "Owner",
    }
}

fn runtime_origin(data_dir: &Path) -> String {
    read_runtime_file(&data_dir.join("runtime.json"))
        .map(|info| info.origin)
        .unwrap_or_else(|| "http://127.0.0.1".to_string())
}

fn resolve_user_path(raw: &str, data_dir: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return data_dir.to_path_buf();
    }
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(trimmed)
}

/// The agent's `kino mcp` arguments. An app on its own data folder (`--data-dir`) names it, so
/// the agent edits that folder's videos, not the ones of the kino the person has open.
fn agent_mcp_args(data_dir: &Path, home: Option<&String>) -> Vec<String> {
    let default_dir = home.map(|h| home_data_dir(Path::new(h)));
    if default_dir.as_deref() == Some(data_dir) {
        return vec!["mcp".to_string()];
    }
    vec![
        "--data-dir".to_string(),
        data_dir.display().to_string(),
        "mcp".to_string(),
    ]
}

/// What an agent's process gets on top of the usual variables: the wide PATH, so its own node,
/// ffmpeg and tools resolve, and this app's data folder. The person's agent often has kino in its
/// own settings too, and those tools must reach this app's videos, not another kino's.
fn agent_process_env(
    data_dir: &Path,
    env: &std::collections::HashMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    let folder = ("KINO_DATA_DIR".to_string(), data_dir.display().to_string());
    let path = env.get("PATH").map(|p| ("PATH".to_string(), p.clone()));
    std::iter::once(folder).chain(path).collect()
}

/// The agent app's program: its override variable first (`none` turns it off), then every folder
/// in `env`'s PATH, which `ReadyProbe::effective_env` widens to the login shell's PATH and common
/// tool homes. A Finder-opened app's own PATH is only `/usr/bin:/bin:...`.
fn find_provider_binary(
    kind: ProviderKind,
    env: &std::collections::HashMap<String, String>,
) -> Option<PathBuf> {
    let folders = kino_agent::ready::search_folders(env);
    kino_agent::ready::find_executable(
        kind.program(),
        env.get(kind.env_var()).map(String::as_str),
        &folders,
    )
}

/// The kept model lists with their effort levels by agent app, for the agent menu.
fn model_lists(cache: &ModelCache) -> BTreeMap<String, crate::state::AgentModelList> {
    ProviderKind::ALL
        .iter()
        .map(|&kind| {
            let list = cache.list(kind);
            let models = list
                .models
                .into_iter()
                .map(|m| crate::state::AgentModelChoice {
                    id: m.id,
                    name: m.name,
                    efforts: m.efforts,
                    watches_video: m.watches_video,
                })
                .collect();
            let menu = crate::state::AgentModelList {
                models,
                default_efforts: list.default_efforts,
            };
            (kind.as_str().to_string(), menu)
        })
        .filter(|(_, menu)| !menu.models.is_empty())
        .collect()
}

fn format_iso_hhmm(iso: &str) -> String {
    kino_agent::chat::format_local_time(iso)
}

/// Seconds since 1970 for a UTC timestamp such as `2026-12-11T15:27:03.120Z`.
fn iso_epoch_secs(iso: &str) -> Option<u64> {
    let num = |range: std::ops::Range<usize>| iso.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (
        num(11..13).unwrap_or(0),
        num(14..16).unwrap_or(0),
        num(17..19).unwrap_or(0),
    );
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()
}

/// When a video last changed, in words ("Just now", "3 hours ago", "Yesterday", "2 weeks
/// ago"). The videos list sorts by these, so every label is one `updated_recency_secs` reads.
fn friendly_updated_label(iso: &str, now_secs: u64) -> String {
    let Some(then) = iso_epoch_secs(iso) else {
        return "Just now".to_string();
    };
    let count = |n: u64, unit: &str| {
        if n == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{n} {unit}s ago")
        }
    };
    match now_secs.saturating_sub(then) {
        0..=59 => "Just now".to_string(),
        age @ 60..=3_599 => format!("{} min ago", age / 60),
        age @ 3_600..=86_399 => count(age / 3_600, "hour"),
        86_400..=172_799 => "Yesterday".to_string(),
        age @ 172_800..=604_799 => count(age / 86_400, "day"),
        age @ 604_800..=2_591_999 => count(age / 604_800, "week"),
        age @ 2_592_000..=31_535_999 => count(age / 2_592_000, "month"),
        age => count(age / 31_536_000, "year"),
    }
}

/// A check's code name as plain words: `music_hard_stop` reads "Music hard stop".
fn plain_rule_title(rule: &str) -> String {
    let words: Vec<String> = rule
        .split(['_', '-', ' '])
        .filter(|w| !w.is_empty())
        .enumerate()
        .map(|(i, w)| match w {
            "sfx" => "SFX".to_string(),
            "fps" => "FPS".to_string(),
            _ if i == 0 => {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            }
            _ => w.to_string(),
        })
        .collect();
    if words.is_empty() {
        "Check".to_string()
    } else {
        words.join(" ")
    }
}

/// A check's message with each internal media address (`/api/media/<id>.<ext>`) replaced by
/// the file's own name, or "a file" when the name is not known.
fn plain_check_detail(message: &str, media_names: &[(String, String)]) -> String {
    const PREFIX: &str = "/api/media/";
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(pos) = rest.find(PREFIX) {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos + PREFIX.len()..];
        let end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
            .unwrap_or(tail.len());
        let file = tail[..end].trim_end_matches('.');
        let id = file.split('.').next().unwrap_or(file);
        match media_names.iter().find(|(mid, _)| mid == id || mid == file) {
            Some((_, name)) => out.push_str(name),
            None => out.push_str("a file"),
        }
        rest = &tail[file.len()..];
    }
    out.push_str(rest);
    out
}

fn truncate_line(raw: &str, max_chars: usize) -> String {
    let single: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() > max_chars {
        let prefix: String = single.chars().take(max_chars.saturating_sub(3)).collect();
        format!("{prefix}...")
    } else {
        single
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn directory_size_bytes(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        if visited > 512 {
            break;
        }
        visited += 1;
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    total
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_render_leaves_a_card_with_its_reason() {
        use crate::state::RenderFailReason;
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let (notify, _keep) = broadcast::channel(4);
        let reason = |error: &str| {
            let event = json!({ "type": "render_failed", "projectId": "p1", "error": error });
            forward_render_event(&event, &RenderJobs::default(), &queue, &notify);
            match queue.lock().expect("queue").pop_back() {
                Some(LiveEvent::RenderFailed(card)) if card.project_id == "p1" => card.reason,
                other => panic!("no failed card: {other:?}"),
            }
        };
        let full = "write /x.mp4: No space left on device (os error 28)";
        assert_eq!(reason(full), RenderFailReason::DiskFull);
        assert_eq!(reason("the encoder stopped early"), RenderFailReason::Other);
    }

    #[tokio::test]
    async fn an_export_is_followed_while_its_film_is_still_being_checked() {
        let (queue, (notify, _keep)) = (Arc::default(), broadcast::channel(4));
        let jobs = RenderJobs::default();
        let set = |status: &str| (String::from("R-check"), json!({ "status": status }));
        jobs.write().await.extend([set("queued")]);
        let event = json!({ "type": "render_queued", "jobId": "R-check", "projectId": "p1" });
        forward_render_event(&event, &jobs, &queue, &notify);
        // The follower holds the jobs for as long as it runs.
        tokio::time::sleep(RENDER_FOLLOW_EVERY + RENDER_FOLLOW_EVERY / 2).await;
        assert_eq!(Arc::strong_count(&jobs), 2, "nothing is drawn yet");
        jobs.write().await.extend([set("completed")]);
        tokio::time::sleep(RENDER_FOLLOW_EVERY).await;
        assert_eq!(Arc::strong_count(&jobs), 1);
    }

    #[test]
    fn a_waiting_stop_shows_a_short_headline_not_the_agents_ask() {
        let ask = "The storyboard is ready (C1): 14 shots, 30 s, 1920\u{d7}1080, music: song.\nBrief: X users\nShape: 16:9 is my guess.\nBans I guessed (which are yours?): never: no glow\nShot 1, 0\u{2013}1.37 s: no footage.";
        assert_eq!(stop_headline("board", ask), "Storyboard: 14 shots, 0:30");
        assert_eq!(
            stop_person_lines(ask).as_deref(),
            Some("Shape: 16:9 is my guess.\nBans I guessed (which are yours?): never: no glow")
        );
        assert_eq!(
            stop_headline("rough", "Rough cut ready. Look it over."),
            "Rough cut ready"
        );
        assert_eq!(stop_person_lines("Rough cut ready."), None);
    }
    use kino_agent::ServiceConfig;
    use std::time::Duration;

    fn assert_send_sync_clone<T: Send + Sync + Clone>() {}

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "kino-live-bridge-{tag}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp workspace");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn agent_app_is_found_in_home_tool_folders_when_opened_from_finder() {
        use std::os::unix::fs::PermissionsExt;
        let home = TempDir::new("agent-finder");
        let bin = home.path.join(".local/bin");
        fs::create_dir_all(&bin).expect("bin folder");
        let claude = bin.join("claude");
        fs::write(&claude, "#!/bin/sh\n").expect("stub");
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).expect("chmod");
        // The PATH a Finder-opened app gets: no ~/.local/bin in it.
        let mut env = HashMap::from([
            ("HOME".to_string(), home.path.display().to_string()),
            (
                "PATH".to_string(),
                "/usr/bin:/bin:/usr/sbin:/sbin".to_string(),
            ),
        ]);
        assert_eq!(
            find_provider_binary(ProviderKind::ClaudeCode, &env),
            Some(claude)
        );
        // Its override turns the app off, and the Notes panel then says No agent.
        env.insert("KINO_CLAUDE".to_string(), "none".to_string());
        assert_eq!(find_provider_binary(ProviderKind::ClaudeCode, &env), None);
        let mut bridge = BridgeRuntimeState::new();
        bridge.note_agent_start("p1", &AgentStart::Missing("Claude Code".into()));
        assert_eq!(
            bridge.agent_missing.get("p1").map(String::as_str),
            Some("Claude Code")
        );
        bridge.note_agent_start("p1", &AgentStart::Started("Claude Code".into()));
        assert!(bridge.agent_missing.is_empty());
        assert_eq!(tool_words("mcp__kino__look"), "Looking at frames");
        // Agent apps that name every kino call alike say nothing; kino.<verb> names still read.
        assert_eq!(known_tool_words("call_mcp_tool"), None);
        assert_eq!(tool_words("kino.edit"), "Editing");
        assert_eq!(tool_words("mcp_kino_app_check"), "Checking the video");
        assert!(is_kino_wrapper_tool("MCP Tool notes"));
        assert!(is_kino_wrapper_tool("MCP Tool edit"));
        assert!(!is_kino_wrapper_tool("Bash"));
        assert_eq!(
            crate::markdown::parse_inline("**Look:** `hello`").plain,
            "Look: hello"
        );
        // A test app's agent stays in its own data folder; the person's app passes none.
        let home_s = home.path.display().to_string();
        let own = home_data_dir(&home.path);
        assert_eq!(agent_mcp_args(&own, Some(&home_s)), vec!["mcp"]);
        let other = home.path.join("tmp-data");
        assert_eq!(
            agent_mcp_args(&other, Some(&home_s)),
            vec![
                "--data-dir".to_string(),
                other.display().to_string(),
                "mcp".to_string()
            ]
        );
        // kino tools the agent has in its own settings follow the same folder.
        let env = std::collections::HashMap::from([("PATH".to_string(), "/bin".to_string())]);
        let given = agent_process_env(&other, &env);
        assert_eq!(given["KINO_DATA_DIR"], other.display().to_string());
        assert_eq!(given["PATH"], "/bin");
    }

    #[test]
    fn notes_view_links_note_states_and_lists_stopped_edits_and_needs() {
        let option =
            |what: &str, best: bool| json!({ "do": what, "cost": "a minute", "recommended": best });
        let mut state = AgentState {
            notes: vec![
                json!({ "id": "N1", "text": "tighten", "time": 1.0, "status": "addressed", "always": true }),
            ],
            stopped: vec![
                json!({ "id": "S1", "noteId": "N1", "summary": "delete Logo", "agent": "Claude" }),
            ],
            ..AgentState::default()
        };
        state.extra.insert(
            "needs".into(),
            json!({ "items": [
                { "id": "M1", "ask": "No product shot", "status": "open",
                  "options": [option("Use the logo", false), option("Draw it", true)] },
                { "id": "M2", "ask": "No music", "status": "planned",
                  "answer": { "kind": "option", "option": 1 }, "options": [option("Quiet pad", true)] },
                { "id": "M3", "ask": "Gone", "status": "dropped", "options": [] },
            ]}),
        );
        let messages = project_chat_messages(None, &state, &[], "p");
        let view = project_notes_view(&state, &messages);
        assert_eq!(
            view.notes,
            vec![NoteRow {
                id: "N1".into(),
                message_id: "note-N1".into(),
                status: NoteStatus::Fixed,
                always: true,
            }]
        );
        assert_eq!(view.stopped[0].note_text.as_deref(), Some("tighten"));
        assert_eq!(view.stopped[0].agent, "Claude");
        // The recommended option comes first and keeps its number; dropped needs are gone.
        assert_eq!(view.needs.len(), 2);
        assert_eq!(
            (
                view.needs[0].options[0].number,
                view.needs[0].answered.as_deref()
            ),
            (2, None)
        );
        assert_eq!(view.needs[1].answered.as_deref(), Some("Quiet pad"));
    }

    #[test]
    fn good_and_bad_marks_are_saved_as_reactions_and_come_back_as_ticks() {
        // A mark while playing covers the seconds before the press, in the shown scene.
        let input = reaction_input("p1", 5.0, ReactionKind::Bad, true, Some("s2"));
        assert_eq!(input["action"], "reactions");
        assert_eq!(input["quiet"], true);
        let entry = &input["entries"][0];
        assert_eq!(
            (
                entry["kind"].as_str(),
                entry["a"].as_f64(),
                entry["b"].as_f64()
            ),
            (Some("bad"), Some(5.0 - REACTION_MARK_LAG_SECS), Some(5.0))
        );
        assert_eq!(entry["scene"], "s2");
        let paused = reaction_input("p1", 1.0, ReactionKind::Good, false, None);
        assert_eq!(paused["entries"][0]["a"].as_f64(), Some(1.0));

        // Saved marks come back for the scrub bar; the viewing log's other entries do not.
        let mut state = AgentState::default();
        state.extra.insert(
            "reactions".into(),
            json!({ "entries": [
                { "id": "R1", "kind": "played", "scene": "s2", "a": 0.0, "b": 4.0 },
                { "id": "R2", "kind": "bad", "scene": "s2", "a": 2.0, "b": 5.0 },
                { "id": "R3", "kind": "good", "scene": "s1", "a": 1.0, "b": 1.0 },
            ]}),
        );
        let marks = project_reaction_marks(&state);
        assert_eq!(marks.len(), 2);
        assert_eq!(
            (
                marks[0].kind,
                marks[0].time_secs,
                marks[0].end_secs,
                marks[0].scene_id.as_str()
            ),
            (ReactionKind::Bad, 2.0, Some(5.0), "s2")
        );
        assert_eq!(
            (marks[1].kind, marks[1].end_secs),
            (ReactionKind::Good, None)
        );
    }

    #[test]
    fn studying_shows_what_this_turns_searches_found_and_the_saved_references() {
        let turn = json!({
            "id": "T2", "startedAt": "2026-01-01T00:00:00Z", "lastCallAt": "2026-01-01T00:00:00Z",
            "inspire": [
                { "query": "phone ad", "refs": [
                    { "id": "yt:a", "title": "Phone launch", "maker": "Studio", "duration": 31.0 },
                ]},
                { "query": "watch ad", "refs": [
                    { "id": "yt:b", "title": "Watch reveal", "duration": 12.0 },
                    { "id": "yt:a", "title": "Phone launch" },
                ]},
                { "query": "whoosh", "refs": [
                    { "id": "yt:sssssssssss", "title": "Whoosh", "duration": 2.0, "sound": true },
                    { "id": "yt:qqqqqqqqqqq", "title": "Swish", "duration": 1.0, "sound": true },
                ]},
            ],
        });
        let mut state = AgentState {
            turns: vec![serde_json::from_value(turn).expect("turn")],
            ..AgentState::default()
        };
        state.extra.insert(
            "references".into(),
            json!({ "saved": ["file:x"], "keys": { "x-cut": "file:x" },
                    "takes": { "file:x": "pacing: one hard cut" }, "studied": [] }),
        );
        // A measured sound can be marked use or no and shows the person's mark; one still being
        // measured cannot.
        let temp = TempDir::new("studying");
        let sounds = temp.path.join("inspire/sounds");
        fs::create_dir_all(&sounds).expect("sounds dir");
        let record = json!({ "id": "yt:sssssssssss", "title": "Whoosh", "channel": "SFX",
            "duration": 2.0, "url": "", "state": "measured", "sound": { "peaks": [0.5],
            "peakAt": 0.1, "start": 0.0, "end": 1.0, "length": 1.0, "onsets": 1 } });
        fs::write(sounds.join("sssssssssss.json"), record.to_string()).expect("record");
        let taste = json!({ "liked": [], "rejected": [{ "id": "yt:sssssssssss" }] });
        fs::write(temp.path.join("sound-taste.json"), taste.to_string()).expect("taste");
        let view = studying_view(&temp.path, &state);
        let found: Vec<(&str, bool, Option<bool>)> = view
            .found
            .iter()
            .map(|f| (f.title.as_str(), f.sound, f.taste))
            .collect();
        assert_eq!(
            found,
            [
                ("Whoosh", true, Some(false)),
                ("Swish", false, None),
                ("Watch reveal", false, None),
                ("Phone launch", false, None)
            ]
        );
        assert_eq!(view.found[2].length_label, format_short_time(12.0));
        assert_eq!(view.saved.len(), 1);
        assert_eq!(
            (view.saved[0].title.as_str(), view.saved[0].take.as_str()),
            ("x-cut", "pacing: one hard cut")
        );
        assert!(view.saved[0].strip_path.is_none());
    }

    #[test]
    fn notes_pinned_on_a_spot_are_placed_on_the_frame() {
        let state = AgentState {
            notes: vec![
                json!({ "id": "N1", "text": "move the logo", "time": 2.0, "status": "open",
                        "area": { "x": 960, "y": 270, "width": 1, "height": 1 },
                        "point": { "x": 960, "y": 270 } }),
                json!({ "id": "N2", "text": "box", "time": 3.0, "status": "seen",
                        "area": { "x": 0, "y": 0, "width": 480, "height": 540 } }),
                json!({ "id": "N3", "text": "no spot", "time": 1.0, "status": "open" }),
                json!({ "id": "N4", "text": "done", "time": 1.0, "status": "resolved",
                        "point": { "x": 10, "y": 10 } }),
            ],
            ..AgentState::default()
        };
        let pins = project_stage_notes(&state, 1920, 1080);
        assert_eq!(pins.len(), 2);
        assert_eq!(
            (
                pins[0].id.as_str(),
                pins[0].x_norm,
                pins[0].y_norm,
                pins[0].w_norm
            ),
            ("N1", 0.5, 0.25, None)
        );
        // A box with no point pins at its middle and keeps its size.
        assert_eq!(
            (
                pins[1].x_norm,
                pins[1].y_norm,
                pins[1].w_norm,
                pins[1].h_norm
            ),
            (0.125, 0.25, Some(0.25), Some(0.5))
        );
    }

    #[test]
    fn turns_carry_changed_layers_revert_and_the_frames_the_agent_looked_at() {
        let turn = |id: &str, started: &str, edits: Vec<Value>, reverted: Option<bool>| {
            kino_store::AgentTurn {
                id: id.into(),
                started_at: started.into(),
                last_call_at: started.into(),
                calls: 2,
                edits,
                reverted,
                extra: Default::default(),
            }
        };
        let mut state = AgentState {
            turns: vec![
                turn(
                    "T1",
                    "2026-12-16T10:00:00Z",
                    vec![json!({ "before": 3, "after": 4, "ops": 1, "layers": ["L-a", "L-b"] })],
                    None,
                ),
                turn(
                    "T2",
                    "2026-12-16T10:05:00Z",
                    vec![
                        json!({ "before": 4, "after": 5, "ops": 1, "layers": ["L-b"] }),
                        json!({ "before": 5, "after": 6, "ops": 1, "layers": ["L-c", "L-b"] }),
                    ],
                    Some(true),
                ),
            ],
            ..AgentState::default()
        };
        // A look during T1 (10:01), saved with when it looked.
        let at = iso_epoch_secs("2026-12-16T10:01:00Z").unwrap() * 1000;
        state.looks.insert(
            "s1".into(),
            json!({ "mode": "sheet", "rev": 4, "at": at,
                    "frames": [{ "scene": "s1", "time": 2.0 }, { "scene": "s1", "time": 0.5 }] }),
        );
        let mut doc = kino_schema::create_document();
        doc.scenes = vec![kino_schema::create_scene_with_id("s1")];
        doc.scenes[0].name = "Intro".into();

        let turns = project_activity_turns(&state, &doc);
        let (t2, t1) = (&turns[0], &turns[1]);
        assert_eq!(t1.changed_layer_ids, ["L-a", "L-b"]);
        assert_eq!((t1.after_rev, t1.can_revert), (4, true));
        assert_eq!(t2.changed_layer_ids, ["L-b", "L-c"]);
        assert_eq!((t2.after_rev, t2.can_revert), (6, false));
        let looked: Vec<(f64, &str, &str)> = t1
            .looked
            .iter()
            .map(|f| (f.time_secs, f.scene_id.as_str(), f.label.as_str()))
            .collect();
        assert_eq!(looked, [(0.5, "s1", "Intro"), (2.0, "s1", "Intro")]);
        assert!(t2.looked.is_empty());
    }

    #[test]
    fn layer_boxes_are_fractions_of_the_scene_and_sound_has_none() {
        let mut layer = kino_schema::create_layer_with_id(LayerType::Rectangle, "L1");
        layer.x = 480.0;
        layer.y = 270.0;
        layer.width = 960.0;
        layer.height = 540.0;
        layer.scale_x = 0.5;
        layer.scale_y = 0.5;
        // Half size, grown around its middle: a quarter of the frame, centered.
        assert_eq!(
            layer_frame_box(&layer, 1920.0, 1080.0),
            Some([0.375, 0.375, 0.25, 0.25])
        );
        layer.layer_type = LayerType::Audio;
        assert_eq!(layer_frame_box(&layer, 1920.0, 1080.0), None);
    }

    #[test]
    fn another_projects_waiting_stop_is_read_again_only_when_its_file_changes() {
        let temp = TempDir::new("elsewhere");
        let path = temp.path.join("p2.json");
        let stop = |status: &str| {
            json!({ "stops": [{ "id": "S1", "kind": "rough", "status": status,
                "question": "Approve the rough cut?", "askedAt": "2026-12-16T00:00:00Z", "rev": 3 }] })
            .to_string()
        };
        fs::write(&path, stop("waiting")).expect("write state");
        let mut bridge = BridgeRuntimeState::new();
        let first = bridge.elsewhere_needs(&path, "p2");
        assert_eq!(first.len(), 1);
        assert_eq!(
            (first[0].id.as_str(), first[0].kind.as_str()),
            ("S1", "stop")
        );
        assert_eq!(first[0].label, "Approve the rough cut?");
        // Same size and modified time: the remembered answer, no read.
        let when = fs::metadata(&path)
            .and_then(|m| m.modified())
            .expect("mtime");
        fs::write(&path, stop("waiting").replace("cut?", "cut!")).expect("same size");
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|f| f.set_modified(when))
            .expect("keep mtime");
        assert_eq!(bridge.elsewhere_needs(&path, "p2"), first);
        // The answered stop is longer on disk, so the file reads as changed.
        fs::write(&path, stop("approved")).expect("answer it");
        assert!(bridge.elsewhere_needs(&path, "p2").is_empty());
        let missing = temp.path.join("missing.json");
        assert!(bridge.elsewhere_needs(&missing, "p3").is_empty());
        // A round of options waits there too, with its names for the notification's buttons.
        let round = json!({ "tries": [{ "id": "T1", "kind": "question", "status": "waiting",
            "question": "Which ending?", "options": [{ "letter": "A", "name": "Ring out" }] }] });
        fs::write(&path, round.to_string()).expect("ask a round");
        let asked = bridge.elsewhere_needs(&path, "p2");
        assert_eq!((asked[0].id.as_str(), asked[0].options.len()), ("T1", 1));
    }

    async fn wait_for_sync_until<F>(
        bridge: &LiveDesktopBridge,
        wake: &mut broadcast::Receiver<()>,
        predicate: F,
    ) -> (WorkspaceSyncPayload, Option<Document>)
    where
        F: Fn(&WorkspaceSyncPayload, Option<&Document>) -> bool,
    {
        for _ in 0..40 {
            let mut latest = None;
            for ev in bridge.drain_events() {
                if let LiveEvent::WorkspaceSynced {
                    state_patch,
                    active_document,
                } = ev
                {
                    if predicate(&state_patch, active_document.as_ref()) {
                        return (state_patch, active_document);
                    }
                    latest = Some((state_patch, active_document));
                }
            }
            let _ = latest;
            let _ = tokio::time::timeout(Duration::from_millis(150), wake.recv()).await;
        }
        panic!("timed out waiting for matching WorkspaceSynced event");
    }

    #[test]
    fn activity_and_check_wording_is_plain() {
        assert_eq!(turn_summary(0, 0, false), "No changes");
        assert_eq!(turn_summary(1, 1, false), "1 change");
        assert_eq!(turn_summary(26, 8, true), "26 changes, undone");
        assert_eq!(plain_rule_title("music_hard_stop"), "Music hard stop");
        assert_eq!(plain_rule_title("sfx-restraint"), "SFX restraint");
        let names = vec![("5d2c".to_string(), "toggle-1.ogg".to_string())];
        assert_eq!(
            plain_check_detail("Sound \"/api/media/5d2c.mp3\" repeats 8 times.", &names),
            "Sound \"toggle-1.ogg\" repeats 8 times."
        );
        assert_eq!(
            plain_check_detail("Clip /api/media/zz.mp4 is long", &names),
            "Clip a file is long"
        );
    }

    #[test]
    fn a_finding_repeated_in_each_format_scene_shows_once() {
        let circle = json!({"rule": "duration_band", "severity": "warn", "at": 0.0,
            "message": "Moving circle takes 2s to move."});
        let label = json!({"rule": "default_font", "severity": "warn", "at": 0.0,
            "message": "1 text layer (Scene label) uses Inter."});
        let later = json!({"rule": "duration_band", "severity": "warn", "at": 1.0,
            "message": "Moving circle takes 2s to move."});
        let rows = checks_from_findings(&[circle.clone(), label.clone(), circle, label, later]);
        let titles: Vec<(&str, f64)> = rows
            .iter()
            .map(|c| (c.title.as_str(), c.frame_time_secs))
            .collect();
        assert_eq!(
            titles,
            [
                ("Duration band", 0.0),
                ("Default font", 0.0),
                ("Duration band", 1.0)
            ]
        );
    }

    #[test]
    fn updated_labels_are_relative_words() {
        let now = iso_epoch_secs("2026-12-15T12:00:00.000Z").unwrap();
        assert_eq!(iso_epoch_secs("1970-01-02T00:00:01Z"), Some(86_401));
        let label = |iso: &str| friendly_updated_label(iso, now);
        assert_eq!(label("2026-12-15T11:59:30.000Z"), "Just now");
        assert_eq!(label("2026-12-15T11:15:00.000Z"), "45 min ago");
        assert_eq!(label("2026-12-15T09:00:00.000Z"), "3 hours ago");
        assert_eq!(label("2026-12-14T10:00:00.000Z"), "Yesterday");
        assert_eq!(label("2026-12-11T12:00:00.000Z"), "4 days ago");
        assert_eq!(label("2026-11-30T12:00:00.000Z"), "2 weeks ago");
        assert_eq!(label("2026-09-01T12:00:00.000Z"), "3 months ago");
        assert_eq!(label("2025-06-01T12:00:00.000Z"), "1 year ago");
        assert_eq!(label("not a date"), "Just now");
    }

    #[test]
    fn bridge_is_clone_send_sync() {
        assert_send_sync_clone::<LiveDesktopBridge>();
    }

    #[test]
    fn clean_empty_state_has_zero_fake_projects_or_chat() {
        let a11y = DisplayAccessibilityState {
            reduce_motion: false,
            reduce_transparency: false,
            is_dark_appearance: true,
            ..DisplayAccessibilityState::default()
        };
        let state = build_clean_empty_state(&a11y, None, "/tmp/empty".to_string());
        assert_eq!(state.stage_mode, StageMode::NewVideo);
        assert!(state.projects.is_empty());
        assert!(state.chat_messages.is_empty());
        assert!(state.layers.is_empty());
        assert!(state.renders.is_empty());
        assert!(!state.drawer_open);
        assert!(!state.timeline_open);
    }

    #[test]
    fn live_bridge_dispatches_real_commands_and_external_edits() {
        // Workers get the app's own stack size: the edit path is deep in a debug build.
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_stack_size(kino_agent::WORKER_STACK)
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(async {
                let temp = TempDir::new("e2e");
                let mut cfg = ServiceConfig::new(&temp.path);
                cfg.no_outside = true;
                let service = Arc::new(AgentService::open(cfg).expect("open AgentService"));

                let bridge = LiveDesktopBridge::start(
                    Arc::clone(&service),
                    tokio::runtime::Handle::current(),
                );
                let mut wake = bridge.subscribe_wake();

                // 1. Create a real project from a prompt.
                bridge.send(UiCommand::CreateProject {
                    prompt: "Product launch opener".to_string(),
                    aspect_label: "9:16 Vertical".to_string(),
                    fps: 30,
                    starter: None,
                    attachments: Vec::new(),
                    swarm_slots: None,
                });
                let (patch, doc) = wait_for_sync_until(&bridge, &mut wake, |p, d| {
                    d.is_some() && !p.chat_messages.is_empty()
                })
                .await;
                let doc = doc.expect("active document after create");
                assert_eq!(patch.projects.len(), 1);
                assert_eq!(doc.scenes[0].width, 1080.0);
                assert_eq!(doc.scenes[0].height, 1920.0);
                assert_eq!(patch.brief_summary, "Product launch opener");
                assert_eq!(patch.chat_messages.len(), 1);
                let pid = doc.id.clone();

                // 2. External agent edit wakes the bridge automatically and updates layers.
                let edit_resp = service
                    .call(
                        ToolVerb::Edit,
                        json!({
                            "project": pid,
                            "ops": [{
                                "op": "add_text",
                                "name": "Headline",
                                "text": "Live Engine",
                                "width": 600,
                                "height": 80
                            }]
                        }),
                        CallerContext::for_channel("mcp"),
                    )
                    .await
                    .expect("external edit");
                assert!(edit_resp.ok);
                // The call is written down just after its edit is, so it may come one sync later.
                // So do the findings: the check runs beside the syncs.
                let (patch_after_edit, doc_after_edit) =
                    wait_for_sync_until(&bridge, &mut wake, |p, _| {
                        p.layers.len() == 1
                            && p.checks.is_some()
                            && p.crew.first().is_some_and(|agent| !agent.recent.is_empty())
                    })
                    .await;
                assert_eq!(patch_after_edit.layers[0].name, "Headline");
                let (done, mut checked) = mpsc::unbounded_channel();
                let mut own = BridgeRuntimeState::new();
                own.check_worker = Some(CheckWorker {
                    service: Arc::clone(&service),
                    rt: tokio::runtime::Handle::current(),
                    done,
                    running: false,
                });
                assert!(own.checks_of(&pid, 2).is_none(), "nobody waits for it");
                assert!(own.checks_of(&pid, 3).is_none(), "one check at a time");
                let first = checked.recv().await.expect("the finished check");
                assert_eq!(first.0, (pid.clone(), 2));
                assert!(checked.try_recv().is_err());
                own.keep_checks(first);
                assert!(own.checks_of(&pid, 2).is_some());
                assert_eq!(doc_after_edit.expect("doc").scenes[0].layers.len(), 1);
                // The agent shows on the crew card with its latest call, also when it works alone.
                let agent = patch_after_edit
                    .crew
                    .first()
                    .expect("the agent on the crew card");
                assert_eq!(agent.recent.first().map(|c| c.verb.as_str()), Some("edit"));
                assert_eq!(
                    (
                        agent_app_label("claude-code"),
                        agent_app_label("codex-mcp-client")
                    ),
                    ("Claude Code", "Codex")
                );

                // A file the person adds joins the video's media; a broken one is refused by name.
                let (logo, broken) = (temp.path.join("logo.svg"), temp.path.join("bad.png"));
                let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="6"/>"#;
                std::fs::write(&logo, svg).unwrap();
                std::fs::write(&broken, b"no picture").unwrap();
                bridge.import_files(vec![logo, broken], FilesFor::Note);
                // Pasted files then go with the note: by name for people, with the address for
                // the agent.
                let (mut files, mut in_media) = (Vec::new(), false);
                for _ in 0..40 {
                    for event in bridge.drain_events() {
                        match event {
                            LiveEvent::NoteFiles {
                                project_id,
                                files: added,
                            } if project_id == pid => files = added,
                            LiveEvent::WorkspaceSynced { state_patch, .. } => {
                                in_media |= state_patch.media.iter().any(|m| m.name == "logo.svg");
                            }
                            _ => {}
                        }
                    }
                    if in_media && !files.is_empty() {
                        break;
                    }
                    let _ = tokio::time::timeout(Duration::from_millis(150), wake.recv()).await;
                }
                assert!(in_media, "the pasted file joins the video's media");
                assert_eq!(files.len(), 1);
                assert!(files[0].src.starts_with("/api/media/"));
                let note = note_with_files("As the end card", &files);
                assert!(note.ends_with(&format!("logo.svg ({})", files[0].src)));
                assert_eq!(
                    without_addresses(&note),
                    "As the end card\nAttached files: logo.svg"
                );

                // 3. Send a frame-pinned chat note.
                bridge.send(UiCommand::SendChat {
                    text: "Tighten the fade".to_string(),
                    frame_time: Some(1.5),
                });
                let (patch_after_note, _) = wait_for_sync_until(&bridge, &mut wake, |p, _| {
                    p.chat_messages
                        .iter()
                        .any(|m| m.is_frame_note && m.text == "Tighten the fade")
                })
                .await;
                assert!(
                    patch_after_note
                        .chat_messages
                        .iter()
                        .any(|m| m.is_frame_note && m.text == "Tighten the fade")
                );

                // 3b. A note pinned on a spot of the frame comes back as a pin; a bad mark as a tick.
                bridge.send(UiCommand::SendSpotNote {
                    text: "Logo here".to_string(),
                    time: 1.0,
                    x: 540,
                    y: 480,
                });
                let (patch_pinned, _) =
                    wait_for_sync_until(&bridge, &mut wake, |p, _| !p.stage_notes.is_empty()).await;
                let pin = &patch_pinned.stage_notes[0];
                assert_eq!(
                    (pin.x_norm, pin.y_norm, pin.text.as_str()),
                    (0.5, 0.25, "Logo here")
                );
                let scene_id = doc.scenes[0].id.clone();
                // The viewing log goes in one quiet batch; the person never sees it as ticks.
                bridge.send(UiCommand::LogViewing {
                    project_id: pid.clone(),
                    entries: vec![
                        json!({ "kind": "played", "scene": scene_id, "a": 0.0, "b": 2.0 }),
                        json!({ "kind": "again", "scene": scene_id, "a": 0.5, "b": 2.0 }),
                    ],
                });
                bridge.send(UiCommand::MarkReaction {
                    time_secs: 1.0,
                    kind: ReactionKind::Bad,
                    playing: false,
                    scene_id: Some(scene_id),
                });
                let (patch_marked, _) =
                    wait_for_sync_until(&bridge, &mut wake, |p, _| !p.reactions.is_empty()).await;
                assert_eq!(patch_marked.reactions[0].kind, ReactionKind::Bad);
                assert_eq!(patch_marked.reactions.len(), 1);
                let logged = service.agent_state().read(&pid).await.expect("agent state");
                let kinds: Vec<&str> = logged.extra["reactions"]["entries"]
                    .as_array()
                    .map(|list| list.iter().filter_map(|e| e["kind"].as_str()).collect())
                    .unwrap_or_default();
                assert_eq!(kinds, ["played", "again", "bad"]);

                // 4. Undo last edit restores empty layer list.
                bridge.send(UiCommand::UndoLastEdit);
                let (patch_undone, _) =
                    wait_for_sync_until(&bridge, &mut wake, |p, _| p.layers.is_empty()).await;
                assert!(patch_undone.layers.is_empty());

                // 4b. Redo brings the layer back.
                bridge.send(UiCommand::RedoLastEdit);
                let (patch_redone, _) =
                    wait_for_sync_until(&bridge, &mut wake, |p, _| !p.layers.is_empty()).await;
                assert!(!patch_redone.layers.is_empty());
                bridge.send(UiCommand::UndoLastEdit);
                wait_for_sync_until(&bridge, &mut wake, |p, _| p.layers.is_empty()).await;

                // 5. Toggle hold on and off.
                bridge.send(UiCommand::ToggleHold { held: true });
                let (patch_held, _) = wait_for_sync_until(&bridge, &mut wake, |p, _| p.held).await;
                assert!(patch_held.held);

                bridge.send(UiCommand::ToggleHold { held: false });
                let (patch_unheld, _) =
                    wait_for_sync_until(&bridge, &mut wake, |p, _| !p.held).await;
                assert!(!patch_unheld.held);

                // 6. Save appearance and verify persistence across fresh AgentService::open.
                bridge.send(UiCommand::SaveAppearance {
                    theme_mode: ThemeMode::Light,
                    stage_theme_id: "mist-pine".to_string(),
                    dock_layout: DockLayout::SplitIslands,
                    scrim_pct: 34,
                });
                let (patch_appearance, _) = wait_for_sync_until(&bridge, &mut wake, |p, _| {
                    p.stage_theme_id == "mist-pine"
                        && p.dock_layout == DockLayout::SplitIslands
                        && p.scrim_pct == 34
                })
                .await;
                assert_eq!(
                    patch_appearance.persisted_theme_mode,
                    Some(ThemeMode::Light)
                );

                let reopened = AgentService::open(ServiceConfig::new(&temp.path)).expect("reopen");
                let persisted = reopened.dashboard_state().settings();
                assert_eq!(persisted.appearance.pinned_stage_id, "mist-pine");
                assert_eq!(persisted.appearance.dock_layout, DockLayoutId::SplitIslands);
                assert_eq!(persisted.appearance.scrim_opacity, 34);
                assert_eq!(
                    read_persisted_theme_mode(&temp.path),
                    Some(ThemeMode::Light)
                );

                // 6b. An agent picks the app icon; the window follows.
                service
                    .call(
                        ToolVerb::Project,
                        json!({ "action": "settings", "appearance": { "appIcon": "slate" } }),
                        CallerContext::for_channel("mcp"),
                    )
                    .await
                    .expect("pick the app icon");
                let icon_of = |p: &WorkspaceSyncPayload| p.synced_settings.app_icon;
                wait_for_sync_until(&bridge, &mut wake, |p, _| {
                    icon_of(p) == kino_schema::AppIcon::Slate
                })
                .await;

                // 7. Create and revoke a real share link.
                bridge.send(UiCommand::CreateShare {
                    role: "comment".to_string(),
                    label: "Client review".to_string(),
                });
                let (patch_share, _) =
                    wait_for_sync_until(&bridge, &mut wake, |p, _| p.share_links.len() == 1).await;
                let share_id = patch_share.share_links[0].id.clone();

                bridge.send(UiCommand::RevokeShare { share_id });
                let (patch_revoked, _) =
                    wait_for_sync_until(&bridge, &mut wake, |p, _| p.share_links.is_empty()).await;
                assert!(patch_revoked.share_links.is_empty());

                // 8. Decision overlay: open a real try round via notes verb and answer it via bridge.
                service
                    .call(
                        ToolVerb::Notes,
                        json!({
                            "action": "tries",
                            "project": pid,
                            "question": "Which title cut?",
                            "options": ["Snappy wipe", "Soft fade"]
                        }),
                        CallerContext::for_channel("mcp"),
                    )
                    .await
                    .expect("create try round");
                let (patch_dec, _) =
                    wait_for_sync_until(&bridge, &mut wake, |p, _| p.decision.is_some()).await;
                let dec = patch_dec.decision.expect("open try decision");
                assert_eq!(dec.question, "Which title cut?");
                assert_eq!(dec.options.len(), 2);

                // Neither another project's round nor a yes that names no option is an answer.
                for (project, choice) in [("other", Some(0)), (pid.as_str(), None), (&pid, Some(7))]
                {
                    let target = DecisionTarget::new(project, dec.target.item_id.clone());
                    let yes = Some(true);
                    let refused =
                        answer_decision_live(&service, &target, dec.kind, choice, yes, false, None);
                    assert!(refused.await.is_err());
                }

                bridge.send(UiCommand::AnswerDecision {
                    target: dec.target.clone(),
                    kind: dec.kind,
                    choice_index: Some(1),
                    approved: Some(true),
                    always: false,
                    note: Some("Prefer soft fade".to_string()),
                });
                let (patch_dec_done, _) =
                    wait_for_sync_until(&bridge, &mut wake, |p, _| p.decision.is_none()).await;
                assert!(patch_dec_done.decision.is_none());
                let answered = service.agent_state().read(&pid).await.expect("state");
                assert_eq!(list_tries(&answered)[0]["pick"], "B");
                // The same question again, from an old notification: nothing changes.
                let (told, was_told) = tokio::sync::oneshot::channel();
                bridge.answer_notice(
                    kino_platform::notify::NotifyAnswer {
                        source: serde_json::to_string(&NoticeSource::Question {
                            kind: dec.kind,
                            target: dec.target.clone(),
                        })
                        .expect("source"),
                        action: kino_platform::notify::NotifyAction::Button("pick-0".into()),
                    },
                    move |project| {
                        let _ = told.send(project);
                    },
                );
                assert_eq!(was_told.await.as_deref(), Ok(pid.as_str()));
                let after = service.agent_state().read(&pid).await.expect("state");
                assert_eq!(list_tries(&after)[0]["pick"], "B");

                // 9. Trash and restore project.
                bridge.send(UiCommand::TrashProject {
                    project_id: pid.clone(),
                });
                let (patch_trashed, doc_trashed) =
                    wait_for_sync_until(&bridge, &mut wake, |p, d| {
                        d.is_none() && p.projects.iter().any(|item| item.id == pid && item.trashed)
                    })
                    .await;
                assert!(doc_trashed.is_none());
                assert!(
                    patch_trashed
                        .projects
                        .iter()
                        .any(|p| p.id == pid && p.trashed)
                );

                bridge.send(UiCommand::RestoreProject {
                    project_id: pid.clone(),
                });
                let (patch_restored, doc_restored) =
                    wait_for_sync_until(&bridge, &mut wake, |p, d| {
                        d.is_some()
                            && p.projects
                                .iter()
                                .any(|item| item.id == pid && !item.trashed)
                    })
                    .await;
                assert!(doc_restored.is_some());
                assert!(
                    patch_restored
                        .projects
                        .iter()
                        .any(|p| p.id == pid && !p.trashed)
                );
            });
    }

    #[test]
    fn apply_to_preserves_layer_and_storyboard_selection_and_notes() {
        let mut state = AppState::demo_populated();
        // User selects layer 2 and storyboard shot 2 with a custom local note.
        for (idx, layer) in state.layers.iter_mut().enumerate() {
            layer.selected = idx == 2;
        }
        for (idx, shot) in state.storyboard.iter_mut().enumerate() {
            shot.selected = idx == 1;
            if idx == 1 {
                shot.note = Some("Keep rim glow crisp".to_string());
            }
        }

        // Incoming background sync resets layers to idx == 0 and storyboard notes to None.
        let mut fresh_layers = state.layers.clone();
        for (idx, layer) in fresh_layers.iter_mut().enumerate() {
            layer.selected = idx == 0;
        }
        let mut fresh_shots = state.storyboard.clone();
        for (idx, shot) in fresh_shots.iter_mut().enumerate() {
            shot.selected = idx == 0;
            shot.note = None;
        }

        let mut payload = WorkspaceSyncPayload {
            projects: state.projects.clone(),
            folders: Vec::new(),
            active_project: Some(state.project.clone()),
            layers: fresh_layers,
            spoken: Vec::new(),
            held_parts: Vec::new(),
            lanes: Default::default(),
            scenes: state.scenes.clone(),
            brief_summary: state.brief_summary.clone(),
            plan_steps: state.plan_steps.clone(),
            live_steps: state.live_steps.clone(),
            desk: state.desk.clone(),
            plan_progress: state.plan_progress.clone(),
            chat_messages: state.chat_messages.clone(),
            queued_messages: state.queued_messages.clone(),
            activity_turns: state.activity_turns.clone(),
            crew: state.crew.clone(),
            checks: state.checks.clone(),
            stops: state.stops.clone(),
            needs_items: state.needs_items.clone(),
            notes_view: state.notes_view.clone(),
            stage_notes: state.stage_notes.clone(),
            reactions: state.reactions.clone(),
            viewer_comments: state.viewer_comments.clone(),
            media: state.media.clone(),
            studying: state.studying.clone(),
            renders: state.renders.clone(),
            storyboard: fresh_shots,
            cuts: Vec::new(),
            decision: None,
            voice: state.voice.clone(),
            agent_missing: None,
            held: false,
            recording_secs: Some(65),
            recording_snapshot: kino_agent::recorder::RecordingSnapshot::default(),
            active_chat_provider: None,
            active_chat_has_session: false,
            active_chat_message_count: 0,
            swarm_session: None,
            share_links: Vec::new(),
            last_created_share_url: None,
            stage_theme_id: state.settings.stage_theme_id.clone(),
            dock_layout: state.settings.dock_layout,
            scrim_pct: state.settings.scrim_pct,
            persisted_theme_mode: Some(state.settings.theme_mode),
            persisted_theme_preference: Some(state.settings.theme_preference),
            storage_path: state.settings.storage_path.clone(),
            storage_used_label: state.settings.storage_used_label.clone(),
            stop_on_storyboard: true,
            stop_on_rough_cut: true,
            stop_on_color: false,
            stop_on_sound: false,
            selected_agent_app: "Claude Code".to_string(),
            export_encoder: "auto".to_string(),
            export_preset: "Standard MP4 (1080p)".to_string(),
            synced_settings: state.settings.clone(),
            approval_mode: ApprovalMode::Ask,
            settings_rev: 3,
        };

        // The window changed a setting after save 3: this older snapshot must not undo it.
        let saved_pct = state.settings.scrim_pct;
        state.settings.scrim_pct = saved_pct + 9;
        payload.apply_keeping_newer_settings(&mut state, 4);
        assert_eq!(state.settings.scrim_pct, saved_pct + 9);
        payload.apply_keeping_newer_settings(&mut state, 3);
        assert_eq!(state.settings.scrim_pct, saved_pct);

        // A running recording shows on the top bar with its time.
        assert!(state.recording && state.recording_elapsed_secs == 65);
        assert!(state.layers[2].selected);
        assert!(!state.layers[0].selected);
        assert!(state.storyboard[1].selected);
        assert!(!state.storyboard[0].selected);
        assert_eq!(
            state.storyboard[1].note.as_deref(),
            Some("Keep rim glow crisp")
        );

        // A new question opens over Home; once known, later syncs leave the person on Home.
        payload.decision = AppState::demo_decision_try().decision;
        state.stage_mode = StageMode::NewVideo;
        payload.apply_to(&mut state);
        assert!(matches!(state.stage_mode, StageMode::Decision(_)));
        state.stage_mode = StageMode::NewVideo;
        payload.apply_to(&mut state);
        assert_eq!(state.stage_mode, StageMode::NewVideo);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn save_settings_preserves_rotate_mode_stage_theme_across_syncs() {
        let temp = TempDir::new("rotate-stage");
        let mut cfg = ServiceConfig::new(&temp.path);
        cfg.no_outside = true;
        let service = Arc::new(AgentService::open(cfg).expect("open AgentService"));

        let bridge =
            LiveDesktopBridge::start(Arc::clone(&service), tokio::runtime::Handle::current());
        let mut wake = bridge.subscribe_wake();

        let settings = SettingsState {
            stage_mode: StageBackgroundMode::Rotate,
            pinned_stage_id: "rain-glass".to_string(),
            stage_theme_id: "mist-pine".to_string(),
            ..SettingsState::default()
        };

        bridge.send(UiCommand::SaveSettings {
            settings: Box::new(settings),
            rev: 7,
        });
        let (patch, _) =
            wait_for_sync_until(&bridge, &mut wake, |p, _| p.stage_theme_id == "mist-pine").await;
        assert_eq!(patch.settings_rev, 7);
        assert_eq!(patch.stage_theme_id, "mist-pine");
        assert_eq!(patch.synced_settings.stage_theme_id, "mist-pine");
        assert_eq!(patch.synced_settings.pinned_stage_id, "rain-glass");
    }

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
        let done = answer("p1", "Q1", true).await;
        assert_eq!(done.as_deref(), Ok("Always allowed."));
        assert_eq!(rule(), ApprovalPolicy::Allow);
        assert!(pending_approvals(&service, None).is_empty());
        // "Export anyway" asks in the engine's words, and its yes is never a rule.
        let words = "Export \"Reel\" anyway? Stand-in text is still there.";
        ask(EXPORT_ANYWAY, words).await.expect("ask");
        let shown = project_open_decision(&service, "p1", &AgentState::default()).expect("shown");
        assert_eq!(
            (shown.question.as_str(), shown.primary_label.as_str()),
            (words, "Export anyway")
        );
        let done = answer("p1", "Q2", true).await;
        assert!(done.is_ok(), "{done:?}");
        let settings = service.dashboard_state().settings();
        assert_eq!(settings.policy_for(EXPORT_ANYWAY), ApprovalPolicy::Ask);
    }

    #[test]
    fn questions_saves_and_failures_are_told_unless_turned_off() {
        use kino_platform::notify::NotifyKind::{Error, Quiet, Request, Saved};
        let wanted = |stored: Value| {
            let (settings, dropped) = kino_schema::load_settings(&stored);
            assert!(dropped.is_empty(), "{dropped:?}");
            [Request, Saved, Error, Quiet].map(|kind| notice_wanted(kind, &settings.notify))
        };
        // Every file kino saved before the switch existed holds "quiet": false.
        let old = json!({ "notify": { "quiet": false } });
        assert_eq!(wanted(old), [true, true, true, false]);
        let off = json!({ "notify": { "quiet": true, "needsYou": false } });
        assert_eq!(wanted(off), [false, false, false, true]);

        // Both switches survive the way to the file and back.
        let ui = SettingsState {
            notify_needs_you: false,
            trackpad_taps: false,
            ..SettingsState::default()
        };
        let mut dash = kino_schema::DashboardSettings::default();
        apply_ui_settings_to_schema(&ui, &mut dash);
        let file = serde_json::to_value(&dash).expect("settings as JSON");
        let (back, _) = kino_schema::load_settings(&file);
        assert!(!back.notify.needs_you && !back.notify.taps);
    }

    #[test]
    fn only_exports_the_person_waits_for_bring_a_notification() {
        let renders = Path::new("/data/renders");
        let done = |path: &str| {
            json!({ "type": "render_completed", "projectId": "p1", "outputPath": path,
                "durationSecs": 46.0 })
        };
        let job = |quality: &str| json!({ "quality": quality, "previewFast": false });
        let told = |event: &Value, quality: &str, asked: bool| {
            export_notice(event, Some(&job(quality)), "Reel", renders, asked)
        };
        let inside = done("/data/renders/r1.mp4");
        assert_eq!(told(&inside, "draft", false), None);
        let mine = told(&inside, "draft", true).expect("asked in the window");
        assert_eq!(mine.body, "46 seconds.");
        assert!(told(&inside, "final", false).is_some());
        let movies = told(&done("/me/Movies/r1.mp4"), "draft", false).expect("saved for them");
        assert_eq!(movies.body, "46 seconds, in Movies.");
        let failed = json!({ "type": "render_failed", "projectId": "p1", "error": "disk full" });
        assert_eq!(told(&failed, "draft", false), None);
        let failed = told(&failed, "final", false).expect("a final that failed");
        assert_eq!(failed.title, "Reel didn't save");
    }

    #[test]
    fn clear_cache_target_accepts_singular_and_plural_without_wiping_other_caches() {
        let temp = TempDir::new("cache-clear");
        let seg_dir = temp.path.join("cache").join("segments");
        let flow_dir = temp.path.join("cache").join("flow");
        fs::create_dir_all(&seg_dir).expect("create segments");
        fs::create_dir_all(&flow_dir).expect("create flow");
        let seg_file = seg_dir.join("seg-1.ts");
        let flow_file = flow_dir.join("flow-1.mkv");
        fs::write(&seg_file, b"segment-data").expect("write seg");
        fs::write(&flow_file, b"flow-data").expect("write flow");

        // Clearing "frame" (singular) or "frames" (plural) must NOT wipe preview segments.
        let (removed, _) = clear_cache_target(&temp.path, "frame");
        assert!(removed >= 1);
        assert!(!flow_file.exists());
        assert!(seg_file.exists());

        // Clearing "preview" removes segment files.
        let (removed_prev, _) = clear_cache_target(&temp.path, "preview");
        assert_eq!(removed_prev, 1);
        assert!(!seg_file.exists());
    }

    #[test]
    fn model_lists_propagates_watches_video_to_app_state() {
        use kino_agent::provider_models::{ModelList, ProviderModel};

        let mut cache = ModelCache::default();
        let key = BinaryKey {
            path: "/bin/agy".to_string(),
            size: 128,
            modified_ms: 42,
        };
        cache.put(
            ProviderKind::Agy,
            key,
            1_000,
            ModelList {
                models: vec![
                    ProviderModel {
                        id: "gemini-2.5-pro".to_string(),
                        name: "Gemini 2.5 Pro".to_string(),
                        efforts: vec!["low".to_string(), "high".to_string()],
                        variants: Vec::new(),
                        watches_video: true,
                    },
                    ProviderModel {
                        id: "claude-sonnet".to_string(),
                        name: "Claude Sonnet".to_string(),
                        efforts: Vec::new(),
                        variants: Vec::new(),
                        watches_video: false,
                    },
                ],
                default_efforts: vec!["low".to_string()],
            },
        );
        let state = AppState {
            agent_model_lists: model_lists(&cache),
            ..Default::default()
        };
        let agy = state.agent_model_lists.get("agy").expect("agy list");
        assert_eq!(agy.models.len(), 2);
        assert!(agy.models[0].watches_video);
        assert!(!agy.models[1].watches_video);
    }

    /// The live list: the open project's calls since the person wrote, then the running call.
    #[test]
    fn live_steps_follow_this_turn_and_end_with_the_running_call() {
        use kino_agent::crew::{CrewCall, CrewSnapshot, LivePresence};
        let call = |verb: &str, project: &str, at: &str| CrewCall {
            agent_id: "a1".into(),
            verb: verb.into(),
            why: Some(format!("{verb} why")),
            ok: verb != "check",
            project_id: Some(project.into()),
            at: at.into(),
            result: (verb == "edit").then(|| "2 changes".into()),
        };
        let snap = CrewSnapshot {
            rules: Default::default(),
            members: Vec::new(),
            locks: Vec::new(),
            live: vec![LivePresence {
                agent_id: "a1".into(),
                name: "Agent".into(),
                color_index: 0,
                color: String::new(),
                kind: "claude".into(),
                project_id: Some("p1".into()),
                phase: "working".into(),
                active_tool: Some("look".into()),
                focused_scene: None,
                focused_layer: None,
                time_seconds: None,
                running: 1,
                at: String::new(),
                why: Some("see the cut".into()),
                model: None,
                role: None,
            }],
            activity: Vec::new(),
            calls: vec![
                call("status", "p1", "2026-12-18T10:00:00.000Z"),
                call("edit", "p1", "2026-12-18T10:05:00.250Z"),
                call("edit", "p2", "2026-12-18T10:06:00Z"),
                call("check", "p1", "2026-12-18T10:07:00+00:00"),
            ],
        };
        let since = iso_ms("2026-12-18T10:05:00.100Z");
        let steps = live_work_steps(&snap, None, "p1", since);
        let words: Vec<&str> = steps.iter().map(|s| s.summary.as_str()).collect();
        assert_eq!(
            words,
            ["Editing", "Checking the video", "Looking at frames"]
        );
        assert_eq!(steps[0].result, "2 changes");
        assert!(steps[1].failed && steps[1].done);
        assert!(!steps[2].done && steps[2].detail == "see the cut");
        assert_eq!(
            running_call_line(&snap, "p1").as_deref(),
            Some("Looking at frames: see the cut...")
        );
    }

    #[test]
    fn live_work_steps_merges_agy_tools_skips_mcp_wrappers_and_titles_break_on_words() {
        let mut thread = kino_agent::chat::ChatThread {
            version: 1,
            id: "c1".into(),
            app: ProviderKind::Agy,
            session: None,
            agent_session: "s1".into(),
            project_id: Some("p1".into()),
            created_at: "2026-12-18T10:00:00Z".into(),
            updated_at: "2026-12-18T10:00:00Z".into(),
            messages: Vec::new(),
            queued: Vec::new(),
            permissions: Vec::new(),
            routing: Default::default(),
            state: ChatRunState::Running,
            active_tool: Some("run_command".into()),
            streaming_words: String::new(),
            error: None,
            last_reply: None,
            waiting: 0,
            next_message: 1,
            next_permission: 1,
            next_queued: 1,
            live_tools: vec![
                kino_agent::chat::ToolCallSummary {
                    name: "read_file".into(),
                    status: "done".into(),
                    summary: None,
                    target: None,
                    started_at: "2026-12-18T10:01:00Z".into(),
                    finished_at: Some("2026-12-18T10:01:02Z".into()),
                },
                kino_agent::chat::ToolCallSummary {
                    name: "call_mcp_tool".into(),
                    status: "done".into(),
                    summary: None,
                    target: None,
                    started_at: "2026-12-18T10:01:03Z".into(),
                    finished_at: Some("2026-12-18T10:01:04Z".into()),
                },
                kino_agent::chat::ToolCallSummary {
                    name: "run_command".into(),
                    status: "running".into(),
                    summary: Some("Look for the song".into()),
                    target: Some("ls -la ~/Downloads ~/Music".into()),
                    started_at: "2026-12-18T10:01:05Z".into(),
                    finished_at: None,
                },
            ],
            run_started_at_ms: None,
        };
        let snap = kino_agent::crew::CrewSnapshot {
            rules: Default::default(),
            members: Vec::new(),
            live: Vec::new(),
            locks: Vec::new(),
            activity: Vec::new(),
            calls: Vec::new(),
        };
        let steps = live_work_steps(&snap, Some(&thread), "p1", None);
        let words: Vec<&str> = steps.iter().map(|s| s.summary.as_str()).collect();
        assert_eq!(words, ["Reading a file", "Running a command"]);
        assert!(steps[0].done && !steps[1].done);
        assert_eq!(steps[1].detail, "Look for the song");
        assert_eq!(steps[1].target, "ls -la ~/Downloads ~/Music");
        assert_eq!(steps[1].places, ["Downloads", "Music"]);

        thread.state = ChatRunState::Ended;
        assert!(live_work_steps(&snap, Some(&thread), "p1", None).is_empty());

        let title = derive_project_title(
            "make me a trailer for my app godspeed which is found in ~/Code/learnharness. should be 40-50 seconds long.",
            None,
        );
        assert_eq!(title, "make me a trailer for my app godspeed which is");
        assert!(!title.ends_with(" f"));
    }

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

    #[tokio::test]
    async fn rewind_chat_live_supports_chat_only_video_only_and_video_and_chat() {
        use crate::state::RewindScope;
        let temp = TempDir::new("rewind-live");
        let service =
            AgentService::open(kino_agent::ServiceConfig::new(&temp.path)).expect("open service");
        let mut bridge_state = BridgeRuntimeState::new();
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let (notify, _) = broadcast::channel(16);

        let created = service
            .call(
                ToolVerb::Project,
                json!({ "action": "create", "name": "Rewind Test", "width": 1920, "height": 1080 }),
                desktop_caller(None),
            )
            .await
            .expect("create project");
        let pid = created.data["project"].as_str().unwrap().to_string();
        let rev1 = service
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap()
            .revision;
        let thread = service
            .chat()
            .create_thread(&service, ProviderKind::ClaudeCode, Some(&pid))
            .await
            .expect("create thread");
        let m1 = service
            .chat()
            .append_user_message_at_rev(&service, &thread.id, "[0:05] First note", Some(rev1))
            .expect("m1");
        service
            .chat()
            .append_agent_message(&service, &thread.id, "Reply 1", None, None, Vec::new())
            .expect("a1");

        // Make an edit so the project moves to rev2.
        service
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [{ "op": "update_project", "properties": { "name": "Renamed v2" } }]
                }),
                desktop_caller(Some(pid.clone())),
            )
            .await
            .expect("edit project");
        let rev2 = service
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap()
            .revision;
        assert_ne!(rev1, rev2);

        let m2 = service
            .chat()
            .append_user_message_at_rev(&service, &thread.id, "Second note", Some(rev2))
            .expect("m2");

        // 1. ChatOnly: truncates chat at m2, keeps project name "Renamed v2", restores draft.
        rewind_chat_live(
            &service,
            &mut bridge_state,
            &queue,
            &notify,
            &m2.id,
            RewindScope::ChatOnly,
        )
        .await;
        let doc = service
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(doc.document.name, "Renamed v2");
        let reloaded = service.chat().load_thread(&thread.id).unwrap().unwrap();
        assert_eq!(reloaded.messages.len(), 2);
        let events: Vec<LiveEvent> = queue.lock().unwrap().drain(..).collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, LiveEvent::RestoreDraft(t) if t == "Second note"))
        );

        // 2. VideoOnly: restores video to rev1, keeps m1 + a1 in chat.
        rewind_chat_live(
            &service,
            &mut bridge_state,
            &queue,
            &notify,
            &m1.id,
            RewindScope::VideoOnly,
        )
        .await;
        let doc = service
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(doc.document.name, "Rewind Test");
        let reloaded = service.chat().load_thread(&thread.id).unwrap().unwrap();
        assert_eq!(reloaded.messages.len(), 2);

        // 3. Edit again, then VideoAndChat back to m1: restores video AND truncates chat + strips tag.
        service
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [{ "op": "update_project", "properties": { "name": "Renamed v3" } }]
                }),
                desktop_caller(Some(pid.clone())),
            )
            .await
            .expect("edit project again");
        queue.lock().unwrap().clear();
        rewind_chat_live(
            &service,
            &mut bridge_state,
            &queue,
            &notify,
            &m1.id,
            RewindScope::VideoAndChat,
        )
        .await;
        let doc = service
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(doc.document.name, "Rewind Test");
        let reloaded = service.chat().load_thread(&thread.id).unwrap().unwrap();
        assert!(reloaded.messages.is_empty());
        let events: Vec<LiveEvent> = queue.lock().unwrap().drain(..).collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, LiveEvent::RestoreDraft(t) if t == "First note"))
        );
    }

    #[test]
    fn panel_sizes_persist_and_survive_ui_prefs_updates() {
        let dir = std::env::temp_dir().join(format!("kino-panel-sizes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        assert_eq!(read_panel_sizes(&dir), crate::state::PanelSizes::default());

        let saved = crate::state::PanelSizes {
            drawer_width: Some(520.0),
            timeline_height: Some(380.0),
            stacked_drawer_height: Some(310.0),
        };
        save_panel_sizes(&dir, &saved).expect("save panel sizes");
        assert_eq!(read_panel_sizes(&dir), saved);

        // Saving theme/settings prefs must never erase panel_sizes.
        write_persisted_ui_prefs(
            &dir,
            ThemeMode::Light,
            ThemePreference::Light,
            Some("still-water"),
            Some(false),
        )
        .expect("write ui prefs");
        assert_eq!(read_panel_sizes(&dir), saved);
        assert_eq!(read_persisted_theme_mode(&dir), Some(ThemeMode::Light));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn permissions_prefs_persist_and_survive_ui_prefs_updates() {
        let dir = std::env::temp_dir().join(format!("kino-perm-prefs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        assert_eq!(read_permissions_prefs(&dir), PermissionsPrefs::default());

        let saved = PermissionsPrefs {
            dismissed: true,
            checked_folders: vec!["desktop".to_string(), "downloads".to_string()],
        };
        save_permissions_prefs(&dir, &saved).expect("save permissions prefs");
        assert_eq!(read_permissions_prefs(&dir), saved);

        // Saving theme/settings prefs must never erase permissions prefs.
        write_persisted_ui_prefs(
            &dir,
            ThemeMode::Dark,
            ThemePreference::Dark,
            Some("rain-glass"),
            Some(true),
        )
        .expect("write ui prefs");
        assert_eq!(read_permissions_prefs(&dir), saved);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn performance_presets_round_trip_through_schema() {
        use crate::settings::PerfPreset;
        let storage = CachedStorageSnapshot {
            measured_at: Instant::now(),
            storage_bytes: 0,
            preview_cache_used_bytes: 0,
            frame_cache_used_bytes: 0,
            render_cache_used_bytes: 0,
            installed_stage_packs: Vec::new(),
            ffmpeg_ok: true,
            ffprobe_ok: true,
            gifski_ok: true,
        };
        let data_dir = Path::new("/tmp/kino-perf-roundtrip");
        for preset in PerfPreset::ALL {
            let mut ui = SettingsState::default();
            let (frames, free_mem, helpers) = preset.values();
            ui.render_frames_at_once = frames;
            ui.render_free_mem_pct = free_mem;
            ui.max_helper_agents = helpers;

            let mut dash = kino_schema::DashboardSettings::default();
            apply_ui_settings_to_schema(&ui, &mut dash);

            let synced = build_synced_settings(
                &dash,
                data_dir,
                &storage,
                "concrete",
                Some(ThemeMode::Dark),
                Some(ThemePreference::Dark),
                &[],
            );
            assert_eq!(PerfPreset::of(&synced), Some(preset));
        }
    }

    #[test]
    fn desk_sound_peaks_reads_sidecar_nonblocking_and_blocks_escapes() {
        let temp = TempDir::new("desk-sound-peaks");
        let outside = TempDir::new("desk-sound-outside");
        let mut cache = DeskSoundPeaksCache::default();

        // 1. Existing `.peaks` sidecar next to a managed audio file produces real normalized bars.
        let song = temp.path.join("track.m4a");
        fs::write(&song, b"fake-m4a-bytes").expect("write song");
        let sidecar_path = PathBuf::from(format!("{}.peaks", song.display()));
        let env = kino_audio::AudioPeaksEnvelope {
            data: kino_audio::AudioPeaksSidecar {
                version: kino_audio::AUDIO_PEAK_VERSION,
                available: true,
                reason: None,
                duration: 2.0,
                seconds_per_peak: 0.01,
                peaks: vec![0.1, 0.25, 0.5, 1.0, 0.4, 0.2],
            },
            retry_at: 0,
        };
        fs::write(
            &sidecar_path,
            serde_json::to_vec(&env).expect("serialize peaks"),
        )
        .expect("write sidecar");
        let PeaksLookup::Ready(bars) = cache.peaks_for(&temp.path, &song) else {
            panic!("expected ready bars from fresh sidecar");
        };
        assert_eq!(bars.len(), crate::desk::WAVE_BARS);
        assert!(bars.iter().any(|&b| (b - 1.0).abs() < 1e-4));
        assert!(bars.iter().any(|&b| b < 0.3));
        // Second call hits the bounded cache with identical values.
        assert_eq!(cache.peaks_for(&temp.path, &song), PeaksLookup::Ready(bars));

        // 2. Fresh unavailable sidecar (`no-audio`) returns Ready(empty) immediately without
        // requesting async decode.
        let silent = temp.path.join("silent.m4a");
        fs::write(&silent, b"silent-bytes").expect("write silent");
        let silent_sc = PathBuf::from(format!("{}.peaks", silent.display()));
        let unavail = kino_audio::AudioPeaksEnvelope {
            data: kino_audio::AudioPeaksSidecar::unavailable("no-audio"),
            retry_at: 0,
        };
        fs::write(
            &silent_sc,
            serde_json::to_vec(&unavail).expect("serialize unavail"),
        )
        .expect("write unavail sidecar");
        assert_eq!(
            cache.peaks_for(&temp.path, &silent),
            PeaksLookup::Ready(Vec::new())
        );

        // 3. Audio file with no sidecar yet returns NeedsAsync (never blocks the Tokio runtime).
        let unmeasured = temp.path.join("new-song.m4a");
        fs::write(&unmeasured, b"unmeasured-song").expect("write unmeasured");
        assert_eq!(
            cache.peaks_for(&temp.path, &unmeasured),
            PeaksLookup::NeedsAsync
        );

        // 4. Symlinks escaping `data_dir` and macOS-guarded folders are strictly blocked.
        let external_file = outside.path.join("escape.m4a");
        fs::write(&external_file, b"outside").expect("write external");
        let link = temp.path.join("escape-link.m4a");
        std::os::unix::fs::symlink(&external_file, &link).expect("create symlink");
        assert_eq!(cache.peaks_for(&temp.path, &link), PeaksLookup::Blocked);
        if let Some(home) = std::env::var_os("HOME") {
            let guarded = PathBuf::from(home).join("Downloads").join("song.wav");
            assert_eq!(cache.peaks_for(&temp.path, &guarded), PeaksLookup::Blocked);
        }
    }

    #[test]
    fn soundtrack_candidate_failures_and_status_surface_in_live_steps_and_desk() {
        let mut agent_state = AgentState::default();
        agent_state.extra.insert(
            "soundtrack".into(),
            json!({
                "candidates": [
                    {
                        "id": "yt:bad123",
                        "title": "Scorned - Rawthing",
                        "failed": "yt-dlp failed: HTTP Error 429: Too Many Requests"
                    },
                    {
                        "id": "yt:scan456",
                        "title": "Night Drive Synth",
                        "queued": true
                    },
                    {
                        "id": "yt:old789",
                        "title": "Stale Measured Song",
                        "picked": true,
                        "measure": { "bpm": 128.0 }
                    }
                ]
            }),
        );

        // While actively working, both failures and queued measurements surface.
        let mut active_steps = Vec::new();
        append_soundtrack_steps(&mut active_steps, &agent_state, true);
        assert_eq!(active_steps.len(), 2);
        assert!(active_steps[0].failed && active_steps[0].done);
        assert!(active_steps[0].detail.contains("Scorned - Rawthing"));
        assert!(
            active_steps[0]
                .detail
                .contains("yt-dlp failed: HTTP Error 429")
        );
        assert_eq!(active_steps[0].result, "Failed");
        assert!(!active_steps[1].done && !active_steps[1].failed);
        assert!(active_steps[1].detail.contains("Night Drive Synth"));

        // While idle or held, queued measurements do not stay stuck as running steps, while real
        // failures still surface.
        let mut idle_steps = Vec::new();
        append_soundtrack_steps(&mut idle_steps, &agent_state, false);
        assert_eq!(idle_steps.len(), 1);
        assert!(idle_steps[0].failed && idle_steps[0].done);

        let temp = TempDir::new("soundtrack-desk");
        let service =
            AgentService::open(kino_agent::ServiceConfig::new(&temp.path)).expect("open service");
        let mut runtime = BridgeRuntimeState::new();
        let snap = kino_agent::crew::CrewSnapshot {
            rules: Default::default(),
            members: Vec::new(),
            live: Vec::new(),
            locks: Vec::new(),
            activity: Vec::new(),
            calls: Vec::new(),
        };
        let desk = desk_entries(
            &mut runtime,
            &snap,
            None,
            "p1",
            &agent_state,
            true,
            &StudyingView::default(),
            &[],
            &service,
        );
        assert!(desk.iter().any(|e| matches!(
            &e.item,
            crate::desk::DeskItem::Words { said, target }
                if target == "Soundtrack" && said.contains("yt-dlp failed: HTTP Error 429")
        )));
        assert!(desk.iter().any(|e| matches!(
            &e.item,
            crate::desk::DeskItem::Words { said, target }
                if target == "Soundtrack" && said.contains("Measuring Night Drive Synth")
        )));
        // Stale picked/measured soundtrack candidates must NOT hijack the stage DeskItem::Words.
        assert!(!desk.iter().any(|e| matches!(
            &e.item,
            crate::desk::DeskItem::Words { said, .. } if said.contains("Stale Measured Song")
        )));
    }

    #[test]
    fn studying_cache_attaches_inspire_strips_without_reparsing_each_tick() {
        let temp = TempDir::new("studying-cache");
        let outside = TempDir::new("studying-outside");
        let records_dir = temp.path.join("inspire/records");
        let strips_a = temp.path.join("inspire/strips/file-aaa");
        let strips_b = temp.path.join("inspire/strips/file-bbb");
        let strips_bad = temp.path.join("inspire/strips/file-bad");
        fs::create_dir_all(&records_dir).expect("records dir");
        fs::create_dir_all(&strips_a).expect("strips_a");
        fs::create_dir_all(&strips_b).expect("strips_b");
        fs::create_dir_all(&strips_bad).expect("strips_bad");

        let strip_a_path = strips_a.join("000.jpg");
        let strip_b_path = strips_b.join("001.jpg");
        fs::write(&strip_a_path, b"jpg-a").expect("write strip a");
        fs::write(&strip_b_path, b"jpg-b").expect("write strip b");

        // Traversal, non-image, and symlink escape candidates must all be rejected.
        let secret_outside = outside.path.join("escape.jpg");
        fs::write(&secret_outside, b"outside-jpg").expect("write outside jpg");
        let bad_symlink = strips_bad.join("link.jpg");
        std::os::unix::fs::symlink(&secret_outside, &bad_symlink).expect("symlink");
        let non_image = strips_bad.join("notes.txt");
        fs::write(&non_image, b"not an image").expect("write txt");
        let canon_root = fs::canonicalize(&temp.path).expect("canon temp");
        assert!(
            resolve_strip_candidate(&temp.path, &canon_root, &strips_bad, "../../escape.jpg")
                .is_none()
        );
        assert!(
            resolve_strip_candidate(
                &temp.path,
                &canon_root,
                &strips_bad,
                &non_image.to_string_lossy()
            )
            .is_none()
        );
        assert!(
            resolve_strip_candidate(
                &temp.path,
                &canon_root,
                &strips_bad,
                &bad_symlink.to_string_lossy()
            )
            .is_none()
        );

        // Record A points to a stale/relocated path whose basename lives in inspire/strips/file-aaa/.
        let rec_a = json!({
            "id": "file:aaa",
            "title": "05-raycast-new.mp4",
            "strips": [{ "at": 1.0, "file": "/nonexistent/old-dir/000.jpg" }]
        });
        fs::write(records_dir.join("file-aaa.json"), rec_a.to_string()).expect("write rec a");
        // Reference B has no record file yet, only a strip image inside inspire/strips/file-bbb/.

        let mut agent_state = AgentState::default();
        agent_state.extra.insert(
            "references".into(),
            json!({
                "saved": ["file:aaa", "file:bbb"],
                "keys": { "linear-ref": "file:bbb" },
                "takes": {
                    "file:aaa": "slow push per shot",
                    "file:bbb": "tilted dark glass"
                },
                "studied": ["file:aaa"]
            }),
        );

        let canon_a = fs::canonicalize(&strip_a_path).expect("canon a");
        let canon_b = fs::canonicalize(&strip_b_path).expect("canon b");
        let mut cache = StudyingCache::default();
        let first = studying_view_cached(&mut cache, &temp.path, &agent_state);
        assert_eq!(first.saved.len(), 2);
        // Saved refs are newest-first: file:bbb then file:aaa.
        assert_eq!(
            first.saved[0].strip_path.as_deref(),
            Some(canon_b.to_string_lossy().as_ref())
        );
        assert_eq!(first.saved[0].title, "linear-ref");
        assert_eq!(
            first.saved[1].strip_path.as_deref(),
            Some(canon_a.to_string_lossy().as_ref())
        );
        assert_eq!(first.saved[1].title, "05-raycast-new.mp4");
        assert_eq!(cache.record_parses, 1);

        // Second tick with unchanged files does zero additional JSON parses!
        let second = studying_view_cached(&mut cache, &temp.path, &agent_state);
        assert_eq!(second, first);
        assert_eq!(cache.record_parses, 1);
    }

    #[test]
    fn storyboard_from_document_hides_empty_starter_scene_until_real_content_lands() {
        let mut doc = kino_schema::create_document();
        // Brand-new default document has one empty starter Scene 1 -> hidden from Film track.
        assert!(storyboard_from_document(&doc).is_empty());

        // Changing duration/background alone (still 0 layers, no board) stays hidden.
        doc.scenes[0].duration = 6.0;
        doc.scenes[0].background = kino_schema::Paint::Solid("#07090c".into());
        assert!(storyboard_from_document(&doc).is_empty());

        // Adding a real layer makes Scene 1 appear in the Film track.
        doc.scenes[0]
            .layers
            .push(kino_schema::create_layer(kino_schema::LayerType::Text));
        let with_layer = storyboard_from_document(&doc);
        assert_eq!(with_layer.len(), 1);
        assert_eq!(with_layer[0].title, "Scene 1");

        // Adding a second scene also shows scenes even if layers are empty.
        doc.scenes[0].layers.clear();
        doc.scenes.push(kino_schema::create_scene());
        assert_eq!(storyboard_from_document(&doc).len(), 2);

        // Explicit storyboard shots always appear even before any layers exist.
        let mut board_doc = kino_schema::create_document();
        board_doc.board = Some(
            serde_json::from_value(json!({
                "rev": 1,
                "music": "track-1",
                "shots": [{
                    "id": "shot-1",
                    "cue": 0.0,
                    "dur": 2.5,
                    "pacing": "beat_cut",
                    "media": "clip-1",
                    "in": 0.0,
                    "crop": "center",
                    "subject": "center",
                    "follow": "none",
                    "text": "none",
                    "sound": "music",
                    "why": "Cold open"
                }]
            }))
            .expect("valid board json"),
        );
        let with_board = storyboard_from_document(&board_doc);
        assert_eq!(with_board.len(), 1);
        assert_eq!(with_board[0].title, "Cold open");
    }

    #[tokio::test]
    async fn queue_steer_promote_and_remove_live_commands_work_end_to_end() {
        let temp = TempDir::new("queue-steer-live");
        let mut cfg = kino_agent::ServiceConfig::new(&temp.path);
        cfg.no_outside = true;
        let service = AgentService::open(cfg).expect("open service");
        let mut bridge_state = BridgeRuntimeState::new();
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let (notify, _) = broadcast::channel(16);
        let rt = tokio::runtime::Handle::current();

        let created = service
            .call(
                ToolVerb::Project,
                json!({ "action": "create", "name": "Queue Test", "width": 1920, "height": 1080 }),
                desktop_caller(None),
            )
            .await
            .expect("create project");
        let pid = created.data["project"].as_str().unwrap().to_string();
        let thread = service
            .chat()
            .create_thread(&service, ProviderKind::ClaudeCode, Some(&pid))
            .await
            .expect("create thread");

        // Start an active run so QueueChat holds prompts instead of sending immediately.
        let _run0 = service
            .chat()
            .start_run_tracked(&service, &thread.id)
            .expect("start run 1");

        handle_ui_command(
            &service,
            &rt,
            UiCommand::QueueChat {
                text: "tighten intro pacing".to_string(),
                frame_time: Some(2.0),
                range: None,
                spot: None,
            },
            &mut bridge_state,
            &queue,
            &notify,
        )
        .await;
        handle_ui_command(
            &service,
            &rt,
            UiCommand::QueueChat {
                text: "boost bass on drop".to_string(),
                frame_time: None,
                range: None,
                spot: None,
            },
            &mut bridge_state,
            &queue,
            &notify,
        )
        .await;

        let (snap, _) = build_workspace_snapshot(&service).await;
        assert_eq!(snap.queued_messages.len(), 2);
        assert_eq!(snap.queued_messages[0].text, "tighten intro pacing");
        assert_eq!(snap.queued_messages[0].frame_time_secs, Some(2.0));
        assert_eq!(snap.queued_messages[1].text, "boost bass on drop");
        // Queued prompts must not leak into agent_state.inbox while waiting.
        let agent_st = service.agent_state().read(&pid).await.unwrap();
        assert!(agent_st.inbox.is_empty());

        // Remove the second queued prompt.
        let second_id = snap.queued_messages[1].id.clone();
        handle_ui_command(
            &service,
            &rt,
            UiCommand::RemoveQueuedChat {
                queued_id: second_id,
            },
            &mut bridge_state,
            &queue,
            &notify,
        )
        .await;
        let (snap_after_remove, _) = build_workspace_snapshot(&service).await;
        assert_eq!(snap_after_remove.queued_messages.len(), 1);

        // An agent that can listen mid-turn gets the note and keeps running.
        let (run_live, mut cancel_live) = service
            .chat()
            .start_run_tracked(&service, &thread.id)
            .expect("start live run");
        let mut notes = service
            .chat()
            .open_notes(&thread.id, run_live, ProviderKind::Agy);
        handle_ui_command(
            &service,
            &rt,
            UiCommand::SteerChat {
                text: "warmer light".to_string(),
                frame_time: None,
                range: None,
                spot: None,
            },
            &mut bridge_state,
            &queue,
            &notify,
        )
        .await;
        assert_eq!(notes.try_recv().as_deref(), Ok("warmer light"));
        assert!(!*cancel_live.borrow_and_update());
        assert!(service.chat().is_active_run(&thread.id, run_live));
        // A note for another app is not handed to this one.
        assert!(
            !service
                .chat()
                .tell_running_agent(&thread.id, "@codex take over")
        );
        let (_run1, mut cancel1) = service
            .chat()
            .start_run_tracked(&service, &thread.id)
            .expect("start run without an ear");

        // Steer immediately cancels run 1, appends to chat + inbox with steer=true, and keeps queue intact.
        handle_ui_command(
            &service,
            &rt,
            UiCommand::SteerChat {
                text: "use high contrast black and white".to_string(),
                frame_time: None,
                range: None,
                spot: None,
            },
            &mut bridge_state,
            &queue,
            &notify,
        )
        .await;
        assert!(*cancel1.borrow_and_update());
        let agent_st = service.agent_state().read(&pid).await.unwrap();
        assert_eq!(agent_st.inbox.len(), 2);
        assert_eq!(agent_st.inbox[1]["steer"], json!(true));
        let (snap_after_steer, _) = build_workspace_snapshot(&service).await;
        assert_eq!(snap_after_steer.queued_messages.len(), 1);
        assert!(
            snap_after_steer
                .chat_messages
                .iter()
                .any(|m| m.text.contains("high contrast black and white"))
        );

        // Promote the remaining queued prompt immediately.
        let first_id = snap_after_steer.queued_messages[0].id.clone();
        handle_ui_command(
            &service,
            &rt,
            UiCommand::SendQueuedChatNow {
                queued_id: first_id,
            },
            &mut bridge_state,
            &queue,
            &notify,
        )
        .await;
        let (snap_after_promote, _) = build_workspace_snapshot(&service).await;
        assert!(snap_after_promote.queued_messages.is_empty());
        assert!(
            snap_after_promote
                .chat_messages
                .iter()
                .any(|m| m.text.contains("tighten intro pacing"))
        );

        // QueueChat when idle falls through and sends immediately so nothing gets stranded.
        handle_ui_command(
            &service,
            &rt,
            UiCommand::QueueChat {
                text: "export preview".to_string(),
                frame_time: None,
                range: None,
                spot: None,
            },
            &mut bridge_state,
            &queue,
            &notify,
        )
        .await;
        let (snap_idle, _) = build_workspace_snapshot(&service).await;
        assert!(snap_idle.queued_messages.is_empty());
        assert!(
            snap_idle
                .chat_messages
                .iter()
                .any(|m| m.text.contains("export preview"))
        );
    }
}
