//! `kino-platform`: cross-platform platform traits and production macOS native implementations
//! for hardware video surface playback (`AVQueuePlayer` / `AVPlayer` / `CVPixelBuffer` -> GPUI
//! `surface()`), accessibility and display monitoring, the isolated `WKWebView` script and `.riv`
//! host client, the seven bundled macOS Swift helpers, desktop shell integrations, Sparkle 2
//! consent-first updater state management, and bundled dashboard font registration.

use thiserror::Error;

#[cfg(target_os = "macos")]
pub mod a11y;
pub mod browser;
mod dock_icon;
pub mod fonts;
pub mod haptics;
pub mod helpers;
pub mod live_picture;
pub mod media_keys;
pub mod notify;
pub mod optical_flow;
pub mod patch_flow;
pub mod permissions;
mod resources;
pub mod script_host;
mod serve_session;
mod shared_region;
pub mod shell;
pub mod update_package;
pub mod updater;
#[cfg(target_os = "macos")]
pub mod video_surface;

/// Unified error type for platform integrations.
#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    /// Something kino only does on macOS so far.
    #[error("{0} is not on this system yet")]
    NotOnThisSystem(&'static str),

    #[error("platform unavailable: {0}")]
    Unavailable(String),

    #[error("operation not allowed: {0}")]
    NotAllowed(String),

    #[error("operation timed out after {timeout_ms} ms: {context}")]
    Timeout { timeout_ms: u64, context: String },

    #[error("operation canceled: {0}")]
    Canceled(String),

    #[error("already running: {0}")]
    AlreadyRunning(String),

    #[error("platform error: {0}")]
    Platform(String),
}

#[cfg(target_os = "macos")]
pub use a11y::{
    DisplayAccessibilityMonitor, DisplayAccessibilityState, LiveRegionElement, PresenceAnnouncer,
    post_voiceover_announcement, read_display_accessibility, sync_gpui_reduce_motion,
};
pub use browser::BrowserHelper;
pub use dock_icon::{app_icon_file, keep_app_icon_when_closed, set_dock_icon};
#[cfg(target_os = "macos")]
pub use fonts::{DashboardFonts, LoadedFontsReport, register_bundled_fonts, register_font_bytes};
pub use haptics::{Tap, disable_taps, set_taps_wanted, tap};
pub use helpers::{
    CancellationToken, CutoutHelper, FramesHelper, FramesProcessRequest, HelperDiscovery,
    HelperKind, HelperStaleness, MeasureHelper, MeasureJobs, RecorderHelper, VoiceHelper,
    compute_file_sha256,
};
pub use live_picture::{LivePicture, LivePictureReader};
pub use media_keys::{
    MediaKeyAction, NowPlaying, disable_media_keys, set_now_playing, start_media_keys,
};
pub use optical_flow::{
    OpticalFlowBackend, OpticalFlowField, VisionOpticalFlowAccelerator, estimate_optical_flow,
    interpolate_rgba_frame, interpolate_rgba_frame_with_accelerator,
    is_vision_optical_flow_available,
};
pub use permissions::{
    FolderKind, FolderStatus, FreshTccProbe, MacPermissionsSnapshot, PermissionKind,
    PermissionStatus, bring_app_to_front, check_permissions, open_folder_settings,
    open_permission_settings, probe_tcc_fresh, relaunch_current_app, request_folder_access,
    request_permission, reveal_running_app,
};
pub use resources::{discover_asset, resources_dir, resources_dir_of};
pub use script_host::{
    DrawFrameRequest, DrawFrameResult, InputPicture, MountScriptRequest, MountScriptResult,
    ScriptHost, ScriptHostConfig, WkWebViewScriptHost,
};
#[cfg(target_os = "macos")]
pub use shell::resolve_window_material;
pub use shell::{
    AgentAppKind, CLAUDE_DESKTOP_DEFAULT_APP, DesktopLink, InstanceLock, ProjectLink,
    WindowSurfaceMaterial, claude_desktop_bundle, claude_desktop_manifest, cursor_install_link,
    desktop_link_url, format_dock_badge, is_allowed_external_url, is_outside_blocked,
    kino_mcp_config, launch_agent_sign_in, open_external_url, open_file, own_program,
    parse_desktop_link, reveal_in_finder, save_claude_desktop_bundle, set_dock_badge,
    supports_liquid_glass, vscode_install_link, write_agent_sign_in_script, write_script,
};
pub use updater::{
    AppUpdater, AppUpdaterState, DEFAULT_STARTUP_DELAY_MS, UpdateStatus, UpdaterConfig,
    format_update_error, running_app_bundle,
};
#[cfg(target_os = "macos")]
pub use video_surface::{
    AmbientLoopPlayer, ClipVideoPlayer, DecodeStats, SurfaceFrame, VideoSurfaceProvider,
    format_fourcc,
};
