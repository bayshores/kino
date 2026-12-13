//! Secondary Screen 3: `Settings` with sticky left navigation (`240px`) and 6 sections.
//!
//! Collapses to a horizontal wrap nav bar at `w <= 960px`, constrains the right pane to
//! `SETTINGS_CONTENT_MAX_W` (`960px`), scrolls only the inner content pane, and keeps all
//! copy plain English without protocol or codec jargon.

use gpui::{App, Div, FontWeight, Hsla, SharedString, Window, div, hsla, prelude::*, px};

use crate::components::{
    ChipTone, badge_chip, compact_button, hairline_divider, segment_item, segmented_control,
    setting_row, solid_button, top_button,
};
use crate::state::{
    AppScreen, AppState, DockLayout, GoStudioLibrary, STAGE_THEMES, SettingsSection,
    StageThemeMeta, ToggleShortcuts, ToggleTheme,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex};

const AGENT_APPS: [&str; 4] = ["Claude Code", "Codex", "Antigravity", "Cursor"];
const EXPORT_PRESETS: [&str; 5] = [
    "Final MP4 (1080p)",
    "Draft MP4",
    "Final WebM",
    "Final MOV",
    "Final GIF",
];

/// Interactive events emitted by the `Settings` screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsEvent {
    SelectSection(SettingsSection),
    SetThemeMode(ThemeMode),
    SelectStageTheme(String),
    SelectDockLayout(DockLayout),
    SetScrimPct(u8),
    ToggleReduceMotion,
    ToggleReduceTransparency,
    SelectAgentApp(String),
    CopyExternalAgentConfig,
    SetMaxHelperAgents(u8),
    ToggleStopStoryboard,
    ToggleStopRoughCut,
    ToggleStopColor,
    ToggleStopSound,
    SetExportEncoder(String),
    SetExportPreset(String),
    RevealStorageInFinder,
    ClearCaches,
    ToggleAutoCheckUpdates,
    CheckForUpdates,
    DownloadUpdate,
    RestartToUpdate,
    OpenStudio,
    OpenShortcuts,
}

/// Renders the `Settings` screen with default GPUI action dispatch.
pub fn render_settings(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
) -> Div {
    render_settings_with(state, theme, fonts, window_w, |event, window, cx| match event {
        SettingsEvent::SetThemeMode(_) => {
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

/// Renders the `Settings` screen and routes interactive clicks through `on_event`.
pub fn render_settings_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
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
        SettingsSection::Appearance => {
            render_appearance_section(state, window_w, theme, fonts, on_event.clone())
        }
        SettingsSection::Agents => render_agents_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Stops => render_stops_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Export => render_export_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Storage => render_storage_section(state, theme, fonts, on_event.clone()),
        SettingsSection::Updates => render_updates_section(state, theme, fonts, on_event.clone()),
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
                .max_w(px(Geometry::SETTINGS_CONTENT_MAX_W))
                .px(px(gutter))
                .pt(px(Geometry::SETTINGS_TOP_PAD))
                .pb(px(36.0))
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
            .child(render_compact_nav(active_section, gutter, theme, fonts, on_event))
            .child(scroll_pane)
    } else {
        root.flex_row()
            .child(render_left_nav(active_section, theme, fonts, on_event))
            .child(scroll_pane)
    }
}

fn render_left_nav<F>(
    active: SettingsSection,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut nav_items = div().w_full().flex().flex_col().gap(px(2.0)).child(
        div()
            .px(px(10.0))
            .pb(px(14.0))
            .font_family(fonts.display.clone())
            .text_size(px(Geometry::TEXT_SECTION))
            .font_weight(FontWeight::BOLD)
            .text_color(theme.fg0)
            .child("Settings"),
    );

    for section in SettingsSection::ALL {
        let is_active = section == active;
        let on_pick = on_event.clone();
        let bg = if is_active {
            theme.bg2
        } else {
            hsla(0.0, 0.0, 0.0, 0.0)
        };
        let fg = if is_active { theme.fg0 } else { theme.fg_mid };
        let hover_bg = if is_active { theme.bg2 } else { theme.bg1 };
        let accent = if is_active {
            theme.accent
        } else {
            hsla(0.0, 0.0, 0.0, 0.0)
        };

        nav_items = nav_items.child(
            div()
                .id(SharedString::from(format!("settings-nav-{}", section.label())))
                .w_full()
                .h(px(Geometry::SETTINGS_NAV_ITEM_H))
                .px(px(10.0))
                .flex()
                .flex_row()
                .items_center()
                .bg(bg)
                .border_l_2()
                .border_color(accent)
                .text_size(px(Geometry::TEXT_BODY))
                .font_weight(if is_active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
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

    let on_studio = on_event.clone();
    let on_shortcuts = on_event;
    let footer = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(hairline_divider(false, true, theme))
        .child(
            div()
                .pt(px(8.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(render_footer_link("settings-foot-studio", "Studio", None, theme, fonts).on_click(
                    move |_, window, cx| {
                        on_studio(SettingsEvent::OpenStudio, window, cx);
                    },
                ))
                .child(
                    render_footer_link(
                        "settings-foot-shortcuts",
                        "Shortcuts",
                        Some("?"),
                        theme,
                        fonts,
                    )
                    .on_click(move |_, window, cx| {
                        on_shortcuts(SettingsEvent::OpenShortcuts, window, cx);
                    }),
                ),
        );

    div()
        .w(px(Geometry::SETTINGS_NAV_W))
        .h_full()
        .flex_shrink_0()
        .bg(theme.well)
        .border_r_1()
        .border_color(theme.line_soft)
        .pt(px(Geometry::SETTINGS_TOP_PAD))
        .pb(px(Geometry::INSET))
        .px(px(Geometry::INSET))
        .flex()
        .flex_col()
        .justify_between()
        .child(nav_items)
        .child(footer)
}

fn render_footer_link(
    id: &'static str,
    label: &'static str,
    key_hint: Option<&'static str>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> gpui::Stateful<Div> {
    let hover_bg = theme.bg1;
    let mut row = div()
        .id(id)
        .w_full()
        .h(px(Geometry::SETTINGS_NAV_ITEM_H))
        .px(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .text_color(theme.fg1)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(label);

    if let Some(key) = key_hint {
        row = row.child(badge_chip(key, ChipTone::Neutral, theme, fonts));
    }

    row
}

fn render_compact_nav<F>(
    active: SettingsSection,
    gutter: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut bar = div()
        .w_full()
        .bg(theme.well)
        .border_b_1()
        .border_color(theme.line_soft)
        .px(px(gutter))
        .py(px(10.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(Geometry::GAP));

    for section in SettingsSection::ALL {
        let is_active = section == active;
        let on_pick = on_event.clone();
        bar = bar.child(
            compact_button(
                SharedString::from(format!("settings-compact-{}", section.label())),
                section.label(),
                is_active,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_pick(SettingsEvent::SelectSection(section), window, cx);
            }),
        );
    }

    let on_studio = on_event.clone();
    let on_shortcuts = on_event;
    bar = bar
        .child(
            compact_button("settings-compact-studio", "Studio", false, theme).on_click(
                move |_, window, cx| {
                    on_studio(SettingsEvent::OpenStudio, window, cx);
                },
            ),
        )
        .child(
            compact_button("settings-compact-shortcuts", "Shortcuts ?", false, theme)
                .font_family(fonts.ui_sans.clone())
                .on_click(move |_, window, cx| {
                    on_shortcuts(SettingsEvent::OpenShortcuts, window, cx);
                }),
        );

    bar
}

fn section_heading(title: &'static str, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    div()
        .w_full()
        .pb(px(4.0))
        .font_family(fonts.display.clone())
        .text_size(px(Geometry::TEXT_SECTION))
        .font_weight(FontWeight::BOLD)
        .text_color(theme.fg0)
        .child(title)
}

fn render_appearance_section<F>(
    state: &AppState,
    window_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let settings = &state.settings;
    let on_dark = on_event.clone();
    let on_light = on_event.clone();
    let theme_toggle = segmented_control(
        vec![
            segment_item(
                "settings-theme-dark",
                ThemeMode::Dark.label(),
                settings.theme_mode == ThemeMode::Dark,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_dark(SettingsEvent::SetThemeMode(ThemeMode::Dark), window, cx);
            }),
            segment_item(
                "settings-theme-light",
                ThemeMode::Light.label(),
                settings.theme_mode == ThemeMode::Light,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_light(SettingsEvent::SetThemeMode(ThemeMode::Light), window, cx);
            }),
        ],
        theme,
    );

    let scrim_pct = settings.scrim_pct.min(70);
    let scrim_down = scrim_pct.saturating_sub(10);
    let scrim_up = (scrim_pct + 10).min(70);
    let on_scrim_down = on_event.clone();
    let on_scrim_up = on_event.clone();

    let scrim_control = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .w(px(112.0))
                .h(px(8.0))
                .bg(theme.well)
                .border_1()
                .border_color(theme.line)
                .child(
                    div()
                        .h_full()
                        .w(px((scrim_pct as f32 / 70.0) * 110.0))
                        .bg(theme.accent),
                ),
        )
        .child(badge_chip(
            format!("{scrim_pct}%"),
            ChipTone::Neutral,
            theme,
            fonts,
        ))
        .child(
            compact_button("settings-scrim-minus", "Less", false, theme).on_click(
                move |_, window, cx| {
                    on_scrim_down(SettingsEvent::SetScrimPct(scrim_down), window, cx);
                },
            ),
        )
        .child(
            compact_button("settings-scrim-plus", "More", false, theme).on_click(
                move |_, window, cx| {
                    on_scrim_up(SettingsEvent::SetScrimPct(scrim_up), window, cx);
                },
            ),
        );

    let on_motion = on_event.clone();
    let on_trans = on_event.clone();

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(section_heading("Appearance", theme, fonts))
        .child(setting_row(
            "Theme",
            Some("Switch between dark and light Screening surfaces.".into()),
            theme_toggle,
            theme,
        ))
        .child(render_stage_theme_picker(
            &settings.stage_theme_id,
            window_w,
            theme,
            fonts,
            on_event.clone(),
        ))
        .child(render_dock_layout_picker(
            settings.dock_layout,
            window_w,
            theme,
            fonts,
            on_event,
        ))
        .child(setting_row(
            "Backdrop scrim",
            Some("Dark layer behind the New video tagline and dock (0% to 70%).".into()),
            scrim_control,
            theme,
        ))
        .child(setting_row(
            "Reduce motion",
            Some("Shows static theme posters and uses instant transitions.".into()),
            bool_toggle_control(
                "settings-reduce-motion",
                settings.reduce_motion,
                theme,
                fonts,
                move |window, cx| on_motion(SettingsEvent::ToggleReduceMotion, window, cx),
            ),
            theme,
        ))
        .child(setting_row(
            "Reduce transparency",
            Some("Replaces frosted glass docks with solid hairline surfaces.".into()),
            bool_toggle_control(
                "settings-reduce-transparency",
                settings.reduce_transparency,
                theme,
                fonts,
                move |window, cx| on_trans(SettingsEvent::ToggleReduceTransparency, window, cx),
            ),
            theme,
        ))
}

fn render_stage_theme_picker<F>(
    active_id: &str,
    window_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let core_packs: Vec<&StageThemeMeta> = STAGE_THEMES.iter().filter(|t| !t.easter_egg).collect();
    let secret_packs: Vec<&StageThemeMeta> = STAGE_THEMES.iter().filter(|t| t.easter_egg).collect();
    let cols = if window_w >= 760.0 { 2 } else { 1 };

    let mut wrapper = div()
        .w_full()
        .py(px(8.0))
        .border_b_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_ROW_TITLE))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .child("Stage theme"),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .text_color(theme.fg1)
                        .child("Ambient backdrop and tagline for New video (10 launch editions)."),
                ),
        )
        .child(render_theme_pack_grid(
            &core_packs,
            active_id,
            cols,
            theme,
            fonts,
            on_event.clone(),
        ));

    if !secret_packs.is_empty() {
        wrapper = wrapper
            .child(
                div()
                    .pt(px(6.0))
                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg1)
                    .child("Unlocked editions"),
            )
            .child(render_theme_pack_grid(
                &secret_packs,
                active_id,
                cols,
                theme,
                fonts,
                on_event,
            ));
    }

    wrapper
}

fn render_theme_pack_grid<F>(
    packs: &[&StageThemeMeta],
    active_id: &str,
    cols: usize,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut grid = div().w_full().flex().flex_col().gap(px(8.0));
    for chunk in packs.chunks(cols) {
        let mut row = div().w_full().flex().flex_row().gap(px(8.0));
        for pack in chunk {
            let is_active = pack.id == active_id;
            let border = if is_active {
                theme.accent
            } else {
                theme.line_soft
            };
            let bg = if is_active { theme.bg2 } else { theme.bg1 };
            let hover_bg = theme.bg2;
            let pack_id = pack.id.to_string();
            let on_pick = on_event.clone();

            let right_el = if is_active {
                badge_chip("Active", ChipTone::Yellow, theme, fonts)
            } else {
                badge_chip(pack.default_dock.label(), ChipTone::Neutral, theme, fonts)
            };

            row = row.child(
                div()
                    .id(SharedString::from(format!("stage-theme-{}", pack.id)))
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(62.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, window, cx| {
                        on_pick(SettingsEvent::SelectStageTheme(pack_id.clone()), window, cx);
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .w(px(16.0))
                                    .h(px(16.0))
                                    .flex_shrink_0()
                                    .bg(stage_theme_swatch(pack.id))
                                    .border_1()
                                    .border_color(theme.line),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .font_family(fonts.display.clone())
                                            .text_size(px(Geometry::TEXT_BODY))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.fg0)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(pack.name),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(Geometry::TEXT_MONO_META))
                                            .text_color(theme.fg1)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(pack.tagline),
                                    ),
                            ),
                    )
                    .child(div().flex_shrink_0().child(right_el)),
            );
        }
        for _ in chunk.len()..cols {
            row = row.child(div().flex_1().min_w(px(0.0)));
        }
        grid = grid.child(row);
    }
    grid
}

fn stage_theme_swatch(id: &str) -> Hsla {
    match id {
        "rain-glass" => hex(0x8faec9),
        "still-water" => hex(0x7d92ad),
        "mist-pine" => hex(0x5ea892),
        "silk-shadow" => hex(0xb8c2cf),
        "studio-glass" => hex(0x78a2dc),
        "concrete" => hex(0x8b9bb0),
        "seascape" => hex(0x5b84b1),
        "long-shutter" => hex(0xa6b8cc),
        "monolith" => hex(0x7d90a6),
        "horizon" => hex(0x6182a8),
        "angel-hour" => hex(0x7b9bb8),
        "late-night-cut" => hex(0x7fa69d),
        _ => hex(0x8faec9),
    }
}

fn render_dock_layout_picker<F>(
    active: DockLayout,
    window_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let cols = if window_w >= 860.0 {
        5
    } else if window_w >= 560.0 {
        3
    } else {
        2
    };

    let mut grid = div().w_full().flex().flex_col().gap(px(8.0));
    for chunk in DockLayout::ALL.chunks(cols) {
        let mut row = div().w_full().flex().flex_row().gap(px(8.0));
        for &layout in chunk {
            let is_active = layout == active;
            let border = if is_active {
                theme.accent
            } else {
                theme.line_soft
            };
            let bg = if is_active { theme.bg2 } else { theme.bg1 };
            let hover_bg = theme.bg2;
            let on_pick = on_event.clone();

            row = row.child(
                div()
                    .id(SharedString::from(format!("dock-layout-{}", layout.id())))
                    .flex_1()
                    .min_w(px(0.0))
                    .p(px(10.0))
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
                            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(theme.fg0)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(layout.label()),
                    )
                    .child(
                        div()
                            .font_family(fonts.mono.clone())
                            .text_size(px(Geometry::TEXT_MONO_CHIP))
                            .text_color(theme.fg1)
                            .child(layout.cta_label()),
                    ),
            );
        }
        for _ in chunk.len()..cols {
            row = row.child(div().flex_1().min_w(px(0.0)));
        }
        grid = grid.child(row);
    }

    div()
        .w_full()
        .py(px(8.0))
        .border_b_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_ROW_TITLE))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .child("New video dock"),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .text_color(theme.fg1)
                        .child("Choose one of the 5 Tahoe glass prompt dock layouts."),
                ),
        )
        .child(grid)
}

/// Miniature architectural wireframe showing each Tahoe dock layout shape.
fn render_dock_schematic(layout: DockLayout, active: bool, theme: &KinoTheme) -> Div {
    let accent = if active { theme.yellow } else { theme.bar_active };
    let bar = theme.bar;
    let shell = div()
        .w_full()
        .h(px(34.0))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line_soft)
        .p(px(5.0))
        .flex();

    match layout {
        DockLayout::TahoeGlass => shell.items_end().justify_center().child(
            div()
                .w_full()
                .h(px(10.0))
                .bg(bar)
                .flex()
                .justify_end()
                .child(div().w(px(18.0)).h_full().bg(accent)),
        ),
        DockLayout::SplitIslands => shell.items_end().gap(px(4.0)).child(
            div().flex_1().h(px(10.0)).bg(bar),
        ).child(
            div().w(px(28.0)).h(px(10.0)).bg(accent),
        ),
        DockLayout::TwoTierConsole => shell
            .flex_col()
            .justify_end()
            .gap(px(3.0))
            .child(
                div()
                    .w_full()
                    .h(px(9.0))
                    .bg(bar)
                    .flex()
                    .justify_end()
                    .child(div().w(px(16.0)).h_full().bg(accent)),
            )
            .child(div().w_full().h(px(6.0)).bg(theme.line)),
        DockLayout::SculptedCradle => shell.items_end().child(
            div()
                .w_full()
                .h(px(18.0))
                .bg(bar)
                .p(px(3.0))
                .flex()
                .items_end()
                .justify_end()
                .child(div().w(px(14.0)).h(px(8.0)).bg(accent)),
        ),
        DockLayout::WhisperRail => shell
            .flex_row()
            .items_end()
            .justify_between()
            .gap(px(4.0))
            .child(
                div()
                    .flex_1()
                    .h(px(9.0))
                    .bg(bar)
                    .flex()
                    .justify_end()
                    .child(div().w(px(14.0)).h_full().bg(accent)),
            )
            .child(div().w(px(6.0)).h_full().bg(theme.line)),
    }
}

fn render_agents_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let settings = &state.settings;

    let mut app_picker = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(Geometry::GAP));
    for app in AGENT_APPS {
        let is_selected = settings.selected_agent_app == app;
        let on_pick = on_event.clone();
        app_picker = app_picker.child(
            top_button(
                SharedString::from(format!("settings-agent-app-{app}")),
                app,
                is_selected,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_pick(SettingsEvent::SelectAgentApp(app.to_string()), window, cx);
            }),
        );
    }

    let on_copy = on_event.clone();
    let mut external_ctrl = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0));
    if let Some(ext) = &settings.external_agent_label {
        external_ctrl = external_ctrl.child(badge_chip(
            format!("{ext} active"),
            ChipTone::Ok,
            theme,
            fonts,
        ));
    }
    external_ctrl = external_ctrl.child(
        compact_button("settings-copy-agent-config", "Copy setup config", false, theme).on_click(
            move |_, window, cx| {
                on_copy(SettingsEvent::CopyExternalAgentConfig, window, cx);
            },
        ),
    );

    let helpers = settings.max_helper_agents.clamp(1, 4);
    let less_helpers = helpers.saturating_sub(1).max(1);
    let more_helpers = (helpers + 1).min(4);
    let on_less = on_event.clone();
    let on_more = on_event;

    let helper_ctrl = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP))
        .child(
            compact_button("settings-helpers-less", "Fewer", false, theme).on_click(
                move |_, window, cx| {
                    on_less(SettingsEvent::SetMaxHelperAgents(less_helpers), window, cx);
                },
            ),
        )
        .child(badge_chip(
            format!("{helpers}"),
            ChipTone::Neutral,
            theme,
            fonts,
        ))
        .child(
            compact_button("settings-helpers-more", "More", false, theme).on_click(
                move |_, window, cx| {
                    on_more(SettingsEvent::SetMaxHelperAgents(more_helpers), window, cx);
                },
            ),
        );

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(section_heading("Agents", theme, fonts))
        .child(setting_row(
            "Default agent app",
            Some("Choose which installed coding agent opens from kino.".into()),
            app_picker,
            theme,
        ))
        .child(setting_row(
            "Connect another agent app",
            Some("Local tool server".into()),
            external_ctrl,
            theme,
        ))
        .child(setting_row(
            "Helper agent limit",
            Some("Maximum extra agents allowed to work alongside Agent 1.".into()),
            helper_ctrl,
            theme,
        ))
        .child(setting_row(
            "Idle drawer timer",
            Some("Folds the side drawer into a quiet edge rail after inactivity.".into()),
            badge_chip("2 min", ChipTone::Neutral, theme, fonts),
            theme,
        ))
}

fn render_stops_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let on_sb = on_event.clone();
    let on_rc = on_event.clone();
    let on_col = on_event.clone();
    let on_snd = on_event;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(section_heading("Stops and approvals", theme, fonts))
        .child(setting_row(
            "Storyboard",
            Some("Pause for your approval before building the timeline.".into()),
            bool_toggle_control("stop-storyboard", s.stop_on_storyboard, theme, fonts, move |w, cx| {
                on_sb(SettingsEvent::ToggleStopStoryboard, w, cx);
            }),
            theme,
        ))
        .child(setting_row(
            "Rough cut",
            Some("Pause after the first full draft cut is assembled.".into()),
            bool_toggle_control("stop-rough-cut", s.stop_on_rough_cut, theme, fonts, move |w, cx| {
                on_rc(SettingsEvent::ToggleStopRoughCut, w, cx);
            }),
            theme,
        ))
        .child(setting_row(
            "Color",
            Some("Pause after color finish and grade changes.".into()),
            bool_toggle_control("stop-color", s.stop_on_color, theme, fonts, move |w, cx| {
                on_col(SettingsEvent::ToggleStopColor, w, cx);
            }),
            theme,
        ))
        .child(setting_row(
            "Sound",
            Some("Pause after music and sound effects are placed.".into()),
            bool_toggle_control("stop-sound", s.stop_on_sound, theme, fonts, move |w, cx| {
                on_snd(SettingsEvent::ToggleStopSound, w, cx);
            }),
            theme,
        ))
        .child(setting_row(
            "Approval prompts",
            Some("Questions and permission asks appear inside kino on the stage.".into()),
            badge_chip("Ask in app", ChipTone::Ok, theme, fonts),
            theme,
        ))
}

fn render_export_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let is_apple = s.export_encoder.eq_ignore_ascii_case("Apple hardware");
    let on_apple = on_event.clone();
    let on_cpu = on_event.clone();

    let encoder_toggle = segmented_control(
        vec![
            segment_item("enc-apple", "Apple hardware", is_apple, theme).on_click(
                move |_, window, cx| {
                    on_apple(
                        SettingsEvent::SetExportEncoder("Apple hardware".to_string()),
                        window,
                        cx,
                    );
                },
            ),
            segment_item("enc-cpu", "Software (CPU)", !is_apple, theme).on_click(
                move |_, window, cx| {
                    on_cpu(
                        SettingsEvent::SetExportEncoder("Software (CPU)".to_string()),
                        window,
                        cx,
                    );
                },
            ),
        ],
        theme,
    );

    let mut presets = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(Geometry::GAP));
    for preset in EXPORT_PRESETS {
        let active = s.export_preset == preset;
        let on_pick = on_event.clone();
        presets = presets.child(
            compact_button(
                SharedString::from(format!("export-preset-{preset}")),
                preset,
                active,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_pick(SettingsEvent::SetExportPreset(preset.to_string()), window, cx);
            }),
        );
    }

    let engine_chip = if s.engine_ready {
        badge_chip("Ready", ChipTone::Ok, theme, fonts)
    } else {
        badge_chip("Setup needed", ChipTone::Error, theme, fonts)
    };

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(section_heading("Export and render", theme, fonts))
        .child(setting_row(
            "Video encoder",
            Some("Choose fast Apple hardware encoding or Software (CPU) encoding.".into()),
            encoder_toggle,
            theme,
        ))
        .child(setting_row(
            "Default format",
            Some("Format used when you click Render or press r.".into()),
            presets,
            theme,
        ))
        .child(setting_row(
            "Video and GIF engine",
            Some("Bundled media engine for preview frames and final exports.".into()),
            engine_chip,
            theme,
        ))
}

fn render_storage_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let on_reveal = on_event.clone();
    let on_clear = on_event;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(section_heading("Storage", theme, fonts))
        .child(setting_row(
            "Data folder",
            Some(s.storage_path.clone().into()),
            compact_button("storage-reveal", "Reveal in Finder", false, theme).on_click(
                move |_, window, cx| {
                    on_reveal(SettingsEvent::RevealStorageInFinder, window, cx);
                },
            ),
            theme,
        ))
        .child(setting_row(
            "Cache usage",
            Some("Preview frames and thumbnails stay within bounded disk limits.".into()),
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(badge_chip(
                    s.storage_used_label.clone(),
                    ChipTone::Neutral,
                    theme,
                    fonts,
                ))
                .child(
                    compact_button("storage-clear", "Clear caches", false, theme).on_click(
                        move |_, window, cx| {
                            on_clear(SettingsEvent::ClearCaches, window, cx);
                        },
                    ),
                ),
            theme,
        ))
}

fn render_updates_section<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let on_auto = on_event.clone();
    let on_check = on_event.clone();
    let on_download = on_event.clone();
    let on_restart = on_event;

    let action_row = if let Some(ver) = &s.update_ready_version {
        setting_row(
            format!("Update {ver} available"),
            Some("kino never downloads or restarts silently. Choose when to update.".into()),
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(Geometry::GAP))
                .child(
                    compact_button("updates-download", "Download update", false, theme).on_click(
                        move |_, window, cx| {
                            on_download(SettingsEvent::DownloadUpdate, window, cx);
                        },
                    ),
                )
                .child(
                    solid_button("updates-restart", "Restart to update", false, theme).on_click(
                        move |_, window, cx| {
                            on_restart(SettingsEvent::RestartToUpdate, window, cx);
                        },
                    ),
                ),
            theme,
        )
    } else {
        setting_row(
            "Release status",
            Some("kino checks only when allowed and always asks before installing.".into()),
            compact_button("updates-check", "Check for updates", false, theme).on_click(
                move |_, window, cx| {
                    on_check(SettingsEvent::CheckForUpdates, window, cx);
                },
            ),
            theme,
        )
    };

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(section_heading("Updates", theme, fonts))
        .child(setting_row(
            "Current version",
            Some("Native macOS build.".into()),
            badge_chip(format!("v{}", state.app_version), ChipTone::Neutral, theme, fonts),
            theme,
        ))
        .child(setting_row(
            "Automatic update checks",
            Some("Check for new releases on launch. Downloads always wait for your click.".into()),
            bool_toggle_control(
                "updates-auto-check",
                s.auto_check_updates,
                theme,
                fonts,
                move |w, cx| on_auto(SettingsEvent::ToggleAutoCheckUpdates, w, cx),
            ),
            theme,
        ))
        .child(action_row)
}

fn bool_toggle_control<F>(
    id: &'static str,
    enabled: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_toggle: F,
) -> Div
where
    F: Fn(&mut Window, &mut App) + 'static,
{
    let chip = if enabled {
        badge_chip("On", ChipTone::Ok, theme, fonts)
    } else {
        badge_chip("Off", ChipTone::Neutral, theme, fonts)
    };
    let label = if enabled { "Turn off" } else { "Turn on" };

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(chip)
        .child(
            compact_button(id, label, enabled, theme).on_click(move |_, window, cx| {
                on_toggle(window, cx);
            }),
        )
}
