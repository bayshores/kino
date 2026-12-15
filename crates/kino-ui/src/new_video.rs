//! `New Video` First-Open stage with bundled Blender Stage Themes and 5 Tahoe liquid-glass docks.
//!
//! Loads `manifest.json`, `poster.webp`, and `hero.svg` (rasterized once at HiDPI via GPUI's
//! `SvgRenderer` and cached in a bounded map) from bundled `assets/stage-themes/<id>/` or
//! user-installed `<data_dir>/stage-themes/<id>/`.
//! Zero yellow buttons, zero flat white buttons, zero 1px hairline dividers, and zero arrows.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use gpui::{
    AnyElement, Div, ElementId, FontWeight, Image, ImageFormat, ObjectFit, RenderImage,
    SharedString, Stateful, SvgRenderer, div, hsla, img, prelude::*, px,
};
use kino_schema::strip_banned_cta_glyphs;
use serde::Deserialize;

use crate::components::{
    agent_signal_mark, aspect_icon_mark, chevron_down_mark, chevron_up_mark,
    glass_shadows, liquid_glass_pod, optical_cta_button, starter_icon_mark,
};
use crate::input::{render_editable_line, render_editable_multiline};
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{
    AppState, DockLayout, NewVideoPopover, StageBackgroundMode, StageMotionMode, stage_theme_by_id,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex, hexa};

/// Five curated starter chips for Unified Home.
pub const NEW_VIDEO_STARTERS: [&str; 5] = [
    "3D scene",
    "Hand-drawn",
    "Screen recording",
    "Subject cut-out",
    "Vector motion",
];

/// Crafted prompt starters applied when clicking a starter chip (preserving user draft text).
pub fn starter_prompt_text(label: &str) -> &'static str {
    match label {
        "3D scene" => "3D product reveal with smooth camera orbit and soft studio lighting",
        "Hand-drawn" => "Hand-drawn ink frame-by-frame motion piece with organic paper texture",
        "Screen recording" => "Clean product walkthrough from a screen recording with tight zooms and callouts",
        "Subject cut-out" => "Cut out the foreground subject and layer bold kinetic type behind it",
        "Vector motion" | "Animated vector" => {
            "Crisp animated vector sequence with spring-driven motion and clean timing"
        }
        _ => "Crisp motion design sequence with intentional pacing and clear typography",
    }
}

const MAX_CACHED_STAGE_THEMES: usize = 24;

/// Callback invoked when the user clicks the `New Video` prompt input box to focus it.
pub type PromptFocusHandler = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Debug, Default, Deserialize)]
struct StageThemeManifest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tagline: Option<String>,
    #[serde(default)]
    placeholder: Option<String>,
    #[serde(default)]
    cta: Option<String>,
    #[serde(default)]
    alignment: Option<String>,
    #[serde(default)]
    video: Option<String>,
    #[serde(default)]
    poster: Option<String>,
    #[serde(default)]
    hero: Option<String>,
}

/// Cached Stage Theme visual assets shared by `New Video` and `Settings -> Appearance`.
#[derive(Clone)]
pub struct CachedStageThemeAssets {
    pub name: String,
    pub tagline: String,
    pub placeholder: String,
    pub cta: String,
    pub left_aligned: bool,
    pub poster: Option<Arc<RenderImage>>,
    pub hero: Option<Arc<RenderImage>>,
}

fn asset_cache() -> &'static Mutex<HashMap<String, CachedStageThemeAssets>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedStageThemeAssets>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Clears the bounded Stage Theme asset cache (for example after installing or removing a pack).
pub fn clear_stage_theme_asset_cache() {
    if let Ok(mut guard) = asset_cache().lock() {
        guard.clear();
    }
}

/// Locates a Stage Theme directory across user data dir, `KINO_ASSETS_DIR`, repo root, and `.app` bundle.
pub fn locate_stage_theme_dir(theme_id: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(data_dir) = std::env::var("MOTION_DATA_DIR") {
        candidates.push(PathBuf::from(data_dir).join("stage-themes").join(theme_id));
    }
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(
            PathBuf::from(home)
                .join("Library/Application Support/kino/stage-themes")
                .join(theme_id),
        );
    }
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
        && let Some(macos_dir) = exe.parent()
    {
        candidates.push(
            macos_dir
                .join("../Resources/stage-themes")
                .join(theme_id),
        );
    }

    candidates.into_iter().find(|path| path.is_dir())
}

/// Locates the ambient `loop.mp4` video path for a Stage Theme ID, if present on disk.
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

/// Loads (and caches) `manifest.json`, `poster.webp`, and `hero.svg` for `theme_id`.
pub fn load_stage_theme_assets_by_id(theme_id: &str) -> CachedStageThemeAssets {
    let cache_key = theme_id.to_string();
    if let Ok(guard) = asset_cache().lock()
        && let Some(hit) = guard.get(&cache_key)
    {
        return hit.clone();
    }

    let meta = stage_theme_by_id(theme_id);
    let mut name = meta.name.to_string();
    let mut tagline = meta.tagline.to_string();
    let mut placeholder = meta.placeholder.to_string();
    let mut cta = meta.cta.to_string();
    let mut left_aligned = meta.left_aligned;
    let mut poster = None;
    let mut hero = None;

    if let Some(dir) = locate_stage_theme_dir(theme_id) {
        let manifest_path = dir.join("manifest.json");
        let manifest: StageThemeManifest = fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        if let Some(n) = manifest.name.filter(|s| !s.trim().is_empty()) {
            name = n;
        }
        if let Some(t) = manifest.tagline.filter(|s| !s.trim().is_empty()) {
            tagline = t;
        }
        if let Some(p) = manifest.placeholder.filter(|s| !s.trim().is_empty()) {
            placeholder = p;
        }
        if let Some(c) = manifest.cta.filter(|s| !s.trim().is_empty()) {
            cta = strip_banned_cta_glyphs(&c, meta.cta);
        }
        if let Some(align) = manifest.alignment.as_deref() {
            left_aligned = align.eq_ignore_ascii_case("left");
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
        name,
        tagline,
        placeholder,
        cta,
        left_aligned,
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

/// Renders the `New Video` stage with an optional live GPU `surface()` slot for `AmbientLoopPlayer`.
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

/// Full interactive `New Video` renderer with prompt focus state, live ambient GPU `surface()`,
/// full-bleed backdrop, Tahoe glass docks, Format/FPS/Agent popovers, and dimensional CTA buttons.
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
    let is_plain = state.settings.stage_mode == StageBackgroundMode::Plain;
    let allow_motion = !is_plain
        && !state.settings.reduce_motion
        && state.settings.stage_motion == StageMotionMode::Ambient;
    let assets = load_stage_theme_assets_by_id(&state.settings.stage_theme_id);
    let has_backdrop = !is_plain && (assets.poster.is_some() || (allow_motion && ambient_surface.is_some()));

    let pad_x = if width < 680.0 { 16.0 } else { 32.0 };
    let pad_top = Geometry::TOPBAR_H + 16.0;
    let pad_bottom = if height < 520.0 { 18.0 } else { 30.0 };

    let mut root = div()
        .w(px(width))
        .h(px(height))
        .relative()
        .bg(if is_plain {
            theme.stage_plain_bg
        } else {
            hex(0x090b10)
        })
        .overflow_hidden();

    // Backdrop layer 1: static `poster.webp` always sits underneath so there is zero blank flash
    // before the live video surface decodes its first frame.
    if !is_plain
        && let Some(poster) = assets.poster.clone()
    {
        root = root.child(
            div().absolute().inset_0().overflow_hidden().child(
                img(poster)
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            ),
        );
    }

    // Backdrop layer 2: live ambient Blender loop when motion is enabled.
    if allow_motion
        && let Some(surface_el) = ambient_surface
    {
        root = root.child(div().absolute().inset_0().overflow_hidden().child(surface_el));
    }

    // Dark layer scrim (0..=70% user-controlled in Settings -> Appearance) plus subtle edge readability.
    if has_backdrop {
        if state.settings.scrim_pct > 0 {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(theme.scrim_color(state.settings.scrim_pct)),
            );
        }
        // Subtle top and bottom vignette bands so floating topbar and dock stay effortlessly legible.
        root = root
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(108.0))
                    .bg(hexa(0x05070c38)),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(190.0))
                    .bg(hexa(0x05070c48)),
            );
    }

    let hero_el = render_hero_wording(&assets, has_backdrop, width, height, theme, fonts);
    let avail_w = (width - pad_x * 2.0).max(300.0);
    let cta_label = strip_banned_cta_glyphs(&assets.cta, state.settings.dock_layout.cta_label());

    let dock_el = match state.settings.dock_layout {
        DockLayout::TahoeGlass => render_dock_tahoe_glass(
            state,
            &assets.placeholder,
            &cta_label,
            avail_w,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
        DockLayout::SplitIslands => render_dock_split_islands(
            state,
            &assets.placeholder,
            &cta_label,
            avail_w,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
        DockLayout::TwoTierConsole => render_dock_two_tier_console(
            state,
            &assets.placeholder,
            &cta_label,
            avail_w,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
        DockLayout::SculptedCradle => render_dock_sculpted_cradle(
            state,
            &assets.placeholder,
            &cta_label,
            avail_w,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
        DockLayout::WhisperRail => render_dock_whisper_rail(
            state,
            &assets.placeholder,
            &cta_label,
            avail_w,
            width,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
    };

    // Optional inline popover (Format / FPS / Agent) anchored cleanly above the dock.
    let popover_el = render_active_popover(state, theme, fonts, on_event);

    let mut content = div()
        .absolute()
        .inset_0()
        .px(px(pad_x))
        .pt(px(pad_top))
        .pb(px(pad_bottom))
        .flex()
        .flex_col()
        .justify_between()
        .items_center();

    // Easter-egg unlock confirmation chip
    if let Some(banner) = &state.stage_unlock_banner {
        let cb = on_event.cloned();
        content = content.child(
            div()
                .id("nv-unlock-banner")
                .px(px(14.0))
                .py(px(6.0))
                .rounded(px(999.0))
                .bg(theme.tahoe_glass_bg)
                .border_1()
                .border_color(theme.tahoe_glass_border)
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.dock_ink)
                .cursor_pointer()
                .on_click(move |_, _, _| {
                    if let Some(h) = &cb {
                        h(StageEvent::DismissUnlockBanner);
                    }
                })
                .child(banner.clone()),
        );
    }

    // Center / left-aligned hero band
    let mut hero_wrap = div()
        .w_full()
        .flex_1()
        .min_h(px(60.0))
        .flex()
        .flex_col()
        .justify_center();
    if assets.left_aligned && width >= 820.0 {
        hero_wrap = hero_wrap.items_start().pl(px((width * 0.16).min(240.0)));
    } else {
        hero_wrap = hero_wrap.items_center();
    }
    content = content.child(hero_wrap.child(hero_el));

    // Bottom dock stack + optional popover + Pull-Up Videos Vault handle (H2-v2)
    let mut bottom_stack = div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(12.0));
    if let Some(pop) = popover_el {
        bottom_stack = bottom_stack.child(pop);
    }
    bottom_stack = bottom_stack.child(dock_el);
    if !state.home_vault_open {
        bottom_stack = bottom_stack.child(render_vault_pull_pill(state, theme, on_event));
    }
    content = content.child(bottom_stack);

    // WhisperRail right-side floating mode stack when window is wide enough
    if state.settings.dock_layout == DockLayout::WhisperRail && width >= 980.0 {
        let rail = render_whisper_side_rail(state, theme, on_event);
        root = root.child(content).child(
            div()
                .absolute()
                .right(px(28.0))
                .top(px(0.0))
                .bottom(px(0.0))
                .flex()
                .items_center()
                .child(rail),
        );
    } else {
        root = root.child(content);
    }

    root.into_any_element()
}

fn render_hero_wording(
    assets: &CachedStageThemeAssets,
    has_backdrop: bool,
    width: f32,
    height: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let max_w = (width * 0.44).clamp(240.0, 500.0);
    let max_h = (height * 0.22).clamp(72.0, 168.0);

    if let Some(hero) = assets.hero.clone() {
        return div()
            .w(px(max_w))
            .h(px(max_h))
            .flex()
            .items_center()
            .justify_center()
            .child(
                img(hero)
                    .max_w(px(max_w))
                    .max_h(px(max_h))
                    .object_fit(ObjectFit::Contain),
            );
    }

    let ink = if has_backdrop { hex(0xf2f4f8) } else { theme.fg0 };
    div()
        .font_family(fonts.display.clone())
        .text_size(px((width * 0.044).clamp(32.0, 54.0)))
        .font_weight(FontWeight::EXTRA_BOLD)
        .text_color(ink)
        .child(assets.tagline.clone())
}

fn render_vault_pull_pill(
    state: &AppState,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let active_count = state.projects.iter().filter(|p| !p.trashed).count();
    let label = match active_count {
        0 => "Your videos".to_string(),
        1 => "Your video".to_string(),
        n => format!("Your {n} videos"),
    };
    let cb = on_event.cloned();

    // Three fanned mini cinema frames hinting at the videos vault below
    let fanned_thumbs = div()
        .w(px(34.0))
        .h(px(18.0))
        .relative()
        .flex_shrink_0()
        .child(
            div()
                .absolute()
                .left(px(0.0))
                .top(px(3.0))
                .w(px(18.0))
                .h(px(12.0))
                .rounded(px(3.0))
                .bg(theme.metal_top)
                .border_1()
                .border_color(theme.glass_rim),
        )
        .child(
            div()
                .absolute()
                .left(px(7.0))
                .top(px(1.5))
                .w(px(18.0))
                .h(px(12.0))
                .rounded(px(3.0))
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.glass_rim),
        )
        .child(
            div()
                .absolute()
                .left(px(14.0))
                .top(px(3.0))
                .w(px(18.0))
                .h(px(12.0))
                .rounded(px(3.0))
                .bg(theme.sapphire_bottom)
                .border_1()
                .border_color(theme.sapphire_rim),
        );

    liquid_glass_pod(theme, 999.0)
        .id("home-vault-pull-pill")
        .h(px(36.0))
        .px(px(14.0))
        .gap(px(10.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.94))
        .active(|s| s.opacity(0.84))
        .on_click(move |_, _, _| {
            if let Some(handler) = &cb {
                handler(StageEvent::ToggleHomeVault);
            }
        })
        .child(fanned_thumbs)
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg0)
                .whitespace_nowrap()
                .child(label),
        )
        .child(chevron_up_mark(theme.fg1))
}

fn glass_shell(theme: &KinoTheme, strong: bool, radius: f32) -> Div {
    let effective_radius = if theme.reduce_transparency {
        Geometry::RADIUS_CHROME.max(12.0)
    } else {
        radius
    };

    div()
        .rounded(px(effective_radius))
        .bg(gpui::linear_gradient(
            180.0,
            gpui::linear_color_stop(
                if strong {
                    theme.glass_top
                } else {
                    theme.glass_top.opacity(0.92)
                },
                0.0,
            ),
            gpui::linear_color_stop(
                if strong {
                    theme.glass_bottom
                } else {
                    theme.glass_bottom.opacity(0.92)
                },
                1.0,
            ),
        ))
        .border_1()
        .border_color(theme.glass_rim)
        .shadow(glass_shadows(None, strong, theme))
}

/// Outer frosted glass rail containing all 5 starter chips with custom geometric icons.
fn render_starters_rail(
    state: &AppState,
    theme: &KinoTheme,
    compact: bool,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let mut rail = glass_shell(theme, false, 999.0)
        .px(px(6.0))
        .py(px(4.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(4.0));

    for (idx, label) in NEW_VIDEO_STARTERS.iter().enumerate() {
        let active = state.new_video_selected_starter == Some(idx);
        let cb = on_event.cloned();
        let chosen = (*label).to_string();
        let bg = if active {
            theme.dock_pill_active
        } else {
            hsla(0.0, 0.0, 0.0, 0.0)
        };
        let fg = if active { theme.dock_ink } else { theme.dock_ink_mid };
        let hover_bg = theme.dock_pill_hover;

        rail = rail.child(
            div()
                .id(ElementId::Name(SharedString::from(format!("nv-starter-{idx}"))))
                .h(px(if compact { 28.0 } else { 30.0 }))
                .px(px(if compact { 9.0 } else { 11.0 }))
                .rounded(px(999.0))
                .bg(bg)
                .text_color(fg)
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .whitespace_nowrap()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, _| {
                    if let Some(handler) = &cb {
                        handler(StageEvent::SelectStarter(chosen.clone()));
                    }
                })
                .child(starter_icon_mark(idx, fg))
                .child(*label),
        );
    }

    rail
}

fn render_whisper_side_rail(
    state: &AppState,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let mut rail = glass_shell(theme, false, 18.0)
        .p(px(8.0))
        .flex()
        .flex_col()
        .gap(px(4.0));

    for (idx, label) in NEW_VIDEO_STARTERS.iter().enumerate() {
        let active = state.new_video_selected_starter == Some(idx);
        let cb = on_event.cloned();
        let chosen = (*label).to_string();
        let bg = if active {
            theme.dock_pill_active
        } else {
            hsla(0.0, 0.0, 0.0, 0.0)
        };
        let fg = if active { theme.dock_ink } else { theme.dock_ink_mid };
        let hover_bg = theme.dock_pill_hover;

        rail = rail.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "nv-whisper-starter-{idx}"
                ))))
                .h(px(32.0))
                .px(px(11.0))
                .rounded(px(10.0))
                .bg(bg)
                .text_color(fg)
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .whitespace_nowrap()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, _| {
                    if let Some(handler) = &cb {
                        handler(StageEvent::SelectStarter(chosen.clone()));
                    }
                })
                .child(starter_icon_mark(idx, fg))
                .child(*label),
        );
    }

    rail
}

fn render_prompt_input_box(
    state: &AppState,
    placeholder: &str,
    min_h: f32,
    multiline: bool,
    theme: &KinoTheme,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
) -> Stateful<Div> {
    let focus_cb = on_focus_prompt.cloned();
    let content = if multiline {
        render_editable_multiline(
            &state.new_video_prompt,
            placeholder,
            prompt_focused,
            theme.dock_ink_muted,
            theme.dock_ink,
            theme,
        )
    } else {
        render_editable_line(
            &state.new_video_prompt,
            placeholder,
            prompt_focused,
            theme.dock_ink_muted,
            theme,
        )
    };

    div()
        .id("nv-prompt-input")
        .flex_1()
        .min_w(px(140.0))
        .min_h(px(min_h))
        .px(px(10.0))
        .py(px(if multiline { 10.0 } else { 6.0 }))
        .flex()
        .flex_row()
        .items_center()
        .cursor_text()
        .on_click(move |_, _, _| {
            if let Some(cb) = &focus_cb {
                cb();
            }
        })
        .child(content)
}

fn attach_button(
    compact: bool,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let hover_bg = theme.dock_pill_hover;
    let mut btn = div()
        .id("nv-attach")
        .h(px(34.0))
        .rounded(px(999.0))
        .bg(theme.dock_pill_bg)
        .border_1()
        .border_color(theme.glass_border)
        .text_color(theme.dock_ink)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, _, _| {
            if let Some(handler) = &cb {
                handler(StageEvent::AttachFile);
            }
        });

    if compact {
        btn = btn.w(px(34.0)).child("+");
    } else {
        btn = btn.px(px(12.0)).child("+ Attach");
    }
    btn
}

fn format_pill(
    state: &AppState,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let active = state.new_video_popover == NewVideoPopover::Format;
    let bg = if active {
        theme.dock_pill_active
    } else {
        theme.dock_pill_bg
    };
    let hover_bg = theme.dock_pill_hover;
    let label = format!("{} {}", state.new_video_aspect, state.new_video_resolution);

    div()
        .id("nv-format-pill")
        .h(px(32.0))
        .px(px(10.0))
        .rounded(px(10.0))
        .bg(bg)
        .border_1()
        .border_color(theme.glass_border)
        .text_color(theme.dock_ink)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, _, _| {
            if let Some(h) = &cb {
                h(StageEvent::ToggleNewVideoPopover(NewVideoPopover::Format));
            }
        })
        .child(aspect_icon_mark(&state.new_video_aspect, theme.dock_ink_mid))
        .child(label)
        .child(chevron_down_mark(theme.dock_ink_muted))
}

fn fps_pill(
    state: &AppState,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let active = state.new_video_popover == NewVideoPopover::Fps;
    let bg = if active {
        theme.dock_pill_active
    } else {
        theme.dock_pill_bg
    };
    let hover_bg = theme.dock_pill_hover;

    div()
        .id("nv-fps-pill")
        .h(px(32.0))
        .px(px(10.0))
        .rounded(px(10.0))
        .bg(bg)
        .border_1()
        .border_color(theme.glass_border)
        .text_color(theme.dock_ink)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, _, _| {
            if let Some(h) = &cb {
                h(StageEvent::ToggleNewVideoPopover(NewVideoPopover::Fps));
            }
        })
        .child(format!("{} fps", state.new_video_fps))
        .child(chevron_down_mark(theme.dock_ink_muted))
}

fn agent_pill(
    state: &AppState,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let active = state.new_video_popover == NewVideoPopover::Agent;
    let bg = if active {
        theme.dock_pill_active
    } else {
        theme.dock_pill_bg
    };
    let hover_bg = theme.dock_pill_hover;
    let agent_name = if state.settings.selected_agent_app.eq_ignore_ascii_case("auto") {
        "Claude Code".to_string()
    } else {
        state.settings.selected_agent_app.clone()
    };

    div()
        .id("nv-agent-pill")
        .h(px(32.0))
        .px(px(10.0))
        .rounded(px(10.0))
        .bg(bg)
        .border_1()
        .border_color(theme.glass_border)
        .text_color(theme.dock_ink)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, _, _| {
            if let Some(h) = &cb {
                h(StageEvent::ToggleNewVideoPopover(NewVideoPopover::Agent));
            }
        })
        .child(agent_signal_mark(theme.ok))
        .child(agent_name)
        .child(chevron_down_mark(theme.dock_ink_muted))
}

fn dock_cta_button(
    state: &AppState,
    cta_label: &str,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let enabled = !state.new_video_prompt.trim().is_empty() || !state.new_video_attachments.is_empty();
    optical_cta_button(
        "nv-submit",
        cta_label.to_string(),
        state.settings.dock_layout,
        enabled,
        theme,
    )
    .on_click(move |_, _, _| {
        if let Some(handler) = &cb {
            handler(StageEvent::SubmitNewVideo);
        }
    })
}

fn attachments_row(
    state: &AppState,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Option<Div> {
    if state.new_video_attachments.is_empty() {
        return None;
    }
    let mut row = div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0));

    for (idx, name) in state.new_video_attachments.iter().enumerate() {
        let cb = on_event.cloned();
        let hover_bg = theme.dock_pill_hover;
        row = row.child(
            div()
                .id(ElementId::Name(SharedString::from(format!("nv-att-{idx}"))))
                .h(px(26.0))
                .px(px(10.0))
                .rounded(px(999.0))
                .bg(theme.dock_pill_bg)
                .border_1()
                .border_color(theme.glass_border)
                .text_color(theme.dock_ink)
                .text_size(px(11.5))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, _| {
                    if let Some(h) = &cb {
                        h(StageEvent::RemoveAttachment(idx));
                    }
                })
                .child(name.clone())
                .child(div().text_color(theme.dock_ink_muted).child("×")),
        );
    }
    Some(row)
}

fn render_active_popover(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Option<Div> {
    match state.new_video_popover {
        NewVideoPopover::None => None,
        NewVideoPopover::Format => {
            let aspects = ["16:9", "9:16", "1:1", "4:5"];
            let resolutions = ["720p", "1080p", "4K"];

            let mut aspect_row = div().flex().flex_row().gap(px(6.0));
            for asp in aspects {
                let active = state.new_video_aspect == asp;
                let cb = on_event.cloned();
                let val = asp.to_string();
                let bg = if active {
                    theme.dock_pill_active
                } else {
                    theme.dock_pill_bg
                };
                let hover_bg = theme.dock_pill_hover;
                aspect_row = aspect_row.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("nv-asp-{asp}"))))
                        .h(px(30.0))
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(bg)
                        .border_1()
                        .border_color(theme.glass_border)
                        .text_color(theme.dock_ink)
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, _| {
                            if let Some(h) = &cb {
                                h(StageEvent::SelectAspect(val.clone()));
                            }
                        })
                        .child(aspect_icon_mark(asp, theme.dock_ink_mid))
                        .child(asp),
                );
            }

            let mut res_row = div().flex().flex_row().gap(px(6.0));
            for res in resolutions {
                let active = state.new_video_resolution.eq_ignore_ascii_case(res);
                let cb = on_event.cloned();
                let val = res.to_string();
                let bg = if active {
                    theme.dock_pill_active
                } else {
                    theme.dock_pill_bg
                };
                let hover_bg = theme.dock_pill_hover;
                res_row = res_row.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("nv-res-{res}"))))
                        .h(px(30.0))
                        .px(px(12.0))
                        .rounded(px(8.0))
                        .bg(bg)
                        .border_1()
                        .border_color(theme.glass_border)
                        .text_color(theme.dock_ink)
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, _| {
                            if let Some(h) = &cb {
                                h(StageEvent::SelectResolution(val.clone()));
                            }
                        })
                        .child(res),
                );
            }

            Some(
                glass_shell(theme, true, 16.0)
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.dock_ink)
                                    .child("Frame size"),
                            )
                            .child(
                                div()
                                    .font_family(fonts.mono.clone())
                                    .text_size(px(11.0))
                                    .text_color(theme.dock_ink_muted)
                                    .child(format!(
                                        "{} {}",
                                        state.new_video_aspect, state.new_video_resolution
                                    )),
                            ),
                    )
                    .child(aspect_row)
                    .child(res_row),
            )
        }
        NewVideoPopover::Fps => {
            let rates: [u32; 5] = [24, 25, 30, 50, 60];
            let mut row = div().flex().flex_row().gap(px(6.0));
            for fps in rates {
                let active = state.new_video_fps == fps;
                let cb = on_event.cloned();
                let bg = if active {
                    theme.dock_pill_active
                } else {
                    theme.dock_pill_bg
                };
                let hover_bg = theme.dock_pill_hover;
                row = row.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("nv-fps-{fps}"))))
                        .h(px(30.0))
                        .px(px(12.0))
                        .rounded(px(8.0))
                        .bg(bg)
                        .border_1()
                        .border_color(theme.glass_border)
                        .text_color(theme.dock_ink)
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, _| {
                            if let Some(h) = &cb {
                                h(StageEvent::SelectFps(fps));
                            }
                        })
                        .child(format!("{fps} fps")),
                );
            }
            Some(glass_shell(theme, true, 16.0).p(px(10.0)).child(row))
        }
        NewVideoPopover::Agent => {
            let apps = ["Auto", "Claude Code", "Codex", "Antigravity"];
            let mut list = div().flex().flex_col().gap(px(4.0)).w(px(230.0));
            for app in apps {
                let active = state.settings.selected_agent_app.eq_ignore_ascii_case(app);
                let cb = on_event.cloned();
                let val = app.to_string();
                let bg = if active {
                    theme.dock_pill_active
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                };
                let hover_bg = theme.dock_pill_hover;
                list = list.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("nv-ag-{app}"))))
                        .h(px(32.0))
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(bg)
                        .text_color(theme.dock_ink)
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, _| {
                            if let Some(h) = &cb {
                                h(StageEvent::SelectNewVideoAgent(val.clone()));
                            }
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(agent_signal_mark(theme.ok))
                                .child(app),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.dock_ink_muted)
                                .child(if active { "Active" } else { "" }),
                        ),
                );
            }

            let cb_mcp = on_event.cloned();
            let hover_bg = theme.dock_pill_hover;
            list = list.child(
                div()
                    .id("nv-ag-mcp")
                    .mt(px(4.0))
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(theme.dock_pill_bg)
                    .text_color(theme.dock_ink_mid)
                    .text_size(px(11.5))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb_mcp {
                            h(StageEvent::OpenMcpSettings);
                        }
                    })
                    .child("Connect external agent (MCP)"),
            );

            Some(glass_shell(theme, true, 16.0).p(px(8.0)).child(list))
        }
    }
}

/// Style 1 (`tahoe-glass`): Floating frosted starter rail above one sleek pill dock.
#[allow(clippy::too_many_arguments)]
fn render_dock_tahoe_glass(
    state: &AppState,
    placeholder: &str,
    cta_label: &str,
    avail_w: f32,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dock_w = avail_w.min(860.0);
    let mut dock = glass_shell(theme, true, 26.0)
        .w(px(dock_w))
        .px(px(10.0))
        .py(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(files) = attachments_row(state, theme, on_event) {
        dock = dock.child(files);
    }

    let row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(attach_button(true, theme, on_event))
        .child(render_prompt_input_box(
            state,
            placeholder,
            34.0,
            false,
            theme,
            prompt_focused,
            on_focus_prompt,
        ))
        .child(format_pill(state, theme, on_event))
        .child(fps_pill(state, theme, on_event))
        .child(agent_pill(state, theme, on_event))
        .child(dock_cta_button(state, cta_label, theme, on_event));

    dock = dock.child(row);

    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .child(render_starters_rail(state, theme, false, on_event))
        .child(dock)
}

/// Style 2 (`split-islands`): Two twin frosted islands (prompt left, controls + mercury slit CTA right).
#[allow(clippy::too_many_arguments)]
fn render_dock_split_islands(
    state: &AppState,
    placeholder: &str,
    cta_label: &str,
    avail_w: f32,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let total_w = avail_w.min(920.0);
    let stacked = total_w < 700.0;

    let mut left_island = glass_shell(theme, true, 24.0)
        .flex_1()
        .min_w(px(260.0))
        .px(px(12.0))
        .py(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0));
    if let Some(files) = attachments_row(state, theme, on_event) {
        left_island = left_island.child(files);
    }
    left_island = left_island.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(attach_button(true, theme, on_event))
            .child(render_prompt_input_box(
                state,
                placeholder,
                36.0,
                false,
                theme,
                prompt_focused,
                on_focus_prompt,
            )),
    );

    let right_island = glass_shell(theme, true, 24.0)
        .px(px(10.0))
        .py(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(7.0))
        .child(format_pill(state, theme, on_event))
        .child(fps_pill(state, theme, on_event))
        .child(agent_pill(state, theme, on_event))
        .child(dock_cta_button(state, cta_label, theme, on_event));

    let islands = if stacked {
        div()
            .w(px(total_w))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(left_island)
            .child(right_island)
    } else {
        div()
            .w(px(total_w))
            .flex()
            .flex_row()
            .items_stretch()
            .gap(px(12.0))
            .child(left_island)
            .child(right_island)
    };

    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .child(render_starters_rail(state, theme, false, on_event))
        .child(islands)
}

/// Style 3 (`two-tier-console`): Sleek prompt bar stacked over a calm lower shelf (controls top, starters below).
#[allow(clippy::too_many_arguments)]
fn render_dock_two_tier_console(
    state: &AppState,
    placeholder: &str,
    cta_label: &str,
    avail_w: f32,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dock_w = avail_w.min(860.0);

    let mut top_bar = glass_shell(theme, true, 20.0)
        .w(px(dock_w))
        .px(px(12.0))
        .py(px(8.0))
        .flex()
        .flex_col()
        .gap(px(6.0));
    if let Some(files) = attachments_row(state, theme, on_event) {
        top_bar = top_bar.child(files);
    }
    top_bar = top_bar.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(render_prompt_input_box(
                state,
                placeholder,
                36.0,
                false,
                theme,
                prompt_focused,
                on_focus_prompt,
            ))
            .child(dock_cta_button(state, cta_label, theme, on_event)),
    );

    let lower_shelf = glass_shell(theme, false, 18.0)
        .w(px(dock_w))
        .px(px(10.0))
        .py(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(attach_button(false, theme, on_event))
                .child(format_pill(state, theme, on_event))
                .child(fps_pill(state, theme, on_event))
                .child(agent_pill(state, theme, on_event)),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .children(NEW_VIDEO_STARTERS.iter().enumerate().map(|(idx, label)| {
                    let active = state.new_video_selected_starter == Some(idx);
                    let cb = on_event.cloned();
                    let chosen = (*label).to_string();
                    let bg = if active {
                        theme.dock_pill_active
                    } else {
                        theme.dock_pill_bg
                    };
                    let fg = if active { theme.dock_ink } else { theme.dock_ink_mid };
                    let hover_bg = theme.dock_pill_hover;
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "nv-tier-starter-{idx}"
                        ))))
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(999.0))
                        .bg(bg)
                        .text_color(fg)
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, _| {
                            if let Some(h) = &cb {
                                h(StageEvent::SelectStarter(chosen.clone()));
                            }
                        })
                        .child(starter_icon_mark(idx, fg))
                        .child(*label)
                })),
        );

    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .child(top_bar)
        .child(lower_shelf)
}

/// Style 4 (`sculpted-cradle`): Taller multi-line glass tray with zero hairline dividers,
/// all 5 starters floating cleanly above, and machined obsidian `⌘↩` CTA.
#[allow(clippy::too_many_arguments)]
fn render_dock_sculpted_cradle(
    state: &AppState,
    placeholder: &str,
    cta_label: &str,
    avail_w: f32,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dock_w = avail_w.min(760.0);
    let mut cradle = glass_shell(theme, true, 26.0)
        .w(px(dock_w))
        .px(px(14.0))
        .py(px(12.0))
        .flex()
        .flex_col()
        .gap(px(12.0));

    if let Some(files) = attachments_row(state, theme, on_event) {
        cradle = cradle.child(files);
    }

    cradle = cradle
        .child(render_prompt_input_box(
            state,
            placeholder,
            56.0,
            true,
            theme,
            prompt_focused,
            on_focus_prompt,
        ))
        .child(
            div()
                .w_full()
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
                        .gap(px(7.0))
                        .child(attach_button(false, theme, on_event))
                        .child(format_pill(state, theme, on_event))
                        .child(fps_pill(state, theme, on_event))
                        .child(agent_pill(state, theme, on_event)),
                )
                .child(dock_cta_button(state, cta_label, theme, on_event)),
        );

    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .child(render_starters_rail(state, theme, false, on_event))
        .child(cradle)
}

/// Style 5 (`whisper-rail`): Slim centered glass bar with starters floating on the right rail.
#[allow(clippy::too_many_arguments)]
fn render_dock_whisper_rail(
    state: &AppState,
    placeholder: &str,
    cta_label: &str,
    avail_w: f32,
    window_w: f32,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dock_w = avail_w.min(820.0);
    let mut bar = glass_shell(theme, true, 22.0)
        .w(px(dock_w))
        .px(px(10.0))
        .py(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(files) = attachments_row(state, theme, on_event) {
        bar = bar.child(files);
    }

    bar = bar.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(attach_button(true, theme, on_event))
            .child(render_prompt_input_box(
                state,
                placeholder,
                34.0,
                false,
                theme,
                prompt_focused,
                on_focus_prompt,
            ))
            .child(format_pill(state, theme, on_event))
            .child(fps_pill(state, theme, on_event))
            .child(agent_pill(state, theme, on_event))
            .child(dock_cta_button(state, cta_label, theme, on_event)),
    );

    if window_w < 980.0 {
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .child(render_starters_rail(state, theme, true, on_event))
            .child(bar)
    } else {
        div().w_full().flex().justify_center().child(bar)
    }
}
