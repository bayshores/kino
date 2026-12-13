//! Shared GPUI design system, state model, and reusable primitives for kino's macOS desktop app.

pub mod components;
pub mod state;
pub mod theme;

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;
use std::sync::Arc;

use gpui::{App, AppContext, HeadlessAppContext, Render, px, size};

pub use components::{
    ChipTone, badge_chip, card_panel, compact_button, hairline_divider, icon_button,
    segment_item, segmented_control, setting_row, solid_button, timeline_bar, timeline_row_shell,
    top_button, voice_banner, yellow_button,
};
pub use state::{
    ActiveRender, ActivityTurn, AppScreen, AppState, ChatMessage, CheckSeverity, CrewMember,
    DecisionKind, DecisionOption, DecisionPayload, DockLayout, DrawerTab, InspectedFrame,
    LayerKind, MediaItem, OverlayState, ProjectMeta, QualityCheck, ReferencePayload, RenderRecord,
    STAGE_THEMES, SettingsSection, SettingsState, ShareLinkItem, StageMode, StageThemeMeta,
    StopCheckpoint, StoryboardShot, StudioLibraryItem, StudioReferenceItem, StudioTab,
    TimelineLayer, ToolCallItem, UiSnapshot, VoiceState, WorkStep, format_agent_label,
    format_short_time, format_timecode, stage_theme_by_id,
};
pub use theme::{
    Breakpoint, BundledFonts, FONT_CODE_MONO, FONT_DISPLAY, FONT_MONO, FONT_UI_SANS, Geometry,
    KinoTheme, SpringAnim, ThemeMode, hex, hexa, register_bundled_fonts,
};

/// Renders any GPUI `Render` view offscreen through Metal (`HeadlessAppContext` +
/// `MetalHeadlessRenderer`) and writes an RGBA PNG to `output_path` without opening an NSWindow
/// or stealing focus.
///
/// Must be called on the macOS main thread.
pub fn capture_headless_png<V: Render + 'static>(
    width: f32,
    height: f32,
    output_path: &Path,
    build_view: impl FnOnce(BundledFonts, &mut App) -> V + 'static,
) -> Result<(u32, u32), String> {
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || {
        gpui_platform::current_headless_renderer()
    });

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
    let file =
        File::create(output_path).map_err(|err| format!("create PNG file failed: {err}"))?;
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
