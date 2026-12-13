//! Reusable GPUI UI primitives enforcing kino's exact shared geometry and color tokens.
//!
//! Screen modules should compose these helpers instead of inventing ad-hoc pixel heights,
//! border weights, or theme-dependent ink colors.

use gpui::{
    AnyElement, Div, ElementId, FontWeight, SharedString, Stateful, div, hsla, prelude::*, px,
};

use crate::state::VoiceState;
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode};

/// Semantic chip tone for `badge_chip`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipTone {
    Neutral,
    /// Brand `#f7d417` yellow fill paired with fixed `#121212` ink (`theme.on_yellow`).
    Yellow,
    Ok,
    Error,
    /// Active screen recording pill (`#f0281c` fill + `#ffffff` ink).
    Rec,
    /// Multi-agent identity badge paired with fixed `#121212` ink (`theme.on_who`).
    Agent(usize),
}

/// Standard topbar / toolbar worded button (`BTN_H = 34px`).
pub fn top_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let border = if active { theme.accent } else { theme.line };
    let bg = if active { theme.bg2 } else { theme.bg0 };
    let hover_bg = if active { theme.bg2 } else { theme.bg1 };

    div()
        .id(id)
        .h(px(Geometry::BTN_H))
        .px(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_color(theme.fg0)
        .text_size(px(Geometry::TEXT_BODY))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(label.into())
}

/// Compact worded button for settings rows and inline actions (`BTN_COMPACT_H = 32px`).
pub fn compact_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let border = if active { theme.accent } else { theme.line };
    let bg = if active { theme.bg2 } else { theme.bg1 };
    let hover_bg = theme.bg2;

    div()
        .id(id)
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_color(theme.fg0)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(label.into())
}

/// High-emphasis solid button (`Render`, primary action). Height is `36px` when `primary` else `34px`.
pub fn solid_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let height = if primary {
        Geometry::BTN_PRIMARY_H
    } else {
        Geometry::BTN_H
    };

    div()
        .id(id)
        .h(px(height))
        .px(px(14.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .bg(theme.solid)
        .border_1()
        .border_color(theme.solid)
        .text_color(theme.on_solid)
        .text_size(px(Geometry::TEXT_BODY))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .child(label.into())
}

/// Brand yellow CTA button (`Pick A`, highlighted confirm). Always pairs `#f7d417` with fixed `#121212` ink.
pub fn yellow_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let height = if primary {
        Geometry::BTN_PRIMARY_H
    } else {
        Geometry::BTN_H
    };

    div()
        .id(id)
        .h(px(height))
        .px(px(14.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .bg(theme.yellow)
        .border_1()
        .border_color(theme.yellow)
        .text_color(theme.on_yellow)
        .text_size(px(Geometry::TEXT_BODY))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .child(label.into())
}

/// Topbar icon-only button (`ICON_BTN_W` responsive width x `BTN_H = 34px`).
pub fn icon_button(
    id: impl Into<ElementId>,
    glyph: impl Into<SharedString>,
    active: bool,
    window_w: f32,
    theme: &KinoTheme,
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
        .text_color(theme.fg0)
        .text_size(px(Geometry::TEXT_BODY))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(glyph.into())
}

/// Single option inside `segmented_control`. Attach `.on_click(...)` before passing into `segmented_control`.
pub fn segment_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let bg = if active {
        theme.solid
    } else {
        hsla(0.0, 0.0, 0.0, 0.0)
    };
    let fg = if active { theme.on_solid } else { theme.fg_mid };
    let hover_bg = if active { theme.solid } else { theme.bg1 };

    div()
        .id(id)
        .h_full()
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_color(fg)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(label.into())
}

/// Hairline-bordered segmented switcher (`Active | Trash`, `Library | References`, `Dark | Light`).
pub fn segmented_control(items: Vec<Stateful<Div>>, theme: &KinoTheme) -> Div {
    let mut container = div()
        .h(px(Geometry::BTN_COMPACT_H))
        .flex()
        .flex_row()
        .items_center()
        .bg(theme.well)
        .border_1()
        .border_color(theme.line);

    for (idx, item) in items.into_iter().enumerate() {
        if idx > 0 {
            container = container.child(hairline_divider(true, true, theme));
        }
        container = container.child(item);
    }

    container
}

/// Standard Settings row (`SETTINGS_ROW_MIN_H = 48px`, label left, control right, bottom `line_soft`).
///
/// Never stacks an eyebrow label above the title; any supporting description sits quietly below.
pub fn setting_row(
    label: impl Into<SharedString>,
    description: Option<SharedString>,
    control: impl IntoElement,
    theme: &KinoTheme,
) -> Div {
    let mut left = div()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(Geometry::TEXT_ROW_TITLE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg0)
                .child(label.into()),
        );

    if let Some(desc) = description
        && !desc.is_empty()
    {
        left = left.child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .text_color(theme.fg1)
                .child(desc),
        );
    }

    div()
        .w_full()
        .min_h(px(Geometry::SETTINGS_ROW_MIN_H))
        .py(px(7.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .border_b_1()
        .border_color(theme.line_soft)
        .child(left)
        .child(div().flex_shrink_0().child(control))
}

/// Compact status chip using `DM Mono` (`11px`). Fixed-fill tones always use fixed contrast inks.
pub fn badge_chip(
    label: impl Into<SharedString>,
    tone: ChipTone,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let (bg, fg, border) = match tone {
        ChipTone::Neutral => (theme.bg1, theme.fg1, theme.line_soft),
        ChipTone::Yellow => (theme.yellow, theme.on_yellow, theme.yellow),
        ChipTone::Ok => (theme.bg1, theme.ok, theme.line_soft),
        ChipTone::Error => (theme.bg1, theme.err, theme.err),
        ChipTone::Rec => (theme.rec, theme.on_rec, theme.rec),
        ChipTone::Agent(idx) => {
            let fill = theme.agent_color(idx);
            (fill, theme.on_who, fill)
        }
    };

    div()
        .px(px(7.0))
        .py(px(2.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .border_1()
        .border_color(border)
        .font_family(fonts.mono.clone())
        .text_size(px(Geometry::TEXT_MONO_CHIP))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .child(label.into())
}

/// 1px hairline rule (horizontal or vertical) using `theme.line` or `theme.line_soft`.
pub fn hairline_divider(vertical: bool, soft: bool, theme: &KinoTheme) -> Div {
    let color = if soft { theme.line_soft } else { theme.line };
    if vertical {
        div().w(px(1.0)).h_full().flex_shrink_0().bg(color)
    } else {
        div().h(px(1.0)).w_full().flex_shrink_0().bg(color)
    }
}

/// Architectural Screening card or Tahoe frosted glass panel (with Reduce Transparency fallback).
pub fn card_panel(theme: &KinoTheme, glass: bool) -> Div {
    if glass {
        div()
            .bg(theme.glass_surface)
            .border_1()
            .border_color(theme.glass_border)
            .rounded(px(Geometry::RADIUS_GLASS))
            .p(px(Geometry::INSET))
    } else {
        div()
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.line)
            .p(px(Geometry::INSET))
    }
}

/// Under-stage agent voice line locked strictly to the video frame's left and right edges.
///
/// Working state: yellow text in dark mode, `#121212` black text on `#f7d417` yellow fill in light mode.
/// Idle state: small, quiet `fg_mid` text with no yellow highlight box.
pub fn voice_banner(
    voice: &VoiceState,
    window_w: f32,
    compact: bool,
    trailing: Option<AnyElement>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let min_h = if compact {
        Geometry::VOICE_MIN_H_COMPACT
    } else {
        Geometry::VOICE_MIN_H
    };

    let active_text = if let Some(render) = &voice.active_render {
        format!("Rendering {} {}%", render.format_label, render.progress_pct)
    } else if let Some(confirm) = &voice.inline_confirm_prompt {
        confirm.clone()
    } else {
        voice.headline.clone()
    };

    let is_highlighted =
        voice.working || voice.active_render.is_some() || voice.inline_confirm_prompt.is_some();

    let message_el = if is_highlighted {
        let mut line = div()
            .font_family(fonts.display.clone())
            .text_size(px(Geometry::voice_working_size_for_width(window_w)))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.voice)
            .bg(theme.voice_bg);

        if theme.mode == ThemeMode::Light {
            line = line.px(px(8.0)).py(px(2.0));
        }

        line.child(active_text)
    } else {
        div()
            .font_family(fonts.display.clone())
            .text_size(px(Geometry::TEXT_VOICE_IDLE))
            .font_weight(FontWeight::NORMAL)
            .text_color(theme.fg_mid)
            .child(active_text)
    };

    let mut row = div()
        .w_full()
        .min_h(px(min_h))
        .pt(px(8.0))
        .pb(px(4.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_row()
                .items_center()
                .child(message_el),
        );

    if let Some(right) = trailing {
        row = row.child(div().flex_shrink_0().flex().items_center().gap(px(Geometry::GAP)).child(right));
    }

    row
}

/// Exact `18px` timeline layer row shell with sticky left name column and single hairline divider.
pub fn timeline_row_shell(
    label: impl Into<SharedString>,
    label_w: f32,
    selected: bool,
    track_content: impl IntoElement,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let name_bg = if selected { theme.bg2 } else { theme.well };
    let name_fg = if selected { theme.fg0 } else { theme.fg_mid };
    let lane_bg = if selected { theme.bg1 } else { theme.well };

    div()
        .w_full()
        .h(px(Geometry::TIMELINE_ROW_H))
        .flex()
        .flex_row()
        .items_center()
        .border_b_1()
        .border_color(theme.line_soft)
        .child(
            div()
                .w(px(label_w))
                .h_full()
                .flex_shrink_0()
                .px(px(8.0))
                .flex()
                .items_center()
                .bg(name_bg)
                .border_r_1()
                .border_color(theme.line)
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(name_fg)
                .overflow_hidden()
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(label.into()),
                ),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .relative()
                .bg(lane_bg)
                .overflow_hidden()
                .child(track_content),
        )
}

/// Horizontal `7px` duration bar placed inside `timeline_row_shell`'s track lane.
pub fn timeline_bar(
    left_px: f32,
    width_px: f32,
    active: bool,
    agent_index: Option<usize>,
    theme: &KinoTheme,
) -> Div {
    let color = if let Some(idx) = agent_index {
        theme.agent_color(idx)
    } else if active {
        theme.bar_active
    } else {
        theme.bar
    };

    div()
        .absolute()
        .top(px(Geometry::TIMELINE_BAR_TOP))
        .left(px(left_px.max(0.0)))
        .w(px(width_px.max(4.0)))
        .h(px(Geometry::TIMELINE_BAR_H))
        .bg(color)
}
