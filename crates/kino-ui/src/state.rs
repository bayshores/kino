//! Complete UI state model, navigation enums, GPUI actions, and deterministic snapshot fixtures.
//!
//! All copy in this module follows kino's plain-English design contract:
//! - Active agent sessions are labeled `"Agent"` (or `"Agent 1"`, `"Agent 2"` for multiple).
//! - `.riv` files are described as `"Animated vector"` / `"Vector rig"` / `"Animated vector (.riv)"`.
//! - No `"A · B"` dot-separated label strings and no connection jargon.

use gpui::actions;
use serde::{Deserialize, Serialize};

use crate::theme::{ThemeMode, ThemePreference};

actions!(
    kino,
    [
        ToggleTheme,
        ToggleTimeline,
        ToggleDrawer,
        ToggleFollowAgent,
        TogglePlay,
        StepBack,
        StepForward,
        UndoTurn,
        RedoTurn,
        StartRender,
        OpenPalette,
        ToggleShortcuts,
        OpenPermissions,
        GoYourVideo,
        GoProjects,
        OpenTools,
        GoSettings,
        CheckForUpdates,
        AboutKino,
        HideApp,
        HideOtherApps,
        ShowAllApps,
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen,
        OpenReleaseNotes,
        OpenProjectPage,
        CloseOverlay,
        OpenLicenses,
        CutText,
        CopyText,
        PasteText,
        SelectAll,
        CloseWindow,
    ]
);

/// Top-level screen in the consolidated 1 + 1 + 2 architecture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AppScreen {
    /// Primary Morphing Stage ("Your video").
    #[default]
    YourVideo,
    /// Secondary Screen 1: Projects grid (Active / Trash).
    Projects,
    /// Secondary Screen 2: Settings (5 left-nav sections).
    Settings(SettingsSection),
}

/// Which part of `Settings` is open. `General` is the page of tiles; every other value is the
/// tile whose full options are open over it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SettingsSection {
    #[default]
    General,
    Theme,
    Home,
    Agents,
    Video,
    AskFirst,
    Alerts,
    Performance,
    Storage,
    Icon,
    Updates,
}

impl SettingsSection {
    pub fn label(self) -> &'static str {
        match self {
            Self::General => "Settings",
            Self::Theme => "Theme",
            Self::Home => "Home",
            Self::Agents => "Agents",
            Self::Video => "Video",
            Self::AskFirst => "Stop to check",
            Self::Alerts => "Alerts",
            Self::Performance => "Performance",
            Self::Storage => "Storage",
            Self::Icon => "App icon",
            Self::Updates => "Updates",
        }
    }
}

/// First-open stage background mode (`Rotate on return`, `Pinned`, or `Plain`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageBackgroundMode {
    #[default]
    Rotate,
    Pinned,
    Plain,
}

/// Stage backdrop motion mode (`Ambient loop` or `Still frame`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageMotionMode {
    #[default]
    Ambient,
    Still,
}

/// Active inline popover inside the New Video dock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NewVideoPopover {
    #[default]
    None,
    Format,
    Agent,
}

/// Filter tab on the Projects screen (`Mine`, `Tests`, `Trash`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProjectsFilter {
    #[default]
    Mine,
    Tests,
    Trash,
}

/// A mark made while playing starts this long before the press: people mark a moment 1 to 6 s
/// after it passed.
pub const REACTION_MARK_LAG_SECS: f64 = 3.0;

/// Good or Bad reaction mark placed on the stage scrub bar (`m` / `Shift+M`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReactionKind {
    Good,
    Bad,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReactionMark {
    pub id: String,
    pub time_secs: f64,
    pub end_secs: Option<f64>,
    pub kind: ReactionKind,
    /// The scene the mark was made in (empty: the only scene).
    #[serde(default)]
    pub scene_id: String,
}

/// Spatially-pinned note marker on the main stage canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PinnedStageNote {
    pub id: String,
    pub time_secs: f64,
    pub x_norm: f32,
    pub y_norm: f32,
    pub w_norm: Option<f32>,
    pub h_norm: Option<f32>,
    pub layer_name: Option<String>,
    pub text: String,
    pub status: String,
    pub urgent: bool,
}

/// Whether kino may show system notifications.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotifyState {
    /// macOS has not asked the person yet: an Allow button asks.
    #[default]
    Ask,
    Allowed,
    /// The person said no: only System Settings can change it.
    Denied,
    /// A build outside the app bundle cannot show them.
    Unavailable,
}

impl NotifyState {
    pub fn from_platform(permission: kino_platform::notify::NotifyPermission) -> Self {
        use kino_platform::notify::NotifyPermission as P;
        match permission {
            P::Allowed => Self::Allowed,
            P::Denied => Self::Denied,
            P::Unavailable => Self::Unavailable,
            P::NotAsked | P::Unknown => Self::Ask,
        }
    }
}

/// Waiting item surfaced in the Topbar NeedsBar and Drawer NeedsYouCard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeedsItem {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub kind: String,
    pub project_id: String,
    pub elsewhere: bool,
    /// The option names of a waiting question, A to D in order; empty for the other kinds.
    #[serde(default)]
    pub options: Vec<String>,
}

/// The word a person sees for a mode.
pub fn approval_mode_name(mode: kino_schema::ApprovalMode) -> &'static str {
    match mode {
        kino_schema::ApprovalMode::Ask => "Ask",
        kino_schema::ApprovalMode::Auto => "Auto",
    }
}

/// The one question an answer is for: the project that asked and the item's id there (a stop's
/// `C2`, an approval's `Q1`, a round's `T3`). Ids repeat across projects, so an answer always
/// carries both. An empty target matches nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DecisionTarget {
    pub project_id: String,
    pub item_id: String,
}

impl DecisionTarget {
    pub fn new(project_id: impl Into<String>, item_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            item_id: item_id.into(),
        }
    }
}

/// Where a frame note stands: queued until the agent's next call takes it (sent when it was
/// handed to an agent channel), working once it read it, fixed when it replied, done when the
/// person said it looks good.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoteStatus {
    Queued,
    Sent,
    Working,
    Fixed,
    Done,
}

impl NoteStatus {
    /// The note's stored status as the person sees it.
    pub fn of(status: Option<&str>, handed_over: bool) -> Self {
        match status {
            Some("resolved") => Self::Done,
            Some("addressed") => Self::Fixed,
            Some("seen") => Self::Working,
            _ if handed_over => Self::Sent,
            _ => Self::Queued,
        }
    }

    /// One plain word for the note's line.
    pub fn word(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Sent => "sent",
            Self::Working => "working",
            Self::Fixed => "fixed",
            Self::Done => "done",
        }
    }
}

/// A frame note's lifecycle, shown on its chat message (`message_id`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteRow {
    pub id: String,
    pub message_id: String,
    pub status: NoteStatus,
    /// The note holds for every later edit.
    pub always: bool,
}

/// An agent edit stopped because it would remove what an always note keeps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoppedEdit {
    pub id: String,
    /// What the agent tried, such as "delete Logo".
    pub summary: String,
    /// The agent's name for the "Let ..." answer.
    pub agent: String,
    /// The always note that stopped it.
    pub note_text: Option<String>,
}

/// One ready answer to a material need.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeedOption {
    /// 1-based, as the agent numbered it.
    pub number: usize,
    pub label: String,
    pub cost: String,
    pub recommended: bool,
}

/// What the material cannot give the video: a question with ready answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialNeed {
    pub id: String,
    pub ask: String,
    /// The recommended option first.
    pub options: Vec<NeedOption>,
    /// `None` while open; otherwise the chip for the answer ("you have it", the picked option).
    pub answered: Option<String>,
}

/// The notes lifecycle shown in the chat view: note states, stopped edits and material needs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NotesView {
    pub notes: Vec<NoteRow>,
    pub stopped: Vec<StoppedEdit>,
    pub needs: Vec<MaterialNeed>,
}

impl NotesView {
    pub fn note_for(&self, message_id: &str) -> Option<&NoteRow> {
        self.notes.iter().find(|n| n.message_id == message_id)
    }
}

/// Multi-scene summary entry for the Stage scene switcher (`{` / `}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneSummary {
    pub id: String,
    pub name: String,
    pub duration_secs: f64,
    /// Nothing built in it yet: no layers and the new scene's plain background.
    #[serde(default)]
    pub empty: bool,
}

/// Guest comment received on a share link.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewerComment {
    pub id: String,
    pub author: String,
    pub text: String,
    pub time_secs: f64,
    pub resolved: bool,
}

/// Runtime descriptor for a built-in or user-installed Stage Theme pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledStagePack {
    pub id: String,
    pub name: String,
    pub tagline: String,
    pub placeholder: String,
    pub cta: String,
    pub dock: DockLayout,
    pub left_aligned: bool,
    pub accent_hex: u32,
    pub scrim_pct: u8,
    pub builtin: bool,
    pub easter_egg: bool,
    pub size_bytes: u64,
}

/// Five automatic states of the Morphing Stage ("Your video").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StageMode {
    NewVideo,
    #[default]
    Live,
    Decision(DecisionKind),
    Reference,
    Storyboard,
}

/// Modes supported inside the Unified Decision Overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DecisionKind {
    Stop,
    Approval,
    TrySketch,
    TryQuestion,
    Variants,
    Judge,
    Pick,
}

impl DecisionKind {
    /// The question puts options side by side; a checkpoint or a permission has none to compare.
    pub fn compares_options(self) -> bool {
        !matches!(self, Self::Stop | Self::Approval)
    }

    pub fn uses_media_width(self) -> bool {
        matches!(
            self,
            Self::Stop | Self::TrySketch | Self::Variants | Self::Judge | Self::Pick
        )
    }
}

/// The drawer's two views: Notes (`Chat`) and `Activity`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DrawerTab {
    /// A tab saved before the Project tab was removed opens on Notes.
    #[default]
    #[serde(alias = "Project")]
    Chat,
    Activity,
}

impl DrawerTab {
    pub const ALL: [Self; 2] = [Self::Chat, Self::Activity];

    pub fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat",
            Self::Activity => "Activity",
        }
    }
}

/// What a rewind rolls back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RewindScope {
    VideoAndChat,
    VideoOnly,
    ChatOnly,
}

/// Lightweight overlays rendered above the active screen without navigating away.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverlayState {
    #[default]
    None,
    Palette {
        query: String,
    },
    Shortcuts,
    Permissions,
    Share,
    Confirm {
        title: String,
        detail: String,
        confirm_label: String,
        action_id: String,
    },
    Rewind {
        /// When `None`, the person is picking which user message to rewind to.
        /// When `Some(id)`, the person is picking what to rewind.
        target_message_id: Option<String>,
        /// Highlighted row in the current step.
        selected: usize,
        /// True when opened directly from a message's Rewind click.
        direct: bool,
    },
    ProjectSwitcher,
    RenderMenu,
    DropTarget,
}

/// Five Tahoe liquid-glass dock layouts for the `New Video` stage state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DockLayout {
    #[default]
    TahoeGlass,
    SplitIslands,
    TwoTierConsole,
    SculptedCradle,
    WhisperRail,
}

impl DockLayout {
    pub const ALL: [Self; 5] = [
        Self::TahoeGlass,
        Self::SplitIslands,
        Self::TwoTierConsole,
        Self::SculptedCradle,
        Self::WhisperRail,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::TahoeGlass => "tahoe-glass",
            Self::SplitIslands => "split-islands",
            Self::TwoTierConsole => "two-tier-console",
            Self::SculptedCradle => "sculpted-cradle",
            Self::WhisperRail => "whisper-rail",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::TahoeGlass => "Tahoe glass",
            Self::SplitIslands => "Split islands",
            Self::TwoTierConsole => "Two-tier console",
            Self::SculptedCradle => "Sculpted cradle",
            Self::WhisperRail => "Whisper rail",
        }
    }

    pub fn cta_label(self) -> &'static str {
        match self {
            Self::TahoeGlass => "Start",
            Self::SplitIslands => "Roll",
            Self::TwoTierConsole => "Start",
            Self::SculptedCradle => "Begin",
            Self::WhisperRail => "Roll",
        }
    }
}

/// Static descriptor for one of the 12 bundled Blender Stage Theme packs (1:1 with `kino_schema::builtin_stage_themes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageThemeMeta {
    pub id: &'static str,
    pub name: &'static str,
    pub tagline: &'static str,
    pub placeholder: &'static str,
    pub cta: &'static str,
    pub default_dock: DockLayout,
    pub left_aligned: bool,
    pub accent_hex: u32,
    pub default_scrim_pct: u8,
    pub easter_egg: bool,
}

/// All 12 bundled Stage Theme packs (10 core editions + 2 unlockable editions).
pub const STAGE_THEMES: [StageThemeMeta; 12] = [
    StageThemeMeta {
        id: "rain-glass",
        name: "Rain Glass",
        tagline: "what's the edit?",
        placeholder: "drop clips, a song, or the vibe you want...",
        cta: "Roll",
        default_dock: DockLayout::TahoeGlass,
        left_aligned: false,
        accent_hex: 0x8ab4f8,
        default_scrim_pct: 22,
        easter_egg: false,
    },
    StageThemeMeta {
        id: "long-shutter",
        name: "Long Shutter",
        tagline: "make it move.",
        placeholder: "name the motion, pace, or drop a track to cut to...",
        cta: "Start",
        default_dock: DockLayout::SplitIslands,
        left_aligned: false,
        accent_hex: 0xbec9dc,
        default_scrim_pct: 24,
        easter_egg: false,
    },
    StageThemeMeta {
        id: "seascape",
        name: "Seascape",
        tagline: "what's in your head?",
        placeholder: "pitch a mood, a cut, or drop footage here...",
        cta: "Roll",
        default_dock: DockLayout::TwoTierConsole,
        left_aligned: false,
        accent_hex: 0x94b8d4,
        default_scrim_pct: 20,
        easter_egg: false,
    },
    StageThemeMeta {
        id: "concrete",
        name: "Concrete",
        tagline: "start from scratch.",
        placeholder: "describe the sequence, pacing, or opening frame...",
        cta: "Build",
        default_dock: DockLayout::TahoeGlass,
        left_aligned: false,
        accent_hex: 0xb8c0ca,
        default_scrim_pct: 22,
        easter_egg: false,
    },
    StageThemeMeta {
        id: "still-water",
        name: "Still Water",
        tagline: "put it on screen.",
        placeholder: "describe the story, tempo, or drop your footage...",
        cta: "Roll",
        default_dock: DockLayout::TahoeGlass,
        left_aligned: false,
        accent_hex: 0x8fb5c9,
        default_scrim_pct: 22,
        easter_egg: false,
    },
    StageThemeMeta {
        id: "studio-glass",
        name: "Studio Glass",
        tagline: "say the vision.",
        placeholder: "describe the shots, rhythm, or drop reference clips...",
        cta: "Start",
        default_dock: DockLayout::TahoeGlass,
        left_aligned: false,
        accent_hex: 0xa7bed6,
        default_scrim_pct: 22,
        easter_egg: false,
    },
    StageThemeMeta {
        id: "mist-pine",
        name: "Mist Pine",
        tagline: "cut starts here.",
        placeholder: "set the pace, drop footage, or pitch a scene...",
        cta: "Start",
        default_dock: DockLayout::TahoeGlass,
        left_aligned: true,
        accent_hex: 0x8fb8a6,
        default_scrim_pct: 24,
        easter_egg: false,
    },
    StageThemeMeta {
        id: "silk-shadow",
        name: "Silk Shadow",
        tagline: "roll something good.",
        placeholder: "bring a track, a mood, or a rough idea...",
        cta: "Make",
        default_dock: DockLayout::SculptedCradle,
        left_aligned: false,
        accent_hex: 0xb6beca,
        default_scrim_pct: 20,
        easter_egg: false,
    },
    StageThemeMeta {
        id: "monolith",
        name: "Monolith",
        tagline: "frame one.",
        placeholder: "describe the cut, typography, or drop raw footage...",
        cta: "Cut",
        default_dock: DockLayout::SculptedCradle,
        left_aligned: false,
        accent_hex: 0xaab4c2,
        default_scrim_pct: 24,
        easter_egg: false,
    },
    StageThemeMeta {
        id: "horizon",
        name: "Horizon",
        tagline: "show me the scene.",
        placeholder: "sketch the world, shot scale, or drop a reference...",
        cta: "Go",
        default_dock: DockLayout::WhisperRail,
        left_aligned: false,
        accent_hex: 0x99b4d4,
        default_scrim_pct: 20,
        easter_egg: false,
    },
    StageThemeMeta {
        id: "angel-hour",
        name: "Angel Hour",
        tagline: "get in the timeline.",
        placeholder: "sync ratio 100%, drop the opening cut...",
        cta: "Launch",
        default_dock: DockLayout::TwoTierConsole,
        left_aligned: false,
        accent_hex: 0x8ea8c7,
        default_scrim_pct: 24,
        easter_egg: true,
    },
    StageThemeMeta {
        id: "late-night-cut",
        name: "Late Night Cut",
        tagline: "locked in.",
        placeholder: "3am timeline, no filler, just the cut...",
        cta: "Cut",
        default_dock: DockLayout::WhisperRail,
        left_aligned: false,
        accent_hex: 0x9ab0c8,
        default_scrim_pct: 22,
        easter_egg: true,
    },
];

/// Looks up a bundled Stage Theme by ID, falling back to `rain-glass`.
pub fn stage_theme_by_id(id: &str) -> &'static StageThemeMeta {
    STAGE_THEMES
        .iter()
        .find(|t| t.id == id)
        .unwrap_or(&STAGE_THEMES[0])
}

/// Formats an active agent label without invented pet names (`"Agent"`, `"Agent 1"`, `"Agent 2"`).
pub fn format_agent_label(index: usize, total: usize) -> String {
    if total <= 1 {
        "Agent".to_string()
    } else {
        format!("Agent {}", index + 1)
    }
}

/// Formats seconds as `m:ss` (or `m:ss.ff` for frame-accurate stage clocks).
pub fn format_timecode(secs: f64, fps: u32) -> String {
    let clamped = secs.max(0.0);
    let total_secs = clamped.floor() as u64;
    let mins = total_secs / 60;
    let rem_secs = total_secs % 60;
    let frame = ((clamped - clamped.floor()) * fps.max(1) as f64).floor() as u64;
    format!("{mins}:{rem_secs:02}.{frame:02}")
}

/// Formats seconds as short `m:ss` timestamp for chips and durations.
pub fn format_short_time(secs: f64) -> String {
    let total_secs = secs.max(0.0).round() as u64;
    let mins = total_secs / 60;
    let rem_secs = total_secs % 60;
    format!("{mins}:{rem_secs:02}")
}

/// A moment of the film as `m:ss`: the second it is in, as the clock under the film counts.
pub fn format_moment(secs: f64) -> String {
    format_short_time(secs.max(0.0).floor())
}

/// Metadata for a kino video project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub id: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub duration_secs: f64,
    pub rev: u64,
    pub updated_label: String,
    pub aspect_label: String,
    pub trashed: bool,
    /// The folder the video sits in on the Projects screen (its name), set by agents.
    #[serde(default)]
    pub folder: Option<String>,
}

impl Default for ProjectMeta {
    fn default() -> Self {
        Self {
            id: "untitled".to_string(),
            title: "Untitled video".to_string(),
            width: 1920,
            height: 1080,
            fps: 30,
            duration_secs: 1.0,
            rev: 1,
            updated_label: "Just now".to_string(),
            aspect_label: "16:9 1080p".to_string(),
            trashed: false,
            folder: None,
        }
    }
}

/// A file in the open video's media that goes with the note being written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteFile {
    pub name: String,
    /// Its address in the media library.
    pub src: String,
}

/// One layer or Film shot highlighted on the timeline and attached to a Notes message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointedTimelineItem {
    pub id: String,
    pub name: String,
    pub is_shot: bool,
}

/// Kind of layer bar drawn inside a `18px` timeline row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayerKind {
    Video,
    Text,
    Shape,
    VectorRig,
    Scene3D,
    Audio,
    Effect,
}

/// Single row in the expanded timeline (`TIMELINE_ROW_H = 18px`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimelineLayer {
    pub id: String,
    pub name: String,
    pub kind: LayerKind,
    pub start_secs: f64,
    pub end_secs: f64,
    pub selected: bool,
    pub muted: bool,
    /// When `Some(idx)`, highlights this row with the `idx`-th active agent's color.
    pub active_agent_index: Option<usize>,
    /// The agent changed this layer since the person last looked, or in the turn under review.
    #[serde(default)]
    pub changed: bool,
    /// The layer's box on the frame as fractions of the scene (left, top, width, height), from
    /// its saved position and size; `None` when it has no box of its own (sound, a grouped child).
    #[serde(default)]
    pub frame_box: Option<[f32; 4]>,
}

/// Under-stage voice line state locked strictly to the video frame's left and right edges.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VoiceState {
    pub working: bool,
    pub headline: String,
    pub can_undo: bool,
    pub inline_confirm_prompt: Option<String>,
    pub active_render: Option<ActiveRender>,
    /// Unix timestamp (ms) when the current agent turn began, for live elapsed duration.
    #[serde(default)]
    pub work_started_at_ms: Option<i64>,
    /// Short phase label while working (e.g. "Starting Agy", "Thinking", "Searching library").
    #[serde(default)]
    pub work_phase: String,
}

/// A render that runs now. The numbers are the engine's own; nothing is guessed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ActiveRender {
    pub format_label: String,
    pub progress_pct: u8,
    /// "about 20 seconds left"; empty while the engine cannot tell yet.
    pub eta_label: String,
    /// Frames drawn, of `frames_total` (0 before the first frame).
    #[serde(default)]
    pub frames_done: u64,
    #[serde(default)]
    pub frames_total: u64,
    /// The video being saved.
    #[serde(default)]
    pub project_id: String,
    /// Where the file goes.
    #[serde(default)]
    pub path: String,
    /// True for a final render and for one the person started: the film's pictures light up in
    /// the timeline's place. An agent's own draft leaves the timeline alone.
    #[serde(default)]
    pub takes_stage: bool,
}

impl ActiveRender {
    /// Takes over what the engine reports.
    pub fn set_frames(&mut self, done: u64, total: u64, secs_left: Option<u64>) {
        self.frames_done = done.min(total);
        self.frames_total = total;
        self.progress_pct = (self.share() * 100.0).floor() as u8;
        self.eta_label = secs_left
            .filter(|_| total > 0)
            .map(time_left_words)
            .unwrap_or_default();
    }

    /// The done part, 0 to 1.
    pub fn share(&self) -> f32 {
        if self.frames_total > 0 {
            (self.frames_done as f32 / self.frames_total as f32).clamp(0.0, 1.0)
        } else {
            f32::from(self.progress_pct.min(100)) / 100.0
        }
    }

    /// "62%, about 20 seconds left", as much of it as is known.
    pub fn progress_words(&self) -> String {
        if self.frames_total == 0 && self.progress_pct == 0 {
            return "Getting ready".to_string();
        }
        match self.eta_label.as_str() {
            "" => format!("{}%", self.progress_pct.min(100)),
            left => format!("{}%, {left}", self.progress_pct.min(100)),
        }
    }
}

/// "about 20 seconds left": to the nearest 5 s under a minute, to the minute above.
fn time_left_words(secs: u64) -> String {
    match secs {
        0..=4 => "a few seconds left".to_string(),
        5..=57 => format!("about {} seconds left", (secs + 2) / 5 * 5),
        58..=90 => "about a minute left".to_string(),
        _ => format!("about {} minutes left", (secs + 30) / 60),
    }
}

/// "godspeed Trailer.mp4" of a path, or the path itself.
fn file_name_of(path: &str) -> &str {
    std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
}

/// The folder a render goes to, as people name it ("Movies"). `None` for kino's own folder of
/// renders, which says nothing.
pub fn render_folder(path: &str) -> Option<&str> {
    std::path::Path::new(path)
        .parent()
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str())
        .filter(|name| *name != "renders")
}

/// The card a finished render leaves on the stage: open the file, show it in Finder, its size
/// and its length.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RenderDoneCard {
    pub path: String,
    /// "4.2 MB"; empty when the size is unknown.
    pub size_label: String,
    /// "0:12"; empty when the length is unknown.
    pub length_label: String,
    /// The film's length in seconds, when known.
    #[serde(default)]
    pub length_secs: Option<f64>,
    /// "1080p"; empty when the picture size is unknown.
    #[serde(default)]
    pub picture_label: String,
    /// The video that was saved; empty in older data.
    #[serde(default)]
    pub project_id: String,
    /// True for a final render (see `ActiveRender::takes_stage`).
    #[serde(default)]
    pub is_final: bool,
}

impl RenderDoneCard {
    pub fn new(path: String, bytes: Option<u64>, duration_secs: Option<f64>) -> Self {
        let bytes = bytes.or_else(|| std::fs::metadata(&path).ok().map(|m| m.len()));
        Self {
            size_label: bytes.map(format_file_size).unwrap_or_default(),
            length_label: duration_secs
                .filter(|s| s.is_finite() && *s > 0.0)
                .map(format_short_time)
                .unwrap_or_default(),
            length_secs: duration_secs.filter(|s| s.is_finite() && *s > 0.0),
            path,
            ..Self::default()
        }
    }

    /// The file's name, shown on the card.
    pub fn file_name(&self) -> &str {
        file_name_of(&self.path)
    }

    /// "46 seconds, 1080p, 38 MB, in Movies": the facts that are known.
    pub fn facts(&self) -> String {
        let length = self.length_secs.map(|secs| match secs.round() as u64 {
            1 => "1 second".to_string(),
            secs @ 0..=90 => format!("{secs} seconds"),
            _ => self.length_label.clone(),
        });
        [
            length,
            Some(self.picture_label.clone()),
            Some(self.size_label.clone()),
            render_folder(&self.path).map(|folder| format!("in {folder}")),
        ]
        .into_iter()
        .flatten()
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// Why a render did not save, as far as kino can tell from the engine's words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenderFailReason {
    DiskFull,
    #[default]
    Other,
}

/// A render that did not save: stays until the next render starts or the person dismisses it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderFailedCard {
    /// The video whose render failed (`AppState::open_render_failed` shows only the open one's).
    pub project_id: String,
    pub reason: RenderFailReason,
    /// The engine's own words.
    pub detail: String,
}

impl RenderFailedCard {
    pub fn new(project_id: &str, error: &str) -> Self {
        let words = error.to_ascii_lowercase();
        let disk_full = ["no space left on device", "os error 28", "disk full"]
            .iter()
            .any(|sign| words.contains(sign));
        Self {
            project_id: project_id.to_string(),
            reason: if disk_full {
                RenderFailReason::DiskFull
            } else {
                RenderFailReason::Other
            },
            detail: error.to_string(),
        }
    }
}

/// "812 KB", "4.2 MB", "1.3 GB".
pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1000.0;
    let b = bytes as f64;
    if b < KB * KB {
        format!("{} KB", (b / KB).round().max(1.0) as u64)
    } else if b < KB * KB * KB {
        let mb = b / (KB * KB);
        format!("{mb:.*} MB", usize::from(mb < 10.0))
    } else {
        format!("{:.1} GB", b / (KB * KB * KB))
    }
}

/// One step the agent took: one kino call, in plain words, shown in `Notes`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkStep {
    /// What the call does, in plain words ("Editing").
    pub summary: String,
    pub done: bool,
    /// The agent's own reason for the call (its `why`).
    #[serde(default)]
    pub detail: String,
    /// What the call did ("4 changes, 2 new").
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub failed: bool,
    /// When the call finished, in Unix milliseconds.
    #[serde(default)]
    pub at_ms: Option<i64>,
    /// What the call touched: a command, path, pattern, query or URL (secrets masked).
    #[serde(default)]
    pub target: String,
    /// macOS-guarded places the call reached ("Music", "Downloads", "Google Drive").
    #[serde(default)]
    pub places: Vec<String>,
}

impl WorkStep {
    /// The short form of the target shown on the step's line: a file's name for a path, else
    /// the command, pattern or address itself.
    pub fn target_label(&self) -> String {
        let t = self.target.trim();
        if t.starts_with('/') && !t.contains(' ') {
            crate::desk::file_name(std::path::Path::new(t))
        } else {
            t.to_string()
        }
    }
}

/// One step in the agent's plan checklist.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStepItem {
    pub text: String,
    pub done: bool,
}

/// Where the agent is in its plan: steps ticked off, steps in all, the next step's words,
/// whether the draft plan is waiting for the person's approval, and the full ordered checklist.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanProgress {
    pub done: usize,
    pub total: usize,
    pub current: String,
    #[serde(default)]
    pub awaiting_approval: bool,
    #[serde(default)]
    pub steps: Vec<PlanStepItem>,
}

/// Steps shown before older ones fold into a "+N earlier" chip.
pub const WORK_STEPS_SHOWN: usize = 6;
/// The id that opens the live step list's older steps in `AppState::open_steps`.
pub const LIVE_STEPS_ID: &str = "live";
/// The id that expands the full plan checklist in `AppState::open_steps`.
pub const PLAN_STEPS_ID: &str = "plan";

/// Entry inside Drawer -> `Chat` (merges chat and frame-pinned notes).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub sender: String,
    pub is_user: bool,
    pub text: String,
    pub timestamp_label: String,
    pub frame_time_secs: Option<f64>,
    pub is_frame_note: bool,
    pub work_steps: Vec<WorkStep>,
    /// Project revision saved when the user sent this note, for rewind checkpoints.
    #[serde(default)]
    pub project_rev: Option<u64>,
}

/// One prompt waiting in the queue to run automatically after the active agent turn finishes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QueuedChatItem {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub frame_time_secs: Option<f64>,
}

/// Single tool call inside Drawer -> `Activity`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCallItem {
    pub id: String,
    pub agent_index: usize,
    pub summary: String,
    pub tool_name: String,
    pub detail: String,
    pub duration_label: String,
    pub can_see: bool,
    pub can_undo: bool,
    pub inspected_frames: Vec<InspectedFrame>,
}

/// Inspected frame tile shown inline inside `Activity` when `See` is opened.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InspectedFrame {
    pub label: String,
    pub time_secs: f64,
    pub note: String,
    /// The scene the frame was rendered from (the timeline marks frames of the shown scene).
    #[serde(default)]
    pub scene_id: String,
}

/// Chronological edit turn grouping tool calls inside `Activity`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActivityTurn {
    pub id: String,
    pub number: u32,
    pub summary: String,
    pub timestamp_label: String,
    pub expanded: bool,
    pub can_undo: bool,
    pub calls: Vec<ToolCallItem>,
    /// The turn changed the video and is not undone: the person may revert it, newest or not.
    #[serde(default)]
    pub can_revert: bool,
    /// Layers the turn's saves added or changed.
    #[serde(default)]
    pub changed_layer_ids: Vec<String>,
    /// The version the turn's last save made (0 when it saved nothing).
    #[serde(default)]
    pub after_rev: u64,
    /// Frames the agent rendered to look at during the turn.
    #[serde(default)]
    pub looked: Vec<InspectedFrame>,
}

impl ActivityTurn {
    /// The turn saved something. A turn that only looked at the video is not an edit.
    pub fn edited(&self) -> bool {
        self.after_rev > 0 || !self.calls.is_empty()
    }
}

/// Active agent session. Its card shows for one agent too; the multi-agent controls (watch,
/// pause, stop) only appear when `crew.len() >= 2`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrewMember {
    pub id: String,
    pub index: usize,
    pub status: String,
    pub working: bool,
    pub held: bool,
    pub watched: bool,
    pub task_summary: String,
    /// The app the agent runs in ("Claude Code", "Codex"); empty when it did not say.
    #[serde(default)]
    pub app: String,
    /// Optional model identifier reported by the agent (`KINO_AGENT_MODEL`).
    #[serde(default)]
    pub model: String,
    /// Optional role label reported by the agent (`KINO_AGENT_ROLE`).
    #[serde(default)]
    pub role: String,
    /// Its recent finished calls, newest first (at most `CREW_RECENT_SHOWN`).
    #[serde(default)]
    pub recent: Vec<CrewCallChip>,
}

/// Recent calls shown on an agent's card.
pub const CREW_RECENT_SHOWN: usize = 4;

/// One recent call on an agent's card: the tool, whether it worked, and the agent's reason.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrewCallChip {
    pub verb: String,
    pub ok: bool,
    #[serde(default)]
    pub why: String,
}

/// What the agent studies now: references this turn's inspire calls found, and the project's
/// saved references with their frame strips and what each lends the video.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StudyingView {
    pub found: Vec<FoundRef>,
    pub saved: Vec<SavedRefView>,
}

impl StudyingView {
    pub fn is_empty(&self) -> bool {
        self.found.is_empty() && self.saved.is_empty()
    }
}

/// A reference an inspire search of the current turn found.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FoundRef {
    pub id: String,
    pub title: String,
    pub maker: String,
    pub length_label: String,
    /// A measured sound effect: the person can mark it use or no.
    #[serde(default)]
    pub sound: bool,
    /// The person's mark on a sound: `Some(true)` use, `Some(false)` no.
    #[serde(default)]
    pub taste: Option<bool>,
}

/// A reference saved to the project: its name, its take and a strip of its frames.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedRefView {
    pub id: String,
    pub title: String,
    pub take: String,
    /// A strip picture on this Mac (6 frames side by side), when the reference has one.
    pub strip_path: Option<String>,
    pub studied: bool,
}

/// Quality check surfaced in Drawer -> `Project` (and count badge on tab).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckSeverity {
    Ok,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QualityCheck {
    pub id: String,
    pub severity: CheckSeverity,
    pub title: String,
    pub detail: String,
    pub frame_time_secs: f64,
}

/// Checkpoint stop listed in `Project` and `Settings > Ask me first`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopCheckpoint {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub reached: bool,
}

/// Attached media file listed in `Project -> Media`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaItem {
    pub id: String,
    pub name: String,
    pub kind_label: String,
    pub duration_label: String,
    pub size_label: String,
}

/// Completed or failed render record in `Project -> Renders`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderRecord {
    pub id: String,
    pub format_label: String,
    pub output_path: String,
    pub size_label: String,
    pub created_label: String,
    pub succeeded: bool,
}

/// Single option inside the Unified Decision Overlay (`Try`, `Variants`, `Pick`, `Judge`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionOption {
    pub id: String,
    pub letter: char,
    pub title: String,
    pub detail: String,
    pub recommended: bool,
    pub pick_label: String,
}

/// Payload rendered by Morphing Stage -> `Decision Overlay`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionPayload {
    pub kind: DecisionKind,
    /// The question this shows; an answer goes to exactly this one.
    #[serde(default)]
    pub target: DecisionTarget,
    pub question: String,
    pub context_detail: Option<String>,
    pub options: Vec<DecisionOption>,
    pub watched_index: usize,
    pub span_start_secs: Option<f64>,
    pub span_end_secs: Option<f64>,
    pub note_text: String,
    pub primary_label: String,
    pub secondary_label: Option<String>,
    pub reject_label: Option<String>,
}

/// Payload rendered by Morphing Stage -> `Reference` mode (waveform + plain words, never a big thumbnail).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReferencePayload {
    pub title: String,
    pub source_label: String,
    pub duration_secs: f64,
    pub tempo_label: String,
    pub mood_label: String,
    pub reason: String,
    pub playing: bool,
    pub playhead_secs: f64,
    /// Normalized peak amplitudes in `0.0..=1.0`.
    pub waveform_peaks: Vec<f32>,
    /// Normalized beat marker positions in `0.0..=1.0`.
    pub beat_markers: Vec<f32>,
    /// The media file the waveform, tempo and beats are measured from.
    #[serde(default)]
    pub media_id: String,
    /// The file was measured: empty peaks then mean it has no sound.
    #[serde(default)]
    pub measured: bool,
}

/// Shot tile inside Morphing Stage -> `Storyboard` mode.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoryboardShot {
    pub id: String,
    pub index: usize,
    pub title: String,
    pub duration_secs: f64,
    pub note: Option<String>,
    pub selected: bool,
}

/// Share capability link shown in the anchored Share popover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareLinkItem {
    pub id: String,
    pub label: String,
    pub role_label: String,
    pub url: String,
}

fn on_by_default() -> bool {
    true
}

/// Persisted user settings reflected across `Settings` and live UI chrome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsState {
    /// The picture in the Dock.
    #[serde(default)]
    pub app_icon: kino_schema::AppIcon,
    pub stage_theme_id: String,
    pub pinned_stage_id: String,
    pub stage_mode: StageBackgroundMode,
    pub stage_motion: StageMotionMode,
    pub dock_layout: DockLayout,
    pub scrim_pct: u8,
    pub easter_eggs: bool,
    pub unlocked_stages: Vec<String>,
    pub disabled_stages: Vec<String>,
    pub installed_stage_packs: Vec<InstalledStagePack>,
    pub theme_mode: ThemeMode,
    pub theme_preference: ThemePreference,
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    // Agents
    pub selected_agent_app: String,
    pub agent_tools_read: bool,
    /// The model chosen per agent app (`claude-code`, `codex`, `agy`); absent means Default.
    #[serde(default)]
    pub agent_models: std::collections::BTreeMap<String, String>,
    /// The effort level chosen per agent app; absent means the app's own.
    #[serde(default)]
    pub agent_efforts: std::collections::BTreeMap<String, String>,
    pub channels_enabled: bool,
    pub web_media_search: bool,
    pub freesound_key: String,
    pub external_agent_label: Option<String>,
    pub max_helper_agents: u8,
    // Stops
    pub stop_on_storyboard: bool,
    pub stop_on_rough_cut: bool,
    pub stop_on_color: bool,
    pub stop_on_sound: bool,
    pub skip_board_under: u32,
    pub skip_rough_under: u32,
    pub skip_color_under: u32,
    pub skip_sound_under: u32,
    // Approvals
    pub approval_final_render: String,
    pub approval_large_import: String,
    pub approval_delete_scene: String,
    pub approval_delete_project: String,
    pub approval_overwrite_export: String,
    pub approval_share_link: String,
    pub approval_crew_budget: String,
    pub approval_film_site: String,
    pub approval_film_app: String,
    pub approval_film_risky: String,
    pub limit_final_render_frames: u32,
    pub limit_import_mb: u32,
    // Export
    pub export_encoder: String,
    pub export_preset: String,
    pub export_format: String,
    pub export_aspect: String,
    pub export_resolution: String,
    pub export_fps: u32,
    pub export_quality: String,
    pub export_folder: String,
    // Render & readiness
    pub render_gpu: String,
    pub render_frames_at_once: u8,
    pub render_free_mem_pct: u8,
    pub render_draft_size: u16,
    pub ffmpeg_ok: bool,
    pub ffprobe_ok: bool,
    pub gifski_ok: bool,
    pub screen_rec_ok: bool,
    pub engine_ready: bool,
    // Notify
    /// Say when an agent stops working and nothing waits for the person.
    pub notify_quiet: bool,
    /// Questions, saved films and failed renders.
    #[serde(default = "on_by_default")]
    pub notify_needs_you: bool,
    /// Trackpad taps.
    #[serde(default = "on_by_default")]
    pub trackpad_taps: bool,
    /// What macOS lets kino show, read from the system.
    pub notify_permission: NotifyState,
    // Storage & caches
    pub storage_path: String,
    pub storage_used_label: String,
    pub render_cache_mb: u32,
    pub render_cache_used_bytes: u64,
    pub preview_cache_enabled: bool,
    pub preview_cache_mb: u32,
    pub preview_cache_used_bytes: u64,
    pub frame_cache_mb: u32,
    pub frame_cache_used_bytes: u64,
    // Updates & sharing
    pub auto_check_updates: bool,
    pub update_status: kino_platform::UpdateStatus,
    pub update_progress_pct: u8,
    pub update_error: Option<String>,
    pub update_ready_version: Option<String>,
    pub share_links: Vec<ShareLinkItem>,
}

impl SettingsState {
    /// Keeps the rule the person picked for one approval kind.
    pub fn set_approval_rule(&mut self, kind: &str, policy: String) {
        let rule = match kind {
            "final-render" => &mut self.approval_final_render,
            "large-import" => &mut self.approval_large_import,
            "delete-scene" => &mut self.approval_delete_scene,
            "delete-project" => &mut self.approval_delete_project,
            "overwrite-export" => &mut self.approval_overwrite_export,
            "share-link" => &mut self.approval_share_link,
            "crew-budget" => &mut self.approval_crew_budget,
            "film-site" => &mut self.approval_film_site,
            "film-app" => &mut self.approval_film_app,
            "film-risky" => &mut self.approval_film_risky,
            _ => return,
        };
        *rule = policy;
    }
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            app_icon: kino_schema::AppIcon::default(),
            stage_theme_id: "rain-glass".to_string(),
            pinned_stage_id: "rain-glass".to_string(),
            stage_mode: StageBackgroundMode::Rotate,
            stage_motion: StageMotionMode::Ambient,
            dock_layout: DockLayout::TahoeGlass,
            scrim_pct: 22,
            easter_eggs: true,
            unlocked_stages: Vec::new(),
            disabled_stages: Vec::new(),
            installed_stage_packs: Vec::new(),
            theme_mode: ThemeMode::Dark,
            theme_preference: ThemePreference::Dark,
            reduce_motion: false,
            reduce_transparency: false,
            increase_contrast: false,
            selected_agent_app: "Auto".to_string(),
            agent_tools_read: false,
            agent_models: std::collections::BTreeMap::new(),
            agent_efforts: std::collections::BTreeMap::new(),
            channels_enabled: false,
            web_media_search: true,
            freesound_key: String::new(),
            external_agent_label: None,
            max_helper_agents: 2,
            stop_on_storyboard: true,
            stop_on_rough_cut: true,
            stop_on_color: false,
            stop_on_sound: false,
            skip_board_under: 8,
            skip_rough_under: 15,
            skip_color_under: 15,
            skip_sound_under: 15,
            approval_final_render: "ask".to_string(),
            approval_large_import: "ask".to_string(),
            approval_delete_scene: "ask".to_string(),
            approval_delete_project: "ask".to_string(),
            approval_overwrite_export: "ask".to_string(),
            approval_share_link: "ask".to_string(),
            approval_crew_budget: "ask".to_string(),
            approval_film_site: "ask".to_string(),
            approval_film_app: "ask".to_string(),
            approval_film_risky: "ask".to_string(),
            limit_final_render_frames: 600,
            limit_import_mb: 200,
            export_encoder: "auto".to_string(),
            export_preset: "Final MP4 (1080p)".to_string(),
            export_format: "mp4".to_string(),
            export_aspect: "16:9".to_string(),
            export_resolution: "1080p".to_string(),
            export_fps: 30,
            export_quality: "standard".to_string(),
            export_folder: String::new(),
            render_gpu: "auto".to_string(),
            render_frames_at_once: 0,
            render_free_mem_pct: 20,
            render_draft_size: 640,
            ffmpeg_ok: true,
            ffprobe_ok: true,
            gifski_ok: true,
            screen_rec_ok: true,
            engine_ready: true,
            notify_quiet: true,
            notify_needs_you: true,
            trackpad_taps: true,
            notify_permission: NotifyState::Allowed,
            storage_path: "~/Library/Application Support/kino".to_string(),
            storage_used_label: "420 MB".to_string(),
            render_cache_mb: 2048,
            render_cache_used_bytes: 0,
            preview_cache_enabled: true,
            preview_cache_mb: 1024,
            preview_cache_used_bytes: 0,
            frame_cache_mb: 512,
            frame_cache_used_bytes: 0,
            auto_check_updates: true,
            update_status: kino_platform::UpdateStatus::Idle,
            update_progress_pct: 0,
            update_error: None,
            update_ready_version: None,
            share_links: Vec::new(),
        }
    }
}

/// One model in an agent app's menu: the id the app takes, its name, and its effort levels
/// lowest first (empty: no choice of effort).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentModelChoice {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
    #[serde(default)]
    pub watches_video: bool,
}

/// Pending target configuration in the mid-chat model switcher popover.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingModelSwitch {
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// Which field picker is currently open inside one Swarm worker slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SwarmPickerField {
    Role,
    Provider,
    Model,
}

/// Identifies which Swarm worker slot and field currently shows its inline picker list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmSlotPicker {
    pub slot_id: String,
    pub field: SwarmPickerField,
}

/// One-click starter team presets for Swarm mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SwarmPreset {
    Auto,
    Duo,
    Full,
}

impl SwarmPreset {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Duo, Self::Full];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Duo => "Duo",
            Self::Full => "Full",
        }
    }
}

/// Editable draft for one worker slot inside the Swarm team editor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmSlotDraft {
    pub id: String,
    pub role: String,
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub focus: String,
}

/// Whether the Screen Recorder target list shows windows or displays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RecorderTargetMode {
    #[default]
    Window,
    Display,
}

/// Selectable window or display returned by the `kino-recorder` helper.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecorderTargetOption {
    pub id: u64,
    pub is_display: bool,
    pub title: String,
    pub subtitle: String,
    pub main: bool,
}

/// An agent app's menu list: its models, and the levels it takes with its own default model.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentModelList {
    pub models: Vec<AgentModelChoice>,
    pub default_efforts: Vec<String>,
}

/// User-adjusted editor panel sizes (in logical pixels), saved across sessions.
/// `None` keeps the responsive default formula for that panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PanelSizes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawer_width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stacked_drawer_height: Option<f32>,
}

/// Complete single-source-of-truth UI state rendered by `crates/kino-ui`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppState {
    pub app_version: String,
    /// The agents and the `kino` command on this Mac; `None` until the first look.
    pub connections: Option<kino_agent::connections::Connections>,
    pub screen: AppScreen,
    pub stage_mode: StageMode,
    pub drawer_tab: DrawerTab,
    pub drawer_open: bool,
    pub drawer_pinned: bool,
    pub drawer_idle_rail: bool,
    pub timeline_open: bool,
    #[serde(default)]
    pub panel_sizes: PanelSizes,
    pub follow_agent: bool,
    pub playing: bool,
    pub playhead_secs: f64,
    pub held: bool,
    /// Whether kino asks the person at each stop (Ask), or lets the safe ones go on (Auto). Each
    /// sync sets it to the saved mode.
    pub approval_mode: kino_schema::ApprovalMode,
    /// The agent app (its name) the open video's last note did not find: nothing works on it.
    pub agent_missing: Option<String>,
    pub recording: bool,
    pub chat_notes_only: bool,
    /// The mood on screen, which waits out short changes (`light_field::MoodHold`). `None` = the
    /// one the rest of the state says.
    #[serde(skip)]
    pub shown_mood: Option<crate::light_field::Mood>,
    /// An agent worked a moment ago: Pause and Stop stay through the gaps between its steps.
    #[serde(skip)]
    pub just_worked: bool,
    pub activity_raw_calls: bool,
    pub projects_trash_tab: bool,
    pub overlay: OverlayState,

    // Active project data
    pub project: ProjectMeta,
    pub brief_summary: String,
    pub plan_steps: Vec<String>,
    /// The steps the agent has taken this turn, oldest first; the running one last.
    pub live_steps: Vec<WorkStep>,
    /// What the agent opened this turn, for the stage before the first picture; newest last.
    #[serde(default)]
    pub desk: Vec<crate::desk::DeskEntry>,
    pub plan_progress: Option<PlanProgress>,
    /// Step lists opened in full (a message id, or `LIVE_STEPS_ID`).
    pub open_steps: std::collections::HashSet<String>,
    pub layers: Vec<TimelineLayer>,
    /// The open video's spoken sentences (every scene), from the voices' kept transcripts.
    #[serde(default)]
    pub spoken: Vec<crate::lanes::SpokenLine>,
    /// The parts of the video the agents hold now (crew locks).
    #[serde(default)]
    pub held_parts: Vec<crate::lanes::HeldPart>,
    /// The shown scene's voice, captions, music and agent lanes, built with `layers`.
    #[serde(default)]
    pub lanes: crate::lanes::TimelineLanes,
    pub voice: VoiceState,
    pub chat_messages: Vec<ChatMessage>,
    /// Prompts waiting to run automatically after the current agent turn finishes.
    #[serde(default)]
    pub queued_messages: Vec<QueuedChatItem>,
    pub activity_turns: Vec<ActivityTurn>,
    pub crew: Vec<CrewMember>,
    /// What the agent studies now (found and saved references), shown in the activity view.
    pub studying: StudyingView,
    /// The open video's findings; `None` until this revision has been checked.
    pub checks: Option<Vec<QualityCheck>>,
    pub stops: Vec<StopCheckpoint>,
    pub media: Vec<MediaItem>,
    pub renders: Vec<RenderRecord>,

    // Morphing Stage payloads
    pub decision: Option<DecisionPayload>,
    pub reference: Option<ReferencePayload>,
    pub storyboard: Vec<StoryboardShot>,
    /// Where the footage changes in a video built as one scene, in seconds.
    #[serde(default)]
    pub cuts: Vec<f64>,
    /// The video opened on the moment its Home picture shows: the first Play starts the film from
    /// the beginning.
    #[serde(default)]
    pub opened_on_picture: bool,

    // New Video composer state
    pub new_video_prompt: String,
    pub new_video_format: String,
    pub new_video_aspect: String,
    pub new_video_resolution: String,
    pub new_video_fps: u32,
    pub new_video_popover: NewVideoPopover,
    /// Each agent app's own models with their effort levels, asked from the app
    /// (`provider_models`).
    pub agent_model_lists: std::collections::BTreeMap<String, AgentModelList>,
    /// The agent app (its label) whose model list shows in the agent menu.
    pub new_video_model_app: Option<String>,
    pub new_video_attachments: Vec<String>,
    pub stage_unlock_banner: Option<String>,
    pub last_stage_edition_id: Option<String>,

    // Main stage parity state
    pub scenes: Vec<SceneSummary>,
    pub active_scene_index: usize,
    pub stage_zoom_pct: u16,
    pub stage_full_quality: bool,
    pub stage_maximized: bool,
    pub recording_elapsed_secs: u64,
    pub stage_notes: Vec<PinnedStageNote>,
    pub reactions: Vec<ReactionMark>,
    #[serde(default)]
    pub locked_beats: Vec<f64>,
    #[serde(default)]
    pub redo_popover_open: bool,
    #[serde(default)]
    pub home_vault_open: bool,
    pub needs_items: Vec<NeedsItem>,
    /// Note states, stopped edits and material needs in the chat view.
    #[serde(default)]
    pub notes_view: NotesView,
    pub viewer_comments: Vec<ViewerComment>,
    pub unread_changes_count: usize,
    /// Layers or Film shots selected on the timeline for `Ask Agent`.
    #[serde(default)]
    pub pointed_items: Vec<PointedTimelineItem>,
    /// Pasted files that go with the note being written.
    #[serde(default)]
    pub note_files: Vec<NoteFile>,
    /// The version the person last marked seen: later turns mark what they changed.
    #[serde(default)]
    pub seen_rev: u64,
    /// The turn the person is reviewing (`[` and `]` step through turns).
    #[serde(default)]
    pub reviewed_turn: Option<String>,
    /// The newest version follow mode already moved to.
    #[serde(default)]
    pub followed_rev: u64,
    /// Times in the shown scene the agent rendered to look at (reviewed or newest turn).
    #[serde(default)]
    pub looked_times: Vec<f64>,

    // Secondary screens & overlays parity state
    pub projects: Vec<ProjectMeta>,
    /// Folder names in the order agents made them; videos in one folder sit together.
    #[serde(default)]
    pub folders: Vec<String>,
    /// The card of the render that just finished (hides itself after a while).
    #[serde(default)]
    pub render_done: Option<RenderDoneCard>,
    /// The render that did not save, until the next one starts.
    #[serde(default)]
    pub render_failed: Option<RenderFailedCard>,
    /// The time range the person pointed at on the timeline (start, end seconds); a note sent
    /// while it is up is about that range.
    #[serde(default)]
    pub pointed_range: Option<(f64, f64)>,
    /// The spot the person clicked on the frame while writing a frame note (0..1 of the
    /// picture's width and height); the note is pinned there.
    #[serde(default)]
    pub pointed_spot: Option<(f32, f32)>,
    pub projects_filter: ProjectsFilter,
    pub projects_query: String,
    pub selected_project_index: usize,
    /// Words the Activity log is narrowed to (`/` puts the caret in it); empty shows every turn.
    #[serde(default)]
    pub activity_filter: String,
    /// Tools added to the note being written, in the order they were added (ids from
    /// `tool_browser::STUDIO_TOOLS`).
    #[serde(default)]
    pub chat_tools: Vec<String>,
    /// The tool browser over the chat box is open.
    #[serde(default)]
    pub tools_open: bool,
    #[serde(default)]
    pub tool_query: String,
    pub palette_selected_index: usize,
    pub share_role: String,
    pub share_last_created_url: Option<String>,
    pub settings: SettingsState,
    pub status_flash: Option<String>,
    /// The crash log kino wrote after it last closed unexpectedly, told once at the next launch
    /// until the person shows or dismisses it.
    #[serde(default)]
    pub crash_log: Option<std::path::PathBuf>,
    /// Home shows the What's new card (whats_new.rs) until the person closes it.
    #[serde(default)]
    pub whats_new_card: bool,
    /// Live macOS privacy permission state (not persisted; refreshed from macOS).
    #[serde(default)]
    pub permissions: kino_platform::MacPermissionsSnapshot,
    /// Permissions the user opened System Settings for that require relaunching kino.
    #[serde(default)]
    pub permissions_pending_restart: Vec<kino_platform::PermissionKind>,
    /// True once the user clicked Done or Skip for now on the launch permissions flow.
    #[serde(default)]
    pub permissions_prompt_dismissed: bool,
    /// Folders previously probed by the user (safe to re-verify without prompting again).
    #[serde(default)]
    pub permissions_folders_checked: Vec<kino_platform::FolderKind>,
    /// True when kino runs from a `.app` bundle and can relaunch itself cleanly.
    #[serde(default)]
    pub permissions_can_relaunch: bool,
    /// True while the one-click Allow all autopilot is walking through permissions.
    #[serde(default)]
    pub permissions_autopilot: bool,
    /// Which core permission tile is currently highlighted by the guided flow.
    #[serde(default)]
    pub permissions_active_step: Option<kino_platform::PermissionKind>,
    /// Which folder tile is currently highlighted by the guided flow.
    #[serde(default)]
    pub permissions_active_folder: Option<kino_platform::FolderKind>,
    /// Short live instruction shown in the header while walking a step.
    #[serde(default)]
    pub permissions_hint: Option<String>,
    /// Active-project composer model switcher popover state.
    #[serde(default)]
    pub model_switch_open: bool,
    /// Provider key currently browsed inside the model switcher popover.
    #[serde(default)]
    pub model_switch_provider: Option<String>,
    /// Pending target waiting for confirmation inside the model switcher popover.
    #[serde(default)]
    pub model_switch_pending: Option<PendingModelSwitch>,
    /// Provider key that owns the active chat thread (synced from `ChatThread::app`).
    #[serde(default)]
    pub active_chat_provider: Option<String>,
    /// True when the active chat thread has a CLI resume session id.
    #[serde(default)]
    pub active_chat_has_session: bool,
    /// Total message count in the active chat thread.
    #[serde(default)]
    pub active_chat_message_count: usize,
    /// True when the unified prompt composer is in multi-agent Swarm mode.
    #[serde(default)]
    pub swarm_mode: bool,
    /// Open inline picker (Role / Provider / Model) inside the Swarm team editor.
    #[serde(default)]
    pub swarm_picker: Option<SwarmSlotPicker>,
    /// Editable worker slots (2..=4) in the Swarm team editor.
    #[serde(default)]
    pub swarm_slots: Vec<SwarmSlotDraft>,
    /// Active or most recent persisted swarm session for the open project.
    #[serde(default)]
    pub swarm_session: Option<kino_agent::swarm::SwarmSession>,
    /// Worker id currently expanded inside the compact live Swarm strip above chat.
    #[serde(default)]
    pub swarm_expanded_worker: Option<String>,
    /// Optional worker id targeted by the bottom chat composer (`None` steers all active agents).
    #[serde(default)]
    pub swarm_steer_target: Option<String>,
    /// Session id dismissed from the live Swarm strip once all workers finish.
    #[serde(default)]
    pub swarm_strip_dismissed_id: Option<String>,
    /// Screen Recorder popover open state (anchored below `topbar-record`).
    #[serde(default)]
    pub recorder_popover_open: bool,
    /// Live recorder state snapshot from `Recorder::snapshot`.
    #[serde(default)]
    pub recorder_snapshot: kino_agent::recorder::RecordingSnapshot,
    /// Screen Recording permission status (`None` until probed).
    #[serde(default)]
    pub recorder_permission_screen: Option<bool>,
    /// Selected tab in the Screen Recorder setup popover.
    #[serde(default)]
    pub recorder_target_mode: RecorderTargetMode,
    /// Probed windows available for recording.
    #[serde(default)]
    pub recorder_windows: Vec<RecorderTargetOption>,
    /// Probed displays available for recording.
    #[serde(default)]
    pub recorder_displays: Vec<RecorderTargetOption>,
    /// Selected window or display id.
    #[serde(default)]
    pub recorder_selected_target_id: Option<u64>,
    /// Record system audio when starting from the popover.
    #[serde(default)]
    pub recorder_system_audio: bool,
    /// Record microphone audio when starting from the popover.
    #[serde(default)]
    pub recorder_mic: bool,
    /// Optional recording name draft.
    #[serde(default)]
    pub recorder_name_draft: String,
    /// True while probing targets/permissions.
    #[serde(default)]
    pub recorder_loading: bool,
    /// Last recorder probe or action error message shown inline in the popover.
    #[serde(default)]
    pub recorder_error: Option<String>,
}

/// Alias used by headless snapshot harnesses and backend projections.
pub type UiSnapshot = AppState;

impl Default for AppState {
    fn default() -> Self {
        Self::demo_empty_1s()
    }
}

impl AppState {
    /// The open video's failed render, if its last one did not save.
    pub fn open_render_failed(&self) -> Option<&RenderFailedCard> {
        self.render_failed
            .as_ref()
            .filter(|card| card.project_id == self.project.id)
    }

    /// The open video has nothing built yet (a new project before the agent's first edit):
    /// the stage waits instead of showing a blank frame, and the timeline stays away.
    pub fn video_empty(&self) -> bool {
        !self.scenes.is_empty() && self.scenes.iter().all(|s| s.empty)
    }

    /// True while the stage shows the video itself. A question that only needs words or a yes
    /// is asked in the side panel, so the video stays; comparing two takes, the reference and the
    /// storyboard need the stage.
    pub fn stage_shows_video(&self) -> bool {
        self.stage_mode == StageMode::Live || self.asks_in_panel() || self.picks_on_film()
    }

    /// True while the person picks one of a few made versions: they stand under the film, and the
    /// one under the pointer plays on it.
    pub fn picks_on_film(&self) -> bool {
        matches!(
            self.stage_mode,
            StageMode::Decision(DecisionKind::TrySketch | DecisionKind::Variants)
        ) && self
            .decision
            .as_ref()
            .is_some_and(|decision| !decision.options.is_empty())
    }

    /// True while an open question is shown in the side panel, over the conversation.
    pub fn asks_in_panel(&self) -> bool {
        matches!(
            self.stage_mode,
            StageMode::Decision(
                DecisionKind::TryQuestion | DecisionKind::Stop | DecisionKind::Approval
            )
        )
    }

    /// True when the active stage has no visual layers to show yet (either completely empty, or
    /// the agent is actively building and has only added audio tracks or a blank scene so far).
    pub fn stage_awaiting_visuals(&self) -> bool {
        if self.picks_on_film() {
            // The choices have pictures of their own.
            return false;
        }
        if self.video_empty() {
            return true;
        }
        let has_visual_layer = self.layers.iter().any(|l| l.kind != LayerKind::Audio);
        !has_visual_layer && (self.voice.working || self.crew.iter().any(|c| c.working))
    }

    /// True when the open video has timeline content ready to show, or the agent has started
    /// editing the project (non-default duration, storyboard, audio/visual layers, plan, or an
    /// active editing call). Stays false only for a brand-new idle empty scene before editing.
    pub fn timeline_ready(&self) -> bool {
        let has_timeline_items = !self.layers.is_empty()
            || !self.storyboard.is_empty()
            || !self.lanes.voice.is_empty()
            || !self.lanes.captions.is_empty()
            || !self.lanes.agents.is_empty();
        if has_timeline_items || self.picks_on_film() {
            return true;
        }
        if self.scenes.is_empty() {
            return false;
        }
        let working = self.voice.working || self.crew.iter().any(|c| c.working);
        let agent_editing = working
            && (self.plan_progress.is_some()
                || self
                    .scenes
                    .iter()
                    .any(|s| (s.duration_secs - 5.0).abs() > 0.1)
                || self.live_steps.iter().any(|step| {
                    let s = step.summary.as_str();
                    s == "Editing" || s == "Setting up the project"
                }));
        if agent_editing {
            return true;
        }
        self.scenes.iter().any(|s| !s.empty)
    }

    /// Returns `true` when 2 or more active agents are running, enabling the automatic Crew bar.
    pub fn show_crew_bar(&self) -> bool {
        self.crew.len() >= 2
    }

    /// How many things in the open video want a fix; `None` while the check still runs.
    pub fn open_check_count(&self) -> Option<usize> {
        let checks = self.checks.as_ref()?;
        let open = checks.iter().filter(|c| c.severity != CheckSeverity::Ok);
        Some(open.count())
    }

    /// Returns the active Stage Theme metadata.
    pub fn active_stage_theme(&self) -> &'static StageThemeMeta {
        stage_theme_by_id(&self.settings.stage_theme_id)
    }

    /// Returns `true` if a beat lock exists within `0.15s` of `secs`.
    pub fn is_beat_locked_near(&self, secs: f64) -> bool {
        self.locked_beats.iter().any(|t| (*t - secs).abs() <= 0.15)
    }

    /// Start and end of every shot, in film order: the storyboard's, or the stretches between the
    /// cuts of a video built as one scene.
    pub fn shot_spans(&self) -> Vec<(f64, f64)> {
        let mut start = 0.0;
        let mut next = |end: f64| {
            let span = (start, end);
            start = end;
            span
        };
        if let [film] = self.storyboard.as_slice()
            && !self.cuts.is_empty()
        {
            let end = film.duration_secs.max(0.0);
            let cuts = self.cuts.iter().copied().filter(|cut| *cut < end);
            return cuts.chain([end]).map(next).collect();
        }
        let mut end = 0.0;
        (self.storyboard.iter())
            .map(|shot| {
                end += shot.duration_secs.max(0.0);
                next(end)
            })
            .collect()
    }

    /// Where the shot at `secs` starts and ends; the whole film when it has no shots.
    pub fn shot_span_at(&self, secs: f64) -> (f64, f64) {
        let spans = self.shot_spans();
        let (start, end) = (spans.iter())
            .find(|(_, end)| secs < *end)
            .or(spans.last())
            .copied()
            .unwrap_or_default();
        if secs < end {
            return (start, end);
        }
        (start, self.project.duration_secs.max(end))
    }

    /// Shows `project` before the engine has sent what is in it. Nothing of the video shown until
    /// now stays, and nothing in this one counts as new.
    pub fn show_project(&mut self, project: ProjectMeta) {
        if self.project.id != project.id {
            self.layers.clear();
            self.spoken.clear();
            self.held_parts.clear();
            self.lanes = Default::default();
            self.scenes.clear();
            self.storyboard.clear();
            self.cuts.clear();
            self.brief_summary.clear();
            self.plan_steps.clear();
            self.live_steps.clear();
            self.desk.clear();
            self.plan_progress = None;
            self.chat_messages.clear();
            self.queued_messages.clear();
            self.activity_turns.clear();
            self.checks = None;
            self.stops.clear();
            self.notes_view = NotesView::default();
            self.stage_notes.clear();
            self.reactions.clear();
            self.viewer_comments.clear();
            self.media.clear();
            self.renders.clear();
            self.decision = None;
            self.active_scene_index = 0;
        }
        self.open_on_picture(&project.id, project.duration_secs);
        self.project = project;
        self.reviewed_turn = None;
        self.followed_rev = self.project.rev;
        crate::turn_review::mark_seen(self);
    }

    /// Puts the playhead of a video just opened on the moment its Home picture shows.
    pub fn open_on_picture(&mut self, project_id: &str, duration_secs: f64) {
        let share = crate::projects::picture_share(project_id);
        self.playhead_secs = share.map_or(0.0, |share| share * duration_secs.max(0.0));
        self.opened_on_picture = self.playhead_secs > 0.0;
    }

    /// The locked moment inside the shot at the playhead: that shot counts as locked.
    /// The cut or locked beat nearest `secs`, when it is at most `reach` seconds away.
    pub fn cut_near(&self, secs: f64, reach: f64) -> Option<f64> {
        let mut end = 0.0;
        let cuts = self.storyboard.iter().map(|shot| {
            end += shot.duration_secs.max(0.2);
            end
        });
        cuts.chain(self.cuts.iter().copied())
            .chain(self.locked_beats.iter().copied())
            .chain([0.0])
            .map(|cut| (cut, (cut - secs).abs()))
            .filter(|(_, far)| *far <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(cut, _)| cut)
    }

    pub fn locked_beat_here(&self) -> Option<f64> {
        let (start, end) = self.shot_span_at(self.playhead_secs);
        self.locked_beats
            .iter()
            .copied()
            .find(|beat| (start..end).contains(beat))
    }

    /// Toggles a beat lock near `secs`. Returns `true` when locked, `false` when unlocked.
    pub fn toggle_lock_beat(&mut self, secs: f64) -> bool {
        let clamped = secs.max(0.0);
        if let Some(pos) = self
            .locked_beats
            .iter()
            .position(|t| (*t - clamped).abs() <= 0.15)
        {
            self.locked_beats.remove(pos);
            false
        } else {
            self.locked_beats.push(clamped);
            self.locked_beats.sort_by(|a, b| a.total_cmp(b));
            true
        }
    }

    /// Minimal empty 1-second project fixture (verifies empty sections are completely omitted).
    pub fn demo_empty_1s() -> Self {
        let project = ProjectMeta {
            id: "empty-1s".to_string(),
            title: "Untitled video".to_string(),
            width: 1920,
            height: 1080,
            fps: 30,
            duration_secs: 1.0,
            rev: 1,
            updated_label: "Just now".to_string(),
            aspect_label: "16:9 1080p".to_string(),
            trashed: false,
            folder: None,
        };

        Self {
            app_version: "0.9".to_string(),
            connections: None,
            screen: AppScreen::YourVideo,
            stage_mode: StageMode::Live,
            drawer_tab: DrawerTab::Chat,
            drawer_open: true,
            drawer_pinned: false,
            drawer_idle_rail: false,
            timeline_open: true,
            panel_sizes: PanelSizes::default(),
            follow_agent: true,
            playing: false,
            playhead_secs: 0.0,
            held: false,
            approval_mode: kino_schema::ApprovalMode::Ask,
            agent_missing: None,
            recording: false,
            chat_notes_only: false,
            shown_mood: None,
            just_worked: false,
            activity_raw_calls: false,
            projects_trash_tab: false,
            overlay: OverlayState::None,
            project: project.clone(),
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
            studying: StudyingView::default(),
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
            agent_model_lists: std::collections::BTreeMap::new(),
            new_video_model_app: None,
            new_video_attachments: Vec::new(),
            stage_unlock_banner: None,
            last_stage_edition_id: None,
            scenes: vec![SceneSummary {
                id: "scene-1".to_string(),
                name: "Main scene".to_string(),
                duration_secs: 1.0,
                empty: false,
            }],
            active_scene_index: 0,
            stage_zoom_pct: 0,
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
            projects: vec![project],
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
            chat_tools: Vec::new(),
            tools_open: false,
            tool_query: String::new(),
            palette_selected_index: 0,
            share_role: "Watch".to_string(),
            share_last_created_url: None,
            settings: SettingsState::default(),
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
            recorder_target_mode: RecorderTargetMode::Window,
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

    /// A brand-new video while the agent works on the first prompt and has no picture yet: the
    /// stage desk holds the prompt, a file, a song and a search, and the chat's steps say what
    /// each call touched. With `looking_in_folders` the newest call lists macOS-guarded folders
    /// and is still running; without it the file is newest.
    pub fn demo_agent_working(looking_in_folders: bool) -> Self {
        use crate::desk::{DeskEntry, DeskItem};
        let prompt = "make me a trailer for my app godspeed which is found in ~/Code/learnharness. \
                      should be 40-50 seconds long. use Scorned - Rawthing as the song.";
        let mut s = Self::demo_empty_1s();
        s.stage_mode = StageMode::Live;
        s.drawer_open = true;
        s.scenes.clear();
        s.layers.clear();
        s.media.clear();
        s.project.title = "godspeed trailer".into();
        s.voice.working = true;
        s.chat_messages = vec![ChatMessage {
            id: "m-1".into(),
            sender: "You".into(),
            is_user: true,
            text: prompt.into(),
            timestamp_label: "10:15 PM".into(),
            frame_time_secs: None,
            is_frame_note: false,
            work_steps: Vec::new(),
            project_rev: None,
        }];
        let readme = "/Users/you/Code/learnharness/README.md";
        let song_search = "mdfind -name \"Scorned\"; ls -la ~/Downloads ~/Music ~/Desktop | grep -iE \"scorn|raw\"";
        s.live_steps = vec![
            WorkStep {
                summary: "Reading a file".into(),
                done: true,
                target: readme.into(),
                ..Default::default()
            },
            WorkStep {
                summary: "Running a command".into(),
                done: true,
                detail: "List the app's screens".into(),
                target: "ls ~/Code/learnharness/app/screens".into(),
                ..Default::default()
            },
        ];
        if looking_in_folders {
            s.live_steps.push(WorkStep {
                summary: "Running a command".into(),
                done: false,
                detail: "Look for the song Scorned by Rawthing".into(),
                target: song_search.into(),
                places: ["your whole Mac", "Downloads", "Music", "Desktop"]
                    .map(String::from)
                    .to_vec(),
                ..Default::default()
            });
        }
        let wave: Vec<f32> = (0..crate::desk::WAVE_BARS)
            .map(|i| {
                let t = i as f32 / crate::desk::WAVE_BARS as f32;
                let swell = if t > 0.38 { 0.95 } else { 0.35 + t };
                (swell * (0.55 + 0.45 * (i as f32 * 0.9).sin().abs())).min(1.0)
            })
            .collect();
        let entry = |key: &str, item: DeskItem| DeskEntry {
            key: key.into(),
            item,
        };
        let mut desk = vec![
            entry(
                "brief",
                DeskItem::Brief {
                    text: prompt.into(),
                },
            ),
            entry(
                "song",
                DeskItem::Sound {
                    name: "Scorned - Rawthing.m4a".into(),
                    src: String::new(),
                    peaks: wave,
                },
            ),
            entry(
                "screens",
                DeskItem::Words {
                    said: "List the app's screens".into(),
                    target: "ls ~/Code/learnharness/app/screens".into(),
                },
            ),
            entry(
                "readme",
                DeskItem::FileText {
                    name: "README.md".into(),
                    lines: [
                        "# godspeed",
                        "",
                        "Learn anything at the speed you think.",
                        "",
                        "godspeed turns any article, lecture or PDF into a",
                        "short daily run of questions that adapt to you.",
                        "",
                        "## Screens",
                        "- Today: the run for the day, one question at a time",
                        "- Library: everything you have added",
                        "- Streak: the days you kept going",
                    ]
                    .map(String::from)
                    .to_vec(),
                },
            ),
        ];
        if looking_in_folders {
            desk.push(entry(
                "song-search",
                DeskItem::Access {
                    places: ["your whole Mac", "Downloads", "Music", "Desktop"]
                        .map(String::from)
                        .to_vec(),
                    said: "Look for the song Scorned by Rawthing".into(),
                    running: true,
                },
            ));
        }
        s.desk = desk;
        s
    }

    /// Populated live project fixture with timeline layers, chat, activity, checks, and renders.
    pub fn demo_populated() -> Self {
        let project = ProjectMeta {
            id: "launch-teaser".to_string(),
            title: "Autumn launch teaser".to_string(),
            width: 1920,
            height: 1080,
            fps: 30,
            duration_secs: 18.0,
            rev: 14,
            updated_label: "2 min ago".to_string(),
            aspect_label: "16:9 1080p".to_string(),
            trashed: false,
            folder: None,
        };

        let mut state = Self::demo_empty_1s();
        state.project = project.clone();
        state.playhead_secs = 4.2;
        state.locked_beats = vec![1.5, 4.2, 10.0];
        state.brief_summary =
            "Crisp 18-second product teaser cut to a 120 BPM pulse with clean kinetic typography."
                .to_string();
        state.plan_steps = vec![
            "Opening title card on beat 1".to_string(),
            "Product reveal with 3D studio lighting".to_string(),
            "Closing tagline and end hold".to_string(),
        ];
        state.voice = VoiceState {
            working: true,
            headline: "Tightening the opening title beat at 0:04.".to_string(),
            can_undo: true,
            inline_confirm_prompt: None,
            active_render: None,
            work_started_at_ms: None,
            work_phase: "Editing".to_string(),
        };
        state.layers = vec![
            TimelineLayer {
                id: "l-title".to_string(),
                name: "Opening title".to_string(),
                kind: LayerKind::Text,
                start_secs: 0.0,
                end_secs: 4.5,
                selected: true,
                muted: false,
                active_agent_index: Some(0),
                changed: false,
                frame_box: None,
            },
            TimelineLayer {
                id: "l-rig".to_string(),
                name: "Animated vector badge".to_string(),
                kind: LayerKind::VectorRig,
                start_secs: 2.0,
                end_secs: 8.5,
                selected: false,
                muted: false,
                active_agent_index: None,
                changed: false,
                frame_box: None,
            },
            TimelineLayer {
                id: "l-3d".to_string(),
                name: "Studio 3D turntable".to_string(),
                kind: LayerKind::Scene3D,
                start_secs: 4.0,
                end_secs: 14.5,
                selected: false,
                muted: false,
                active_agent_index: Some(1),
                changed: false,
                frame_box: None,
            },
            TimelineLayer {
                id: "l-grade".to_string(),
                name: "Warm film grade".to_string(),
                kind: LayerKind::Effect,
                start_secs: 0.0,
                end_secs: 18.0,
                selected: false,
                muted: false,
                active_agent_index: None,
                changed: false,
                frame_box: None,
            },
            TimelineLayer {
                id: "l-audio".to_string(),
                name: "Pulse Bed 120 BPM".to_string(),
                kind: LayerKind::Audio,
                start_secs: 0.0,
                end_secs: 18.0,
                selected: false,
                muted: false,
                active_agent_index: None,
                changed: false,
                frame_box: None,
            },
        ];
        state.chat_messages = vec![
            ChatMessage {
                id: "m-1".to_string(),
                sender: "You".to_string(),
                is_user: true,
                text: "Make an 18-second launch teaser with bold yellow accents and crisp cuts."
                    .to_string(),
                timestamp_label: "14:10".to_string(),
                frame_time_secs: None,
                is_frame_note: false,
                work_steps: Vec::new(),
                project_rev: Some(1),
            },
            ChatMessage {
                id: "m-2".to_string(),
                sender: "Agent".to_string(),
                is_user: false,
                text: "Built the three-beat cut and aligned the opening title to the downbeat."
                    .to_string(),
                timestamp_label: "14:11".to_string(),
                frame_time_secs: None,
                is_frame_note: false,
                work_steps: vec![
                    WorkStep {
                        summary: "Added opening title typography".to_string(),
                        done: true,
                        ..Default::default()
                    },
                    WorkStep {
                        summary: "Synced Pulse Bed 120 BPM".to_string(),
                        done: true,
                        ..Default::default()
                    },
                ],
                project_rev: None,
            },
            ChatMessage {
                id: "m-3".to_string(),
                sender: "You".to_string(),
                is_user: true,
                text: "Bring the title in 4 frames earlier so it hits the snare.".to_string(),
                timestamp_label: "14:12".to_string(),
                frame_time_secs: Some(4.2),
                is_frame_note: true,
                work_steps: Vec::new(),
                project_rev: Some(2),
            },
        ];
        state.activity_turns = vec![ActivityTurn {
            id: "turn-3".to_string(),
            number: 3,
            summary: "Edit 3: tightened opening title cut".to_string(),
            timestamp_label: "14:12".to_string(),
            expanded: true,
            can_undo: true,
            calls: vec![
                ToolCallItem {
                    id: "call-1".to_string(),
                    agent_index: 0,
                    summary: "Shifted opening title start by 4 frames".to_string(),
                    tool_name: "edit".to_string(),
                    detail: "Updated opening title layer timing to 0:00.00 through 0:04.15."
                        .to_string(),
                    duration_label: "42 ms".to_string(),
                    can_see: true,
                    can_undo: true,
                    inspected_frames: vec![
                        InspectedFrame {
                            label: "Before".to_string(),
                            time_secs: 4.2,
                            note: "Title enters slightly after beat".to_string(),
                            scene_id: String::new(),
                        },
                        InspectedFrame {
                            label: "After".to_string(),
                            time_secs: 4.07,
                            note: "Title locks onto snare transient".to_string(),
                            scene_id: String::new(),
                        },
                    ],
                },
                ToolCallItem {
                    id: "call-2".to_string(),
                    agent_index: 0,
                    summary: "Checked contrast on frame 0:04".to_string(),
                    tool_name: "look".to_string(),
                    detail: "Verified text legibility over dark studio floor.".to_string(),
                    duration_label: "118 ms".to_string(),
                    can_see: true,
                    can_undo: false,
                    inspected_frames: Vec::new(),
                },
            ],
            can_revert: true,
            changed_layer_ids: vec!["l-title".to_string()],
            after_rev: 14,
            looked: Vec::new(),
        }];
        state.crew = vec![
            CrewMember {
                id: "agent-1".to_string(),
                index: 0,
                status: "Editing opening title".to_string(),
                working: true,
                held: false,
                watched: true,
                task_summary: "Timing typography to beat".to_string(),
                app: "Claude Code".to_string(),
                model: String::new(),
                role: String::new(),
                recent: ["edit", "look", "check"]
                    .iter()
                    .map(|verb| CrewCallChip {
                        verb: verb.to_string(),
                        ok: true,
                        why: String::new(),
                    })
                    .collect(),
            },
            CrewMember {
                id: "agent-2".to_string(),
                index: 1,
                status: "Lighting 3D turntable".to_string(),
                working: true,
                held: false,
                watched: false,
                task_summary: "Adjusting rim light angle".to_string(),
                app: "Codex".to_string(),
                model: String::new(),
                role: String::new(),
                recent: vec![CrewCallChip {
                    verb: "inspect".to_string(),
                    ok: true,
                    why: String::new(),
                }],
            },
        ];
        state.checks = Some(vec![
            QualityCheck {
                id: "chk-1".to_string(),
                severity: CheckSeverity::Warning,
                title: "Audio peak near limit".to_string(),
                detail: "Beat drop reaches -0.4 dBFS at 0:11.".to_string(),
                frame_time_secs: 11.0,
            },
            QualityCheck {
                id: "chk-2".to_string(),
                severity: CheckSeverity::Ok,
                title: "Safe title margins clear".to_string(),
                detail: "All headlines stay inside title-safe bounds.".to_string(),
                frame_time_secs: 2.0,
            },
        ]);
        state.stops = vec![
            StopCheckpoint {
                id: "stop-storyboard".to_string(),
                label: "Storyboard".to_string(),
                enabled: true,
                reached: true,
            },
            StopCheckpoint {
                id: "stop-rough".to_string(),
                label: "Rough cut".to_string(),
                enabled: true,
                reached: false,
            },
        ];
        state.media = vec![
            MediaItem {
                id: "med-1".to_string(),
                name: "pulse-bed-120bpm.wav".to_string(),
                kind_label: "Audio".to_string(),
                duration_label: "0:32".to_string(),
                size_label: "5.4 MB".to_string(),
            },
            MediaItem {
                id: "med-2".to_string(),
                name: "badge-loop.riv".to_string(),
                kind_label: "Animated vector (.riv)".to_string(),
                duration_label: "0:04".to_string(),
                size_label: "148 KB".to_string(),
            },
        ];
        state.renders = vec![RenderRecord {
            id: "ren-1".to_string(),
            format_label: "Draft MP4".to_string(),
            output_path: "~/Movies/kino/autumn-launch-draft.mp4".to_string(),
            size_label: "12.8 MB".to_string(),
            created_label: "5 min ago".to_string(),
            succeeded: true,
        }];
        state.storyboard = vec![
            StoryboardShot {
                id: "sh-1".to_string(),
                index: 1,
                title: "Opening title card".to_string(),
                duration_secs: 4.5,
                note: None,
                selected: true,
            },
            StoryboardShot {
                id: "sh-2".to_string(),
                index: 2,
                title: "Studio 3D reveal".to_string(),
                duration_secs: 8.5,
                note: Some("Hold rim light longer".to_string()),
                selected: false,
            },
            StoryboardShot {
                id: "sh-3".to_string(),
                index: 3,
                title: "Closing mark".to_string(),
                duration_secs: 5.0,
                note: None,
                selected: false,
            },
        ];
        state.projects = vec![
            project,
            ProjectMeta {
                id: "product-loop".to_string(),
                title: "Homepage hero loop".to_string(),
                width: 1920,
                height: 1080,
                fps: 60,
                duration_secs: 8.0,
                rev: 6,
                updated_label: "Yesterday".to_string(),
                aspect_label: "16:9 1080p".to_string(),
                trashed: false,
                folder: None,
            },
            ProjectMeta {
                id: "vertical-cut".to_string(),
                title: "Vertical feature reel".to_string(),
                width: 1080,
                height: 1920,
                fps: 30,
                duration_secs: 15.0,
                rev: 9,
                updated_label: "3 days ago".to_string(),
                aspect_label: "9:16 Vertical".to_string(),
                trashed: false,
                folder: None,
            },
        ];
        state
    }

    /// `New Video` Stage Theme landing state configured with a specific Tahoe glass dock layout.
    pub fn demo_new_video(dock: DockLayout) -> Self {
        let mut state = Self::demo_empty_1s();
        state.screen = AppScreen::YourVideo;
        state.stage_mode = StageMode::NewVideo;
        state.drawer_open = false;
        state.timeline_open = false;
        state.settings.dock_layout = dock;
        state.settings.stage_theme_id = "rain-glass".to_string();
        state.settings.scrim_pct = 22;
        state.new_video_prompt = String::new();
        state.new_video_format = "16:9 1080p".to_string();
        state
    }

    /// Unified Decision Overlay fixture in `TrySketch` mode (Round 4 layout).
    pub fn demo_decision_try() -> Self {
        let mut state = Self::demo_populated();
        state.screen = AppScreen::YourVideo;
        state.stage_mode = StageMode::Decision(DecisionKind::TrySketch);
        state.voice = VoiceState {
            working: true,
            headline: "Which opening title entrance fits the cut best?".to_string(),
            can_undo: true,
            inline_confirm_prompt: None,
            active_render: None,
            work_started_at_ms: None,
            work_phase: String::new(),
        };
        state.decision = Some(DecisionPayload {
            kind: DecisionKind::TrySketch,
            target: DecisionTarget::new(state.project.id.clone(), "T1"),
            question: "Which opening title entrance fits the cut best?".to_string(),
            context_detail: Some("Covers 0:00 to 0:04 before the 3D reveal.".to_string()),
            options: vec![
                DecisionOption {
                    id: "opt-a".to_string(),
                    letter: 'A',
                    title: "Crisp mask wipe".to_string(),
                    detail: "Slides upward from a tight baseline mask on beat 1.".to_string(),
                    recommended: true,
                    pick_label: "Pick A".to_string(),
                },
                DecisionOption {
                    id: "opt-b".to_string(),
                    letter: 'B',
                    title: "Hard flash cut".to_string(),
                    detail: "Instant full-frame yellow flash into dark headline.".to_string(),
                    recommended: false,
                    pick_label: "Pick B".to_string(),
                },
                DecisionOption {
                    id: "opt-c".to_string(),
                    letter: 'C',
                    title: "Slow tracking settle".to_string(),
                    detail: "Wide letter spacing pulls smoothly into lock over 1.2s.".to_string(),
                    recommended: false,
                    pick_label: "Pick C".to_string(),
                },
            ],
            watched_index: 0,
            span_start_secs: Some(0.0),
            span_end_secs: Some(4.5),
            note_text: String::new(),
            primary_label: "Pick A".to_string(),
            secondary_label: None,
            reject_label: Some("Try another".to_string()),
        });
        state
    }

    /// Full-width `Reference` mode fixture showing an audio waveform and plain words (no stock thumbnail).
    pub fn demo_reference_sound() -> Self {
        let mut state = Self::demo_populated();
        state.screen = AppScreen::YourVideo;
        state.stage_mode = StageMode::Reference;
        state.voice = VoiceState {
            working: true,
            headline: "Checking beat drops on Build Up at 0:14.".to_string(),
            can_undo: true,
            inline_confirm_prompt: None,
            active_render: None,
            work_started_at_ms: None,
            work_phase: String::new(),
        };
        state.reference = Some(ReferencePayload {
            title: "Build Up".to_string(),
            source_label: "Sound library".to_string(),
            duration_secs: 28.0,
            tempo_label: "120 BPM".to_string(),
            mood_label: "Driving, clean percussion".to_string(),
            reason: "Testing whether the snare build at 0:14 matches the 3D reveal cut."
                .to_string(),
            playing: true,
            playhead_secs: 14.0,
            waveform_peaks: vec![
                0.18, 0.24, 0.20, 0.28, 0.35, 0.30, 0.42, 0.38, 0.46, 0.52, 0.44, 0.58, 0.62, 0.55,
                0.70, 0.78, 0.85, 0.94, 0.88, 0.76, 0.82, 0.91, 0.74, 0.68, 0.60, 0.66, 0.54, 0.48,
                0.40, 0.32, 0.25, 0.16,
            ],
            beat_markers: vec![0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875],
            media_id: String::new(),
            measured: true,
        });
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_render_card_names_the_file_its_size_and_length() {
        let card = RenderDoneCard::new("/x/launch-final.mp4".into(), Some(4_200_000), Some(72.0));
        assert_eq!(card.file_name(), "launch-final.mp4");
        assert_eq!(card.size_label, "4.2 MB");
        assert_eq!(card.length_label, "1:12");
        assert_eq!(format_file_size(812_000), "812 KB");
        assert_eq!(format_file_size(1_300_000_000), "1.3 GB");
        // A missing file and no length leave the chips empty rather than wrong.
        let bare = RenderDoneCard::new("/no/such/kino-render.gif".into(), None, None);
        assert!(bare.size_label.is_empty() && bare.length_label.is_empty());
        assert_eq!(bare.facts(), "in such");
        assert_eq!(card.facts(), "72 seconds, 4.2 MB, in x");
    }

    #[test]
    fn a_running_render_says_only_what_the_engine_reported() {
        let mut render = ActiveRender::default();
        assert_eq!(render.progress_words(), "Getting ready");
        render.set_frames(10, 1380, None);
        assert_eq!(render.progress_words(), "0%");
        render.set_frames(856, 1380, Some(21));
        assert_eq!(render.progress_words(), "62%, about 20 seconds left");
        assert_eq!(time_left_words(150), "about 3 minutes left");
        assert_eq!(render_folder("/a/kino/renders/x.mp4"), None);
    }

    #[test]
    fn agent_labels_use_plain_names_and_crew_threshold() {
        assert_eq!(format_agent_label(0, 1), "Agent");
        assert_eq!(format_agent_label(0, 2), "Agent 1");
        assert_eq!(format_agent_label(1, 2), "Agent 2");

        let empty = AppState::demo_empty_1s();
        assert!(!empty.show_crew_bar());

        let populated = AppState::demo_populated();
        assert!(populated.show_crew_bar());
        assert_eq!(populated.open_check_count(), Some(1));
    }

    #[test]
    fn demo_fixtures_avoid_forbidden_copy() {
        let fixtures = [
            AppState::demo_empty_1s(),
            AppState::demo_populated(),
            AppState::demo_new_video(DockLayout::TahoeGlass),
            AppState::demo_decision_try(),
            AppState::demo_reference_sound(),
        ];

        for fixture in fixtures {
            let json = serde_json::to_string(&fixture).expect("serialize fixture");
            assert!(!json.contains('\u{2014}'), "em dash found in fixture");
            assert!(!json.contains("Rive"), "trademark found in fixture");
            assert!(
                !json.contains(" · "),
                "dot-separated string found in fixture"
            );
        }
    }

    #[test]
    fn stage_themes_registry_has_all_twelve_packs() {
        assert_eq!(STAGE_THEMES.len(), 12);
        let core_count = STAGE_THEMES.iter().filter(|t| !t.easter_egg).count();
        let secret_count = STAGE_THEMES.iter().filter(|t| t.easter_egg).count();
        assert_eq!(core_count, 10);
        assert_eq!(secret_count, 2);
        assert_eq!(stage_theme_by_id("rain-glass").name, "Rain Glass");
        assert_eq!(stage_theme_by_id("late-night-cut").name, "Late Night Cut");
        assert_eq!(stage_theme_by_id("unknown").id, "rain-glass");
    }

    #[test]
    fn timecode_formatting_is_clean() {
        assert_eq!(format_timecode(0.0, 30), "0:00.00");
        assert_eq!(format_timecode(4.5, 30), "0:04.15");
        assert_eq!(format_short_time(74.0), "1:14");
        assert_eq!(format_moment(24.7), "0:24");
    }

    #[test]
    fn timeline_ready_waits_for_real_timeline_content() {
        let mut s = AppState::demo_empty_1s();
        s.layers.clear();
        s.storyboard.clear();
        s.lanes = Default::default();

        // Brand-new empty scene is not ready.
        s.scenes = vec![SceneSummary {
            id: "s1".into(),
            name: "Scene 1".into(),
            duration_secs: 5.0,
            empty: true,
        }];
        assert!(!s.timeline_ready());

        // Missing scenes before first sync is not ready.
        s.scenes.clear();
        assert!(!s.timeline_ready());

        // Scene duration changed while agent is actively editing opens the timeline early.
        s.scenes = vec![SceneSummary {
            id: "s1".into(),
            name: "Scene 1".into(),
            duration_secs: 45.0,
            empty: false,
        }];
        s.voice.working = true;
        assert!(s.timeline_ready());

        // Adding a layer (even audio while visuals are still being built) makes it ready.
        s.layers.push(TimelineLayer {
            id: "a1".into(),
            name: "Music".into(),
            kind: LayerKind::Audio,
            start_secs: 0.0,
            end_secs: 45.0,
            selected: false,
            muted: false,
            active_agent_index: None,
            changed: true,
            frame_box: None,
        });
        assert!(s.timeline_ready());

        // Storyboard shots alone open the timeline even before layers land.
        s.layers.clear();
        s.scenes[0].empty = true;
        s.storyboard.push(StoryboardShot {
            id: "shot-1".into(),
            index: 1,
            title: "Opener".into(),
            duration_secs: 3.0,
            selected: false,
            note: None,
        });
        assert!(s.timeline_ready());

        // Active Editing call opens the timeline even on an empty 5s scene.
        s.storyboard.clear();
        s.scenes[0].duration_secs = 5.0;
        s.live_steps.push(WorkStep {
            summary: "Editing".into(),
            done: false,
            ..Default::default()
        });
        assert!(s.timeline_ready());
        s.live_steps.clear();
        s.voice.working = false;
        assert!(!s.timeline_ready());
    }

    #[test]
    fn ui_source_files_contain_no_third_party_trademark_labels() {
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let banned = [
            "\"Rive animation\"",
            "\"Rive anim\"",
            "Rive graphic",
            "Rive vector",
            "After Effects",
            "Premiere Pro",
            "Final Cut",
            "CapCut",
            "DaVinci Resolve",
        ];
        for entry in std::fs::read_dir(&src_dir).expect("read kino-ui src dir") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            if path.file_name().and_then(|n| n.to_str()) == Some("state.rs") {
                continue;
            }
            let content = std::fs::read_to_string(&path).expect("read rs file");
            for term in banned {
                assert!(
                    !content.contains(term),
                    "trademark label {term:?} found in {}",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn a_one_scene_video_has_the_shots_between_its_cuts() {
        let mut state = AppState::demo_populated();
        state.storyboard.truncate(1);
        state.storyboard[0].duration_secs = 12.0;
        state.cuts = vec![4.0, 9.0];
        assert_eq!(state.shot_spans(), [(0.0, 4.0), (4.0, 9.0), (9.0, 12.0)]);
        assert_eq!(state.shot_span_at(5.0), (4.0, 9.0));
        assert_eq!(state.cut_near(8.9, 0.2), Some(9.0));

        // Opening another one leaves nothing of this one behind.
        let mut other = state.project.clone();
        other.id = "another".into();
        state.playhead_secs = 5.0;
        state.show_project(other);
        assert!(state.layers.is_empty() && state.activity_turns.is_empty());
        assert!(state.shot_spans().is_empty());
        assert_eq!((state.unread_changes_count, state.playhead_secs), (0, 0.0));
    }
}
