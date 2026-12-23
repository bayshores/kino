//! The `Settings` screen: one page of tiles. Each tile draws its setting as it is now; a click
//! opens it into a panel with every option (`AppScreen::Settings(section)`), and Done, Escape or
//! a click outside folds the panel back into its tile.
//!
//! `settings_tiles` draws the tiles and `settings_panels` the options.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, SharedString, Window, div, linear_color_stop,
    linear_gradient, prelude::*, px,
};

use crate::cinema::{self, ButtonSize, SlabTone, ink};
use crate::motion::lerp;
use crate::state::{AppScreen, AppState, SettingsSection, ToggleShortcuts, ToggleTheme};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemePreference, hex};

thread_local! {
    static LAST_PANEL_SECTION: Cell<Option<SettingsSection>> = const { Cell::new(None) };
    static PANEL_RENDERED_LAST_FRAME: Cell<bool> = const { Cell::new(false) };
    /// Where the open panel's rows are scrolled to.
    static PANEL_SCROLL: gpui::ScrollHandle = gpui::ScrollHandle::new();
}

/// Interactive events emitted by controls inside the `Settings` screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsEvent {
    /// Open a tile's panel, or close it with `General`.
    SelectSection(SettingsSection),
    SetThemePreference(ThemePreference),
    SetStageMode(crate::state::StageBackgroundMode),
    SetStageMotion(crate::state::StageMotionMode),
    /// Use this background on Home from now on.
    PickAppIcon(kino_schema::AppIcon),
    PickBackground(String),
    ToggleEasterEggs,
    SetScrimPct(u8),
    ToggleReduceMotion,
    ToggleReduceTransparency,
    InstallPackFromFolder,
    ToggleBrowsePacks,
    InstallCuratedPack(String),
    UninstallPack(String),
    // Agents
    ToggleAgentToolsRead,
    ToggleChannels,
    ToggleWebMediaSearch,
    CopyMcpConfig,
    /// Save the Claude Desktop extension (`kino.mcpb`) to Downloads and show it in Finder.
    SaveClaudeDesktopBundle,
    /// Hand Cursor or VS Code (`app`) its link that adds kino's MCP server.
    OpenMcpInstallLink {
        app: &'static str,
        link: String,
    },
    OpenTerminalSignIn(String),
    OpenExternalInstall(String),
    RecheckReadiness,
    /// Connect an agent to this kino, or bring it up to date.
    ConnectAgent(kino_agent::setup::SingleClient),
    InstallCommand,
    SetMaxHelperAgents(u8),
    // Stops
    ToggleStopStoryboard,
    ToggleStopRoughCut,
    ToggleStopColor,
    ToggleStopSound,
    StepSkipUnder {
        stop: String,
        delta: i32,
    },
    // Approvals
    SetApprovalPolicy {
        key: String,
        policy: String,
    },
    StepFinalRenderFrames(i32),
    StepImportMegabytes(i32),
    // Export
    SetExportFormat(String),
    SetExportAspect(String),
    SetExportResolution(String),
    SetExportFps(u32),
    SetExportQuality(String),
    SetExportEncoder(String),
    SetExportPreset(String),
    // Render
    SetRenderGpu(String),
    SetRenderFramesAtOnce(u8),
    StepRenderFreeMemPct(i32),
    SetRenderDraftSize(u16),
    /// Frames at once, memory kept free and helper agents, set together.
    SetPerformancePreset(PerfPreset),
    OpenSystemScreenRecording,
    OpenPermissions,
    CopyBrewInstallCommand,
    // Notify
    /// Questions, saved films and failed renders.
    ToggleNotifyNeedsYou,
    ToggleNotifyQuiet,
    ToggleTaps,
    RequestNotifyPermission,
    // Storage
    OpenStorageFolder,
    CopyStoragePath,
    /// `renders`, `preview`, `frames`, or `all`.
    ClearCache(String),
    TogglePreviewCache,
    StepCacheLimitMb {
        kind: String,
        delta: i32,
    },
    OpenShortcuts,
    // Updates
    ToggleAutoCheckUpdates,
    CheckForUpdates,
    DownloadUpdate,
    RestartToUpdate,
}

/// How hard kino works the Mac while it renders and runs agents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PerfPreset {
    Quiet,
    Balanced,
    Max,
}

impl PerfPreset {
    pub const ALL: [Self; 3] = [Self::Quiet, Self::Balanced, Self::Max];

    /// Frames rendered at once (0 = kino picks), percent of memory kept free, helper agents.
    pub fn values(self) -> (u8, u8, u8) {
        match self {
            Self::Quiet => (2, 35, 1),
            Self::Balanced => (0, 20, 2),
            Self::Max => (8, 10, 4),
        }
    }

    /// The preset these settings match, if any.
    pub fn of(settings: &crate::state::SettingsState) -> Option<Self> {
        let now = (
            settings.render_frames_at_once,
            settings.render_free_mem_pct,
            settings.max_helper_agents,
        );
        Self::ALL.into_iter().find(|p| p.values() == now)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Quiet => "Quiet",
            Self::Balanced => "Balanced",
            Self::Max => "Max",
        }
    }

    /// What picking it does, in a few words.
    pub fn caption(self) -> &'static str {
        match self {
            Self::Quiet => "Cool and quiet, slower renders",
            Self::Balanced => "Fast renders, Mac stays usable",
            Self::Max => "Fastest renders, fans may spin",
        }
    }
}

/// Renders the `Settings` screen with default GPUI action dispatch for navigation/theme.
pub fn render_settings(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    window_h: f32,
) -> Div {
    render_settings_with(
        state,
        theme,
        fonts,
        window_w,
        window_h,
        false,
        |event, window, cx| match event {
            SettingsEvent::SetThemePreference(_) => {
                window.dispatch_action(Box::new(ToggleTheme), cx);
            }
            SettingsEvent::OpenShortcuts => {
                window.dispatch_action(Box::new(ToggleShortcuts), cx);
            }
            _ => {}
        },
    )
}

/// Renders the `Settings` screen in the whole `window_w` by `window_h` window (the page's strip of
/// buttons is drawn under it) and routes every control through `on_event`.
pub fn render_settings_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    window_h: f32,
    browse_packs_open: bool,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let open = match state.screen {
        AppScreen::Settings(SettingsSection::General) => None,
        AppScreen::Settings(section) => Some(section),
        _ => None,
    };
    // The tile whose name is away in its panel, also while the panel folds back.
    let panel_drawn = PANEL_RENDERED_LAST_FRAME.with(Cell::get);
    let away = panel_drawn
        .then(|| open.or_else(|| LAST_PANEL_SECTION.with(Cell::get)))
        .flatten()
        .and_then(Tile::of_section);

    let page_h = window_h - Geometry::TOPBAR_H;
    let (tiles, content_h) = layout_tiles(window_w, page_h);
    let left = tiles.first().map_or(24.0, |(_, rect)| rect.x);
    let mut grid = div().relative().w_full().h(px(content_h)).child(
        div()
            .absolute()
            .top(px(0.0))
            .left(px(left))
            .h(px(52.0))
            .flex()
            .items_center()
            .font_family(fonts.display.clone())
            .text_size(px(TITLE_SIZE))
            .font_weight(FontWeight::BOLD)
            .child("Settings"),
    );
    for (order, (tile, rect)) in tiles.into_iter().enumerate() {
        let face = crate::settings_tiles::tile_face(tile, rect, state, theme, fonts);
        let named = away != Some(tile);
        grid = grid.child(tile_shell(
            tile, rect, order, face, named, theme, fonts, &on_event,
        ));
    }

    let reduce_motion = state.settings.reduce_motion;
    let panel = panel_overlay(
        open,
        window_w,
        window_h,
        state,
        browse_packs_open,
        theme,
        fonts,
        on_event,
    );
    let page = div()
        .id("settings-scroll")
        .size_full()
        .overflow_y_scroll()
        .child(grid);

    div()
        .size_full()
        .relative()
        .text_color(ink(theme))
        .font_family(fonts.ui_sans.clone())
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top(px(Geometry::TOPBAR_H))
                .left_0()
                .right_0()
                .bottom_0()
                // The page steps back while a panel stands over it.
                .child(
                    crate::motion::tween_on("settings-page-back", open.is_some(), move |t| {
                        page.opacity(1.0 - PAGE_BACK * t)
                    })
                    .duration(if reduce_motion {
                        crate::motion::REDUCED_FADE
                    } else {
                        PANEL_TIME
                    }),
                ),
        )
        .child(panel)
}

/// How long a tile takes to open into its panel, and the panel to fold back.
const PANEL_TIME: Duration = Duration::from_millis(650);
/// How much of itself the page loses behind an open panel.
const PAGE_BACK: f32 = 0.72;
/// Letters of the page's and the panels' titles.
const TITLE_SIZE: f32 = 44.0;
/// Letters of a tile's name.
const NAME_SIZE: f32 = 24.0;

// ============================================================================
// Layout: where each tile goes for the window's size
// ============================================================================

/// The tiles on the Settings page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Tile {
    Theme,
    Home,
    Agents,
    Video,
    Stops,
    Alerts,
    Performance,
    Storage,
    Icon,
    Updates,
    Shortcuts,
}

impl Tile {
    /// The panel a click on the tile opens; `None` for Shortcuts, which opens its own list.
    pub(crate) fn section(self) -> Option<SettingsSection> {
        match self {
            Self::Theme => Some(SettingsSection::Theme),
            Self::Home => Some(SettingsSection::Home),
            Self::Agents => Some(SettingsSection::Agents),
            Self::Video => Some(SettingsSection::Video),
            Self::Stops => Some(SettingsSection::AskFirst),
            Self::Alerts => Some(SettingsSection::Alerts),
            Self::Performance => Some(SettingsSection::Performance),
            Self::Storage => Some(SettingsSection::Storage),
            Self::Icon => Some(SettingsSection::Icon),
            Self::Updates => Some(SettingsSection::Updates),
            Self::Shortcuts => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Home => "home",
            Self::Agents => "agents",
            Self::Video => "video",
            Self::Stops => "stops",
            Self::Alerts => "alerts",
            Self::Performance => "performance",
            Self::Storage => "storage",
            Self::Icon => "icon",
            Self::Updates => "updates",
            Self::Shortcuts => "shortcuts",
        }
    }

    /// Its name on the tile and at the top of its panel.
    fn name(self) -> &'static str {
        match self {
            Self::Theme => "Theme",
            Self::Home => "Home background",
            Self::Agents => "Agents",
            Self::Video => "Video",
            Self::Stops => "Stops",
            Self::Alerts => "Alerts",
            Self::Performance => "Performance",
            Self::Storage => "Storage",
            Self::Icon => "App icon",
            Self::Updates => "Updates",
            Self::Shortcuts => "Shortcuts",
        }
    }

    /// The tile a panel grows out of.
    fn of_section(section: SettingsSection) -> Option<Self> {
        Some(match section {
            SettingsSection::General => return None,
            SettingsSection::Theme => Self::Theme,
            SettingsSection::Home => Self::Home,
            SettingsSection::Agents => Self::Agents,
            SettingsSection::Video => Self::Video,
            SettingsSection::AskFirst => Self::Stops,
            SettingsSection::Alerts => Self::Alerts,
            SettingsSection::Performance => Self::Performance,
            SettingsSection::Storage => Self::Storage,
            SettingsSection::Icon => Self::Icon,
            SettingsSection::Updates => Self::Updates,
        })
    }
}

/// A tile's box inside the page, in px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Room between tiles.
const TILE_GAP: f32 = 16.0;
/// Widest the page of tiles gets; wider windows center it.
const PAGE_MAX_W: f32 = 1200.0;
/// Where the first row starts, under the page's title.
const TILES_TOP: f32 = 72.0;

/// Where every tile goes in a `w` by `h` page, and how tall the page is. A wide window has three
/// rows of four places (Home takes two); narrower ones have more rows and scroll.
pub(crate) fn layout_tiles(w: f32, h: f32) -> (Vec<(Tile, Rect)>, f32) {
    use Tile::*;
    let (places, rows): (usize, &[&[Tile]]) = if w >= 1060.0 {
        (
            4,
            &[
                &[Theme, Home, Agents],
                &[Video, Stops, Alerts, Performance],
                &[Storage, Icon, Updates, Shortcuts],
            ],
        )
    } else if w >= 640.0 {
        (
            2,
            &[
                &[Home],
                &[Theme, Agents],
                &[Video, Stops],
                &[Alerts, Performance],
                &[Storage, Icon],
                &[Updates, Shortcuts],
            ],
        )
    } else {
        (
            1,
            &[
                &[Theme],
                &[Home],
                &[Agents],
                &[Video],
                &[Stops],
                &[Alerts],
                &[Performance],
                &[Storage],
                &[Icon],
                &[Updates],
                &[Shortcuts],
            ],
        )
    };
    let count = rows.len() as f32;
    let row_h = if places == 4 {
        ((h - TILES_TOP - 36.0 - TILE_GAP * (count - 1.0)) / count).clamp(190.0, 224.0)
    } else {
        224.0
    }
    .floor();
    let pad = if w < 720.0 { 20.0 } else { 40.0 };
    let page_w = (w - 2.0 * pad).clamp(0.0, PAGE_MAX_W);
    let left = ((w - page_w) / 2.0).floor();
    let place_w = ((page_w - TILE_GAP * (places as f32 - 1.0)) / places as f32).floor();
    let mut placed = Vec::new();
    let mut y = TILES_TOP;
    for row in rows {
        let mut x = left;
        for tile in *row {
            let wide = places > 1 && matches!(tile, Home);
            let tw = if wide {
                2.0 * place_w + TILE_GAP
            } else {
                place_w
            };
            placed.push((
                *tile,
                Rect {
                    x,
                    y,
                    w: tw,
                    h: row_h,
                },
            ));
            x += tw + TILE_GAP;
        }
        y += row_h + TILE_GAP;
    }
    (placed, y - TILE_GAP + 36.0)
}

// ============================================================================
// Tile frame: surface, light, name and click to open
// ============================================================================

/// Corner radius of a tile.
pub(crate) const TILE_RADIUS: f32 = 14.0;
/// Inner padding of a tile.
pub(crate) const TILE_PAD: f32 = 20.0;

fn name_id(tile: Tile, part: &str) -> ElementId {
    ElementId::Name(SharedString::from(format!(
        "settings-{part}-{}",
        tile.key()
    )))
}

/// A tile's name as it stands at `size`; the panel's title is the same words, bigger.
fn name_words(tile: Tile, size: f32, fonts: &BundledFonts) -> Div {
    div()
        .font_family(fonts.display.clone())
        .text_size(px(size))
        .line_height(gpui::relative(1.25))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .child(tile.name())
}

#[allow(clippy::too_many_arguments)]
fn tile_shell<F>(
    tile: Tile,
    rect: Rect,
    order: usize,
    face: crate::settings_tiles::TileFace,
    named: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> AnyElement
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_open = on_event.clone();
    let words = div()
        .absolute()
        .left(px(TILE_PAD))
        .right(px(TILE_PAD))
        .bottom(px(16.0))
        .flex()
        .flex_col()
        .items_start()
        .when(face.on_picture, |el| el.text_color(hex(0xffffff)))
        .child(
            name_words(tile, NAME_SIZE, fonts)
                .relative()
                .opacity(if named { 1.0 } else { 0.0 })
                .child(crate::motion::remember_place(format!(
                    "settings-name-{}",
                    tile.key()
                ))),
        )
        .child(
            div()
                .w_full()
                .text_size(px(16.0))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(face.fact.clone()),
        );
    let face_fill = cinema::slab(SlabTone::Veil, theme);
    let el = face_fill
        .id(name_id(tile, "tile"))
        .size_full()
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(format!(
            "{}: {}",
            tile.name(),
            face.fact
        )))
        .on_click(move |_, window, cx| {
            let event = match tile.section() {
                Some(section) => SettingsEvent::SelectSection(section),
                None => SettingsEvent::OpenShortcuts,
            };
            on_open(event, window, cx);
        });
    let picture = face.picture;
    let play = format!("settings-play-{}", tile.key());
    let inner = crate::settings_faces::play_on_enter(play, face.secs, move |age| {
        div()
            .size_full()
            .relative()
            .child(crate::motion::remember_place(format!(
                "settings-tile-{}",
                tile.key()
            )))
            .child(picture(age))
            .child(words)
            .into_any_element()
    });
    let lit = cinema::lit_box(
        name_id(tile, "light"),
        el,
        TILE_RADIUS,
        cinema::rest_glow(theme),
        0.0,
        theme,
        inner,
    );

    // The tiles arrive one after another; the last one stands 0.6 s after the page opens.
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .child(
            crate::motion::entrance(name_id(tile, "arrive"), div().size_full().child(lit))
                .duration(Duration::from_millis(330))
                .rise(24.0)
                .delay(Duration::from_millis(30 * order as u64)),
        )
        .into_any_element()
}

// ============================================================================
// Panel: a tile's full options, grown out of the tile
// ============================================================================

/// Widest a panel gets.
const PANEL_MAX_W: f32 = 960.0;
const PANEL_RADIUS: f32 = 28.0;

/// How much of a growing panel shows at `t`: its surface first, then its rows once the travelling
/// name is past them.
fn panel_opacity_curves(t: f32) -> (f32, f32) {
    let surface = (t * 8.0).clamp(0.0, 1.0);
    let rows = ((t - 0.6) / 0.35).clamp(0.0, 1.0);
    (surface, rows)
}

/// The panel's own surface once more over its last `depth` points, stronger toward the edge. Rows
/// only run past the edge of a panel that has its full height, `size`.
fn panel_fade(
    size: (f32, f32),
    depth: f32,
    strength: f32,
    base: gpui::Hsla,
    light: gpui::Background,
) -> Div {
    const STEPS: usize = 12;
    let strip = div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(depth))
        .rounded_b(px(PANEL_RADIUS))
        .overflow_hidden();
    if strength < 0.01 {
        return strip;
    }
    let step = depth / STEPS as f32;
    strip.children((0..STEPS).map(|index| {
        let near = 1.0 - (index as f32 + 0.5) / STEPS as f32;
        let up = index as f32 * step;
        let surface = div()
            .absolute()
            .left_0()
            .bottom(px(-up))
            .w(px(size.0))
            .h(px(size.1))
            .rounded(px(PANEL_RADIUS))
            .bg(base)
            .child(div().size_full().rounded(px(PANEL_RADIUS)).bg(light));
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(up))
            .h(px(step + 0.5))
            .overflow_hidden()
            .opacity(near * near * (3.0 - 2.0 * near) * strength)
            .child(surface)
    }))
}

#[allow(clippy::too_many_arguments)]
fn panel_overlay<F>(
    open: Option<SettingsSection>,
    window_w: f32,
    window_h: f32,
    state: &AppState,
    browse_packs_open: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> impl IntoElement
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let theme = *theme;
    let fonts = fonts.clone();
    let reduce_motion = state.settings.reduce_motion;
    let panel_w = (window_w - 48.0).clamp(280.0, PANEL_MAX_W);
    let pad = if panel_w < 640.0 { 24.0 } else { 44.0 };
    let max_h = (window_h - 2.0 * Geometry::TOPBAR_H).clamp(200.0, 760.0);
    // Keep building the last panel's rows only while it is still open or folding back.
    let body_section = match open {
        Some(section) => {
            if LAST_PANEL_SECTION.with(|cell| cell.replace(Some(section))) != Some(section)
                || !PANEL_RENDERED_LAST_FRAME.with(Cell::get)
            {
                PANEL_SCROLL.with(|scroll| scroll.set_offset(gpui::Point::default()));
            }
            Some(section)
        }
        None => {
            let was_rendered = PANEL_RENDERED_LAST_FRAME.with(|cell| cell.replace(false));
            if was_rendered {
                LAST_PANEL_SECTION.with(Cell::get)
            } else {
                None
            }
        }
    };
    let rows = body_section.map(|section| {
        crate::settings_panels::panel_body(
            section,
            state,
            panel_w - 2.0 * pad,
            browse_packs_open,
            &theme,
            &fonts,
            &on_event,
        )
    });
    let rows = std::rc::Rc::new(RefCell::new(rows));
    let on_close = on_event.clone();
    let on_done = on_event;
    let is_open = open.is_some();

    crate::motion::presence_keep("settings-panel", open, move |section, t| {
        PANEL_RENDERED_LAST_FRAME.with(|cell| cell.set(true));
        let (surface_t, rows_t) = if reduce_motion {
            (t, t)
        } else {
            panel_opacity_curves(t)
        };
        let body = rows
            .borrow_mut()
            .take()
            .unwrap_or_else(|| div().into_any_element());
        let tile = Tile::of_section(section).unwrap_or(Tile::Theme);
        let place = |part: &str| {
            crate::motion::remembered_place(&format!("settings-{part}-{}", tile.key()))
        };
        let from = place("tile").filter(|_| !reduce_motion);
        let growing = from.is_some() && t < 1.0;
        // The name travels from the tile to the title. Until both places are known, and once it
        // is there, the title itself shows.
        let travel = place("name")
            .map(|name| (name, place("title").unwrap_or(name)))
            .filter(|_| growing);
        // The rows ride along under the travelling name, so they never cross it.
        let ride = travel.map_or((0.0, 0.0), |(from, to)| {
            let left = |a: gpui::Pixels, b: gpui::Pixels| f32::from(a - b) * (1.0 - t);
            (
                left(from.origin.x, to.origin.x),
                left(from.origin.y, to.origin.y),
            )
        });

        let header = div()
            .w_full()
            .flex_shrink_0()
            .px(px(pad))
            .pt(px(36.0))
            .pb(px(22.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                name_words(tile, TITLE_SIZE, &fonts)
                    .relative()
                    .opacity(if growing { 0.0 } else { 1.0 })
                    .child(crate::motion::remember_place(format!(
                        "settings-title-{}",
                        tile.key()
                    ))),
            )
            .child(
                div().opacity(rows_t).child(
                    cinema::button("settings-panel-done", "Done", &theme)
                        .size(ButtonSize::Large)
                        .on_click(move |_, window, cx| {
                            on_done(
                                SettingsEvent::SelectSection(SettingsSection::General),
                                window,
                                cx,
                            );
                        }),
                ),
            );

        // Solid: nothing on this system can blur the tiles behind it.
        let base = gpui::Hsla {
            a: 1.0,
            ..crate::overlays::sheet_fill(&theme)
        };
        let glow = if theme.mode.is_dark() {
            hex(cinema::STEEL).opacity(0.05)
        } else {
            hex(cinema::STEEL).opacity(0.12)
        };
        // The page's own light, coming up from the lower left.
        let light = move |t: f32| {
            linear_gradient(
                35.0,
                linear_color_stop(glow.opacity(t), 0.0),
                linear_color_stop(glow.opacity(0.0), 0.62),
            )
        };
        // Rows that go on past the panel's edge fade into it.
        let scroll = PANEL_SCROLL.with(Clone::clone);
        let above = -f32::from(scroll.offset().y);
        let below = f32::from(scroll.max_offset().y) - above;
        let hidden = move |by: f32| (by / 24.0).clamp(0.0, 1.0) * rows_t;
        let fade = |depth: f32, strength: f32| {
            panel_fade((panel_w, max_h), depth, strength, base, light(1.0))
        };
        let foot = fade(72.0, hidden(below)).bottom_0();
        let panel = div()
            .id("settings-panel")
            // A panel that folds back is only a picture: the tiles under it take the clicks.
            .when(is_open, |el| {
                el.occlude().on_click(|_, _, cx| cx.stop_propagation())
            })
            .relative()
            .w(px(panel_w))
            .max_h(px(max_h))
            .rounded(px(PANEL_RADIUS))
            .when(!growing, |el| {
                el.bg(base.opacity(base.a * surface_t))
                    .shadow(crate::overlays::sheet_shadow(&theme, surface_t))
            })
            .flex()
            .flex_col()
            .overflow_hidden()
            .when(!growing, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(PANEL_RADIUS))
                        .bg(light(surface_t)),
                )
            })
            .child(header)
            .child(
                div()
                    .id("settings-panel-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .px(px(pad))
                    .pb(px(40.0))
                    .opacity(rows_t)
                    .child(
                        div()
                            .relative()
                            .left(px(ride.0))
                            .top(px(ride.1))
                            .child(body),
                    ),
            )
            .child(foot);

        let shown: AnyElement = match from {
            Some(from) => crate::motion::grow_clip(from, t, panel)
                .fill(base.opacity(base.a * surface_t))
                .wash(light(surface_t))
                .rim(
                    hex(0x000000).opacity(0.0),
                    lerp(TILE_RADIUS, PANEL_RADIUS, t),
                )
                .into_any_element(),
            None => panel.into_any_element(),
        };
        let name = travel.map(|(from, to)| {
            let at = |a: gpui::Pixels, b: gpui::Pixels| px(lerp(f32::from(a), f32::from(b), t));
            name_words(tile, lerp(NAME_SIZE, TITLE_SIZE, t), &fonts)
                .absolute()
                .left(at(from.origin.x, to.origin.x))
                .top(at(from.origin.y, to.origin.y))
        });

        let dark = theme.mode.is_dark();
        let scrim =
            hex(if dark { 0x03060c } else { 0xe4eaf0 }).opacity(if dark { 0.8 } else { 0.92 } * t);
        let on_close = on_close.clone();
        div()
            .id("settings-panel-scrim")
            .absolute()
            .inset_0()
            .bg(scrim)
            .flex()
            .items_center()
            .justify_center()
            .when(is_open, |el| {
                el.occlude().on_click(move |_, window, cx| {
                    on_close(
                        SettingsEvent::SelectSection(SettingsSection::General),
                        window,
                        cx,
                    );
                })
            })
            .child(shown)
            .children(name)
    })
    .durations(PANEL_TIME, PANEL_TIME)
}

// ============================================================================
// Shared words
// ============================================================================

/// How long "Copy path" reads "Copied" after a click.
const COPIED_HOLD: Duration = Duration::from_millis(1200);

thread_local! {
    /// When "Copy path" was last clicked.
    static PATH_COPIED_AT: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// The words of the "Copy path" button: "Copied" for `COPIED_HOLD` after a click.
pub(crate) fn copy_path_words() -> &'static str {
    let copied = PATH_COPIED_AT
        .with(|cell| cell.get())
        .is_some_and(|at| crate::motion::since(at) < COPIED_HOLD);
    if copied { "Copied" } else { "Copy path" }
}

/// Marks the path as copied now and redraws once the "Copied" words are due to go back.
pub(crate) fn note_path_copied(window: &mut Window, cx: &mut App) {
    PATH_COPIED_AT.with(|cell| cell.set(Some(crate::motion::now())));
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(COPIED_HOLD).await;
            let _ = cx.update(|window, _| window.refresh());
        })
        .detach();
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
    } else if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{} KB", bytes / 1_000)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_tiles_fill_the_window_without_overlapping() {
        let (tiles, height) = layout_tiles(1280.0, 736.0);
        assert_eq!(tiles.len(), 11);
        assert!(height <= 736.0 + 0.5, "three rows fit: {height}");
        for (i, (_, a)) in tiles.iter().enumerate() {
            assert!(a.x >= 0.0 && a.x + a.w <= 1280.0 - 21.0);
            for (_, b) in &tiles[i + 1..] {
                let apart =
                    a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                assert!(apart, "{a:?} overlaps {b:?}");
            }
        }
        let (narrow, narrow_h) = layout_tiles(480.0, 750.0);
        assert_eq!(narrow.len(), 11);
        assert!(narrow_h > 750.0, "a narrow window scrolls");
    }

    #[test]
    fn performance_presets_match_their_own_values() {
        let mut s = crate::state::SettingsState::default();
        assert_eq!(PerfPreset::of(&s), Some(PerfPreset::Balanced));
        for preset in PerfPreset::ALL {
            (
                s.render_frames_at_once,
                s.render_free_mem_pct,
                s.max_helper_agents,
            ) = preset.values();
            assert_eq!(PerfPreset::of(&s), Some(preset));
        }
        s.max_helper_agents = 3;
        assert_eq!(PerfPreset::of(&s), None);
    }

    #[test]
    fn in_auto_mode_every_row_says_what_auto_does() {
        use crate::settings_panels::{auto_note, policy_choices};
        use kino_schema::ApprovalMode::{Ask, Auto};
        let goes_on = Some("Auto goes on without asking.");
        assert_eq!(auto_note(Auto, "final-render", "ask"), goes_on);
        let asks = Some("Auto still asks you.");
        assert_eq!(auto_note(Auto, "delete-project", "ask"), asks);
        // Never and Allow hold in both modes, and Ask mode needs no note.
        let never = Some("Never goes on, also in Auto.");
        assert_eq!(auto_note(Auto, "final-render", "deny"), never);
        let always = Some("Goes on in both modes.");
        assert_eq!(auto_note(Auto, "delete-project", "allow"), always);
        assert_eq!(auto_note(Ask, "final-render", "ask"), None);
        // Filming: a web page goes on in Auto; the screen and a risky button still ask, and a
        // risky button has no Allow to pick.
        assert_eq!(auto_note(Auto, "film-site", "ask"), goes_on);
        assert_eq!(auto_note(Auto, "film-app", "ask"), asks);
        assert_eq!(auto_note(Auto, "film-risky", "ask"), asks);
        let has_allow = |kind| policy_choices(kind).iter().any(|(p, _)| *p == "allow");
        assert!(has_allow("film-app") && !has_allow("film-risky"));
    }

    #[test]
    fn panel_opacity_curves_solidify_shell_before_text() {
        assert_eq!(panel_opacity_curves(0.0), (0.0, 0.0));
        assert_eq!(panel_opacity_curves(0.5), (1.0, 0.0));
        let (shell_mid, content_mid) = panel_opacity_curves(0.775);
        assert_eq!(shell_mid, 1.0);
        assert!((content_mid - 0.5).abs() < 0.01);
        assert_eq!(panel_opacity_curves(1.0), (1.0, 1.0));
    }
}
