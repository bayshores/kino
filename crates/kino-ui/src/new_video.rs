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
    AnyElement, Div, ElementId, FontWeight, Hsla, Image, ImageFormat, MouseButton, ObjectFit,
    RenderImage, SharedString, Stateful, SvgRenderer, div, img, linear_color_stop,
    linear_gradient, prelude::*, px,
};
use kino_schema::strip_banned_cta_glyphs;
use serde::Deserialize;

use crate::components::{
    CrystalTone, OpticalMaterial, agent_signal_mark, aspect_icon_mark, chevron_down_mark,
    chevron_up_mark, optical_cta_button, optical_surface_backdrop, starter_icon_mark,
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
        "Screen recording" => {
            "Clean product walkthrough from a screen recording with tight zooms and callouts"
        }
        "Subject cut-out" => "Cut out the foreground subject and layer bold kinetic type behind it",
        "Vector motion" | "Animated vector" => {
            "Crisp animated vector sequence with spring-driven motion and clean timing"
        }
        _ => "Crisp motion design sequence with intentional pacing and clear typography",
    }
}

const MAX_CACHED_STAGE_THEMES: usize = 24;
/// Unified height for every control inside a Home dock row (matches `BTN_PRIMARY_H = 36px`).
const DOCK_CTRL_H: f32 = Geometry::BTN_PRIMARY_H;

/// Adaptive ink & pill palette for Home floating surfaces:
/// Over dark Blender stage footage (`over_stage = true`), surfaces stay smoked translucent
/// crystal with crisp luminous ink in both Dark and Light modes (never opaque white bricks).
/// In Plain mode (`over_stage = false`), surfaces use standard Light/Dark theme tokens.
#[derive(Clone, Copy)]
struct DockPalette {
    over_stage: bool,
    ink: Hsla,
    ink_mid: Hsla,
    ink_muted: Hsla,
    pill_bg: Hsla,
    pill_hover: Hsla,
    pill_border: Hsla,
}

impl DockPalette {
    fn for_stage(over_stage: bool, theme: &KinoTheme) -> Self {
        if over_stage {
            Self {
                over_stage: true,
                ink: hex(0xf3f5f9),
                ink_mid: hexa(0xeef2f8d4),
                ink_muted: hexa(0xd6deeb99),
                pill_bg: hexa(0xffffff12),
                pill_hover: hexa(0xffffff22),
                pill_border: hexa(0xffffff26),
            }
        } else {
            Self {
                over_stage: false,
                ink: theme.dock_ink,
                ink_mid: theme.dock_ink_mid,
                ink_muted: theme.dock_ink_muted,
                pill_bg: theme.dock_pill_bg,
                pill_hover: theme.dock_pill_hover,
                pill_border: theme.glass_border,
            }
        }
    }
}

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
/// full-bleed backdrop, Tahoe glass docks, floating Format/FPS/Agent popovers, and optical CTAs.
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
    render_new_video_with_motion(
        state,
        theme,
        fonts,
        width,
        height,
        ambient_surface,
        prompt_focused,
        1.0,
        on_focus_prompt,
        on_event,
    )
}

/// Full interactive `New Video` renderer with animated `popover_t` (`0.0..=1.0`) for smooth
/// floating popover reveal/dismissal without shifting the hero or dock.
#[allow(clippy::too_many_arguments)]
pub fn render_new_video_with_motion(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    height: f32,
    ambient_surface: Option<AnyElement>,
    prompt_focused: bool,
    popover_t: f32,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    let is_plain = state.settings.stage_mode == StageBackgroundMode::Plain;
    let allow_motion = !is_plain
        && !state.settings.reduce_motion
        && state.settings.stage_motion == StageMotionMode::Ambient;
    let assets = load_stage_theme_assets_by_id(&state.settings.stage_theme_id);
    let has_backdrop =
        !is_plain && (assets.poster.is_some() || (allow_motion && ambient_surface.is_some()));
    let palette = DockPalette::for_stage(has_backdrop, theme);

    let pad_x = if width < 680.0 { 16.0 } else { 32.0 };
    let pad_top = Geometry::TOPBAR_H + 16.0;
    let pad_bottom = if height < 520.0 { 16.0 } else { 26.0 };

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

    // Backdrop layer 1: static `poster.webp` sits underneath so there is zero blank flash
    // before the live video surface decodes its first frame.
    if !is_plain
        && let Some(poster) = assets.poster.clone()
    {
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .child(img(poster).size_full().object_fit(ObjectFit::Cover)),
        );
    }

    // Backdrop layer 2: live ambient Blender loop when motion is enabled.
    if allow_motion
        && let Some(surface_el) = ambient_surface
    {
        root = root.child(div().absolute().inset_0().overflow_hidden().child(surface_el));
    }

    // Dark layer scrim (0..=70% user-controlled in Settings -> Appearance) plus smooth vertical
    // linear-gradient edge fades to alpha 0.0 (zero visible horizontal seam lines).
    if has_backdrop {
        if state.settings.scrim_pct > 0 {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(theme.scrim_color(state.settings.scrim_pct)),
            );
        }
        root = root
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(160.0))
                    .bg(linear_gradient(
                        180.0,
                        linear_color_stop(hexa(0x05070c66), 0.0),
                        linear_color_stop(hexa(0x05070c00), 1.0),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(240.0))
                    .bg(linear_gradient(
                        180.0,
                        linear_color_stop(hexa(0x04060a00), 0.0),
                        linear_color_stop(hexa(0x04060acc), 1.0),
                    )),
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
            palette,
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
            palette,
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
            palette,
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
            palette,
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
            palette,
            theme,
            fonts,
            prompt_focused,
            on_focus_prompt,
            on_event,
        ),
    };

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
        let chip_mat = OpticalMaterial::LiquidGlass {
            sheet: false,
            over_stage: has_backdrop,
        };
        content = content.child(
            div()
                .id("nv-unlock-banner")
                .relative()
                .h(px(32.0))
                .px(px(14.0))
                .rounded(px(999.0))
                .flex()
                .items_center()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.ink)
                .cursor_pointer()
                .on_click(move |_, _, _| {
                    if let Some(h) = &cb {
                        h(StageEvent::DismissUnlockBanner);
                    }
                })
                .child(optical_surface_backdrop(chip_mat, 999.0, theme))
                .child(banner.clone()),
        );
    }

    // Center / left-aligned hero band (never shifts when a dock popover opens)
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

    // Bottom dock stack + Pull-Up Videos Vault pill (H2-v2).
    // Popover is rendered in its own floating overlay layer below so this stack never jumps.
    let mut bottom_stack = div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(14.0))
        .child(dock_el);
    if !state.home_vault_open {
        bottom_stack = bottom_stack.child(render_vault_pull_pill(state, palette, theme, on_event));
    }
    content = content.child(bottom_stack);

    // WhisperRail right-side floating mode stack when window is wide enough
    if state.settings.dock_layout == DockLayout::WhisperRail && width >= 980.0 {
        let rail = render_whisper_side_rail(state, palette, theme, on_event);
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

    // Floating anchored Liquid Glass popover (Format / FPS / Agent) with click-outside backdrop
    // dismissal and smooth reveal, rendered above content so hero & dock never shift.
    if let Some(popover_layer) = render_floating_popover_layer(
        state,
        width,
        pad_bottom,
        popover_t,
        palette,
        theme,
        fonts,
        on_event,
    ) {
        root = root.child(popover_layer);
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

/// Sculpted Pen `H2-v2` Pull-Up Vault Pill (`h=48px, r=999px, px=18px, gap=12px`) with
/// 3 overlapping stepped mini-frames, bold video count, and crisp stacked chevron.
fn render_vault_pull_pill(
    state: &AppState,
    palette: DockPalette,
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
    let mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: palette.over_stage,
    };

    let (back_fill, mid_fill, front_top, front_bot) = if palette.over_stage {
        (
            hexa(0x131926e0),
            hexa(0x1b2436eb),
            theme.auro_sapphire_top,
            theme.auro_sapphire_bottom,
        )
    } else {
        (
            theme.metal_bottom,
            theme.metal_top,
            theme.auro_sapphire_top,
            theme.auro_sapphire_bottom,
        )
    };
    let (rim_back, rim_mid, rim_front) = if palette.over_stage {
        (hexa(0xffffff55), hexa(0xffffff77), hexa(0xffffffaa))
    } else {
        (
            theme.glass_rim.opacity(0.65),
            theme.glass_rim.opacity(0.85),
            theme.auro_sapphire_rim,
        )
    };

    // Three overlapping stepped mini cinema frames (30x19 -> 32x21 -> 34x23, r=6)
    let stepped_frames = div()
        .w(px(54.0))
        .h(px(26.0))
        .relative()
        .flex_shrink_0()
        .child(
            div()
                .absolute()
                .left(px(0.0))
                .top(px(5.0))
                .w(px(30.0))
                .h(px(19.0))
                .rounded(px(6.0))
                .bg(back_fill)
                .border_1()
                .border_color(rim_back),
        )
        .child(
            div()
                .absolute()
                .left(px(10.0))
                .top(px(3.0))
                .w(px(32.0))
                .h(px(21.0))
                .rounded(px(6.0))
                .bg(mid_fill)
                .border_1()
                .border_color(rim_mid),
        )
        .child(
            div()
                .absolute()
                .left(px(20.0))
                .top(px(1.5))
                .w(px(34.0))
                .h(px(23.0))
                .rounded(px(6.0))
                .bg(linear_gradient(
                    160.0,
                    linear_color_stop(front_top, 0.0),
                    linear_color_stop(front_bot, 1.0),
                ))
                .border_1()
                .border_color(rim_front),
        );

    let stacked_chevron = div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(chevron_up_mark(palette.ink_mid))
        .child(div().mt(px(-2.0)).child(chevron_up_mark(palette.ink_muted)));

    div()
        .id("home-vault-pull-pill")
        .relative()
        .h(px(48.0))
        .px(px(18.0))
        .rounded(px(999.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.95))
        .active(|s| s.opacity(0.84))
        .on_click(move |_, _, _| {
            if let Some(handler) = &cb {
                handler(StageEvent::ToggleHomeVault);
            }
        })
        .child(optical_surface_backdrop(mat, 999.0, theme))
        .child(stepped_frames)
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.ink)
                .whitespace_nowrap()
                .child(label),
        )
        .child(stacked_chevron)
}

/// Optical Tahoe Liquid Glass surface shell for Home composer docks and popovers.
/// Uses `over_stage` smoked crystal over dark stage footage in BOTH Dark and Light modes.
fn glass_shell(theme: &KinoTheme, sheet: bool, over_stage: bool, radius: f32) -> Div {
    let effective_radius = if theme.reduce_transparency {
        Geometry::RADIUS_CHROME.max(12.0)
    } else {
        radius
    };
    let mat = OpticalMaterial::LiquidGlass { sheet, over_stage };

    div()
        .relative()
        .rounded(px(effective_radius))
        .child(optical_surface_backdrop(mat, effective_radius, theme))
}

/// Individual floating `LiquidGlass` capability/starter pills (`h=34px, r=999px, px=15px, gap=10px`).
/// Selected starter lights up with `AuroFlow(Sapphire)` and crisp white bold text.
fn render_starters_rail(
    state: &AppState,
    palette: DockPalette,
    theme: &KinoTheme,
    compact: bool,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let mut rail = div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(if compact { 7.0 } else { 10.0 }));

    for (idx, label) in NEW_VIDEO_STARTERS.iter().enumerate() {
        let active = state.new_video_selected_starter == Some(idx);
        let cb = on_event.cloned();
        let chosen = (*label).to_string();
        let mat = if active {
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire)
        } else {
            OpticalMaterial::LiquidGlass {
                sheet: false,
                over_stage: palette.over_stage,
            }
        };
        let fg = if active {
            theme.sapphire_ink
        } else {
            palette.ink
        };

        rail = rail.child(
            div()
                .id(ElementId::Name(SharedString::from(format!("nv-starter-{idx}"))))
                .relative()
                .h(px(if compact { 32.0 } else { 34.0 }))
                .px(px(if compact { 12.0 } else { 15.0 }))
                .rounded(px(999.0))
                .text_color(fg)
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(if active {
                    FontWeight::BOLD
                } else {
                    FontWeight::MEDIUM
                })
                .whitespace_nowrap()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .cursor_pointer()
                .hover(|s| s.opacity(0.92))
                .active(|s| s.opacity(0.82))
                .on_click(move |_, _, _| {
                    if let Some(handler) = &cb {
                        handler(StageEvent::SelectStarter(chosen.clone()));
                    }
                })
                .child(optical_surface_backdrop(mat, 999.0, theme))
                .child(starter_icon_mark(idx, fg))
                .child(*label),
        );
    }

    rail
}

fn render_whisper_side_rail(
    state: &AppState,
    palette: DockPalette,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let mut rail = glass_shell(theme, false, palette.over_stage, 20.0)
        .p(px(8.0))
        .flex()
        .flex_col()
        .gap(px(4.0));

    for (idx, label) in NEW_VIDEO_STARTERS.iter().enumerate() {
        let active = state.new_video_selected_starter == Some(idx);
        let cb = on_event.cloned();
        let chosen = (*label).to_string();
        let fg = if active {
            theme.sapphire_ink
        } else {
            palette.ink_mid
        };
        let hover_bg = palette.pill_hover;

        let mut item = div()
            .id(ElementId::Name(SharedString::from(format!(
                "nv-whisper-starter-{idx}"
            ))))
            .relative()
            .h(px(34.0))
            .px(px(12.0))
            .rounded(px(12.0))
            .text_color(fg)
            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
            .font_weight(if active {
                FontWeight::BOLD
            } else {
                FontWeight::MEDIUM
            })
            .whitespace_nowrap()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .cursor_pointer()
            .on_click(move |_, _, _| {
                if let Some(handler) = &cb {
                    handler(StageEvent::SelectStarter(chosen.clone()));
                }
            });

        if active {
            item = item.child(optical_surface_backdrop(
                OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                12.0,
                theme,
            ));
        } else {
            item = item.hover(move |s| s.bg(hover_bg));
        }

        rail = rail.child(item.child(starter_icon_mark(idx, fg)).child(*label));
    }

    rail
}

#[allow(clippy::too_many_arguments)]
fn render_prompt_input_box(
    state: &AppState,
    placeholder: &str,
    min_h: f32,
    multiline: bool,
    palette: DockPalette,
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
            palette.ink_muted,
            palette.ink,
            theme,
        )
    } else {
        render_editable_line(
            &state.new_video_prompt,
            placeholder,
            prompt_focused,
            palette.ink_muted,
            theme,
        )
    };

    div()
        .id("nv-prompt-input")
        .flex_1()
        .min_w(px(150.0))
        .min_h(px(min_h))
        .px(px(10.0))
        .py(px(if multiline { 10.0 } else { 6.0 }))
        .text_color(palette.ink)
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

fn dock_control_radius(layout: DockLayout) -> f32 {
    match layout {
        DockLayout::TwoTierConsole | DockLayout::SculptedCradle => 12.0,
        DockLayout::TahoeGlass | DockLayout::SplitIslands | DockLayout::WhisperRail => 999.0,
    }
}

fn attach_button(
    compact: bool,
    radius: f32,
    palette: DockPalette,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let hover_bg = palette.pill_hover;
    let mut btn = div()
        .id("nv-attach")
        .h(px(DOCK_CTRL_H))
        .rounded(px(radius))
        .bg(palette.pill_bg)
        .border_1()
        .border_color(palette.pill_border)
        .text_color(palette.ink)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, _, _| {
            if let Some(handler) = &cb {
                handler(StageEvent::AttachFile);
            }
        });

    if compact {
        btn = btn.w(px(DOCK_CTRL_H)).text_size(px(16.0)).child("+");
    } else {
        btn = btn.px(px(12.0)).child("+ Attach");
    }
    btn
}

fn format_pill(
    state: &AppState,
    radius: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let active = state.new_video_popover == NewVideoPopover::Format;
    let hover_bg = palette.pill_hover;
    let label = format!("{} {}", state.new_video_aspect, state.new_video_resolution);
    let fg = if active { theme.sapphire_ink } else { palette.ink };
    let icon_fg = if active {
        theme.sapphire_ink
    } else {
        palette.ink_mid
    };
    let chevron_fg = if active {
        theme.sapphire_ink.opacity(0.85)
    } else {
        palette.ink_muted
    };

    let mut pill = div()
        .id("nv-format-pill")
        .relative()
        .h(px(DOCK_CTRL_H))
        .px(px(11.0))
        .rounded(px(radius))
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
        .flex_shrink_0()
        .cursor_pointer()
        .on_click(move |_, _, _| {
            if let Some(h) = &cb {
                h(StageEvent::ToggleNewVideoPopover(NewVideoPopover::Format));
            }
        });

    if active {
        pill = pill.child(optical_surface_backdrop(
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
            radius,
            theme,
        ));
    } else {
        pill = pill
            .bg(palette.pill_bg)
            .border_1()
            .border_color(palette.pill_border)
            .hover(move |s| s.bg(hover_bg));
    }

    pill.child(aspect_icon_mark(&state.new_video_aspect, icon_fg))
        .child(label)
        .child(chevron_down_mark(chevron_fg))
}

fn fps_pill(
    state: &AppState,
    radius: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let active = state.new_video_popover == NewVideoPopover::Fps;
    let hover_bg = palette.pill_hover;
    let fg = if active { theme.sapphire_ink } else { palette.ink };
    let chevron_fg = if active {
        theme.sapphire_ink.opacity(0.85)
    } else {
        palette.ink_muted
    };

    let mut pill = div()
        .id("nv-fps-pill")
        .relative()
        .h(px(DOCK_CTRL_H))
        .px(px(11.0))
        .rounded(px(radius))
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
        .gap(px(5.0))
        .flex_shrink_0()
        .cursor_pointer()
        .on_click(move |_, _, _| {
            if let Some(h) = &cb {
                h(StageEvent::ToggleNewVideoPopover(NewVideoPopover::Fps));
            }
        });

    if active {
        pill = pill.child(optical_surface_backdrop(
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
            radius,
            theme,
        ));
    } else {
        pill = pill
            .bg(palette.pill_bg)
            .border_1()
            .border_color(palette.pill_border)
            .hover(move |s| s.bg(hover_bg));
    }

    pill.child(format!("{} fps", state.new_video_fps))
        .child(chevron_down_mark(chevron_fg))
}

fn agent_pill(
    state: &AppState,
    radius: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let active = state.new_video_popover == NewVideoPopover::Agent;
    let hover_bg = palette.pill_hover;
    let agent_name = if state.settings.selected_agent_app.eq_ignore_ascii_case("auto") {
        "Claude Code".to_string()
    } else {
        state.settings.selected_agent_app.clone()
    };
    let fg = if active { theme.sapphire_ink } else { palette.ink };
    let chevron_fg = if active {
        theme.sapphire_ink.opacity(0.85)
    } else {
        palette.ink_muted
    };

    let mut pill = div()
        .id("nv-agent-pill")
        .relative()
        .h(px(DOCK_CTRL_H))
        .px(px(11.0))
        .rounded(px(radius))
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
        .flex_shrink_0()
        .cursor_pointer()
        .on_click(move |_, _, _| {
            if let Some(h) = &cb {
                h(StageEvent::ToggleNewVideoPopover(NewVideoPopover::Agent));
            }
        });

    if active {
        pill = pill.child(optical_surface_backdrop(
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
            radius,
            theme,
        ));
    } else {
        pill = pill
            .bg(palette.pill_bg)
            .border_1()
            .border_color(palette.pill_border)
            .hover(move |s| s.bg(hover_bg));
    }

    pill.child(agent_signal_mark(if active {
        theme.sapphire_ink
    } else {
        theme.ok
    }))
    .child(agent_name)
    .child(chevron_down_mark(chevron_fg))
}

fn dock_cta_button(
    state: &AppState,
    cta_label: &str,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let enabled =
        !state.new_video_prompt.trim().is_empty() || !state.new_video_attachments.is_empty();
    optical_cta_button(
        "nv-submit",
        cta_label.to_string(),
        state.settings.dock_layout,
        enabled,
        theme,
    )
    .on_click(move |_, _, _| {
        // Guard blank submissions directly at click time so empty prompts never launch a project.
        if enabled
            && let Some(handler) = &cb
        {
            handler(StageEvent::SubmitNewVideo);
        }
    })
}

fn attachments_row(
    state: &AppState,
    palette: DockPalette,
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
        let hover_bg = palette.pill_hover;
        row = row.child(
            div()
                .id(ElementId::Name(SharedString::from(format!("nv-att-{idx}"))))
                .h(px(28.0))
                .px(px(10.0))
                .rounded(px(999.0))
                .bg(palette.pill_bg)
                .border_1()
                .border_color(palette.pill_border)
                .text_color(palette.ink)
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
                .child(div().text_color(palette.ink_muted).child("×")),
        );
    }
    Some(row)
}

/// Renders the floating anchored Liquid Glass popover (`Format` / `FPS` / `Agent`) inside an
/// `.absolute().inset_0()` layer with full click-outside dismissal so opening a popover never
/// shifts the hero or dock inline.
#[allow(clippy::too_many_arguments)]
fn render_floating_popover_layer(
    state: &AppState,
    window_w: f32,
    pad_bottom: f32,
    popover_t: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Option<Stateful<Div>> {
    if state.new_video_popover == NewVideoPopover::None {
        return None;
    }

    let t = popover_t.clamp(0.0, 1.0);
    let rise_px = (1.0 - t) * 10.0;
    let sheet_el = render_active_popover(state, palette, theme, fonts, on_event)?;

    // Anchor cleanly above the active dock + vault pull pill without overlapping dock pills.
    let vault_offset = if state.home_vault_open { 0.0 } else { 62.0 };
    let dock_h = match state.settings.dock_layout {
        DockLayout::SculptedCradle => 144.0,
        DockLayout::TwoTierConsole => 160.0,
        DockLayout::TahoeGlass | DockLayout::SplitIslands | DockLayout::WhisperRail => 66.0,
    };
    let anchor_bottom = pad_bottom + vault_offset + dock_h + 14.0;
    let max_pop_w = (window_w - 32.0).max(240.0);
    let cb_dismiss = on_event.cloned();

    Some(
        div()
            .id("nv-popover-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                if let Some(handler) = &cb_dismiss {
                    handler(StageEvent::ToggleNewVideoPopover(NewVideoPopover::None));
                }
            })
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(anchor_bottom - rise_px))
                    .px(px(16.0))
                    .flex()
                    .justify_center()
                    .opacity(t)
                    .child(
                        div()
                            .max_w(px(max_pop_w))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(sheet_el),
                    ),
            ),
    )
}

fn render_active_popover(
    state: &AppState,
    palette: DockPalette,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Option<Div> {
    match state.new_video_popover {
        NewVideoPopover::None => None,
        NewVideoPopover::Format => {
            let aspects = ["16:9", "9:16", "1:1", "4:5"];
            let resolutions = ["720p", "1080p", "4K"];

            let mut aspect_row = div().flex().flex_row().flex_wrap().gap(px(6.0));
            for asp in aspects {
                let active = state.new_video_aspect == asp;
                let cb = on_event.cloned();
                let val = asp.to_string();
                let hover_bg = palette.pill_hover;
                let fg = if active {
                    theme.sapphire_ink
                } else {
                    palette.ink
                };
                let icon_fg = if active {
                    theme.sapphire_ink
                } else {
                    palette.ink_mid
                };

                let mut item = div()
                    .id(ElementId::Name(SharedString::from(format!("nv-asp-{asp}"))))
                    .relative()
                    .h(px(32.0))
                    .px(px(11.0))
                    .rounded(px(10.0))
                    .text_color(fg)
                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb {
                            h(StageEvent::SelectAspect(val.clone()));
                        }
                    });
                if active {
                    item = item.child(optical_surface_backdrop(
                        OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                        10.0,
                        theme,
                    ));
                } else {
                    item = item
                        .bg(palette.pill_bg)
                        .border_1()
                        .border_color(palette.pill_border)
                        .hover(move |s| s.bg(hover_bg));
                }
                aspect_row = aspect_row.child(item.child(aspect_icon_mark(asp, icon_fg)).child(asp));
            }

            let mut res_row = div().flex().flex_row().flex_wrap().gap(px(6.0));
            for res in resolutions {
                let active = state.new_video_resolution.eq_ignore_ascii_case(res);
                let cb = on_event.cloned();
                let val = res.to_string();
                let hover_bg = palette.pill_hover;
                let fg = if active {
                    theme.sapphire_ink
                } else {
                    palette.ink
                };

                let mut item = div()
                    .id(ElementId::Name(SharedString::from(format!("nv-res-{res}"))))
                    .relative()
                    .h(px(32.0))
                    .px(px(13.0))
                    .rounded(px(10.0))
                    .text_color(fg)
                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb {
                            h(StageEvent::SelectResolution(val.clone()));
                        }
                    });
                if active {
                    item = item.child(optical_surface_backdrop(
                        OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                        10.0,
                        theme,
                    ));
                } else {
                    item = item
                        .bg(palette.pill_bg)
                        .border_1()
                        .border_color(palette.pill_border)
                        .hover(move |s| s.bg(hover_bg));
                }
                res_row = res_row.child(item.child(res));
            }

            Some(
                glass_shell(theme, true, palette.over_stage, 18.0)
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.ink)
                                    .child("Frame size"),
                            )
                            .child(
                                div()
                                    .font_family(fonts.mono.clone())
                                    .text_size(px(11.0))
                                    .text_color(palette.ink_muted)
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
            let mut row = div().flex().flex_row().flex_wrap().gap(px(6.0));
            for fps in rates {
                let active = state.new_video_fps == fps;
                let cb = on_event.cloned();
                let hover_bg = palette.pill_hover;
                let fg = if active {
                    theme.sapphire_ink
                } else {
                    palette.ink
                };

                let mut item = div()
                    .id(ElementId::Name(SharedString::from(format!("nv-fps-{fps}"))))
                    .relative()
                    .h(px(32.0))
                    .px(px(13.0))
                    .rounded(px(10.0))
                    .text_color(fg)
                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb {
                            h(StageEvent::SelectFps(fps));
                        }
                    });
                if active {
                    item = item.child(optical_surface_backdrop(
                        OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                        10.0,
                        theme,
                    ));
                } else {
                    item = item
                        .bg(palette.pill_bg)
                        .border_1()
                        .border_color(palette.pill_border)
                        .hover(move |s| s.bg(hover_bg));
                }
                row = row.child(item.child(format!("{fps} fps")));
            }
            Some(
                glass_shell(theme, true, palette.over_stage, 18.0)
                    .p(px(12.0))
                    .child(row),
            )
        }
        NewVideoPopover::Agent => {
            let apps = ["Auto", "Claude Code", "Codex", "Antigravity"];
            let mut list = div().flex().flex_col().gap(px(4.0)).w(px(244.0));
            for app in apps {
                let active = state.settings.selected_agent_app.eq_ignore_ascii_case(app);
                let cb = on_event.cloned();
                let val = app.to_string();
                let hover_bg = palette.pill_hover;
                let fg = if active {
                    theme.sapphire_ink
                } else {
                    palette.ink
                };

                let mut row = div()
                    .id(ElementId::Name(SharedString::from(format!("nv-ag-{app}"))))
                    .relative()
                    .h(px(34.0))
                    .px(px(11.0))
                    .rounded(px(10.0))
                    .text_color(fg)
                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb {
                            h(StageEvent::SelectNewVideoAgent(val.clone()));
                        }
                    });

                if active {
                    row = row.child(optical_surface_backdrop(
                        OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                        10.0,
                        theme,
                    ));
                } else {
                    row = row.hover(move |s| s.bg(hover_bg));
                }

                list = list.child(
                    row.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(agent_signal_mark(if active {
                                theme.sapphire_ink
                            } else {
                                theme.ok
                            }))
                            .child(app),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(if active {
                                theme.sapphire_ink.opacity(0.85)
                            } else {
                                palette.ink_muted
                            })
                            .child(if active { "Active" } else { "" }),
                    ),
                );
            }

            let cb_mcp = on_event.cloned();
            let hover_bg = palette.pill_hover;
            list = list.child(
                div()
                    .id("nv-ag-mcp")
                    .mt(px(4.0))
                    .h(px(32.0))
                    .px(px(11.0))
                    .rounded(px(10.0))
                    .bg(palette.pill_bg)
                    .border_1()
                    .border_color(palette.pill_border)
                    .text_color(palette.ink_mid)
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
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

            Some(
                glass_shell(theme, true, palette.over_stage, 18.0)
                    .p(px(10.0))
                    .child(list),
            )
        }
    }
}

/// Style 1 (`tahoe-glass`): Floating Liquid Glass starter pills above one sculpted pill dock (`r=26`).
#[allow(clippy::too_many_arguments)]
fn render_dock_tahoe_glass(
    state: &AppState,
    placeholder: &str,
    cta_label: &str,
    avail_w: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dock_w = avail_w.min(880.0);
    let ctrl_r = dock_control_radius(DockLayout::TahoeGlass);
    let compact_row = dock_w < 680.0;

    let mut dock = glass_shell(theme, true, palette.over_stage, 26.0)
        .w(px(dock_w))
        .px(px(10.0))
        .py(px(9.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(files) = attachments_row(state, palette, on_event) {
        dock = dock.child(files);
    }

    let mut row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0));
    if compact_row {
        row = row.flex_wrap();
    }
    row = row
        .child(attach_button(true, ctrl_r, palette, on_event))
        .child(render_prompt_input_box(
            state,
            placeholder,
            DOCK_CTRL_H,
            false,
            palette,
            theme,
            prompt_focused,
            on_focus_prompt,
        ))
        .child(format_pill(state, ctrl_r, palette, theme, on_event))
        .child(fps_pill(state, ctrl_r, palette, theme, on_event))
        .child(agent_pill(state, ctrl_r, palette, theme, on_event))
        .child(dock_cta_button(state, cta_label, theme, on_event));

    dock = dock.child(row);

    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(12.0))
        .child(render_starters_rail(
            state,
            palette,
            theme,
            compact_row,
            on_event,
        ))
        .child(dock)
}

/// Style 2 (`split-islands`): Two twin frosted islands (prompt left, controls + mercury slit CTA right).
#[allow(clippy::too_many_arguments)]
fn render_dock_split_islands(
    state: &AppState,
    placeholder: &str,
    cta_label: &str,
    avail_w: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let total_w = avail_w.min(940.0);
    let stacked = total_w < 720.0;
    let ctrl_r = dock_control_radius(DockLayout::SplitIslands);

    let mut left_island = glass_shell(theme, true, palette.over_stage, 24.0)
        .flex_1()
        .min_w(px(260.0))
        .px(px(12.0))
        .py(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0));
    if let Some(files) = attachments_row(state, palette, on_event) {
        left_island = left_island.child(files);
    }
    left_island = left_island.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(attach_button(true, ctrl_r, palette, on_event))
            .child(render_prompt_input_box(
                state,
                placeholder,
                DOCK_CTRL_H,
                false,
                palette,
                theme,
                prompt_focused,
                on_focus_prompt,
            )),
    );

    let right_island = glass_shell(theme, true, palette.over_stage, 24.0)
        .px(px(10.0))
        .py(px(10.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(format_pill(state, ctrl_r, palette, theme, on_event))
        .child(fps_pill(state, ctrl_r, palette, theme, on_event))
        .child(agent_pill(state, ctrl_r, palette, theme, on_event))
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
        .gap(px(12.0))
        .child(render_starters_rail(
            state,
            palette,
            theme,
            stacked,
            on_event,
        ))
        .child(islands)
}

/// Style 3 (`two-tier-console`): Sleek prompt bar stacked over a calm lower shelf (controls top, starters below).
#[allow(clippy::too_many_arguments)]
fn render_dock_two_tier_console(
    state: &AppState,
    placeholder: &str,
    cta_label: &str,
    avail_w: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dock_w = avail_w.min(860.0);
    let ctrl_r = dock_control_radius(DockLayout::TwoTierConsole);

    let mut top_bar = glass_shell(theme, true, palette.over_stage, 22.0)
        .w(px(dock_w))
        .px(px(12.0))
        .py(px(9.0))
        .flex()
        .flex_col()
        .gap(px(6.0));
    if let Some(files) = attachments_row(state, palette, on_event) {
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
                DOCK_CTRL_H,
                false,
                palette,
                theme,
                prompt_focused,
                on_focus_prompt,
            ))
            .child(dock_cta_button(state, cta_label, theme, on_event)),
    );

    let lower_shelf = glass_shell(theme, false, palette.over_stage, 20.0)
        .w(px(dock_w))
        .px(px(10.0))
        .py(px(9.0))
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
                .child(attach_button(false, ctrl_r, palette, on_event))
                .child(format_pill(state, ctrl_r, palette, theme, on_event))
                .child(fps_pill(state, ctrl_r, palette, theme, on_event))
                .child(agent_pill(state, ctrl_r, palette, theme, on_event)),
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
                    let fg = if active {
                        theme.sapphire_ink
                    } else {
                        palette.ink_mid
                    };
                    let hover_bg = palette.pill_hover;
                    let mut chip = div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "nv-tier-starter-{idx}"
                        ))))
                        .relative()
                        .h(px(30.0))
                        .px(px(11.0))
                        .rounded(px(999.0))
                        .text_color(fg)
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(move |_, _, _| {
                            if let Some(h) = &cb {
                                h(StageEvent::SelectStarter(chosen.clone()));
                            }
                        });
                    if active {
                        chip = chip.child(optical_surface_backdrop(
                            OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                            999.0,
                            theme,
                        ));
                    } else {
                        chip = chip.bg(palette.pill_bg).hover(move |s| s.bg(hover_bg));
                    }
                    chip.child(starter_icon_mark(idx, fg)).child(*label)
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
    palette: DockPalette,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dock_w = avail_w.min(780.0);
    let ctrl_r = dock_control_radius(DockLayout::SculptedCradle);

    let mut cradle = glass_shell(theme, true, palette.over_stage, 26.0)
        .w(px(dock_w))
        .px(px(14.0))
        .py(px(12.0))
        .flex()
        .flex_col()
        .gap(px(12.0));

    if let Some(files) = attachments_row(state, palette, on_event) {
        cradle = cradle.child(files);
    }

    cradle = cradle
        .child(render_prompt_input_box(
            state,
            placeholder,
            56.0,
            true,
            palette,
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
                        .gap(px(8.0))
                        .child(attach_button(false, ctrl_r, palette, on_event))
                        .child(format_pill(state, ctrl_r, palette, theme, on_event))
                        .child(fps_pill(state, ctrl_r, palette, theme, on_event))
                        .child(agent_pill(state, ctrl_r, palette, theme, on_event)),
                )
                .child(dock_cta_button(state, cta_label, theme, on_event)),
        );

    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(12.0))
        .child(render_starters_rail(
            state,
            palette,
            theme,
            dock_w < 680.0,
            on_event,
        ))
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
    palette: DockPalette,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dock_w = avail_w.min(880.0);
    let ctrl_r = dock_control_radius(DockLayout::WhisperRail);
    let compact_row = dock_w < 680.0;
    // Keep single-line WhisperRail placeholder crisp so it never truncates mid-word.
    let rail_placeholder = if placeholder.len() > 30 {
        "Describe a scene or drop clips..."
    } else {
        placeholder
    };

    let mut bar = glass_shell(theme, true, palette.over_stage, 26.0)
        .w(px(dock_w))
        .px(px(10.0))
        .py(px(9.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(files) = attachments_row(state, palette, on_event) {
        bar = bar.child(files);
    }

    let mut row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0));
    if compact_row {
        row = row.flex_wrap();
    }
    row = row
        .child(attach_button(true, ctrl_r, palette, on_event))
        .child(render_prompt_input_box(
            state,
            rail_placeholder,
            DOCK_CTRL_H,
            false,
            palette,
            theme,
            prompt_focused,
            on_focus_prompt,
        ))
        .child(format_pill(state, ctrl_r, palette, theme, on_event))
        .child(fps_pill(state, ctrl_r, palette, theme, on_event))
        .child(agent_pill(state, ctrl_r, palette, theme, on_event))
        .child(dock_cta_button(state, cta_label, theme, on_event));

    bar = bar.child(row);

    if window_w < 980.0 {
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.0))
            .child(render_starters_rail(
                state,
                palette,
                theme,
                true,
                on_event,
            ))
            .child(bar)
    } else {
        div().w_full().flex().justify_center().child(bar)
    }
}
