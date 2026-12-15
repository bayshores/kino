//! Partitioned Floating Tahoe Liquid Glass Topbar (`TOPBAR_H = 52px`).
//!
//! No continuous full-width bar, no `alpha v...` clutter, no shifting utility icons:
//! - Left (pixel-locked across all screens): Traffic-light glass capsule + `[kino  Context  v]` pod.
//! - Center (Your Video only): Floating Liquid Glass pod with 4 bespoke geometric symbol controls
//!   (`Pause agent`, `Follow edits`, `Open timeline`, `Show notes`) that smoothly morph wider on
//!   hover to reveal plain-English labels directly inside the button.
//! - Right (pixel-locked): `[Studio] [Stage Edition]` on Home or `[Export]` on Your Video +
//!   pixel-locked `[Theme | Settings]` glass pod on every screen.

use gpui::{
    AnyElement, App, Div, FontWeight, MouseButton, SharedString, Stateful, Window, div, hsla,
    linear_color_stop, linear_gradient, prelude::*, px, relative,
};

use crate::components::{
    ChipTone, CrystalTone, badge_chip, chevron_down_mark, crystal_button, director_notes_mark,
    export_gate_mark, follow_reticle_mark, glass_shadows, liquid_glass_pod, morphing_glass_control,
    pause_blades_mark, settings_sliders_mark, stage_edition_mark, theme_half_mark,
    timeline_tracks_mark,
};
use crate::new_video::load_stage_theme_assets_by_id;
use crate::state::{
    ActiveRender, AppScreen, AppState, GoProjects, GoSettings, GoStudioLibrary, GoYourVideo,
    OverlayState, StageBackgroundMode, StageMode, StartRender, ToggleDrawer, ToggleFollowAgent,
    ToggleTheme, ToggleTimeline, format_agent_label,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Live animated hover-morph weights `[0.0, 1.0]` for the 4 center controls on `Your Video`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TopbarHoverState {
    pub pause: f32,
    pub follow: f32,
    pub timeline: f32,
    pub notes: f32,
}

/// Interactive events emitted by clickable/hoverable controls inside the Topbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TopbarEvent {
    GoYourVideo,
    GoProjects,
    OpenStudio,
    ToggleProjectSwitcher,
    ToggleTimeline,
    ToggleDrawer,
    ToggleFollowAgent,
    ToggleHold,
    ToggleShare,
    OpenSettings,
    OpenAppearanceSettings,
    CycleStageEdition,
    OpenUpdates,
    OpenCrewActivity,
    ToggleTheme,
    ToggleRenderMenu,
    OpenRenders,
    StopRecording,
    OpenNeeds,
    HoverControl(&'static str, bool),
}

/// Renders the fixed-height (`52px`) topbar with macOS traffic-light clearance.
pub fn render_topbar(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
) -> AnyElement {
    render_topbar_with_fullscreen(state, theme, fonts, window_w, false)
}

/// Renders the fixed-height (`52px`) topbar with explicit fullscreen clearance control
/// and default GPUI action dispatch.
pub fn render_topbar_with_fullscreen(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    fullscreen: bool,
) -> AnyElement {
    render_topbar_with(
        state,
        theme,
        fonts,
        window_w,
        fullscreen,
        |event, window, cx| match event {
            TopbarEvent::GoYourVideo => window.dispatch_action(Box::new(GoYourVideo), cx),
            TopbarEvent::GoProjects | TopbarEvent::ToggleProjectSwitcher => {
                window.dispatch_action(Box::new(GoProjects), cx);
            }
            TopbarEvent::OpenStudio => window.dispatch_action(Box::new(GoStudioLibrary), cx),
            TopbarEvent::ToggleTimeline => window.dispatch_action(Box::new(ToggleTimeline), cx),
            TopbarEvent::ToggleDrawer
            | TopbarEvent::OpenCrewActivity
            | TopbarEvent::OpenNeeds
            | TopbarEvent::OpenRenders => {
                window.dispatch_action(Box::new(ToggleDrawer), cx);
            }
            TopbarEvent::ToggleFollowAgent => {
                window.dispatch_action(Box::new(ToggleFollowAgent), cx);
            }
            TopbarEvent::OpenSettings
            | TopbarEvent::OpenAppearanceSettings
            | TopbarEvent::OpenUpdates => {
                window.dispatch_action(Box::new(GoSettings), cx);
            }
            TopbarEvent::ToggleTheme => window.dispatch_action(Box::new(ToggleTheme), cx),
            TopbarEvent::ToggleRenderMenu => window.dispatch_action(Box::new(StartRender), cx),
            TopbarEvent::ToggleHold
            | TopbarEvent::ToggleShare
            | TopbarEvent::CycleStageEdition
            | TopbarEvent::StopRecording
            | TopbarEvent::HoverControl(_, _) => {}
        },
    )
}

/// Renders the fixed-height (`52px`) partitioned topbar routing clicks through `on_event`.
pub fn render_topbar_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    fullscreen: bool,
    on_event: F,
) -> AnyElement
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    render_topbar_interactive(
        state,
        theme,
        fonts,
        window_w,
        fullscreen,
        TopbarHoverState::default(),
        on_event,
    )
}

/// Renders the partitioned Floating Liquid Glass topbar with smooth morphing hover weights.
pub fn render_topbar_interactive<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    fullscreen: bool,
    hover: TopbarHoverState,
    on_event: F,
) -> AnyElement
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let left_pad = Geometry::mac_left_pad_for_width(window_w, fullscreen);
    let right_pad = Geometry::gutter_for_width(window_w);
    let tight = window_w < 1080.0;
    let compact = window_w < 920.0;
    let narrow = window_w < Geometry::BREAKPOINT_MEDIUM;
    let gap = if tight { 6.0 } else { 8.0 };

    let is_home =
        state.screen == AppScreen::YourVideo && state.stage_mode == StageMode::NewVideo;
    let is_secondary = state.screen != AppScreen::YourVideo;

    let left = render_left_pod(
        state,
        theme,
        fonts,
        narrow,
        compact,
        is_home,
        on_event.clone(),
    );

    let center = if !is_home && !is_secondary {
        Some(render_editing_center_pod(
            state,
            theme,
            fonts,
            tight,
            hover,
            on_event.clone(),
        ))
    } else {
        None
    };

    let right = if is_home {
        render_home_right_pods(state, theme, compact, gap, on_event)
    } else if is_secondary {
        render_secondary_right_pods(state, theme, fonts, tight, gap, on_event)
    } else {
        render_editing_right_pods(state, theme, fonts, tight, gap, on_event)
    };

    // Transparent floating lane: ZERO full-width continuous bar background or bottom rule!
    let mut bar = div()
        .relative()
        .w_full()
        .h(px(Geometry::TOPBAR_H))
        .flex_shrink_0()
        .pl(px(left_pad))
        .pr(px(right_pad))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(if tight { 8.0 } else { 12.0 }))
        .overflow_hidden();

    // Separate macOS Tahoe Liquid Glass traffic-light capsule behind native macOS window controls.
    if !fullscreen {
        bar = bar.child(
            liquid_glass_pod(theme, 999.0)
                .absolute()
                .left(px(10.0))
                .top(px(9.0))
                .w(px(74.0))
                .px(px(0.0)),
        );
    }

    bar = bar.child(left);

    if let Some(center_el) = center {
        bar = bar.child(center_el);
    }

    bar.child(right).into_any_element()
}

/// Left floating Liquid Glass pod: `[kino   Context  v]` (pixel-locked across every screen).
#[allow(clippy::too_many_arguments)]
fn render_left_pod<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    narrow: bool,
    compact: bool,
    is_home: bool,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let context_label = match state.screen {
        AppScreen::YourVideo if is_home => {
            if state.home_vault_open {
                "Videos".to_string()
            } else {
                "Home".to_string()
            }
        }
        AppScreen::YourVideo => state.project.title.clone(),
        AppScreen::Projects => "Videos".to_string(),
        AppScreen::Studio(_) => "Studio".to_string(),
        AppScreen::Settings(_) => "Settings".to_string(),
    };

    let max_w = if narrow {
        98.0
    } else if compact {
        130.0
    } else {
        180.0
    };

    let on_brand = on_event.clone();
    let switcher_active = matches!(state.overlay, OverlayState::ProjectSwitcher);

    liquid_glass_pod(theme, 999.0)
        .px(px(11.0))
        .gap(px(6.0))
        .flex_shrink_0()
        .child(
            div()
                .id("topbar-brand")
                .font_family(fonts.display.clone())
                .text_size(px(15.0))
                .font_weight(FontWeight::EXTRA_BOLD)
                .text_color(theme.fg0)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.opacity(0.84))
                .on_click(move |_, window, cx| on_brand(TopbarEvent::GoProjects, window, cx))
                .child("kino"),
        )
        .child(render_context_switcher(
            context_label,
            max_w,
            switcher_active,
            theme,
            on_event,
        ))
}

fn render_context_switcher<F>(
    title: String,
    max_w: f32,
    active: bool,
    theme: &KinoTheme,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let bg = if active {
        theme.dock_pill_active
    } else {
        hsla(0.0, 0.0, 0.0, 0.0)
    };
    let hover_bg = theme.dock_pill_hover;

    div()
        .id("topbar-project-switcher")
        .h(px(26.0))
        .max_w(px(max_w))
        .px(px(8.0))
        .rounded(px(999.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .bg(bg)
        .text_color(theme.fg_mid)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, window, cx| on_event(TopbarEvent::ToggleProjectSwitcher, window, cx))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(title),
        )
        .child(chevron_down_mark(theme.fg1))
}

/// Center floating Liquid Glass pod on `Your Video`:
/// Bespoke geometric symbols that smoothly morph wider on hover to reveal plain-English labels.
fn render_editing_center_pod<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    tight: bool,
    hover: TopbarHoverState,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let pause_label = if state.held {
        "Resume agent"
    } else {
        "Pause agent"
    };
    let pause_tone = if state.held {
        CrystalTone::Amber
    } else {
        CrystalTone::Neutral
    };
    let pause_icon_color = if state.held { theme.redo_ink } else { theme.fg0 };
    let on_pause_click = on_event.clone();
    let on_pause_hover = on_event.clone();
    // Always keep Resume agent visibly expanded when paused so the user immediately sees why it paused.
    let pause_morph = if state.held { 1.0 } else { hover.pause };
    let pause_btn = morphing_glass_control(
        "topbar-hold",
        pause_blades_mark(pause_icon_color, state.held).into_any_element(),
        pause_label,
        pause_morph,
        state.held,
        pause_tone,
        82.0,
        theme,
    )
    .on_hover(move |hovered, window, cx| {
        on_pause_hover(TopbarEvent::HoverControl("pause", *hovered), window, cx);
    })
    .on_click(move |_, window, cx| on_pause_click(TopbarEvent::ToggleHold, window, cx));

    let follow_icon_color = if state.follow_agent {
        theme.accent
    } else {
        theme.fg_mid
    };
    let on_follow_click = on_event.clone();
    let on_follow_hover = on_event.clone();
    let follow_btn = morphing_glass_control(
        "topbar-follow-agent",
        follow_reticle_mark(follow_icon_color, state.follow_agent).into_any_element(),
        "Follow edits",
        hover.follow,
        state.follow_agent,
        CrystalTone::Sapphire,
        74.0,
        theme,
    )
    .on_hover(move |hovered, window, cx| {
        on_follow_hover(TopbarEvent::HoverControl("follow", *hovered), window, cx);
    })
    .on_click(move |_, window, cx| on_follow_click(TopbarEvent::ToggleFollowAgent, window, cx));

    let timeline_icon_color = if state.timeline_open {
        theme.fg0
    } else {
        theme.fg_mid
    };
    let timeline_label = if state.timeline_open {
        "Hide timeline"
    } else {
        "Open timeline"
    };
    let on_timeline_click = on_event.clone();
    let on_timeline_hover = on_event.clone();
    let timeline_btn = morphing_glass_control(
        "topbar-timeline",
        timeline_tracks_mark(timeline_icon_color).into_any_element(),
        timeline_label,
        hover.timeline,
        state.timeline_open,
        CrystalTone::Neutral,
        82.0,
        theme,
    )
    .on_hover(move |hovered, window, cx| {
        on_timeline_hover(TopbarEvent::HoverControl("timeline", *hovered), window, cx);
    })
    .on_click(move |_, window, cx| on_timeline_click(TopbarEvent::ToggleTimeline, window, cx));

    let notes_active = state.drawer_open && !state.drawer_idle_rail;
    let notes_icon_color = if notes_active { theme.fg0 } else { theme.fg_mid };
    let notes_label = if notes_active {
        "Hide notes"
    } else {
        "Show notes"
    };
    let on_notes_click = on_event.clone();
    let on_notes_hover = on_event.clone();
    let notes_btn = morphing_glass_control(
        "topbar-chat",
        director_notes_mark(notes_icon_color).into_any_element(),
        notes_label,
        hover.notes,
        notes_active,
        CrystalTone::Neutral,
        70.0,
        theme,
    )
    .on_hover(move |hovered, window, cx| {
        on_notes_hover(TopbarEvent::HoverControl("notes", *hovered), window, cx);
    })
    .on_click(move |_, window, cx| on_notes_click(TopbarEvent::ToggleDrawer, window, cx));

    let mut cluster = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            liquid_glass_pod(theme, 999.0)
                .px(px(5.0))
                .gap(px(3.0))
                .child(pause_btn)
                .child(follow_btn)
                .child(timeline_btn)
                .child(notes_btn),
        );

    if !tight && state.show_crew_bar() {
        cluster = cluster.child(render_crew_chips(state, theme, fonts, on_event));
    }

    cluster
}

fn render_crew_chips<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let total = state.crew.len();
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .overflow_hidden();

    for member in state.crew.iter().take(3) {
        let label = format_agent_label(member.index, total);
        let on_chip = on_event.clone();
        row = row.child(
            div()
                .id(SharedString::from(format!("topbar-crew-{}", member.id)))
                .cursor_pointer()
                .on_click(move |_, window, cx| on_chip(TopbarEvent::OpenCrewActivity, window, cx))
                .child(badge_chip(
                    label,
                    ChipTone::Agent(member.index),
                    theme,
                    fonts,
                )),
        );
    }

    row
}

/// Pixel-locked right utility capsule (`[Theme | Settings]`) present on EVERY screen.
fn render_utility_capsule<F>(settings_active: bool, theme: &KinoTheme, on_event: F) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_theme = on_event.clone();
    let on_settings = on_event;
    let hover_bg = theme.dock_pill_hover;
    let settings_bg = if settings_active {
        theme.dock_pill_active
    } else {
        hsla(0.0, 0.0, 0.0, 0.0)
    };
    let settings_border = if settings_active {
        theme.sapphire_rim
    } else {
        hsla(0.0, 0.0, 0.0, 0.0)
    };

    liquid_glass_pod(theme, 999.0)
        .px(px(5.0))
        .gap(px(3.0))
        .child(
            div()
                .id("topbar-theme")
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(999.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .active(|s| s.opacity(0.76))
                .on_click(move |_, window, cx| on_theme(TopbarEvent::ToggleTheme, window, cx))
                .child(theme_half_mark(theme.fg0)),
        )
        .child(
            div()
                .id("topbar-settings")
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(999.0))
                .bg(settings_bg)
                .border_1()
                .border_color(settings_border)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .active(|s| s.opacity(0.76))
                .on_click(move |_, window, cx| on_settings(TopbarEvent::OpenSettings, window, cx))
                .child(settings_sliders_mark(theme.fg0)),
        )
}

/// Right pods on Unified Home: `[Studio] [Stage Edition] [Theme | Settings]`.
fn render_home_right_pods<F>(
    state: &AppState,
    theme: &KinoTheme,
    compact: bool,
    gap: f32,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let settings_active = matches!(state.screen, AppScreen::Settings(_));
    let mut right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(gap))
        .flex_shrink_0();

    if !compact {
        let on_studio = on_event.clone();
        right = right.child(
            crystal_button("topbar-studio", "Studio", CrystalTone::Neutral, Geometry::BTN_H, theme)
                .on_click(move |_, window, cx| on_studio(TopbarEvent::OpenStudio, window, cx)),
        );
    }

    if state.settings.stage_mode != StageBackgroundMode::Plain {
        let assets = load_stage_theme_assets_by_id(&state.settings.stage_theme_id);
        let on_cycle = on_event.clone();
        let on_right_click = on_event.clone();
        right = right.child(
            liquid_glass_pod(theme, 999.0)
                .id("topbar-stage-edition")
                .px(px(12.0))
                .gap(px(6.0))
                .text_color(theme.fg0)
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.opacity(0.92))
                .active(|s| s.opacity(0.8))
                .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                    on_right_click(TopbarEvent::OpenAppearanceSettings, window, cx);
                })
                .on_click(move |ev, window, cx| {
                    if ev.modifiers().alt {
                        on_cycle(TopbarEvent::OpenAppearanceSettings, window, cx);
                    } else {
                        on_cycle(TopbarEvent::CycleStageEdition, window, cx);
                    }
                })
                .child(stage_edition_mark(theme.fg_mid))
                .child(assets.name),
        );
    }

    right.child(render_utility_capsule(settings_active, theme, on_event))
}

/// Right pods on Secondary screens (`Studio`, `Settings`, `Projects`):
/// Keeps `[Theme | Settings]` pixel-locked on the far right, with a quiet crystal return pill
/// left of it so nothing ever shifts position.
fn render_secondary_right_pods<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    tight: bool,
    gap: f32,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let settings_active = matches!(state.screen, AppScreen::Settings(_));
    let mut right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(gap))
        .flex_shrink_0();

    if let Some(render) = &state.voice.active_render {
        right = right.child(render_export_pod(
            Some(render),
            tight,
            theme,
            fonts,
            on_event.clone(),
        ));
    } else {
        let on_back = on_event.clone();
        right = right.child(
            crystal_button(
                "topbar-your-video",
                "Back to stage",
                CrystalTone::Neutral,
                Geometry::BTN_H,
                theme,
            )
            .on_click(move |_, window, cx| on_back(TopbarEvent::GoYourVideo, window, cx)),
        );
    }

    right.child(render_utility_capsule(settings_active, theme, on_event))
}

/// Right pods on `Your Video`: optional Needs / Rec pill + backlit sapphire `[Export]` + `[Theme | Settings]`.
fn render_editing_right_pods<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    tight: bool,
    gap: f32,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let settings_active = matches!(state.screen, AppScreen::Settings(_));
    let mut right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(gap))
        .flex_shrink_0();

    let needs_count = if !state.needs_items.is_empty() {
        state.needs_items.len()
    } else if state.decision.is_some() {
        1
    } else {
        0
    };
    if needs_count > 0 {
        let on_needs = on_event.clone();
        let label = if needs_count == 1 {
            "Needs you".to_string()
        } else {
            format!("Needs you ({needs_count})")
        };
        right = right.child(
            crystal_button("topbar-needs-bar", label, CrystalTone::Amber, Geometry::BTN_H, theme)
                .on_click(move |_, window, cx| on_needs(TopbarEvent::OpenNeeds, window, cx)),
        );
    }

    if state.recording {
        let on_stop_rec = on_event.clone();
        let mins = state.recording_elapsed_secs / 60;
        let secs = state.recording_elapsed_secs % 60;
        right = right.child(
            crystal_button(
                "topbar-recording-stop",
                format!("REC {mins:02}:{secs:02} Stop"),
                CrystalTone::Crimson,
                Geometry::BTN_H,
                theme,
            )
            .font_family(fonts.mono.clone())
            .on_click(move |_, window, cx| on_stop_rec(TopbarEvent::StopRecording, window, cx)),
        );
    }

    right
        .child(render_export_pod(
            state.voice.active_render.as_ref(),
            tight,
            theme,
            fonts,
            on_event.clone(),
        ))
        .child(render_utility_capsule(settings_active, theme, on_event))
}

fn render_export_pod<F>(
    active_render: Option<&ActiveRender>,
    tight: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    if let Some(render) = active_render {
        let pct = render.progress_pct.min(100);
        let label = if tight {
            format!("{pct}%")
        } else {
            format!("Export {pct}%")
        };
        let fill = (pct as f32 / 100.0).clamp(0.0, 1.0);

        div()
            .id("topbar-render")
            .relative()
            .h(px(Geometry::BTN_H))
            .min_w(px(if tight { 64.0 } else { 108.0 }))
            .px(px(14.0))
            .rounded(px(999.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .bg(linear_gradient(
                180.0,
                linear_color_stop(theme.sapphire_top, 0.0),
                linear_color_stop(theme.sapphire_bottom, 1.0),
            ))
            .border_1()
            .border_color(theme.sapphire_rim)
            .shadow(glass_shadows(Some(theme.sapphire_glow), false, theme))
            .text_color(theme.sapphire_ink)
            .font_family(fonts.mono.clone())
            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .hover(|s| s.opacity(0.92))
            .on_click(move |_, window, cx| on_event(TopbarEvent::OpenRenders, window, cx))
            .child(label)
            .child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .bottom(px(0.0))
                    .h(px(3.0))
                    .w(relative(fill))
                    .bg(theme.accent),
            )
    } else {
        div()
            .id("topbar-render")
            .h(px(Geometry::BTN_H))
            .px(px(14.0))
            .rounded(px(999.0))
            .bg(linear_gradient(
                180.0,
                linear_color_stop(theme.sapphire_top, 0.0),
                linear_color_stop(theme.sapphire_bottom, 1.0),
            ))
            .border_1()
            .border_color(theme.sapphire_rim)
            .shadow(glass_shadows(Some(theme.sapphire_glow), false, theme))
            .text_color(theme.sapphire_ink)
            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(7.0))
            .cursor_pointer()
            .hover(|s| s.opacity(0.94))
            .active(|s| s.opacity(0.82))
            .on_click(move |_, window, cx| on_event(TopbarEvent::ToggleRenderMenu, window, cx))
            .child(export_gate_mark(theme.sapphire_ink))
            .child("Export")
    }
}
