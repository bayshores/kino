//! The `Settings` screen: one page of tiles that fills the window. Each tile shows a setting and
//! changes it in place; a tile with more options grows into a panel over the page when clicked
//! (`AppScreen::Settings(section)`), and folds back into its tile on Done, Escape or a click
//! outside.
//!
//! The tiles are drawn in `settings_tiles`, the panels in `settings_panels` and the marks in
//! `settings_icons`.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, Hsla, SharedString, Stateful, Window,
    canvas, div, prelude::*, px,
};

use crate::components::{OpticalMaterial, compact_button, optical_drop_shadows};
use crate::motion::{AnimatedChannelMap, MotionSpec, mix};
use crate::settings_icons::{Icon, icon};
use crate::state::{AppScreen, AppState, SettingsSection, ToggleShortcuts, ToggleTheme};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemePreference, hex};

thread_local! {
    static SETTINGS_SWITCH_ANIMS: RefCell<AnimatedChannelMap> =
        RefCell::new(AnimatedChannelMap::new(MotionSpec::SWITCH_SLIDE));
    static LAST_PANEL_SECTION: Cell<Option<SettingsSection>> = const { Cell::new(None) };
    static PANEL_RENDERED_LAST_FRAME: Cell<bool> = const { Cell::new(false) };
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
    SelectAgentApp(String),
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
    ToggleNotifyQuiet,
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

    pub fn icon(self) -> Icon {
        match self {
            Self::Quiet => Icon::Leaf,
            Self::Balanced => Icon::Scales,
            Self::Max => Icon::Bolt,
        }
    }

    /// Where the Performance mark's needle points for it (0 to 1).
    pub fn needle(self) -> f32 {
        match self {
            Self::Quiet => 0.15,
            Self::Balanced => 0.5,
            Self::Max => 0.9,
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

/// Renders the `Settings` screen in a `window_w` by `window_h` body and routes every control
/// through `on_event`.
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

    let (tiles, content_h) = layout_tiles(window_w, window_h);
    let mut grid = div().relative().w_full().h(px(content_h));
    for (order, (tile, rect)) in tiles.into_iter().enumerate() {
        let body = crate::settings_tiles::tile_body(tile, rect, state, theme, fonts, &on_event);
        grid = grid.child(tile_shell(tile, rect, order, body, theme, &on_event));
    }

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

    div()
        .size_full()
        .relative()
        .text_color(theme.fg0)
        .font_family(fonts.ui_sans.clone())
        .overflow_hidden()
        .child(
            div()
                .id("settings-scroll")
                .size_full()
                .overflow_y_scroll()
                .child(grid),
        )
        .child(panel)
}

// ============================================================================
// Layout: where each tile goes for the window's size
// ============================================================================

/// The tiles on the Settings page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Tile {
    Theme,
    Home,
    Dark,
    Agents,
    Video,
    Stops,
    Alerts,
    Performance,
    Storage,
    Updates,
    Shortcuts,
}

impl Tile {
    /// The panel a click on the tile opens; `None` for a tile that does all it can in place.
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
            Self::Updates => Some(SettingsSection::Updates),
            Self::Dark | Self::Shortcuts => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Home => "home",
            Self::Dark => "dark-layer",
            Self::Agents => "agents",
            Self::Video => "video",
            Self::Stops => "stops",
            Self::Alerts => "alerts",
            Self::Performance => "performance",
            Self::Storage => "storage",
            Self::Updates => "updates",
            Self::Shortcuts => "shortcuts",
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
const TILE_GAP: f32 = 12.0;
/// Widest the page of tiles gets; wider windows center it.
const PAGE_MAX_W: f32 = 1600.0;

/// Where every tile goes in a `w` by `h` body, and how tall the page is. Wide windows get three
/// rows that fill the height; narrower ones get more, shorter rows and scroll.
pub(crate) fn layout_tiles(w: f32, h: f32) -> (Vec<(Tile, Rect)>, f32) {
    use Tile::*;
    let wide = w >= 1100.0;
    let pad = if w < 720.0 { 16.0 } else { 22.0 };
    // Each row: its height at scale 1, then each tile and its share of the row's width.
    let rows: Vec<(f32, Vec<(Tile, f32)>)> = if wide {
        vec![
            (
                230.0,
                vec![
                    (Theme, 256.0),
                    (Home, 360.0),
                    (Dark, 180.0),
                    (Agents, 404.0),
                ],
            ),
            (256.0, vec![(Video, 580.0), (Stops, 460.0), (Alerts, 172.0)]),
            (
                200.0,
                vec![
                    (Performance, 360.0),
                    (Storage, 420.0),
                    (Updates, 256.0),
                    (Shortcuts, 164.0),
                ],
            ),
        ]
    } else if w >= 720.0 {
        vec![
            (230.0, vec![(Theme, 1.0), (Home, 1.55)]),
            (230.0, vec![(Dark, 0.7), (Agents, 1.6)]),
            (256.0, vec![(Video, 1.0)]),
            (256.0, vec![(Stops, 1.5), (Alerts, 0.6)]),
            (200.0, vec![(Performance, 1.0), (Storage, 1.1)]),
            (200.0, vec![(Updates, 1.0), (Shortcuts, 0.75)]),
        ]
    } else {
        vec![
            (230.0, vec![(Theme, 1.0)]),
            (240.0, vec![(Home, 1.0)]),
            (220.0, vec![(Dark, 1.0), (Alerts, 1.0)]),
            (230.0, vec![(Agents, 1.0)]),
            (420.0, vec![(Video, 1.0)]),
            (240.0, vec![(Stops, 1.0)]),
            (220.0, vec![(Performance, 1.0)]),
            (200.0, vec![(Storage, 1.0)]),
            (210.0, vec![(Updates, 1.0)]),
            (200.0, vec![(Shortcuts, 1.0)]),
        ]
    };

    // Three wide rows stretch to fill the window's height, within limits.
    let base: f32 = rows.iter().map(|(rh, _)| rh).sum();
    let gaps = TILE_GAP * (rows.len() as f32 - 1.0);
    let scale = if wide {
        ((h - 2.0 * pad - gaps) / base).clamp(0.85, 1.25)
    } else {
        1.0
    };

    let page_w = (w - 2.0 * pad).clamp(0.0, PAGE_MAX_W);
    let left = ((w - page_w) / 2.0).max(pad.min(w / 2.0));
    let mut placed = Vec::new();
    let mut y = pad;
    for (row_h, tiles) in rows {
        let row_h = (row_h * scale).floor();
        let total: f32 = tiles.iter().map(|(_, share)| share).sum();
        let room = page_w - TILE_GAP * (tiles.len() as f32 - 1.0);
        let mut x = left;
        for (tile, share) in tiles {
            let tw = (room * share / total).floor();
            placed.push((
                tile,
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
    (placed, y - TILE_GAP + pad)
}

// ============================================================================
// Tile frame: surface, hover lift, press and click to open
// ============================================================================

/// Corner radius of a tile.
pub(crate) const TILE_RADIUS: f32 = 14.0;
/// Inner padding of a tile.
pub(crate) const TILE_PAD: f32 = 18.0;

/// What a tile is painted with.
pub(crate) enum TileFill {
    Plain,
    /// The yellow Dark layer tile.
    Yellow,
    /// Blue while `true`, plain while `false`; the color eases between the two.
    Signal(bool),
    /// A picture under everything (Home's background).
    Picture(AnyElement),
}

/// A tile's content, drawn by `settings_tiles`.
pub(crate) struct TileBody {
    pub fill: TileFill,
    /// The tile's mark, drawn in the given ink. `None` for tiles that place their own.
    pub badge: Option<Box<dyn FnOnce(Hsla) -> AnyElement>>,
    /// Shown at the right end of the badge row.
    pub corner: Option<AnyElement>,
    /// Everything below the badge row.
    pub main: AnyElement,
}

/// The blue of the Alerts tile while alerts are on.
pub(crate) fn signal_blue(theme: &KinoTheme) -> Hsla {
    if theme.mode.is_dark() {
        hex(0x4c9bff)
    } else {
        hex(0x1665e0)
    }
}

fn tile_shell<F>(
    tile: Tile,
    rect: Rect,
    order: usize,
    body: TileBody,
    theme: &KinoTheme,
    on_event: &F,
) -> AnyElement
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let theme = *theme;
    let section = tile.section();
    let key = tile.key();
    let dark = theme.mode.is_dark();
    let TileBody {
        fill,
        badge,
        corner,
        main,
    } = body;

    let (signal_on, picture, yellow) = match fill {
        TileFill::Plain => (None, None, false),
        TileFill::Yellow => (None, None, true),
        TileFill::Signal(on) => (Some(on), None, false),
        TileFill::Picture(el) => (None, Some(el), false),
    };
    let blue = signal_blue(&theme);
    let on_open = on_event.clone();

    let frame = crate::motion::hover_tween(
        ElementId::Name(SharedString::from(format!("settings-tile-hover-{key}"))),
        move |hover| {
            // Only a tile that opens lifts under the pointer.
            let lift = if section.is_some() { hover } else { 0.0 };
            let build = move |signal: f32| {
                let base = if yellow {
                    theme.yellow
                } else {
                    mix(theme.bg1, blue, signal)
                };
                let raised = if yellow || signal > 0.5 {
                    base
                } else {
                    mix(base, theme.bg2, if dark { 0.55 } else { 0.35 })
                };
                let surface = mix(base, raised, lift);
                let rim = if yellow || signal > 0.5 {
                    hex(0x000000).opacity(0.0)
                } else {
                    mix(theme.line_soft, theme.line, lift)
                };
                let on_color = yellow || signal > 0.5 || picture.is_some();
                let ink = if yellow {
                    theme.on_yellow
                } else if on_color {
                    hex(0xffffff)
                } else {
                    mix(theme.fg1, theme.fg0, lift)
                };
                let badge_bg = if yellow {
                    hex(0x000000).opacity(0.09)
                } else if picture.is_some() {
                    hex(0x000000).opacity(0.42)
                } else if signal > 0.5 {
                    hex(0xffffff).opacity(0.18)
                } else {
                    mix(theme.bg2, mix(theme.bg2, theme.fg0, 0.08), lift)
                };

                let mut shadows = Vec::new();
                if lift > 0.001 {
                    shadows.push(gpui::BoxShadow {
                        color: hex(0x000000).opacity(if dark { 0.38 } else { 0.10 } * lift),
                        offset: gpui::point(px(0.0), px(8.0)),
                        blur_radius: px(24.0),
                        spread_radius: px(-6.0),
                        inset: false,
                    });
                }

                let mut el = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "settings-tile-{key}"
                    ))))
                    .size_full()
                    .relative()
                    .rounded(px(TILE_RADIUS))
                    .bg(surface)
                    .border_1()
                    .border_color(rim)
                    .shadow(shadows)
                    .child(crate::motion::remember_place(format!(
                        "settings-tile-{key}"
                    )));

                if let Some(picture) = picture {
                    el = el.child(picture);
                }

                let mut head = div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0));
                if let Some(badge) = badge {
                    head = head.child(
                        div()
                            .size(px(36.0))
                            .flex_shrink_0()
                            .rounded(px(10.0))
                            .bg(badge_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(badge(ink)),
                    );
                } else {
                    head = head.child(div());
                }
                if let Some(corner) = corner {
                    head = head.child(corner);
                }

                el = el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .p(px(TILE_PAD))
                        .flex()
                        .flex_col()
                        .gap(px(14.0))
                        .child(head)
                        .child(div().flex_1().min_h(px(0.0)).flex().flex_col().child(main)),
                );

                if let Some(section) = section {
                    let on_open = on_open.clone();
                    el = el
                        .cursor_pointer()
                        .role(gpui::Role::Button)
                        .aria_label(SharedString::from(section.label()))
                        .child(crate::components::surface_wash(TILE_RADIUS, &theme))
                        .on_click(move |_, window, cx| {
                            on_open(SettingsEvent::SelectSection(section), window, cx);
                        });
                }
                el
            };
            match signal_on {
                Some(on) => crate::motion::tween_on(
                    ElementId::Name(SharedString::from(format!("settings-signal-{key}"))),
                    on,
                    build,
                )
                .duration(Duration::from_millis(260))
                .into_any_element(),
                None => build(0.0).into_any_element(),
            }
        },
    );

    // Tiles settle in one after another when Settings opens.
    let wait = Duration::from_millis(28 * order as u64).min(MotionSpec::CARD_WAIT_MAX);
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .child(
            crate::motion::entrance(
                ElementId::Name(SharedString::from(format!("settings-tile-in-{key}"))),
                div().size_full().child(frame),
            )
            .duration(MotionSpec::CARD_ENTER)
            .rise(MotionSpec::CARD_RISE_PX)
            .delay(wait),
        )
        .into_any_element()
}

// ============================================================================
// Panel: a tile's full options, grown out of the tile
// ============================================================================

/// Widest a panel gets.
const PANEL_MAX_W: f32 = 760.0;

/// Opacity curve for a growing panel's solid shell (`solid_t`) and its inner text/rows
/// (`content_t`) so text never double-exposes over a translucent backdrop or slices mid-letter.
fn panel_opacity_curves(t: f32) -> (f32, f32) {
    let solid_t = (t * 3.0).clamp(0.0, 1.0);
    let content_t = ((t - 0.68) / 0.32).clamp(0.0, 1.0);
    (solid_t, content_t)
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
    let max_h = (window_h - 48.0).max(200.0);
    // Keep building the last panel's rows only while it is still open or fading out.
    let body_section = match open {
        Some(section) => {
            LAST_PANEL_SECTION.with(|cell| cell.set(Some(section)));
            PANEL_RENDERED_LAST_FRAME.with(|cell| cell.set(true));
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
            panel_w,
            browse_packs_open,
            &theme,
            &fonts,
            &on_event,
        )
    });
    let rows = std::rc::Rc::new(RefCell::new(rows));
    let on_close = on_event.clone();
    let on_done = on_event;

    crate::motion::presence_keep("settings-panel", open, move |section, t| {
        PANEL_RENDERED_LAST_FRAME.with(|cell| cell.set(true));
        let dark = theme.mode.is_dark();
        let (solid_t, content_t) = if reduce_motion {
            (t, t)
        } else {
            panel_opacity_curves(t)
        };
        let body = rows
            .borrow_mut()
            .take()
            .unwrap_or_else(|| div().into_any_element());
        let tile = Tile::of_section(section);
        let from = tile.and_then(|tile| {
            crate::motion::remembered_place(&format!("settings-tile-{}", tile.key()))
        });
        let growing = !reduce_motion && t < 1.0 && from.is_some();

        let header = div()
            .w_full()
            .flex_shrink_0()
            .px(px(24.0))
            .pt(px(20.0))
            .pb(px(14.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .opacity(content_t)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .size(px(34.0))
                            .rounded(px(10.0))
                            .bg(theme.bg2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(panel_icon(section), 18.0, theme.fg0)),
                    )
                    .child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(20.0))
                            .font_weight(FontWeight::BOLD)
                            .child(section.label()),
                    ),
            )
            .child(
                action_pill_button("settings-panel-done", "Done", false, &theme).on_click(
                    move |_, window, cx| {
                        on_done(
                            SettingsEvent::SelectSection(SettingsSection::General),
                            window,
                            cx,
                        );
                    },
                ),
            );

        let panel_edge_t = if growing {
            ((t - 0.85) / 0.15).clamp(0.0, 1.0)
        } else {
            solid_t
        };

        let panel = div()
            .id("settings-panel")
            .occlude()
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(px(panel_w))
            .max_h(px(max_h))
            .rounded(px(18.0))
            .bg(if growing {
                theme.bg1.opacity(0.0)
            } else {
                theme.bg1.opacity(solid_t)
            })
            .border_1()
            .border_color(theme.line.opacity(panel_edge_t))
            .shadow(vec![gpui::BoxShadow {
                color: hex(0x000000).opacity(if dark { 0.5 } else { 0.16 } * solid_t),
                offset: gpui::point(px(0.0), px(18.0)),
                blur_radius: px(48.0),
                spread_radius: px(-8.0),
                inset: false,
            }])
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(
                div()
                    .id("settings-panel-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .px(px(24.0))
                    .pb(px(24.0))
                    .opacity(content_t)
                    .child(body),
            );

        let shown: AnyElement = match from.filter(|_| !reduce_motion) {
            Some(from) => crate::motion::grow_clip(from, t, panel)
                .fill(theme.bg1.opacity(solid_t))
                .rim(theme.line.opacity(solid_t), 18.0)
                .into_any_element(),
            None => div()
                .relative()
                .top(px(if reduce_motion {
                    0.0
                } else {
                    MotionSpec::DIALOG_RISE_PX * (1.0 - t)
                }))
                .child(panel)
                .into_any_element(),
        };

        let scrim = hex(0x000000).opacity(if dark { 0.55 } else { 0.22 } * t);
        let on_close = on_close.clone();
        div()
            .id("settings-panel-scrim")
            .occlude()
            .absolute()
            .inset_0()
            .bg(scrim)
            .flex()
            .items_center()
            .justify_center()
            .on_click(move |_, window, cx| {
                on_close(
                    SettingsEvent::SelectSection(SettingsSection::General),
                    window,
                    cx,
                );
            })
            .child(shown)
    })
    .durations(
        crate::motion::MotionSpec::OVERLAY_ENTER,
        crate::motion::MotionSpec::OVERLAY_LEAVE,
    )
}

fn panel_icon(section: SettingsSection) -> Icon {
    match section {
        SettingsSection::General | SettingsSection::Theme => Icon::Moon,
        SettingsSection::Home => Icon::Palette,
        SettingsSection::Agents => Icon::Terminal,
        SettingsSection::Video => Icon::Clapper,
        SettingsSection::AskFirst => Icon::PauseCircle,
        SettingsSection::Alerts => Icon::Bell,
        SettingsSection::Performance => Icon::Gauge,
        SettingsSection::Storage => Icon::Folder,
        SettingsSection::Updates => Icon::Refresh,
    }
}

// ============================================================================
// Shared controls
// ============================================================================

/// A click handler that sends `event` and keeps the click from also opening the tile under it.
pub(crate) fn send<F>(
    on_event: &F,
    event: SettingsEvent,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_event = on_event.clone();
    move |_, window, cx| {
        cx.stop_propagation();
        on_event(event.clone(), window, cx);
    }
}

/// Animated optical switch. Seeds unseen keys at their settled value so first frames never
/// flash, then slides over `SWITCH_SLIDE` whenever toggled.
pub(crate) fn sapphire_switch(
    id: impl Into<String>,
    checked: bool,
    reduce_motion: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let key = id.into();
    let target = if checked { 1.0 } else { 0.0 };
    let now = crate::motion::now();
    let (slide_t, still_running) = SETTINGS_SWITCH_ANIMS.with(|cell| {
        let mut map = cell.borrow_mut();
        map.sync_target(&key, target, reduce_motion);
        map.value_at(&key, target, now, reduce_motion)
    });

    let mut sw = crate::components::optical_glass_switch(
        ElementId::Name(SharedString::from(key)),
        checked,
        slide_t,
        theme,
    );
    if still_running {
        sw = sw.child(
            canvas(
                |_bounds, _window, _cx| (),
                |_bounds, (), window, _cx| {
                    window.request_animation_frame();
                },
            )
            .absolute()
            .inset_0(),
        );
    }
    sw
}

/// A compact pill button for actions and steppers.
pub(crate) fn action_pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    compact_button(id, label, active, theme)
}

/// How long "Copy path" reads "Copied" after a click.
const COPIED_HOLD: Duration = Duration::from_millis(1200);

thread_local! {
    /// When "Copy path" was last clicked.
    static PATH_COPIED_AT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// The "Copy path" button: words that cross-fade to "Copied" for `COPIED_HOLD` after a click.
pub(crate) fn copy_path_button(theme: &KinoTheme) -> Stateful<Div> {
    let copied = PATH_COPIED_AT
        .with(|cell| cell.get())
        .is_some_and(|at| crate::motion::since(at) < COPIED_HOLD);
    let glass = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };
    div()
        .id("storage-copy")
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(12.0))
        .rounded(px(999.0))
        .relative()
        .shadow(optical_drop_shadows(glass, false, theme))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .text_color(theme.fg0)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .child(crate::components::state_backdrop(
            glass,
            OpticalMaterial::AuroFlow(crate::components::CrystalTone::Sapphire),
            false,
            999.0,
            theme,
        ))
        .child(crate::components::control_wash(999.0, false, theme))
        .child(crate::motion::text_swap(
            "copy-words",
            if copied { "Copied" } else { "Copy path" },
        ))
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
        let (tiles, height) = layout_tiles(1280.0, 750.0);
        assert_eq!(tiles.len(), 11);
        assert!(height <= 750.0 + 0.5, "three rows fit: {height}");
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
    fn panel_opacity_curves_solidify_shell_before_text() {
        assert_eq!(panel_opacity_curves(0.0), (0.0, 0.0));
        assert_eq!(panel_opacity_curves(0.5), (1.0, 0.0));
        let (shell_mid, content_mid) = panel_opacity_curves(0.84);
        assert_eq!(shell_mid, 1.0);
        assert!((content_mid - 0.5).abs() < 0.01);
        assert_eq!(panel_opacity_curves(1.0), (1.0, 1.0));
    }
}
