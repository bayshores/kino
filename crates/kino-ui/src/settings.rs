//! Full 10-section `Settings` screen matching Electron's Settings + Godspeed-inspired
//! `Appearance` pane (two-column Live Preview, Stage Background controls, 5 Dock Layout
//! schematics, Stage Packs installer/browser, Approvals, Render, Notify, Storage, Screens, Updates).

use std::cell::RefCell;
use std::time::Instant;

use gpui::{
    App, Div, ElementId, FontWeight, ObjectFit, SharedString, Stateful, Window, canvas, div, img,
    linear_color_stop, linear_gradient, prelude::*, px,
};
use kino_agent::connections::{AgentLink, CommandLink};
use kino_agent::setup::SingleClient;
use kino_schema::CURATED_STAGE_PACKS;

use crate::components::{
    ChipTone, OpticalMaterial, badge_chip, compact_button, liquid_glass_stage_pod, machined_well,
    optical_drop_shadows, optical_glass_slider_interactive, optical_glass_switch,
    optical_surface_backdrop, segment_item, segmented_control, setting_row,
};
use crate::motion::{AnimatedChannelMap, MotionSpec, lerp, mix};
use crate::new_video::load_stage_theme_assets_by_id;
use crate::state::{
    AppScreen, AppState, STAGE_THEMES, SettingsSection, StageBackgroundMode, StageMotionMode,
    ToggleShortcuts, ToggleTheme,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemePreference, hex, hexa};

thread_local! {
    static SETTINGS_SWITCH_ANIMS: RefCell<AnimatedChannelMap> =
        RefCell::new(AnimatedChannelMap::new(MotionSpec::SWITCH_SLIDE));
}

/// Interactive events emitted by controls inside the 10-section `Settings` screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsEvent {
    SelectSection(SettingsSection),
    SetThemePreference(ThemePreference),
    SetStageMode(StageBackgroundMode),
    SetStageMotion(StageMotionMode),
    SelectStageTheme(String),
    PinStageTheme(String),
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
    // Screens
    OpenReferences,
    OpenProjects,
    OpenAgentsActivity,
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

/// Renders the full 10-section `Settings` screen and routes every control through `on_event`.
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
        _ => SettingsSection::Appearance,
    };
    let compact_nav = window_w <= 960.0;
    let gutter = Geometry::gutter_for_width(window_w);

    let section_body = match active_section {
        SettingsSection::Appearance => render_appearance_section(
            state,
            window_w,
            browse_packs_open,
            theme,
            fonts,
            on_event.clone(),
        ),
        SettingsSection::Agents => render_agents_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Stops => render_stops_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Approvals => {
            render_approvals_section(state, theme, fonts, on_event.clone())
        }
        SettingsSection::Export => render_export_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Render => render_render_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Notify => render_notify_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Storage => render_storage_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Screens => render_screens_section(theme, fonts, on_event.clone()),
        SettingsSection::Updates => render_updates_section(state, theme, fonts, on_event.clone()),
    };

    let content_max_w = if active_section == SettingsSection::Appearance {
        1120.0
    } else {
        Geometry::SETTINGS_CONTENT_MAX_W
    };

    let scroll_pane = div()
        .id("settings-scroll")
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
            .font_weight(if is_active {
                FontWeight::BOLD
            } else {
                FontWeight::MEDIUM
            })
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
    let footer = div().pt(px(14.0)).child(
        compact_button("settings-footer-shortcuts", "Shortcuts ?", false, theme)
            .w_full()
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
// 0. Appearance (Godspeed-inspired two-column Live Preview + Stage Packs)
// ============================================================================

fn render_appearance_section<F>(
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
    let reduce_motion = state.settings.reduce_motion;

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
        (StageBackgroundMode::Rotate, "Rotate on return"),
        (StageBackgroundMode::Pinned, "Pinned"),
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

    let on_egg = on_event.clone();
    let easter_row = div()
        .w_full()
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
                .child("Hidden stage editions"),
        )
        .child(
            sapphire_switch(
                "apr-easter-eggs",
                state.settings.easter_eggs,
                reduce_motion,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_egg(SettingsEvent::ToggleEasterEggs, window, cx);
            }),
        );

    let stage_bg_card = apr_card(theme)
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child("Stage background"),
        )
        .child(mode_seg)
        .child(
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
        .child(easter_row);

    // 4. Right column: Live Preview card
    let preview_card = render_live_preview_card(state, theme, fonts, on_event.clone());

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

    // 5. Stage packs manager card (Built-in + Installed + Install from folder + Browse packs)
    let packs_card =
        render_stage_packs_card(state, window_w, browse_packs_open, theme, fonts, on_event);

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(18.0))
        .child(section_heading("Appearance", theme, fonts))
        .child(top_grid)
        .child(packs_card)
}

fn render_live_preview_card<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let assets = load_stage_theme_assets_by_id(&state.settings.stage_theme_id);
    let badge_label = match state.settings.stage_mode {
        StageBackgroundMode::Plain => "Plain",
        StageBackgroundMode::Pinned => "Pinned",
        StageBackgroundMode::Rotate => "Rotating",
    };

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

    let on_pin = on_event;
    let theme_id = state.settings.stage_theme_id.clone();

    apr_card(theme)
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child("Preview"),
                )
                .child(badge_chip(badge_label, ChipTone::Neutral, theme, fonts)),
        )
        .child(stage_frame)
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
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
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .child(crate::motion::text_swap("apr-preview-name", assets.name)),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.fg1)
                                .child(format!("{}% dark layer", state.settings.scrim_pct)),
                        ),
                )
                .child(
                    action_pill_button("apr-preview-pin", "Pin", false, theme).on_click(
                        move |_, window, cx| {
                            on_pin(SettingsEvent::PinStageTheme(theme_id.clone()), window, cx);
                        },
                    ),
                ),
        )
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
                .child(img(poster).size_full().object_fit(ObjectFit::Cover)),
        );
        if scrim_pct > 0 {
            stage_frame =
                stage_frame.child(div().absolute().inset_0().bg(theme.scrim_color(scrim_pct)));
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
        .child(mini_pod(if is_plain {
            "Plain".to_string()
        } else {
            assets.name.clone()
        }));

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

fn render_stage_packs_card<F>(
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
        tagline: String,
        builtin: bool,
        badge_label: String,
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
            tagline: meta.tagline.to_string(),
            builtin: true,
            badge_label: "Built-in".to_string(),
        });
    }
    for custom in &state.settings.installed_stage_packs {
        if packs.iter().any(|p| p.id == custom.id) {
            continue;
        }
        packs.push(PackCardItem {
            id: custom.id.clone(),
            name: custom.name.clone(),
            tagline: custom.tagline.clone(),
            builtin: custom.builtin,
            badge_label: if custom.size_bytes > 0 {
                format_bytes(custom.size_bytes)
            } else {
                "Installed".to_string()
            },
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
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child("Stage packs"),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.fg1)
                        .child(format!("{} installed", packs.len())),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(
                    action_pill_button("apr-install-folder", "Install from folder", false, theme)
                        .on_click(move |_, window, cx| {
                            on_install_folder(SettingsEvent::InstallPackFromFolder, window, cx);
                        }),
                )
                .child(
                    action_pill_button(
                        "apr-browse-packs",
                        if browse_packs_open {
                            "Hide pack browser"
                        } else {
                            "Browse packs"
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

    let card_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };

    let mut grid = div().w_full().flex().flex_col().gap(px(12.0));
    for chunk in packs.chunks(cols) {
        let mut row = div().w_full().flex().flex_row().gap(px(12.0));
        for item in chunk {
            let is_preview = state.settings.stage_theme_id == item.id;
            let is_pinned = state.settings.stage_mode == StageBackgroundMode::Pinned
                && state.settings.pinned_stage_id == item.id;
            let assets = load_stage_theme_assets_by_id(&item.id);

            let mut thumb = div()
                .w_full()
                .h(px(110.0))
                .rounded(px(10.0))
                .overflow_hidden()
                .bg(hex(0x0b0e14))
                .relative();
            if let Some(poster) = assets.poster.clone() {
                thumb = thumb.child(img(poster).size_full().object_fit(ObjectFit::Cover));
            }
            // The "Pinned" badge fades in and out instead of popping.
            let pinned_pod = liquid_glass_stage_pod(theme, 999.0)
                .absolute()
                .top(px(6.0))
                .right(px(6.0))
                .h(px(22.0))
                .px(px(8.0))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hex(0xf4f8ff))
                .child("Pinned");
            thumb = thumb.child(crate::motion::presence(
                SharedString::from(format!("pinned-badge-{}", item.id)),
                is_pinned,
                move |t| pinned_pod.opacity(t),
            ));

            let on_preview = on_event.clone();
            let id_preview = item.id.clone();
            let on_pin = on_event.clone();
            let id_pin = item.id.clone();

            let mut actions = div()
                .w_full()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(
                    action_pill_button(
                        format!("pack-prev-{}", item.id),
                        if is_preview { "Previewing" } else { "Preview" },
                        is_preview,
                        theme,
                    )
                    .flex_1()
                    .on_click(move |_, window, cx| {
                        on_preview(
                            SettingsEvent::SelectStageTheme(id_preview.clone()),
                            window,
                            cx,
                        );
                    }),
                )
                .child(
                    action_pill_button(
                        format!("pack-pin-{}", item.id),
                        if is_pinned { "Pinned" } else { "Pin" },
                        is_pinned,
                        theme,
                    )
                    .flex_1()
                    .on_click(move |_, window, cx| {
                        on_pin(SettingsEvent::PinStageTheme(id_pin.clone()), window, cx);
                    }),
                );

            if !item.builtin {
                let on_rm = on_event.clone();
                let id_rm = item.id.clone();
                actions = actions.child(
                    action_pill_button(format!("pack-rm-{}", item.id), "Remove", false, theme)
                        .on_click(move |_, window, cx| {
                            on_rm(SettingsEvent::UninstallPack(id_rm.clone()), window, cx);
                        }),
                );
            }

            let chosen = is_pinned || is_preview;
            let matte = crate::theme::matte_look();
            let card_shadow = optical_drop_shadows(card_mat, false, theme);
            let card_backdrop = optical_surface_backdrop(card_mat, 16.0, theme);
            let rim = theme.sapphire_rim;
            let fill = theme.fg0.opacity(0.08);
            let body = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(thumb)
                .child(
                    div()
                        .w_full()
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
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(item.name.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(999.0))
                                .bg(theme.dock_pill_bg)
                                .font_family(fonts.display.clone())
                                .text_size(px(10.5))
                                .text_color(theme.fg1)
                                .child(item.badge_label.clone()),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.fg1)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(item.tagline.clone()),
                )
                .child(actions);
            // The chosen pack's outline (or matte fill) eases in and out.
            row = row.child(crate::motion::tween_on(
                SharedString::from(format!("pack-card-{}", item.id)),
                chosen,
                move |t| {
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .rounded(px(16.0))
                        .relative()
                        .shadow(card_shadow)
                        .when(t > 0.001 && !matte, |el| {
                            el.border_1().border_color(mix(rim.opacity(0.0), rim, t))
                        })
                        // Matte look: the chosen pack sits on a quiet fill instead of an outline.
                        .when(t > 0.001 && matte, |el| {
                            el.rounded(px(lerp(16.0, 10.0, t)))
                                .bg(mix(fill.opacity(0.0), fill, t))
                        })
                        .p(px(11.0))
                        .flex()
                        .flex_col()
                        .child(card_backdrop)
                        .child(body)
                },
            ));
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
                    .child("Curated community packs (zero accounts, signed GitHub tags)"),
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

// ============================================================================
// 1. Agents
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
    let apps = ["Auto", "Claude Code", "Codex", "Antigravity"];
    let app_items: Vec<Stateful<Div>> = apps
        .iter()
        .map(|&app| {
            let active = state.settings.selected_agent_app.eq_ignore_ascii_case(app);
            let on_pick = on_event.clone();
            let val = app.to_string();
            segment_item(
                ElementId::Name(SharedString::from(format!("settings-agent-{app}"))),
                app,
                active,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_pick(SettingsEvent::SelectAgentApp(val.clone()), window, cx);
            })
        })
        .collect();
    let app_row = segmented_control(app_items, theme);

    let helper_items: Vec<Stateful<Div>> = (1u8..=4)
        .map(|n| {
            let active = state.settings.max_helper_agents == n;
            let on_set = on_event.clone();
            segment_item(
                ElementId::Name(SharedString::from(format!("settings-helper-{n}"))),
                format!("{n}"),
                active,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetMaxHelperAgents(n), window, cx);
            })
        })
        .collect();
    let helper_row = segmented_control(helper_items, theme);

    let on_connect = on_event.clone();
    let on_read = on_event.clone();
    let on_channels = on_event.clone();
    let on_web = on_event.clone();
    let on_mcp = on_event.clone();
    let on_signin = on_event.clone();
    let on_recheck = on_event;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Agents", theme, fonts))
        .child(render_connections(state, theme, fonts, on_connect))
        .child(
            card_panel(theme, false)
                .child(setting_row(
                    "Default agent app",
                    Some("Used when you start a new video from kino.".into()),
                    app_row,
                    theme,
                ))
                .child(setting_row(
                    "Let that agent read files and the web",
                    Some("Allow read-only file lookup and web search alongside kino tools.".into()),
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
                    "Helper agent limit",
                    Some("Maximum parallel helper agents per project.".into()),
                    helper_row,
                    theme,
                ))
                .child(setting_row(
                    "Connect an external agent (MCP)",
                    Some(
                        "Copy the local stdio MCP server config or open Terminal to sign in."
                            .into(),
                    ),
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(
                            action_pill_button(
                                "settings-copy-mcp",
                                "Copy MCP config",
                                false,
                                theme,
                            )
                            .on_click(move |_, window, cx| {
                                on_mcp(SettingsEvent::CopyMcpConfig, window, cx);
                            }),
                        )
                        .child(
                            action_pill_button(
                                "settings-signin-claude",
                                "Open Terminal sign-in",
                                false,
                                theme,
                            )
                            .on_click(move |_, window, cx| {
                                on_signin(
                                    SettingsEvent::OpenTerminalSignIn("claude".to_string()),
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .child(
                            action_pill_button("settings-recheck-agents", "Recheck", false, theme)
                                .on_click(move |_, window, cx| {
                                    on_recheck(SettingsEvent::RecheckReadiness, window, cx);
                                }),
                        ),
                    theme,
                ))
                .child(setting_row(
                    "Push messages right away (Claude dev channels)",
                    Some(
                        "Deliver live dashboard notes straight to an attached Claude session."
                            .into(),
                    ),
                    sapphire_switch(
                        "settings-channels",
                        state.settings.channels_enabled,
                        reduce_motion,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_channels(SettingsEvent::ToggleChannels, window, cx);
                    }),
                    theme,
                ))
                .child(setting_row(
                    "Web search for media",
                    Some(
                        "Allow agents to search Openverse and royalty-free sound libraries.".into(),
                    ),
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

/// Each agent and the `kino` command: up to date, or the one button that makes it so.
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

    let mut card = card_panel(theme, false);
    let Some(links) = &state.connections else {
        return card.child(setting_row(
            "Agents on this Mac",
            None,
            chip("Checking", ChipTone::Neutral),
            theme,
        ));
    };
    for (client, link) in &links.agents {
        let client = *client;
        let id = format!("connect-{}", client.program());
        let (note, control) = match link {
            AgentLink::UpToDate => (None, chip("Up to date", ChipTone::Ok)),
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
                None,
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

    let install = |label| {
        button(
            "connect-command".to_string(),
            label,
            true,
            SettingsEvent::InstallCommand,
        )
    };
    let (note, control) = match &links.command {
        CommandLink::UpToDate(path) => {
            (path.display().to_string(), chip("Up to date", ChipTone::Ok))
        }
        CommandLink::NotInstalled => (
            "Use kino by typing \"kino\" in Terminal.".to_string(),
            install("Install"),
        ),
        CommandLink::NeedsUpdate(_) => {
            ("Runs another copy of kino.".to_string(), install("Update"))
        }
        CommandLink::Taken(path) => (
            format!("Another program is at {}.", path.display()),
            chip("Name taken", ChipTone::Neutral),
        ),
    };
    card.child(setting_row(
        "Terminal command",
        Some(note.into()),
        control,
        theme,
    ))
}

// ============================================================================
// 2. Stops (4 toggles + per-stop skip-under-N-seconds steppers)
// ============================================================================

fn render_stops_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let reduce_motion = state.settings.reduce_motion;
    let items: [(&str, &str, &str, bool, u32, SettingsEvent); 4] = [
        (
            "board",
            "Storyboard",
            "Pause after shot breakdown and visual direction.",
            state.settings.stop_on_storyboard,
            state.settings.skip_board_under,
            SettingsEvent::ToggleStopStoryboard,
        ),
        (
            "rough",
            "Rough cut",
            "Pause after first assembled sequence.",
            state.settings.stop_on_rough_cut,
            state.settings.skip_rough_under,
            SettingsEvent::ToggleStopRoughCut,
        ),
        (
            "color",
            "Color and type",
            "Pause after typography and look treatment.",
            state.settings.stop_on_color,
            state.settings.skip_color_under,
            SettingsEvent::ToggleStopColor,
        ),
        (
            "sound",
            "Sound mix",
            "Pause after music, SFX, and loudness balance.",
            state.settings.stop_on_sound,
            state.settings.skip_sound_under,
            SettingsEvent::ToggleStopSound,
        ),
    ];

    let mut card = card_panel(theme, false);
    for (key, title, desc, enabled, skip_secs, toggle_ev) in items {
        let on_t = on_event.clone();
        let on_dec = on_event.clone();
        let on_inc = on_event.clone();
        let k1 = key.to_string();
        let k2 = key.to_string();

        let controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.fg1)
                            .child("Skip under"),
                    )
                    .child(
                        action_pill_button(format!("skip-dec-{key}"), "-", false, theme)
                            .px(px(10.0))
                            .on_click(move |_, window, cx| {
                                on_dec(
                                    SettingsEvent::StepSkipUnder {
                                        stop: k1.clone(),
                                        delta: -5,
                                    },
                                    window,
                                    cx,
                                );
                            }),
                    )
                    .child(
                        div()
                            .w(px(36.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(fonts.display.clone())
                            .text_size(px(12.0))
                            .text_color(theme.fg0)
                            .child(format!("{skip_secs}s")),
                    )
                    .child(
                        action_pill_button(format!("skip-inc-{key}"), "+", false, theme)
                            .px(px(10.0))
                            .on_click(move |_, window, cx| {
                                on_inc(
                                    SettingsEvent::StepSkipUnder {
                                        stop: k2.clone(),
                                        delta: 5,
                                    },
                                    window,
                                    cx,
                                );
                            }),
                    ),
            )
            .child(
                sapphire_switch(format!("stop-sw-{key}"), enabled, reduce_motion, theme).on_click(
                    move |_, window, cx| {
                        on_t(toggle_ev.clone(), window, cx);
                    },
                ),
            );

        card = card.child(setting_row(title, Some(desc.into()), controls, theme));
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Stops", theme, fonts))
        .child(card)
}

// ============================================================================
// 3. Approvals (all 7 policies + 2 numeric thresholds)
// ============================================================================

fn render_approvals_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let rows: [(&str, &str, &str, &str); 7] = [
        (
            "final-render",
            "Final render",
            "Ask before exporting a long high-quality video.",
            state.settings.approval_final_render.as_str(),
        ),
        (
            "large-import",
            "Large import",
            "Ask before importing large media files into the workspace.",
            state.settings.approval_large_import.as_str(),
        ),
        (
            "delete-scene",
            "Delete scene",
            "Ask before an agent deletes a scene.",
            state.settings.approval_delete_scene.as_str(),
        ),
        (
            "delete-project",
            "Delete project",
            "Ask before moving a project to Trash.",
            state.settings.approval_delete_project.as_str(),
        ),
        (
            "overwrite-export",
            "Overwrite export",
            "Ask before overwriting an existing rendered file.",
            state.settings.approval_overwrite_export.as_str(),
        ),
        (
            "share-link",
            "Share link",
            "Ask before an agent creates a public capability link.",
            state.settings.approval_share_link.as_str(),
        ),
        (
            "crew-budget",
            "Crew budget",
            "Ask before spawning extra helper agents beyond limit.",
            state.settings.approval_crew_budget.as_str(),
        ),
    ];

    let mut card = card_panel(theme, false);
    for (key, title, desc, current) in rows {
        let choices: Vec<Stateful<Div>> = [("ask", "Ask"), ("allow", "Allow"), ("deny", "Deny")]
            .into_iter()
            .map(|(pol, label)| {
                let active = current.eq_ignore_ascii_case(pol);
                let on_set = on_event.clone();
                let k = key.to_string();
                let p = pol.to_string();
                segment_item(
                    ElementId::Name(SharedString::from(format!("appr-{key}-{pol}"))),
                    label,
                    active,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_set(
                        SettingsEvent::SetApprovalPolicy {
                            key: k.clone(),
                            policy: p.clone(),
                        },
                        window,
                        cx,
                    );
                })
            })
            .collect();
        card = card.child(setting_row(
            title,
            Some(desc.into()),
            segmented_control(choices, theme),
            theme,
        ));
    }

    let on_f_dec = on_event.clone();
    let on_f_inc = on_event.clone();
    let on_mb_dec = on_event.clone();
    let on_mb_inc = on_event;

    card = card
        .child(setting_row(
            "Final render threshold",
            Some("Require approval when final render exceeds this many frames.".into()),
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    action_pill_button("appr-frames-dec", "-100", false, theme).on_click(
                        move |_, window, cx| {
                            on_f_dec(SettingsEvent::StepFinalRenderFrames(-100), window, cx);
                        },
                    ),
                )
                .child(
                    div()
                        .w(px(86.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(fonts.display.clone())
                        .text_size(px(12.5))
                        .text_color(theme.fg0)
                        .child(format!(
                            "{} frames",
                            state.settings.limit_final_render_frames
                        )),
                )
                .child(
                    action_pill_button("appr-frames-inc", "+100", false, theme).on_click(
                        move |_, window, cx| {
                            on_f_inc(SettingsEvent::StepFinalRenderFrames(100), window, cx);
                        },
                    ),
                ),
            theme,
        ))
        .child(setting_row(
            "Large import threshold",
            Some("Require approval when importing media larger than this size.".into()),
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    action_pill_button("appr-mb-dec", "-50", false, theme).on_click(
                        move |_, window, cx| {
                            on_mb_dec(SettingsEvent::StepImportMegabytes(-50), window, cx);
                        },
                    ),
                )
                .child(
                    div()
                        .w(px(86.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(fonts.display.clone())
                        .text_size(px(12.5))
                        .text_color(theme.fg0)
                        .child(format!("{} MB", state.settings.limit_import_mb)),
                )
                .child(
                    action_pill_button("appr-mb-inc", "+50", false, theme).on_click(
                        move |_, window, cx| {
                            on_mb_inc(SettingsEvent::StepImportMegabytes(50), window, cx);
                        },
                    ),
                ),
            theme,
        ));

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Approvals", theme, fonts))
        .child(card)
}

// ============================================================================
// 4. Export
// ============================================================================

fn render_export_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let fmt_items: Vec<Stateful<Div>> = [
        ("mp4", "MP4"),
        ("webm", "WebM"),
        ("mov", "MOV"),
        ("gif", "GIF"),
    ]
    .into_iter()
    .map(|(val, lbl)| {
        let on_set = on_event.clone();
        let v = val.to_string();
        segment_item(
            ElementId::Name(SharedString::from(format!("exp-fmt-{val}"))),
            lbl,
            state.settings.export_format.eq_ignore_ascii_case(val),
            theme,
        )
        .on_click(move |_, window, cx| {
            on_set(SettingsEvent::SetExportFormat(v.clone()), window, cx);
        })
    })
    .collect();

    let asp_items: Vec<Stateful<Div>> = ["16:9", "9:16", "1:1", "4:5"]
        .into_iter()
        .map(|asp| {
            let on_set = on_event.clone();
            let v = asp.to_string();
            segment_item(
                ElementId::Name(SharedString::from(format!("exp-asp-{asp}"))),
                asp,
                state.settings.export_aspect == asp,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetExportAspect(v.clone()), window, cx);
            })
        })
        .collect();

    let res_items: Vec<Stateful<Div>> = ["720p", "1080p", "4K"]
        .into_iter()
        .map(|res| {
            let on_set = on_event.clone();
            let v = res.to_string();
            segment_item(
                ElementId::Name(SharedString::from(format!("exp-res-{res}"))),
                res,
                state.settings.export_resolution.eq_ignore_ascii_case(res),
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetExportResolution(v.clone()), window, cx);
            })
        })
        .collect();

    let fps_items: Vec<Stateful<Div>> = [24u32, 25, 30, 50, 60]
        .into_iter()
        .map(|fps| {
            let on_set = on_event.clone();
            segment_item(
                ElementId::Name(SharedString::from(format!("exp-fps-{fps}"))),
                format!("{fps}"),
                state.settings.export_fps == fps,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetExportFps(fps), window, cx);
            })
        })
        .collect();

    let qual_items: Vec<Stateful<Div>> = [
        ("small", "Smaller"),
        ("standard", "Standard"),
        ("high", "High"),
    ]
    .into_iter()
    .map(|(val, lbl)| {
        let on_set = on_event.clone();
        let v = val.to_string();
        let active = state.settings.export_quality.eq_ignore_ascii_case(val)
            || (val == "small"
                && state
                    .settings
                    .export_quality
                    .eq_ignore_ascii_case("smaller"));
        segment_item(
            ElementId::Name(SharedString::from(format!("exp-q-{val}"))),
            lbl,
            active,
            theme,
        )
        .on_click(move |_, window, cx| {
            on_set(SettingsEvent::SetExportQuality(v.clone()), window, cx);
        })
    })
    .collect();

    let enc_items: Vec<Stateful<Div>> = [
        ("auto", "Auto"),
        ("videotoolbox", "Apple hardware"),
        ("software", "Software (CPU)"),
    ]
    .into_iter()
    .map(|(val, lbl)| {
        let on_set = on_event.clone();
        let v = val.to_string();
        let active = state.settings.export_encoder.eq_ignore_ascii_case(val)
            || state.settings.export_encoder.eq_ignore_ascii_case(lbl)
            || (val == "videotoolbox"
                && state.settings.export_encoder.eq_ignore_ascii_case("apple"));
        segment_item(
            ElementId::Name(SharedString::from(format!("exp-enc-{val}"))),
            lbl,
            active,
            theme,
        )
        .on_click(move |_, window, cx| {
            on_set(SettingsEvent::SetExportEncoder(v.clone()), window, cx);
        })
    })
    .collect();

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Export", theme, fonts))
        .child(
            card_panel(theme, false)
                .child(setting_row(
                    "Format",
                    None,
                    segmented_control(fmt_items, theme),
                    theme,
                ))
                .child(setting_row(
                    "Aspect ratio",
                    None,
                    segmented_control(asp_items, theme),
                    theme,
                ))
                .child(setting_row(
                    "Resolution",
                    None,
                    segmented_control(res_items, theme),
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
                    segmented_control(qual_items, theme),
                    theme,
                ))
                .child(setting_row(
                    "Video encoder",
                    Some("Hardware VideoToolbox is fastest on Apple Silicon.".into()),
                    segmented_control(enc_items, theme),
                    theme,
                )),
        )
}

// ============================================================================
// 5. Render (Local tools readiness, GPU, parallel frames, memory, draft size)
// ============================================================================

fn render_render_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_recheck = on_event.clone();
    let on_brew = on_event.clone();
    let on_sys = on_event.clone();

    let tools_row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(badge_chip(
            if state.settings.ffmpeg_ok {
                "FFmpeg ready"
            } else {
                "FFmpeg missing"
            },
            if state.settings.ffmpeg_ok {
                ChipTone::Ok
            } else {
                ChipTone::Error
            },
            theme,
            fonts,
        ))
        .child(badge_chip(
            if state.settings.ffprobe_ok {
                "FFprobe ready"
            } else {
                "FFprobe missing"
            },
            if state.settings.ffprobe_ok {
                ChipTone::Ok
            } else {
                ChipTone::Error
            },
            theme,
            fonts,
        ))
        .child(badge_chip(
            if state.settings.gifski_ok {
                "Gifski ready"
            } else {
                "Gifski missing"
            },
            if state.settings.gifski_ok {
                ChipTone::Ok
            } else {
                ChipTone::Error
            },
            theme,
            fonts,
        ))
        .child(
            action_pill_button("render-copy-brew", "Copy brew install", false, theme).on_click(
                move |_, window, cx| {
                    on_brew(SettingsEvent::CopyBrewInstallCommand, window, cx);
                },
            ),
        )
        .child(
            action_pill_button("render-recheck", "Recheck", false, theme).on_click(
                move |_, window, cx| {
                    on_recheck(SettingsEvent::RecheckReadiness, window, cx);
                },
            ),
        );

    let gpu_items: Vec<Stateful<Div>> = [("auto", "Auto (Metal GPU)"), ("processor", "CPU only")]
        .into_iter()
        .map(|(val, lbl)| {
            let on_set = on_event.clone();
            let v = val.to_string();
            segment_item(
                ElementId::Name(SharedString::from(format!("render-gpu-{val}"))),
                lbl,
                state.settings.render_gpu.eq_ignore_ascii_case(val),
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetRenderGpu(v.clone()), window, cx);
            })
        })
        .collect();

    let par_items: Vec<Stateful<Div>> = [0u8, 1, 2, 4, 6, 8]
        .into_iter()
        .map(|n| {
            let on_set = on_event.clone();
            let lbl = if n == 0 {
                "Auto".to_string()
            } else {
                format!("{n}")
            };
            segment_item(
                ElementId::Name(SharedString::from(format!("render-par-{n}"))),
                lbl,
                state.settings.render_frames_at_once == n,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetRenderFramesAtOnce(n), window, cx);
            })
        })
        .collect();

    let draft_items: Vec<Stateful<Div>> = [480u16, 640, 960]
        .into_iter()
        .map(|sz| {
            let on_set = on_event.clone();
            segment_item(
                ElementId::Name(SharedString::from(format!("render-draft-{sz}"))),
                format!("{sz}px"),
                state.settings.render_draft_size == sz,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetRenderDraftSize(sz), window, cx);
            })
        })
        .collect();

    let on_mem_dec = on_event.clone();
    let on_mem_inc = on_event;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Render", theme, fonts))
        .child(
            card_panel(theme, false)
                .child(setting_row(
                    "Local tools",
                    Some("Used for encoding, probing media, and GIF exports.".into()),
                    tools_row,
                    theme,
                ))
                .child(setting_row(
                    "Screen Recording permission",
                    Some("Required on macOS for capturing screen recordings.".into()),
                    action_pill_button(
                        "render-sys-screenrec",
                        "Open System Settings",
                        false,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_sys(SettingsEvent::OpenSystemScreenRecording, window, cx);
                    }),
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
                    segmented_control(par_items, theme),
                    theme,
                ))
                .child(setting_row(
                    "Memory to leave free",
                    Some("Keep headroom for macOS and other apps during heavy exports.".into()),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            action_pill_button("render-mem-dec", "-5%", false, theme).on_click(
                                move |_, window, cx| {
                                    on_mem_dec(SettingsEvent::StepRenderFreeMemPct(-5), window, cx);
                                },
                            ),
                        )
                        .child(
                            div()
                                .w(px(40.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(fonts.display.clone())
                                .text_size(px(12.5))
                                .text_color(theme.fg0)
                                .child(format!("{}%", state.settings.render_free_mem_pct)),
                        )
                        .child(
                            action_pill_button("render-mem-inc", "+5%", false, theme).on_click(
                                move |_, window, cx| {
                                    on_mem_inc(SettingsEvent::StepRenderFreeMemPct(5), window, cx);
                                },
                            ),
                        ),
                    theme,
                ))
                .child(setting_row(
                    "Draft preview size",
                    Some("Live preview width while editing; press o for full quality.".into()),
                    segmented_control(draft_items, theme),
                    theme,
                )),
        )
}

// ============================================================================
// 6. Notify
// ============================================================================

fn render_notify_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let reduce_motion = state.settings.reduce_motion;
    let on_perm = on_event.clone();
    let on_quiet = on_event;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Notify", theme, fonts))
        .child(
            card_panel(theme, false)
                .child(setting_row(
                    "System notifications",
                    Some("Show macOS notifications when an agent needs you or a render fails.".into()),
                    match state.settings.notify_permission {
                    crate::state::NotifyState::Allowed => {
                        badge_chip("Allowed", ChipTone::Ok, theme, fonts).into_any_element()
                    }
                    crate::state::NotifyState::Unavailable => {
                        badge_chip("Needs kino.app", ChipTone::Neutral, theme, fonts).into_any_element()
                    }
                    crate::state::NotifyState::Ask => {
                        let on_ask = on_perm.clone();
                        action_pill_button("notify-allow", "Allow", false, theme)
                            .on_click(move |_, window, cx| {
                                on_ask(SettingsEvent::RequestNotifyPermission, window, cx);
                            })
                            .into_any_element()
                    }
                    crate::state::NotifyState::Denied => {
                        action_pill_button("notify-allow", "Notification Settings", false, theme)
                            .on_click(move |_, window, cx| {
                                on_perm(
                                    SettingsEvent::OpenExternalInstall(
                                        "x-apple.systempreferences:com.apple.Notifications-Settings.extension"
                                            .to_string(),
                                    ),
                                    window,
                                    cx,
                                );
                            })
                            .into_any_element()
                    }
                    },
                    theme,
                ))
                .child(setting_row(
                    "Tell me when an agent goes quiet",
                    Some("Notify after 30 seconds if an agent finishes while kino is in the background.".into()),
                    sapphire_switch(
                        "notify-quiet",
                        state.settings.notify_quiet,
                        reduce_motion,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_quiet(SettingsEvent::ToggleNotifyQuiet, window, cx);
                    }),
                    theme,
                )),
        )
}

// ============================================================================
// 7. Storage (3 separate bounded caches + data folder Copy & Reveal)
// ============================================================================

fn render_storage_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let reduce_motion = state.settings.reduce_motion;
    let on_reveal = on_event.clone();
    let on_copy = on_event.clone();
    let on_clear_render = on_event.clone();
    let on_clear_frame = on_event.clone();
    let on_toggle_prev = on_event.clone();
    let on_r_dec = on_event.clone();
    let on_r_inc = on_event.clone();
    let on_p_dec = on_event.clone();
    let on_p_inc = on_event.clone();
    let on_f_dec = on_event.clone();
    let on_f_inc = on_event;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Storage", theme, fonts))
        .child(
            card_panel(theme, false)
                .child(setting_row(
                    "Data folder",
                    Some(state.settings.storage_path.clone().into()),
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.0))
                        .child(copy_path_button(theme).on_click(move |_, window, cx| {
                            note_path_copied(window, cx);
                            on_copy(SettingsEvent::CopyStoragePath, window, cx);
                        }))
                        .child(
                            action_pill_button("storage-reveal", "Reveal in Finder", false, theme)
                                .on_click(move |_, window, cx| {
                                    on_reveal(SettingsEvent::OpenStorageFolder, window, cx);
                                }),
                        ),
                    theme,
                ))
                .child(setting_row(
                    "Render cache",
                    Some(
                        format!(
                            "{} used of {} MB limit",
                            format_bytes(state.settings.render_cache_used_bytes),
                            state.settings.render_cache_mb
                        )
                        .into(),
                    ),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            action_pill_button("cache-r-dec", "-", false, theme)
                                .px(px(10.0))
                                .on_click(move |_, window, cx| {
                                    on_r_dec(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "renders".into(),
                                            delta: -256,
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                        )
                        .child(
                            action_pill_button("cache-r-inc", "+", false, theme)
                                .px(px(10.0))
                                .on_click(move |_, window, cx| {
                                    on_r_inc(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "renders".into(),
                                            delta: 256,
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                        )
                        .child(
                            action_pill_button("cache-r-clear", "Clear", false, theme).on_click(
                                move |_, window, cx| {
                                    on_clear_render(
                                        SettingsEvent::ClearCache("renders".into()),
                                        window,
                                        cx,
                                    );
                                },
                            ),
                        ),
                    theme,
                ))
                .child(setting_row(
                    "Preview cache",
                    Some(
                        format!(
                            "{} used of {} MB limit",
                            format_bytes(state.settings.preview_cache_used_bytes),
                            state.settings.preview_cache_mb
                        )
                        .into(),
                    ),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            action_pill_button("cache-p-dec", "-", false, theme)
                                .px(px(10.0))
                                .on_click(move |_, window, cx| {
                                    on_p_dec(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "preview".into(),
                                            delta: -256,
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                        )
                        .child(
                            action_pill_button("cache-p-inc", "+", false, theme)
                                .px(px(10.0))
                                .on_click(move |_, window, cx| {
                                    on_p_inc(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "preview".into(),
                                            delta: 256,
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                        )
                        .child(
                            sapphire_switch(
                                "cache-p-toggle",
                                state.settings.preview_cache_enabled,
                                reduce_motion,
                                theme,
                            )
                            .on_click(move |_, window, cx| {
                                on_toggle_prev(SettingsEvent::TogglePreviewCache, window, cx);
                            }),
                        ),
                    theme,
                ))
                .child(setting_row(
                    "Frame cache",
                    Some(
                        format!(
                            "{} used of {} MB limit",
                            format_bytes(state.settings.frame_cache_used_bytes),
                            state.settings.frame_cache_mb
                        )
                        .into(),
                    ),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            action_pill_button("cache-f-dec", "-", false, theme)
                                .px(px(10.0))
                                .on_click(move |_, window, cx| {
                                    on_f_dec(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "frames".into(),
                                            delta: -128,
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                        )
                        .child(
                            action_pill_button("cache-f-inc", "+", false, theme)
                                .px(px(10.0))
                                .on_click(move |_, window, cx| {
                                    on_f_inc(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "frames".into(),
                                            delta: 128,
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                        )
                        .child(
                            action_pill_button("cache-f-clear", "Clear", false, theme).on_click(
                                move |_, window, cx| {
                                    on_clear_frame(
                                        SettingsEvent::ClearCache("frames".into()),
                                        window,
                                        cx,
                                    );
                                },
                            ),
                        ),
                    theme,
                )),
        )
}

// ============================================================================
// 8. Screens
// ============================================================================

fn render_screens_section<F>(theme: &KinoTheme, fonts: &BundledFonts, on_event: F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_ref = on_event.clone();
    let on_proj = on_event.clone();
    let on_agents = on_event;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Screens", theme, fonts))
        .child(
            card_panel(theme, false)
                .child(setting_row(
                    "References",
                    Some("Browse saved reference clips, soundtracks, and sound effects.".into()),
                    action_pill_button("screens-open-refs", "Open References", false, theme)
                        .on_click(move |_, window, cx| {
                            on_ref(SettingsEvent::OpenReferences, window, cx);
                        }),
                    theme,
                ))
                .child(setting_row(
                    "Projects",
                    Some("Switch, search, duplicate, or restore projects.".into()),
                    action_pill_button("screens-open-proj", "Open Projects", false, theme)
                        .on_click(move |_, window, cx| {
                            on_proj(SettingsEvent::OpenProjects, window, cx);
                        }),
                    theme,
                ))
                .child(setting_row(
                    "Agents",
                    Some("Inspect live agent turns, tool calls, and crew activity.".into()),
                    action_pill_button("screens-open-agents", "Open Agents", false, theme)
                        .on_click(move |_, window, cx| {
                            on_agents(SettingsEvent::OpenAgentsActivity, window, cx);
                        }),
                    theme,
                )),
        )
}

// ============================================================================
// 9. Updates
// ============================================================================

fn render_updates_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    use kino_platform::UpdateStatus;

    let reduce_motion = state.settings.reduce_motion;
    let on_auto = on_event.clone();
    let on_action = on_event.clone();
    let on_release = on_event;
    let settings = &state.settings;
    let version = settings.update_ready_version.clone().unwrap_or_default();
    let problem = settings.update_error.clone();

    // One line that says where the update is, and the one button that moves it on.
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

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Updates", theme, fonts))
        .child(
            card_panel(theme, false)
                .child(setting_row(
                    "Check automatically",
                    Some(
                        "Look for signed updates when kino opens (never restarts without asking)."
                            .into(),
                    ),
                    sapphire_switch(
                        "updates-auto",
                        state.settings.auto_check_updates,
                        reduce_motion,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_auto(SettingsEvent::ToggleAutoCheckUpdates, window, cx);
                    }),
                    theme,
                ))
                .child(setting_row(
                    "App updates",
                    Some(status_desc.into()),
                    actions,
                    theme,
                )),
        )
}
