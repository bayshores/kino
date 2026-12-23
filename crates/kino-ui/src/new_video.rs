//! Home: the first screen. The drawn title, the prompt box with START, a few tools to
//! pick and the project pictures (`home_shelf`), over the chosen Home stage backdrop.
//!
//! Loads `manifest.json`, `poster.webp`, and `hero.svg` (rasterized once at HiDPI via GPUI's
//! `SvgRenderer` and cached in a bounded map) from bundled `assets/stage-themes/<id>/` or
//! user-installed `<data_dir>/stage-themes/<id>/`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use gpui::{
    AnyElement, Div, ElementId, FontWeight, Hsla, Image, ImageFormat, MouseButton, ObjectFit,
    RenderImage, SharedString, Stateful, SvgRenderer, div, img, linear_color_stop, linear_gradient,
    prelude::*, px,
};
use kino_schema::strip_banned_cta_glyphs;
use serde::Deserialize;

use crate::cinema::{self, ButtonSize, SlabTone};
use crate::components::{
    CrystalTone, OpticalMaterial, agent_app_mark, aspect_icon_mark, optical_surface_backdrop,
    picked_weight, steady_weight, steady_words,
};
use crate::input::render_editable_multiline_sized;
use crate::motion::{MotionSpec, entrance, key_fade, lerp, mix, presence_keep, tween, tween_on};
use crate::reach::Reach;
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{
    AgentModelChoice, AppState, NewVideoPopover, StageBackgroundMode, StageMotionMode,
    stage_theme_by_id,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex, hexa};
use crate::tool_browser;

/// The tools offered right under the prompt, by their id in the tool browser.
pub const HOME_TOOLS: [&str; 5] = ["3d", "hand-drawn", "screen", "cutout", "vector"];

const MAX_CACHED_STAGE_THEMES: usize = 24;
/// The prompt box at full width.
const CARD_MAX_W: f32 = 840.0;
const CARD_H: f32 = 156.0;
/// The file row, when there are files.
const FILES_H: f32 = 36.0;
/// Space around the words of the prompt box, both sides together.
const PROMPT_PAD: f32 = 48.0;
/// One line of the prompt's 20 px text.
const PROMPT_LINE_H: f32 = 28.0;
/// The prompt box shows this many lines before its words scroll.
const PROMPT_MAX_LINES: usize = 6;
/// A little wider than the average letter of the 20 px prompt type, so the guess never falls short.
const PROMPT_CHAR_W: f32 = 9.25;
/// Most picked tools shown by name in the prompt box; more are counted.
const TOOLS_NAMED: usize = 3;

thread_local! {
    /// The prompt box's scroll position and the prompt length it last showed.
    static PROMPT_SCROLL: (gpui::ScrollHandle, std::cell::Cell<usize>) =
        (gpui::ScrollHandle::new(), std::cell::Cell::new(0));
}

/// How many lines `text` takes wrapped at `line_w`, word by word (a word wider than the line
/// breaks anywhere), from a letter width a little wider than the real one.
fn prompt_wrapped_lines(text: &str, line_w: f32) -> usize {
    let per_line = ((line_w / PROMPT_CHAR_W).floor() as usize).max(1);
    text.split('\n')
        .map(|line| {
            let mut lines = 1;
            let mut used = 0usize;
            // Pieces the text may wrap between: words, and links split after `/` and `?`.
            let mut pieces = Vec::new();
            for word in line.split(' ') {
                let mut glued = false;
                let mut rest = word;
                while let Some(at) = rest.find(['/', '?']).filter(|at| at + 1 < rest.len()) {
                    pieces.push((&rest[..=at], glued));
                    rest = &rest[at + 1..];
                    glued = true;
                }
                pieces.push((rest, glued));
            }
            for (piece, glued) in pieces {
                let len = piece.chars().count();
                let gap = usize::from(used > 0 && !glued);
                let need = used + gap + len;
                if need <= per_line {
                    used = need;
                } else if len <= per_line {
                    lines += 1;
                    used = len;
                } else {
                    // A piece wider than a line fills what is left and runs on to further lines.
                    let total = used + gap + len;
                    lines += (total - 1) / per_line;
                    used = (total - 1) % per_line + 1;
                }
            }
            lines
        })
        .sum()
}

/// Height the card adds for a prompt longer than the two lines it starts with, at most
/// `PROMPT_MAX_LINES` lines and never more than `spare`.
fn prompt_extra_height(text: &str, line_w: f32, spare: f32) -> f32 {
    let lines = prompt_wrapped_lines(text, line_w).min(PROMPT_MAX_LINES);
    let extra = lines.saturating_sub(2) as f32 * PROMPT_LINE_H;
    extra.min((spare / PROMPT_LINE_H).floor() * PROMPT_LINE_H)
}

/// Adaptive ink & pill palette for Home floating surfaces:
/// Over dark Blender stage footage (`over_stage = true`), surfaces stay smoked translucent
/// crystal with crisp luminous ink in both Dark and Light modes (never opaque white bricks).
/// In Plain mode (`over_stage = false`), surfaces use standard Light/Dark theme tokens.
#[derive(Clone, Copy)]
struct DockPalette {
    over_stage: bool,
    /// The dock sits on a dark surface (dark theme, or glass over the stage in any theme).
    dark_surface: bool,
    ink: Hsla,
    ink_mid: Hsla,
    /// The words an empty prompt box shows.
    hint: Hsla,
    ink_muted: Hsla,
    pill_bg: Hsla,
    pill_border: Hsla,
}

impl DockPalette {
    fn for_stage(over_stage: bool, theme: &KinoTheme) -> Self {
        if over_stage {
            Self {
                over_stage: true,
                dark_surface: true,
                ink: hex(0xf3f5f9),
                ink_mid: hexa(0xeef2f8d4),
                hint: hex(0xffffff),
                ink_muted: hexa(0xd6deeb99),
                pill_bg: hexa(0xffffff12),
                pill_border: hexa(0xffffff26),
            }
        } else {
            Self {
                over_stage: false,
                dark_surface: theme.mode == crate::theme::ThemeMode::Dark,
                ink: theme.dock_ink,
                ink_mid: theme.dock_ink_mid,
                hint: theme.dock_ink_mid,
                ink_muted: theme.dock_ink_muted,
                pill_bg: theme.dock_pill_bg,
                pill_border: theme.glass_border,
            }
        }
    }

    /// Animated hover and press layer in the right tone for this surface.
    fn wash(&self, radius: f32) -> crate::motion::HoverWash {
        crate::motion::hover_wash(
            "wash",
            radius,
            crate::motion::WashTone::neutral(self.dark_surface),
        )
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

/// `poster` with its lower half fading to nothing, so Home's light rises through it. Made once;
/// one is kept, for the picture Home shows.
fn faded(poster: &Arc<RenderImage>) -> Option<Arc<RenderImage>> {
    type Kept = Option<(gpui::ImageId, Arc<RenderImage>)>;
    static KEPT: Mutex<Kept> = Mutex::new(None);
    let mut kept = KEPT.lock().ok()?;
    if let Some((of, image)) = kept.as_ref()
        && *of == poster.id
    {
        return Some(image.clone());
    }
    let size = poster.size(0);
    let (width, height) = (size.width.0 as u32, size.height.0 as u32);
    let mut bgra = poster.as_bytes(0)?.to_vec();
    for (y, row) in bgra.chunks_exact_mut(width as usize * 4).enumerate() {
        let left = 1.0 - crate::light_field::veil_at((y as f32 + 0.5) / height as f32);
        for pixel in row.as_chunks_mut::<4>().0 {
            pixel[3] = (f32::from(pixel[3]) * left).round() as u8;
        }
    }
    let image = crate::shell::bgra_to_render_image(width, height, bgra)?;
    *kept = Some((poster.id, image.clone()));
    Some(image)
}

/// Home's picture as it stands over the dark light, for a page that takes Home's place.
pub(crate) fn home_picture(state: &AppState) -> Option<Arc<RenderImage>> {
    if state.settings.stage_mode == StageBackgroundMode::Plain {
        return None;
    }
    let assets = load_stage_theme_assets_by_id(&state.settings.stage_theme_id);
    faded(&assets.poster?)
}

/// What Home's picture fades into on the light theme, where the light itself is too pale for
/// Home's words.
pub(crate) const HOME_FOOT: u32 = 0x06080b;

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
        candidates.push(macos_dir.join("../Resources/stage-themes").join(theme_id));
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

pub(crate) fn decode_poster_image(path: &Path) -> Option<Arc<RenderImage>> {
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
    Image::from_bytes(format, bytes)
        .to_image_data(renderer)
        .ok()
}

fn rasterize_hero_svg(path: &Path) -> Option<Arc<RenderImage>> {
    let bytes = fs::read(path).ok()?;
    let renderer = SvgRenderer::new(Arc::new(()));
    let image = renderer.render_single_frame(&bytes, 2.0).ok()?;
    trimmed(&image)
}

/// The lettering without the clear margin of its file, so its size on Home is the size of what
/// is seen.
fn trimmed(image: &RenderImage) -> Option<Arc<RenderImage>> {
    let size = image.size(0);
    let (w, h) = (size.width.0 as usize, size.height.0 as usize);
    let bgra = image.as_bytes(0)?;
    let seen = |x: usize, y: usize| bgra[(y * w + x) * 4 + 3] > 12;
    let top = (0..h).find(|y| (0..w).any(|x| seen(x, *y)))?;
    let bottom = (0..h).rfind(|y| (0..w).any(|x| seen(x, *y)))?;
    let left = (0..w).find(|x| (top..=bottom).any(|y| seen(*x, y)))?;
    let right = (0..w).rfind(|x| (top..=bottom).any(|y| seen(*x, y)))?;
    let cut: Vec<u8> = (top..=bottom)
        .flat_map(|y| &bgra[(y * w + left) * 4..(y * w + right + 1) * 4])
        .copied()
        .collect();
    let (w, h) = (right + 1 - left, bottom + 1 - top);
    crate::shell::bgra_to_render_image(w as u32, h as u32, cut)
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
    let parts = HomeParts {
        ambient: ambient_surface,
        line: if state.home_vault_open { 1.0 } else { 0.0 },
        tools: if state.tools_open { 1.0 } else { 0.0 },
        ..HomeParts::default()
    };
    render_home_page(
        state,
        theme,
        fonts,
        (width, height),
        parts,
        prompt_focused,
        popover_t,
        on_focus_prompt,
        on_event,
    )
}

/// What the workspace adds to Home, and how far Home is on its way to its two other layouts.
#[derive(Default)]
pub(crate) struct HomeParts {
    /// The moving backdrop, and the light drawn again over its lower part.
    pub(crate) ambient: Option<AnyElement>,
    pub(crate) veil: Option<AnyElement>,
    /// The project pictures (`home_shelf`).
    pub(crate) shelf: Option<AnyElement>,
    /// The tools page (`home_tools`).
    pub(crate) tools_page: Option<AnyElement>,
    /// 0 to 1: the projects are lined up.
    pub(crate) line: f32,
    /// 0 to 1: the tools page is open.
    pub(crate) tools: f32,
    /// A tool on its way into the prompt box: its chip there shows when it lands.
    pub(crate) flying: Option<String>,
}

/// Where Home's title and prompt box stand in a window, for how far it is on its way to the row
/// of projects (`line`) and to the tools page (`tools`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HomeLayout {
    pub(crate) title_top: f32,
    pub(crate) title_h: f32,
    pub(crate) prompt_top: f32,
    pub(crate) prompt_w: f32,
}

pub(crate) fn home_layout(width: f32, height: f32, line: f32, tools: f32) -> HomeLayout {
    let s = crate::home_shelf::home_scale(width, height);
    let k = height / 940.0;
    let pad_x = if width < 680.0 { 16.0 } else { 32.0 };
    let prompt = lerp(366.0 * k, 232.0 * k, line);
    HomeLayout {
        title_top: lerp(113.0 * k, 73.0 * k, line),
        title_h: lerp(210.0, 125.0, line) * s,
        prompt_top: lerp(prompt, height - 188.0, tools),
        prompt_w: (width - pad_x * 2.0).clamp(300.0, CARD_MAX_W),
    }
}

/// Home, with everything that can stand on it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_home_page(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    (width, height): (f32, f32),
    parts: HomeParts,
    prompt_focused: bool,
    popover_t: f32,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    let HomeParts {
        ambient,
        veil,
        shelf,
        tools_page,
        line,
        tools,
        flying,
    } = parts;
    let is_plain = state.settings.stage_mode == StageBackgroundMode::Plain;
    let allow_motion = !is_plain
        && !state.settings.reduce_motion
        && state.settings.stage_motion == StageMotionMode::Ambient;
    let assets = load_stage_theme_assets_by_id(&state.settings.stage_theme_id);
    let has_backdrop =
        !is_plain && (assets.poster.is_some() || (allow_motion && ambient.is_some()));
    let palette = DockPalette::for_stage(has_backdrop, theme);
    // Words and buttons over a picture are light on dark in both themes.
    let over = if has_backdrop {
        KinoTheme::dark()
    } else {
        *theme
    };

    // No fill of its own: the light behind the window is Home's background.
    let mut root = div()
        .w(px(width))
        .h(px(height))
        .relative()
        .overflow_hidden();

    // Backdrop layer 1: static `poster.webp` sits underneath so there is zero blank flash
    // before the live video surface decodes its first frame.
    // Home's words are light over a picture, so on the light theme the picture stays whole.
    let dark = theme.mode.is_dark();
    let still = match &assets.poster {
        Some(poster) if dark => faded(poster),
        whole => whole.clone(),
    };
    if !is_plain && let Some(poster) = still {
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                // The light comes up through all of it while the projects stand in a row.
                .opacity(if dark { 1.0 - 0.68 * line } else { 1.0 })
                .child(img(poster).size_full().object_fit(ObjectFit::Cover)),
        );
    }

    // Backdrop layer 2: the moving loop when motion is on. Its frames have no see-through part,
    // so the light is drawn again over it.
    if allow_motion && let Some(surface) = ambient {
        root = root
            .child(div().absolute().inset_0().overflow_hidden().child(surface))
            .children(veil.filter(|_| dark));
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
        root =
            root.child(div().absolute().top_0().left_0().right_0().h(px(160.0)).bg(
                linear_gradient(
                    180.0,
                    linear_color_stop(hexa(0x05070c66), 0.0),
                    linear_color_stop(hexa(0x05070c00), 1.0),
                ),
            ))
            // The light comes up through a picture on the dark theme; a whole one needs a dark
            // foot for the words.
            .when(!dark, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(height * 0.55))
                        .bg(linear_gradient(
                            180.0,
                            linear_color_stop(crate::theme::hex(HOME_FOOT).opacity(0.0), 0.0),
                            linear_color_stop(crate::theme::hex(HOME_FOOT), 0.62),
                        )),
                )
            });
    }

    let at = home_layout(width, height, line, tools);
    let card_w = at.prompt_w;

    // The theme's drawn lettering, when it has one and a backdrop to sit on (its ink is light).
    // Too little room falls back to type, and then to nothing.
    let title_room = at.prompt_top - at.title_top - 16.0;
    let title_a = (1.0 - tools * 1.8).clamp(0.0, 1.0);
    if title_a > 0.0 && title_room > 34.0 {
        let lettering = assets
            .hero
            .clone()
            .filter(|_| has_backdrop)
            .and_then(|image| {
                let size = image.size(0);
                let (w, h) = lettering_size(
                    size.width.0 as f32,
                    size.height.0 as f32,
                    at.title_h.min(title_room),
                    card_w,
                )?;
                Some((image, w, h))
            });
        let chars = assets.tagline.chars().count().max(1) as f32;
        let type_size = (at.title_h * 0.37)
            .min(card_w / (chars * 0.58))
            .clamp(26.0, 78.0);
        let title = match lettering {
            Some((image, w, h)) => div()
                .w(px(w))
                .h(px(h))
                .child(img(image).size_full().object_fit(ObjectFit::Contain)),
            None => render_hero_wording(
                &assets.tagline,
                type_size,
                at.title_h.min(title_room),
                has_backdrop,
                theme,
                fonts,
            ),
        };
        root = root.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(at.title_top))
                .flex()
                .justify_center()
                .opacity(title_a)
                .child(title),
        );
    }

    root = root.children(tools_page);
    root = root.children(shelf);

    let files_h = if state.new_video_attachments.is_empty() {
        0.0
    } else {
        FILES_H
    };
    // A long prompt grows the card downward, a line at a time, so nothing above it moves.
    // Past the lines that fit, the words scroll inside the box.
    let spare = (height * 0.8 - at.prompt_top - CARD_H - files_h - 56.0).max(0.0);
    let card_h =
        CARD_H + files_h + prompt_extra_height(&state.new_video_prompt, card_w - PROMPT_PAD, spare);
    // On the tools page the box stands at the bottom, so its files push it up.
    let card_top = at.prompt_top - files_h * tools;
    let card = render_prompt_card(
        state,
        &assets.placeholder,
        card_w,
        card_h,
        popover_t,
        tools,
        flying.as_deref(),
        palette,
        has_backdrop,
        &over,
        fonts,
        prompt_focused,
        on_focus_prompt,
        on_event,
    );
    let chips_a = (1.0 - line * 2.5).min(1.0 - tools * 2.5);
    root = root.child(
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(card_top))
            .flex()
            .flex_col()
            .items_center()
            .child(card)
            .when(chips_a > 0.0, |el| {
                el.child(
                    render_tool_chips(state, &over, on_event)
                        .mt(px(18.0))
                        .max_w(px(card_w))
                        .opacity(chips_a),
                )
            }),
    );

    // Easter-egg unlock confirmation chip
    if let Some(banner) = &state.stage_unlock_banner {
        let cb = on_event.cloned();
        root = root.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(Geometry::TOPBAR_H + 16.0))
                .flex()
                .justify_center()
                .child(
                    entrance(
                        "nv-unlock-in",
                        div().child(
                            cinema::button("nv-unlock-banner", banner.clone(), &over)
                                .size(ButtonSize::Small)
                                .on_click(move |_, _, _| {
                                    if let Some(h) = &cb {
                                        h(StageEvent::DismissUnlockBanner);
                                    }
                                }),
                        ),
                    )
                    .duration(MotionSpec::ITEM_ENTER)
                    .rise(MotionSpec::ITEM_RISE_PX),
                ),
        );
    }

    // The shape and agent menus drop from the prompt box, under the control that opened them. On
    // a window too short for that they open above it, or over its words when that is too short too.
    let card_left = (width - card_w) * 0.5;
    let menu_top = card_top + card_h + 8.0;
    let menu_h = match state.new_video_popover {
        NewVideoPopover::Agent => AGENT_MENU_H,
        _ => 200.0,
    };
    let place = if menu_top + menu_h <= height {
        PopoverPlace::Below(menu_top)
    } else {
        let foot = if menu_h + 12.0 <= card_top {
            card_top - 12.0
        } else {
            // The row of buttons (44 and the box's 12 of padding) stays in sight.
            card_top + card_h - 56.0 - 8.0
        };
        PopoverPlace::Above(height - foot.max(menu_h))
    };
    root.children(render_floating_popover_layer(
        state,
        width,
        place,
        (card_left, card_left + card_w),
        popover_t,
        palette,
        theme,
        fonts,
        on_event,
    ))
    .into_any_element()
}

/// Width and height to draw a theme's lettering at: as high as asked, less in a narrow window.
/// `None` when it would be too small to read, so plain type is used instead.
fn lettering_size(image_w: f32, image_h: f32, height: f32, free_w: f32) -> Option<(f32, f32)> {
    if image_w < 1.0 || image_h < 1.0 {
        return None;
    }
    let aspect = image_w / image_h;
    let h = height.min(free_w / aspect);
    (h >= 72.0).then_some((h * aspect, h))
}

fn render_hero_wording(
    tagline: &str,
    size: f32,
    box_h: f32,
    has_backdrop: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let ink = if has_backdrop {
        hexa(0xfffffff2)
    } else {
        theme.fg0
    };
    div()
        .h(px(box_h))
        .flex()
        .items_center()
        .justify_center()
        .font_family(fonts.display.clone())
        .text_size(px(size))
        .font_weight(FontWeight::EXTRA_BOLD)
        .text_color(ink)
        .whitespace_nowrap()
        .child(tagline.to_string())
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

/// Glass panel for a menu. A menu opens over other controls, so it gets a nearly solid base:
/// what is under it must not read through its rows.
fn menu_shell(theme: &KinoTheme, palette: DockPalette, radius: f32) -> Div {
    let base = if palette.dark_surface {
        hexa(0x0a0d14f2)
    } else {
        theme.bg1.opacity(0.97)
    };
    glass_shell(theme, true, palette.over_stage, radius).bg(base)
}

/// The tools right under the prompt. A click puts one into the prompt box; its place here stays
/// empty until it is taken out again, so the others do not move.
fn render_tool_chips(
    state: &AppState,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let mut rail = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(8.0));
    for tool in HOME_TOOLS
        .iter()
        .filter_map(|id| tool_browser::find_tool(id))
    {
        let picked = state.chat_tools.iter().any(|id| id == tool.id);
        let cb = on_event.cloned();
        let id = tool.id.to_string();
        let button = cinema::button(
            ElementId::Name(format!("nv-offer-{}", tool.id).into()),
            tool.title,
            theme,
        )
        .disabled(picked)
        .spoken(format!("Use {}", tool.title))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if let Some(h) = &cb {
                h(StageEvent::ToggleHomeTool(id.clone()));
            }
        });
        rail = rail.child(
            div()
                .relative()
                .child(crate::motion::remember_place(tool_offer_place(tool.id)))
                .child(tween_on(
                    SharedString::from(format!("nv-offer-in-{}", tool.id)),
                    !picked,
                    move |t| div().opacity(if picked { 0.0 } else { t }).child(button),
                )),
        );
    }
    rail
}

/// The `motion::remember_place` keys of a tool's chip under the prompt and inside the box.
pub(crate) fn tool_offer_place(id: &str) -> String {
    format!("home-tool-offer:{id}")
}

pub(crate) fn tool_chip_place(id: &str) -> String {
    format!("home-tool-chip:{id}")
}

#[allow(clippy::too_many_arguments)]
fn render_prompt_input_box(
    state: &AppState,
    placeholder: &str,
    palette: DockPalette,
    theme: &KinoTheme,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
) -> Stateful<Div> {
    let focus_cb = on_focus_prompt.cloned();
    let content = render_editable_multiline_sized(
        &state.new_video_prompt,
        placeholder,
        prompt_focused,
        20.0,
        (palette.hint, palette.ink),
        theme,
    );

    // Words past the box's lines scroll; each change made at the end brings the caret back into
    // view without jumping away when editing earlier lines.
    let scroll = PROMPT_SCROLL.with(|(handle, seen)| {
        let len = state.new_video_prompt.len();
        if seen.replace(len) != len && crate::input::caret_at_end(len) {
            handle.scroll_to_bottom();
        }
        handle.clone()
    });

    div()
        .id("nv-prompt-input")
        .w_full()
        .flex_1()
        .min_h(px(40.0))
        .px(px(12.0))
        .py(px(11.0))
        .text_color(palette.ink)
        .text_size(px(20.0))
        .line_height(px(PROMPT_LINE_H))
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .flex()
        .flex_row()
        .items_start()
        .cursor_text()
        .on_click(move |_, _, _| {
            if let Some(cb) = &focus_cb {
                cb();
            }
        })
        .child(content)
}

/// Rounds an eased amount that is a hair from either end to that end, so resting looks stay exact.
fn settle(t: f32) -> f32 {
    if t < 0.01 {
        0.0
    } else if t > 0.99 {
        1.0
    } else {
        t
    }
}

/// The fill under a chip or a menu option, eased from its quiet look (0) to its picked look (1).
/// `active` is the state the box itself is built for: a picked box has no outline, so while it
/// fades its quiet fill and outline (`quiet`) are drawn here instead.
fn picked_fill(
    amount: f32,
    active: bool,
    quiet: Option<(Hsla, Hsla)>,
    radius: f32,
    palette: DockPalette,
    theme: KinoTheme,
) -> Div {
    let t = settle(amount);
    let mut layer = div().absolute().inset_0();
    if crate::theme::matte_look() {
        if t > 0.0 {
            layer = layer.rounded(px(radius)).bg(palette.ink.opacity(0.14 * t));
        }
        return layer;
    }
    if active
        && t < 1.0
        && let Some((bg, border)) = quiet
    {
        layer = layer.child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(radius))
                .bg(bg.opacity(1.0 - t))
                .border_1()
                .border_color(border.opacity(1.0 - t)),
        );
    }
    if t > 0.0 {
        layer = layer.child(
            div()
                .absolute()
                .inset_0()
                .opacity(t)
                .child(optical_surface_backdrop(
                    OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                    radius,
                    &theme,
                )),
        );
    }
    layer
}

/// The words and marks of a chip or a menu option, in ink mixed from `ink.0` (quiet) to `ink.1`
/// (picked); the weight switches halfway without changing the width (`steady_weight`).
/// `content` gets the same amount for its marks and is called once per copy.
fn picked_ink(
    amount: f32,
    gap: f32,
    ink: (Hsla, Hsla),
    weight: (FontWeight, FontWeight),
    content: impl Fn(f32) -> Vec<AnyElement>,
) -> Div {
    let t = settle(amount);
    steady_weight(picked_weight(t, weight), weight.1, move || {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(gap))
            .children(content(t))
    })
    .text_color(mix(ink.0, ink.1, t))
}

/// The word for a frame's shape.
fn shape_word(aspect: &str) -> &str {
    match aspect {
        "16:9" => "Wide",
        "9:16" => "Tall",
        "1:1" => "Square",
        "4:5" => "Portrait",
        other => other,
    }
}

/// The agent a new video starts with, and its model and level when one is picked.
fn agent_words(state: &AppState) -> String {
    let app = &state.settings.selected_agent_app;
    if state.swarm_mode {
        let count = state.swarm_slots.len().clamp(
            crate::swarm_sheet::MIN_SWARM_SLOTS,
            crate::swarm_sheet::MAX_SWARM_SLOTS,
        );
        return format!("Swarm of {count}");
    }
    let name = if app.eq_ignore_ascii_case("auto") {
        "Claude Code"
    } else {
        app
    };
    let model = chosen_model(state, app).map(|m| m.name);
    let effort = chosen_effort(state, app).map(|e| effort_label(&e));
    match (model, effort) {
        (Some(model), Some(level)) => format!("{name}, {model} {level}"),
        (Some(one), None) | (None, Some(one)) => format!("{name}, {one}"),
        (None, None) => name.to_string(),
    }
}

/// A button of the prompt box that opens a menu; it stays lit while its menu is open.
#[allow(clippy::too_many_arguments)]
fn menu_button(
    id: &'static str,
    label: String,
    spoken: String,
    menu: NewVideoPopover,
    state: &AppState,
    popover_t: f32,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> cinema::Button {
    let cb = on_event.cloned();
    let lit = if state.new_video_popover == menu {
        popover_t
    } else {
        0.0
    };
    cinema::button(id, label, theme)
        .spoken(spoken)
        .lit(lit)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if let Some(h) = &cb {
                h(StageEvent::ToggleNewVideoPopover(menu));
            }
        })
}

/// The picked tools in the prompt box. A click on one takes it out.
fn picked_tools(
    state: &AppState,
    named: usize,
    flying: Option<&str>,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Vec<AnyElement> {
    let picked = &state.chat_tools;
    let mut out: Vec<AnyElement> = picked
        .iter()
        .take(named)
        .filter_map(|id| tool_browser::find_tool(id))
        .map(|tool| {
            let cb = on_event.cloned();
            let id = tool.id.to_string();
            div()
                .relative()
                .child(crate::motion::remember_place(tool_chip_place(tool.id)))
                .child(
                    div()
                        .when(flying == Some(tool.id), |el| el.opacity(0.0))
                        .child(
                            cinema::button(
                                ElementId::Name(format!("nv-tool-{}", tool.id).into()),
                                tool.title,
                                theme,
                            )
                            .spoken(format!("Take {} out", tool.title))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                if let Some(h) = &cb {
                                    h(StageEvent::ToggleHomeTool(id.clone()));
                                }
                            }),
                        ),
                )
                .into_any_element()
        })
        .collect();
    if picked.len() > named {
        let cb = on_event.cloned();
        let more = picked.len() - named;
        let words = if named == 0 {
            format!("{more} tools")
        } else {
            format!("{more} more")
        };
        out.push(
            cinema::button("nv-tools-more", words, theme)
                .spoken("Show the picked tools")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if let Some(h) = &cb {
                        h(StageEvent::OpenHomeTools);
                    }
                })
                .into_any_element(),
        );
    }
    out
}

/// The settings key of an agent menu app (Auto starts Claude Code).
pub(crate) fn agent_kind_key(app: &str) -> &'static str {
    match app.to_ascii_lowercase().as_str() {
        "codex" => "codex",
        "antigravity" => "agy",
        _ => "claude-code",
    }
}

/// The model chosen for `app`, while the app still lists it; `None` is Default.
pub(crate) fn chosen_model(state: &AppState, app: &str) -> Option<AgentModelChoice> {
    let kind = agent_kind_key(app);
    let saved = state.settings.agent_models.get(kind)?;
    state
        .agent_model_lists
        .get(kind)?
        .models
        .iter()
        .find(|m| &m.id == saved)
        .cloned()
}

/// The effort levels `app` takes with its chosen model (or its own default model), lowest
/// first; `None` when there is no choice of effort.
pub(crate) fn effort_levels(state: &AppState, app: &str) -> Option<Vec<String>> {
    let levels = match chosen_model(state, app) {
        Some(model) => model.efforts,
        None if state
            .settings
            .agent_models
            .contains_key(agent_kind_key(app)) =>
        {
            Vec::new()
        }
        None => state
            .agent_model_lists
            .get(agent_kind_key(app))?
            .default_efforts
            .clone(),
    };
    (!levels.is_empty()).then_some(levels)
}

/// The level chosen for `app`, while its chosen model takes it; `None` is Default.
pub(crate) fn chosen_effort(state: &AppState, app: &str) -> Option<String> {
    let saved = state.settings.agent_efforts.get(agent_kind_key(app))?;
    effort_levels(state, app)?
        .into_iter()
        .find(|level| level == saved)
}

/// A level as the menu shows it: `xhigh` is Extra high, others start with a capital.
pub(crate) fn effort_label(level: &str) -> String {
    if level == "xhigh" {
        return "Extra high".to_string();
    }
    let mut chars = level.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The color of an effort level, `x` from the lowest level (0) to the highest (1): cool cyan,
/// then sapphire, violet and a hot pink at the top, so a harder think reads hotter.
fn effort_tone(x: f32, dark_surface: bool) -> Hsla {
    let x = x.clamp(0.0, 1.0);
    let hue = 195.0 + x * 140.0;
    let saturation = 0.6 + x * 0.25;
    let lightness = if dark_surface { 0.64 } else { 0.5 };
    gpui::hsla(hue / 360.0, saturation, lightness, 1.0)
}

/// The tone at slider position `p` (0 is Default, 1 the lowest level, `last` the highest):
/// Default stays the quiet ink, the levels run up the effort colors.
fn effort_tone_at(p: f32, last: f32, quiet: Hsla, dark_surface: bool) -> Hsla {
    if p <= 1.0 {
        return mix(quiet, effort_tone(0.0, dark_surface), p.max(0.0));
    }
    let span = (last - 1.0).max(1.0);
    effort_tone((p - 1.0) / span, dark_surface)
}

/// A soft glow of `tone`, `size` px across.
fn effort_glow(tone: Hsla, size: f32, alpha: f32) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: tone.opacity(alpha),
        offset: gpui::point(px(0.0), px(0.0)),
        blur_radius: px(size),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// The effort slider under the agent menu, across both columns: Default, then each level the
/// chosen model (or the app's own default model) takes. The knob glides between stops; the
/// filled track, its glow and the picked word take a hotter color the higher the level.
/// Click a stop or drag across them; the menu stays open so the slide shows.
fn agent_effort_row(
    state: &AppState,
    app: &str,
    palette: DockPalette,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Option<Div> {
    let levels = effort_levels(state, app)?;
    let chosen = chosen_effort(state, app);
    let choices: Vec<Option<String>> = std::iter::once(None)
        .chain(levels.into_iter().map(Some))
        .collect();
    let stops = choices.len();
    let picked = choices.iter().position(|c| *c == chosen).unwrap_or(0);
    let last = (stops - 1) as f32;
    let cell = 1.0 / stops as f32;
    let dark = palette.dark_surface;
    let quiet = palette.ink_muted;
    let rail = palette.pill_border;
    let knob = if dark { hex(0xf6f8fc) } else { gpui::white() };

    // Track, fill, stop dots and knob, all placed from the eased knob position.
    let track = tween(
        SharedString::from(format!("effort-knob-{}", agent_kind_key(app))),
        picked as f32,
        move |p| {
            let energy = if last > 0.0 { p / last } else { 0.0 };
            let tone = effort_tone_at(p, last, quiet, dark);
            let start = effort_tone_at(p.min(1.0), last, quiet, dark);
            let lit = p.clamp(0.0, 1.0);
            let mut layer = div().absolute().top_0().left_0().size_full().child(
                div()
                    .absolute()
                    .top(px(12.0))
                    .left(gpui::relative(cell * 0.5))
                    .w(gpui::relative(1.0 - cell))
                    .h(px(4.0))
                    .rounded(px(2.0))
                    .bg(rail),
            );
            if p > 0.001 {
                layer = layer.child(
                    div()
                        .absolute()
                        .top(px(12.0))
                        .left(gpui::relative(cell * 0.5))
                        .w(gpui::relative(cell * p))
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(linear_gradient(
                            90.0,
                            linear_color_stop(start.opacity(0.55 + 0.45 * lit), 0.0),
                            linear_color_stop(tone, 1.0),
                        ))
                        .shadow(effort_glow(tone, 4.0 + 12.0 * energy, 0.25 + 0.5 * energy)),
                );
            }
            for index in 0..stops {
                let at = index as f32;
                let on = at <= p + 0.01;
                let dot = if on && index > 0 {
                    effort_tone_at(at, last, quiet, dark)
                } else {
                    rail
                };
                layer = layer.child(
                    div()
                        .absolute()
                        .top(px(12.0))
                        .left(gpui::relative(cell * (at + 0.5)))
                        .ml(px(-2.0))
                        .size(px(4.0))
                        .rounded_full()
                        .bg(dot),
                );
            }
            let size = 14.0 + 4.0 * energy;
            layer.child(
                div()
                    .absolute()
                    .top(px(14.0 - size * 0.5))
                    .left(gpui::relative(cell * (p + 0.5)))
                    .ml(px(-size * 0.5))
                    .size(px(size))
                    .rounded_full()
                    .bg(knob)
                    .border_2()
                    .border_color(tone)
                    .shadow(effort_glow(tone, 6.0 + 14.0 * energy, 0.3 + 0.5 * energy)),
            )
        },
    )
    .duration(MotionSpec::SELECT_SLIDE);

    // One cell per stop over the track: its word, the click and the drag.
    let ring = theme.sapphire_ink.opacity(0.14);
    let mut cells = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .flex_row();
    for (index, effort) in choices.into_iter().enumerate() {
        let active = index == picked;
        let label = effort
            .as_deref()
            .map_or("Default".to_string(), effort_label);
        let tone = effort_tone_at(index as f32, last, quiet, dark);
        let ink = palette.ink_mid;
        let select = {
            let cb = on_event.cloned();
            let app = app.to_string();
            move || {
                if let Some(h) = &cb {
                    h(StageEvent::SelectAgentEffort {
                        app: app.clone(),
                        effort: effort.clone(),
                    });
                }
            }
        };
        let drag = select.clone();
        cells = cells.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "nv-age-{index}"
                ))))
                .role(gpui::Role::RadioButton)
                .aria_label(format!("Effort: {label}"))
                .aria_selected(active)
                .flex_1()
                .h_full()
                .rounded(px(9.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .pb(px(3.0))
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(move |s| s.bg(ring))
                .on_click(move |_, _, _| select())
                .on_mouse_move(move |event, _, _| {
                    if !active && event.pressed_button == Some(MouseButton::Left) {
                        drag();
                    }
                })
                .child(tween_on("effort-word", active, move |t| {
                    steady_words(
                        label,
                        picked_weight(t, (FontWeight::MEDIUM, FontWeight::SEMIBOLD)),
                        FontWeight::SEMIBOLD,
                    )
                    .text_size(px(11.0))
                    .text_color(mix(ink, tone, t))
                })),
        );
    }

    Some(
        div()
            .size_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.0))
            .pt(px(8.0))
            // The divider belongs to the row, so it fades out with it for an app with no levels.
            .border_t_1()
            .border_color(palette.pill_border)
            .child(
                // Level with the track, not the words under it.
                div()
                    .mt(px(6.0))
                    .px(px(6.0))
                    .text_size(px(11.0))
                    .text_color(palette.ink_muted)
                    .child("Effort"),
            )
            .child(
                div()
                    .flex_1()
                    .relative()
                    .h(px(46.0))
                    .child(track)
                    .child(cells),
            ),
    )
}

/// How long the pointer rests on an agent row before its models show.
pub(crate) const AGENT_HOVER_REST: std::time::Duration = std::time::Duration::from_millis(90);

/// The agent menu's width: the same for every app, so pointing at another never resizes it.
const AGENT_MENU_W: f32 = 474.0;

/// The agent menu's height, with room for a margin below it; it opens above the card when the
/// window has less room than this under the card. Steady across Single and Swarm modes.
const AGENT_MENU_H: f32 = 352.0;

/// The effort row's height, kept even for an app with no choice of effort.
const AGENT_EFFORT_H: f32 = 54.0;

/// The row under the effort levels for the "Can view video and audio" note.
const AGENT_NOTE_H: f32 = 20.0;

/// The agent apps with models of their own, by settings key, with the name the menu uses.
const AGENT_KINDS: [(&str, &str); 3] = [
    ("claude-code", "Claude Code"),
    ("codex", "Codex"),
    ("agy", "Antigravity"),
];

/// One of several layers filling its parent, picked by `key`; when the key changes the old
/// layer fades out over the new one fading in (`key_fade`), so a swap never pops.
fn cross_fade_layers(
    id: &'static str,
    key: &'static str,
    layers: Vec<(&'static str, Option<AnyElement>)>,
) -> crate::motion::KeyFade<&'static str> {
    key_fade(id, key, move |previous, key, t| {
        let mut stack = div().absolute().inset_0();
        let mut layers = layers;
        for (kind, opacity) in [(previous, 1.0 - t), (Some(key), t)] {
            let Some(kind) = kind else { continue };
            if opacity <= 0.001 {
                continue;
            }
            let Some(layer) = layers
                .iter_mut()
                .find(|(k, _)| *k == kind)
                .and_then(|(_, l)| l.take())
            else {
                continue;
            };
            stack = stack.child(
                div()
                    .id(SharedString::from(format!("{id}-{kind}")))
                    .absolute()
                    .inset_0()
                    .opacity(opacity)
                    .child(layer),
            );
        }
        stack
    })
    .duration(AGENT_FADE)
}

/// How long one app's models take to fade into another's.
const AGENT_FADE: std::time::Duration = std::time::Duration::from_millis(140);

/// The models beside the agent menu for `app`: Default first, then the app's own list by its
/// own names. Each is a button the keyboard reaches; the list scrolls past the menu's height.
fn agent_model_column(
    state: &AppState,
    app: &str,
    palette: DockPalette,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let kind = agent_kind_key(app);
    let chosen = chosen_model(state, app).map(|m| m.id);
    let listed = state
        .agent_model_lists
        .get(kind)
        .map(|list| list.models.clone())
        .unwrap_or_default();
    let choices = std::iter::once((None, "Default".to_string(), false)).chain(
        listed
            .into_iter()
            .map(|m| (Some(m.id), m.name, m.watches_video)),
    );
    let ring = theme.sapphire_ink.opacity(0.14);
    let mut column = div()
        .id("nv-ag-models")
        .flex()
        .flex_col()
        .gap(px(2.0))
        .size_full()
        .overflow_y_scroll()
        .pr(px(6.0));
    for (index, (model, name, watches_video)) in choices.enumerate() {
        let active = model == chosen;
        let cb = on_event.cloned();
        let app = app.to_string();
        let mut item = div()
            .id(ElementId::Name(SharedString::from(format!(
                "nv-agm-{index}"
            ))))
            .role(gpui::Role::RadioButton)
            .aria_label(name.clone())
            .aria_selected(active)
            .relative()
            .flex_shrink_0()
            .h(px(30.0))
            .px(px(11.0))
            .rounded(px(10.0))
            .text_color(if active {
                theme.sapphire_ink
            } else {
                palette.ink
            })
            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
            .font_weight(FontWeight::MEDIUM)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |s| s.bg(ring))
            .child(crate::components::control_wash(10.0, false, theme))
            .on_click(move |_, _, _| {
                if let Some(h) = &cb {
                    h(StageEvent::SelectAgentModel {
                        app: app.clone(),
                        model: model.clone(),
                    });
                }
            });
        item = picked_option(item, active, false, palette, theme);
        let active_note_ink = option_ink(palette, theme).1.opacity(0.75);
        let video_note = watches_video.then(|| {
            div()
                .flex_shrink_0()
                .text_size(px(11.0))
                .text_color(if active {
                    active_note_ink
                } else {
                    palette.ink_muted
                })
                .child("Video")
        });
        column = column.child(
            item.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(option_words(active, 0.0, palette, theme, move |_| {
                        vec![
                            div()
                                .min_w_0()
                                .truncate()
                                .child(name.clone())
                                .into_any_element(),
                        ]
                    })),
            )
            .children(video_note),
        );
    }
    column
}

/// The prompt box: the words on top, then footage, tools, shape, agent and START.
/// Its height eases when the file row comes or goes.
#[allow(clippy::too_many_arguments)]
fn render_prompt_card(
    state: &AppState,
    placeholder: &str,
    card_w: f32,
    card_h: f32,
    popover_t: f32,
    tools: f32,
    flying: Option<&str>,
    palette: DockPalette,
    over_picture: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> crate::motion::Tween {
    let roomy = card_w >= 700.0;
    let (attach, open_tools) = (on_event.cloned(), on_event.cloned());
    let named = if roomy {
        TOOLS_NAMED
    } else if card_w >= 520.0 {
        1
    } else {
        0
    };
    let mut left = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            cinema::button(
                "nv-attach",
                if card_w < 480.0 { "Add" } else { "Add footage" },
                theme,
            )
            .spoken("Add footage")
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if let Some(h) = &attach {
                    h(StageEvent::AttachFile);
                }
            }),
        )
        .children(picked_tools(state, named, flying, theme, on_event));
    // On the tools page the picked tools stand where this button was.
    if tools < 0.5 || state.chat_tools.is_empty() {
        left = left.child(
            cinema::button("nv-tools", "Tools", theme)
                .lit(tools)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if let Some(h) = &open_tools {
                        h(StageEvent::OpenHomeTools);
                    }
                }),
        );
    }
    let left = left.child(menu_button(
        "nv-format-pill",
        shape_word(&state.new_video_aspect).to_string(),
        format!(
            "Shape: {} {}, {} frames a second",
            state.new_video_aspect, state.new_video_resolution, state.new_video_fps
        ),
        NewVideoPopover::Format,
        state,
        popover_t,
        theme,
        on_event,
    ));
    let agent = agent_words(state);
    let right = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(12.0))
        .child(menu_button(
            "nv-agent-pill",
            agent.clone(),
            format!("Agent: {agent}"),
            NewVideoPopover::Agent,
            state,
            popover_t,
            theme,
            on_event,
        ))
        .child(start_video_button(state, theme, on_event));

    let card = cinema::slab(SlabTone::Shade, theme)
        .id("nv-card")
        .relative()
        .rounded(px(20.0))
        .w(px(card_w))
        // Over the picture the box is nearly solid, so its words never stand on raindrops.
        .when(over_picture, |el| el.bg(hexa(0x0c1117f2)))
        .p(px(12.0))
        .font_family(fonts.ui_sans.clone())
        .flex()
        .flex_col()
        // A click in the box is not a click on the background behind it.
        .on_click(|_, _, cx| cx.stop_propagation())
        // Notes where the prompt box is: a new video grows out of it (`shell.rs`).
        .child(crate::motion::remember_place(
            crate::shell::HOME_PROMPT_PLACE,
        ))
        .child(render_prompt_input_box(
            state,
            placeholder,
            palette,
            theme,
            prompt_focused,
            on_focus_prompt,
        ))
        .child(attachments_row(state, theme, on_event))
        .child(
            div()
                .w_full()
                .h(px(44.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(left)
                .child(right),
        );
    tween("nv-card-h", card_h, move |h| card.h(px(h)))
}

/// Start. Its light comes up once there is a prompt or footage; before that a press puts the
/// caret in the prompt.
fn start_video_button(
    state: &AppState,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> impl IntoElement + use<> {
    let cb = on_event.cloned();
    crate::ui_rules::claim_control(crate::ui_rules::ControlRole::NewVideoAction, "nv-submit");
    cinema::button("nv-submit", "Start", theme)
        .size(ButtonSize::Large)
        .width(108.0)
        .lit(if start_ready(state) { 0.85 } else { 0.0 })
        .on_click(move |_, _, _| {
            if let Some(handler) = &cb {
                handler(StageEvent::SubmitNewVideo);
            }
        })
}

/// A new video can start once there is a prompt or footage.
fn start_ready(state: &AppState) -> bool {
    !state.new_video_prompt.trim().is_empty() || !state.new_video_attachments.is_empty()
}

/// The files row of the prompt card. It fades in with the first file and out with the last
/// (keeping the names it showed), while the card eases its height.
fn attachments_row(
    state: &AppState,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> crate::motion::PresenceKeep<Vec<String>> {
    let names =
        (!state.new_video_attachments.is_empty()).then(|| state.new_video_attachments.clone());
    let on_event = on_event.cloned();
    let theme = *theme;
    presence_keep("nv-attachments", names, move |names, t| {
        attachment_chips(&names, &theme, on_event).opacity(t)
    })
}

/// The added files by name. A click on one takes it out.
fn attachment_chips(
    names: &[String],
    theme: &KinoTheme,
    on_event: Option<StageEventHandler>,
) -> Div {
    let mut row = div()
        .w_full()
        .h(px(FILES_H))
        .flex_shrink_0()
        .overflow_hidden()
        .flex()
        .items_start()
        .gap(px(6.0));
    for (idx, path) in names.iter().enumerate() {
        let cb = on_event.clone();
        let name = std::path::Path::new(path)
            .file_name()
            .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
        // Each chip fades and rises in once, when its file is added.
        row = row.child(
            entrance(
                ElementId::Name(format!("nv-att-in-{path}").into()),
                div().child(
                    cinema::button(
                        ElementId::Name(format!("nv-att-{idx}").into()),
                        name.clone(),
                        theme,
                    )
                    .size(ButtonSize::Small)
                    .spoken(format!("Take {name} out"))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        if let Some(h) = &cb {
                            h(StageEvent::RemoveAttachment(idx));
                        }
                    }),
                ),
            )
            .duration(MotionSpec::ITEM_ENTER)
            .rise(MotionSpec::ITEM_RISE_PX),
        );
    }
    row
}

/// Where a prompt-card menu opens: under the card (distance from the top of the stage) or, on a
/// short window, above it (distance from the bottom).
#[derive(Clone, Copy)]
enum PopoverPlace {
    Below(f32),
    Above(f32),
}

/// Renders the floating anchored Liquid Glass popover (`Format` / `FPS` / `Agent`) inside an
/// `.absolute().inset_0()` layer with full click-outside dismissal so opening a popover never
/// shifts the hero or dock inline.
#[allow(clippy::too_many_arguments)]
fn render_floating_popover_layer(
    state: &AppState,
    window_w: f32,
    place: PopoverPlace,
    (card_left, card_right): (f32, f32),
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
    let rise_px = (1.0 - t) * 8.0;
    let sheet_el = render_active_popover(state, palette, theme, fonts, on_event)?
        // Where the open menu sits, for the steady-menu check in `tests/headless_render.rs`.
        .child(crate::motion::remember_place(format!(
            "steady:{:?}",
            state.new_video_popover
        )));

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
                    .left(px(card_left))
                    .right(px((window_w - card_right).max(0.0)))
                    .map(|el| match place {
                        PopoverPlace::Below(top) => el.top(px(top - rise_px)),
                        PopoverPlace::Above(bottom) => el.bottom(px(bottom - rise_px)),
                    })
                    .flex()
                    .map(|el| {
                        // The agent picker sits at the right end of the control row.
                        if state.new_video_popover == NewVideoPopover::Agent {
                            el.justify_end()
                        } else {
                            el.justify_start()
                        }
                    })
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

/// Matte look: an option in a Home menu is a plain word, and the chosen one sits on a quiet
/// fill. No outline on either.
fn matte_option(item: Stateful<Div>, active: bool, palette: DockPalette) -> Stateful<Div> {
    if active {
        item.text_color(palette.ink)
    } else {
        item.text_color(palette.ink_mid)
    }
}

/// Gives a menu option its fill for either look, eased over `STATE_TONE` when it is picked or
/// unpicked. `quiet_box`: an unpicked option shows a faint pill with an outline (else nothing).
fn picked_option(
    item: Stateful<Div>,
    active: bool,
    quiet_box: bool,
    palette: DockPalette,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let theme = *theme;
    let quiet = quiet_box.then_some((palette.pill_bg, palette.pill_border));
    let fill = tween_on("picked-fill", active, move |t| {
        picked_fill(t, active, quiet, 10.0, palette, theme)
    });
    if crate::theme::matte_look() {
        matte_option(item, active, palette).child(fill)
    } else if active {
        item.child(fill)
    } else if quiet_box {
        item.bg(palette.pill_bg)
            .border_1()
            .border_color(palette.pill_border)
            .child(fill)
            .child(palette.wash(10.0))
    } else {
        item.child(fill).child(palette.wash(10.0))
    }
}

/// Quiet and picked ink of a menu option's words, for the current look.
fn option_ink(palette: DockPalette, theme: &KinoTheme) -> (Hsla, Hsla) {
    if crate::theme::matte_look() {
        (palette.ink_mid, palette.ink)
    } else {
        (palette.ink, theme.sapphire_ink)
    }
}

/// A menu option's words and marks, eased with its picked state.
fn option_words(
    active: bool,
    gap: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    content: impl Fn(f32) -> Vec<AnyElement> + 'static,
) -> crate::motion::Tween {
    let ink = option_ink(palette, theme);
    tween_on("picked-ink", active, move |t| {
        picked_ink(
            t,
            gap,
            ink,
            (FontWeight::MEDIUM, FontWeight::SEMIBOLD),
            content,
        )
    })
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
                let fg = if active {
                    theme.sapphire_ink
                } else {
                    palette.ink
                };

                let mut item = div()
                    .id(ElementId::Name(SharedString::from(format!("nv-asp-{asp}"))))
                    .control(gpui::Role::RadioButton, format!("Shape {asp}"), theme)
                    .aria_selected(active)
                    .relative()
                    .h(px(32.0))
                    .px(px(11.0))
                    .rounded(px(10.0))
                    .text_color(fg)
                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .child(crate::components::control_wash(10.0, false, theme))
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb {
                            h(StageEvent::SelectAspect(val.clone()));
                        }
                    });
                item = picked_option(item, active, true, palette, theme);
                let (quiet_icon, lit_icon) = (palette.ink_mid, theme.sapphire_ink);
                aspect_row = aspect_row.child(item.child(option_words(
                    active,
                    5.0,
                    palette,
                    theme,
                    move |t| {
                        vec![
                            aspect_icon_mark(asp, mix(quiet_icon, lit_icon, t)).into_any_element(),
                            asp.into_any_element(),
                        ]
                    },
                )));
            }

            let mut res_row = div().flex().flex_row().flex_wrap().gap(px(6.0));
            for res in resolutions {
                let active = state.new_video_resolution.eq_ignore_ascii_case(res);
                let cb = on_event.cloned();
                let val = res.to_string();
                let fg = if active {
                    theme.sapphire_ink
                } else {
                    palette.ink
                };

                let mut item = div()
                    .id(ElementId::Name(SharedString::from(format!("nv-res-{res}"))))
                    .control(gpui::Role::RadioButton, res, theme)
                    .aria_selected(active)
                    .relative()
                    .h(px(32.0))
                    .px(px(13.0))
                    .rounded(px(10.0))
                    .text_color(fg)
                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(crate::components::control_wash(10.0, false, theme))
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb {
                            h(StageEvent::SelectResolution(val.clone()));
                        }
                    });
                item = picked_option(item, active, true, palette, theme);
                res_row = res_row.child(item.child(option_words(
                    active,
                    0.0,
                    palette,
                    theme,
                    move |_| vec![res.into_any_element()],
                )));
            }

            let rates: [u32; 5] = [24, 25, 30, 50, 60];
            let mut fps_row = div().flex().flex_row().flex_wrap().gap(px(6.0));
            for fps in rates {
                let active = state.new_video_fps == fps;
                let cb = on_event.cloned();
                let fg = if active {
                    theme.sapphire_ink
                } else {
                    palette.ink
                };

                let mut item = div()
                    .id(ElementId::Name(SharedString::from(format!("nv-fps-{fps}"))))
                    .control(
                        gpui::Role::RadioButton,
                        format!("{fps} frames per second"),
                        theme,
                    )
                    .aria_selected(active)
                    .relative()
                    .h(px(32.0))
                    .px(px(13.0))
                    .rounded(px(10.0))
                    .text_color(fg)
                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(crate::components::control_wash(10.0, false, theme))
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb {
                            h(StageEvent::SelectFps(fps));
                        }
                    });
                item = picked_option(item, active, true, palette, theme);
                fps_row = fps_row.child(item.child(option_words(
                    active,
                    0.0,
                    palette,
                    theme,
                    move |_| vec![format!("{fps} fps").into_any_element()],
                )));
            }

            Some(
                menu_shell(theme, palette, 18.0)
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(aspect_row)
                    .child(res_row)
                    .child(fps_row),
            )
        }
        NewVideoPopover::Agent => {
            let apps = ["Auto", "Claude Code", "Codex", "Antigravity"];
            let ring = theme.sapphire_ink.opacity(0.14);
            let mut list = div().flex().flex_col().gap(px(4.0)).w(px(244.0));
            for app in apps {
                let active = state.settings.selected_agent_app.eq_ignore_ascii_case(app);
                let cb = on_event.cloned();
                let val = app.to_string();
                let fg = if active {
                    theme.sapphire_ink
                } else {
                    palette.ink
                };

                let mut row = div()
                    .id(ElementId::Name(SharedString::from(format!("nv-ag-{app}"))))
                    .role(gpui::Role::RadioButton)
                    .aria_label(app)
                    .aria_selected(active)
                    .relative()
                    .h(px(34.0))
                    .px(px(11.0))
                    .rounded(px(10.0))
                    .text_color(fg)
                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .child(crate::components::control_wash(10.0, false, theme))
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb {
                            h(StageEvent::SelectNewVideoAgent(val.clone()));
                        }
                    });
                // Resting the pointer on an app, or Right on it from the keyboard, shows its
                // models (Auto shows Claude Code's: it starts Claude Code).
                let (cb_hover, cb_key) = (on_event.cloned(), on_event.cloned());
                let (hover_for, key_for) = (app.to_string(), app.to_string());
                row = row
                    .tab_index(0)
                    .focus_visible(move |s| s.bg(ring))
                    .on_hover(move |hovered, _, _| {
                        if let (true, Some(h)) = (*hovered, &cb_hover) {
                            h(StageEvent::PointAgentModels(hover_for.clone()));
                        }
                    })
                    // Right is bound to the workspace's StepForward, and bindings run
                    // before key listeners, so the focused row takes that action.
                    .on_action(move |_: &crate::state::StepForward, _, cx| match &cb_key {
                        Some(h) => h(StageEvent::ShowAgentModels(key_for.clone())),
                        None => cx.propagate(),
                    });

                row = picked_option(row, active, false, palette, theme);
                let (quiet_icon, lit_icon) = (palette.ink_mid, theme.sapphire_ink);
                let (quiet_note, lit_note) = (palette.ink_muted, theme.sapphire_ink.opacity(0.85));

                list = list.child(
                    row.child(option_words(active, 8.0, palette, theme, move |t| {
                        vec![
                            agent_app_mark(app, mix(quiet_icon, lit_icon, t)).into_any_element(),
                            app.into_any_element(),
                        ]
                    }))
                    // "Active" fades with the pick instead of popping in or out.
                    .child(tween_on("picked-note", active, move |t| {
                        let t = settle(t);
                        div()
                            .text_size(px(11.0))
                            .text_color(if t >= 1.0 {
                                lit_note
                            } else {
                                mix(quiet_note, lit_note, t).opacity(t)
                            })
                            .child(if t > 0.0 { "Active" } else { "" })
                    })),
                );
            }

            let cb_mcp = on_event.cloned();
            list = list.child(
                div()
                    .id("nv-ag-mcp")
                    .control(gpui::Role::Button, "Set up another agent", theme)
                    .mt(px(4.0))
                    .h(px(32.0))
                    .px(px(11.0))
                    .rounded(px(10.0))
                    .when(!crate::theme::matte_look(), |el| {
                        el.bg(palette.pill_bg)
                            .border_1()
                            .border_color(palette.pill_border)
                    })
                    .text_color(palette.ink_mid)
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(palette.wash(10.0))
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb_mcp {
                            h(StageEvent::OpenMcpSettings);
                        }
                    })
                    .child("Set up another agent..."),
            );

            // The pointed-at app's models sit on the left, so the app list never moves under
            // the pointer (the menu is held to the card's right edge). The menu keeps one size
            // for every app: the model column and the effort row always hold their room, and
            // their contents cross-fade from one app's to the next.
            let selected = state.settings.selected_agent_app.clone();
            let shown = state.new_video_model_app.clone().unwrap_or(selected);
            let shown_kind = agent_kind_key(&shown);
            let mut model_layers = Vec::new();
            let mut effort_layers = Vec::new();
            for (kind, name) in AGENT_KINDS {
                let app = if kind == shown_kind {
                    shown.as_str()
                } else {
                    name
                };
                model_layers.push((
                    kind,
                    agent_model_column(state, app, palette, theme, on_event).into_any_element(),
                ));
                effort_layers.push((
                    kind,
                    agent_effort_row(state, app, palette, theme, on_event)
                        .map(IntoElement::into_any_element),
                ));
            }
            let models = div()
                .relative()
                .flex_1()
                .min_w_0()
                .mr(px(6.0))
                .border_r_1()
                .border_color(palette.pill_border)
                .child(cross_fade_layers(
                    "nv-ag-models-fade",
                    shown_kind,
                    model_layers
                        .into_iter()
                        .map(|(k, l)| (k, Some(l)))
                        .collect(),
                ));
            let efforts =
                div()
                    .relative()
                    .h(px(AGENT_EFFORT_H))
                    .mt(px(8.0))
                    .child(cross_fade_layers(
                        "nv-ag-effort-fade",
                        shown_kind,
                        effort_layers,
                    ));
            // The note keeps its row for every model, so picking one never resizes the menu.
            let watches = chosen_model(state, &shown).is_some_and(|m| m.watches_video);
            let watch_note = div()
                .h(px(AGENT_NOTE_H))
                .px(px(6.0))
                .child(crate::motion::presence(
                    "nv-ag-watch-note",
                    watches,
                    move |t| {
                        div()
                            .pt(px(6.0))
                            .opacity(t)
                            .text_size(px(11.0))
                            .text_color(palette.ink_muted)
                            .child("Can view video and audio")
                    },
                ));
            let cb_mode = on_event.cloned();
            let mode_tabs = crate::swarm_sheet::render_mode_tabs(
                "nv-mode",
                state.swarm_mode,
                palette.dark_surface,
                theme,
                fonts,
                move |ev, _, _| {
                    if let Some(h) = &cb_mode {
                        h(StageEvent::Swarm(ev));
                    }
                },
            );
            let shell = menu_shell(theme, palette, 18.0)
                .w(px(AGENT_MENU_W))
                .h(px(AGENT_MENU_H))
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(mode_tabs);
            if state.swarm_mode {
                let cb_swarm = on_event.cloned();
                Some(shell.child(div().flex_1().min_h(px(0.0)).w_full().child(
                    crate::swarm_sheet::render_swarm_team_editor(
                        "nv-swarm",
                        state,
                        palette.dark_surface,
                        theme,
                        fonts,
                        260.0,
                        move |ev, _, _| {
                            if let Some(h) = &cb_swarm {
                                h(StageEvent::Swarm(ev));
                            }
                        },
                    ),
                )))
            } else {
                Some(
                    shell.child(
                        div()
                            .flex_1()
                            .min_h(px(0.0))
                            .flex()
                            .flex_col()
                            .child(div().flex().flex_row().child(models).child(list))
                            .child(efforts)
                            .child(watch_note),
                    ),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_card_grows_a_line_at_a_time_up_to_its_cap() {
        let short = "a short idea";
        assert_eq!(prompt_extra_height(short, 895.0, 500.0), 0.0);
        // The owner's three-line prompt, with a link that wraps after `/`.
        let three = "make a 30 second trailer for my project kino (this editor). record b-roll. \
            use https://www.youtube.com/watch?v=KLCxwlMBoOE&list=RDKLCxwlMBoOE&start_radio=1&t=1026s \
            (scorned-rawthang) for the trailer music. make sure it is hella well edited and cool as shit";
        assert_eq!(prompt_wrapped_lines(three, 895.0), 3);
        assert_eq!(prompt_extra_height(three, 895.0, 500.0), PROMPT_LINE_H);
        // Long prompts stop at the cap, and never past the room below the card.
        let long = three.repeat(4);
        assert_eq!(
            prompt_extra_height(&long, 895.0, 500.0),
            4.0 * PROMPT_LINE_H
        );
        let room = 2.5 * PROMPT_LINE_H;
        assert_eq!(prompt_extra_height(&long, 895.0, room), 2.0 * PROMPT_LINE_H);
        assert_eq!(prompt_wrapped_lines("one\ntwo\n", 895.0), 3);
    }

    #[test]
    fn effort_slider_keeps_default_quiet_and_heats_up_with_each_level() {
        let quiet = hex(0x888888);
        assert_eq!(effort_tone_at(0.0, 5.0, quiet, true), quiet);
        // Low, Medium, High, XHigh, Max: each hotter (further round the hue wheel).
        let hues: Vec<f32> = (1..=5)
            .map(|p| effort_tone_at(p as f32, 5.0, quiet, true).h)
            .collect();
        assert!(hues.windows(2).all(|w| w[1] > w[0]), "{hues:?}");
        // One level only: picked, it leaves the quiet ink for the first effort color.
        assert_eq!(
            effort_tone_at(1.0, 1.0, quiet, true),
            effort_tone(0.0, true)
        );
    }

    #[test]
    fn lettering_fits_the_free_room_or_gives_way_to_type() {
        let (w, h) = lettering_size(1880.0, 520.0, 200.0, 840.0).unwrap();
        assert_eq!(h, 200.0);
        assert!((w / h - 1880.0 / 520.0).abs() < 0.001);
        // Too small to read, by width or by height, means plain type.
        assert_eq!(lettering_size(1880.0, 520.0, 200.0, 240.0), None);
        assert_eq!(lettering_size(1880.0, 520.0, 60.0, 840.0), None);
    }

    #[test]
    fn home_offers_real_tools_and_keeps_its_prompt_in_the_window() {
        assert!(
            HOME_TOOLS
                .iter()
                .all(|id| tool_browser::find_tool(id).is_some())
        );
        for (w, h) in [(1440.0, 940.0), (1280.0, 800.0), (800.0, 600.0)] {
            for (line, tools) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
                let at = home_layout(w, h, line, tools);
                assert!(
                    at.prompt_top + CARD_H <= h && at.prompt_w <= w,
                    "{w}x{h} {at:?}"
                );
            }
        }
    }

    #[test]
    fn start_needs_a_prompt_or_footage() {
        let mut state = AppState {
            new_video_prompt: "   ".into(),
            ..AppState::default()
        };
        assert!(!start_ready(&state));
        state.new_video_prompt = "a teaser".into();
        assert!(start_ready(&state));
    }
}
