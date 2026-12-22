//! Consolidated native GPUI desktop UI for kino (`crates/kino-ui`).
//!
//! Architecture: 1 Morphing Stage ("Your video") + 1 Slim 3-View Drawer + 2 Secondary Screens
//! (`Projects`, `Settings`) + Lightweight Utility Overlays + `KinoWorkspaceView`.

pub mod cinema;
pub mod components;
pub mod decision;
pub mod desk;
mod desk_cards;
mod desk_view;
mod desk_wordmark;
pub mod drawer;
pub mod drive;
pub mod fixtures;
pub mod input;
pub mod lanes;
pub mod lettering;
pub mod light_field;
pub mod live_bridge;
pub mod markdown;
pub mod model_switch;
pub mod motion;
pub mod new_video;
pub mod notices;
pub mod overlays;
pub mod permissions;
pub mod projects;
pub mod recorder_popover;
pub mod reference;
pub mod rewind_inline;
pub mod select_text;
pub mod settings;
mod settings_icons;
mod settings_panels;
mod settings_tiles;
pub mod shell;
pub mod shot_pictures;
pub mod sound_waves;
pub mod stage;
pub mod stage_frames;
pub mod stage_sound;
pub mod state;
pub mod statusbar;
pub mod storyboard;
pub mod swarm_sheet;
pub mod theme;
pub mod timeline;
pub mod tool_browser;
pub mod topbar;
pub mod turn_review;
pub mod ui_rules;
pub mod viewing_log;
pub mod whats_new;

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;
use std::sync::Arc;

use gpui::{App, AppContext, HeadlessAppContext, Render, px, size};
use thiserror::Error;

pub use components::{
    ChipTone, CrystalTone, OpticalMaterial, agent_app_mark, aspect_icon_mark, badge_chip,
    card_panel, chevron_down_mark, chevron_up_mark, compact_button, control_wash, crystal_button,
    director_notes_mark, export_gate_mark, follow_reticle_mark, glass_shadows, hairline_divider,
    icon_button, liquid_glass_pod, liquid_glass_sheet, liquid_glass_stage_pod, lock_clamp_mark,
    machined_well, morphing_glass_control, optical_cta_button, optical_drop_shadows,
    optical_glass_slider, optical_glass_slider_interactive, optical_glass_switch,
    optical_surface_backdrop, paint_optical_surface, pause_blades_mark, play_prism_mark,
    redo_prism_mark, segment_item, segmented_control, setting_row, settings_sliders_mark,
    solid_button, stage_edition_mark, start_shutter_mark, starter_icon_mark, surface_wash,
    tahoe_glass_capsule, theme_half_mark, timeline_bar, timeline_row_shell, timeline_tracks_mark,
    top_button, voice_banner, yellow_button,
};
pub use decision::{render_decision, render_decision_with_focus};
pub use desk_wordmark::capture_wordmark_qa_pngs;
pub use drawer::{
    DrawerEvent, DrawerInputState, render_drawer, render_drawer_rail, render_drawer_with,
};
pub use drive::{DriveStep, drive_workspace, drive_workspace_with, parse_drive_script};
pub use fixtures::FixturePictures;
pub use input::{
    ActiveTextField, TextKeyOutcome, apply_key_down, caret_at_end, caret_pos, cut_selected,
    drag_to, focus_changed, input_border_color, paste_into, render_editable_line,
    render_editable_multiline, select_all, selected_text, selection_range, stop_drag, text_caret,
};
pub use live_bridge::{
    LiveDesktopBridge, LiveEvent, PermissionsPrefs, UiCommand, WorkspaceSyncPayload,
    build_clean_empty_state, build_workspace_snapshot, read_panel_sizes, read_permissions_prefs,
    read_whats_new_seen, save_panel_sizes, save_permissions_prefs, save_whats_new_seen,
};
pub use new_video::{
    NEW_VIDEO_STARTERS, PromptFocusHandler, clear_stage_theme_asset_cache,
    load_stage_theme_assets_by_id, locate_stage_theme_loop_path, render_new_video,
    render_new_video_interactive, render_new_video_with_surface,
};
pub use overlays::{
    OverlayEvent, PaletteCommand, filter_palette_commands, palette_commands, render_overlay,
    render_overlay_interactive, render_overlay_with,
};
pub use projects::{ProjectsEvent, render_home_vault_sheet, render_projects, render_projects_with};
pub use reference::render_reference;
pub use settings::{SettingsEvent, render_settings, render_settings_with};
pub use shell::{
    GoCrewOrAgents, KinoWorkspaceView, register_workspace_keybindings, rgba_to_render_image,
};
pub use stage::{
    StageEvent, StageEventHandler, StageOptions, build_voice_trailing, compute_video_frame_size,
    render_live_stage, render_stage, render_stage_transport, render_stage_transport_with_options,
    render_stage_with_options,
};
pub use state::{
    AboutKino, ActiveRender, ActivityTurn, AppScreen, AppState, ChatMessage, CheckForUpdates,
    CheckSeverity, CloseOverlay, CloseWindow, CopyText, CrewMember, CutText, DecisionKind,
    DecisionOption, DecisionPayload, DockLayout, DrawerTab, GoProjects, GoSettings, GoYourVideo,
    HideApp, HideOtherApps, InspectedFrame, InstalledStagePack, LayerKind, MaterialNeed, MediaItem,
    MinimizeWindow, NeedOption, NeedsItem, NewVideoPopover, NoteRow, NoteStatus, NotesView,
    OpenLicenses, OpenPalette, OpenPermissions, OpenProjectPage, OpenReleaseNotes, OpenTools,
    OverlayState, PanelSizes, PasteText, PinnedStageNote, ProjectMeta, ProjectsFilter,
    QualityCheck, QueuedChatItem, ReactionKind, ReactionMark, RedoTurn, ReferencePayload,
    RenderRecord, STAGE_THEMES, SceneSummary, SelectAll, SettingsSection, SettingsState,
    ShareLinkItem, ShowAllApps, StageBackgroundMode, StageMode, StageMotionMode, StageThemeMeta,
    StartRender, StepBack, StepForward, StopCheckpoint, StoppedEdit, StoryboardShot,
    SwarmPickerField, SwarmPreset, SwarmSlotDraft, SwarmSlotPicker, TimelineLayer, ToggleDrawer,
    ToggleFollowAgent, ToggleFullScreen, TogglePlay, ToggleShortcuts, ToggleTheme, ToggleTimeline,
    ToolCallItem, UiSnapshot, UndoTurn, ViewerComment, VoiceState, WorkStep, ZoomWindow,
    format_agent_label, format_short_time, format_timecode, stage_theme_by_id,
};
pub use statusbar::render_status_toast;
pub use storyboard::{render_storyboard, render_storyboard_with_draft};
pub use theme::{
    Breakpoint, BundledFonts, FONT_CODE_MONO, FONT_DISPLAY, FONT_MONO, FONT_UI_SANS, Geometry,
    KinoTheme, ThemeMode, ThemePreference, hex, hexa, register_bundled_fonts,
};
pub use timeline::{TimelineEvent, render_timeline, render_timeline_with, visible_time_window};
pub use topbar::{
    TopbarEvent, TopbarHoverState, render_topbar, render_topbar_interactive, render_topbar_with,
    render_topbar_with_fullscreen,
};

/// Errors returned by `kino-ui` rendering and offscreen snapshot helpers.
#[derive(Debug, Error)]
pub enum UiError {
    #[error("invalid snapshot dimensions: {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },

    #[error("headless GPUI window failed: {0}")]
    HeadlessWindow(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("png encoding error: {0}")]
    Png(String),
}

/// Renders `KinoWorkspaceView` offscreen through Metal (`HeadlessAppContext` +
/// `MetalHeadlessRenderer`) for the given `AppState` and logical `width x height`, writing a
/// Retina PNG to `out_path` without opening any visible window or stealing focus.
///
/// Must be called on the macOS main thread.
pub fn capture_workspace_png(
    state: AppState,
    width: u32,
    height: u32,
    out_path: &Path,
) -> Result<(), UiError> {
    capture_workspace_png_with(state, width, height, out_path, FixturePictures::default())
}

/// The same, with the `--picture` files as the stage frame, posters and shot pictures.
pub fn capture_workspace_png_with(
    state: AppState,
    width: u32,
    height: u32,
    out_path: &Path,
    pictures: FixturePictures,
) -> Result<(), UiError> {
    if width == 0 || height == 0 {
        return Err(UiError::InvalidDimensions { width, height });
    }
    capture_headless_png(width as f32, height as f32, out_path, move |fonts, cx| {
        register_workspace_keybindings(cx);
        let mut view = KinoWorkspaceView::new(state, fonts, None, cx);
        pictures.apply(&mut view, cx);
        view
    })
    .map(|_| ())
    .map_err(UiError::HeadlessWindow)
}

/// Renders any GPUI `Render` view offscreen through Metal (`HeadlessAppContext` +
/// `MetalHeadlessRenderer`) and writes an RGBA PNG to `output_path` without opening an NSWindow
/// or stealing focus.
///
/// Must be called on the macOS main thread.
pub fn capture_headless_png<V: Render + 'static>(
    width: f32,
    height: f32,
    output_path: &Path,
    build_view: impl FnOnce(BundledFonts, &mut gpui::Context<V>) -> V + 'static,
) -> Result<(u32, u32), String> {
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || {
        gpui_platform::current_headless_renderer()
    });

    // A still picture shows every surface settled, not the first frame of its entrance.
    cx.update(|cx| cx.set_reduce_motion(true));

    let window = cx
        .open_window(size(px(width), px(height)), move |_, cx: &mut App| {
            let fonts = register_bundled_fonts(cx);
            cx.new(|cx| build_view(fonts, cx))
        })
        .map_err(|err| format!("open headless GPUI window failed: {err}"))?;

    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .map_err(|err| format!("draw headless GPUI scene failed: {err}"))?;

    let image = cx
        .capture_screenshot(window.into())
        .map_err(|err| format!("capture Metal headless screenshot failed: {err}"))?;

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create snapshot directory failed: {err}"))?;
    }

    let (w, h) = (image.width(), image.height());
    let file = File::create(output_path).map_err(|err| format!("create PNG file failed: {err}"))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|err| format!("write PNG header failed: {err}"))?;
    writer
        .write_image_data(image.as_raw())
        .map_err(|err| format!("write PNG pixels failed: {err}"))?;

    Ok((w, h))
}
