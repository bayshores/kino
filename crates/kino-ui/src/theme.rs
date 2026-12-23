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

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }
}

/// Responsive layout breakpoint, as in docs/rust-gpui-ux-spec.md (3B).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Breakpoint {
    /// Wide desktop (`w >= 1160px`): side-docked drawer, timeline auto-open when `h >= 760px`.
    Wide,
    /// Medium desktop (`720px <= w < 1160px`): side panel at full height, timeline under the video.
    Medium,
    /// Narrow window (`w < 720px`): single scrolling column inside fixed window chrome.
    Narrow,
}

/// Fixed hex helper returning GPUI `Hsla`.
#[inline]
pub fn hex(color: u32) -> Hsla {
    rgb(color).into()
}

/// Removes the tint from a hand-picked color (a blue-black becomes a plain dark
/// gray). Screens with many fixed sketch colors pass them through this.
pub fn matte_neutral(color: Hsla) -> Hsla {
    Hsla { s: 0.0, ..color }
}

/// Hex + alpha (`0xRRGGBBAA`) helper returning GPUI `Hsla`.
#[inline]
pub fn hexa(color: u32) -> Hsla {
    rgba(color).into()
}

/// Corner radius of a matte control: no pills, small soft corners.
pub fn matte_radius(radius: f32, height: f32) -> f32 {
    if height <= 64.0 {
        radius.min(7.0)
    } else {
        radius.min(12.0)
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

/// Every color of the app, checked for contrast by the tests below.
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

    // One silver accent; only trouble and a running recording keep a color.
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub voice: Hsla,
    pub solid: Hsla,
    pub ok: Hsla,
    pub err: Hsla,
    pub rec: Hsla,
    pub bar: Hsla,

    /// A quiet tone for each of the agents that work at once.
    pub agent_palette: [Hsla; 4],

    /// Outline of a floating sheet.
    pub glass_border: Hsla,

    // The prompt box of a new video
    pub dock_pill_hover: Hsla,
    pub dock_ink: Hsla,
    pub dock_ink_mid: Hsla,
    pub dock_ink_muted: Hsla,

    /// Ground of the stage where there is no picture.
    pub stage_plain_bg: Hsla,
    /// What waits for the person.
    pub needs_orange: Hsla,

    // The main action and picked states
    pub sapphire_top: Hsla,
    pub sapphire_rim: Hsla,
    pub sapphire_ink: Hsla,

    pub auro_sapphire_rim: Hsla,
}

impl KinoTheme {
    /// White ink and silver light on near-black, no outlines.
    pub fn dark() -> Self {
        Self::for_mode(ThemeMode::Dark, false)
    }

    /// Near-black ink on a cold pale ground, no outlines.
    pub fn light() -> Self {
        Self::for_mode(ThemeMode::Light, false)
    }

    /// Constructs the theme for `mode` and macOS `reduce_transparency` preference.
    ///
    /// One accent, `silver`: what kino does is told by words and by light. Words are one ink, a
    /// little lighter where something matters less, never a dim gray.
    pub fn for_mode(mode: ThemeMode, reduce_transparency: bool) -> Self {
        let dark = mode.is_dark();
        let pick = |in_dark: u32, in_light: u32| hex(if dark { in_dark } else { in_light });
        let agents = if dark {
            [0xe6eef6, 0xb8c8d8, 0x93a7bb, 0xcfd6dd]
        } else {
            [0xb9c9d8, 0xd3dee8, 0x9fb3c6, 0xe4ebf2]
        };
        let boxes = BoxFills::of(mode, reduce_transparency, false);
        let bg0 = pick(0x06080b, 0xf3f5f7);
        let ink = pick(0xffffff, 0x0a0f14);
        let silver = pick(0xe8f1fa, 0x22303e);
        let rim = silver.opacity(0.4);
        let clear = hsla(0.0, 0.0, 0.0, 0.0);
        Self {
            mode,
            reduce_transparency,
            increase_contrast: false,
            boxes,
            bg0,
            well: pick(0x080a0c, 0xebeef0),
            bg1: pick(0x0d0f12, 0xfbfcfd),
            bg2: pick(0x14171a, 0xffffff),
            line: clear,
            line_soft: clear,
            fg0: ink,
            fg_mid: ink.opacity(0.92),
            fg1: ink.opacity(0.84),
            fg2: ink.opacity(0.76),
            accent: silver,
            on_accent: pick(0x0b1015, 0xffffff),
            voice: pick(0xff9a55, 0x121212),
            solid: silver,
            ok: silver,
            err: pick(0xff6b61, 0xb3261e),
            rec: hex(0xf0281c),
            bar: pick(0x3b444d, 0x6d767f),
            agent_palette: agents.map(hex),
            glass_border: clear,
            dock_pill_hover: boxes.bubble,
            dock_ink: ink,
            dock_ink_mid: ink.opacity(0.92),
            dock_ink_muted: ink.opacity(0.84),
            stage_plain_bg: bg0,
            needs_orange: silver,
            sapphire_top: pick(0x1a222b, 0xffffff),
            sapphire_rim: rim,
            sapphire_ink: ink,
            auro_sapphire_rim: rim,
        }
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
        self.glass_border = self.line;
        self.sapphire_ink = self.fg0;
        self.dock_pill_hover = self.boxes.bubble;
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
        self.dock_pill_hover = self.boxes.bubble;
        self
    }

    /// Returns the color for the `index`-th active agent (zero-based).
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

/// Shared layout geometry, typography sizes, and responsive formulas
/// (docs/rust-gpui-ux-spec.md, 2 and 3).
pub struct Geometry;

impl Geometry {
    // The editor has no top bar: the video starts at the window's top left corner. Every other
    // page keeps a strip this high for its few buttons.
    pub const TOPBAR_H: f32 = 64.0;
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

    // Controls and buttons (worded buttons strictly 32..36px)
    pub const BTN_H: f32 = 34.0;
    pub const BTN_COMPACT_H: f32 = 32.0;

    // Stage chrome under video (strictly locked to video frame edges)
    pub const VOICE_MIN_H: f32 = 52.0;
    pub const VOICE_MIN_H_COMPACT: f32 = 40.0;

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

    // The side panel
    pub const ACTIVITY_ROW_MIN_H: f32 = 38.0;

    // Decision overlay
    pub const DECISION_MAX_W_MEDIA: f32 = 1080.0;
    pub const DECISION_BADGE_SKETCH_SIZE: f32 = 32.0;

    // Universal spacing and radii
    pub const GAP: f32 = 6.0;
    pub const INSET: f32 = 14.0;
    pub const RADIUS_CHROME: f32 = 10.0;

    // Typography sizes (px)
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
    pub const TEXT_MONO_META: f32 = 12.0;
    pub const TEXT_MONO_CHIP: f32 = 12.0;

    // Responsive breakpoints
    pub const BREAKPOINT_WIDE: f32 = 1160.0;
    pub const BREAKPOINT_MEDIUM: f32 = 720.0;
    pub const BREAKPOINT_COMPACT_TOPBAR: f32 = 900.0;
    pub const BREAKPOINT_TIMELINE_OPEN_W: f32 = 1160.0;
    pub const BREAKPOINT_TIMELINE_OPEN_H: f32 = 760.0;

    /// How long the light and dark themes take to cross over.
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

    /// Left topbar clearance for macOS traffic lights.
    pub fn mac_left_pad_for_width(w: f32, fullscreen: bool) -> f32 {
        if fullscreen {
            Self::page_margin_for_width(w)
        } else {
            Self::MAC_LEFT_PAD
        }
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
    fn words_on_a_filled_accent_read_in_both_themes() {
        for theme in [KinoTheme::dark(), KinoTheme::light()] {
            let ratio = contrast_ratio(theme.on_accent, theme.accent);
            assert!(ratio >= 4.5, "{:?}: {ratio:.2}", theme.mode);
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
    fn light_timeline_bars_have_strong_contrast() {
        let light = KinoTheme::light();
        let bar_ratio = contrast_ratio(light.bar, light.well);
        assert!(
            bar_ratio >= 3.5,
            "light bar contrast on well should be >= 3.5, got {bar_ratio:.2}"
        );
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
