//! Home: the first screen. One prompt card, a Start button, starter chips and the videos pill,
//! over the chosen Home stage backdrop.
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

use crate::components::{
    CrystalTone, OpticalMaterial, agent_app_mark, aspect_icon_mark, chevron_down_mark,
    chevron_up_mark, optical_surface_backdrop, picked_weight, steady_weight, steady_words,
};
use crate::input::render_editable_multiline;
use crate::motion::{
    MotionSpec, Spark, entrance, key_fade, mix, presence, presence_keep, spark_canvas, text_swap,
    tween, tween_on, wipe,
};
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{
    AgentModelChoice, AppState, NewVideoPopover, StageBackgroundMode, StageMotionMode,
    stage_theme_by_id,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex, hexa};

/// Five curated starter chips for Unified Home, named like the tools in the tool browser.
pub const NEW_VIDEO_STARTERS: [&str; 5] = [
    "3D scene",
    "Hand-drawn",
    "Screen recording",
    "Cut-out",
    "Vector animation",
];

/// The prompt after a starter chip is clicked. A starter fills an empty prompt or swaps another
/// starter's text; words the person typed themselves are kept, with the starter added after.
pub fn prompt_with_starter(prompt: &str, starter: &str) -> String {
    let starter_text = starter_prompt_text(starter);
    let typed = prompt.trim();
    let typed_is_starter = NEW_VIDEO_STARTERS
        .iter()
        .any(|s| starter_prompt_text(s) == typed);
    if typed.is_empty() || typed_is_starter {
        starter_text.to_string()
    } else if typed.contains(starter_text) {
        typed.to_string()
    } else {
        format!("{typed} {starter_text}")
    }
}

/// Crafted prompt starters applied when clicking a starter chip (preserving user draft text).
pub fn starter_prompt_text(label: &str) -> &'static str {
    match label {
        "3D scene" => "3D product reveal with smooth camera orbit and soft studio lighting",
        "Hand-drawn" => "Hand-drawn ink frame-by-frame motion piece with organic paper texture",
        "Screen recording" => {
            "Clean product walkthrough from a screen recording with tight zooms and callouts"
        }
        "Cut-out" => "Cut out the foreground subject and layer bold kinetic type behind it",
        "Vector animation" => {
            "Crisp animated vector sequence with spring-driven motion and clean timing"
        }
        _ => "Crisp motion design sequence with intentional pacing and clear typography",
    }
}

const MAX_CACHED_STAGE_THEMES: usize = 24;
/// Height of every chip inside the prompt card.
const DOCK_CTRL_H: f32 = 32.0;
/// Prompt card size at full width.
const CARD_MAX_W: f32 = 760.0;
const CARD_H: f32 = 126.0;
/// One line of the prompt's 16 px text.
const PROMPT_LINE_H: f32 = 22.5;
/// The prompt box shows this many lines before its words scroll.
const PROMPT_MAX_LINES: usize = 6;
/// A little wider than the average letter of the 16 px prompt type, so the guess never falls short.
const PROMPT_CHAR_W: f32 = 7.4;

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

/// The Start button's width in the card's control row: the word alone, no icon.
const START_W: f32 = 62.0;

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
                dark_surface: true,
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
                dark_surface: theme.mode == crate::theme::ThemeMode::Dark,
                ink: theme.dock_ink,
                ink_mid: theme.dock_ink_mid,
                ink_muted: theme.dock_ink_muted,
                pill_bg: theme.dock_pill_bg,
                pill_hover: theme.dock_pill_hover,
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
    let edge = height as f32 * 0.55;
    let (w, h) = (width as usize, height as usize);
    crate::light_field::melt_edges(&mut bgra, w, h, false, true, 0.0, edge);
    let image = crate::shell::bgra_to_render_image(width, height, bgra)?;
    *kept = Some((poster.id, image.clone()));
    Some(image)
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
    let ambient_shows = allow_motion && ambient_surface.is_some();
    let palette = DockPalette::for_stage(has_backdrop, theme);

    let pad_x = if width < 680.0 { 16.0 } else { 32.0 };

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
                .child(img(poster).size_full().object_fit(ObjectFit::Cover)),
        );
    }

    // Backdrop layer 2: live ambient Blender loop when motion is enabled.
    if allow_motion && let Some(surface_el) = ambient_surface {
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .child(surface_el),
        );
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
            // Over the light nothing darkens the bottom; a whole picture needs it for the words.
            .when(!dark || ambient_shows, |el| {
                el.child(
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
                )
            });
    }

    let avail_w = (width - pad_x * 2.0).max(300.0);
    let small_h = height < 620.0;
    let vault_h = if small_h { 48.0 } else { 60.0 };
    let vault_bottom = if small_h { 16.0 } else { 34.0 };

    let card_w = avail_w.min(CARD_MAX_W);
    let card_h = CARD_H
        + if state.new_video_attachments.is_empty() {
            0.0
        } else {
            36.0
        };
    // The group is placed for the card without its files row. The card eases to `card_h` on its
    // own (`nv-card-h`), so adding a file grows it downward and nothing above it jumps.
    let composer_h = CARD_H;
    let chips_h = if avail_w < 660.0 { 76.0 } else { 34.0 };
    let chips_gap = if small_h { 16.0 } else { 30.0 };

    let tagline_chars = assets.tagline.chars().count().max(1) as f32;
    let hero_size = (width * 0.054)
        .min(avail_w / (tagline_chars * 0.58))
        .clamp(30.0, 78.0);

    // Vertical placement: the group sits a little above the middle of the free area.
    let top_limit = Geometry::TOPBAR_H + 16.0;
    let bottom_limit = height - vault_bottom - vault_h - 20.0;
    let room = bottom_limit - top_limit;
    let show_chips = room >= composer_h + chips_gap + chips_h;
    let below_h = composer_h + if show_chips { chips_gap + chips_h } else { 0.0 };

    // The theme's drawn lettering, when it has one and a backdrop to sit on (its ink is
    // light). It takes the height the window can spare; too little room falls back to type.
    let lettering = assets
        .hero
        .clone()
        .filter(|_| has_backdrop)
        .and_then(|image| {
            let size = image.size(0);
            let (w, h) = lettering_size(
                size.width.0 as f32,
                size.height.0 as f32,
                height,
                room - below_h - 20.0,
                avail_w,
            )?;
            Some((image, w, h))
        });
    let hero_h = match &lettering {
        Some((_, _, h)) => *h,
        None => hero_size * 1.3,
    };
    let show_hero = room >= below_h + hero_h + 20.0;
    let hero_gap = if room >= below_h + hero_h + 62.0 {
        (height * 0.069).clamp(20.0, 62.0)
    } else {
        20.0
    };
    let group_h = below_h + if show_hero { hero_h + hero_gap } else { 0.0 };
    let group_top = top_limit + ((room - group_h) * 0.4).max(0.0);
    let composer_top = group_top + if show_hero { hero_h + hero_gap } else { 0.0 };

    // A long prompt grows the card downward, a line at a time, so nothing above it moves.
    // Past the lines that fit, the words scroll inside the box.
    let below_card = if show_chips { chips_gap + chips_h } else { 0.0 };
    let spare = (bottom_limit - composer_top - card_h - below_card).max(0.0);
    let card_h = card_h + prompt_extra_height(&state.new_video_prompt, card_w - 44.0, spare);

    // A soft dark band behind the prompt and the starters: bright streaks in a photo must
    // not cross the words. It fades to nothing above and below, so it has no edge.
    if has_backdrop {
        let band_top = composer_top - 70.0;
        let band_h = below_h + 140.0;
        let dark = hexa(0x05070c8c);
        let clear = hexa(0x05070c00);
        let half = |top: f32, from: Hsla, to: Hsla| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(top))
                .h(px(band_h * 0.5))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(from, 0.0),
                    linear_color_stop(to, 1.0),
                ))
        };
        root = root.child(half(band_top, clear, dark)).child(half(
            band_top + band_h * 0.5,
            dark,
            clear,
        ));
    }

    let mut group = div()
        .absolute()
        .left(px(pad_x))
        .right(px(pad_x))
        .top(px(group_top))
        .flex()
        .flex_col()
        .items_center();

    if show_hero {
        let hero_el = match lettering {
            Some((image, w, h)) => div()
                .w(px(w))
                .h(px(h))
                .child(img(image).size_full().object_fit(ObjectFit::Contain)),
            None => render_hero_wording(
                &assets.tagline,
                hero_size,
                hero_h,
                has_backdrop,
                theme,
                fonts,
            ),
        };
        group = group.child(hero_el.mb(px(hero_gap)));
    }

    let card = render_prompt_card(
        state,
        &assets.placeholder,
        card_w,
        card_h,
        popover_t,
        palette,
        theme,
        fonts,
        prompt_focused,
        on_focus_prompt,
        on_event,
    );
    group = group.child(card);

    if show_chips {
        group = group.child(
            render_starters_rail(state, palette, theme, fonts, on_event)
                .mt(px(chips_gap))
                .max_w(px(avail_w.min(CARD_MAX_W + 80.0))),
        );
    }
    root = root.child(group);

    // Easter-egg unlock confirmation chip
    if let Some(banner) = &state.stage_unlock_banner {
        let cb = on_event.cloned();
        let chip_mat = OpticalMaterial::LiquidGlass {
            sheet: false,
            over_stage: has_backdrop,
        };
        root = root.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(top_limit))
                .flex()
                .justify_center()
                .child(
                    entrance(
                        "nv-unlock-in",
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
                            .child(crate::components::control_wash(999.0, true, theme))
                            .child(banner.clone()),
                    )
                    .duration(MotionSpec::ITEM_ENTER)
                    .rise(MotionSpec::ITEM_RISE_PX),
                ),
        );
    }

    // The videos pill rests at the bottom; it fades away while the videos panel is open.
    let pill = render_vault_pull_pill(
        state,
        (avail_w).min(332.0),
        vault_h,
        palette,
        theme,
        fonts,
        on_event,
    );
    root = root.child(presence(
        "home-vault-pill",
        !state.home_vault_open,
        move |t| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(vault_bottom))
                .flex()
                .justify_center()
                .when(t < 1.0, |el| el.opacity(t))
                .child(pill)
        },
    ));

    // Format, frame rate and agent pickers drop from the prompt card's control row, under the
    // control that opened them. On a window too short for that they open above the card.
    let card_left = ((width - card_w) * 0.5).max(pad_x);
    let menu_top = composer_top + card_h + 8.0;
    // The agent menu is taller than the others; it needs its whole height below the card.
    let menu_h = match state.new_video_popover {
        NewVideoPopover::Agent => AGENT_MENU_H,
        _ => 190.0,
    };
    let place = if menu_top + menu_h <= height {
        PopoverPlace::Below(menu_top)
    } else {
        PopoverPlace::Above((height - composer_top + 12.0).max(16.0))
    };
    if let Some(popover_layer) = render_floating_popover_layer(
        state,
        width,
        place,
        (card_left, card_left + card_w),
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

/// Width and height to draw a theme's lettering at: a quarter of the window's height, never
/// more than the free height or the free width allow. `None` when it would be too small to
/// read, so plain type is used instead.
fn lettering_size(
    image_w: f32,
    image_h: f32,
    window_h: f32,
    free_h: f32,
    free_w: f32,
) -> Option<(f32, f32)> {
    if image_w < 1.0 || image_h < 1.0 {
        return None;
    }
    let aspect = image_w / image_h;
    let h = (window_h * 0.25)
        .clamp(110.0, 210.0)
        .min(free_h)
        .min(free_w / aspect);
    (h >= 84.0).then_some((h * aspect, h))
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

/// The pill at the bottom of Home that opens the videos panel: three stacked frames, the
/// count, and an up chevron.
fn render_vault_pull_pill(
    state: &AppState,
    pill_w: f32,
    pill_h: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let active_count = state.projects.iter().filter(|p| !p.trashed).count();
    if !state.home_vault_open {
        crate::ui_rules::claim_control(
            crate::ui_rules::ControlRole::ProjectPicker,
            "home-vault-pill",
        );
    }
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

    let matte = crate::theme::matte_look();
    let (back_fill, mid_fill, front_top, front_bot) = if matte {
        (
            palette.ink.opacity(0.10),
            palette.ink.opacity(0.18),
            palette.ink.opacity(0.34),
            palette.ink.opacity(0.34),
        )
    } else if palette.over_stage {
        (
            hexa(0x131926e0),
            hexa(0x1b2436eb),
            hexa(0x2a3a55f0),
            hexa(0x101828f0),
        )
    } else {
        (
            theme.metal_bottom,
            theme.metal_top,
            theme.auro_sapphire_top,
            theme.auro_sapphire_bottom,
        )
    };
    let (rim_back, rim_mid, rim_front) = if matte {
        let clear = gpui::transparent_black();
        (clear, clear, clear)
    } else if palette.over_stage {
        (hexa(0xffffff44), hexa(0xffffff66), hexa(0xffffff99))
    } else {
        (
            theme.glass_rim.opacity(0.65),
            theme.glass_rim.opacity(0.85),
            theme.auro_sapphire_rim,
        )
    };

    let fh = (pill_h - 24.0).clamp(22.0, 36.0);
    // The three frames show the newest videos' real pictures (front: the newest). A frame
    // with no picture yet, or no video behind it, stays a plain block.
    let newest = crate::projects::newest_videos(state, 3);
    let frame = |left: f32, inset: f32, fill: Hsla, rim: Hsla, slot: usize| {
        let (w, h) = ((fh - inset * 2.0) * 1.5, fh - inset * 2.0);
        let radius = if matte { 4.0 } else { 7.0 };
        let picture = newest
            .get(slot)
            .and_then(|video| crate::projects::poster_on_screen(video));
        div()
            .absolute()
            .left(px(left))
            .top(px(inset))
            .w(px(w))
            .h(px(h))
            .rounded(px(radius))
            .bg(fill)
            .border_1()
            .border_color(rim)
            .when_some(picture, |el, image| {
                el.bg(hex(0x0c0c0d)).child(
                    img(image)
                        .size_full()
                        .rounded(px(radius))
                        .object_fit(ObjectFit::Cover),
                )
            })
    };
    let stepped_frames = div()
        .w(px(fh * 1.5 + 40.0))
        .h(px(fh))
        .relative()
        .flex_shrink_0()
        .child(frame(0.0, 4.0, back_fill, rim_back, 2))
        .child(frame(18.0, 2.0, mid_fill, rim_mid, 1))
        .child(
            frame(40.0, 0.0, front_bot, rim_front, 0).when(newest.is_empty(), |el| {
                el.bg(linear_gradient(
                    160.0,
                    linear_color_stop(front_top, 0.0),
                    linear_color_stop(front_bot, 1.0),
                ))
            }),
        );

    div()
        .id("home-vault-pull-pill")
        .relative()
        .w(px(pill_w))
        .h(px(pill_h))
        .pl(px(12.0))
        .pr(px(22.0))
        .rounded(px(999.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .cursor_pointer()
        .on_click(move |_, _, _| {
            if let Some(handler) = &cb {
                handler(StageEvent::ToggleHomeVault);
            }
        })
        .child(optical_surface_backdrop(mat, 999.0, theme))
        .child(palette.wash(999.0))
        .child(stepped_frames)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(14.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.ink)
                        .whitespace_nowrap()
                        .child(label),
                )
                .child(chevron_up_mark(palette.ink_mid)),
        )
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

/// Starter chips under the prompt card. Clicking one fills the prompt with a starting idea.
fn render_starters_rail(
    state: &AppState,
    palette: DockPalette,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let mut rail = div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(if crate::theme::matte_look() { 4.0 } else { 8.0 }));

    for (idx, label) in NEW_VIDEO_STARTERS.iter().enumerate() {
        let active = state.new_video_selected_starter == Some(idx);
        let cb = on_event.cloned();
        let chosen = (*label).to_string();
        let matte = crate::theme::matte_look();
        let look = |active: bool| match (palette.over_stage, active) {
            _ if matte => (
                if active {
                    palette.ink.opacity(0.14)
                } else {
                    palette.ink.opacity(0.0)
                },
                gpui::transparent_black(),
                if active { palette.ink } else { palette.ink_mid },
            ),
            (true, true) => (hexa(0xffffff1e), hexa(0xffffff66), hex(0xffffff)),
            (true, false) => (hexa(0x090d1678), hexa(0xffffff24), hex(0xc5d2e6)),
            (false, true) => (palette.pill_hover, theme.fg2, theme.fg0),
            (false, false) => (palette.pill_bg, palette.pill_border, palette.ink_mid),
        };
        let (off, on) = (look(false), look(true));
        let ui_sans = fonts.ui_sans.clone();
        let words: &'static str = label;

        // The picked chip's fill, rim and ink ease between the two looks.
        rail = rail.child(tween_on(
            SharedString::from(format!("nv-starter-tone-{label}")),
            active,
            move |t| {
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "nv-starter-{idx}"
                    ))))
                    .h(px(if matte { 30.0 } else { 34.0 }))
                    .px(px(if matte { 11.0 } else { 15.0 }))
                    .rounded(px(if matte { 7.0 } else { 999.0 }))
                    .bg(mix(off.0, on.0, t))
                    .border_1()
                    .border_color(mix(off.1, on.1, t))
                    .text_color(mix(off.2, on.2, t))
                    .font_family(ui_sans)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(palette.wash(999.0))
                    .on_click(move |_, _, _| {
                        if let Some(handler) = &cb {
                            handler(StageEvent::SelectStarter(chosen.clone()));
                        }
                    })
                    .child(steady_words(
                        words,
                        picked_weight(t, (FontWeight::MEDIUM, FontWeight::SEMIBOLD)),
                        FontWeight::SEMIBOLD,
                    ))
            },
        ));
    }

    rail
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
    let content = render_editable_multiline(
        &state.new_video_prompt,
        placeholder,
        prompt_focused,
        palette.ink_mid,
        palette.ink,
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
        .px(px(10.0))
        .py(px(8.0))
        .text_color(palette.ink)
        .text_size(px(16.0))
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

/// A chip's lit amount: it rises with its menu's own fade (`lit` is the menu's open amount while
/// the menu is this chip's) and falls over `STATE_TONE` once the menu is closing or gone.
fn chip_glide<E: IntoElement>(
    id: &'static str,
    lit: f32,
    build: impl FnOnce(f32) -> E + 'static,
) -> crate::motion::Tween {
    tween(id, lit, build).durations(std::time::Duration::ZERO, MotionSpec::STATE_TONE)
}

/// One chip in the prompt card's bottom row. A chip whose picker is open lights up: `lit` is how
/// open that picker is (0 when it is another chip's or none), and the chip eases with it.
/// `content` builds the chip's words and marks from the eased amount.
fn card_chip(
    id: &'static str,
    active: bool,
    lit: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    content: impl Fn(f32) -> Vec<AnyElement> + 'static,
) -> Stateful<Div> {
    let matte = crate::theme::matte_look();
    let theme = *theme;
    let target = if active { lit } else { 0.0 };
    let fill = chip_glide("chip-fill", target, move |t| {
        picked_fill(
            t,
            active,
            Some((palette.pill_bg, palette.pill_border)),
            if matte { 7.0 } else { 999.0 },
            palette,
            theme,
        )
    });
    let (ink, weight) = if matte {
        (
            (palette.ink_mid, palette.ink),
            (FontWeight::MEDIUM, FontWeight::MEDIUM),
        )
    } else {
        (
            (palette.ink, theme.sapphire_ink),
            (FontWeight::MEDIUM, FontWeight::SEMIBOLD),
        )
    };
    let words = chip_glide("chip-ink", target, move |t| {
        picked_ink(t, 6.0, ink, weight, content)
    });
    if matte {
        // No pill: the words are the control. An open picker's chip gets a quiet fill.
        return div()
            .id(id)
            .relative()
            .h(px(DOCK_CTRL_H))
            .px(px(9.0))
            .rounded(px(7.0))
            .text_color(if active { palette.ink } else { palette.ink_mid })
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0()
            .cursor_pointer()
            .child(fill)
            .child(palette.wash(7.0))
            .child(words);
    }
    let mut chip = div()
        .id(id)
        .relative()
        .h(px(DOCK_CTRL_H))
        .px(px(12.0))
        .rounded(px(999.0))
        .text_color(if active {
            theme.sapphire_ink
        } else {
            palette.ink
        })
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .flex_shrink_0()
        .cursor_pointer();
    if active {
        chip = chip.child(fill);
    } else {
        chip = chip
            .bg(palette.pill_bg)
            .border_1()
            .border_color(palette.pill_border)
            .child(fill)
            .child(palette.wash(999.0));
    }
    chip.child(words)
}

fn attach_button(
    compact: bool,
    palette: DockPalette,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    card_chip("nv-attach", false, 0.0, palette, theme, move |_| {
        let mut parts = vec![
            div()
                .text_size(px(15.0))
                .text_color(palette.ink_mid)
                .child("+")
                .into_any_element(),
        ];
        if !compact {
            parts.push("Footage".into_any_element());
        }
        parts
    })
    .on_click(move |_, _, _| {
        if let Some(handler) = &cb {
            handler(StageEvent::AttachFile);
        }
    })
}

fn format_pill(
    state: &AppState,
    popover_t: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let active = state.new_video_popover == NewVideoPopover::Format;
    let (quiet_fg, lit_fg) = (palette.ink_mid, theme.sapphire_ink);
    let aspect = state.new_video_aspect.clone();
    let words = format!("{} {}", state.new_video_aspect, state.new_video_resolution);
    card_chip(
        "nv-format-pill",
        active,
        popover_t,
        palette,
        theme,
        move |t| {
            vec![
                aspect_icon_mark(&aspect, mix(quiet_fg, lit_fg, t)).into_any_element(),
                text_swap("nv-format-words", words.clone()).into_any_element(),
            ]
        },
    )
    .on_click(move |_, _, _| {
        if let Some(h) = &cb {
            h(StageEvent::ToggleNewVideoPopover(NewVideoPopover::Format));
        }
    })
}

fn fps_pill(
    state: &AppState,
    popover_t: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let active = state.new_video_popover == NewVideoPopover::Fps;
    let words = format!("{} fps", state.new_video_fps);
    card_chip(
        "nv-fps-pill",
        active,
        popover_t,
        palette,
        theme,
        move |_| vec![text_swap("nv-fps-words", words.clone()).into_any_element()],
    )
    .on_click(move |_, _, _| {
        if let Some(h) = &cb {
            h(StageEvent::ToggleNewVideoPopover(NewVideoPopover::Fps));
        }
    })
}

fn agent_pill(
    state: &AppState,
    popover_t: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    let active = state.new_video_popover == NewVideoPopover::Agent;
    let agent_name = if state.swarm_mode {
        "Swarm".to_string()
    } else if state
        .settings
        .selected_agent_app
        .eq_ignore_ascii_case("auto")
    {
        "Claude Code".to_string()
    } else {
        state.settings.selected_agent_app.clone()
    };
    let (quiet_fg, lit_fg) = (palette.ink_muted, theme.sapphire_ink.opacity(0.85));
    // The chosen model and level, muted after the app's name; nothing when the app uses its own.
    let model = if state.swarm_mode {
        let count = state.swarm_slots.len().clamp(
            crate::swarm_sheet::MIN_SWARM_SLOTS,
            crate::swarm_sheet::MAX_SWARM_SLOTS,
        );
        Some(format!("{count} agents"))
    } else {
        let app = &state.settings.selected_agent_app;
        let model = chosen_model(state, app).map(|m| m.name);
        let effort = chosen_effort(state, app).map(|e| effort_label(&e));
        match (model, effort) {
            (Some(name), Some(level)) => Some(format!("{name} {level}")),
            (name, level) => name.or(level),
        }
    };
    // Always there (empty when the app uses its own), so a new pick cross-fades and the pill's
    // width glides. An en space stands in for the row's gap before the muted words.
    let model = model.map(|m| format!("\u{2002}{m}")).unwrap_or_default();
    card_chip(
        "nv-agent-pill",
        active,
        popover_t,
        palette,
        theme,
        move |t| {
            vec![
                div()
                    .flex()
                    .flex_row()
                    .child(text_swap("nv-agent-words", agent_name.clone()))
                    .child(
                        div()
                            .text_color(quiet_fg)
                            .child(text_swap("nv-agent-model", model.clone())),
                    )
                    .into_any_element(),
                chevron_down_mark(mix(quiet_fg, lit_fg, t)).into_any_element(),
            ]
        },
    )
    .on_click(move |_, _, _| {
        if let Some(h) = &cb {
            h(StageEvent::ToggleNewVideoPopover(NewVideoPopover::Agent));
        }
    })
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

/// The prompt card: the text box on top, the footage, format, frame rate and agent chips below.
/// Its height eases when the footage row comes or goes.
#[allow(clippy::too_many_arguments)]
fn render_prompt_card(
    state: &AppState,
    placeholder: &str,
    card_w: f32,
    card_h: f32,
    popover_t: f32,
    palette: DockPalette,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    prompt_focused: bool,
    on_focus_prompt: Option<&PromptFocusHandler>,
    on_event: Option<&StageEventHandler>,
) -> crate::motion::Tween {
    let mut card = glass_shell(theme, true, palette.over_stage, 26.0)
        .w(px(card_w))
        .px(px(12.0))
        .pt(px(10.0))
        .pb(px(16.0))
        .font_family(fonts.ui_sans.clone())
        .flex()
        .flex_col()
        .gap(px(6.0))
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
        ));

    card = card.child(attachments_row(state, palette, on_event));

    let mut chips = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(attach_button(card_w < 440.0, palette, theme, on_event))
        .child(format_pill(state, popover_t, palette, theme, on_event));
    if card_w >= 500.0 {
        chips = chips.child(fps_pill(state, popover_t, palette, theme, on_event));
    }

    let card = card.child(
        div()
            .w_full()
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(chips)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(agent_pill(state, popover_t, palette, theme, on_event))
                    .child(start_video_button(state, palette, theme, fonts, on_event)),
            ),
    );
    tween("nv-card-h", card_h, move |h| card.h(px(h)))
}

/// The Start button at the end of the prompt card's control row: the word "Start" alone (no
/// arrow or icon inside). It does nothing until there is a prompt or footage. When it can
/// start, the filled look wipes in from the left, a band of light crosses it and a glow
/// blooms around it; while the pointer is over it a light circles its edge and the glow
/// breathes; a press sends a ring out from it. All of it rests when nothing happens.
fn start_video_button(
    state: &AppState,
    palette: DockPalette,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let cb = on_event.cloned();
    if !state.home_vault_open {
        crate::ui_rules::claim_control(crate::ui_rules::ControlRole::NewVideoAction, "nv-submit");
    }
    let enabled = start_ready(state);
    let matte = crate::theme::matte_look();
    let radius = if matte { 7.0 } else { 999.0 };
    let theme = *theme;

    // One look of the button: `ready` is the filled one, the other the quiet one.
    let look = move |ready: bool| {
        let ink = match (matte, ready) {
            (_, false) => palette.ink_muted,
            (true, true) if palette.dark_surface => hex(0x0c0c0d),
            (true, true) => hex(0xffffff),
            (false, true) => hex(0xffffff),
        };
        let mut layer = div()
            .absolute()
            .inset_0()
            .rounded(px(radius))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .text_color(ink);
        layer = match (ready, matte) {
            (false, _) => layer
                .bg(palette.pill_bg)
                .border_1()
                .border_color(palette.pill_border),
            (true, true) => layer.bg(palette.ink),
            (true, false) => layer.child(optical_surface_backdrop(
                OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                radius,
                &theme,
            )),
        };
        if ready {
            // The band of light crosses the fill under the word.
            layer = layer.child(spark_canvas(
                "nv-start-band",
                enabled,
                START_SHEEN_SECS,
                move |bounds, spark, window| paint_start_band(bounds, spark, radius, window),
            ));
        }
        // The word sits above the glass backdrop, so it goes in last.
        layer.child(div().relative().child("Start"))
    };

    let mut btn = div()
        .id("nv-submit")
        .relative()
        .flex_none()
        .w(px(START_W))
        .h(px(DOCK_CTRL_H))
        .rounded(px(radius))
        .font_family(fonts.ui_sans.clone())
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        // The glow goes first so the button's fill sits on top of it.
        .child(spark_canvas(
            "nv-start-glow",
            enabled,
            START_SHEEN_SECS,
            move |bounds, spark, window| paint_start_glow(bounds, spark, radius, window),
        ))
        .child(wipe("nv-submit-arm", enabled, move |_| {
            (look(false), look(true))
        }));
    if enabled {
        btn = btn
            .cursor_pointer()
            .child(crate::components::control_wash(radius, true, &theme));
    }
    btn = btn.child(spark_canvas(
        "nv-start-spark",
        enabled,
        START_SHEEN_SECS,
        move |bounds, spark, window| paint_start_spark(bounds, spark, radius, window),
    ));
    btn.on_click(move |_, _, _| {
        // Guard blank submissions at click time so an empty prompt never starts a project.
        if enabled && let Some(handler) = &cb {
            handler(StageEvent::SubmitNewVideo);
        }
    })
}

/// How long the band of light takes to cross Start once it can start.
const START_SHEEN_SECS: f32 = 1.3;
/// The band waits this long for the filled look to wipe in first.
const START_SHEEN_DELAY: f32 = 0.25;
/// Seconds for the light to go once around Start's edge while hovered.
const START_ORBIT_SECS: f32 = 1.7;

/// The two colors of Start's light: cyan into violet.
fn start_light(t: f32, alpha: f32) -> Hsla {
    let cyan = gpui::hsla(188.0 / 360.0, 0.92, 0.66, alpha);
    let violet = gpui::hsla(262.0 / 360.0, 0.88, 0.72, alpha);
    mix(cyan, violet, t.clamp(0.0, 1.0))
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The glow around Start: it blooms when Start can start, grows and breathes while hovered.
fn paint_start_glow(
    bounds: gpui::Bounds<gpui::Pixels>,
    spark: Spark,
    radius: f32,
    window: &mut gpui::Window,
) {
    let Some(age) = spark.age else { return };
    let bloom = smooth(age / 0.5);
    let breathe = if spark.still {
        0.0
    } else {
        0.5 + 0.5 * (age * std::f32::consts::TAU / 1.8).sin()
    };
    let strength = bloom * (0.5 + 0.35 * spark.hover + 0.15 * spark.hover * breathe);
    let shadows = [
        gpui::BoxShadow {
            color: start_light(0.0, 0.8 * strength),
            offset: gpui::point(px(-2.0), px(0.0)),
            blur_radius: px(12.0 + 6.0 * spark.hover),
            spread_radius: px(spark.hover * 1.5),
            inset: false,
        },
        gpui::BoxShadow {
            color: start_light(1.0, 0.8 * strength),
            offset: gpui::point(px(3.0), px(2.0)),
            blur_radius: px(16.0 + 8.0 * spark.hover),
            spread_radius: px(spark.hover * 1.5),
            inset: false,
        },
    ];
    window.paint_drop_shadows(bounds, gpui::Corners::all(px(radius)), &shadows);
}

/// The band of light that crosses Start's fill once it can start: thin slices whose light
/// falls off from the middle, so its edges stay clean on any fill.
fn paint_start_band(
    bounds: gpui::Bounds<gpui::Pixels>,
    spark: Spark,
    radius: f32,
    window: &mut gpui::Window,
) {
    let Some(age) = spark.age else { return };
    if spark.still || age < START_SHEEN_DELAY || age >= START_SHEEN_SECS {
        return;
    }
    let x0 = f32::from(bounds.origin.x);
    let y0 = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let radius = radius.min(h * 0.5);
    let p = smooth((age - START_SHEEN_DELAY) / (START_SHEEN_SECS - START_SHEEN_DELAY));
    let half = 22.0;
    let mid = x0 - half + (w + 2.0 * half) * p;
    let fade = (std::f32::consts::PI * p).sin();
    let slice = 2.0;
    let mut at = (mid - half).max(x0);
    let end = (mid + half).min(x0 + w);
    while at < end {
        let next = (at + slice).min(end);
        let d = ((at + next) * 0.5 - mid) / half;
        let alpha = 0.85 * fade * (1.0 - d * d).max(0.0).powf(1.5);
        // Inside a rounded corner the slice is shorter, so it follows the button's shape.
        let from_edge = ((at + next) * 0.5 - x0).min(x0 + w - (at + next) * 0.5);
        let inset = if from_edge < radius {
            let dx = radius - from_edge;
            radius - (radius * radius - dx * dx).max(0.0).sqrt()
        } else {
            0.0
        };
        window.paint_quad(gpui::fill(
            gpui::Bounds::new(
                gpui::point(px(at), px(y0 + inset)),
                gpui::size(px(next - at), px(h - 2.0 * inset)),
            ),
            start_light(0.5 + 0.5 * d, alpha),
        ));
        at = next;
    }
}

/// What travels around Start: the light circling its edge while hovered, and the ring a press
/// sends out.
fn paint_start_spark(
    bounds: gpui::Bounds<gpui::Pixels>,
    spark: Spark,
    radius: f32,
    window: &mut gpui::Window,
) {
    let Some(age) = spark.age else { return };
    let x0 = f32::from(bounds.origin.x);
    let y0 = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let radius = radius.min(h * 0.5);

    // The light circling the edge, a head with a fading tail.
    if !spark.still && spark.hover > 0.0 {
        let lap = (age / START_ORBIT_SECS).fract();
        let trail = 36;
        for k in 0..trail {
            let f = k as f32 / trail as f32;
            let at = (lap - f * 0.22).rem_euclid(1.0);
            let (x, y) = edge_point(x0 - 1.0, y0 - 1.0, w + 2.0, h + 2.0, radius + 1.0, at);
            let size = 3.2 * (1.0 - 0.55 * f);
            let alpha = spark.hover * (1.0 - f).powf(1.4) * 0.9;
            window.paint_quad(
                gpui::fill(
                    gpui::Bounds::new(
                        gpui::point(px(x - size * 0.5), px(y - size * 0.5)),
                        gpui::size(px(size), px(size)),
                    ),
                    start_light(f, alpha),
                )
                .corner_radii(px(size * 0.5)),
            );
        }
    }

    // The ring a press sends out.
    if spark.press > 0.0 {
        let grow = if spark.still { 0.0 } else { 7.0 * spark.press };
        let ring = bounds.dilate(px(grow));
        window.paint_quad(
            gpui::outline(
                ring,
                start_light(0.5, 0.75 * (1.0 - 0.6 * spark.press)),
                gpui::BorderStyle::Solid,
            )
            .corner_radii(px(radius + grow))
            .border_widths(px(1.5)),
        );
    }
}

/// The point `at` (0 to 1, clockwise from the top left straight) along the edge of a rounded
/// box at `x`, `y`, `w` wide, `h` tall, with corners `r`.
fn edge_point(x: f32, y: f32, w: f32, h: f32, r: f32, at: f32) -> (f32, f32) {
    use std::f32::consts::FRAC_PI_2;
    let r = r.min(w * 0.5).min(h * 0.5);
    let top = w - 2.0 * r;
    let side = h - 2.0 * r;
    let arc = FRAC_PI_2 * r;
    let total = 2.0 * top + 2.0 * side + 4.0 * arc;
    let mut d = at.rem_euclid(1.0) * total;
    let corner = |cx: f32, cy: f32, start: f32, d: f32| {
        let angle = start + d / r.max(0.001);
        (cx + r * angle.cos(), cy + r * angle.sin())
    };
    // Each stretch: its length and where a point a distance `d` into it lies.
    if d < top {
        return (x + r + d, y);
    }
    d -= top;
    if d < arc {
        return corner(x + w - r, y + r, -FRAC_PI_2, d);
    }
    d -= arc;
    if d < side {
        return (x + w, y + r + d);
    }
    d -= side;
    if d < arc {
        return corner(x + w - r, y + h - r, 0.0, d);
    }
    d -= arc;
    if d < top {
        return (x + w - r - d, y + h);
    }
    d -= top;
    if d < arc {
        return corner(x + r, y + h - r, FRAC_PI_2, d);
    }
    d -= arc;
    if d < side {
        return (x, y + h - r - d);
    }
    d -= side;
    corner(x + r, y + r, std::f32::consts::PI, d.min(arc))
}

/// A new video can start once there is a prompt or footage.
fn start_ready(state: &AppState) -> bool {
    !state.new_video_prompt.trim().is_empty() || !state.new_video_attachments.is_empty()
}

/// The files row of the prompt card. It fades in with the first file and out with the last
/// (keeping the names it showed), while the card eases its height.
fn attachments_row(
    state: &AppState,
    palette: DockPalette,
    on_event: Option<&StageEventHandler>,
) -> crate::motion::PresenceKeep<Vec<String>> {
    let names =
        (!state.new_video_attachments.is_empty()).then(|| state.new_video_attachments.clone());
    let on_event = on_event.cloned();
    presence_keep("nv-attachments", names, move |names, t| {
        attachment_chips(&names, palette, on_event)
            .px(px(10.0))
            .opacity(t)
    })
}

fn attachment_chips(
    names: &[String],
    palette: DockPalette,
    on_event: Option<StageEventHandler>,
) -> Div {
    let mut row = div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0));

    for (idx, name) in names.iter().enumerate() {
        let cb = on_event.clone();
        // Each chip fades and rises in once, when its file is added.
        let arrival = ElementId::Name(SharedString::from(format!("nv-att-in-{name}")));
        row = row.child(
            entrance(
                arrival,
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
                    .child(palette.wash(999.0))
                    .on_click(move |_, _, _| {
                        if let Some(h) = &cb {
                            h(StageEvent::RemoveAttachment(idx));
                        }
                    })
                    .child(name.clone())
                    .child(div().text_color(palette.ink_muted).child("×")),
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

            Some(
                menu_shell(theme, palette, 18.0)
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
                                    .font_family(fonts.display.clone())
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
                row = row.child(
                    item.child(option_words(active, 0.0, palette, theme, move |_| {
                        vec![format!("{fps} fps").into_any_element()]
                    })),
                );
            }
            Some(menu_shell(theme, palette, 18.0).p(px(12.0)).child(row))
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
        assert_eq!(prompt_extra_height(short, 716.0, 500.0), 0.0);
        // The owner's three-line prompt, with a link that wraps after `/`.
        let three = "make a 30 second trailer for my project kino (this editor). record b-roll. \
            use https://www.youtube.com/watch?v=KLCxwlMBoOE&list=RDKLCxwlMBoOE&start_radio=1&t=1026s \
            (scorned-rawthang) for the trailer music. make sure it is hella well edited and cool as shit";
        assert_eq!(prompt_wrapped_lines(three, 716.0), 3);
        assert_eq!(prompt_extra_height(three, 716.0, 500.0), PROMPT_LINE_H);
        // Long prompts stop at the cap, and never past the room below the card.
        let long = three.repeat(4);
        assert_eq!(
            prompt_extra_height(&long, 716.0, 500.0),
            4.0 * PROMPT_LINE_H
        );
        assert_eq!(prompt_extra_height(&long, 716.0, 50.0), 2.0 * PROMPT_LINE_H);
        assert_eq!(prompt_wrapped_lines("one\ntwo\n", 716.0), 3);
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
    fn starts_light_circles_the_rounded_edge_without_jumps() {
        let close =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01;
        // A 60 by 30 box with 6 px corners: it starts on the top straight and comes back.
        assert!(close(
            edge_point(0.0, 0.0, 60.0, 30.0, 6.0, 0.0),
            (6.0, 0.0)
        ));
        assert!(close(
            edge_point(0.0, 0.0, 60.0, 30.0, 6.0, 1.0),
            (6.0, 0.0)
        ));
        let mut last = edge_point(0.0, 0.0, 60.0, 30.0, 6.0, 0.0);
        for step in 1..=400 {
            let at = step as f32 / 400.0;
            let next = edge_point(0.0, 0.0, 60.0, 30.0, 6.0, at);
            let gap = ((next.0 - last.0).powi(2) + (next.1 - last.1).powi(2)).sqrt();
            assert!(gap < 0.6, "jump of {gap} at {at}");
            assert!((-0.01..=60.01).contains(&next.0) && (-0.01..=30.01).contains(&next.1));
            last = next;
        }
    }

    #[test]
    fn lettering_fits_the_free_room_or_gives_way_to_type() {
        // A roomy window: a quarter of its height, the picture's shape kept.
        let (w, h) = lettering_size(1880.0, 520.0, 800.0, 400.0, 1200.0).unwrap();
        assert_eq!(h, 200.0);
        assert!((w / h - 1880.0 / 520.0).abs() < 0.001);
        // Little free height: it shrinks to what is left.
        let (_, h) = lettering_size(1880.0, 520.0, 800.0, 120.0, 1200.0).unwrap();
        assert_eq!(h, 120.0);
        // A narrow window limits it by width; too small to read means plain type.
        assert_eq!(lettering_size(1880.0, 520.0, 800.0, 400.0, 280.0), None);
        assert_eq!(lettering_size(1880.0, 520.0, 800.0, 60.0, 1200.0), None);
    }

    #[test]
    fn a_starter_keeps_typed_words_and_swaps_another_starter() {
        let (first, second) = (NEW_VIDEO_STARTERS[0], NEW_VIDEO_STARTERS[1]);
        let first_text = starter_prompt_text(first);
        assert_eq!(prompt_with_starter("", first), first_text);
        assert_eq!(
            prompt_with_starter(first_text, second),
            starter_prompt_text(second)
        );
        let mixed = prompt_with_starter("moody night drive ", first);
        assert_eq!(mixed, format!("moody night drive {first_text}"));
        assert_eq!(prompt_with_starter(&mixed, first), mixed);
        // Home and the tool browser call a tool by the same name.
        for starter in NEW_VIDEO_STARTERS {
            assert!(
                crate::tool_browser::STUDIO_TOOLS
                    .iter()
                    .any(|tool| tool.title == starter),
                "{starter}"
            );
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
