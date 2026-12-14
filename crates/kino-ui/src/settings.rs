//! Full 10-section `Settings` screen matching Electron's Settings + Godspeed-inspired
//! `Appearance` pane (two-column Live Preview, Stage Background controls, 5 Dock Layout
//! schematics, Stage Packs installer/browser, Approvals, Render, Notify, Storage, Screens, Updates).

use gpui::{
    App, Div, ElementId, FontWeight, ObjectFit, SharedString, Stateful, Window, div, hsla, img,
    prelude::*, px,
};
use kino_schema::CURATED_STAGE_PACKS;

use crate::components::{
    ChipTone, badge_chip, card_panel, compact_button, setting_row,
};
use crate::new_video::load_stage_theme_assets_by_id;
use crate::state::{
    AppScreen, AppState, DockLayout, GoStudioLibrary, STAGE_THEMES, SettingsSection,
    StageBackgroundMode, StageMotionMode, ToggleShortcuts, ToggleTheme,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemePreference, hex, hexa};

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
    SelectDockLayout(DockLayout),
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
    SetMaxHelperAgents(u8),
    // Stops
    ToggleStopStoryboard,
    ToggleStopRoughCut,
    ToggleStopColor,
    ToggleStopSound,
    StepSkipUnder { stop: String, delta: i32 },
    // Approvals
    SetApprovalPolicy { key: String, policy: String },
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
    StepCacheLimitMb { kind: String, delta: i32 },
    // Screens
    OpenStudio,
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
    render_settings_with(state, theme, fonts, window_w, false, |event, window, cx| match event {
        SettingsEvent::SetThemePreference(_) => {
            window.dispatch_action(Box::new(ToggleTheme), cx);
        }
        SettingsEvent::OpenStudio => {
            window.dispatch_action(Box::new(GoStudioLibrary), cx);
        }
        SettingsEvent::OpenShortcuts => {
            window.dispatch_action(Box::new(ToggleShortcuts), cx);
        }
        _ => {}
    })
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
        .child(
            div()
                .w_full()
                .max_w(px(content_max_w))
                .px(px(gutter))
                .pt(px(Geometry::SETTINGS_TOP_PAD))
                .pb(px(40.0))
                .flex()
                .flex_col()
                .gap(px(20.0))
                .child(section_body),
        );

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
            .child(render_left_nav(active_section, theme, on_event))
            .child(scroll_pane)
    }
}

fn render_left_nav<F>(
    active: SettingsSection,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut nav = div()
        .w(px(Geometry::SETTINGS_NAV_W))
        .h_full()
        .flex_shrink_0()
        .bg(theme.bg0)
        .border_r_1()
        .border_color(theme.line_soft)
        .px(px(14.0))
        .py(px(22.0))
        .flex()
        .flex_col()
        .justify_between();

    let mut items = div().flex().flex_col().gap(px(2.0));
    for section in SettingsSection::ALL {
        let is_active = section == active;
        let on_pick = on_event.clone();
        let bg = if is_active {
            theme.bg1
        } else {
            hsla(0.0, 0.0, 0.0, 0.0)
        };
        let fg = if is_active { theme.fg0 } else { theme.fg1 };
        let hover_bg = theme.bg1;

        items = items.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "settings-nav-{}",
                    section.label().to_lowercase().replace(' ', "-")
                ))))
                .h(px(34.0))
                .px(px(12.0))
                .rounded(px(8.0))
                .bg(bg)
                .flex()
                .items_center()
                .text_size(px(Geometry::TEXT_BODY))
                .font_weight(if is_active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, window, cx| {
                    on_pick(SettingsEvent::SelectSection(section), window, cx);
                })
                .child(section.label()),
        );
    }

    let on_shortcuts = on_event;
    let footer = div()
        .pt(px(14.0))
        .child(
            compact_button("settings-footer-shortcuts", "Shortcuts ?", false, theme)
                .rounded(px(8.0))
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
        .border_b_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0));

    for section in SettingsSection::ALL {
        let is_active = section == active;
        let on_pick = on_event.clone();
        row = row.child(
            pill_choice_button(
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
        .text_size(px(22.0))
        .font_weight(FontWeight::BOLD)
        .text_color(theme.fg0)
        .child(title.to_string())
}

/// Rounded optical sapphire switch (zero yellow, zero flat white).
fn sapphire_switch(
    id: impl Into<ElementId>,
    checked: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let track_bg = if checked {
        hex(0x4b83c3)
    } else if theme.mode.is_dark() {
        hex(0x282d36)
    } else {
        hex(0xc9c6be)
    };
    let knob_bg = hex(0xf6f8fb);

    let mut track = div()
        .id(id)
        .w(px(40.0))
        .h(px(22.0))
        .p(px(2.0))
        .rounded(px(999.0))
        .bg(track_bg)
        .flex()
        .flex_row()
        .items_center()
        .cursor_pointer();
    if checked {
        track = track.justify_end();
    } else {
        track = track.justify_start();
    }
    track.child(
        div()
            .w(px(18.0))
            .h(px(18.0))
            .rounded(px(999.0))
            .bg(knob_bg),
    )
}

/// Clean rounded option pill (never flat white, never yellow).
fn pill_choice_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let (bg, border, fg) = if active {
        (
            theme.dock_pill_active,
            hexa(0x7aa4d678),
            theme.fg0,
        )
    } else {
        (
            theme.bg1,
            theme.line_soft,
            theme.fg_mid,
        )
    };
    let hover_bg = if active { theme.dock_pill_active } else { theme.bg2 };

    div()
        .id(id)
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(9.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_color(fg)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .whitespace_nowrap()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(label.into())
}

fn apr_card(theme: &KinoTheme) -> Div {
    div()
        .w_full()
        .rounded(px(14.0))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line_soft)
        .p(px(18.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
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

    // 1. Theme card (Dark | Light | System + lock note)
    let mut theme_seg = div()
        .w_full()
        .p(px(3.0))
        .rounded(px(10.0))
        .bg(theme.bg0)
        .flex()
        .flex_row()
        .gap(px(4.0));
    for pref in [
        ThemePreference::Dark,
        ThemePreference::Light,
        ThemePreference::System,
    ] {
        let active = state.settings.theme_preference == pref;
        let on_pick = on_event.clone();
        theme_seg = theme_seg.child(
            pill_choice_button(
                format!("apr-theme-{}", pref.label().to_lowercase()),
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

    let theme_card = apr_card(theme)
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child("Theme"),
        )
        .child(theme_seg)
        .child(
            div()
                .text_size(px(12.5))
                .text_color(theme.fg1)
                .child("Your theme stays locked even when stage styles rotate."),
        );

    // 2. Stage background card (Rotate/Pinned/Plain, interactive Dark layer slider, Motion, Easter eggs)
    let mut mode_seg = div()
        .w_full()
        .p(px(3.0))
        .rounded(px(10.0))
        .bg(theme.bg0)
        .flex()
        .flex_row()
        .gap(px(4.0));
    for (mode, label) in [
        (StageBackgroundMode::Rotate, "Rotate on return"),
        (StageBackgroundMode::Pinned, "Pinned"),
        (StageBackgroundMode::Plain, "Plain"),
    ] {
        let active = state.settings.stage_mode == mode;
        let on_pick = on_event.clone();
        mode_seg = mode_seg.child(
            pill_choice_button(
                format!("apr-mode-{label}"),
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

    // Continuous clickable Dark layer slider (15 stops across 0..=70% + exact readout)
    let scrim_pct = state.settings.scrim_pct.min(70);
    let mut slider_stops = div()
        .w_full()
        .h(px(22.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0));
    for step in (0u8..=70).step_by(5) {
        let filled = step <= scrim_pct;
        let is_thumb = (scrim_pct as i16 - step as i16).abs() <= 2;
        let on_set = on_event.clone();
        slider_stops = slider_stops.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "apr-scrim-{step}"
                ))))
                .flex_1()
                .h(px(22.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    on_set(SettingsEvent::SetScrimPct(step), window, cx);
                })
                .child(if is_thumb {
                    div()
                        .w(px(14.0))
                        .h(px(14.0))
                        .rounded(px(999.0))
                        .bg(hex(0xf6f8fb))
                        .border_1()
                        .border_color(hex(0x4b83c3))
                } else {
                    div()
                        .w_full()
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(if filled { hex(0x6d98d0) } else { theme.bg2 })
                }),
        );
    }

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
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(
                    pill_choice_button(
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
                )
                .child(
                    pill_choice_button(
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
                ),
        );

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
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .child("Easter eggs"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.fg1)
                        .child("Unlock rare late-night and hidden stage editions"),
                ),
        )
        .child(
            sapphire_switch("apr-easter-eggs", state.settings.easter_eggs, theme).on_click(
                move |_, window, cx| {
                    on_egg(SettingsEvent::ToggleEasterEggs, window, cx);
                },
            ),
        );

    let stage_bg_card = apr_card(theme)
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child("Stage background"),
        )
        .child(mode_seg)
        .child(
            div()
                .w_full()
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
                                .font_family(fonts.mono.clone())
                                .text_size(px(12.5))
                                .text_color(theme.fg_mid)
                                .child(format!("{scrim_pct}%")),
                        ),
                )
                .child(slider_stops),
        )
        .child(motion_row)
        .child(easter_row);

    // 3. Dock layout picker card (all 5 visual mini-schematics)
    let dock_card = render_dock_layout_card(
        state.settings.dock_layout,
        window_w,
        theme,
        on_event.clone(),
    );

    // 4. Right column: Live Preview card
    let preview_card = render_live_preview_card(state, theme, fonts, on_event.clone());

    let top_grid = if two_col {
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(18.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .child(theme_card)
                    .child(stage_bg_card)
                    .child(dock_card),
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
            .child(dock_card)
    };

    // 5. Stage packs manager card (Built-in + Installed + Install from folder + Browse packs)
    let packs_card = render_stage_packs_card(
        state,
        window_w,
        browse_packs_open,
        theme,
        fonts,
        on_event,
    );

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
    let is_plain = state.settings.stage_mode == StageBackgroundMode::Plain;
    let assets = load_stage_theme_assets_by_id(&state.settings.stage_theme_id);
    let badge_label = match state.settings.stage_mode {
        StageBackgroundMode::Plain => "Plain",
        StageBackgroundMode::Pinned => "Pinned",
        StageBackgroundMode::Rotate => "Rotating",
    };

    let mut stage_frame = div()
        .w_full()
        .h(px(196.0))
        .rounded(px(12.0))
        .relative()
        .overflow_hidden()
        .bg(if is_plain {
            theme.stage_plain_bg
        } else {
            hex(0x090b10)
        })
        .border_1()
        .border_color(theme.line_soft);

    if !is_plain
        && let Some(poster) = assets.poster.clone()
    {
        stage_frame = stage_frame.child(
            div()
                .absolute()
                .inset_0()
                .child(img(poster).size_full().object_fit(ObjectFit::Cover)),
        );
        if state.settings.scrim_pct > 0 {
            stage_frame = stage_frame.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(theme.scrim_color(state.settings.scrim_pct)),
            );
        }
    }

    // Mini topbar capsules inside live preview
    let mini_top = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(999.0))
                .bg(theme.tahoe_glass_bg)
                .border_1()
                .border_color(theme.tahoe_glass_border)
                .text_size(px(9.5))
                .text_color(theme.dock_ink)
                .child("kino  New video"),
        )
        .child(
            div()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(999.0))
                .bg(theme.tahoe_glass_bg)
                .border_1()
                .border_color(theme.tahoe_glass_border)
                .text_size(px(9.5))
                .text_color(theme.dock_ink)
                .child(if is_plain {
                    "Plain".to_string()
                } else {
                    assets.name.clone()
                }),
        );

    let mini_hero = if let Some(hero) = assets.hero.clone() {
        div()
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                img(hero)
                    .max_w(px(170.0))
                    .max_h(px(58.0))
                    .object_fit(ObjectFit::Contain),
            )
    } else {
        div()
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .font_family(fonts.display.clone())
            .text_size(px(16.0))
            .font_weight(FontWeight::BOLD)
            .text_color(if is_plain { theme.fg0 } else { hex(0xf2f4f8) })
            .child(assets.tagline.clone())
    };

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
            .child(render_dock_schematic(state.settings.dock_layout, true, theme)),
    );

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
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .bg(theme.dock_pill_active)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .child(badge_label),
                ),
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
                                .child(assets.name),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.fg1)
                                .child(format!(
                                    "{}   {}% dark layer",
                                    state.settings.dock_layout.label(),
                                    state.settings.scrim_pct
                                )),
                        ),
                )
                .child(
                    pill_choice_button("apr-preview-pin", "Pin", false, theme).on_click(
                        move |_, window, cx| {
                            on_pin(SettingsEvent::PinStageTheme(theme_id.clone()), window, cx);
                        },
                    ),
                ),
        )
}

fn render_dock_layout_card<F>(
    active: DockLayout,
    window_w: f32,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let cols = if window_w >= 1120.0 { 3 } else { 2 };
    let mut rows = div().w_full().flex().flex_col().gap(px(8.0));

    for chunk in DockLayout::ALL.chunks(cols) {
        let mut row = div().w_full().flex().flex_row().gap(px(8.0));
        for &layout in chunk {
            let is_active = layout == active;
            let on_pick = on_event.clone();
            let border = if is_active {
                hex(0x6d98d0)
            } else {
                theme.line_soft
            };
            let bg = if is_active { theme.bg2 } else { theme.bg1 };
            let hover_bg = theme.bg2;

            row = row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "settings-dock-{}",
                        layout.id()
                    ))))
                    .flex_1()
                    .min_w(px(0.0))
                    .p(px(10.0))
                    .rounded(px(12.0))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, window, cx| {
                        on_pick(SettingsEvent::SelectDockLayout(layout), window, cx);
                    })
                    .child(render_dock_schematic(layout, is_active, theme))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(theme.fg0)
                            .child(layout.label()),
                    ),
            );
        }
        rows = rows.child(row);
    }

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
                        .child("Dock layout"),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.fg1)
                        .child(active.label()),
                ),
        )
        .child(rows)
}

fn render_dock_schematic(layout: DockLayout, active: bool, theme: &KinoTheme) -> Div {
    let accent = if active { hex(0x6d98d0) } else { theme.fg2 };
    let bar = if theme.mode.is_dark() {
        hexa(0xffffff24)
    } else {
        hexa(0x14181f24)
    };

    let shell = div()
        .w_full()
        .h(px(48.0))
        .rounded(px(8.0))
        .bg(theme.bg0)
        .border_1()
        .border_color(theme.line_soft)
        .p(px(6.0))
        .flex()
        .flex_col()
        .justify_end()
        .items_center()
        .gap(px(4.0));

    match layout {
        DockLayout::TahoeGlass => shell
            .child(div().w(px(54.0)).h(px(4.0)).rounded(px(2.0)).bg(bar))
            .child(
                div()
                    .w(px(96.0))
                    .h(px(12.0))
                    .rounded(px(6.0))
                    .bg(bar)
                    .px(px(3.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(div().w(px(16.0)).h(px(7.0)).rounded(px(4.0)).bg(accent)),
            ),
        DockLayout::SplitIslands => shell
            .child(div().w(px(54.0)).h(px(4.0)).rounded(px(2.0)).bg(bar))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(4.0))
                    .child(div().w(px(56.0)).h(px(12.0)).rounded(px(6.0)).bg(bar))
                    .child(
                        div()
                            .w(px(38.0))
                            .h(px(12.0))
                            .rounded(px(6.0))
                            .bg(bar)
                            .px(px(3.0))
                            .flex()
                            .items_center()
                            .justify_end()
                            .child(div().w(px(14.0)).h(px(7.0)).rounded(px(4.0)).bg(accent)),
                    ),
            ),
        DockLayout::TwoTierConsole => shell
            .child(
                div()
                    .w(px(96.0))
                    .h(px(10.0))
                    .rounded(px(5.0))
                    .bg(bar)
                    .px(px(3.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(div().w(px(14.0)).h(px(6.0)).rounded(px(3.0)).bg(accent)),
            )
            .child(div().w(px(96.0)).h(px(9.0)).rounded(px(4.0)).bg(bar)),
        DockLayout::SculptedCradle => shell.child(
            div()
                .w(px(92.0))
                .h(px(22.0))
                .rounded(px(7.0))
                .bg(bar)
                .p(px(4.0))
                .flex()
                .flex_col()
                .justify_end()
                .items_end()
                .child(div().w(px(16.0)).h(px(7.0)).rounded(px(3.0)).bg(accent)),
        ),
        DockLayout::WhisperRail => div()
            .w_full()
            .h(px(48.0))
            .rounded(px(8.0))
            .bg(theme.bg0)
            .border_1()
            .border_color(theme.line_soft)
            .p(px(6.0))
            .flex()
            .flex_row()
            .items_end()
            .justify_between()
            .child(
                div()
                    .w(px(76.0))
                    .h(px(11.0))
                    .rounded(px(5.0))
                    .bg(bar)
                    .px(px(3.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(div().w(px(14.0)).h(px(6.0)).rounded(px(3.0)).bg(accent)),
            )
            .child(div().w(px(16.0)).h(px(30.0)).rounded(px(4.0)).bg(bar)),
    }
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
    // Build combined pack list: built-in core + unlocked secrets + user-installed packs.
    struct PackCardItem {
        id: String,
        name: String,
        tagline: String,
        builtin: bool,
        size_label: String,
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
            size_label: "Built-in".to_string(),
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
            size_label: format_bytes(custom.size_bytes),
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
                    pill_choice_button("apr-install-folder", "Install from folder", false, theme)
                        .on_click(move |_, window, cx| {
                            on_install_folder(SettingsEvent::InstallPackFromFolder, window, cx);
                        }),
                )
                .child(
                    pill_choice_button(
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

    let mut grid = div().w_full().flex().flex_col().gap(px(12.0));
    for chunk in packs.chunks(cols) {
        let mut row = div().w_full().flex().flex_row().gap(px(12.0));
        for item in chunk {
            let is_preview = state.settings.stage_theme_id == item.id;
            let is_pinned = state.settings.stage_mode == StageBackgroundMode::Pinned
                && state.settings.pinned_stage_id == item.id;
            let assets = load_stage_theme_assets_by_id(&item.id);
            let border = if is_pinned || is_preview {
                hex(0x6d98d0)
            } else {
                theme.line_soft
            };

            let mut thumb = div()
                .w_full()
                .h(px(110.0))
                .rounded(px(9.0))
                .overflow_hidden()
                .bg(hex(0x0b0e14))
                .relative();
            if let Some(poster) = assets.poster.clone() {
                thumb = thumb.child(img(poster).size_full().object_fit(ObjectFit::Cover));
            }
            if is_pinned {
                thumb = thumb.child(
                    div()
                        .absolute()
                        .top(px(6.0))
                        .right(px(6.0))
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(theme.tahoe_glass_bg)
                        .border_1()
                        .border_color(hex(0x6d98d0))
                        .text_size(px(10.5))
                        .text_color(theme.dock_ink)
                        .child("Pinned"),
                );
            }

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
                    pill_choice_button(
                        format!("pack-prev-{}", item.id),
                        if is_preview { "Previewing" } else { "Preview" },
                        is_preview,
                        theme,
                    )
                    .flex_1()
                    .on_click(move |_, window, cx| {
                        on_preview(SettingsEvent::SelectStageTheme(id_preview.clone()), window, cx);
                    }),
                )
                .child(
                    pill_choice_button(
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
                    pill_choice_button(format!("pack-rm-{}", item.id), "Remove", false, theme)
                        .on_click(move |_, window, cx| {
                            on_rm(SettingsEvent::UninstallPack(id_rm.clone()), window, cx);
                        }),
                );
            }

            row = row.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .rounded(px(12.0))
                    .bg(theme.bg1)
                    .border_1()
                    .border_color(border)
                    .p(px(10.0))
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
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg0)
                                    .child(item.name.clone()),
                            )
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(theme.bg2)
                                    .text_size(px(10.5))
                                    .text_color(theme.fg1)
                                    .child(if item.builtin { "Built-in" } else { "Installed" }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.fg1)
                            .child(item.tagline.clone()),
                    )
                    .child(
                        div()
                            .font_family(fonts.mono.clone())
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(item.size_label.clone()),
                    )
                    .child(actions),
            );
        }
        grid = grid.child(row);
    }

    let mut card = apr_card(theme).child(header);

    if browse_packs_open {
        let mut drawer = div()
            .w_full()
            .rounded(px(12.0))
            .bg(theme.bg0)
            .border_1()
            .border_color(theme.line_soft)
            .p(px(12.0))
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
                        .rounded(px(10.0))
                        .bg(theme.well)
                        .border_1()
                        .border_color(theme.line_soft)
                        .p(px(10.0))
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
                                        .font_family(fonts.mono.clone())
                                        .text_size(px(10.5))
                                        .text_color(theme.fg2)
                                        .child(format_bytes(pack.size_bytes)),
                                )
                                .child(
                                    pill_choice_button(
                                        format!("curated-inst-{}", pack.id),
                                        if installed { "Installed" } else { "Install" },
                                        installed,
                                        theme,
                                    )
                                    .on_click(move |_, window, cx| {
                                        on_inst(
                                            SettingsEvent::InstallCuratedPack(pid.clone()),
                                            window,
                                            cx,
                                        );
                                    }),
                                ),
                        ),
                );
            }
            drawer = drawer.child(r);
        }

        card = card.child(drawer);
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
    let apps = ["Auto", "Claude Code", "Codex", "Antigravity"];
    let mut app_row = div().flex().flex_row().flex_wrap().gap(px(6.0));
    for app in apps {
        let active = state.settings.selected_agent_app.eq_ignore_ascii_case(app);
        let on_pick = on_event.clone();
        let val = app.to_string();
        app_row = app_row.child(
            pill_choice_button(format!("settings-agent-{app}"), app, active, theme).on_click(
                move |_, window, cx| {
                    on_pick(SettingsEvent::SelectAgentApp(val.clone()), window, cx);
                },
            ),
        );
    }

    let mut helper_row = div().flex().flex_row().gap(px(6.0));
    for n in 1u8..=4 {
        let active = state.settings.max_helper_agents == n;
        let on_set = on_event.clone();
        helper_row = helper_row.child(
            pill_choice_button(format!("settings-helper-{n}"), format!("{n}"), active, theme)
                .on_click(move |_, window, cx| {
                    on_set(SettingsEvent::SetMaxHelperAgents(n), window, cx);
                }),
        );
    }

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
                    sapphire_switch("settings-agent-read", state.settings.agent_tools_read, theme)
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
                    Some("Copy the local stdio MCP server config or open Terminal to sign in.".into()),
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(6.0))
                        .child(
                            pill_choice_button("settings-copy-mcp", "Copy MCP config", false, theme)
                                .on_click(move |_, window, cx| {
                                    on_mcp(SettingsEvent::CopyMcpConfig, window, cx);
                                }),
                        )
                        .child(
                            pill_choice_button("settings-signin-claude", "Open Terminal sign-in", false, theme)
                                .on_click(move |_, window, cx| {
                                    on_signin(
                                        SettingsEvent::OpenTerminalSignIn("claude".to_string()),
                                        window,
                                        cx,
                                    );
                                }),
                        )
                        .child(
                            pill_choice_button("settings-recheck-agents", "Recheck", false, theme)
                                .on_click(move |_, window, cx| {
                                    on_recheck(SettingsEvent::RecheckReadiness, window, cx);
                                }),
                        ),
                    theme,
                ))
                .child(setting_row(
                    "Push messages right away (Claude dev channels)",
                    Some("Deliver live dashboard notes straight to an attached Claude session.".into()),
                    sapphire_switch("settings-channels", state.settings.channels_enabled, theme)
                        .on_click(move |_, window, cx| {
                            on_channels(SettingsEvent::ToggleChannels, window, cx);
                        }),
                    theme,
                ))
                .child(setting_row(
                    "Web search for media",
                    Some("Allow agents to search Openverse and royalty-free sound libraries.".into()),
                    sapphire_switch("settings-web-media", state.settings.web_media_search, theme)
                        .on_click(move |_, window, cx| {
                            on_web(SettingsEvent::ToggleWebMediaSearch, window, cx);
                        }),
                    theme,
                )),
        )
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
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.fg1)
                            .child("Skip under"),
                    )
                    .child(
                        pill_choice_button(format!("skip-dec-{key}"), "-", false, theme)
                            .px(px(8.0))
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
                            .font_family(fonts.mono.clone())
                            .text_size(px(12.0))
                            .text_color(theme.fg0)
                            .px(px(4.0))
                            .child(format!("{skip_secs}s")),
                    )
                    .child(
                        pill_choice_button(format!("skip-inc-{key}"), "+", false, theme)
                            .px(px(8.0))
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
            .child(sapphire_switch(format!("stop-sw-{key}"), enabled, theme).on_click(
                move |_, window, cx| {
                    on_t(toggle_ev.clone(), window, cx);
                },
            ));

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
        let mut choices = div().flex().flex_row().gap(px(6.0));
        for (pol, label) in [("ask", "Ask"), ("allow", "Allow"), ("deny", "Deny")] {
            let active = current.eq_ignore_ascii_case(pol);
            let on_set = on_event.clone();
            let k = key.to_string();
            let p = pol.to_string();
            choices = choices.child(
                pill_choice_button(format!("appr-{key}-{pol}"), label, active, theme).on_click(
                    move |_, window, cx| {
                        on_set(
                            SettingsEvent::SetApprovalPolicy {
                                key: k.clone(),
                                policy: p.clone(),
                            },
                            window,
                            cx,
                        );
                    },
                ),
            );
        }
        card = card.child(setting_row(title, Some(desc.into()), choices, theme));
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
                .gap(px(6.0))
                .child(
                    pill_choice_button("appr-frames-dec", "-100", false, theme).on_click(
                        move |_, window, cx| {
                            on_f_dec(SettingsEvent::StepFinalRenderFrames(-100), window, cx);
                        },
                    ),
                )
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(12.5))
                        .text_color(theme.fg0)
                        .child(format!("{} frames", state.settings.limit_final_render_frames)),
                )
                .child(
                    pill_choice_button("appr-frames-inc", "+100", false, theme).on_click(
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
                .gap(px(6.0))
                .child(
                    pill_choice_button("appr-mb-dec", "-50", false, theme).on_click(
                        move |_, window, cx| {
                            on_mb_dec(SettingsEvent::StepImportMegabytes(-50), window, cx);
                        },
                    ),
                )
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(12.5))
                        .text_color(theme.fg0)
                        .child(format!("{} MB", state.settings.limit_import_mb)),
                )
                .child(
                    pill_choice_button("appr-mb-inc", "+50", false, theme).on_click(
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
    let mut fmt_row = div().flex().flex_row().gap(px(6.0));
    for (val, lbl) in [("mp4", "MP4"), ("webm", "WebM"), ("mov", "MOV"), ("gif", "GIF")] {
        let on_set = on_event.clone();
        let v = val.to_string();
        fmt_row = fmt_row.child(
            pill_choice_button(
                format!("exp-fmt-{val}"),
                lbl,
                state.settings.export_format.eq_ignore_ascii_case(val),
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetExportFormat(v.clone()), window, cx);
            }),
        );
    }

    let mut asp_row = div().flex().flex_row().gap(px(6.0));
    for asp in ["16:9", "9:16", "1:1", "4:5"] {
        let on_set = on_event.clone();
        let v = asp.to_string();
        asp_row = asp_row.child(
            pill_choice_button(
                format!("exp-asp-{asp}"),
                asp,
                state.settings.export_aspect == asp,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetExportAspect(v.clone()), window, cx);
            }),
        );
    }

    let mut res_row = div().flex().flex_row().gap(px(6.0));
    for res in ["720p", "1080p", "4K"] {
        let on_set = on_event.clone();
        let v = res.to_string();
        res_row = res_row.child(
            pill_choice_button(
                format!("exp-res-{res}"),
                res,
                state.settings.export_resolution.eq_ignore_ascii_case(res),
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetExportResolution(v.clone()), window, cx);
            }),
        );
    }

    let mut fps_row = div().flex().flex_row().gap(px(6.0));
    for fps in [24u32, 25, 30, 50, 60] {
        let on_set = on_event.clone();
        fps_row = fps_row.child(
            pill_choice_button(
                format!("exp-fps-{fps}"),
                format!("{fps}"),
                state.settings.export_fps == fps,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetExportFps(fps), window, cx);
            }),
        );
    }

    let mut qual_row = div().flex().flex_row().gap(px(6.0));
    for (val, lbl) in [
        ("smaller", "Smaller"),
        ("standard", "Standard"),
        ("high", "High"),
    ] {
        let on_set = on_event.clone();
        let v = val.to_string();
        qual_row = qual_row.child(
            pill_choice_button(
                format!("exp-q-{val}"),
                lbl,
                state.settings.export_quality.eq_ignore_ascii_case(val),
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetExportQuality(v.clone()), window, cx);
            }),
        );
    }

    let mut enc_row = div().flex().flex_row().gap(px(6.0));
    for (val, lbl) in [
        ("auto", "Auto"),
        ("apple", "Apple hardware"),
        ("software", "Software (CPU)"),
    ] {
        let on_set = on_event.clone();
        let v = val.to_string();
        enc_row = enc_row.child(
            pill_choice_button(
                format!("exp-enc-{val}"),
                lbl,
                state.settings.export_encoder.eq_ignore_ascii_case(val)
                    || state.settings.export_encoder.eq_ignore_ascii_case(lbl),
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetExportEncoder(v.clone()), window, cx);
            }),
        );
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Export", theme, fonts))
        .child(
            card_panel(theme, false)
                .child(setting_row("Format", None, fmt_row, theme))
                .child(setting_row("Aspect ratio", None, asp_row, theme))
                .child(setting_row("Resolution", None, res_row, theme))
                .child(setting_row("Frame rate", None, fps_row, theme))
                .child(setting_row("Quality", None, qual_row, theme))
                .child(setting_row(
                    "Video encoder",
                    Some("Hardware VideoToolbox is fastest on Apple Silicon.".into()),
                    enc_row,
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
        .gap(px(6.0))
        .child(badge_chip(
            if state.settings.ffmpeg_ok { "FFmpeg ready" } else { "FFmpeg missing" },
            if state.settings.ffmpeg_ok { ChipTone::Ok } else { ChipTone::Error },
            theme,
            fonts,
        ))
        .child(badge_chip(
            if state.settings.ffprobe_ok { "FFprobe ready" } else { "FFprobe missing" },
            if state.settings.ffprobe_ok { ChipTone::Ok } else { ChipTone::Error },
            theme,
            fonts,
        ))
        .child(badge_chip(
            if state.settings.gifski_ok { "Gifski ready" } else { "Gifski missing" },
            if state.settings.gifski_ok { ChipTone::Ok } else { ChipTone::Error },
            theme,
            fonts,
        ))
        .child(
            pill_choice_button("render-copy-brew", "Copy brew install", false, theme).on_click(
                move |_, window, cx| {
                    on_brew(SettingsEvent::CopyBrewInstallCommand, window, cx);
                },
            ),
        )
        .child(
            pill_choice_button("render-recheck", "Recheck", false, theme).on_click(
                move |_, window, cx| {
                    on_recheck(SettingsEvent::RecheckReadiness, window, cx);
                },
            ),
        );

    let mut gpu_row = div().flex().flex_row().gap(px(6.0));
    for (val, lbl) in [("auto", "Auto (Metal GPU)"), ("processor", "CPU only")] {
        let on_set = on_event.clone();
        let v = val.to_string();
        gpu_row = gpu_row.child(
            pill_choice_button(
                format!("render-gpu-{val}"),
                lbl,
                state.settings.render_gpu.eq_ignore_ascii_case(val),
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetRenderGpu(v.clone()), window, cx);
            }),
        );
    }

    let mut par_row = div().flex().flex_row().gap(px(6.0));
    for n in [0u8, 1, 2, 4, 6, 8] {
        let on_set = on_event.clone();
        let lbl = if n == 0 {
            "Auto".to_string()
        } else {
            format!("{n}")
        };
        par_row = par_row.child(
            pill_choice_button(
                format!("render-par-{n}"),
                lbl,
                state.settings.render_frames_at_once == n,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetRenderFramesAtOnce(n), window, cx);
            }),
        );
    }

    let mut draft_row = div().flex().flex_row().gap(px(6.0));
    for sz in [480u16, 640, 960] {
        let on_set = on_event.clone();
        draft_row = draft_row.child(
            pill_choice_button(
                format!("render-draft-{sz}"),
                format!("{sz}px"),
                state.settings.render_draft_size == sz,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(SettingsEvent::SetRenderDraftSize(sz), window, cx);
            }),
        );
    }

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
                    pill_choice_button("render-sys-screenrec", "Open System Settings", false, theme)
                        .on_click(move |_, window, cx| {
                            on_sys(SettingsEvent::OpenSystemScreenRecording, window, cx);
                        }),
                    theme,
                ))
                .child(setting_row("Graphics card", None, gpu_row, theme))
                .child(setting_row("Frames at once", None, par_row, theme))
                .child(setting_row(
                    "Memory to leave free",
                    Some("Keep headroom for macOS and other apps during heavy exports.".into()),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            pill_choice_button("render-mem-dec", "-5%", false, theme).on_click(
                                move |_, window, cx| {
                                    on_mem_dec(SettingsEvent::StepRenderFreeMemPct(-5), window, cx);
                                },
                            ),
                        )
                        .child(
                            div()
                                .font_family(fonts.mono.clone())
                                .text_size(px(12.5))
                                .text_color(theme.fg0)
                                .child(format!("{}%", state.settings.render_free_mem_pct)),
                        )
                        .child(
                            pill_choice_button("render-mem-inc", "+5%", false, theme).on_click(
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
                    draft_row,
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
                    Some("Show macOS notifications when renders finish or stops wait on you.".into()),
                    if state.settings.notify_allowed {
                        badge_chip("Allowed", ChipTone::Ok, theme, fonts).into_any_element()
                    } else {
                        pill_choice_button("notify-allow", "Allow", false, theme)
                            .on_click(move |_, window, cx| {
                                on_perm(SettingsEvent::RequestNotifyPermission, window, cx);
                            })
                            .into_any_element()
                    },
                    theme,
                ))
                .child(setting_row(
                    "Tell me when an agent goes quiet",
                    Some("Notify after 30 seconds if an agent finishes while kino is in the background.".into()),
                    sapphire_switch("notify-quiet", state.settings.notify_quiet, theme).on_click(
                        move |_, window, cx| {
                            on_quiet(SettingsEvent::ToggleNotifyQuiet, window, cx);
                        },
                    ),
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
                        .gap(px(6.0))
                        .child(
                            pill_choice_button("storage-copy", "Copy path", false, theme).on_click(
                                move |_, window, cx| {
                                    on_copy(SettingsEvent::CopyStoragePath, window, cx);
                                },
                            ),
                        )
                        .child(
                            pill_choice_button("storage-reveal", "Reveal in Finder", false, theme)
                                .on_click(move |_, window, cx| {
                                    on_reveal(SettingsEvent::OpenStorageFolder, window, cx);
                                }),
                        ),
                    theme,
                ))
                .child(setting_row(
                    "Render cache",
                    Some(format!(
                        "{} used of {} MB limit",
                        format_bytes(state.settings.render_cache_used_bytes),
                        state.settings.render_cache_mb
                    ).into()),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            pill_choice_button("cache-r-dec", "-", false, theme).on_click(
                                move |_, window, cx| {
                                    on_r_dec(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "render".into(),
                                            delta: -256,
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            ),
                        )
                        .child(
                            pill_choice_button("cache-r-inc", "+", false, theme).on_click(
                                move |_, window, cx| {
                                    on_r_inc(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "render".into(),
                                            delta: 256,
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            ),
                        )
                        .child(
                            pill_choice_button("cache-r-clear", "Clear", false, theme).on_click(
                                move |_, window, cx| {
                                    on_clear_render(
                                        SettingsEvent::ClearCache("render".into()),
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
                    Some(format!(
                        "{} used of {} MB limit",
                        format_bytes(state.settings.preview_cache_used_bytes),
                        state.settings.preview_cache_mb
                    ).into()),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            pill_choice_button("cache-p-dec", "-", false, theme).on_click(
                                move |_, window, cx| {
                                    on_p_dec(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "preview".into(),
                                            delta: -256,
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            ),
                        )
                        .child(
                            pill_choice_button("cache-p-inc", "+", false, theme).on_click(
                                move |_, window, cx| {
                                    on_p_inc(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "preview".into(),
                                            delta: 256,
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            ),
                        )
                        .child(
                            sapphire_switch(
                                "cache-p-toggle",
                                state.settings.preview_cache_enabled,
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
                    Some(format!(
                        "{} used of {} MB limit",
                        format_bytes(state.settings.frame_cache_used_bytes),
                        state.settings.frame_cache_mb
                    ).into()),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            pill_choice_button("cache-f-dec", "-", false, theme).on_click(
                                move |_, window, cx| {
                                    on_f_dec(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "frame".into(),
                                            delta: -128,
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            ),
                        )
                        .child(
                            pill_choice_button("cache-f-inc", "+", false, theme).on_click(
                                move |_, window, cx| {
                                    on_f_inc(
                                        SettingsEvent::StepCacheLimitMb {
                                            kind: "frame".into(),
                                            delta: 128,
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            ),
                        )
                        .child(
                            pill_choice_button("cache-f-clear", "Clear", false, theme).on_click(
                                move |_, window, cx| {
                                    on_clear_frame(
                                        SettingsEvent::ClearCache("frame".into()),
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

fn render_screens_section<F>(
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_ref = on_event.clone();
    let on_lib = on_event.clone();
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
                    pill_choice_button("screens-open-refs", "Open References", false, theme)
                        .on_click(move |_, window, cx| {
                            on_ref(SettingsEvent::OpenReferences, window, cx);
                        }),
                    theme,
                ))
                .child(setting_row(
                    "Library",
                    Some("Explore motion recipes, looks, effects, and studio tools.".into()),
                    pill_choice_button("screens-open-lib", "Open Library", false, theme).on_click(
                        move |_, window, cx| {
                            on_lib(SettingsEvent::OpenStudio, window, cx);
                        },
                    ),
                    theme,
                ))
                .child(setting_row(
                    "Projects",
                    Some("Switch, search, duplicate, or restore projects.".into()),
                    pill_choice_button("screens-open-proj", "Open Projects", false, theme)
                        .on_click(move |_, window, cx| {
                            on_proj(SettingsEvent::OpenProjects, window, cx);
                        }),
                    theme,
                ))
                .child(setting_row(
                    "Agents",
                    Some("Inspect live agent turns, tool calls, and crew activity.".into()),
                    pill_choice_button("screens-open-agents", "Open Agents", false, theme)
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
    let on_auto = on_event.clone();
    let on_check = on_event.clone();
    let on_dl = on_event.clone();
    let on_restart = on_event;

    let mut actions = div().flex().flex_row().gap(px(6.0)).child(
        pill_choice_button("updates-check", "Check for updates", false, theme).on_click(
            move |_, window, cx| {
                on_check(SettingsEvent::CheckForUpdates, window, cx);
            },
        ),
    );
    if state.settings.update_ready_version.is_some() {
        actions = actions
            .child(
                pill_choice_button("updates-download", "Download", false, theme).on_click(
                    move |_, window, cx| {
                        on_dl(SettingsEvent::DownloadUpdate, window, cx);
                    },
                ),
            )
            .child(
                pill_choice_button("updates-restart", "Restart to update", true, theme).on_click(
                    move |_, window, cx| {
                        on_restart(SettingsEvent::RestartToUpdate, window, cx);
                    },
                ),
            );
    }

    let status_desc = if let Some(err) = &state.settings.update_error {
        err.clone()
    } else if let Some(ver) = &state.settings.update_ready_version {
        format!("Version {ver} is ready to install.")
    } else {
        format!(
            "Current version: {} (status: {})",
            state.app_version, state.settings.update_status
        )
    };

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
                    Some("Look for signed updates when kino opens (never restarts without asking).".into()),
                    sapphire_switch("updates-auto", state.settings.auto_check_updates, theme)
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
