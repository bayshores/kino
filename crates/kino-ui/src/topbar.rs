//! Topbar chrome (`TOPBAR_H = 52px`) for kino's consolidated GPUI workspace.
//!
//! Zero page or tab words appear in the topbar. Every control reuses shared `theme.rs`
//! and `components.rs` sizes, fixed-contrast inks (`on_yellow`, `on_who`), and responsive
//! width thresholds so no button ever clips or wraps at any breakpoint.

use gpui::{AnyElement, Div, FontWeight, Hsla, Stateful, div, prelude::*, px, relative};

use crate::components::{ChipTone, badge_chip, solid_button, top_button};
use crate::state::{
    ActiveRender, AppScreen, AppState, GoProjects, GoSettings, GoYourVideo, OverlayState,
    StageMode, StartRender, ToggleDrawer, ToggleFollowAgent, ToggleTheme, ToggleTimeline,
    format_agent_label,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode};

/// Renders the fixed-height (`52px`) topbar with macOS traffic-light clearance.
pub fn render_topbar(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
) -> AnyElement {
    render_topbar_with_fullscreen(state, theme, fonts, window_w, false)
}

/// Renders the fixed-height (`52px`) topbar with explicit fullscreen clearance control.
pub fn render_topbar_with_fullscreen(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    fullscreen: bool,
) -> AnyElement {
    let left_pad = Geometry::mac_left_pad_for_width(window_w, fullscreen);
    let right_pad = Geometry::gutter_for_width(window_w);
    let tight = window_w < 1100.0;
    let compact = window_w < Geometry::BREAKPOINT_COMPACT_TOPBAR;
    let narrow = window_w < Geometry::BREAKPOINT_MEDIUM;
    let gap = if tight { 4.0 } else { Geometry::GAP };

    let is_new_video =
        state.screen == AppScreen::YourVideo && state.stage_mode == StageMode::NewVideo;
    let is_secondary = state.screen != AppScreen::YourVideo;

    let left = render_left_cluster(
        state,
        theme,
        fonts,
        narrow,
        compact,
        is_new_video,
        is_secondary,
        gap,
    );

    let center = (!is_new_video && !is_secondary && !tight && state.show_crew_bar())
        .then(|| render_crew_chips(state, theme, fonts));

    let right = if is_new_video {
        render_new_video_right(state, theme, window_w, gap)
    } else if is_secondary {
        render_secondary_right(state, theme, fonts, window_w, tight, gap)
    } else {
        render_editing_right(state, theme, fonts, window_w, tight, compact, narrow, gap)
    };

    let mut bar = div()
        .w_full()
        .h(px(Geometry::TOPBAR_H))
        .flex_shrink_0()
        .pl(px(left_pad))
        .pr(px(right_pad))
        .bg(theme.bg0)
        .border_b_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(if tight { 6.0 } else { 10.0 }))
        .overflow_hidden()
        .child(left);

    if let Some(center_el) = center {
        bar = bar.child(center_el);
    }

    bar.child(right).into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_left_cluster(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    narrow: bool,
    compact: bool,
    is_new_video: bool,
    is_secondary: bool,
    gap: f32,
) -> Div {
    let mut left = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(if narrow { 6.0 } else { gap + 2.0 }))
        .min_w(px(0.0))
        .flex_shrink_0()
        .child(
            div()
                .id("topbar-brand")
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_BRAND))
                .font_weight(FontWeight::EXTRA_BOLD)
                .text_color(theme.fg0)
                .whitespace_nowrap()
                .cursor_pointer()
                .on_click(|_, window, cx| window.dispatch_action(Box::new(GoYourVideo), cx))
                .child("kino"),
        );

    if !narrow && !state.app_version.is_empty() {
        left = left.child(badge_chip(
            state.app_version.clone(),
            ChipTone::Neutral,
            theme,
            fonts,
        ));
    }

    if is_secondary {
        let back = top_button("topbar-your-video", "Your video", false, theme)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(GoYourVideo), cx));
        left = left.child(back);
    } else if !is_new_video || !state.projects.is_empty() {
        let max_w = if narrow {
            104.0
        } else if compact {
            128.0
        } else {
            176.0
        };
        let label = if is_new_video {
            "Projects".to_string()
        } else {
            state.project.title.clone()
        };
        let active = matches!(state.overlay, OverlayState::ProjectSwitcher);
        left = left.child(render_project_switcher(label, max_w, active, theme));
    }

    left
}

fn render_project_switcher(
    title: String,
    max_w: f32,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let border = if active { theme.accent } else { theme.line };
    let bg = if active { theme.bg2 } else { theme.bg0 };
    let hover_bg = if active { theme.bg2 } else { theme.bg1 };

    div()
        .id("topbar-project-switcher")
        .h(px(Geometry::BTN_H))
        .max_w(px(max_w))
        .px(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_color(theme.fg0)
        .text_size(px(Geometry::TEXT_BODY))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(|_, window, cx| window.dispatch_action(Box::new(GoProjects), cx))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(title),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg1)
                .child("v"),
        )
}

fn render_crew_chips(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let total = state.crew.len();
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP))
        .overflow_hidden();

    for member in state.crew.iter().take(4) {
        let label = format_agent_label(member.index, total);
        row = row.child(badge_chip(
            label,
            ChipTone::Agent(member.index),
            theme,
            fonts,
        ));
    }

    row
}

fn render_new_video_right(state: &AppState, theme: &KinoTheme, window_w: f32, gap: f32) -> Div {
    let settings_active = matches!(state.screen, AppScreen::Settings(_));
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(gap))
        .flex_shrink_0()
        .child(render_settings_icon(settings_active, window_w, theme))
        .child(render_theme_icon(theme, window_w))
}

fn render_secondary_right(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    tight: bool,
    gap: f32,
) -> Div {
    let settings_active = matches!(state.screen, AppScreen::Settings(_));
    let mut right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(gap))
        .flex_shrink_0();

    if let Some(render) = &state.voice.active_render {
        right = right.child(render_export_button(Some(render), tight, theme, fonts));
    }

    right
        .child(render_settings_icon(settings_active, window_w, theme))
        .child(render_theme_icon(theme, window_w))
}

#[allow(clippy::too_many_arguments)]
fn render_editing_right(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    tight: bool,
    compact: bool,
    narrow: bool,
    gap: f32,
) -> Div {
    let mut right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(gap))
        .flex_shrink_0();

    if !tight && let Some(ver) = &state.settings.update_ready_version {
        right = right.child(badge_chip(
            format!("Update {ver}"),
            ChipTone::Yellow,
            theme,
            fonts,
        ));
    }

    if !tight && let Some(ext) = &state.settings.external_agent_label {
        right = right.child(badge_chip(
            format!("{ext} active"),
            ChipTone::Neutral,
            theme,
            fonts,
        ));
    }

    let timeline_btn = if compact {
        icon_slot(
            "topbar-timeline",
            state.timeline_open,
            window_w,
            theme,
            timeline_glyph(theme.fg0),
        )
    } else {
        top_button("topbar-timeline", "Timeline", state.timeline_open, theme)
    }
    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleTimeline), cx));

    let chat_active = state.drawer_open && !state.drawer_idle_rail;
    let chat_btn = if compact {
        icon_slot(
            "topbar-chat",
            chat_active,
            window_w,
            theme,
            chat_glyph(theme.fg0),
        )
    } else {
        top_button("topbar-chat", "Chat", chat_active, theme)
    }
    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleDrawer), cx));

    right = right
        .child(timeline_btn)
        .child(chat_btn)
        .child(render_follow_button(state.follow_agent, narrow, theme));

    if state.recording {
        right = right.child(badge_chip("REC", ChipTone::Rec, theme, fonts));
    }

    let share_active = matches!(state.overlay, OverlayState::Share);
    let settings_active = matches!(state.screen, AppScreen::Settings(_));

    right
        .child(render_hold_button(state.held, compact, window_w, theme))
        .child(icon_slot(
            "topbar-share",
            share_active,
            window_w,
            theme,
            share_glyph(theme.fg0),
        ))
        .child(render_settings_icon(settings_active, window_w, theme))
        .child(render_theme_icon(theme, window_w))
        .child(render_export_button(
            state.voice.active_render.as_ref(),
            tight,
            theme,
            fonts,
        ))
}

fn render_follow_button(checked: bool, narrow: bool, theme: &KinoTheme) -> Stateful<Div> {
    let border = if checked { theme.accent } else { theme.line };
    let bg = if checked { theme.bg2 } else { theme.bg0 };
    let hover_bg = if checked { theme.bg2 } else { theme.bg1 };
    let label = if narrow { "Follow" } else { "Follow agent" };

    let checkbox = if checked {
        div()
            .w(px(14.0))
            .h(px(14.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.yellow)
            .border_1()
            .border_color(theme.yellow)
            .text_color(theme.on_yellow)
            .text_size(px(10.0))
            .font_weight(FontWeight::BOLD)
            .child("✓")
    } else {
        div()
            .w(px(14.0))
            .h(px(14.0))
            .flex_shrink_0()
            .bg(theme.well)
            .border_1()
            .border_color(theme.line)
    };

    div()
        .id("topbar-follow-agent")
        .h(px(Geometry::BTN_H))
        .px(px(if narrow { 8.0 } else { 10.0 }))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_color(theme.fg0)
        .text_size(px(if narrow {
            Geometry::TEXT_CONTROL_COMPACT
        } else {
            Geometry::TEXT_BODY
        }))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleFollowAgent), cx))
        .child(label)
        .child(checkbox)
}

fn render_hold_button(
    held: bool,
    compact: bool,
    window_w: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    if held {
        let btn = div()
            .id("topbar-hold")
            .h(px(Geometry::BTN_H))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .bg(theme.yellow)
            .border_1()
            .border_color(theme.yellow)
            .text_color(theme.on_yellow)
            .text_size(px(Geometry::TEXT_BODY))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(|s| s.opacity(0.92));

        if compact {
            btn.w(px(Geometry::icon_btn_w_for_width(window_w)))
                .child(hold_glyph(theme.on_yellow))
        } else {
            btn.px(px(10.0)).child("Hold")
        }
    } else if compact {
        icon_slot("topbar-hold", false, window_w, theme, hold_glyph(theme.fg0))
    } else {
        top_button("topbar-hold", "Hold", false, theme)
    }
}

fn render_export_button(
    active_render: Option<&ActiveRender>,
    tight: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Stateful<Div> {
    if let Some(render) = active_render {
        let pct = render.progress_pct.min(100);
        let label = if tight {
            format!("{pct}%")
        } else {
            format!("Render {pct}%")
        };
        let fill = (pct as f32 / 100.0).clamp(0.0, 1.0);

        div()
            .id("topbar-render")
            .relative()
            .h(px(Geometry::BTN_H))
            .min_w(px(if tight { 60.0 } else { 104.0 }))
            .px(px(12.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .bg(theme.solid)
            .border_1()
            .border_color(theme.solid)
            .text_color(theme.on_solid)
            .font_family(fonts.mono.clone())
            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(StartRender), cx))
            .child(label)
            .child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .bottom(px(0.0))
                    .h(px(3.0))
                    .w(relative(fill))
                    .bg(theme.yellow),
            )
    } else {
        solid_button("topbar-render", "Render", false, theme)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(StartRender), cx))
    }
}

fn render_settings_icon(active: bool, window_w: f32, theme: &KinoTheme) -> Stateful<Div> {
    icon_slot(
        "topbar-settings",
        active,
        window_w,
        theme,
        settings_glyph(theme.fg0),
    )
    .on_click(|_, window, cx| window.dispatch_action(Box::new(GoSettings), cx))
}

fn render_theme_icon(theme: &KinoTheme, window_w: f32) -> Stateful<Div> {
    icon_slot(
        "topbar-theme",
        false,
        window_w,
        theme,
        theme_glyph(theme.mode, theme.fg0),
    )
    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleTheme), cx))
}

fn icon_slot(
    id: &'static str,
    active: bool,
    window_w: f32,
    theme: &KinoTheme,
    glyph: Div,
) -> Stateful<Div> {
    let border = if active { theme.accent } else { theme.line };
    let bg = if active { theme.bg2 } else { theme.bg0 };
    let hover_bg = if active { theme.bg2 } else { theme.bg1 };

    div()
        .id(id)
        .w(px(Geometry::icon_btn_w_for_width(window_w)))
        .h(px(Geometry::BTN_H))
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(glyph)
}

fn timeline_glyph(color: Hsla) -> Div {
    div()
        .w(px(14.0))
        .h(px(12.0))
        .flex()
        .flex_col()
        .justify_between()
        .child(div().w(px(10.0)).h(px(2.0)).bg(color))
        .child(div().ml(px(3.0)).w(px(11.0)).h(px(2.0)).bg(color))
        .child(div().w(px(8.0)).h(px(2.0)).bg(color))
}

fn chat_glyph(color: Hsla) -> Div {
    div()
        .w(px(14.0))
        .h(px(11.0))
        .border_1()
        .border_color(color)
        .p(px(2.0))
        .flex()
        .flex_col()
        .justify_between()
        .child(div().w_full().h(px(1.5)).bg(color))
        .child(div().w(px(6.0)).h(px(1.5)).bg(color))
}

fn hold_glyph(color: Hsla) -> Div {
    div()
        .w(px(10.0))
        .h(px(12.0))
        .flex()
        .flex_row()
        .justify_between()
        .child(div().w(px(3.0)).h_full().bg(color))
        .child(div().w(px(3.0)).h_full().bg(color))
}

fn share_glyph(color: Hsla) -> Div {
    div()
        .w(px(12.0))
        .h(px(12.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .child(div().w(px(2.0)).h(px(7.0)).bg(color))
        .child(
            div()
                .w(px(12.0))
                .h(px(4.0))
                .border_l_1()
                .border_r_1()
                .border_b_1()
                .border_color(color),
        )
}

fn settings_glyph(color: Hsla) -> Div {
    let slider = |left: f32, right_flex: bool| {
        let mut r = div().w_full().h(px(2.0)).flex().flex_row().items_center();
        if right_flex {
            r = r
                .child(div().w(px(left)).h(px(2.0)).bg(color))
                .child(div().w(px(4.0)).h(px(4.0)).bg(color))
                .child(div().flex_1().h(px(2.0)).bg(color));
        } else {
            r = r
                .child(div().flex_1().h(px(2.0)).bg(color))
                .child(div().w(px(4.0)).h(px(4.0)).bg(color))
                .child(div().w(px(left)).h(px(2.0)).bg(color));
        }
        r
    };
    div()
        .w(px(14.0))
        .h(px(12.0))
        .flex()
        .flex_col()
        .justify_between()
        .child(slider(4.0, true))
        .child(slider(3.0, false))
}

fn theme_glyph(mode: ThemeMode, color: Hsla) -> Div {
    let left_fill = mode == ThemeMode::Dark;
    let half = |filled: bool| {
        let mut d = div().w(px(6.0)).h_full();
        if filled {
            d = d.bg(color);
        }
        d
    };
    div()
        .w(px(14.0))
        .h(px(14.0))
        .rounded_full()
        .border_1()
        .border_color(color)
        .overflow_hidden()
        .flex()
        .flex_row()
        .child(half(left_fill))
        .child(half(!left_fill))
}
