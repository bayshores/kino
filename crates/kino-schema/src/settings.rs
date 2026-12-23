//! Dashboard settings schema, inclusive bounds, defaults, and forgiving loader.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fps::FrameRate;
use crate::stage_themes::{DockLayoutId, StageMode, StageMotion};

/// The picture kino wears in the Dock (`assets/app-icons/<id>.webp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppIcon {
    /// Also the app bundle's own icon.
    #[default]
    Countdown,
    Splice,
    FilmFrame,
    JumpCut,
    Keyframe,
    Slate,
}

impl AppIcon {
    pub const ALL: [Self; 6] = [
        Self::Countdown,
        Self::Splice,
        Self::FilmFrame,
        Self::JumpCut,
        Self::Keyframe,
        Self::Slate,
    ];

    /// The id it is saved under, also the name of its picture file.
    pub fn id(self) -> &'static str {
        match self {
            Self::Countdown => "countdown",
            Self::Splice => "splice",
            Self::FilmFrame => "film-frame",
            Self::JumpCut => "jump-cut",
            Self::Keyframe => "keyframe",
            Self::Slate => "slate",
        }
    }

    /// Its name on screen.
    pub fn name(self) -> &'static str {
        match self {
            Self::Countdown => "Countdown",
            Self::Splice => "Splice",
            Self::FilmFrame => "Film frame",
            Self::JumpCut => "Jump cut",
            Self::Keyframe => "Keyframe",
            Self::Slate => "Slate",
        }
    }
}

/// Inclusive integer/string bounds shared across settings validation and UI (`SETTING_BOUNDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NumericBound {
    pub min: u64,
    pub max: u64,
}

/// Inclusive numeric bounds for dashboard settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsBounds;

impl SettingsBounds {
    pub const FINAL_RENDER_FRAMES: NumericBound = NumericBound {
        min: 1,
        max: 100_000,
    };
    pub const IMPORT_MEGABYTES: NumericBound = NumericBound {
        min: 1,
        max: 100_000,
    };
    pub const SKIP_SECONDS: NumericBound = NumericBound { min: 0, max: 3_600 };
    pub const CACHE_MEGABYTES: NumericBound = NumericBound {
        min: 64,
        max: 65_536,
    };
    pub const FRAMES_AT_ONCE: NumericBound = NumericBound { min: 1, max: 8 };
    pub const KEEP_FREE_PERCENT: NumericBound = NumericBound { min: 5, max: 60 };
    pub const MAX_HELPER_AGENTS: NumericBound = NumericBound { min: 1, max: 6 };
    pub const GRAPHICS_NAME: NumericBound = NumericBound { min: 1, max: 120 };
    pub const SCRIM_OPACITY: NumericBound = NumericBound { min: 0, max: 70 };
}

pub const MAX_STAGE_LIST: usize = 100;

pub const APPROVAL_KINDS: [&str; 10] = [
    "final-render",
    "delete-scene",
    "delete-project",
    "overwrite-export",
    "large-import",
    "share-link",
    "crew-budget",
    // Filming: a web page kino opens itself, something on this Mac's screen, and a button that
    // sends, deletes, pays, publishes or invites while filming.
    "film-site",
    "film-app",
    "film-risky",
];

/// Kinds the person answers every single time. Ask and Never are the only rules for them: a saved
/// Allow is dropped when the settings are read, and counts as Ask until then.
pub const ALWAYS_ASK_KINDS: [&str; 1] = ["film-risky"];

pub const STOP_KINDS: [&str; 4] = ["board", "rough", "color", "sound"];
pub const STOP_APPROVAL_KINDS: [&str; 4] = [
    "checkpoint-board",
    "checkpoint-rough",
    "checkpoint-color",
    "checkpoint-sound",
];

/// What Auto mode allows without asking: work inside the project that can be undone or made again.
/// Never a share link, deleting a project, writing over an export or filming this Mac's screen.
pub const AUTO_KINDS: [&str; 9] = [
    "final-render",
    "large-import",
    "delete-scene",
    "crew-budget",
    "film-site",
    "checkpoint-board",
    "checkpoint-rough",
    "checkpoint-color",
    "checkpoint-sound",
];

pub const EXPORT_ASPECTS: [&str; 4] = ["16:9", "9:16", "1:1", "4:5"];
pub const EXPORT_RESOLUTIONS: [&str; 3] = ["720p", "1080p", "4k"];
pub const DRAFT_WIDTHS: [u32; 3] = [480, 640, 960];
pub const AGENT_APP_KINDS: [&str; 3] = ["claude-code", "codex", "agy"];

fn stage_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,63}$").expect("valid stage id regex"))
}

/// True when `id` matches `STAGE_ID_PATTERN` (`/^[a-z0-9][a-z0-9-]{0,63}$/`).
pub fn is_valid_stage_id(id: &str) -> bool {
    stage_id_regex().is_match(id)
}

/// Approval policy for guarded actions and checkpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalPolicy {
    #[default]
    Ask,
    Allow,
    Deny,
}

/// Whether kino asks the person at each stop (Ask), or lets the kinds in [`AUTO_KINDS`] go on by
/// themselves (Auto). A rule the person saved for one kind always wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalMode {
    #[default]
    Ask,
    Auto,
}

/// Supported export container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    #[default]
    Mp4,
    Webm,
    Mov,
    Gif,
}

/// MP4 video encoder backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoEncoder {
    #[default]
    Auto,
    Software,
    Videotoolbox,
    Nvenc,
    Qsv,
    Amf,
    Vaapi,
}

/// Export bitrate/quality preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoQuality {
    Small,
    #[default]
    Standard,
    High,
}

/// Parallel frame rasterization concurrency (`1..=8` or `"auto"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FramesAtOnce {
    Count(u32),
    Auto(FramesAtOnceAuto),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FramesAtOnceAuto {
    Auto,
}

impl Default for FramesAtOnce {
    fn default() -> Self {
        Self::Auto(FramesAtOnceAuto::Auto)
    }
}

/// Tools available to a chat agent besides kino's own tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentTools {
    #[default]
    Kino,
    Read,
}

/// Threshold limits and checkpoint skip lengths (`settings.limits`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitsSettings {
    pub final_render_frames: u64,
    pub import_megabytes: u64,
    pub skip_board_under: u64,
    pub skip_rough_under: u64,
    pub skip_color_under: u64,
    pub skip_sound_under: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for LimitsSettings {
    fn default() -> Self {
        Self {
            final_render_frames: 600,
            import_megabytes: 200,
            skip_board_under: 8,
            skip_rough_under: 15,
            skip_color_under: 15,
            skip_sound_under: 15,
            extra: BTreeMap::new(),
        }
    }
}

/// Default export settings (`settings.exports`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSettings {
    pub format: ExportFormat,
    pub fps: FrameRate,
    pub aspect: String,
    pub resolution: String,
    pub folder: String,
    pub video_encoder: VideoEncoder,
    pub video_quality: VideoQuality,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            format: ExportFormat::Mp4,
            fps: FrameRate::FPS_30,
            aspect: "16:9".to_string(),
            resolution: "1080p".to_string(),
            folder: String::new(),
            video_encoder: VideoEncoder::Auto,
            video_quality: VideoQuality::Standard,
            extra: BTreeMap::new(),
        }
    }
}

fn default_max_helper_agents() -> u8 {
    2
}

/// Render and preview cache compute settings (`settings.compute`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputeSettings {
    pub draft_width: u32,
    pub frame_cache_megabytes: u64,
    pub graphics: String,
    pub frames_at_once: FramesAtOnce,
    pub keep_free_percent: u64,
    #[serde(default = "default_max_helper_agents")]
    pub max_helper_agents: u8,
    pub render_cache_megabytes: u64,
    pub preview_cache: bool,
    pub preview_cache_megabytes: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for ComputeSettings {
    fn default() -> Self {
        Self {
            draft_width: 960,
            frame_cache_megabytes: 1024,
            graphics: "auto".to_string(),
            frames_at_once: FramesAtOnce::default(),
            keep_free_percent: 20,
            max_helper_agents: default_max_helper_agents(),
            render_cache_megabytes: 512,
            preview_cache: true,
            preview_cache_megabytes: 2048,
            extra: BTreeMap::new(),
        }
    }
}

/// Background notification settings (`settings.notify`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotifySettings {
    /// Say when an agent stops working and nothing waits for the person.
    pub quiet: bool,
    /// Questions, saved films and failed renders. On unless the person turned it off, so it is
    /// only written down when it is off and a file saved before it existed reads as on.
    #[serde(default = "on_by_default", skip_serializing_if = "is_on")]
    pub needs_you: bool,
    /// Trackpad taps. Kept the same way.
    #[serde(default = "on_by_default", skip_serializing_if = "is_on")]
    pub taps: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self {
            quiet: false,
            needs_you: true,
            taps: true,
            extra: BTreeMap::new(),
        }
    }
}

fn on_by_default() -> bool {
    true
}

fn is_on(value: &bool) -> bool {
    *value
}

/// Sound library and web search settings (`settings.sounds`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundsSettings {
    pub search: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freesound_key: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Agent app launcher and tool scope settings (`settings.agents`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsSettings {
    pub app: String,
    pub tools: AgentTools,
    /// The model chosen for each agent app (`claude-code`, `codex`, `agy`), as the app names it;
    /// an absent app uses its own default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, String>,
    /// The effort level chosen for each agent app (`low`, `high`, ...); an absent app, or a level
    /// the chosen model does not take, leaves it to the app.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub efforts: BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for AgentsSettings {
    fn default() -> Self {
        Self {
            app: String::new(),
            tools: AgentTools::Kino,
            models: BTreeMap::new(),
            efforts: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// Stage appearance settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearanceSettings {
    #[serde(default)]
    pub app_icon: AppIcon,
    #[serde(default)]
    pub dock_layout: DockLayoutId,
    #[serde(default)]
    pub stage_mode: StageMode,
    #[serde(default = "default_pinned_stage_id")]
    pub pinned_stage_id: String,
    #[serde(default = "default_scrim_opacity")]
    pub scrim_opacity: u64,
    #[serde(default)]
    pub stage_motion: StageMotion,
    #[serde(default = "default_true")]
    pub easter_eggs: bool,
    #[serde(default)]
    pub unlocked_stages: Vec<String>,
    #[serde(default)]
    pub disabled_stages: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn default_pinned_stage_id() -> String {
    "rain-glass".to_string()
}

fn default_scrim_opacity() -> u64 {
    22
}

fn default_true() -> bool {
    true
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            app_icon: AppIcon::default(),
            dock_layout: DockLayoutId::TahoeGlass,
            stage_mode: StageMode::Rotate,
            pinned_stage_id: default_pinned_stage_id(),
            scrim_opacity: default_scrim_opacity(),
            stage_motion: StageMotion::Ambient,
            easter_eggs: true,
            unlocked_stages: Vec::new(),
            disabled_stages: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// Full dashboard settings persisted in `dashboard.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSettings {
    pub approvals: BTreeMap<String, ApprovalPolicy>,
    #[serde(default)]
    pub approval_mode: ApprovalMode,
    pub limits: LimitsSettings,
    pub exports: ExportSettings,
    pub compute: ComputeSettings,
    pub channels: bool,
    pub notify: NotifySettings,
    pub sounds: SoundsSettings,
    pub agents: AgentsSettings,
    #[serde(default)]
    pub appearance: AppearanceSettings,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for DashboardSettings {
    fn default() -> Self {
        let mut approvals = BTreeMap::new();
        for kind in APPROVAL_KINDS {
            approvals.insert(kind.to_string(), ApprovalPolicy::Ask);
        }
        for kind in STOP_APPROVAL_KINDS {
            approvals.insert(kind.to_string(), ApprovalPolicy::Ask);
        }
        Self {
            approvals,
            approval_mode: ApprovalMode::Ask,
            limits: LimitsSettings::default(),
            exports: ExportSettings::default(),
            compute: ComputeSettings::default(),
            channels: false,
            notify: NotifySettings::default(),
            sounds: SoundsSettings::default(),
            agents: AgentsSettings::default(),
            appearance: AppearanceSettings::default(),
            extra: BTreeMap::new(),
        }
    }
}

impl DashboardSettings {
    /// The rule for one kind of approval or stop: a saved Allow or Deny wins, and Ask becomes
    /// Allow when Auto mode covers the kind.
    pub fn policy_for(&self, kind: &str) -> ApprovalPolicy {
        if self.allowed_by_auto(kind) {
            ApprovalPolicy::Allow
        } else {
            self.saved_policy(kind)
        }
    }

    /// True when only Auto mode lets this kind go on: the person saved no Allow or Deny for it.
    pub fn allowed_by_auto(&self, kind: &str) -> bool {
        self.approval_mode == ApprovalMode::Auto
            && AUTO_KINDS.contains(&kind)
            && self.saved_policy(kind) == ApprovalPolicy::Ask
    }

    fn saved_policy(&self, kind: &str) -> ApprovalPolicy {
        match self.approvals.get(kind).copied().unwrap_or_default() {
            ApprovalPolicy::Allow if ALWAYS_ASK_KINDS.contains(&kind) => ApprovalPolicy::Ask,
            saved => saved,
        }
    }

    /// True when `other` has the same rules on what an agent may do alone: the approvals and
    /// stops, the mode, and the limits that decide when kino asks. Only the person changes these.
    pub fn same_rules(&self, other: &Self) -> bool {
        self.approval_mode == other.approval_mode
            && self.limits == other.limits
            && (APPROVAL_KINDS.iter().chain(&STOP_APPROVAL_KINDS))
                .all(|kind| self.saved_policy(kind) == other.saved_policy(kind))
    }

    /// Takes the rules of `other` (see [`Self::same_rules`]) and keeps the rest.
    pub fn take_rules_of(&mut self, other: &Self) {
        self.approvals = other.approvals.clone();
        self.approval_mode = other.approval_mode;
        self.limits = other.limits.clone();
    }
}

/// True if `path` is an absolute path on macOS, Linux, or Windows.
pub fn is_absolute_path(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with("\\\\") {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn parse_stage_id_list(value: &Value, field: &str) -> Result<Vec<String>, String> {
    let Some(arr) = value.as_array() else {
        return Err(format!(
            "appearance.{field}: appearance.{field} must be a list of at most {MAX_STAGE_LIST} stage theme ids"
        ));
    };
    if arr.len() > MAX_STAGE_LIST {
        return Err(format!(
            "appearance.{field}: appearance.{field} must be a list of at most {MAX_STAGE_LIST} stage theme ids"
        ));
    }
    let mut seen = HashSet::new();
    let mut cleaned = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(s) = entry.as_str().filter(|s| is_valid_stage_id(s)) else {
            return Err(format!(
                "appearance.{field}: appearance.{field} entries must be stage theme ids (lowercase letters, digits and hyphens)"
            ));
        };
        if seen.insert(s.to_string()) {
            cleaned.push(s.to_string());
        }
    }
    Ok(cleaned)
}

/// Forgiving settings loader: keeps valid fields and drops invalid
/// or unknown fields with descriptive messages.
pub fn load_settings(stored: &Value) -> (DashboardSettings, Vec<String>) {
    let mut settings = DashboardSettings::default();
    let mut dropped = Vec::new();

    if stored.is_null() {
        return (settings, dropped);
    }
    let Some(obj) = stored.as_object() else {
        dropped.push("settings: not a JSON object".to_string());
        return (settings, dropped);
    };

    for (section, val) in obj {
        match section.as_str() {
            "channels" => match val.as_bool() {
                Some(b) => settings.channels = b,
                None => dropped.push("channels: channels is true or false".to_string()),
            },
            "approvalMode" => match val.as_str() {
                Some("ask") => settings.approval_mode = ApprovalMode::Ask,
                Some("auto") => settings.approval_mode = ApprovalMode::Auto,
                _ => dropped.push("approvalMode: approvalMode is ask or auto".to_string()),
            },
            "approvals" => {
                let Some(map) = val.as_object() else {
                    dropped.push("approvals: not an object of settings".to_string());
                    continue;
                };
                for (kind, policy_val) in map {
                    let Some(policy_str) = policy_val.as_str() else {
                        dropped.push(format!("approvals.{kind}: invalid approval policy"));
                        continue;
                    };
                    if STOP_APPROVAL_KINDS.contains(&kind.as_str()) {
                        match policy_str {
                            "ask" => {
                                settings.approvals.insert(kind.clone(), ApprovalPolicy::Ask);
                            }
                            "allow" => {
                                settings
                                    .approvals
                                    .insert(kind.clone(), ApprovalPolicy::Allow);
                            }
                            _ => dropped.push(format!("approvals.{kind}: A stop is ask or allow")),
                        }
                    } else if APPROVAL_KINDS.contains(&kind.as_str()) {
                        match policy_str {
                            "ask" => {
                                settings.approvals.insert(kind.clone(), ApprovalPolicy::Ask);
                            }
                            "allow" if ALWAYS_ASK_KINDS.contains(&kind.as_str()) => dropped.push(
                                format!("approvals.{kind}: kino always asks for this, so it is ask or deny"),
                            ),
                            "allow" => {
                                settings
                                    .approvals
                                    .insert(kind.clone(), ApprovalPolicy::Allow);
                            }
                            "deny" => {
                                settings
                                    .approvals
                                    .insert(kind.clone(), ApprovalPolicy::Deny);
                            }
                            _ => dropped.push(format!(
                                "approvals.{kind}: An approval rule is ask, allow or deny"
                            )),
                        }
                    } else {
                        dropped.push(format!(
                            "approvals.{kind}: Unknown approval kind \"{kind}\""
                        ));
                    }
                }
            }
            "limits" => {
                let Some(map) = val.as_object() else {
                    dropped.push("limits: not an object of settings".to_string());
                    continue;
                };
                for (field, field_val) in map {
                    let check_bound = |b: NumericBound| -> Option<u64> {
                        field_val.as_u64().filter(|&n| n >= b.min && n <= b.max)
                    };
                    match field.as_str() {
                        "finalRenderFrames" => {
                            if let Some(n) = check_bound(SettingsBounds::FINAL_RENDER_FRAMES) {
                                settings.limits.final_render_frames = n;
                            } else {
                                dropped.push("limits.finalRenderFrames: out of bounds".to_string());
                            }
                        }
                        "importMegabytes" => {
                            if let Some(n) = check_bound(SettingsBounds::IMPORT_MEGABYTES) {
                                settings.limits.import_megabytes = n;
                            } else {
                                dropped.push("limits.importMegabytes: out of bounds".to_string());
                            }
                        }
                        "skipBoardUnder" => {
                            if let Some(n) = check_bound(SettingsBounds::SKIP_SECONDS) {
                                settings.limits.skip_board_under = n;
                            } else {
                                dropped.push("limits.skipBoardUnder: out of bounds".to_string());
                            }
                        }
                        "skipRoughUnder" => {
                            if let Some(n) = check_bound(SettingsBounds::SKIP_SECONDS) {
                                settings.limits.skip_rough_under = n;
                            } else {
                                dropped.push("limits.skipRoughUnder: out of bounds".to_string());
                            }
                        }
                        "skipColorUnder" => {
                            if let Some(n) = check_bound(SettingsBounds::SKIP_SECONDS) {
                                settings.limits.skip_color_under = n;
                            } else {
                                dropped.push("limits.skipColorUnder: out of bounds".to_string());
                            }
                        }
                        "skipSoundUnder" => {
                            if let Some(n) = check_bound(SettingsBounds::SKIP_SECONDS) {
                                settings.limits.skip_sound_under = n;
                            } else {
                                dropped.push("limits.skipSoundUnder: out of bounds".to_string());
                            }
                        }
                        _ => dropped.push(format!(
                            "limits.{field}: not a setting this version of kino knows"
                        )),
                    }
                }
            }
            "exports" => {
                let Some(map) = val.as_object() else {
                    dropped.push("exports: not an object of settings".to_string());
                    continue;
                };
                for (field, field_val) in map {
                    match field.as_str() {
                        "format" => {
                            match serde_json::from_value::<ExportFormat>(field_val.clone()) {
                                Ok(fmt) => settings.exports.format = fmt,
                                Err(_) => dropped
                                    .push("exports.format: invalid export format".to_string()),
                            }
                        }
                        "fps" => match FrameRate::from_value(field_val).filter(|r| r.is_standard())
                        {
                            Some(rate) => settings.exports.fps = rate,
                            None => dropped
                                .push("exports.fps: unsupported export frame rate".to_string()),
                        },
                        "aspect" => {
                            match field_val.as_str().filter(|a| EXPORT_ASPECTS.contains(a)) {
                                Some(a) => settings.exports.aspect = a.to_string(),
                                None => dropped
                                    .push("exports.aspect: unsupported aspect ratio".to_string()),
                            }
                        }
                        "resolution" => {
                            let res = field_val.as_str().map(|s| s.trim().to_ascii_lowercase());
                            match res.filter(|r| EXPORT_RESOLUTIONS.contains(&r.as_str())) {
                                Some(r) => settings.exports.resolution = r,
                                None => dropped
                                    .push("exports.resolution: unsupported resolution".to_string()),
                            }
                        }
                        "folder" => {
                            let ok = field_val.as_str().filter(|s| {
                                s.len() <= 1024
                                    && !s.bytes().any(|b| b <= 0x1f)
                                    && (s.is_empty() || is_absolute_path(s))
                            });
                            match ok {
                                Some(f) => settings.exports.folder = f.to_string(),
                                None => dropped
                                    .push("exports.folder: invalid output folder".to_string()),
                            }
                        }
                        "videoEncoder" => {
                            match serde_json::from_value::<VideoEncoder>(field_val.clone()) {
                                Ok(enc) => settings.exports.video_encoder = enc,
                                Err(_) => dropped
                                    .push("exports.videoEncoder: invalid encoder".to_string()),
                            }
                        }
                        "videoQuality" => {
                            match serde_json::from_value::<VideoQuality>(field_val.clone()) {
                                Ok(q) => settings.exports.video_quality = q,
                                Err(_) => dropped
                                    .push("exports.videoQuality: invalid quality".to_string()),
                            }
                        }
                        _ => dropped.push(format!(
                            "exports.{field}: not a setting this version of kino knows"
                        )),
                    }
                }
            }
            "compute" => {
                let Some(map) = val.as_object() else {
                    dropped.push("compute: not an object of settings".to_string());
                    continue;
                };
                for (field, field_val) in map {
                    match field.as_str() {
                        "draftWidth" => match field_val
                            .as_u64()
                            .and_then(|u| u32::try_from(u).ok())
                            .filter(|w| DRAFT_WIDTHS.contains(w))
                        {
                            Some(w) => settings.compute.draft_width = w,
                            None => {
                                dropped.push("compute.draftWidth: invalid draft width".to_string())
                            }
                        },
                        "frameCacheMegabytes" => match field_val.as_u64().filter(|&n| {
                            (SettingsBounds::CACHE_MEGABYTES.min
                                ..=SettingsBounds::CACHE_MEGABYTES.max)
                                .contains(&n)
                        }) {
                            Some(n) => settings.compute.frame_cache_megabytes = n,
                            None => dropped
                                .push("compute.frameCacheMegabytes: out of bounds".to_string()),
                        },
                        "graphics" => {
                            let ok = field_val.as_str().filter(|s| {
                                !s.trim().is_empty()
                                    && s.len() <= SettingsBounds::GRAPHICS_NAME.max as usize
                                    && !s.chars().any(|c| c.is_control())
                            });
                            match ok {
                                Some(g) => settings.compute.graphics = g.to_string(),
                                None => dropped
                                    .push("compute.graphics: invalid graphics setting".to_string()),
                            }
                        }
                        "framesAtOnce" => {
                            if field_val.as_str() == Some("auto") {
                                settings.compute.frames_at_once =
                                    FramesAtOnce::Auto(FramesAtOnceAuto::Auto);
                            } else if let Some(n) = field_val.as_u64().filter(|&n| {
                                (SettingsBounds::FRAMES_AT_ONCE.min
                                    ..=SettingsBounds::FRAMES_AT_ONCE.max)
                                    .contains(&n)
                            }) {
                                settings.compute.frames_at_once = FramesAtOnce::Count(n as u32);
                            } else {
                                dropped.push("compute.framesAtOnce: out of bounds".to_string());
                            }
                        }
                        "keepFreePercent" => match field_val.as_u64().filter(|&n| {
                            (SettingsBounds::KEEP_FREE_PERCENT.min
                                ..=SettingsBounds::KEEP_FREE_PERCENT.max)
                                .contains(&n)
                        }) {
                            Some(n) => settings.compute.keep_free_percent = n,
                            None => {
                                dropped.push("compute.keepFreePercent: out of bounds".to_string())
                            }
                        },
                        "maxHelperAgents" => match field_val.as_u64().filter(|&n| {
                            (SettingsBounds::MAX_HELPER_AGENTS.min
                                ..=SettingsBounds::MAX_HELPER_AGENTS.max)
                                .contains(&n)
                        }) {
                            Some(n) => settings.compute.max_helper_agents = n as u8,
                            None => {
                                dropped.push("compute.maxHelperAgents: out of bounds".to_string())
                            }
                        },
                        "renderCacheMegabytes" => match field_val.as_u64().filter(|&n| {
                            (SettingsBounds::CACHE_MEGABYTES.min
                                ..=SettingsBounds::CACHE_MEGABYTES.max)
                                .contains(&n)
                        }) {
                            Some(n) => settings.compute.render_cache_megabytes = n,
                            None => dropped
                                .push("compute.renderCacheMegabytes: out of bounds".to_string()),
                        },
                        "previewCache" => match field_val.as_bool() {
                            Some(b) => settings.compute.preview_cache = b,
                            None => dropped
                                .push("compute.previewCache: must be true or false".to_string()),
                        },
                        "previewCacheMegabytes" => match field_val.as_u64().filter(|&n| {
                            (SettingsBounds::CACHE_MEGABYTES.min
                                ..=SettingsBounds::CACHE_MEGABYTES.max)
                                .contains(&n)
                        }) {
                            Some(n) => settings.compute.preview_cache_megabytes = n,
                            None => dropped
                                .push("compute.previewCacheMegabytes: out of bounds".to_string()),
                        },
                        _ => dropped.push(format!(
                            "compute.{field}: not a setting this version of kino knows"
                        )),
                    }
                }
            }
            "notify" => {
                let Some(map) = val.as_object() else {
                    dropped.push("notify: not an object of settings".to_string());
                    continue;
                };
                for (field, field_val) in map {
                    let target = match field.as_str() {
                        "quiet" => &mut settings.notify.quiet,
                        "needsYou" => &mut settings.notify.needs_you,
                        "taps" => &mut settings.notify.taps,
                        _ => {
                            dropped.push(format!(
                                "notify.{field}: not a setting this version of kino knows"
                            ));
                            continue;
                        }
                    };
                    match field_val.as_bool() {
                        Some(b) => *target = b,
                        None => dropped.push(format!("notify.{field}: must be true or false")),
                    }
                }
            }
            "sounds" => {
                let Some(map) = val.as_object() else {
                    dropped.push("sounds: not an object of settings".to_string());
                    continue;
                };
                for (field, field_val) in map {
                    match field.as_str() {
                        "search" => match field_val.as_bool() {
                            Some(b) => settings.sounds.search = b,
                            None => {
                                dropped.push("sounds.search: must be true or false".to_string())
                            }
                        },
                        "freesoundKey" => {
                            let ok = field_val.as_str().filter(|s| {
                                s.is_empty()
                                    || ((8..=64).contains(&s.len())
                                        && s.bytes().all(|b| b.is_ascii_alphanumeric()))
                            });
                            match ok {
                                Some("") => settings.sounds.freesound_key = None,
                                Some(k) => settings.sounds.freesound_key = Some(k.to_string()),
                                None => {
                                    dropped.push("sounds.freesoundKey: invalid API key".to_string())
                                }
                            }
                        }
                        _ => dropped.push(format!(
                            "sounds.{field}: not a setting this version of kino knows"
                        )),
                    }
                }
            }
            "agents" => {
                let Some(map) = val.as_object() else {
                    dropped.push("agents: not an object of settings".to_string());
                    continue;
                };
                for (field, field_val) in map {
                    match field.as_str() {
                        "app" => match field_val
                            .as_str()
                            .filter(|s| s.is_empty() || AGENT_APP_KINDS.contains(s))
                        {
                            Some(app) => settings.agents.app = app.to_string(),
                            None => dropped.push("agents.app: unsupported agent app".to_string()),
                        },
                        "tools" => match serde_json::from_value::<AgentTools>(field_val.clone()) {
                            Ok(t) => settings.agents.tools = t,
                            Err(_) => {
                                dropped.push("agents.tools: must be kino or read".to_string())
                            }
                        },
                        "models" => {
                            let Some(models) = field_val.as_object() else {
                                dropped.push("agents.models: not an object of models".to_string());
                                continue;
                            };
                            for (app, model) in models {
                                let ok = model.as_str().filter(|m| {
                                    !m.is_empty()
                                        && m.len() <= 128
                                        && !m.chars().any(|c| c.is_whitespace() || c.is_control())
                                });
                                match ok {
                                    Some(m) if AGENT_APP_KINDS.contains(&app.as_str()) => {
                                        settings.agents.models.insert(app.clone(), m.to_string());
                                    }
                                    _ => {
                                        dropped.push(format!("agents.models.{app}: invalid model"))
                                    }
                                }
                            }
                        }
                        "efforts" => {
                            let Some(efforts) = field_val.as_object() else {
                                dropped.push("agents.efforts: not an object of levels".to_string());
                                continue;
                            };
                            for (app, effort) in efforts {
                                let ok = effort.as_str().filter(|e| {
                                    !e.is_empty()
                                        && e.len() <= 16
                                        && e.chars().all(|c| {
                                            c.is_ascii_lowercase()
                                                || c.is_ascii_digit()
                                                || c == '-'
                                                || c == '_'
                                        })
                                });
                                match ok {
                                    Some(e) if AGENT_APP_KINDS.contains(&app.as_str()) => {
                                        settings.agents.efforts.insert(app.clone(), e.to_string());
                                    }
                                    _ => {
                                        dropped.push(format!("agents.efforts.{app}: invalid level"))
                                    }
                                }
                            }
                        }
                        _ => dropped.push(format!(
                            "agents.{field}: not a setting this version of kino knows"
                        )),
                    }
                }
            }
            "appearance" => {
                let Some(map) = val.as_object() else {
                    dropped.push("appearance: not an object of settings".to_string());
                    continue;
                };
                for (field, field_val) in map {
                    match field.as_str() {
                        "dockLayout" => {
                            match field_val.as_str().and_then(DockLayoutId::from_str_id) {
                                Some(layout) => settings.appearance.dock_layout = layout,
                                None => dropped
                                    .push("appearance.dockLayout: invalid dock layout".to_string()),
                            }
                        }
                        "appIcon" => match serde_json::from_value::<AppIcon>(field_val.clone()) {
                            Ok(icon) => settings.appearance.app_icon = icon,
                            Err(_) => dropped.push(format!(
                                "appearance.appIcon: must be one of {}",
                                AppIcon::ALL.map(AppIcon::id).join(", ")
                            )),
                        },
                        "stageMode" => {
                            match serde_json::from_value::<StageMode>(field_val.clone()) {
                                Ok(mode) => settings.appearance.stage_mode = mode,
                                Err(_) => dropped
                                    .push("appearance.stageMode: invalid stage mode".to_string()),
                            }
                        }
                        "pinnedStageId" => {
                            match field_val.as_str().filter(|s| is_valid_stage_id(s)) {
                                Some(id) => settings.appearance.pinned_stage_id = id.to_string(),
                                None => dropped.push(
                                    "appearance.pinnedStageId: must be a stage theme id"
                                        .to_string(),
                                ),
                            }
                        }
                        "scrimOpacity" => {
                            match field_val.as_u64().filter(|n| {
                                (SettingsBounds::SCRIM_OPACITY.min
                                    ..=SettingsBounds::SCRIM_OPACITY.max)
                                    .contains(n)
                            }) {
                                Some(n) => settings.appearance.scrim_opacity = n,
                                None => dropped.push(
                                    "appearance.scrimOpacity: must be a whole number from 0 to 70"
                                        .to_string(),
                                ),
                            }
                        }
                        "stageMotion" => {
                            match serde_json::from_value::<StageMotion>(field_val.clone()) {
                                Ok(motion) => settings.appearance.stage_motion = motion,
                                Err(_) => dropped.push(
                                    "appearance.stageMotion: must be ambient or still".to_string(),
                                ),
                            }
                        }
                        "easterEggs" => match field_val.as_bool() {
                            Some(b) => settings.appearance.easter_eggs = b,
                            None => dropped
                                .push("appearance.easterEggs: must be true or false".to_string()),
                        },
                        "unlockedStages" => {
                            match parse_stage_id_list(field_val, "unlockedStages") {
                                Ok(list) => settings.appearance.unlocked_stages = list,
                                Err(msg) => dropped.push(msg),
                            }
                        }
                        "disabledStages" => {
                            match parse_stage_id_list(field_val, "disabledStages") {
                                Ok(list) => settings.appearance.disabled_stages = list,
                                Err(msg) => dropped.push(msg),
                            }
                        }
                        _ => dropped.push(format!(
                            "appearance.{field}: not a setting this version of kino knows"
                        )),
                    }
                }
            }
            _ => dropped.push(format!(
                "{section}: not a setting this version of kino knows"
            )),
        }
    }

    (settings, dropped)
}
