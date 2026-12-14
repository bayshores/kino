//! Shared design system for kino's native GPUI desktop UI.
//!
//! All colors, layout geometry, bundled font registration, and closed-form spring motion
//! live here so every screen and component shares one exact visual rhythm.

use std::borrow::Cow;
use std::collections::HashSet;

use gpui::{App, Hsla, SharedString, hsla, rgb, rgba};
use serde::{Deserialize, Serialize};

/// Canonical family names registered from bundled `.ttf` files.
pub const FONT_DISPLAY: &str = "Bricolage Grotesque";
pub const FONT_MONO: &str = "DM Mono";
pub const FONT_CODE_MONO: &str = "JetBrains Mono";
pub const FONT_UI_SANS: &str = ".AppleSystemUIFont";

const BRICOLAGE_VARIABLE_TTF: &[u8] =
    include_bytes!("../../../assets/fonts/BricolageGrotesque-Variable.ttf");
const DM_MONO_REGULAR_TTF: &[u8] = include_bytes!("../../../assets/fonts/DMMono-Regular.ttf");
const DM_MONO_MEDIUM_TTF: &[u8] = include_bytes!("../../../assets/fonts/DMMono-Medium.ttf");
const JETBRAINS_MONO_REGULAR_TTF: &[u8] =
    include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
const JETBRAINS_MONO_BOLD_TTF: &[u8] =
    include_bytes!("../../../assets/fonts/JetBrainsMono-Bold.ttf");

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

/// Registers the bundled normalized `.ttf` fonts (`Bricolage Grotesque`, `DM Mono`,
/// `JetBrains Mono`) into GPUI's `TextSystem`.
///
/// Safe to call once on app startup (and in headless snapshot tests).
pub fn register_bundled_fonts(cx: &App) -> BundledFonts {
    let before: HashSet<String> = cx.text_system().all_font_names().into_iter().collect();

    let faces = vec![
        Cow::Borrowed(BRICOLAGE_VARIABLE_TTF),
        Cow::Borrowed(DM_MONO_REGULAR_TTF),
        Cow::Borrowed(DM_MONO_MEDIUM_TTF),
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

    BundledFonts {
        display: resolve_font_name(&after, FONT_DISPLAY, "Bricolage"),
        mono: resolve_font_name(&after, FONT_MONO, "DM Mono"),
        code_mono: resolve_font_name(&after, FONT_CODE_MONO, "JetBrains Mono"),
        ui_sans: SharedString::from(FONT_UI_SANS),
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

/// Hex + alpha (`0xRRGGBBAA`) helper returning GPUI `Hsla`.
#[inline]
pub fn hexa(color: u32) -> Hsla {
    rgba(color).into()
}

/// Complete WCAG-AA verified color palette for kino (zero purple).
///
/// Fixed ink tokens (`on_yellow`, `on_who`, `on_rec`) never flip with theme mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KinoTheme {
    pub mode: ThemeMode,
    pub reduce_transparency: bool,

    // Surfaces
    pub bg0: Hsla,
    pub well: Hsla,
    pub bg1: Hsla,
    pub bg2: Hsla,

    // Hairline borders
    pub line: Hsla,
    pub line_soft: Hsla,

    // Foreground inks
    pub fg0: Hsla,
    pub fg_mid: Hsla,
    pub fg1: Hsla,
    pub fg2: Hsla,

    // Brand and semantic accents (zero purple)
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
    pub cta_sapphire_border: Hsla,
    pub cta_sapphire_fg: Hsla,
    pub cta_mercury_bg: Hsla,
    pub cta_mercury_border: Hsla,
    pub cta_mercury_fg: Hsla,
    pub cta_cobalt_bg: Hsla,
    pub cta_cobalt_border: Hsla,
    pub cta_cobalt_fg: Hsla,
    pub cta_obsidian_bg: Hsla,
    pub cta_obsidian_border: Hsla,
    pub cta_obsidian_fg: Hsla,
    pub cta_slate_bg: Hsla,
    pub cta_slate_border: Hsla,
    pub cta_slate_fg: Hsla,

    // Plain-mode architectural stage surface & NeedsBar orange
    pub stage_plain_bg: Hsla,
    pub needs_orange: Hsla,
    pub on_needs_orange: Hsla,
}

impl KinoTheme {
    /// Fixed hex constant for ink on `#f7d417` yellow fills (`#121212`).
    pub const ON_YELLOW_HEX: u32 = 0x121212;
    /// Fixed hex constant for ink on bright agent identity fills (`#121212`).
    pub const ON_WHO_HEX: u32 = 0x121212;
    /// Brand yellow hex (`#f7d417`).
    pub const YELLOW_HEX: u32 = 0xf7d417;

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
        let on_yellow = hex(Self::ON_YELLOW_HEX);
        let on_who = hex(Self::ON_WHO_HEX);
        let yellow = hex(Self::YELLOW_HEX);
        let rec = hex(0xf0281c);
        let on_rec = hex(0xffffff);
        let bar_active = hex(0x8d96a3);
        let agent_palette = [
            hex(0xf7d417), // Agent 1: kino yellow
            hex(0x6fd3a0), // Agent 2: mint green
            hex(0x7ab8f5), // Agent 3: sky blue
            hex(0xf5a16e), // Agent 4: warm apricot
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
                let (tahoe_glass_bg, tahoe_glass_hover, tahoe_glass_border) =
                    if reduce_transparency {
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
                    bg0: hex(0x090b0f),
                    well,
                    bg1,
                    bg2: hex(0x1c2230),
                    line,
                    line_soft,
                    fg0: hex(0xf2f4f8),
                    fg_mid: hex(0xc2c8d4),
                    fg1: hex(0x8b93a3),
                    fg2: hex(0x636b7a),
                    yellow,
                    accent: hex(0x7aa4d6),
                    on_accent: hex(0xf6f9fe),
                    voice: yellow,
                    voice_bg: hsla(0.0, 0.0, 0.0, 0.0),
                    solid: hex(0x274d7a),
                    on_solid: hex(0xf6f9fe),
                    ok: hex(0x6fd3a0),
                    err: hex(0xff5b4f),
                    rec,
                    on_rec,
                    bar: hex(0x475063),
                    bar_active,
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
                    dock_ink: hex(0xf2f4f8),
                    dock_ink_mid: hexa(0xeef2f8cc),
                    dock_ink_muted: hexa(0xd6deeb8c),
                    cta_sapphire_bg: hex(0x274d7a),
                    cta_sapphire_border: hexa(0x9bc4f266),
                    cta_sapphire_fg: hex(0xf6f9fe),
                    cta_mercury_bg: hex(0x2a303a),
                    cta_mercury_border: hexa(0xd2dce84d),
                    cta_mercury_fg: hex(0xf4f6fa),
                    cta_cobalt_bg: hex(0x20406a),
                    cta_cobalt_border: hexa(0x8bb6ea5c),
                    cta_cobalt_fg: hex(0xf5f8fd),
                    cta_obsidian_bg: hex(0x1f232b),
                    cta_obsidian_border: hexa(0xffffff2e),
                    cta_obsidian_fg: hex(0xf2f4f8),
                    cta_slate_bg: hex(0x2b3648),
                    cta_slate_border: hexa(0xa8bdd84d),
                    cta_slate_fg: hex(0xf4f7fb),
                    stage_plain_bg: hex(0x0b0d11),
                    needs_orange: hex(0xd96b27),
                    on_needs_orange: hex(0xffffff),
                }
            }
            ThemeMode::Light => {
                let well = hex(0xebeae4);
                let bg1 = hex(0xfbfaf7);
                let line = if reduce_transparency {
                    hex(0xc4c0b5)
                } else {
                    hexa(0x12161f21)
                };
                let line_soft = if reduce_transparency {
                    hex(0xdedbd2)
                } else {
                    hexa(0x12161f12)
                };
                let (glass_surface, glass_surface_strong, glass_border, glass_highlight) =
                    if reduce_transparency {
                        (well, bg1, line, hsla(0.0, 0.0, 0.0, 0.0))
                    } else {
                        (
                            hexa(0xf8f8f6db),
                            hexa(0xfbfaf8fa),
                            hexa(0x12161f24),
                            hexa(0xffffff99),
                        )
                    };
                let (tahoe_glass_bg, tahoe_glass_hover, tahoe_glass_border) =
                    if reduce_transparency {
                        (bg1, hex(0xe3e1d9), line)
                    } else {
                        (hexa(0xf6f5f1d9), hexa(0xefede7f0), hexa(0x14181f24))
                    };
                let (dock_pill_bg, dock_pill_hover, dock_pill_active) = if reduce_transparency {
                    (hex(0xe2dfd7), hex(0xd5d1c7), hex(0xc8d9ee))
                } else {
                    (hexa(0x14181f0e), hexa(0x14181f1a), hexa(0x1f4b8024))
                };

                Self {
                    mode,
                    reduce_transparency,
                    bg0: hex(0xf3f2ed),
                    well,
                    bg1,
                    bg2: hex(0xe4e2da),
                    line,
                    line_soft,
                    fg0: hex(0x12151c),
                    fg_mid: hex(0x3a3f4a),
                    fg1: hex(0x585f6d),
                    fg2: hex(0x747b88),
                    yellow,
                    accent: hex(0x1e4a7c),
                    on_accent: hex(0xf7fafe),
                    voice: hex(0x121212),
                    voice_bg: yellow,
                    solid: hex(0x1e4a7c),
                    on_solid: hex(0xf7fafe),
                    ok: hex(0x1a6e43),
                    err: hex(0xb8140a),
                    rec,
                    on_rec,
                    bar: hex(0xa3a6b0),
                    bar_active,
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
                    dock_ink: hex(0x14171d),
                    dock_ink_mid: hexa(0x14171dcc),
                    dock_ink_muted: hexa(0x14171d8a),
                    cta_sapphire_bg: hex(0x1e4a7c),
                    cta_sapphire_border: hexa(0x14335780),
                    cta_sapphire_fg: hex(0xf7fafe),
                    cta_mercury_bg: hex(0x28303b),
                    cta_mercury_border: hexa(0x14181f4d),
                    cta_mercury_fg: hex(0xf6f8fb),
                    cta_cobalt_bg: hex(0x1a3e6b),
                    cta_cobalt_border: hexa(0x112a4a7a),
                    cta_cobalt_fg: hex(0xf6f9fe),
                    cta_obsidian_bg: hex(0x1c2028),
                    cta_obsidian_border: hexa(0x0c0e127a),
                    cta_obsidian_fg: hex(0xf6f7fa),
                    cta_slate_bg: hex(0x29384d),
                    cta_slate_border: hexa(0x1722307a),
                    cta_slate_fg: hex(0xf6f8fc),
                    stage_plain_bg: hex(0xf2f0ea),
                    needs_orange: hex(0xc75b16),
                    on_needs_orange: hex(0xffffff),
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
    // Topbar and macOS titlebar
    pub const TOPBAR_H: f32 = 52.0;
    pub const MAC_TRAFFIC_LIGHT_POS: (f32, f32) = (22.0, 20.0);
    pub const MAC_LEFT_PAD: f32 = 94.0;
    pub const MAC_LEFT_PAD_COMPACT: f32 = 88.0;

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

    // Slim 3-view drawer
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
    pub const TEXT_VOICE_WORKING: f32 = 22.0;
    pub const TEXT_VOICE_WORKING_COMPACT: f32 = 18.0;
    pub const TEXT_VOICE_IDLE: f32 = 16.0;
    pub const TEXT_SECTION: f32 = 22.0;
    pub const TEXT_CHOICE_TITLE: f32 = 18.0;
    pub const TEXT_ROW_TITLE: f32 = 15.0;
    pub const TEXT_BODY: f32 = 14.0;
    pub const TEXT_CONTROL_COMPACT: f32 = 13.0;
    pub const TEXT_MONO_CLOCK: f32 = 14.0;
    pub const TEXT_MONO_META: f32 = 12.0;
    pub const TEXT_MONO_CHIP: f32 = 11.0;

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

    /// Left topbar clearance for macOS traffic lights.
    pub fn mac_left_pad_for_width(w: f32, fullscreen: bool) -> f32 {
        if fullscreen {
            Self::gutter_for_width(w)
        } else if w < Self::BREAKPOINT_COMPACT_TOPBAR {
            Self::MAC_LEFT_PAD_COMPACT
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

    /// Side-docked 3-view drawer width on wide desktops:
    /// `clamp(400px, w - 2*gutter - 32px - stage_w, 520px)`.
    pub fn drawer_width_for_window(w: f32, stage_w: f32) -> f32 {
        let gutter = Self::gutter_for_width(w);
        let available = w - 2.0 * gutter - Self::SIDE_GAP - stage_w;
        available.clamp(400.0, 520.0)
    }

    /// Expanded timeline height responsive to window height.
    pub fn timeline_height_for_window(h: f32) -> f32 {
        if h <= 620.0 {
            (h * 0.30).clamp(180.0, 210.0)
        } else if h <= 740.0 {
            (h * 0.31).clamp(220.0, 250.0)
        } else {
            (h * 0.28).clamp(250.0, 350.0)
        }
    }

    /// Headline size formula: `clamp(26px, 1.4vw + 14px, 36px)`.
    pub fn headline_size_for_width(w: f32) -> f32 {
        (w * 0.014 + 14.0).clamp(Self::TEXT_HEADLINE_MIN, Self::TEXT_HEADLINE_MAX)
    }

    /// Working voice line size (`22px` wide, `18px` at `<= 1339px`).
    pub fn voice_working_size_for_width(w: f32) -> f32 {
        if w <= 1339.0 {
            Self::TEXT_VOICE_WORKING_COMPACT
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

/// Exact closed-form damped harmonic oscillator spring for UI transitions.
///
/// Supports underdamped, critically damped, and overdamped motion with zero integration
/// drift. When `reduce_motion` is `true`, every query snaps instantaneously to `to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringAnim {
    pub from: f32,
    pub to: f32,
    pub initial_velocity: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
    pub reduce_motion: bool,
}

impl SpringAnim {
    /// Creates a spring with explicit stiffness and damping.
    pub fn new(from: f32, to: f32, stiffness: f32, damping: f32, reduce_motion: bool) -> Self {
        Self {
            from,
            to,
            initial_velocity: 0.0,
            stiffness: stiffness.max(1e-4),
            damping: damping.max(0.0),
            mass: 1.0,
            reduce_motion,
        }
    }

    /// Critically damped spring (zero overshoot) tuned to `stiffness`.
    pub fn critically_damped(from: f32, to: f32, stiffness: f32, reduce_motion: bool) -> Self {
        let k = stiffness.max(1e-4);
        let c = 2.0 * k.sqrt();
        Self::new(from, to, k, c, reduce_motion)
    }

    /// Fast tactile spring for chips, toggles, and focus moves (`~180ms` settle).
    pub fn snappy(from: f32, to: f32, reduce_motion: bool) -> Self {
        Self::new(from, to, 360.0, 32.0, reduce_motion)
    }

    /// Calm panel spring for drawer / stage morphs (`~260ms` settle).
    pub fn panel(from: f32, to: f32, reduce_motion: bool) -> Self {
        Self::critically_damped(from, to, 220.0, reduce_motion)
    }

    /// Attaches an initial velocity (units per second) for interruptible handoffs.
    pub fn with_velocity(mut self, velocity: f32) -> Self {
        self.initial_velocity = velocity;
        self
    }

    /// Samples `(position, velocity)` at `t` seconds after launch.
    pub fn sample(&self, t: f32) -> (f32, f32) {
        if self.reduce_motion {
            return (self.to, 0.0);
        }
        if t <= 0.0 {
            return (self.from, self.initial_velocity);
        }

        let x0 = self.from - self.to;
        let v0 = self.initial_velocity;
        let omega0 = (self.stiffness / self.mass).sqrt();
        let zeta = self.damping / (2.0 * (self.stiffness * self.mass).sqrt());

        let (x, v) = if zeta < 1.0 - 1e-5 {
            // Underdamped
            let omega_d = omega0 * (1.0 - zeta * zeta).sqrt();
            let decay = (-zeta * omega0 * t).exp();
            let a = x0;
            let b = (v0 + zeta * omega0 * x0) / omega_d;
            let (s, c) = (omega_d * t).sin_cos();
            let pos = decay * (a * c + b * s);
            let vel = decay
                * ((-zeta * omega0 * a + omega_d * b) * c
                    + (-zeta * omega0 * b - omega_d * a) * s);
            (pos, vel)
        } else if (zeta - 1.0).abs() <= 1e-5 {
            // Critically damped
            let decay = (-omega0 * t).exp();
            let a = x0;
            let b = v0 + omega0 * x0;
            let pos = decay * (a + b * t);
            let vel = decay * (b - omega0 * (a + b * t));
            (pos, vel)
        } else {
            // Overdamped
            let root = (zeta * zeta - 1.0).sqrt();
            let r1 = -omega0 * (zeta - root);
            let r2 = -omega0 * (zeta + root);
            let c1 = (v0 - r2 * x0) / (r1 - r2);
            let c2 = x0 - c1;
            let e1 = (r1 * t).exp();
            let e2 = (r2 * t).exp();
            let pos = c1 * e1 + c2 * e2;
            let vel = c1 * r1 * e1 + c2 * r2 * e2;
            (pos, vel)
        };

        (self.to + x, v)
    }

    /// Convenience helper returning only the interpolated position at time `t`.
    pub fn value(&self, t: f32) -> f32 {
        self.sample(t).0
    }

    /// Returns `true` once position and velocity have converged within tolerance.
    pub fn is_settled(&self, t: f32) -> bool {
        if self.reduce_motion {
            return true;
        }
        let (pos, vel) = self.sample(t);
        (pos - self.to).abs() < 1e-3 && vel.abs() < 1e-3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_ink_tokens_never_flip_across_themes() {
        let dark = KinoTheme::dark();
        let light = KinoTheme::light();
        let expected_ink = hex(0x121212);

        assert_eq!(dark.on_yellow, expected_ink);
        assert_eq!(light.on_yellow, expected_ink);
        assert_eq!(dark.on_who, expected_ink);
        assert_eq!(light.on_who, expected_ink);
        assert_eq!(dark.yellow, hex(0xf7d417));
        assert_eq!(light.yellow, hex(0xf7d417));
        assert_eq!(light.voice, expected_ink);
        assert_eq!(light.voice_bg, hex(0xf7d417));
        assert_eq!(dark.voice, hex(0xf7d417));
        assert_eq!(dark.voice_bg.a, 0.0);
    }

    #[test]
    fn reduce_transparency_uses_opaque_surface_fallbacks() {
        let dark_rt = KinoTheme::for_mode(ThemeMode::Dark, true);
        let light_rt = KinoTheme::for_mode(ThemeMode::Light, true);

        assert_eq!(dark_rt.glass_surface, dark_rt.well);
        assert_eq!(dark_rt.glass_surface_strong, dark_rt.bg1);
        assert_eq!(dark_rt.glass_border, dark_rt.line);
        assert_eq!(light_rt.glass_surface, light_rt.well);
        assert_eq!(light_rt.glass_surface_strong, light_rt.bg1);
        assert_eq!(light_rt.glass_border, light_rt.line);
    }

    #[test]
    fn geometry_responsive_formulas_match_spec() {
        assert_eq!(Geometry::gutter_for_width(800.0), 14.0);
        assert_eq!(Geometry::gutter_for_width(1000.0), 30.0);
        assert_eq!(Geometry::gutter_for_width(2000.0), 48.0);

        assert_eq!(Geometry::timeline_height_for_window(600.0), 180.0);
        assert_eq!(Geometry::timeline_height_for_window(700.0), 220.0);
        assert_eq!(Geometry::timeline_height_for_window(900.0), 252.0);
        assert_eq!(Geometry::timeline_height_for_window(1500.0), 350.0);

        assert!(Geometry::timeline_starts_open(1160.0, 760.0));
        assert!(!Geometry::timeline_starts_open(1159.0, 760.0));
        assert!(!Geometry::timeline_starts_open(1160.0, 759.0));

        assert!((Geometry::drawer_width_for_window(1440.0, 820.0) - 501.6).abs() < 1e-3);
        assert_eq!(Geometry::drawer_width_for_window(1160.0, 720.0), 400.0);
        assert_eq!(Geometry::drawer_width_for_window(2000.0, 800.0), 520.0);

        assert_eq!(Geometry::motion_ms(Geometry::THEME_REVEAL_MS, false), 600);
        assert_eq!(Geometry::motion_ms(Geometry::THEME_REVEAL_MS, true), 0);
    }

    #[test]
    fn spring_anim_converges_and_respects_reduce_motion() {
        let under = SpringAnim::snappy(0.0, 1.0, false);
        let crit = SpringAnim::panel(0.0, 1.0, false);
        let over = SpringAnim::new(0.0, 1.0, 100.0, 30.0, false);

        for s in [under, crit, over] {
            assert!((s.value(0.0) - 0.0).abs() < 1e-5);
            assert!((s.value(2.0) - 1.0).abs() < 1e-2);
            assert!(s.is_settled(3.0));
        }

        let reduced = SpringAnim::snappy(0.0, 1.0, true);
        assert_eq!(reduced.sample(0.0), (1.0, 0.0));
        assert!(reduced.is_settled(0.0));
    }
}
