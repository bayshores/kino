//! The `Settings` screen: five flat sections (General, Agents, Video, Ask me first, Advanced).
//! Everyday choices come first; every expert control lives in Advanced, with no sub-pages,
//! menus or dropdowns.

use std::cell::RefCell;
use std::time::Instant;

use gpui::{
    App, Div, ElementId, FontWeight, ObjectFit, Role, ScrollHandle, SharedString, Stateful,
    Toggled, Window, canvas, div, img, linear_color_stop, linear_gradient, prelude::*, px,
};
use kino_agent::connections::{AgentLink, CommandLink};
use kino_agent::setup::SingleClient;
use kino_schema::CURATED_STAGE_PACKS;

use crate::components::{
    ChipTone, OpticalMaterial, badge_chip, compact_button, control_wash, liquid_glass_stage_pod,
    machined_well, optical_drop_shadows, optical_glass_slider_interactive, optical_glass_switch,
    segment_item, segmented_control, setting_row,
};
use crate::motion::{AnimatedChannelMap, MotionSpec, lerp};
use crate::new_video::load_stage_theme_assets_by_id;
use crate::state::{
    AppScreen, AppState, STAGE_THEMES, SettingsSection, StageBackgroundMode, StageMotionMode,
    ToggleShortcuts, ToggleTheme,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemePreference, hex, hexa};
use crate::tool_browser::check_mark;

thread_local! {
    static SETTINGS_SWITCH_ANIMS: RefCell<AnimatedChannelMap> =
        RefCell::new(AnimatedChannelMap::new(MotionSpec::SWITCH_SLIDE));
    /// Where the Settings list is scrolled to.
    static SETTINGS_SCROLL: ScrollHandle = ScrollHandle::new();
    /// The section the scroll position belongs to.
    static SCROLL_SECTION: std::cell::Cell<Option<SettingsSection>> =
        const { std::cell::Cell::new(None) };
}

/// Scrolls Settings to its end on the next frame: General keeps updates and What's new there.
pub fn scroll_settings_to_updates() {
    SETTINGS_SCROLL.with(|handle| handle.scroll_to_bottom());
}

/// Interactive events emitted by controls inside the `Settings` screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsEvent {
    SelectSection(SettingsSection),
    SetThemePreference(ThemePreference),
    SetStageMode(StageBackgroundMode),
    SetStageMotion(StageMotionMode),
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
    ConnectAgent(SingleClient),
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
    OpenSystemScreenRecording,
    CopyBrewInstallCommand,
    // Notify
    ToggleNotifyQuiet,
    RequestNotifyPermission,
    // Storage
    OpenStorageFolder,
    CopyStoragePath,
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

/// Renders the `Settings` screen with default GPUI action dispatch for navigation/theme.
pub fn render_settings(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
) -> Div {
    render_settings_with(
        state,
        theme,
        fonts,
        window_w,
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

/// Renders the `Settings` screen and routes every control through `on_event`.
pub fn render_settings_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    browse_packs_open: bool,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let active_section = match state.screen {
        AppScreen::Settings(sec) => sec,
        _ => SettingsSection::General,
    };
    let compact_nav = window_w <= 960.0;
    let gutter = Geometry::gutter_for_width(window_w);

    let section_body = match active_section {
        SettingsSection::General => render_general_section(
            state,
            window_w,
            browse_packs_open,
            theme,
            fonts,
            on_event.clone(),
        ),
        SettingsSection::Agents => render_agents_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Video => render_video_section(state, theme, fonts, on_event.clone()),
        SettingsSection::AskFirst => {
            render_ask_first_section(state, theme, fonts, on_event.clone())
        }
        SettingsSection::Advanced => render_advanced_section(state, theme, fonts, on_event.clone()),
    };

    let content_max_w = if active_section == SettingsSection::General {
        1120.0
    } else {
        Geometry::SETTINGS_CONTENT_MAX_W
    };

    // A new section starts at its top; `scroll_settings_to_updates` can still send it down.
    let scroll = SETTINGS_SCROLL.with(|handle| handle.clone());
    if SCROLL_SECTION.with(|last| last.replace(Some(active_section))) != Some(active_section) {
        scroll.set_offset(gpui::point(px(0.0), px(0.0)));
    }

    let scroll_pane = div()
        .id("settings-scroll")
        .track_scroll(&scroll)
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_y_scroll()
        .child(crate::motion::entrance(
            ("settings-section", active_section as usize),
            div()
                .w_full()
                .max_w(px(content_max_w))
                .px(px(gutter))
                .pt(px(if window_w >= 1200.0 {
                    40.0
                } else {
                    Geometry::SETTINGS_TOP_PAD
                }))
                .pb(px(40.0))
                .flex()
                .flex_col()
                .gap(px(20.0))
                .child(section_body),
        ));

    let root = div()
        .size_full()
        .bg(theme.bg0)
        .text_color(theme.fg0)
        .font_family(fonts.ui_sans.clone())
        .flex()
        .overflow_hidden();

    if compact_nav {
        root.flex_col()
            .child(render_compact_nav(active_section, gutter, theme, on_event))
            .child(scroll_pane)
    } else {
        root.flex_row()
            .child(render_left_nav(
                active_section,
                window_w,
                theme,
                fonts,
                on_event,
            ))
            .child(scroll_pane)
    }
}

fn render_left_nav<F>(
    active: SettingsSection,
    window_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    // Wide windows follow the design: the list starts 64 px in and is 220 px wide.
    let wide = window_w >= 1200.0;
    let mut nav = div()
        .w(px(if wide {
            332.0
        } else {
            Geometry::SETTINGS_NAV_W
        }))
        .h_full()
        .flex_shrink_0()
        .bg(theme.bg0)
        .pl(px(if wide { 64.0 } else { 16.0 }))
        .pr(px(if wide { 48.0 } else { 16.0 }))
        .pt(px(if wide { 44.0 } else { 24.0 }))
        .pb(px(24.0))
        .flex()
        .flex_col()
        .justify_between();

    let (nav_thumb, nav_collector) = crate::components::sliding_selection(14.0, theme);
    let mut items = div()
        .relative()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(nav_thumb);
    for section in SettingsSection::ALL {
        let is_active = section == active;
        let on_pick = on_event.clone();
        let on_fg = if crate::theme::matte_look() {
            theme.fg0
        } else {
            hex(0xffffff)
        };
        let fg = if is_active { on_fg } else { theme.fg1 };
        let hover_fg = theme.fg0;

        let mut row = div()
            .id(ElementId::Name(SharedString::from(format!(
                "settings-nav-{}",
                section.label().to_lowercase().replace(' ', "-")
            ))))
            .h(px(44.0))
            .px(px(18.0))
            .rounded(px(14.0))
            .relative()
            .flex()
            .items_center()
            .font_family(fonts.display.clone())
            .text_size(px(15.0))
            // The picked row's bold comes from `state_label` below, which keeps the width.
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .cursor_pointer()
            .child(crate::components::control_wash(14.0, false, theme))
            .on_click(move |_, window, cx| {
                on_pick(SettingsEvent::SelectSection(section), window, cx);
            });

        if is_active {
            row = row.child(crate::motion::slide_probe(
                crate::components::selection_pill(14.0, theme)
                    .absolute()
                    .inset_0(),
            ));
        } else {
            row = row.hover(move |s| s.text_color(hover_fg));
        }

        // The words change ink and weight along with the sliding pill.
        items = items.child(
            row.child(
                crate::components::state_label(
                    section.label().into(),
                    is_active,
                    (theme.fg1, on_fg),
                    (FontWeight::MEDIUM, FontWeight::BOLD),
                )
                .duration(MotionSpec::SELECT_SLIDE),
            ),
        );
    }
    items = items.child(nav_collector);

    let on_shortcuts = on_event;
    let shortcuts_hover = theme.fg0;
    // Shortcuts reads as one more nav row: same left edge, height and type as the sections above.
    let footer = div().pt(px(14.0)).child(
        div()
            .id("settings-footer-shortcuts")
            .h(px(44.0))
            .px(px(18.0))
            .rounded(px(14.0))
            .relative()
            .flex()
            .items_center()
            .gap(px(6.0))
            .font_family(fonts.display.clone())
            .text_size(px(15.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.fg2)
            .cursor_pointer()
            .tab_index(0)
            .hover(move |s| s.text_color(shortcuts_hover))
            .child(crate::components::control_wash(14.0, false, theme))
            .child("Shortcuts")
            .child("?")
            .on_click(move |_, window, cx| {
                on_shortcuts(SettingsEvent::OpenShortcuts, window, cx);
            }),
    );

    nav = nav.child(items).child(footer);
    nav
}

fn render_compact_nav<F>(
    active: SettingsSection,
    gutter: f32,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut row = div()
        .w_full()
        .px(px(gutter))
        .py(px(10.0))
        .bg(theme.bg0)
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0));

    for section in SettingsSection::ALL {
        let is_active = section == active;
        let on_pick = on_event.clone();
        row = row.child(
            action_pill_button(
                format!("settings-compact-{}", section.label()),
                section.label(),
                is_active,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_pick(SettingsEvent::SelectSection(section), window, cx);
            }),
        );
    }
    row
}

fn section_heading(title: &str, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    div()
        .font_family(fonts.display.clone())
        .text_size(px(32.0))
        .font_weight(FontWeight::BOLD)
        .text_color(theme.fg0)
        .pb(px(8.0))
        .child(title.to_string())
}

/// Animated optical Liquid Glass switch (`S1`: `56x30`, SeaGlass ON glow, `24x24` SoftCapLens thumb).
/// Seeds unseen keys at their initial settled value so initial renders and headless captures never
/// flash, then animates smoothly over `MotionSpec::MICRO` whenever toggled.
fn sapphire_switch(
    id: impl Into<String>,
    checked: bool,
    reduce_motion: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let key = id.into();
    let target = if checked { 1.0 } else { 0.0 };
    let now = Instant::now();
    let (slide_t, still_running) = SETTINGS_SWITCH_ANIMS.with(|cell| {
        let mut map = cell.borrow_mut();
        map.sync_target(&key, target, reduce_motion);
        map.value_at(&key, target, now, reduce_motion)
    });

    let mut sw = optical_glass_switch(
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

/// Tactile Liquid Glass / AuroFlow action pill button (`BTN_COMPACT_H = 32px`, `r=999`) for
/// standalone Settings actions and steppers so no button ever renders as unstyled floating text.
fn action_pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    compact_button(id, label, active, theme)
}

/// How long "Copy path" reads "Copied" after a click.
const COPIED_HOLD: std::time::Duration = std::time::Duration::from_millis(1200);

thread_local! {
    /// When "Copy path" was last clicked.
    static PATH_COPIED_AT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// The "Copy path" button: the same look as `action_pill_button`, with words that cross-fade
/// to "Copied" for `COPIED_HOLD` after a click and back again.
fn copy_path_button(theme: &KinoTheme) -> Stateful<Div> {
    let copied = PATH_COPIED_AT
        .with(|cell| cell.get())
        .is_some_and(|at| at.elapsed() < COPIED_HOLD);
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
fn note_path_copied(window: &mut Window, cx: &mut App) {
    PATH_COPIED_AT.with(|cell| cell.set(Some(Instant::now())));
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(COPIED_HOLD).await;
            let _ = cx.update(|window, _| window.refresh());
        })
        .detach();
}

/// Spacious open editorial Settings group (zero stacked boxes, zero thin 1px dividers).
fn apr_card(_theme: &KinoTheme) -> Div {
    div().w_full().py(px(6.0)).flex().flex_col().gap(px(14.0))
}

/// Open spacious Settings section group (replaces heavy stacked bordered boxes across all 10 sections).
fn card_panel(_theme: &KinoTheme, _glass: bool) -> Div {
    div().w_full().py(px(8.0)).flex().flex_col().gap(px(10.0))
}

fn format_bytes(bytes: u64) -> String {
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

// ============================================================================
// 1. General (theme, Home background with live preview, notifications, updates)
// ============================================================================

fn render_general_section<F>(
    state: &AppState,
    window_w: f32,
    browse_packs_open: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let two_col = window_w >= 960.0;

    // 1. Theme selector (constrained BrushedMetal track + AuroFlow(Sapphire) active thumb)
    let mut theme_seg = machined_well(theme, 999.0)
        .w_full()
        .max_w(px(380.0))
        .h(px(42.0))
        .p(px(3.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(3.0));
    let (theme_seg_thumb, theme_seg_collector) = crate::components::sliding_selection(999.0, theme);
    theme_seg = theme_seg.child(theme_seg_thumb);
    for pref in [
        ThemePreference::Dark,
        ThemePreference::Light,
        ThemePreference::System,
    ] {
        let active = state.settings.theme_preference == pref;
        let on_pick = on_event.clone();
        theme_seg = theme_seg.child(
            segment_item(
                ElementId::Name(SharedString::from(format!(
                    "apr-theme-{}",
                    pref.label().to_lowercase()
                ))),
                pref.label(),
                active,
                theme,
            )
            .flex_1()
            .on_click(move |_, window, cx| {
                on_pick(SettingsEvent::SetThemePreference(pref), window, cx);
            }),
        );
    }

    let theme_seg = theme_seg.child(theme_seg_collector);

    let theme_card = apr_card(theme)
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child("Theme"),
        )
        .child(theme_seg);

    // 2. Home stage background (constrained BrushedMetal track + AuroFlow(Sapphire) active thumb)
    let mut mode_seg = machined_well(theme, 999.0)
        .w_full()
        .max_w(px(420.0))
        .h(px(42.0))
        .p(px(3.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(3.0));
    let (mode_seg_thumb, mode_seg_collector) = crate::components::sliding_selection(999.0, theme);
    mode_seg = mode_seg.child(mode_seg_thumb);
    for (mode, label) in [
        (StageBackgroundMode::Rotate, "Change each visit"),
        (StageBackgroundMode::Pinned, "Keep one"),
        (StageBackgroundMode::Plain, "Plain"),
    ] {
        let active = state.settings.stage_mode == mode;
        let on_pick = on_event.clone();
        mode_seg = mode_seg.child(
            segment_item(
                ElementId::Name(SharedString::from(format!("apr-mode-{label}"))),
                label,
                active,
                theme,
            )
            .flex_1()
            .on_click(move |_, window, cx| {
                on_pick(SettingsEvent::SetStageMode(mode), window, cx);
            }),
        );
    }

    let mode_seg = mode_seg.child(mode_seg_collector);

    // Continuous interactive Pen S2 Dark layer slider across 0..=70%
    let scrim_pct = state.settings.scrim_pct.min(70);
    let scrim_frac = (scrim_pct as f32) / 70.0;
    let on_scrim = on_event.clone();
    let scrim_slider = optical_glass_slider_interactive(
        "apr-scrim-slider",
        scrim_frac,
        None,
        theme,
        move |frac, window, cx| {
            let pct = (frac * 70.0).round().clamp(0.0, 70.0) as u8;
            on_scrim(SettingsEvent::SetScrimPct(pct), window, cx);
        },
    );

    let on_motion_ambient = on_event.clone();
    let on_motion_still = on_event.clone();
    let motion_row = div()
        .w_full()
        .max_w(px(460.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .text_size(px(Geometry::TEXT_BODY))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg0)
                .child("Motion"),
        )
        .child(segmented_control(
            vec![
                segment_item(
                    "apr-motion-ambient",
                    "Ambient loop",
                    state.settings.stage_motion == StageMotionMode::Ambient,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_motion_ambient(
                        SettingsEvent::SetStageMotion(StageMotionMode::Ambient),
                        window,
                        cx,
                    );
                }),
                segment_item(
                    "apr-motion-still",
                    "Still frame",
                    state.settings.stage_motion == StageMotionMode::Still,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_motion_still(
                        SettingsEvent::SetStageMotion(StageMotionMode::Still),
                        window,
                        cx,
                    );
                }),
            ],
            theme,
        ));

    let is_plain = state.settings.stage_mode == StageBackgroundMode::Plain;
    let stage_bg_card = apr_card(theme)
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child("Home background"),
        )
        .child(mode_seg)
        // A plain background has no picture to darken or move.
        .when(!is_plain, |card| {
            card.child(
                div()
                    .w_full()
                    .max_w(px(460.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(Geometry::TEXT_BODY))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg0)
                                    .child("Dark layer"),
                            )
                            .child(
                                div()
                                    .font_family(fonts.display.clone())
                                    .text_size(px(12.5))
                                    .text_color(theme.fg_mid)
                                    .child(format!("{scrim_pct}%")),
                            ),
                    )
                    .child(scrim_slider),
            )
            .child(motion_row)
        });

    // 4. Right column: Home in small
    let preview_card = render_live_preview(state, theme, fonts);

    let top_grid = if two_col {
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(22.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .child(theme_card)
                    .child(stage_bg_card),
            )
            .child(div().w(px(360.0)).flex_shrink_0().child(preview_card))
    } else {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(preview_card)
            .child(theme_card)
            .child(stage_bg_card)
    };

    // 5. The backgrounds to pick from
    let packs_card = render_backgrounds_card(
        state,
        window_w,
        browse_packs_open,
        theme,
        fonts,
        on_event.clone(),
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(18.0))
        .child(section_heading("General", theme, fonts))
        .child(top_grid)
        .child(packs_card)
        .child(render_general_footer(state, theme, fonts, on_event))
}

/// Home in small, with the background, dark layer and mode as they are set now.
fn render_live_preview(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    // A new stage look or mode cross-fades over the old one instead of swapping in one frame.
    let look_key = (
        state.settings.stage_theme_id.clone(),
        state.settings.stage_mode,
    );
    let scrim_pct = state.settings.scrim_pct;
    let frame_theme = *theme;
    let frame_fonts = fonts.clone();
    let stage_frame =
        crate::motion::key_fade("apr-preview-look", look_key, move |previous, key, t| {
            let current = preview_stage_frame(&key.0, key.1, scrim_pct, &frame_theme, &frame_fonts);
            match previous {
                Some(previous) if t < 1.0 => div()
                    .w_full()
                    .relative()
                    .child(preview_stage_frame(
                        &previous.0,
                        previous.1,
                        scrim_pct,
                        &frame_theme,
                        &frame_fonts,
                    ))
                    .child(div().absolute().inset_0().opacity(t).child(current))
                    .into_any_element(),
                _ => current.into_any_element(),
            }
        });

    apr_card(theme).child(stage_frame)
}

/// The small stage inside the Appearance preview: the backdrop of one stage look and mode,
/// with a miniature Home screen over it.
fn preview_stage_frame(
    theme_id: &str,
    mode: StageBackgroundMode,
    scrim_pct: u8,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let is_plain = mode == StageBackgroundMode::Plain;
    let assets = load_stage_theme_assets_by_id(theme_id);

    let mut stage_frame = div()
        .w_full()
        .h(px(208.0))
        .rounded(px(16.0))
        .relative()
        .overflow_hidden()
        .bg(if is_plain {
            theme.stage_plain_bg
        } else {
            hex(0x090b10)
        })
        .border_1()
        .border_color(theme.line_soft);

    if !is_plain && let Some(poster) = assets.poster.clone() {
        stage_frame = stage_frame.child(
            div()
                .absolute()
                .inset_0()
                // gpui clips to a box, not to its round corners.
                .child(
                    img(poster)
                        .size_full()
                        .rounded(px(16.0))
                        .object_fit(ObjectFit::Cover),
                ),
        );
        if scrim_pct > 0 {
            stage_frame = stage_frame.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(16.0))
                    .bg(theme.scrim_color(scrim_pct)),
            );
        }
    }

    // Mini topbar capsules inside live preview (smoked liquid_glass_stage_pod over dark backdrops)
    let mini_pod = |label: String| {
        if is_plain {
            div()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(999.0))
                .bg(theme.tahoe_glass_bg)
                .border_1()
                .border_color(theme.tahoe_glass_border)
                .text_size(px(9.5))
                .text_color(theme.dock_ink)
                .child(label)
        } else {
            liquid_glass_stage_pod(theme, 999.0)
                .h(px(20.0))
                .px(px(8.0))
                .text_size(px(9.5))
                .text_color(hex(0xf2f6ff))
                .child(label)
        }
    };

    let mini_top = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(mini_pod("kino  Home".to_string()))
        // As on Home: a plain background has no name to show.
        .when(!is_plain, |top| top.child(mini_pod(assets.name.clone())));

    let mini_ink = if is_plain { theme.fg0 } else { hex(0xf2f4f8) };
    let mini_hero = div()
        .flex_1()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .font_family(fonts.display.clone())
        .text_size(px(19.0))
        .font_weight(FontWeight::EXTRA_BOLD)
        .text_color(mini_ink)
        .child(assets.tagline.clone());

    // The Home composer in small: the prompt card and the Start button beside it.
    let (mini_card_bg, mini_card_rim) = if is_plain && !theme.mode.is_dark() {
        (hexa(0x12161f10), hexa(0x12161f24))
    } else {
        (hexa(0x0a0e169e), hexa(0xffffff34))
    };
    let mini_composer = div()
        .w_full()
        .flex()
        .flex_row()
        .justify_center()
        .gap(px(5.0))
        .child(
            div()
                .w(px(168.0))
                .h(px(34.0))
                .rounded(px(8.0))
                .bg(mini_card_bg)
                .border_1()
                .border_color(mini_card_rim)
                .p(px(7.0))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    div()
                        .w(px(74.0))
                        .h(px(3.0))
                        .rounded(px(2.0))
                        .bg(mini_ink.opacity(0.42)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(4.0))
                        .child(
                            div()
                                .w(px(22.0))
                                .h(px(6.0))
                                .rounded(px(3.0))
                                .bg(mini_ink.opacity(0.2)),
                        )
                        .child(
                            div()
                                .w(px(28.0))
                                .h(px(6.0))
                                .rounded(px(3.0))
                                .bg(mini_ink.opacity(0.2)),
                        ),
                ),
        )
        .child(
            div()
                .w(px(38.0))
                .h(px(34.0))
                .rounded(px(8.0))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hex(0x2a5894), 0.0),
                    linear_color_stop(hex(0x16335a), 1.0),
                ))
                .border_1()
                .border_color(hexa(0x8ecbff99)),
        );

    stage_frame = stage_frame.child(
        div()
            .absolute()
            .inset_0()
            .p(px(10.0))
            .flex()
            .flex_col()
            .justify_between()
            .child(mini_top)
            .child(mini_hero)
            .child(mini_composer),
    );

    stage_frame
}

fn render_backgrounds_card<F>(
    state: &AppState,
    window_w: f32,
    browse_packs_open: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    struct PackCardItem {
        id: String,
        name: String,
        builtin: bool,
    }

    let mut packs: Vec<PackCardItem> = Vec::new();
    for meta in STAGE_THEMES {
        if meta.easter_egg {
            let unlocked = state.settings.easter_eggs
                && state.settings.unlocked_stages.iter().any(|u| u == meta.id);
            if !unlocked {
                continue;
            }
        }
        packs.push(PackCardItem {
            id: meta.id.to_string(),
            name: meta.name.to_string(),
            builtin: true,
        });
    }
    for custom in &state.settings.installed_stage_packs {
        if packs.iter().any(|p| p.id == custom.id) {
            continue;
        }
        packs.push(PackCardItem {
            id: custom.id.clone(),
            name: custom.name.clone(),
            builtin: custom.builtin,
        });
    }

    let on_install_folder = on_event.clone();
    let on_browse = on_event.clone();
    let header = div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child("Choose a background"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(
                    action_pill_button("apr-install-folder", "Add from folder", false, theme)
                        .on_click(move |_, window, cx| {
                            on_install_folder(SettingsEvent::InstallPackFromFolder, window, cx);
                        }),
                )
                .child(
                    action_pill_button(
                        "apr-browse-packs",
                        if browse_packs_open {
                            "Hide"
                        } else {
                            "Get more"
                        },
                        browse_packs_open,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_browse(SettingsEvent::ToggleBrowsePacks, window, cx);
                    }),
                ),
        );

    let cols = if window_w >= 1100.0 {
        3
    } else if window_w >= 680.0 {
        2
    } else {
        1
    };

    let mut grid = div().w_full().flex().flex_col().gap(px(12.0));
    for chunk in packs.chunks(cols) {
        let mut row = div().w_full().flex().flex_row().gap(px(12.0));
        for item in chunk {
            let in_use = state.settings.stage_mode == StageBackgroundMode::Pinned
                && state.settings.pinned_stage_id == item.id;
            let picture = background_picture(&item.id, in_use, theme);

            let mut name_row = div()
                .w_full()
                .h(px(Geometry::BTN_COMPACT_H))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(item.name.clone()),
                );
            if !item.builtin {
                let on_rm = on_event.clone();
                let id_rm = item.id.clone();
                name_row = name_row.child(
                    action_pill_button(
                        format!("background-remove-{}", item.id),
                        "Remove",
                        false,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        // The card under the button would pick the background being removed.
                        cx.stop_propagation();
                        on_rm(SettingsEvent::UninstallPack(id_rm.clone()), window, cx);
                    }),
                );
            }

            let on_pick = on_event.clone();
            let id_pick = item.id.clone();
            let selector = format!("background-{}", item.id);
            row = row.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .role(Role::Button)
                    .aria_label(item.name.clone())
                    .aria_toggled(if in_use {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        on_pick(SettingsEvent::PickBackground(id_pick.clone()), window, cx);
                    })
                    .child(picture)
                    .child(name_row),
            );
        }
        // Pad partial final row so the 10th Stage Pack card keeps uniform 1/3 width.
        for _ in chunk.len()..cols {
            row = row.child(div().flex_1().min_w(px(0.0)));
        }
        grid = grid.child(row);
    }

    let mut card = apr_card(theme).child(header);

    {
        let mut drawer = div()
            .w_full()
            .rounded(px(16.0))
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.line_soft)
            .p(px(14.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child("More backgrounds"),
            );

        for chunk in CURATED_STAGE_PACKS.chunks(cols) {
            let mut r = div().w_full().flex().flex_row().gap(px(10.0));
            for pack in chunk {
                let installed = state
                    .settings
                    .installed_stage_packs
                    .iter()
                    .any(|p| p.id == pack.id);
                let on_inst = on_event.clone();
                let pid = pack.id.to_string();
                r = r.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .rounded(px(12.0))
                        .bg(theme.well)
                        .border_1()
                        .border_color(theme.line_soft)
                        .p(px(11.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .child(pack.name),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.fg1)
                                .child(pack.tagline),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_family(fonts.display.clone())
                                        .text_size(px(10.5))
                                        .text_color(theme.fg2)
                                        .child(format_bytes(pack.size_bytes)),
                                )
                                .child(
                                    action_pill_button(
                                        format!("curated-inst-{}", pack.id),
                                        if installed { "Installed" } else { "Install" },
                                        installed,
                                        theme,
                                    )
                                    .on_click(
                                        move |_, window, cx| {
                                            on_inst(
                                                SettingsEvent::InstallCuratedPack(pid.clone()),
                                                window,
                                                cx,
                                            );
                                        },
                                    ),
                                ),
                        ),
                );
            }
            for _ in chunk.len()..cols {
                r = r.child(div().flex_1().min_w(px(0.0)));
            }
            drawer = drawer.child(r);
        }

        // The pack browser fades and settles in when opened and fades out when hidden.
        card = card.child(crate::motion::presence(
            "apr-browse-drawer",
            browse_packs_open,
            move |t| {
                if t >= 0.999 {
                    return drawer.into_any_element();
                }
                drawer
                    .relative()
                    .top(px(lerp(MotionSpec::ITEM_RISE_PX, 0.0, t)))
                    .opacity(t)
                    .into_any_element()
            },
        ));
    }

    card.child(grid)
}

/// One background in the list. The one in use has a ring and a check mark.
fn background_picture(id: &str, in_use: bool, theme: &KinoTheme) -> Div {
    const RADIUS: f32 = 10.0;
    let (ink, paper) = (theme.fg0, theme.bg0);
    div()
        .w_full()
        .h(px(118.0))
        .relative()
        .rounded(px(RADIUS))
        .bg(hex(0x0b0e14))
        .when_some(load_stage_theme_assets_by_id(id).poster, |el, poster| {
            el.child(
                img(poster)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded(px(RADIUS))
                    .object_fit(ObjectFit::Cover),
            )
        })
        .child(control_wash(RADIUS, false, theme))
        .child(crate::motion::presence(
            SharedString::from(format!("background-in-use-{id}")),
            in_use,
            move |t| {
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS))
                    .border_2()
                    .border_color(ink)
                    .opacity(t)
                    .child(
                        div()
                            .absolute()
                            .top(px(7.0))
                            .right(px(7.0))
                            .size(px(24.0))
                            .rounded_full()
                            .bg(ink)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(check_mark(paper)),
                    )
            },
        ))
}

// ============================================================================
// 2. Agents (agent apps and how they work)
// ============================================================================

fn render_agents_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let reduce_motion = state.settings.reduce_motion;
    let app_items: Vec<Stateful<Div>> = ["Auto", "Claude Code", "Codex", "Antigravity"]
        .into_iter()
        .map(|app| {
            let active = state.settings.selected_agent_app.eq_ignore_ascii_case(app);
            let on_pick = on_event.clone();
            segment_item(
                ElementId::Name(SharedString::from(format!("settings-agent-{app}"))),
                app,
                active,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_pick(SettingsEvent::SelectAgentApp(app.to_string()), window, cx);
            })
        })
        .collect();

    let on_read = on_event.clone();
    let on_web = on_event.clone();

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Agents", theme, fonts))
        .child(group_title("Use kino from other apps", theme, fonts))
        .child(render_connections(state, theme, fonts, on_event))
        .child(group_title("How agents work", theme, fonts))
        .child(
            card_panel(theme, false)
                .child(setting_row(
                    "Default agent app",
                    Some("Starts new videos made in kino.".into()),
                    segmented_control(app_items, theme),
                    theme,
                ))
                .child(setting_row(
                    "Read files and the web",
                    None,
                    sapphire_switch(
                        "settings-agent-read",
                        state.settings.agent_tools_read,
                        reduce_motion,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_read(SettingsEvent::ToggleAgentToolsRead, window, cx);
                    }),
                    theme,
                ))
                .child(setting_row(
                    "Find music and clips online",
                    Some("Free libraries only.".into()),
                    sapphire_switch(
                        "settings-web-media",
                        state.settings.web_media_search,
                        reduce_motion,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_web(SettingsEvent::ToggleWebMediaSearch, window, cx);
                    }),
                    theme,
                )),
        )
}

/// Each agent app and the `kino` command: up to date, or the one button that makes it so.
fn render_connections<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let chip = |label: &'static str, tone: ChipTone| {
        badge_chip(label, tone, theme, fonts).into_any_element()
    };
    let button = |id: String, label: &'static str, primary: bool, event: SettingsEvent| {
        let on_click = on_event.clone();
        action_pill_button(id, label, primary, theme)
            .on_click(move |_, window, cx| on_click(event.clone(), window, cx))
            .into_any_element()
    };

    // Cursor and VS Code take their own links; Claude Desktop opens a saved extension. kino
    // writes nothing into those apps' files.
    let program = kino_platform::own_program();
    let editor_rows = |card: Div| {
        let add_row = |card: Div, app: &'static str, id: &'static str, event: SettingsEvent| {
            card.child(setting_row(
                app,
                None,
                button(id.to_string(), "Add", false, event),
                theme,
            ))
        };
        let card = add_row(
            card,
            "Cursor",
            "connect-cursor",
            SettingsEvent::OpenMcpInstallLink {
                app: "Cursor",
                link: kino_platform::cursor_install_link(program),
            },
        );
        let card = add_row(
            card,
            "VS Code",
            "connect-vscode",
            SettingsEvent::OpenMcpInstallLink {
                app: "VS Code",
                link: kino_platform::vscode_install_link(program),
            },
        );
        add_row(
            card,
            "Claude Desktop",
            "connect-claude-desktop",
            SettingsEvent::SaveClaudeDesktopBundle,
        )
    };

    let mut card = card_panel(theme, false);
    let Some(links) = &state.connections else {
        return editor_rows(card.child(setting_row(
            "Agents on this Mac",
            None,
            chip("Checking", ChipTone::Neutral),
            theme,
        )));
    };
    for (client, link) in &links.agents {
        let client = *client;
        let id = format!("connect-{}", client.program());
        let (note, control) = match link {
            AgentLink::UpToDate => (None, chip("Connected", ChipTone::Ok)),
            AgentLink::NotInstalled => (
                Some("Not on this Mac.".to_string()),
                button(
                    id,
                    "Get",
                    false,
                    SettingsEvent::OpenExternalInstall(client.install_url().to_string()),
                ),
            ),
            AgentLink::NotConnected => (
                Some("Ready in kino. Connect for its own app.".to_string()),
                button(id, "Connect", true, SettingsEvent::ConnectAgent(client)),
            ),
            AgentLink::NeedsUpdate { why, .. } => (
                Some(why.clone()),
                button(id, "Update", true, SettingsEvent::ConnectAgent(client)),
            ),
            AgentLink::Blocked(why) => (Some(why.clone()), chip("Needs a fix", ChipTone::Error)),
        };
        card = card.child(setting_row(
            client.label(),
            note.map(Into::into),
            control,
            theme,
        ));
    }
    card = editor_rows(card);

    let install = |label| {
        button(
            "connect-command".to_string(),
            label,
            true,
            SettingsEvent::InstallCommand,
        )
    };
    let (note, control) = match &links.command {
        CommandLink::UpToDate(_) => (None, chip("Installed", ChipTone::Ok)),
        CommandLink::NotInstalled => (
            Some("Type \"kino\" in Terminal.".to_string()),
            install("Install"),
        ),
        CommandLink::NeedsUpdate(_) => (
            Some("Runs another copy of kino.".to_string()),
            install("Update"),
        ),
        CommandLink::Taken(path) => (
            Some(format!("Another program is at {}.", path.display())),
            chip("Name taken", ChipTone::Neutral),
        ),
    };
    card.child(setting_row(
        "Terminal command",
        note.map(Into::into),
        control,
        theme,
    ))
}

// ============================================================================
// 3. Video (format, shape, size, frame rate, quality; media tools when one is missing)
// ============================================================================

fn render_video_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let fmt_items = choice_items(
        "exp-fmt",
        &[
            ("mp4", "MP4"),
            ("webm", "WebM"),
            ("mov", "MOV"),
            ("gif", "GIF"),
        ],
        |val| s.export_format.eq_ignore_ascii_case(val),
        |val| SettingsEvent::SetExportFormat(val.to_string()),
        theme,
        &on_event,
    );
    let shape_items = choice_items(
        "exp-asp",
        &[
            ("16:9", "16:9"),
            ("9:16", "9:16"),
            ("1:1", "1:1"),
            ("4:5", "4:5"),
        ],
        |val| s.export_aspect == val,
        |val| SettingsEvent::SetExportAspect(val.to_string()),
        theme,
        &on_event,
    );
    let size_items = choice_items(
        "exp-res",
        &[("720p", "720p"), ("1080p", "1080p"), ("4K", "4K")],
        |val| s.export_resolution.eq_ignore_ascii_case(val),
        |val| SettingsEvent::SetExportResolution(val.to_string()),
        theme,
        &on_event,
    );
    let fps_items = choice_items(
        "exp-fps",
        &[
            ("24", "24"),
            ("25", "25"),
            ("30", "30"),
            ("50", "50"),
            ("60", "60"),
        ],
        |val| s.export_fps.to_string() == val,
        |val| SettingsEvent::SetExportFps(val.parse().unwrap_or(30)),
        theme,
        &on_event,
    );
    let quality_items = choice_items(
        "exp-q",
        &[
            ("small", "Smaller"),
            ("standard", "Standard"),
            ("high", "High"),
        ],
        |val| {
            s.export_quality.eq_ignore_ascii_case(val)
                || (val == "small" && s.export_quality.eq_ignore_ascii_case("smaller"))
        },
        |val| SettingsEvent::SetExportQuality(val.to_string()),
        theme,
        &on_event,
    );

    let mut card = card_panel(theme, false)
        .child(setting_row(
            "Format",
            None,
            segmented_control(fmt_items, theme),
            theme,
        ))
        .child(setting_row(
            "Shape",
            None,
            segmented_control(shape_items, theme),
            theme,
        ))
        .child(setting_row(
            "Size",
            None,
            segmented_control(size_items, theme),
            theme,
        ))
        .child(setting_row(
            "Frame rate",
            None,
            segmented_control(fps_items, theme),
            theme,
        ))
        .child(setting_row(
            "Quality",
            None,
            segmented_control(quality_items, theme),
            theme,
        ));

    // The media tools row only shows when kino cannot export without one of them.
    let missing: Vec<&str> = [
        ("FFmpeg", s.ffmpeg_ok),
        ("FFprobe", s.ffprobe_ok),
        ("Gifski", s.gifski_ok),
    ]
    .into_iter()
    .filter(|(_, ok)| !ok)
    .map(|(name, _)| name)
    .collect();
    if !missing.is_empty() {
        let on_brew = on_event.clone();
        let on_recheck = on_event;
        card = card.child(setting_row(
            "Media tools",
            Some(format!("Missing: {}.", missing.join(", ")).into()),
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(
                    action_pill_button("render-copy-brew", "Copy install command", true, theme)
                        .on_click(move |_, window, cx| {
                            on_brew(SettingsEvent::CopyBrewInstallCommand, window, cx);
                        }),
                )
                .child(
                    action_pill_button("render-recheck", "Recheck", false, theme).on_click(
                        move |_, window, cx| {
                            on_recheck(SettingsEvent::RecheckReadiness, window, cx);
                        },
                    ),
                ),
            theme,
        ));
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Video", theme, fonts))
        .child(card)
}

// ============================================================================
// 4. Ask me first (review pauses and what agents ask before doing)
// ============================================================================

fn render_ask_first_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let reduce_motion = s.reduce_motion;

    let pauses = [
        (
            "board",
            "Storyboard",
            s.stop_on_storyboard,
            SettingsEvent::ToggleStopStoryboard,
        ),
        (
            "rough",
            "Rough cut",
            s.stop_on_rough_cut,
            SettingsEvent::ToggleStopRoughCut,
        ),
        (
            "color",
            "Color and type",
            s.stop_on_color,
            SettingsEvent::ToggleStopColor,
        ),
        (
            "sound",
            "Sound mix",
            s.stop_on_sound,
            SettingsEvent::ToggleStopSound,
        ),
    ];
    let mut pause_card = card_panel(theme, false);
    for (key, title, enabled, event) in pauses {
        let on_toggle = on_event.clone();
        pause_card = pause_card.child(setting_row(
            title,
            None,
            sapphire_switch(format!("stop-sw-{key}"), enabled, reduce_motion, theme).on_click(
                move |_, window, cx| {
                    on_toggle(event.clone(), window, cx);
                },
            ),
            theme,
        ));
    }

    let asks = [
        (
            "final-render",
            "Final render",
            "Long, full-quality exports.",
            s.approval_final_render.as_str(),
        ),
        (
            "large-import",
            "Large import",
            "Big media files.",
            s.approval_large_import.as_str(),
        ),
        (
            "delete-scene",
            "Delete a scene",
            "",
            s.approval_delete_scene.as_str(),
        ),
        (
            "delete-project",
            "Delete a video",
            "",
            s.approval_delete_project.as_str(),
        ),
        (
            "overwrite-export",
            "Overwrite an export",
            "",
            s.approval_overwrite_export.as_str(),
        ),
        (
            "share-link",
            "Make a share link",
            "",
            s.approval_share_link.as_str(),
        ),
        (
            "crew-budget",
            "Add more helpers",
            "Past the helper limit.",
            s.approval_crew_budget.as_str(),
        ),
    ];
    let mut ask_card = card_panel(theme, false);
    for (key, title, desc, current) in asks {
        let choices: Vec<Stateful<Div>> = [("ask", "Ask"), ("allow", "Allow"), ("deny", "Deny")]
            .into_iter()
            .map(|(policy, label)| {
                let on_set = on_event.clone();
                segment_item(
                    ElementId::Name(SharedString::from(format!("appr-{key}-{policy}"))),
                    label,
                    current.eq_ignore_ascii_case(policy),
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_set(
                        SettingsEvent::SetApprovalPolicy {
                            key: key.to_string(),
                            policy: policy.to_string(),
                        },
                        window,
                        cx,
                    );
                })
            })
            .collect();
        ask_card = ask_card.child(setting_row(
            title,
            (!desc.is_empty()).then(|| desc.into()),
            segmented_control(choices, theme),
            theme,
        ));
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Ask me first", theme, fonts))
        .child(group_title("Pause for my review after", theme, fonts))
        .child(pause_card)
        .child(group_title("Ask before", theme, fonts))
        .child(ask_card)
}

// ============================================================================
// 5. Advanced (every expert control, in one flat list with group titles)
// ============================================================================

fn render_advanced_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let reduce_motion = s.reduce_motion;
    let ev = |event: SettingsEvent| {
        let on_click = on_event.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            on_click(event.clone(), window, cx)
        }
    };
    let step = |key: &str,
                value: String,
                dec: (&'static str, SettingsEvent),
                inc: (&'static str, SettingsEvent)| {
        stepper(key, value, dec, inc, theme, fonts, on_event.clone())
    };

    // Agents
    let helper_items = choice_items(
        "settings-helper",
        &[("1", "1"), ("2", "2"), ("3", "3"), ("4", "4")],
        |val| s.max_helper_agents.to_string() == val,
        |val| SettingsEvent::SetMaxHelperAgents(val.parse().unwrap_or(1)),
        theme,
        &on_event,
    );
    let agents_card = card_panel(theme, false)
        .child(setting_row(
            "Helper agents at once",
            None,
            segmented_control(helper_items, theme),
            theme,
        ))
        .child(setting_row(
            "Claude dev channels",
            Some("Send your notes to a running Claude session right away.".into()),
            sapphire_switch(
                "settings-channels",
                s.channels_enabled,
                reduce_motion,
                theme,
            )
            .on_click(ev(SettingsEvent::ToggleChannels)),
            theme,
        ))
        .child(setting_row(
            "Manual setup",
            Some("For agents kino cannot connect itself.".into()),
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(
                    action_pill_button("settings-copy-mcp", "Copy MCP config", false, theme)
                        .on_click(ev(SettingsEvent::CopyMcpConfig)),
                )
                .child(
                    action_pill_button("settings-signin-claude", "Terminal sign-in", false, theme)
                        .on_click(ev(SettingsEvent::OpenTerminalSignIn("claude".to_string()))),
                )
                .child(
                    action_pill_button("settings-recheck-agents", "Recheck", false, theme)
                        .on_click(ev(SettingsEvent::RecheckReadiness)),
                ),
            theme,
        ));

    // Ask me first: when a pause is skipped, and how big counts as big.
    let mut ask_card = card_panel(theme, false);
    for (key, title, secs) in [
        (
            "board",
            "Skip the storyboard pause under",
            s.skip_board_under,
        ),
        (
            "rough",
            "Skip the rough cut pause under",
            s.skip_rough_under,
        ),
        ("color", "Skip the color pause under", s.skip_color_under),
        ("sound", "Skip the sound pause under", s.skip_sound_under),
    ] {
        ask_card = ask_card.child(setting_row(
            title,
            None,
            step(
                &format!("skip-{key}"),
                format!("{secs} s"),
                (
                    "-",
                    SettingsEvent::StepSkipUnder {
                        stop: key.to_string(),
                        delta: -5,
                    },
                ),
                (
                    "+",
                    SettingsEvent::StepSkipUnder {
                        stop: key.to_string(),
                        delta: 5,
                    },
                ),
            ),
            theme,
        ));
    }
    ask_card = ask_card
        .child(setting_row(
            "Long render means over",
            None,
            step(
                "appr-frames",
                format!("{} frames", s.limit_final_render_frames),
                ("-", SettingsEvent::StepFinalRenderFrames(-100)),
                ("+", SettingsEvent::StepFinalRenderFrames(100)),
            ),
            theme,
        ))
        .child(setting_row(
            "Large import means over",
            None,
            step(
                "appr-mb",
                format!("{} MB", s.limit_import_mb),
                ("-", SettingsEvent::StepImportMegabytes(-50)),
                ("+", SettingsEvent::StepImportMegabytes(50)),
            ),
            theme,
        ));

    // Rendering
    let encoder_items = choice_items(
        "exp-enc",
        &[
            ("auto", "Auto"),
            ("videotoolbox", "Apple hardware"),
            ("software", "Software"),
        ],
        |val| {
            s.export_encoder.eq_ignore_ascii_case(val)
                || (val == "videotoolbox" && s.export_encoder.eq_ignore_ascii_case("apple"))
                || (val == "software" && s.export_encoder.eq_ignore_ascii_case("software (cpu)"))
        },
        |val| SettingsEvent::SetExportEncoder(val.to_string()),
        theme,
        &on_event,
    );
    let gpu_items = choice_items(
        "render-gpu",
        &[("auto", "Auto (GPU)"), ("processor", "CPU only")],
        |val| s.render_gpu.eq_ignore_ascii_case(val),
        |val| SettingsEvent::SetRenderGpu(val.to_string()),
        theme,
        &on_event,
    );
    let frames_items = choice_items(
        "render-par",
        &[
            ("0", "Auto"),
            ("1", "1"),
            ("2", "2"),
            ("4", "4"),
            ("6", "6"),
            ("8", "8"),
        ],
        |val| s.render_frames_at_once.to_string() == val,
        |val| SettingsEvent::SetRenderFramesAtOnce(val.parse().unwrap_or(0)),
        theme,
        &on_event,
    );
    let draft_items = choice_items(
        "render-draft",
        &[("480", "480 px"), ("640", "640 px"), ("960", "960 px")],
        |val| s.render_draft_size.to_string() == val,
        |val| SettingsEvent::SetRenderDraftSize(val.parse().unwrap_or(640)),
        theme,
        &on_event,
    );
    let render_card = card_panel(theme, false)
        .child(setting_row(
            "Video encoder",
            None,
            segmented_control(encoder_items, theme),
            theme,
        ))
        .child(setting_row(
            "Graphics card",
            None,
            segmented_control(gpu_items, theme),
            theme,
        ))
        .child(setting_row(
            "Frames at once",
            None,
            segmented_control(frames_items, theme),
            theme,
        ))
        .child(setting_row(
            "Memory to leave free",
            None,
            step(
                "render-mem",
                format!("{}%", s.render_free_mem_pct),
                ("-", SettingsEvent::StepRenderFreeMemPct(-5)),
                ("+", SettingsEvent::StepRenderFreeMemPct(5)),
            ),
            theme,
        ))
        .child(setting_row(
            "Preview size while editing",
            None,
            segmented_control(draft_items, theme),
            theme,
        ))
        .child(setting_row(
            "Screen recording",
            Some("macOS asks for permission first.".into()),
            action_pill_button("render-sys-screenrec", "Open System Settings", false, theme)
                .on_click(ev(SettingsEvent::OpenSystemScreenRecording)),
            theme,
        ));

    // Storage
    let cache_row = |kind: &'static str,
                     key: &str,
                     title: &'static str,
                     used: u64,
                     limit_mb: u32,
                     step_mb: i32,
                     extra: gpui::AnyElement| {
        setting_row(
            title,
            Some(format!("{} of {limit_mb} MB", format_bytes(used)).into()),
            step(
                key,
                format!("{limit_mb} MB"),
                (
                    "-",
                    SettingsEvent::StepCacheLimitMb {
                        kind: kind.to_string(),
                        delta: -step_mb,
                    },
                ),
                (
                    "+",
                    SettingsEvent::StepCacheLimitMb {
                        kind: kind.to_string(),
                        delta: step_mb,
                    },
                ),
            )
            .child(extra),
            theme,
        )
    };
    let on_copy = on_event.clone();
    let storage_card = card_panel(theme, false)
        .child(setting_row(
            "Data folder",
            Some(s.storage_path.clone().into()),
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(copy_path_button(theme).on_click(move |_, window, cx| {
                    note_path_copied(window, cx);
                    on_copy(SettingsEvent::CopyStoragePath, window, cx);
                }))
                .child(
                    action_pill_button("storage-reveal", "Show in Finder", false, theme)
                        .on_click(ev(SettingsEvent::OpenStorageFolder)),
                ),
            theme,
        ))
        .child(cache_row(
            "renders",
            "cache-r",
            "Render cache",
            s.render_cache_used_bytes,
            s.render_cache_mb,
            256,
            action_pill_button("cache-r-clear", "Clear", false, theme)
                .on_click(ev(SettingsEvent::ClearCache("renders".into())))
                .into_any_element(),
        ))
        .child(cache_row(
            "preview",
            "cache-p",
            "Preview cache",
            s.preview_cache_used_bytes,
            s.preview_cache_mb,
            256,
            sapphire_switch(
                "cache-p-toggle",
                s.preview_cache_enabled,
                reduce_motion,
                theme,
            )
            .on_click(ev(SettingsEvent::TogglePreviewCache))
            .into_any_element(),
        ))
        .child(cache_row(
            "frames",
            "cache-f",
            "Frame cache",
            s.frame_cache_used_bytes,
            s.frame_cache_mb,
            128,
            action_pill_button("cache-f-clear", "Clear", false, theme)
                .on_click(ev(SettingsEvent::ClearCache("frames".into())))
                .into_any_element(),
        ));

    let extras_card = card_panel(theme, false).child(setting_row(
        "Secret backgrounds",
        Some("Hidden Home backgrounds.".into()),
        sapphire_switch("apr-easter-eggs", s.easter_eggs, reduce_motion, theme)
            .on_click(ev(SettingsEvent::ToggleEasterEggs)),
        theme,
    ));

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Advanced", theme, fonts))
        .child(group_title("Agents", theme, fonts))
        .child(agents_card)
        .child(group_title("Ask me first", theme, fonts))
        .child(ask_card)
        .child(group_title("Rendering", theme, fonts))
        .child(render_card)
        .child(group_title("Storage", theme, fonts))
        .child(storage_card)
        .child(group_title("Extras", theme, fonts))
        .child(extras_card)
}

/// One segmented choice per `(value, label)`; `is_on` marks the saved one and `event` is
/// what a click sends.
fn choice_items<F>(
    id_prefix: &str,
    choices: &[(&'static str, &'static str)],
    is_on: impl Fn(&str) -> bool,
    event: impl Fn(&str) -> SettingsEvent,
    theme: &KinoTheme,
    on_event: &F,
) -> Vec<Stateful<Div>>
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    choices
        .iter()
        .map(|&(val, label)| {
            let on_set = on_event.clone();
            let picked = event(val);
            segment_item(
                ElementId::Name(SharedString::from(format!("{id_prefix}-{val}"))),
                label,
                is_on(val),
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(picked.clone(), window, cx);
            })
        })
        .collect()
}

/// `-` value `+`: a number nudged by two small buttons, ids `{key}-dec` and `{key}-inc`.
fn stepper<F>(
    key: &str,
    value: String,
    dec: (&'static str, SettingsEvent),
    inc: (&'static str, SettingsEvent),
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_dec = on_event.clone();
    let on_inc = on_event;
    let (dec_label, dec_event) = dec;
    let (inc_label, inc_event) = inc;
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(
            action_pill_button(format!("{key}-dec"), dec_label, false, theme)
                .px(px(10.0))
                .on_click(move |_, window, cx| on_dec(dec_event.clone(), window, cx)),
        )
        .child(
            div()
                .min_w(px(72.0))
                .flex()
                .items_center()
                .justify_center()
                .font_family(fonts.display.clone())
                .text_size(px(12.5))
                .text_color(theme.fg0)
                .child(value),
        )
        .child(
            action_pill_button(format!("{key}-inc"), inc_label, false, theme)
                .px(px(10.0))
                .on_click(move |_, window, cx| on_inc(inc_event.clone(), window, cx)),
        )
}

/// A small title over a group of rows inside one section.
fn group_title(title: &str, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    div()
        .pt(px(8.0))
        .font_family(fonts.display.clone())
        .text_size(px(16.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg0)
        .child(title.to_string())
}

// ============================================================================
// General: notifications, updates and What's new (below the Home background)
// ============================================================================

fn render_general_footer<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    use crate::state::NotifyState;
    use kino_platform::UpdateStatus;

    let settings = &state.settings;
    let reduce_motion = settings.reduce_motion;

    // Notifications: the switch, plus the one button macOS needs when it is not allowed yet.
    let on_quiet = on_event.clone();
    let mut notify_controls = div().flex().flex_row().items_center().gap(px(10.0));
    match settings.notify_permission {
        NotifyState::Allowed => {}
        NotifyState::Unavailable => {
            notify_controls = notify_controls.child(badge_chip(
                "Needs kino.app",
                ChipTone::Neutral,
                theme,
                fonts,
            ));
        }
        NotifyState::Ask => {
            let on_ask = on_event.clone();
            notify_controls = notify_controls.child(
                action_pill_button("notify-allow", "Turn on", false, theme).on_click(
                    move |_, window, cx| {
                        on_ask(SettingsEvent::RequestNotifyPermission, window, cx);
                    },
                ),
            );
        }
        NotifyState::Denied => {
            let on_open = on_event.clone();
            notify_controls = notify_controls.child(
                action_pill_button("notify-allow", "Open System Settings", false, theme)
                    .on_click(move |_, window, cx| {
                        on_open(
                            SettingsEvent::OpenExternalInstall(
                                "x-apple.systempreferences:com.apple.Notifications-Settings.extension"
                                    .to_string(),
                            ),
                            window,
                            cx,
                        );
                    }),
            );
        }
    }
    notify_controls = notify_controls.child(
        sapphire_switch("notify-quiet", settings.notify_quiet, reduce_motion, theme).on_click(
            move |_, window, cx| {
                on_quiet(SettingsEvent::ToggleNotifyQuiet, window, cx);
            },
        ),
    );

    // Updates: one line that says where the update is, and the one button that moves it on.
    let version = settings.update_ready_version.clone().unwrap_or_default();
    let problem = settings.update_error.clone();
    let check = (
        "updates-check",
        "Check for updates",
        SettingsEvent::CheckForUpdates,
    );
    let (status_desc, action) = match settings.update_status {
        UpdateStatus::Disabled => (problem.unwrap_or_default(), None),
        UpdateStatus::Idle => (format!("kino {}", state.app_version), Some(check)),
        UpdateStatus::Checking => ("Checking...".to_string(), None),
        UpdateStatus::UpToDate => (
            format!("kino {} is the newest version.", state.app_version),
            Some(check),
        ),
        UpdateStatus::Available => (
            format!("kino {version} is available."),
            Some((
                "updates-download",
                "Download",
                SettingsEvent::DownloadUpdate,
            )),
        ),
        UpdateStatus::Downloading => (
            format!(
                "Downloading kino {version}: {}%",
                settings.update_progress_pct
            ),
            None,
        ),
        UpdateStatus::ReadyToRestart => (
            format!("kino {version} is downloaded."),
            Some((
                "updates-restart",
                "Restart to update",
                SettingsEvent::RestartToUpdate,
            )),
        ),
        UpdateStatus::Error => (
            problem.unwrap_or_else(|| "The update failed.".to_string()),
            Some(check),
        ),
    };
    let mut actions = div().flex().flex_row().gap(px(8.0));
    if let Some((id, label, event)) = action {
        let primary = !matches!(event, SettingsEvent::CheckForUpdates);
        let on_action = on_event.clone();
        actions = actions.child(action_pill_button(id, label, primary, theme).on_click(
            move |_, window, cx| {
                on_action(event.clone(), window, cx);
            },
        ));
    }
    // The download page stays one click away when the app cannot finish the update itself.
    if matches!(
        settings.update_status,
        UpdateStatus::Available | UpdateStatus::Error
    ) && !version.is_empty()
    {
        let on_release = on_event.clone();
        actions = actions.child(
            action_pill_button("updates-open-release", "Open release", false, theme).on_click(
                move |_, window, cx| {
                    on_release(
                        SettingsEvent::OpenExternalInstall(
                            "https://github.com/bayshores/kino/releases/latest".to_string(),
                        ),
                        window,
                        cx,
                    );
                },
            ),
        );
    }
    let on_auto = on_event;

    div()
        .w_full()
        .max_w(px(Geometry::SETTINGS_CONTENT_MAX_W))
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(group_title("Notifications", theme, fonts))
        .child(card_panel(theme, false).child(setting_row(
            "Tell me when an agent finishes",
            Some("While kino is in the background.".into()),
            notify_controls,
            theme,
        )))
        .child(group_title("Updates", theme, fonts))
        .child(
            card_panel(theme, false)
                .child(setting_row(
                    "App version",
                    Some(status_desc.into()),
                    actions,
                    theme,
                ))
                .child(setting_row(
                    "Check automatically",
                    Some("kino never restarts without asking.".into()),
                    sapphire_switch(
                        "updates-auto",
                        settings.auto_check_updates,
                        reduce_motion,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_auto(SettingsEvent::ToggleAutoCheckUpdates, window, cx);
                    }),
                    theme,
                )),
        )
        .child(group_title("What's new", theme, fonts))
        .child(crate::whats_new::render_whats_new_list(theme))
}
