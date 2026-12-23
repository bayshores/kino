//! Shared design system for kino's native GPUI desktop UI.
//!
//! All colors, layout geometry, bundled font registration, and closed-form spring motion
//! live here so every screen and component shares one exact visual rhythm.

use std::borrow::Cow;
use std::collections::HashSet;

use gpui::{App, Hsla, SharedString, hsla, rgb, rgba};
use serde::{Deserialize, Serialize};

/// The app's one interface family. Its digits all share one width, so times line up without a
/// monospace face; `FONT_CODE_MONO` is for code only.
pub const FONT_UI_SANS: &str = "IBM Plex Sans Condensed";
pub const FONT_DISPLAY: &str = FONT_UI_SANS;
/// Times, sizes and other figures.
pub const FONT_MONO: &str = FONT_UI_SANS;
pub const FONT_CODE_MONO: &str = "JetBrains Mono";

// Fixed-weight faces: the text system does not pick a weight out of a variable font.
const PLEX_CONDENSED_400_TTF: &[u8] = include_bytes!("../fonts/IBMPlexSansCondensed-Regular.ttf");
const PLEX_CONDENSED_400_ITALIC_TTF: &[u8] =
    include_bytes!("../fonts/IBMPlexSansCondensed-Italic.ttf");
const PLEX_CONDENSED_500_TTF: &[u8] = include_bytes!("../fonts/IBMPlexSansCondensed-Medium.ttf");
const PLEX_CONDENSED_600_TTF: &[u8] = include_bytes!("../fonts/IBMPlexSansCondensed-SemiBold.ttf");
const PLEX_CONDENSED_600_ITALIC_TTF: &[u8] =
    include_bytes!("../fonts/IBMPlexSansCondensed-SemiBoldItalic.ttf");
const PLEX_CONDENSED_700_TTF: &[u8] = include_bytes!("../fonts/IBMPlexSansCondensed-Bold.ttf");
const JETBRAINS_MONO_REGULAR_TTF: &[u8] = include_bytes!("../fonts/JetBrainsMono-Regular.ttf");
const JETBRAINS_MONO_BOLD_TTF: &[u8] = include_bytes!("../fonts/JetBrainsMono-Bold.ttf");

/// Resolved font family names after registering bundled TrueType files into GPUI CoreText.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundledFonts {
    pub display: SharedString,
    pub mono: SharedString,
    pub code_mono: SharedString,
    pub ui_sans: SharedString,
    pub registered_families: Vec<String>,
}

impl Default for BundledFonts {
    fn default() -> Self {
        Self {
            display: SharedString::from(FONT_DISPLAY),
            mono: SharedString::from(FONT_MONO),
            code_mono: SharedString::from(FONT_CODE_MONO),
            ui_sans: SharedString::from(FONT_UI_SANS),
            registered_families: Vec::new(),
        }
    }
}

/// Registers the bundled `.ttf` fonts (`IBM Plex Sans Condensed` for all interface text,
/// `JetBrains Mono` for code) into GPUI's `TextSystem`. A glyph neither has (such as the Command
/// key sign) falls back to a system font.
///
/// Safe to call once on app startup (and in headless snapshot tests).
pub fn register_bundled_fonts(cx: &App) -> BundledFonts {
    let before: HashSet<String> = cx.text_system().all_font_names().into_iter().collect();

    let faces = vec![
        Cow::Borrowed(PLEX_CONDENSED_400_TTF),
        Cow::Borrowed(PLEX_CONDENSED_400_ITALIC_TTF),
        Cow::Borrowed(PLEX_CONDENSED_500_TTF),
        Cow::Borrowed(PLEX_CONDENSED_600_TTF),
        Cow::Borrowed(PLEX_CONDENSED_600_ITALIC_TTF),
        Cow::Borrowed(PLEX_CONDENSED_700_TTF),
        Cow::Borrowed(JETBRAINS_MONO_REGULAR_TTF),
        Cow::Borrowed(JETBRAINS_MONO_BOLD_TTF),
    ];

    if let Err(err) = cx.text_system().add_fonts(faces) {
        eprintln!("kino-ui: warning registering bundled fonts: {err}");
    }

    let after = cx.text_system().all_font_names();
    let mut registered_families: Vec<String> = after
        .iter()
        .filter(|name| !before.contains(*name))
        .cloned()
        .collect();
    registered_families.sort();

    let ui_sans = resolve_font_name(&after, FONT_UI_SANS, "IBM Plex Sans Cond");
    BundledFonts {
        display: ui_sans.clone(),
        mono: ui_sans.clone(),
        code_mono: resolve_font_name(&after, FONT_CODE_MONO, "JetBrains Mono"),
        ui_sans,
        registered_families,
    }
}

fn resolve_font_name(all_names: &[String], exact: &'static str, needle: &str) -> SharedString {
    all_names
        .iter()
        .find(|name| name.eq_ignore_ascii_case(exact))
        .or_else(|| {
            let needle_lower = needle.to_ascii_lowercase();
            all_names
                .iter()
                .find(|name| name.to_ascii_lowercase().contains(&needle_lower))
        })
        .cloned()
        .map(SharedString::from)
        .unwrap_or_else(|| SharedString::from(exact))
}

/// Light or dark color scheme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

/// User theme choice persisted in Appearance settings (`Dark`, `Light`, or `System`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    Dark,
    Light,
    System,
}

impl ThemePreference {
    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::System => "System",
        }
    }

    pub fn resolve(self, system_dark: bool) -> ThemeMode {
        match self {
            Self::Dark => ThemeMode::Dark,
            Self::Light => ThemeMode::Light,
            Self::System => {
                if system_dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                }
            }
        }
    }
}

impl ThemeMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    pub fn is_light(self) -> bool {
        matches!(self, Self::Light)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }
}

/// Responsive layout breakpoint matching Section 2E of the UX spec.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Breakpoint {
    /// Wide desktop (`w >= 1160px`): side-docked drawer, timeline auto-open when `h >= 760px`.
    Wide,
    /// Medium desktop (`720px <= w < 1160px`): bottom drawer, compact shot strip by default.
    Medium,
    /// Narrow window (`w < 720px`): single scrolling column inside fixed window chrome.
    Narrow,
}

/// Fixed hex helper returning GPUI `Hsla`.
#[inline]
pub fn hex(color: u32) -> Hsla {
    rgb(color).into()
}

/// Matte look: removes the tint from a hand-picked color (a blue-black becomes a plain dark
/// gray). Screens with many fixed sketch colors pass them through this.
pub fn matte_neutral(color: Hsla) -> Hsla {
    if matte_look() {
        Hsla { s: 0.0, ..color }
    } else {
        color
    }
}

/// Hex + alpha (`0xRRGGBBAA`) helper returning GPUI `Hsla`.
#[inline]
pub fn hexa(color: u32) -> Hsla {
    rgba(color).into()
}

/// Complete WCAG-AA verified color palette for kino (zero purple).
///
/// Fixed ink tokens (`on_yellow`, `on_who`, `on_rec`) never flip with theme mode.
/// The flat matte look is the default. `KINO_LOOK=glass` draws the earlier glass materials.
pub fn matte_look() -> bool {
    static LOOK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOOK.get_or_init(|| !std::env::var("KINO_LOOK").is_ok_and(|v| v == "glass"))
}

/// Corner radius of a matte control: no pills, small soft corners.
pub fn matte_radius(radius: f32, height: f32) -> f32 {
    if height <= 64.0 {
        radius.min(7.0)
    } else {
        radius.min(12.0)
    }
}

/// Fill of the big panels (timeline, notes): nothing in the matte look, so the one light behind
/// the window shows through and regions are told apart by space.
pub fn panel_base(theme: &KinoTheme) -> Hsla {
    if matte_look() {
        gpui::transparent_black()
    } else if theme.mode == ThemeMode::Dark {
        hex(0x080a10)
    } else {
        theme.bg1
    }
}

/// Corner radius of the big panels.
pub fn panel_radius() -> f32 {
    if matte_look() {
        0.0
    } else {
        Geometry::RADIUS_PANEL
    }
}

/// Fills of the boxes that stand on the window's light (`light_field`). They are translucent, so
/// the light shows through; under macOS "Reduce transparency" they are solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxFills {
    /// A resting button, and a page's main button.
    pub soft: Hsla,
    /// Composers, groups of buttons and choice rows.
    pub shade: Hsla,
    /// Tiles, cards and rows.
    pub veil: Hsla,
    /// The marker of the picked option, inside a `shade`.
    pub marker: Hsla,
    /// What the person said.
    pub bubble: Hsla,
    /// Menus and dialogs: nearly solid, because they cover other words.
    pub sheet: Hsla,
}

impl BoxFills {
    fn of(mode: ThemeMode, reduce_transparency: bool, increase_contrast: bool) -> Self {
        let [soft, shade, veil, marker, bubble, sheet] =
            match (mode.is_dark(), reduce_transparency, increase_contrast) {
                (true, true, false) => [
                    0x1c2229ff, 0x0c1117ff, 0x0c1117ff, 0x39424cff, 0x1c2229ff, 0x0c1117ff,
                ],
                (true, true, true) => [
                    0x000000ff, 0x000000ff, 0x000000ff, 0x33393cff, 0x000000ff, 0x000000ff,
                ],
                (true, false, true) => [
                    0x00000080, 0x000000a6, 0x00000080, 0xffffff33, 0x00000080, 0x050708fa,
                ],
                (true, false, false) => [
                    0xc9d8e814, 0x0c1117f2, 0x0c1117f2, 0xd6e4f238, 0xc9d8e81c, 0x0c1117fa,
                ],
                (false, true, _) => [
                    0xe2e8eeff, 0xe6ebf0ff, 0xffffffff, 0xffffffff, 0xe2e8eeff, 0xffffffff,
                ],
                (false, false, true) => [
                    0xffffffd9, 0xffffffe6, 0xffffffcc, 0xd3dee8ff, 0xffffffe6, 0xfffffffc,
                ],
                (false, false, false) => [
                    0x2233451a, 0xffffffb3, 0xffffffb3, 0x22334524, 0x22334518, 0xf8fafcfa,
                ],
            }
            .map(hexa);
        Self {
            soft,
            shade,
            veil,
            marker,
            bubble,
            sheet,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KinoTheme {
    pub mode: ThemeMode,
    pub reduce_transparency: bool,
    /// macOS "Increase contrast": full-strength inks and an outline round every box.
    pub increase_contrast: bool,
    /// Fills of the boxes that stand on the window's light.
    pub boxes: BoxFills,

    // Surfaces
    pub bg0: Hsla,
    pub well: Hsla,
    pub bg1: Hsla,
    pub bg2: Hsla,

    // Outlines: clear in the matte look, where space and fills tell things apart, and drawn only
    // under `increase_contrast`.
    pub line: Hsla,
    pub line_soft: Hsla,

    // Foreground inks
    pub fg0: Hsla,
    pub fg_mid: Hsla,
    pub fg1: Hsla,
    pub fg2: Hsla,

    // Brand and semantic accents (zero purple). `yellow` keeps its old name but holds the warm
    // orange that stands for "the agent works".
    pub yellow: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub voice: Hsla,
    pub voice_bg: Hsla,
    pub solid: Hsla,
    pub on_solid: Hsla,
    pub ok: Hsla,
    pub err: Hsla,
    pub rec: Hsla,
    pub on_rec: Hsla,
    pub bar: Hsla,
    pub bar_active: Hsla,

    // Fixed inks on fixed-color fills (never flip with theme)
    pub on_yellow: Hsla,
    pub on_who: Hsla,

    // Multi-agent identity fills (bright hues paired exclusively with fixed `on_who = #121212`)
    pub agent_palette: [Hsla; 4],

    // Tahoe liquid-glass surfaces and Reduce Transparency opaque fallbacks
    pub glass_surface: Hsla,
    pub glass_surface_strong: Hsla,
    pub glass_border: Hsla,
    pub glass_highlight: Hsla,

    // Tahoe topbar & New Video dock tokens (matching dashboard.css & promptBox.css)
    pub tahoe_glass_bg: Hsla,
    pub tahoe_glass_hover: Hsla,
    pub tahoe_glass_border: Hsla,
    pub dock_pill_bg: Hsla,
    pub dock_pill_hover: Hsla,
    pub dock_pill_active: Hsla,
    pub dock_ink: Hsla,
    pub dock_ink_mid: Hsla,
    pub dock_ink_muted: Hsla,

    // Five dimensional optical CTA button palettes (zero yellow, zero flat white on New Video)
    pub cta_sapphire_bg: Hsla,
    pub cta_sapphire_bottom: Hsla,
    pub cta_sapphire_border: Hsla,
    pub cta_sapphire_fg: Hsla,
    pub cta_mercury_bg: Hsla,
    pub cta_mercury_bottom: Hsla,
    pub cta_mercury_border: Hsla,
    pub cta_mercury_fg: Hsla,
    pub cta_cobalt_bg: Hsla,
    pub cta_cobalt_bottom: Hsla,
    pub cta_cobalt_border: Hsla,
    pub cta_cobalt_fg: Hsla,
    pub cta_obsidian_bg: Hsla,
    pub cta_obsidian_bottom: Hsla,
    pub cta_obsidian_border: Hsla,
    pub cta_obsidian_fg: Hsla,
    pub cta_slate_bg: Hsla,
    pub cta_slate_bottom: Hsla,
    pub cta_slate_border: Hsla,
    pub cta_slate_fg: Hsla,

    // Plain-mode architectural stage surface & NeedsBar orange
    pub stage_plain_bg: Hsla,
    pub needs_orange: Hsla,
    pub on_needs_orange: Hsla,

    // Tahoe Liquid Glass & Brushed Obsidian Metal (v3 material system)
    pub glass_top: Hsla,
    pub glass_bottom: Hsla,
    pub glass_rim: Hsla,
    pub glass_specular: Hsla,
    pub glass_shadow: Hsla,
    // Dark-backdrop-aware smoked frosted crystal (for Home pods over dark stage footage)
    pub stage_glass_top: Hsla,
    pub stage_glass_bottom: Hsla,
    pub stage_glass_rim: Hsla,
    pub stage_glass_specular: Hsla,
    pub stage_glass_shadow: Hsla,
    pub metal_top: Hsla,
    pub metal_bottom: Hsla,
    pub metal_rim: Hsla,
    pub metal_inset: Hsla,
    pub sapphire_top: Hsla,
    pub sapphire_bottom: Hsla,
    pub sapphire_rim: Hsla,
    pub sapphire_glow: Hsla,
    pub sapphire_ink: Hsla,
    pub lock_top: Hsla,
    pub lock_bottom: Hsla,
    pub lock_rim: Hsla,
    pub lock_glow: Hsla,
    pub lock_ink: Hsla,
    pub redo_top: Hsla,
    pub redo_bottom: Hsla,
    pub redo_rim: Hsla,
    pub redo_glow: Hsla,
    pub redo_ink: Hsla,

    // AuroFlow backlit luminous optical material tokens (Sapphire, SeaGlass, Tungsten)
    pub auro_sapphire_top: Hsla,
    pub auro_sapphire_bottom: Hsla,
    pub auro_sapphire_pool: Hsla,
    pub auro_sapphire_sheen: Hsla,
    pub auro_sapphire_rim: Hsla,
    pub auro_sapphire_shadow: Hsla,
    pub auro_seaglass_top: Hsla,
    pub auro_seaglass_bottom: Hsla,
    pub auro_seaglass_pool: Hsla,
    pub auro_seaglass_sheen: Hsla,
    pub auro_seaglass_rim: Hsla,
    pub auro_seaglass_shadow: Hsla,
    pub auro_tungsten_top: Hsla,
    pub auro_tungsten_bottom: Hsla,
    pub auro_tungsten_pool: Hsla,
    pub auro_tungsten_sheen: Hsla,
    pub auro_tungsten_rim: Hsla,
    pub auro_tungsten_shadow: Hsla,

    // SoftCapLens convex crystal jewel tokens (White and Sapphire)
    pub lens_white_top: Hsla,
    pub lens_white_bottom: Hsla,
    pub lens_white_caustic: Hsla,
    pub lens_white_rim: Hsla,
    pub lens_sapphire_top: Hsla,
    pub lens_sapphire_bottom: Hsla,
    pub lens_sapphire_caustic: Hsla,
    pub lens_sapphire_rim: Hsla,
    pub lens_shadow: Hsla,
}

impl KinoTheme {
    /// Fixed hex constant for ink on warm orange fills (`#121212`).
    pub const ON_YELLOW_HEX: u32 = 0x121212;
    /// Fixed hex constant for ink on bright agent identity fills (`#121212`).
    pub const ON_WHO_HEX: u32 = 0x121212;
    /// The warm orange that stands for "the agent works" (it was a yellow once).
    pub const YELLOW_HEX: u32 = 0xff9a55;

    /// Dark Screening theme with frosted Tahoe glass enabled.
    pub fn dark() -> Self {
        Self::for_mode(ThemeMode::Dark, false)
    }

    /// Light Screening theme with frosted Tahoe glass enabled.
    pub fn light() -> Self {
        Self::for_mode(ThemeMode::Light, false)
    }

    /// Constructs the theme for `mode` and macOS `reduce_transparency` preference.
    pub fn for_mode(mode: ThemeMode, reduce_transparency: bool) -> Self {
        let mut theme = Self::for_mode_glass(mode, reduce_transparency);
        if matte_look() {
            if mode == ThemeMode::Dark {
                theme.apply_matte_dark();
            } else {
                theme.apply_matte_light();
            }
            theme.apply_matte_inks();
        }
        theme
    }

    /// The same theme under macOS "Increase contrast": full-strength inks, stronger boxes and an
    /// outline round each of them.
    pub fn with_contrast(mut self, increase: bool) -> Self {
        if !increase {
            return self;
        }
        self.increase_contrast = true;
        self.boxes = BoxFills::of(self.mode, self.reduce_transparency, true);
        self.fg0 = hex(if self.mode.is_dark() {
            0xffffff
        } else {
            0x000000
        });
        (self.fg_mid, self.fg1, self.fg2) = (self.fg0, self.fg0, self.fg0);
        (self.dock_ink, self.dock_ink_mid, self.dock_ink_muted) = (self.fg0, self.fg0, self.fg0);
        (self.line, self.line_soft) = (self.fg0.opacity(0.7), self.fg0.opacity(0.45));
        (self.glass_border, self.tahoe_glass_border) = (self.line, self.line);
        if matte_look() {
            self.apply_matte_inks();
        }
        self
    }

    /// The same theme for controls that stand on a film or a photo: their boxes hide enough
    /// of it that words read on any picture.
    pub fn over_picture(mut self) -> Self {
        if !self.reduce_transparency {
            let fill = hexa(if self.mode.is_dark() {
                0x0b1015d1
            } else {
                0xf6f9fccc
            });
            let boxes = &mut self.boxes;
            (boxes.soft, boxes.shade, boxes.veil, boxes.bubble) = (fill, fill, fill, fill);
        }
        if matte_look() {
            self.apply_matte_inks();
        }
        self
    }

    /// Inks for flat controls: tone lives in the text, not in a filled pill.
    fn apply_matte_inks(&mut self) {
        self.sapphire_ink = self.fg0;
        self.lock_ink = self.ok;
        self.redo_ink = self.needs_orange;
        self.glass_specular = hsla(0.0, 0.0, 0.0, 0.0);
        self.stage_glass_specular = hsla(0.0, 0.0, 0.0, 0.0);
        self.cta_sapphire_bg = self.boxes.soft;
        self.cta_sapphire_bottom = self.boxes.soft;
        self.cta_sapphire_border = hsla(0.0, 0.0, 0.0, 0.0);
        self.cta_sapphire_fg = self.fg0;
        self.tahoe_glass_bg = self.boxes.sheet;
        self.tahoe_glass_hover = self.boxes.sheet;
        self.glass_surface = self.boxes.veil;
        self.glass_surface_strong = self.boxes.soft;
        self.dock_pill_bg = self.boxes.soft;
        self.dock_pill_hover = self.boxes.bubble;
        self.dock_pill_active = self.boxes.bubble;
    }

    /// The light theme: near-black ink on a cold pale ground, no outlines. The four `bg` surfaces
    /// are for the few places that must be solid.
    fn apply_matte_light(&mut self) {
        self.bg0 = hex(0xf3f5f7);
        self.well = hex(0xebeef0);
        self.bg1 = hex(0xfbfcfd);
        self.bg2 = hex(0xffffff);
        self.apply_field_inks(hex(0x0a0f14));
        self.bar = hex(0x6d767f);
        self.bar_active = hex(0x2c343c);
        self.stage_plain_bg = self.bg0;
        self.apply_silver(hex(0x22303e), hex(0xffffff));
        self.err = hex(0xb3261e);
        (self.sapphire_top, self.sapphire_bottom) = (hex(0xffffff), hex(0xe6ecf2));
        self.agent_palette = [0xb9c9d8, 0xd3dee8, 0x9fb3c6, 0xe4ebf2].map(hex);
    }

    /// The dark theme: white ink and silver light on near-black, no outlines.
    fn apply_matte_dark(&mut self) {
        self.bg0 = hex(0x06080b);
        self.well = hex(0x080a0c);
        self.bg1 = hex(0x0d0f12);
        self.bg2 = hex(0x14171a);
        self.apply_field_inks(hex(0xffffff));
        self.bar = hex(0x3b444d);
        self.bar_active = hex(0x9caab8);
        self.stage_plain_bg = self.bg0;
        self.apply_silver(hex(0xe8f1fa), hex(0x0b1015));
        self.err = hex(0xff6b61);
        (self.sapphire_top, self.sapphire_bottom) = (hex(0x1a222b), hex(0x0d1217));
        self.agent_palette = [0xe6eef6, 0xb8c8d8, 0x93a7bb, 0xcfd6dd].map(hex);
    }

    /// One accent, `silver` with `on` for words over it, in place of the blue, green and orange of
    /// the older look. What kino does is told by words and by light; only trouble keeps a color.
    fn apply_silver(&mut self, silver: Hsla, on: Hsla) {
        (self.accent, self.on_accent) = (silver, on);
        (self.ok, self.yellow, self.on_yellow) = (silver, silver, on);
        (self.needs_orange, self.on_needs_orange) = (silver, on);
        (self.solid, self.on_solid) = (silver, on);
        (self.sapphire_ink, self.lock_ink, self.redo_ink) = (self.fg0, self.fg0, self.fg0);
        self.dock_pill_active = silver.opacity(0.2);
        let (rim, glow) = (silver.opacity(0.4), silver.opacity(0.25));
        let (top, bottom) = (self.bg2, self.bg1);
        (self.sapphire_rim, self.sapphire_glow) = (rim, glow);
        (self.lock_top, self.lock_bottom) = (top, bottom);
        (self.lock_rim, self.lock_glow) = (rim, glow);
        (self.redo_top, self.redo_bottom) = (top, bottom);
        (self.redo_rim, self.redo_glow) = (rim, glow);
        let sheen = silver.opacity(0.2);
        (self.auro_sapphire_top, self.auro_sapphire_bottom) = (top, bottom);
        (self.auro_sapphire_pool, self.auro_sapphire_sheen) = (glow, sheen);
        self.auro_sapphire_rim = rim;
        (self.auro_seaglass_top, self.auro_seaglass_bottom) = (top, bottom);
        (self.auro_seaglass_pool, self.auro_seaglass_sheen) = (glow, sheen);
        self.auro_seaglass_rim = rim;
        (self.auro_tungsten_top, self.auro_tungsten_bottom) = (top, bottom);
        (self.auro_tungsten_pool, self.auro_tungsten_sheen) = (glow, sheen);
        self.auro_tungsten_rim = rim;
        (self.lens_sapphire_top, self.lens_sapphire_bottom) = (top, bottom);
        (self.lens_sapphire_caustic, self.lens_sapphire_rim) = (glow, rim);
        (self.cta_cobalt_bg, self.cta_cobalt_bottom) = (top, bottom);
        (self.cta_cobalt_border, self.cta_cobalt_fg) = (rim, self.fg0);
        (self.cta_sapphire_bg, self.cta_sapphire_bottom) = (top, bottom);
        (self.cta_sapphire_border, self.cta_sapphire_fg) = (rim, self.fg0);
        (self.cta_slate_bg, self.cta_slate_bottom) = (top, bottom);
        (self.cta_slate_border, self.cta_slate_fg) = (rim, self.fg0);
    }

    /// Words on the light: one ink, a little lighter where something matters less, never a dim
    /// gray. The outlines go clear.
    fn apply_field_inks(&mut self, ink: Hsla) {
        let clear = hsla(0.0, 0.0, 0.0, 0.0);
        self.fg0 = ink;
        self.fg_mid = ink.opacity(0.92);
        self.fg1 = ink.opacity(0.84);
        self.fg2 = ink.opacity(0.76);
        (self.dock_ink, self.dock_ink_mid, self.dock_ink_muted) = (ink, self.fg_mid, self.fg1);
        (self.line, self.line_soft) = (clear, clear);
        (self.glass_border, self.tahoe_glass_border) = (clear, clear);
        self.glass_highlight = clear;
    }

    fn for_mode_glass(mode: ThemeMode, reduce_transparency: bool) -> Self {
        let on_yellow = hex(Self::ON_YELLOW_HEX);
        let on_who = hex(Self::ON_WHO_HEX);
        let yellow = hex(Self::YELLOW_HEX);
        let rec = hex(0xf0281c);
        let on_rec = hex(0xffffff);
        let agent_palette = [
            hex(0xff9a55), // Agent 1: warm orange
            hex(0x6fd3a0), // Agent 2: mint green
            hex(0x7ab8f5), // Agent 3: sky blue
            hex(0xff8f92), // Agent 4: coral
        ];

        match mode {
            ThemeMode::Dark => {
                let well = hex(0x0f1219);
                let bg1 = hex(0x141822);
                let line = if reduce_transparency {
                    hex(0x2a3140)
                } else {
                    hexa(0xffffff1f)
                };
                let line_soft = if reduce_transparency {
                    hex(0x1e2430)
                } else {
                    hexa(0xffffff10)
                };
                let (glass_surface, glass_surface_strong, glass_border, glass_highlight) =
                    if reduce_transparency {
                        (well, bg1, line, hsla(0.0, 0.0, 0.0, 0.0))
                    } else {
                        (
                            hexa(0x10141dc4),
                            hexa(0x11151ef7),
                            hexa(0xffffff22),
                            hexa(0xffffff24),
                        )
                    };
                let (tahoe_glass_bg, tahoe_glass_hover, tahoe_glass_border) = if reduce_transparency
                {
                    (bg1, hex(0x1d2332), line)
                } else {
                    (hexa(0x121620c4), hexa(0x1c2333db), hexa(0xffffff24))
                };
                let (dock_pill_bg, dock_pill_hover, dock_pill_active) = if reduce_transparency {
                    (hex(0x1c212c), hex(0x262d3d), hex(0x263a57))
                } else {
                    (hexa(0xffffff10), hexa(0xffffff1c), hexa(0x5d8ec736))
                };

                Self {
                    mode,
                    reduce_transparency,
                    increase_contrast: false,
                    boxes: BoxFills::of(mode, reduce_transparency, false),
                    bg0: hex(0x06070b),
                    well,
                    bg1,
                    bg2: hex(0x181d29),
                    line,
                    line_soft,
                    fg0: hex(0xf3f5f9),
                    fg_mid: hex(0xc4cad6),
                    fg1: hex(0x8891a2),
                    fg2: hex(0x5e6778),
                    yellow,
                    accent: hex(0x58b2ff),
                    on_accent: hex(0xf7fafe),
                    voice: yellow,
                    voice_bg: hsla(0.0, 0.0, 0.0, 0.0),
                    solid: hex(0x1f4978),
                    on_solid: hex(0xf7fafe),
                    ok: hex(0x48dca8),
                    err: hex(0xff5b4f),
                    rec,
                    on_rec,
                    bar: hex(0x4b5569),
                    bar_active: hex(0x98a6ba),
                    on_yellow,
                    on_who,
                    agent_palette,
                    glass_surface,
                    glass_surface_strong,
                    glass_border,
                    glass_highlight,
                    tahoe_glass_bg,
                    tahoe_glass_hover,
                    tahoe_glass_border,
                    dock_pill_bg,
                    dock_pill_hover,
                    dock_pill_active,
                    dock_ink: hex(0xf3f5f9),
                    dock_ink_mid: hexa(0xeef2f8cc),
                    dock_ink_muted: hexa(0xd6deeb8c),
                    cta_sapphire_bg: hex(0x0c1d38),
                    cta_sapphire_bottom: hex(0x071120),
                    cta_sapphire_border: hexa(0x90ceff99),
                    cta_sapphire_fg: hex(0xf6f9fe),
                    cta_mercury_bg: hex(0x28303d),
                    cta_mercury_bottom: hex(0x141822),
                    cta_mercury_border: hexa(0xd6e1ee66),
                    cta_mercury_fg: hex(0xf4f6fa),
                    cta_cobalt_bg: hex(0x16345c),
                    cta_cobalt_bottom: hex(0x0b1c36),
                    cta_cobalt_border: hexa(0x8bb6ea78),
                    cta_cobalt_fg: hex(0xf5f8fd),
                    cta_obsidian_bg: hex(0x1a1f2a),
                    cta_obsidian_bottom: hex(0x0d1018),
                    cta_obsidian_border: hexa(0xffffff3d),
                    cta_obsidian_fg: hex(0xf2f4f8),
                    cta_slate_bg: hex(0x212d3f),
                    cta_slate_bottom: hex(0x111926),
                    cta_slate_border: hexa(0xa8bdd866),
                    cta_slate_fg: hex(0xf4f7fb),
                    stage_plain_bg: hex(0x06070b),
                    needs_orange: hex(0xf2a149),
                    on_needs_orange: hex(0x121212),
                    glass_top: if reduce_transparency {
                        hex(0x151923)
                    } else {
                        hexa(0x0d121dd4)
                    },
                    glass_bottom: if reduce_transparency {
                        hex(0x0f121a)
                    } else {
                        hexa(0x070a11eb)
                    },
                    glass_rim: if reduce_transparency {
                        hex(0x2b3344)
                    } else {
                        hexa(0xffffff38)
                    },
                    glass_specular: if reduce_transparency {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    } else {
                        hexa(0xffffff5e)
                    },
                    glass_shadow: hexa(0x000000b0),
                    stage_glass_top: if reduce_transparency {
                        hex(0x111520)
                    } else {
                        hexa(0x090e18b8)
                    },
                    stage_glass_bottom: if reduce_transparency {
                        hex(0x0b0e16)
                    } else {
                        hexa(0x060910d6)
                    },
                    stage_glass_rim: if reduce_transparency {
                        hex(0x2b3344)
                    } else {
                        hexa(0xffffff38)
                    },
                    stage_glass_specular: if reduce_transparency {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    } else {
                        hexa(0xffffff42)
                    },
                    stage_glass_shadow: hexa(0x000000c4),
                    metal_top: hex(0x121620),
                    metal_bottom: hex(0x0a0d14),
                    metal_rim: hexa(0xffffff22),
                    metal_inset: hexa(0x000000cc),
                    sapphire_top: hex(0x0c1d38),
                    sapphire_bottom: hex(0x071120),
                    sapphire_rim: hexa(0x90ceff99),
                    sapphire_glow: hexa(0x58b2ff99),
                    sapphire_ink: hex(0xf7fbff),
                    lock_top: hex(0x0b261e),
                    lock_bottom: hex(0x071611),
                    lock_rim: hexa(0x6eecc294),
                    lock_glow: hexa(0x48dca88c),
                    lock_ink: hex(0xd4fcee),
                    redo_top: hex(0x2b1a0b),
                    redo_bottom: hex(0x170d05),
                    redo_rim: hexa(0xf5b87494),
                    redo_glow: hexa(0xf2a14988),
                    redo_ink: hex(0xffe6c7),
                    auro_sapphire_top: hex(0x0c1d38),
                    auro_sapphire_bottom: hex(0x071120),
                    auro_sapphire_pool: hexa(0x58b2ff99),
                    auro_sapphire_sheen: hexa(0xc8e8ff5c),
                    auro_sapphire_rim: hexa(0x90ceff99),
                    auro_sapphire_shadow: hexa(0x030d20cc),
                    auro_seaglass_top: hex(0x0b261e),
                    auro_seaglass_bottom: hex(0x071611),
                    auro_seaglass_pool: hexa(0x48dca88c),
                    auro_seaglass_sheen: hexa(0xa6f7dc5c),
                    auro_seaglass_rim: hexa(0x6eecc294),
                    auro_seaglass_shadow: hexa(0x031810b8),
                    auro_tungsten_top: hex(0x2b1a0b),
                    auro_tungsten_bottom: hex(0x170d05),
                    auro_tungsten_pool: hexa(0xf2a14988),
                    auro_tungsten_sheen: hexa(0xffe0ba5c),
                    auro_tungsten_rim: hexa(0xf5b87494),
                    auro_tungsten_shadow: hexa(0x1f1003b8),
                    lens_white_top: hexa(0xfffffff2),
                    lens_white_bottom: hexa(0xdce6f5eb),
                    lens_white_caustic: hexa(0xdceeff88),
                    lens_white_rim: hexa(0xffffffee),
                    lens_sapphire_top: hexa(0x347ce8d8),
                    lens_sapphire_bottom: hexa(0x164bb8e6),
                    lens_sapphire_caustic: hexa(0x84ceff99),
                    lens_sapphire_rim: hexa(0xa4d6ffcc),
                    lens_shadow: hexa(0x000000b0),
                }
            }
            ThemeMode::Light => {
                let well = hex(0xe9ecf2);
                let bg1 = hex(0xf8f9fc);
                let line = if reduce_transparency {
                    hex(0xc3c8d4)
                } else {
                    hexa(0x12161f1f)
                };
                let line_soft = if reduce_transparency {
                    hex(0xdbe0ea)
                } else {
                    hexa(0x12161f10)
                };
                let (glass_surface, glass_surface_strong, glass_border, glass_highlight) =
                    if reduce_transparency {
                        (well, bg1, line, hsla(0.0, 0.0, 0.0, 0.0))
                    } else {
                        (
                            hexa(0xf8f9fce6),
                            hexa(0xfbfcfffa),
                            hexa(0x12161f22),
                            hexa(0xffffffaa),
                        )
                    };
                let (tahoe_glass_bg, tahoe_glass_hover, tahoe_glass_border) = if reduce_transparency
                {
                    (bg1, hex(0xe3e7f0), line)
                } else {
                    (hexa(0xf6f8fce0), hexa(0xedf0f7f2), hexa(0x14181f22))
                };
                let (dock_pill_bg, dock_pill_hover, dock_pill_active) = if reduce_transparency {
                    (hex(0xe2e6ef), hex(0xd5dbe7), hex(0xc8d9ee))
                } else {
                    (hexa(0x14181f0c), hexa(0x14181f18), hexa(0x1f4b8022))
                };

                Self {
                    mode,
                    reduce_transparency,
                    increase_contrast: false,
                    boxes: BoxFills::of(mode, reduce_transparency, false),
                    bg0: hex(0xf1f2f6),
                    well,
                    bg1,
                    bg2: hex(0xe3e5ec),
                    line,
                    line_soft,
                    fg0: hex(0x10141c),
                    fg_mid: hex(0x373e4c),
                    fg1: hex(0x565f70),
                    fg2: hex(0x747d8e),
                    yellow,
                    accent: hex(0x1b5698),
                    on_accent: hex(0xf7fafe),
                    voice: hex(0x121212),
                    voice_bg: yellow,
                    solid: hex(0x1b5698),
                    on_solid: hex(0xf7fafe),
                    ok: hex(0x157a52),
                    err: hex(0xb8140a),
                    rec,
                    on_rec,
                    bar: hex(0x697488),
                    bar_active: hex(0x28568f),
                    on_yellow,
                    on_who,
                    agent_palette,
                    glass_surface,
                    glass_surface_strong,
                    glass_border,
                    glass_highlight,
                    tahoe_glass_bg,
                    tahoe_glass_hover,
                    tahoe_glass_border,
                    dock_pill_bg,
                    dock_pill_hover,
                    dock_pill_active,
                    dock_ink: hex(0x12161f),
                    dock_ink_mid: hexa(0x12161fcc),
                    dock_ink_muted: hexa(0x12161f8a),
                    cta_sapphire_bg: hex(0x1f5ea8),
                    cta_sapphire_bottom: hex(0x143f78),
                    cta_sapphire_border: hexa(0x88c8ffaa),
                    cta_sapphire_fg: hex(0xf7fafe),
                    cta_mercury_bg: hex(0x313a48),
                    cta_mercury_bottom: hex(0x1e242e),
                    cta_mercury_border: hexa(0x14181f5c),
                    cta_mercury_fg: hex(0xf6f8fb),
                    cta_cobalt_bg: hex(0x1d477a),
                    cta_cobalt_bottom: hex(0x122f54),
                    cta_cobalt_border: hexa(0x112a4a85),
                    cta_cobalt_fg: hex(0xf6f9fe),
                    cta_obsidian_bg: hex(0x222731),
                    cta_obsidian_bottom: hex(0x13161d),
                    cta_obsidian_border: hexa(0x0c0e1285),
                    cta_obsidian_fg: hex(0xf6f7fa),
                    cta_slate_bg: hex(0x2c3d54),
                    cta_slate_bottom: hex(0x1a2638),
                    cta_slate_border: hexa(0x17223085),
                    cta_slate_fg: hex(0xf6f8fc),
                    stage_plain_bg: hex(0xf1f2f6),
                    needs_orange: hex(0xc75b16),
                    on_needs_orange: hex(0xffffff),
                    glass_top: if reduce_transparency {
                        hex(0xfafafd)
                    } else {
                        hexa(0xffffffeb)
                    },
                    glass_bottom: if reduce_transparency {
                        hex(0xededf2)
                    } else {
                        hexa(0xf2f5fbe0)
                    },
                    glass_rim: if reduce_transparency {
                        hex(0xc4c7d0)
                    } else {
                        hexa(0x12161f22)
                    },
                    glass_specular: if reduce_transparency {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    } else {
                        hexa(0xfffffff2)
                    },
                    glass_shadow: hexa(0x12161f2a),
                    stage_glass_top: if reduce_transparency {
                        hex(0x181e2c)
                    } else {
                        hexa(0x101622b8)
                    },
                    stage_glass_bottom: if reduce_transparency {
                        hex(0x101520)
                    } else {
                        hexa(0x090d16d4)
                    },
                    stage_glass_rim: if reduce_transparency {
                        hex(0x3a4354)
                    } else {
                        hexa(0xffffff42)
                    },
                    stage_glass_specular: if reduce_transparency {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    } else {
                        hexa(0xffffff38)
                    },
                    stage_glass_shadow: hexa(0x00000099),
                    metal_top: hex(0xe6eaf2),
                    metal_bottom: hex(0xd9dee9),
                    metal_rim: hexa(0x12161f20),
                    metal_inset: hexa(0x12161f28),
                    sapphire_top: hex(0x1f5ea8),
                    sapphire_bottom: hex(0x143f78),
                    sapphire_rim: hexa(0x88c8ffaa),
                    sapphire_glow: hexa(0x58b2ff88),
                    sapphire_ink: hex(0xffffff),
                    lock_top: hex(0x167a56),
                    lock_bottom: hex(0x0e573d),
                    lock_rim: hexa(0x70f0c6aa),
                    lock_glow: hexa(0x48dca878),
                    lock_ink: hex(0xf2fff9),
                    redo_top: hex(0xbd6418),
                    redo_bottom: hex(0x8f470c),
                    redo_rim: hexa(0xf7c082aa),
                    redo_glow: hexa(0xf2a14978),
                    redo_ink: hex(0xfff9f2),
                    auro_sapphire_top: hex(0x1f5ea8),
                    auro_sapphire_bottom: hex(0x143f78),
                    auro_sapphire_pool: hexa(0x66beff99),
                    auro_sapphire_sheen: hexa(0xd4eeff66),
                    auro_sapphire_rim: hexa(0x88c8ffaa),
                    auro_sapphire_shadow: hexa(0x0d2b5448),
                    auro_seaglass_top: hex(0x167a56),
                    auro_seaglass_bottom: hex(0x0e573d),
                    auro_seaglass_pool: hexa(0x5be6b694),
                    auro_seaglass_sheen: hexa(0xc2fce866),
                    auro_seaglass_rim: hexa(0x70f0c6aa),
                    auro_seaglass_shadow: hexa(0x0b422d40),
                    auro_tungsten_top: hex(0xbd6418),
                    auro_tungsten_bottom: hex(0x8f470c),
                    auro_tungsten_pool: hexa(0xffb5638c),
                    auro_tungsten_sheen: hexa(0xffe8cc66),
                    auro_tungsten_rim: hexa(0xf7c082aa),
                    auro_tungsten_shadow: hexa(0x66300840),
                    lens_white_top: hexa(0xfffffff2),
                    lens_white_bottom: hexa(0xdce6f5eb),
                    lens_white_caustic: hexa(0xdceeff88),
                    lens_white_rim: hexa(0xffffffee),
                    lens_sapphire_top: hexa(0x347ce8d8),
                    lens_sapphire_bottom: hexa(0x164bb8e6),
                    lens_sapphire_caustic: hexa(0x84ceff99),
                    lens_sapphire_rim: hexa(0xa4d6ffcc),
                    lens_shadow: hexa(0x12161f42),
                }
            }
        }
    }

    /// Returns the color for the `index`-th active agent (zero-based), paired with `self.on_who`.
    pub fn agent_color(&self, index: usize) -> Hsla {
        self.agent_palette[index % self.agent_palette.len()]
    }

    /// Returns the Stage Theme background scrim fill clamped to `0..=70%` opacity.
    pub fn scrim_color(&self, pct: u8) -> Hsla {
        let clamped = pct.min(70) as f32 / 100.0;
        hsla(0.0, 0.0, 0.0, clamped)
    }

    /// Subtle translucent backdrop for centered modal overlays (`Palette`, `Shortcuts`, `Confirm`).
    pub fn modal_backdrop(&self) -> Hsla {
        if self.reduce_transparency {
            match self.mode {
                ThemeMode::Dark => hexa(0x0a0a0ae6),
                ThemeMode::Light => hexa(0x12121299),
            }
        } else {
            match self.mode {
                ThemeMode::Dark => hexa(0x0000009e),
                ThemeMode::Light => hexa(0x1212125c),
            }
        }
    }
}

/// Shared layout geometry, typography sizes, and responsive formulas from Section 2A/2B/2E.
pub struct Geometry;

impl Geometry {
    // The editor has no top bar: the video starts at the window's top left corner. Every other
    // page keeps a strip this high for its few buttons.
    pub const TOPBAR_H: f32 = 64.0;
    /// Space between the topbar and the first panel of a page.
    pub const BODY_TOP_PAD: f32 = 16.0;
    /// Where macOS puts its first window button, so the three sit in the middle of
    /// `cinema::traffic_pill` (three 14 pt buttons, 60 pt from the first to the last).
    pub const MAC_TRAFFIC_LIGHT_POS: (f32, f32) = (
        crate::cinema::TRAFFIC_PILL.0 + (crate::cinema::TRAFFIC_PILL.2 - 60.0) * 0.5,
        crate::cinema::TRAFFIC_PILL.1 + (crate::cinema::TRAFFIC_PILL.3 - 14.0) * 0.5,
    );
    /// Left edge of the first thing beside the window buttons: past their pill and a gap.
    pub const MAC_LEFT_PAD: f32 =
        crate::cinema::TRAFFIC_PILL.0 + crate::cinema::TRAFFIC_PILL.2 + 8.0;
    /// Space between a menu's top and the top of the window: under the row with the
    /// title and Export.
    pub const HEAD_MENU_TOP: f32 = 60.0;
    /// Space between the side panel's edges and what is inside it.
    pub const PANEL_PAD: f32 = 12.0;

    // Page frame: every screen keeps the same outer margin, and panels sit one gap apart.
    pub const PAGE_MARGIN: f32 = 20.0;
    pub const PAGE_MARGIN_COMPACT: f32 = 14.0;
    pub const PANEL_GAP: f32 = 16.0;
    pub const PANEL_GAP_COMPACT: f32 = 10.0;
    pub const RADIUS_PANEL: f32 = 22.0;

    // Controls and buttons (worded buttons strictly 32..36px)
    pub const BTN_H: f32 = 34.0;
    pub const BTN_COMPACT_H: f32 = 32.0;
    pub const BTN_PRIMARY_H: f32 = 36.0;
    pub const ICON_BTN_W: f32 = 36.0;
    pub const ICON_BTN_W_MED: f32 = 34.0;
    pub const ICON_BTN_W_COMPACT: f32 = 32.0;

    // Stage chrome under video (strictly locked to video frame edges)
    pub const VOICE_MIN_H: f32 = 52.0;
    pub const VOICE_MIN_H_COMPACT: f32 = 40.0;
    pub const TRANSPORT_H: f32 = 40.0;
    pub const TRANSPORT_H_COMPACT: f32 = 36.0;

    // Timeline and shot strip
    pub const TIMELINE_HEADER_H: f32 = 26.0;
    pub const TIMELINE_RULER_H: f32 = 36.0;
    pub const TIMELINE_ROW_H: f32 = 18.0;
    pub const TIMELINE_BAR_H: f32 = 7.0;
    pub const TIMELINE_BAR_TOP: f32 = 5.0;
    pub const SHOT_STRIP_AUDIO_H: f32 = 12.0;
    pub const SHOT_STRIP_AUDIO_TOP: f32 = 8.0;
    pub const SHOT_STRIP_AGENT_LINE_H: f32 = 3.0;

    // Resizable panel clamps and splitter hit target
    pub const DRAWER_MIN_W_WIDE: f32 = 280.0;
    pub const DRAWER_MIN_W_MED: f32 = 260.0;
    pub const DRAWER_MAX_W: f32 = 720.0;
    pub const STAGE_MIN_W_WIDE: f32 = 440.0;
    pub const STAGE_MIN_W_MED: f32 = 360.0;
    pub const TIMELINE_MIN_H: f32 = 140.0;
    pub const EDITOR_TIMELINE_MIN_H: f32 = 190.0;
    pub const STAGE_MIN_H_WIDE: f32 = 220.0;
    pub const STAGE_MIN_H_MED: f32 = 200.0;
    pub const STACKED_DRAWER_MIN_H: f32 = 180.0;
    pub const STACKED_DRAWER_MAX_H_NARROW: f32 = 600.0;
    pub const SPLITTER_HIT_PX: f32 = 10.0;

    // Slim 2-view drawer
    pub const DRAWER_RAIL_W: f32 = 36.0;
    pub const DRAWER_TAB_BAR_H: f32 = 32.0;
    pub const DRAWER_TAB_CHIP_H: f32 = 28.0;
    pub const SIDE_GAP: f32 = 32.0;
    pub const ACTIVITY_ROW_MIN_H: f32 = 38.0;

    // Status bar
    pub const STATUSBAR_H: f32 = 30.0;
    pub const STATUSBAR_H_QUIET: f32 = 26.0;

    // Settings screen
    pub const SETTINGS_NAV_W: f32 = 240.0;
    pub const SETTINGS_CONTENT_MAX_W: f32 = 960.0;
    pub const SETTINGS_TOP_PAD: f32 = 28.0;
    pub const SETTINGS_NAV_ITEM_H: f32 = 35.0;
    pub const SETTINGS_NAV_ITEM_H_COMPACT: f32 = 32.0;
    pub const SETTINGS_ROW_MIN_H: f32 = 48.0;

    // Decision overlay
    pub const DECISION_MAX_W_TEXT: f32 = 780.0;
    pub const DECISION_MAX_W_MEDIA: f32 = 1080.0;
    pub const DECISION_CHOICE_MIN_H: f32 = 78.0;
    pub const DECISION_BADGE_SIZE: f32 = 38.0;
    pub const DECISION_BADGE_SKETCH_SIZE: f32 = 32.0;

    // Universal spacing and radii
    pub const GAP: f32 = 6.0;
    pub const INSET: f32 = 14.0;
    pub const POPOVER_GAP: f32 = 4.0;
    pub const POPOVER_EDGE: f32 = 8.0;
    pub const RADIUS_CHROME: f32 = 10.0;
    pub const RADIUS_CARD: f32 = 14.0;
    pub const RADIUS_PILL: f32 = 999.0;
    pub const RADIUS_GLASS: f32 = 18.0;
    pub const RADIUS_CAPSULE: f32 = 22.0;

    // Typography sizes (px)
    pub const TEXT_BRAND: f32 = 20.0;
    pub const TEXT_HEADLINE_MIN: f32 = 26.0;
    pub const TEXT_HEADLINE_MAX: f32 = 36.0;
    pub const TEXT_VOICE_WORKING: f32 = 17.0;
    pub const TEXT_VOICE_WORKING_COMPACT: f32 = 15.0;
    pub const TEXT_VOICE_IDLE: f32 = 13.0;
    pub const TEXT_SECTION: f32 = 22.0;
    pub const TEXT_CHOICE_TITLE: f32 = 18.0;
    pub const TEXT_ROW_TITLE: f32 = 15.0;
    pub const TEXT_BODY: f32 = 14.0;
    pub const TEXT_CONTROL_COMPACT: f32 = 13.0;
    pub const TEXT_MONO_CLOCK: f32 = 14.0;
    pub const TEXT_MONO_META: f32 = 12.0;
    pub const TEXT_MONO_CHIP: f32 = 12.0;

    // Responsive breakpoints
    pub const BREAKPOINT_WIDE: f32 = 1160.0;
    pub const BREAKPOINT_MEDIUM: f32 = 720.0;
    pub const BREAKPOINT_COMPACT_TOPBAR: f32 = 900.0;
    pub const BREAKPOINT_TIMELINE_OPEN_W: f32 = 1160.0;
    pub const BREAKPOINT_TIMELINE_OPEN_H: f32 = 760.0;

    // Motion durations (ms)
    pub const T_FAST_MS: u64 = 120;
    pub const T_UI_MS: u64 = 180;
    pub const T_PANEL_MS: u64 = 260;
    pub const THEME_REVEAL_MS: u64 = 600;

    /// Stage horizontal gutter: `clamp(24px, 3vw, 48px)`, tightening to `14px` below `900px`.
    pub fn gutter_for_width(w: f32) -> f32 {
        if w < Self::BREAKPOINT_COMPACT_TOPBAR {
            Self::INSET
        } else {
            (w * 0.03).clamp(24.0, 48.0)
        }
    }

    /// Outer page margin: `20px`, tightening to `14px` below `900px`.
    pub fn page_margin_for_width(w: f32) -> f32 {
        if w < Self::BREAKPOINT_COMPACT_TOPBAR {
            Self::PAGE_MARGIN_COMPACT
        } else {
            Self::PAGE_MARGIN
        }
    }

    /// Gap between neighboring panels: `16px`, tightening to `10px` below `900px`.
    pub fn panel_gap_for_width(w: f32) -> f32 {
        if w < Self::BREAKPOINT_COMPACT_TOPBAR {
            Self::PANEL_GAP_COMPACT
        } else {
            Self::PANEL_GAP
        }
    }

    /// Left topbar clearance for macOS traffic lights.
    pub fn mac_left_pad_for_width(w: f32, fullscreen: bool) -> f32 {
        if fullscreen {
            Self::page_margin_for_width(w)
        } else {
            Self::MAC_LEFT_PAD
        }
    }

    /// Topbar icon-only button width responsive to window width.
    pub fn icon_btn_w_for_width(w: f32) -> f32 {
        if w < Self::BREAKPOINT_COMPACT_TOPBAR {
            Self::ICON_BTN_W_COMPACT
        } else if w < 1100.0 {
            Self::ICON_BTN_W_MED
        } else {
            Self::ICON_BTN_W
        }
    }

    /// Timeline sticky layer-name column width (`clamp(116px, 12vw, 192px)`).
    pub fn timeline_label_w_for_width(w: f32) -> f32 {
        (w * 0.12).clamp(116.0, 192.0)
    }

    /// The side panel's width on wide desktops: two ninths of the window (`320px` at `1440px`),
    /// kept between `320px` and `440px`.
    pub fn drawer_width_for_inner(inner_w: f32) -> f32 {
        (inner_w * 2.0 / 9.0).round().clamp(320.0, 440.0)
    }

    /// The side panel's width in a window `w` by `h` until the person drags it: what a 16:9
    /// picture leaves that is as tall as the window allows over the smallest timeline, so the
    /// picture fills its column from side to side.
    pub fn drawer_width_beside_film(w: f32, h: f32) -> f32 {
        let around = crate::stage::FILM_TOP + crate::stage::TRANSPORT_BELOW_H;
        let picture_h = h - around - Self::EDITOR_TIMELINE_MIN_H;
        let column = picture_h * 16.0 / 9.0 + 2.0 * crate::stage::FILM_SIDE;
        (w - column)
            .ceil()
            .clamp(Self::drawer_width_for_inner(w), 440.0)
    }

    /// The open timeline's height in the editor: what a 16:9 picture in a column `left_w` wide,
    /// the room around it and the transport row under it leave of the window.
    /// A low, wide window keeps `EDITOR_TIMELINE_MIN_H`; its picture is then narrower.
    pub fn editor_timeline_height(body_h: f32, left_w: f32) -> f32 {
        let picture_w = left_w - 2.0 * crate::stage::FILM_SIDE;
        let around = crate::stage::FILM_TOP + crate::stage::TRANSPORT_BELOW_H;
        (body_h - around - picture_w * 9.0 / 16.0)
            .floor()
            .max(Self::EDITOR_TIMELINE_MIN_H)
    }

    /// Expanded timeline height responsive to window height.
    pub fn timeline_height_for_window(h: f32) -> f32 {
        if h <= 620.0 {
            (h * 0.30).clamp(180.0, 210.0)
        } else if h <= 740.0 {
            (h * 0.31).clamp(220.0, 250.0)
        } else {
            (h * 0.32).clamp(250.0, 350.0)
        }
    }

    /// Maximum allowed right drawer width for a wide window (`>= 1160px`).
    pub fn max_drawer_width_wide(inner_w: f32, side_gap: f32) -> f32 {
        (inner_w - side_gap - Self::STAGE_MIN_W_WIDE)
            .min(inner_w * 0.55)
            .clamp(Self::DRAWER_MIN_W_WIDE, Self::DRAWER_MAX_W)
    }

    /// Effective right drawer width on wide desktops. `None` returns the responsive default.
    pub fn clamp_drawer_width_wide(requested: Option<f32>, inner_w: f32, side_gap: f32) -> f32 {
        let default_w =
            Self::drawer_width_for_inner(inner_w).min((inner_w - side_gap - 480.0).max(320.0));
        match requested {
            None => default_w,
            Some(w) if !w.is_finite() => default_w,
            Some(w) => w.clamp(
                Self::DRAWER_MIN_W_WIDE,
                Self::max_drawer_width_wide(inner_w, side_gap),
            ),
        }
    }

    /// Maximum allowed right drawer width for a medium side-by-side window (`820..1159px`).
    pub fn max_drawer_width_medium(inner_w: f32, side_gap: f32) -> f32 {
        (inner_w - side_gap - Self::STAGE_MIN_W_MED)
            .min(inner_w * 0.52)
            .max(Self::DRAWER_MIN_W_MED)
    }

    /// Effective right drawer width on medium side-by-side windows.
    pub fn clamp_drawer_width_medium(requested: Option<f32>, inner_w: f32, side_gap: f32) -> f32 {
        let default_w = (inner_w * 0.39).clamp(328.0, 368.0);
        match requested {
            None => default_w,
            Some(w) if !w.is_finite() => default_w,
            Some(w) => w.clamp(
                Self::DRAWER_MIN_W_MED,
                Self::max_drawer_width_medium(inner_w, side_gap),
            ),
        }
    }

    /// Maximum allowed open timeline height given available inner height and stage minimum.
    pub fn max_timeline_height(inner_h: f32, timeline_gap: f32, min_stage_h: f32) -> f32 {
        (inner_h - timeline_gap - min_stage_h)
            .min(inner_h * 0.65)
            .max(Self::TIMELINE_MIN_H)
    }

    /// Effective open timeline height. `None` keeps `default_h`; `Some(h)` clamps cleanly.
    pub fn clamp_timeline_height(
        requested: Option<f32>,
        _viewport_h: f32,
        inner_h: f32,
        timeline_gap: f32,
        min_stage_h: f32,
        default_h: f32,
    ) -> f32 {
        match requested {
            None => default_h,
            Some(h) if !h.is_finite() => default_h,
            Some(h) => h.clamp(
                Self::TIMELINE_MIN_H,
                Self::max_timeline_height(inner_h, timeline_gap, min_stage_h),
            ),
        }
    }

    /// Effective stacked drawer height in compact medium (`scrollable = false`) or narrow
    /// (`scrollable = true`) layouts.
    pub fn clamp_stacked_drawer_height(
        requested: Option<f32>,
        inner_h: f32,
        timeline_h: f32,
        gaps: f32,
        default_h: f32,
        scrollable: bool,
    ) -> f32 {
        let max_h = if scrollable {
            Self::STACKED_DRAWER_MAX_H_NARROW
        } else {
            (inner_h - timeline_h - gaps - Self::STACKED_DRAWER_MIN_H)
                .max(Self::STACKED_DRAWER_MIN_H)
        };
        match requested {
            None => default_h,
            Some(h) if !h.is_finite() => default_h,
            Some(h) => h.clamp(Self::STACKED_DRAWER_MIN_H, max_h),
        }
    }

    /// Headline size formula: `clamp(26px, 1.4vw + 14px, 36px)`.
    pub fn headline_size_for_width(w: f32) -> f32 {
        (w * 0.014 + 14.0).clamp(Self::TEXT_HEADLINE_MIN, Self::TEXT_HEADLINE_MAX)
    }

    /// Working voice line size (`17px` wide, `16px` medium, `15px` narrow).
    pub fn voice_working_size_for_width(w: f32) -> f32 {
        if w < Self::BREAKPOINT_COMPACT_TOPBAR {
            Self::TEXT_VOICE_WORKING_COMPACT
        } else if w < 1340.0 {
            16.0
        } else {
            Self::TEXT_VOICE_WORKING
        }
    }

    /// Returns `true` when the timeline starts open automatically (`>= 1160 x 760`).
    pub fn timeline_starts_open(w: f32, h: f32) -> bool {
        w >= Self::BREAKPOINT_TIMELINE_OPEN_W && h >= Self::BREAKPOINT_TIMELINE_OPEN_H
    }

    /// Classifies the window width into Wide, Medium, or Narrow.
    pub fn breakpoint_for_width(w: f32) -> Breakpoint {
        if w >= Self::BREAKPOINT_WIDE {
            Breakpoint::Wide
        } else if w >= Self::BREAKPOINT_MEDIUM {
            Breakpoint::Medium
        } else {
            Breakpoint::Narrow
        }
    }

    /// Collapses any animation duration to `0ms` under macOS Reduce Motion.
    pub fn motion_ms(base_ms: u64, reduce_motion: bool) -> u64 {
        if reduce_motion { 0 } else { base_ms }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relative_luminance(c: Hsla) -> f32 {
        let rgba = c.to_rgb();
        let lin = |ch: f32| {
            if ch <= 0.03928 {
                ch / 12.92
            } else {
                ((ch + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(rgba.r) + 0.7152 * lin(rgba.g) + 0.0722 * lin(rgba.b)
    }

    fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn words_on_a_filled_accent_or_agent_read_in_both_themes() {
        for theme in [KinoTheme::dark(), KinoTheme::light()] {
            let on_agents = theme.agent_palette.map(|fill| (theme.on_who, fill));
            let on_accents = [
                (theme.on_accent, theme.accent),
                (theme.on_yellow, theme.yellow),
                (theme.on_solid, theme.solid),
                (theme.on_needs_orange, theme.needs_orange),
            ];
            for (words, fill) in on_agents.into_iter().chain(on_accents) {
                let ratio = contrast_ratio(words, fill);
                assert!(ratio >= 4.5, "{words:?} on {fill:?}: {ratio:.2}");
            }
        }
    }

    #[test]
    fn surfaces_are_opaque_and_neutral_in_both_themes() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for reduce in [false, true] {
                let theme = KinoTheme::for_mode(mode, reduce);
                for surface in [theme.bg0, theme.well, theme.bg1, theme.bg2] {
                    assert_eq!(surface.a, 1.0);
                    let c = gpui::Rgba::from(surface);
                    let spread = c.r.max(c.g).max(c.b) - c.r.min(c.g).min(c.b);
                    // Cool steel at most, never a color.
                    assert!(spread < 0.04, "surface has a color tint: {c:?}");
                }
            }
        }
    }

    #[test]
    fn light_timeline_bars_and_stage_glass_have_strong_contrast() {
        let light = KinoTheme::light();
        let bar_ratio = contrast_ratio(light.bar, light.well);
        let active_ratio = contrast_ratio(light.bar_active, light.well);
        assert!(
            bar_ratio >= 3.5,
            "light bar contrast on well should be >= 3.5, got {bar_ratio:.2}"
        );
        assert!(
            active_ratio >= 5.0,
            "light bar_active contrast on well should be >= 5.0, got {active_ratio:.2}"
        );
        // Light mode over dark stage footage stays smoked dark crystal, not opaque white.
        assert!(light.stage_glass_top.l < 0.25);
        assert!(light.stage_glass_bottom.l < 0.20);
    }

    #[test]
    fn geometry_responsive_formulas_match_spec() {
        assert_eq!(Geometry::gutter_for_width(800.0), 14.0);
        assert_eq!(Geometry::gutter_for_width(1000.0), 30.0);
        assert_eq!(Geometry::gutter_for_width(2000.0), 48.0);

        assert_eq!(Geometry::timeline_height_for_window(600.0), 180.0);
        assert_eq!(Geometry::timeline_height_for_window(700.0), 220.0);
        assert_eq!(Geometry::timeline_height_for_window(900.0), 288.0);
        assert_eq!(Geometry::timeline_height_for_window(1500.0), 350.0);

        assert!(Geometry::timeline_starts_open(1160.0, 760.0));
        assert!(!Geometry::timeline_starts_open(1159.0, 760.0));
        assert!(!Geometry::timeline_starts_open(1160.0, 759.0));

        assert_eq!(Geometry::drawer_width_for_inner(1440.0), 320.0);
        assert_eq!(Geometry::drawer_width_for_inner(1120.0), 320.0);
        assert_eq!(Geometry::drawer_width_for_inner(2400.0), 440.0);
        assert_eq!(Geometry::drawer_width_beside_film(1280.0, 800.0), 388.0);
        assert_eq!(Geometry::drawer_width_beside_film(1440.0, 1000.0), 320.0);
        assert_eq!(Geometry::drawer_width_beside_film(1600.0, 500.0), 440.0);
        assert_eq!(Geometry::page_margin_for_width(1440.0), 20.0);
        assert_eq!(Geometry::page_margin_for_width(800.0), 14.0);

        assert_eq!(Geometry::motion_ms(Geometry::THEME_REVEAL_MS, false), 600);
        assert_eq!(Geometry::motion_ms(Geometry::THEME_REVEAL_MS, true), 0);

        // Working voice headline is always larger than quiet idle voice line.
        assert!(Geometry::voice_working_size_for_width(800.0) > Geometry::TEXT_VOICE_IDLE);
        assert!(
            Geometry::voice_working_size_for_width(1440.0)
                > Geometry::voice_working_size_for_width(800.0)
        );
    }

    #[test]
    fn panel_clamp_helpers_preserve_defaults_clamp_bounds_and_survive_tiny_windows() {
        // Wide drawer: default matches existing formula.
        assert_eq!(Geometry::clamp_drawer_width_wide(None, 1440.0, 0.0), 320.0);
        // Min and max clamps on wide drawer.
        assert_eq!(
            Geometry::clamp_drawer_width_wide(Some(100.0), 1400.0, 16.0),
            Geometry::DRAWER_MIN_W_WIDE
        );
        assert_eq!(
            Geometry::clamp_drawer_width_wide(Some(999.0), 1400.0, 16.0),
            Geometry::DRAWER_MAX_W
        );
        // Tiny wide window never goes below min or panics.
        assert_eq!(
            Geometry::clamp_drawer_width_wide(Some(500.0), 300.0, 16.0),
            Geometry::DRAWER_MIN_W_WIDE
        );
        // NaN falls back to default.
        assert_eq!(
            Geometry::clamp_drawer_width_wide(Some(f32::NAN), 1440.0, 0.0),
            320.0
        );
        // Shrink then grow with same requested preference restores preferred width.
        let pref = Some(600.0);
        let shrunk = Geometry::clamp_drawer_width_wide(pref, 900.0, 16.0);
        let regrown = Geometry::clamp_drawer_width_wide(pref, 1400.0, 16.0);
        assert!(shrunk < 600.0);
        assert_eq!(regrown, 600.0);

        // Medium drawer.
        let med_default = (860.0_f32 * 0.39).clamp(328.0, 368.0);
        assert_eq!(
            Geometry::clamp_drawer_width_medium(None, 860.0, 10.0),
            med_default
        );
        assert_eq!(
            Geometry::clamp_drawer_width_medium(Some(100.0), 860.0, 10.0),
            Geometry::DRAWER_MIN_W_MED
        );
        assert!(Geometry::clamp_drawer_width_medium(Some(800.0), 860.0, 10.0) <= 860.0 * 0.52);

        // Timeline height: default preserved, allows > 350px when window fits.
        assert_eq!(
            Geometry::clamp_timeline_height(None, 900.0, 800.0, 16.0, 220.0, 288.0),
            288.0
        );
        assert_eq!(
            Geometry::clamp_timeline_height(Some(50.0), 900.0, 800.0, 16.0, 220.0, 288.0),
            Geometry::TIMELINE_MIN_H
        );
        assert_eq!(
            Geometry::clamp_timeline_height(Some(450.0), 900.0, 800.0, 16.0, 220.0, 288.0),
            450.0
        );
        assert_eq!(
            Geometry::clamp_timeline_height(Some(900.0), 900.0, 800.0, 16.0, 220.0, 288.0),
            520.0
        );
        assert_eq!(
            Geometry::clamp_timeline_height(Some(400.0), 300.0, 200.0, 16.0, 220.0, 180.0),
            Geometry::TIMELINE_MIN_H
        );

        // Stacked drawer height.
        assert_eq!(
            Geometry::clamp_stacked_drawer_height(None, 700.0, 150.0, 20.0, 290.0, false),
            290.0
        );
        assert_eq!(
            Geometry::clamp_stacked_drawer_height(Some(50.0), 700.0, 150.0, 20.0, 290.0, false),
            Geometry::STACKED_DRAWER_MIN_H
        );
        assert_eq!(
            Geometry::clamp_stacked_drawer_height(Some(900.0), 700.0, 150.0, 20.0, 290.0, false),
            350.0
        );
        assert_eq!(
            Geometry::clamp_stacked_drawer_height(Some(900.0), 700.0, 150.0, 20.0, 340.0, true),
            Geometry::STACKED_DRAWER_MAX_H_NARROW
        );
    }
}
