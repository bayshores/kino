//! `New Video` First-Open stage with bundled Blender Stage Themes and 5 Tahoe liquid-glass docks.
//!
//! Loads `manifest.json`, `poster.webp`, and `hero.svg` (rasterized once at HiDPI via GPUI's
//! `SvgRenderer` and cached in a bounded map) from `assets/stage-themes/<stage_theme_id>/`.
//! Under macOS Reduce Motion, live ambient video surfaces are skipped in favor of `poster.webp`.
//! Under macOS Reduce Transparency, `theme.glass_surface` and `theme.glass_border` automatically
//! fall back to opaque `well`/`bg1` surfaces with 1px hairline borders.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use gpui::{
    AnyElement, Div, ElementId, FontWeight, Image, ImageFormat, ObjectFit, RenderImage,
    SharedString, Stateful, SvgRenderer, div, hsla, img, prelude::*, px,
};
use serde::Deserialize;

use crate::components::{ChipTone, badge_chip, hairline_divider, solid_button, yellow_button};
use crate::input::render_editable_line;
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{AppState, DockLayout};
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex};

/// Plain-English starter chips displayed in the `New Video` composer.
pub const NEW_VIDEO_STARTERS: [&str; 5] = [
    "3D scene",
    "Hand-drawn",
    "Screen recording",
    "Subject cut-out",
    "Animated vector",
];

const MAX_CACHED_STAGE_THEMES: usize = 16;

/// Callback invoked when the user clicks the `New Video` prompt input box to focus it.
pub type PromptFocusHandler = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Debug, Default, Deserialize)]
struct StageThemeManifest {
    #[serde(default)]
    tagline: Option<String>,
    #[serde(default)]
    placeholder: Option<String>,
    #[serde(default)]
    video: Option<String>,
    #[serde(default)]
    poster: Option<String>,
    #[serde(default)]
    hero: Option<String>,
}

#[derive(Clone)]
struct CachedStageThemeAssets {
    tagline: String,
    placeholder: String,
    poster: Option<Arc<RenderImage>>,
    hero: Option<Arc<RenderImage>>,
}

fn asset_cache() -> &'static Mutex<HashMap<String, CachedStageThemeAssets>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedStageThemeAssets>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn locate_stage_theme_dir(theme_id: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(custom) = std::env::var("KINO_ASSETS_DIR") {
        candidates.push(PathBuf::from(custom).join("stage-themes").join(theme_id));
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/stage-themes")
            .join(theme_id),
    );
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("assets/stage-themes").join(theme_id));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("../Resources/stage-themes").join(theme_id));
        candidates.push(dir.join("assets/stage-themes").join(theme_id));
    }
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(
            PathBuf::from(home)
                .join("Library/Application Support/kino/stage-themes")
                .join(theme_id),
        );
    }

    candidates.into_iter().find(|path| path.is_dir())
}

/// Locates the ambient `loop.mp4` video path for a bundled Stage Theme ID, if present on disk.
pub fn locate_stage_theme_loop_path(theme_id: &str) -> Option<PathBuf> {
    let dir = locate_stage_theme_dir(theme_id)?;
    let manifest: StageThemeManifest = fs::read_to_string(dir.join("manifest.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let video_name = manifest.video.as_deref().unwrap_or("loop.mp4");
    let path = dir.join(video_name);
    path.is_file().then_some(path)
}

fn decode_poster_image(path: &Path) -> Option<Arc<RenderImage>> {
    let bytes = fs::read(path).ok()?;
    let format = match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => ImageFormat::Png,
        Some("jpg" | "jpeg") => ImageFormat::Jpeg,
        _ => ImageFormat::Webp,
    };
    let renderer = SvgRenderer::new(Arc::new(()));
    Image::from_bytes(format, bytes).to_image_data(renderer).ok()
}

fn rasterize_hero_svg(path: &Path) -> Option<Arc<RenderImage>> {
    let bytes = fs::read(path).ok()?;
    let renderer = SvgRenderer::new(Arc::new(()));
    renderer.render_single_frame(&bytes, 2.0).ok()
}

fn load_stage_theme_assets(state: &AppState) -> CachedStageThemeAssets {
    let meta = state.active_stage_theme();
    let cache_key = meta.id.to_string();

    if let Ok(guard) = asset_cache().lock()
        && let Some(hit) = guard.get(&cache_key)
    {
        return hit.clone();
    }

    let mut tagline = meta.tagline.to_string();
    let mut placeholder = "Describe your video, drop clips, or pick a starter...".to_string();
    let mut poster = None;
    let mut hero = None;

    if let Some(dir) = locate_stage_theme_dir(meta.id) {
        let manifest_path = dir.join("manifest.json");
        let manifest: StageThemeManifest = fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        if let Some(t) = manifest.tagline.filter(|s| !s.trim().is_empty()) {
            tagline = t;
        }
        if let Some(p) = manifest.placeholder.filter(|s| !s.trim().is_empty()) {
            placeholder = p;
        }

        let poster_name = manifest.poster.as_deref().unwrap_or("poster.webp");
        let poster_path = dir.join(poster_name);
        if poster_path.is_file() {
            poster = decode_poster_image(&poster_path);
        }

        let hero_name = manifest.hero.as_deref().unwrap_or("hero.svg");
        let hero_path = dir.join(hero_name);
        if hero_path.is_file() {
            hero = rasterize_hero_svg(&hero_path);
        }
    }

    let loaded = CachedStageThemeAssets {
        tagline,
        placeholder,
        poster,
        hero,
    };

    if let Ok(mut guard) = asset_cache().lock() {
        if guard.len() >= MAX_CACHED_STAGE_THEMES {
            guard.clear();
        }
        guard.insert(cache_key, loaded.clone());
    }

    loaded
}

/// Renders the `New Video` First-Open stage using the active Stage Theme and Tahoe Glass Dock.
pub fn render_new_video(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    height: f32,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    render_new_video_with_surface(state, theme, fonts, width, height, None, on_event)
}

/// Renders the `New Video` stage with an optional live GPU `surface()` slot for
/// `AmbientLoopPlayer` (skipped automatically when `state.settings.reduce_motion` is `true`).
pub fn render_new_video_with_surface(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    height: f32,
    ambient_surface: Option<AnyElement>,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    render_new_video_interactive(
        state,
        theme,
        fonts,
        width,
        height,
        ambient_surface,
        false,
        None,
        on_event,
    )
}

/// Full interactive `New Video` renderer with prompt focus state, accent focus ring + caret,
/// live ambient GPU `surface()`, and clickable starter/format/submit controls.
#[allow(clippy::too_many_arguments)]
pub fn render_new_video_interactive(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    height: f32,
    ambient_surface: Option<AnyElement>,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    let assets = load_stage_theme_assets(state);
    let has_backdrop =
        (!state.settings.reduce_motion && ambient_surface.is_some()) || assets.poster.is_some();

    let pad_x = if width < 680.0 { 16.0 } else { 28.0 };
    let pad_y = if height < 460.0 { 16.0 } else { 28.0 };

    let mut root = div()
        .w(px(width))
        .h(px(height))
        .relative()
        .bg(theme.well)
        .border_1()
        .border_color(theme.line)
        .overflow_hidden();

    // Backdrop layer: live ambient loop when motion allowed, else static `poster.webp`.
    if !state.settings.reduce_motion
        && let Some(surface_el) = ambient_surface
    {
        root = root.child(div().absolute().inset_0().overflow_hidden().child(surface_el));
    } else if let Some(poster) = assets.poster.clone() {
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .child(img(poster).size_full().object_fit(ObjectFit::Cover)),
        );
    }

    // Configurable dark scrim (0..=70% clamped by `theme.scrim_color`).
    if has_backdrop && state.settings.scrim_pct > 0 {
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .bg(theme.scrim_color(state.settings.scrim_pct)),
        );
    }

    let hero_el = render_hero_wording(&assets, has_backdrop, width, height, theme, fonts);
    let dock_area_w = (width - pad_x * 2.0).max(280.0);

    let dock_layout = state.settings.dock_layout;
    let dock_el = match dock_layout {
        DockLayout::TahoeGlass => render_dock_tahoe_glass(
            state,
            &assets.placeholder,
            dock_area_w,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
        DockLayout::SplitIslands => render_dock_split_islands(
            state,
            &assets.placeholder,
            dock_area_w,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
        DockLayout::TwoTierConsole => render_dock_two_tier_console(
            state,
            &assets.placeholder,
            dock_area_w,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
        DockLayout::SculptedCradle => render_dock_sculpted_cradle(
            state,
            &assets.placeholder,
            dock_area_w,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
        DockLayout::WhisperRail => render_dock_whisper_rail(
            state,
            &assets.placeholder,
            dock_area_w,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
    };

    let foreground = div()
        .absolute()
        .inset_0()
        .px(px(pad_x))
        .py(px(pad_y))
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .overflow_hidden()
        .child(div().h(px(4.0)))
        .child(
            div()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .items_center()
                .justify_center()
                .child(hero_el),
        )
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .child(dock_el),
        );

    root = root.child(foreground);

    // Whisper Rail adds a floating right-edge vertical mode rail when width permits.
    if dock_layout == DockLayout::WhisperRail && width >= 680.0 {
        root = root.child(render_whisper_side_rail(theme, on_event));
    }

    root.into_any_element()
}

fn render_hero_wording(
    assets: &CachedStageThemeAssets,
    has_backdrop: bool,
    stage_w: f32,
    stage_h: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let max_hero_h = (stage_h * 0.28).clamp(64.0, 145.0);
    let target_w = (stage_w * 0.62).clamp(240.0, 560.0);
    let hero_w = target_w.min(max_hero_h * 4.0);
    let hero_h = (hero_w * 0.25).min(max_hero_h);

    if let Some(hero_img) = assets.hero.clone() {
        return div()
            .w(px(hero_w))
            .h(px(hero_h))
            .flex()
            .items_center()
            .justify_center()
            .child(img(hero_img).size_full().object_fit(ObjectFit::Contain));
    }

    let ink = if has_backdrop { hex(0xf2f0ea) } else { theme.fg0 };
    div()
        .max_w(px(hero_w))
        .font_family(fonts.display.clone())
        .text_size(px(Geometry::headline_size_for_width(stage_w)))
        .font_weight(FontWeight::BOLD)
        .text_color(ink)
        .child(assets.tagline.clone())
}

fn glass_shell(theme: &KinoTheme, strong: bool, radius: f32) -> Div {
    let bg = if strong {
        theme.glass_surface_strong
    } else {
        theme.glass_surface
    };
    let effective_radius = if theme.reduce_transparency {
        Geometry::RADIUS_CHROME
    } else {
        radius
    };

    let mut shell = div()
        .relative()
        .bg(bg)
        .border_1()
        .border_color(theme.glass_border)
        .rounded(px(effective_radius))
        .overflow_hidden();

    if !theme.reduce_transparency && theme.glass_highlight.a > 0.0 {
        shell = shell.child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .h(px(1.0))
                .bg(theme.glass_highlight),
        );
    }

    shell
}

fn starter_pill(
    idx: usize,
    label: &'static str,
    theme: &KinoTheme,
    full_width: bool,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let radius = if theme.reduce_transparency {
        Geometry::RADIUS_CHROME
    } else {
        Geometry::RADIUS_CAPSULE
    };
    let cb = on_event.cloned();
    let label_owned = label.to_string();

    let mut pill = div()
        .id(ElementId::Name(SharedString::from(format!(
            "nv-starter-{idx}"
        ))))
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(12.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_start()
        .bg(theme.glass_surface)
        .border_1()
        .border_color(theme.glass_border)
        .rounded(px(radius))
        .text_color(theme.fg0)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover({
            let hover_bg = theme.glass_surface_strong;
            move |s| s.bg(hover_bg)
        })
        .on_click(move |_ev, _window, _cx| {
            if let Some(handler) = &cb {
                handler(StageEvent::SelectStarter(label_owned.clone()));
            }
        })
        .child(label);

    if full_width {
        pill = pill.w_full();
    }

    pill
}

fn starter_strip(theme: &KinoTheme, on_event: Option<&StageEventHandler>) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .children(
            NEW_VIDEO_STARTERS
                .iter()
                .enumerate()
                .map(|(idx, label)| starter_pill(idx, label, theme, false, on_event)),
        )
}

fn prompt_display(
    state: &AppState,
    placeholder: &str,
    theme: &KinoTheme,
    focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
) -> Stateful<Div> {
    let focus_cb = on_focus_prompt.cloned();
    let border = if focused {
        theme.accent
    } else {
        hsla(0.0, 0.0, 0.0, 0.0)
    };
    let radius = if theme.reduce_transparency {
        Geometry::RADIUS_CHROME
    } else {
        8.0
    };

    let mut box_el = div()
        .id("nv-prompt-input")
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(Geometry::BTN_COMPACT_H))
        .px(px(if focused { 8.0 } else { 2.0 }))
        .rounded(px(radius))
        .border_1()
        .border_color(border)
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .cursor_text()
        .on_click(move |_ev, _window, _cx| {
            if let Some(cb) = &focus_cb {
                cb();
            }
        });

    box_el = box_el.child(render_editable_line(
        &state.new_video_prompt,
        placeholder,
        focused,
        theme.fg1,
        theme,
    ));

    box_el
}

fn format_button(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let radius = if theme.reduce_transparency {
        Geometry::RADIUS_CHROME
    } else {
        10.0
    };

    div()
        .id("nv-format")
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.bg1)
        .border_1()
        .border_color(theme.line)
        .rounded(px(radius))
        .font_family(fonts.mono.clone())
        .text_size(px(Geometry::TEXT_MONO_META))
        .text_color(theme.fg_mid)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover({
            let bg = theme.bg2;
            move |s| s.bg(bg)
        })
        .on_click(move |_ev, _window, _cx| {
            if let Some(handler) = &cb {
                handler(StageEvent::CycleFormat);
            }
        })
        .child(state.new_video_format.clone())
}

fn attach_button(theme: &KinoTheme, on_event: Option<&StageEventHandler>) -> Stateful<Div> {
    let cb = on_event.cloned();
    let radius = if theme.reduce_transparency {
        Geometry::RADIUS_CHROME
    } else {
        10.0
    };

    div()
        .id("nv-attach")
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.bg1)
        .border_1()
        .border_color(theme.line)
        .rounded(px(radius))
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.fg0)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover({
            let bg = theme.bg2;
            move |s| s.bg(bg)
        })
        .on_click(move |_ev, _window, _cx| {
            if let Some(handler) = &cb {
                handler(StageEvent::AttachFile);
            }
        })
        .child("+ Add files")
}

fn dock_cta_button(
    layout: DockLayout,
    theme: &KinoTheme,
    obsidian: bool,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let label = layout.cta_label();
    let radius = if theme.reduce_transparency {
        Geometry::RADIUS_CHROME
    } else {
        12.0
    };

    let btn = if obsidian {
        solid_button("nv-submit", label, true, theme)
    } else {
        yellow_button("nv-submit", label, true, theme)
    };

    btn.rounded(px(radius)).on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &cb {
            handler(StageEvent::SubmitNewVideo);
        }
    })
}

fn attachments_row(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> Option<Div> {
    if state.new_video_attachments.is_empty() {
        return None;
    }
    Some(
        div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(Geometry::GAP))
            .children(
                state
                    .new_video_attachments
                    .iter()
                    .map(|name| badge_chip(name.clone(), ChipTone::Neutral, theme, fonts)),
            ),
    )
}

/// Style 1 (`tahoe-glass`): Floating mode pills above one centered frosted glass dock.
#[allow(clippy::too_many_arguments)]
fn render_dock_tahoe_glass(
    state: &AppState,
    placeholder: &str,
    avail_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dock_w = avail_w.min(720.0);
    let mut dock = glass_shell(theme, true, Geometry::RADIUS_GLASS)
        .w(px(dock_w))
        .px(px(14.0))
        .py(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(files) = attachments_row(state, theme, fonts) {
        dock = dock.child(files);
    }

    dock = dock.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(attach_button(theme, on_event))
            .child(prompt_display(
                state,
                placeholder,
                theme,
                prompt_focused,
                on_focus_prompt,
            ))
            .child(format_button(state, theme, fonts, on_event))
            .child(dock_cta_button(
                DockLayout::TahoeGlass,
                theme,
                false,
                on_event,
            )),
    );

    div()
        .w(px(dock_w))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .child(starter_strip(theme, on_event))
        .child(dock)
}

/// Style 2 (`split-islands`): Two balanced floating glass islands (prompt left, format + CTA right).
#[allow(clippy::too_many_arguments)]
fn render_dock_split_islands(
    state: &AppState,
    placeholder: &str,
    avail_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let total_w = avail_w.min(780.0);
    let stacked = total_w < 560.0;

    let mut left_island = glass_shell(theme, true, Geometry::RADIUS_GLASS)
        .flex_1()
        .min_w(px(0.0))
        .px(px(14.0))
        .py(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(files) = attachments_row(state, theme, fonts) {
        left_island = left_island.child(files);
    }

    left_island = left_island.child(
        div()
            .w_full()
            .h(px(Geometry::BTN_PRIMARY_H))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(attach_button(theme, on_event))
            .child(prompt_display(
                state,
                placeholder,
                theme,
                prompt_focused,
                on_focus_prompt,
            )),
    );

    let right_island = glass_shell(theme, true, Geometry::RADIUS_GLASS)
        .flex_shrink_0()
        .px(px(12.0))
        .py(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(format_button(state, theme, fonts, on_event))
        .child(badge_chip(
            state.settings.selected_agent_app.clone(),
            ChipTone::Neutral,
            theme,
            fonts,
        ))
        .child(dock_cta_button(
            DockLayout::SplitIslands,
            theme,
            false,
            on_event,
        ));

    let islands = if stacked {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(left_island)
            .child(right_island)
    } else {
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(left_island)
            .child(right_island)
    };

    div()
        .w(px(total_w))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .child(starter_strip(theme, on_event))
        .child(islands)
}

/// Style 3 (`two-tier-console`): Prompt + Start bar stacked over a lower utility/mode glass shelf.
#[allow(clippy::too_many_arguments)]
fn render_dock_two_tier_console(
    state: &AppState,
    placeholder: &str,
    avail_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let console_w = avail_w.min(740.0);

    let mut top_tier = glass_shell(theme, true, Geometry::RADIUS_GLASS)
        .w_full()
        .px(px(14.0))
        .py(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(files) = attachments_row(state, theme, fonts) {
        top_tier = top_tier.child(files);
    }

    top_tier = top_tier.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(prompt_display(
                state,
                placeholder,
                theme,
                prompt_focused,
                on_focus_prompt,
            ))
            .child(dock_cta_button(
                DockLayout::TwoTierConsole,
                theme,
                false,
                on_event,
            )),
    );

    let lower_shelf = glass_shell(theme, false, 14.0)
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(Geometry::GAP))
                .children(
                    NEW_VIDEO_STARTERS
                        .iter()
                        .enumerate()
                        .map(|(idx, label)| starter_pill(idx, label, theme, false, on_event)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(Geometry::GAP))
                .child(attach_button(theme, on_event))
                .child(format_button(state, theme, fonts, on_event)),
        );

    div()
        .w(px(console_w))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(top_tier)
        .child(lower_shelf)
}

/// Style 4 (`sculpted-cradle`): Taller two-row glass cradle for multi-line direction + obsidian Go keycap.
#[allow(clippy::too_many_arguments)]
fn render_dock_sculpted_cradle(
    state: &AppState,
    placeholder: &str,
    avail_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let cradle_w = avail_w.min(720.0);

    let mut upper = div()
        .w_full()
        .min_h(px(58.0))
        .px(px(16.0))
        .py(px(12.0))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(8.0))
        .child(prompt_display(
            state,
            placeholder,
            theme,
            prompt_focused,
            on_focus_prompt,
        ));

    if let Some(files) = attachments_row(state, theme, fonts) {
        upper = upper.child(files);
    }

    let lower = div()
        .w_full()
        .px(px(14.0))
        .py(px(10.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(Geometry::GAP))
                .child(attach_button(theme, on_event))
                .child(format_button(state, theme, fonts, on_event))
                .children(
                    NEW_VIDEO_STARTERS
                        .iter()
                        .take(3)
                        .enumerate()
                        .map(|(idx, label)| starter_pill(idx, label, theme, false, on_event)),
                ),
        )
        .child(dock_cta_button(
            DockLayout::SculptedCradle,
            theme,
            true,
            on_event,
        ));

    glass_shell(theme, true, Geometry::RADIUS_CAPSULE)
        .w(px(cradle_w))
        .flex()
        .flex_col()
        .child(upper)
        .child(hairline_divider(false, true, theme))
        .child(lower)
}

/// Style 5 (`whisper-rail`): Slim bottom dock paired with a floating right-edge vertical mode rail.
#[allow(clippy::too_many_arguments)]
fn render_dock_whisper_rail(
    state: &AppState,
    placeholder: &str,
    avail_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dock_w = avail_w.min(640.0);

    let mut dock = glass_shell(theme, true, Geometry::RADIUS_CAPSULE)
        .w(px(dock_w))
        .px(px(14.0))
        .py(px(8.0))
        .flex()
        .flex_col()
        .gap(px(6.0));

    if let Some(files) = attachments_row(state, theme, fonts) {
        dock = dock.child(files);
    }

    dock = dock.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(attach_button(theme, on_event))
            .child(prompt_display(
                state,
                placeholder,
                theme,
                prompt_focused,
                on_focus_prompt,
            ))
            .child(format_button(state, theme, fonts, on_event))
            .child(dock_cta_button(
                DockLayout::WhisperRail,
                theme,
                false,
                on_event,
            )),
    );

    if avail_w < 620.0 {
        return div()
            .w(px(dock_w))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .child(starter_strip(theme, on_event))
            .child(dock);
    }

    dock
}

fn render_whisper_side_rail(theme: &KinoTheme, on_event: Option<&StageEventHandler>) -> Div {
    div()
        .absolute()
        .right(px(18.0))
        .top(px(28.0))
        .bottom(px(96.0))
        .flex()
        .items_center()
        .child(
            glass_shell(theme, false, Geometry::RADIUS_GLASS)
                .w(px(164.0))
                .p(px(8.0))
                .flex()
                .flex_col()
                .gap(px(Geometry::GAP))
                .children(
                    NEW_VIDEO_STARTERS
                        .iter()
                        .enumerate()
                        .map(|(idx, label)| starter_pill(idx, label, theme, true, on_event)),
                ),
        )
}
