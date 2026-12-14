//! Reusable GPUI UI primitives enforcing kino's exact shared geometry and color tokens.
//!
//! Screen modules should compose these helpers instead of inventing ad-hoc pixel heights,
//! border weights, or theme-dependent ink colors.

use gpui::{
    AnyElement, Div, ElementId, FontWeight, Hsla, SharedString, Stateful, div, hsla, prelude::*,
    px,
};

use crate::state::{DockLayout, VoiceState};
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

/// Standard topbar / toolbar worded pill button (`BTN_H = 34px`, Tahoe glass language).
pub fn top_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let border = if active {
        theme.cta_sapphire_border
    } else {
        theme.tahoe_glass_border
    };
    let bg = if active {
        theme.dock_pill_active
    } else {
        theme.tahoe_glass_bg
    };
    let hover_bg = if active {
        theme.dock_pill_active
    } else {
        theme.tahoe_glass_hover
    };

    div()
        .id(id)
        .h(px(Geometry::BTN_H))
        .px(px(12.0))
        .rounded(px(Geometry::RADIUS_PILL))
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
        .active(|s| s.opacity(0.82))
        .child(label.into())
}

/// Compact worded button for inline actions (`BTN_COMPACT_H = 32px`, rounded glass surface).
pub fn compact_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let border = if active {
        theme.cta_sapphire_border
    } else {
        theme.line
    };
    let bg = if active {
        theme.dock_pill_active
    } else {
        theme.dock_pill_bg
    };
    let hover_bg = if active {
        theme.dock_pill_active
    } else {
        theme.dock_pill_hover
    };

    div()
        .id(id)
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(11.0))
        .rounded(px(9.0))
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
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(|s| s.opacity(0.82))
        .child(label.into())
}

/// Optical sapphire primary action button (`Render`, `New video`, `Send`, `Create link`).
/// Never uses flat stark white fills.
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
    let radius = if primary {
        Geometry::RADIUS_PILL
    } else {
        Geometry::RADIUS_CHROME
    };

    div()
        .id(id)
        .h(px(height))
        .px(px(15.0))
        .rounded(px(radius))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .bg(theme.cta_sapphire_bg)
        .border_1()
        .border_color(theme.cta_sapphire_border)
        .text_color(theme.cta_sapphire_fg)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .active(|s| s.opacity(0.80))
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
        .px(px(15.0))
        .rounded(px(Geometry::RADIUS_CHROME))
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
        .active(|s| s.opacity(0.82))
        .child(label.into())
}

/// Topbar icon-only glass button (`ICON_BTN_W` responsive width x `BTN_H = 34px`).
pub fn icon_button(
    id: impl Into<ElementId>,
    glyph: impl Into<SharedString>,
    active: bool,
    window_w: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let border = if active {
        theme.cta_sapphire_border
    } else {
        theme.tahoe_glass_border
    };
    let bg = if active {
        theme.dock_pill_active
    } else {
        theme.tahoe_glass_bg
    };
    let hover_bg = if active {
        theme.dock_pill_active
    } else {
        theme.tahoe_glass_hover
    };

    div()
        .id(id)
        .w(px(Geometry::icon_btn_w_for_width(window_w)))
        .h(px(Geometry::BTN_H))
        .rounded(px(Geometry::RADIUS_PILL))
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
        .active(|s| s.opacity(0.82))
        .child(glyph.into())
}

/// Single option inside `segmented_control`. Uses frosted sapphire-tinted glass pill (never flat white).
pub fn segment_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let bg = if active {
        theme.dock_pill_active
    } else {
        hsla(0.0, 0.0, 0.0, 0.0)
    };
    let border = if active {
        theme.cta_sapphire_border
    } else {
        hsla(0.0, 0.0, 0.0, 0.0)
    };
    let fg = if active { theme.fg0 } else { theme.fg1 };
    let hover_bg = if active {
        theme.dock_pill_active
    } else {
        theme.dock_pill_bg
    };

    div()
        .id(id)
        .h_full()
        .px(px(12.0))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .justify_center()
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
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(label.into())
}

/// Frosted rounded segmented switcher (`Mine | Tests | Trash`, `Library | References`, `Watch | Comment`).
/// Zero 1px internal dividers.
pub fn segmented_control(items: Vec<Stateful<Div>>, theme: &KinoTheme) -> Div {
    let mut container = div()
        .h(px(Geometry::BTN_H))
        .p(px(3.0))
        .gap(px(2.0))
        .rounded(px(Geometry::RADIUS_CHROME))
        .flex()
        .flex_row()
        .items_center()
        .bg(theme.well)
        .border_1()
        .border_color(theme.line);

    for item in items {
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
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(Geometry::RADIUS_PILL))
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

/// Unified Tahoe glass / obsidian card panel (with Reduce Transparency fallback).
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
            .rounded(px(Geometry::RADIUS_CARD))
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
            .max_w_full()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .font_family(fonts.display.clone())
            .text_size(px(Geometry::voice_working_size_for_width(window_w)))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.voice)
            .bg(theme.voice_bg);

        if theme.mode == ThemeMode::Light {
            line = line.px(px(9.0)).py(px(2.0)).rounded(px(8.0));
        }

        line.child(active_text)
    } else {
        div()
            .max_w_full()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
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
        .rounded(px(3.0))
        .bg(color)
}

/// Frosted Tahoe glass pill capsule used in Topbar (`34px` tall, `999px` radius, zero 1px dividers).
pub fn tahoe_glass_capsule(theme: &KinoTheme) -> Div {
    let mut pill = div()
        .h(px(Geometry::BTN_H))
        .rounded(px(999.0))
        .bg(theme.tahoe_glass_bg)
        .border_1()
        .border_color(theme.tahoe_glass_border)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .px(px(6.0));
    if !theme.reduce_transparency {
        pill = pill.relative();
    }
    pill
}

/// Custom 3-bar kinetic signal mark (replaces circular green status dots everywhere).
pub fn agent_signal_mark(color: Hsla) -> Div {
    div()
        .w(px(12.0))
        .h(px(12.0))
        .flex()
        .flex_row()
        .items_end()
        .justify_center()
        .gap(px(2.0))
        .pb(px(1.0))
        .child(div().w(px(2.0)).h(px(4.0)).rounded(px(1.0)).bg(color))
        .child(div().w(px(2.0)).h(px(7.0)).rounded(px(1.0)).bg(color))
        .child(div().w(px(2.0)).h(px(10.0)).rounded(px(1.0)).bg(color))
}

/// Custom minimal stage-frame geometric mark for the Topbar Stage Edition pill.
pub fn stage_edition_mark(color: Hsla) -> Div {
    div()
        .w(px(12.0))
        .h(px(10.0))
        .rounded(px(2.5))
        .border_1()
        .border_color(color)
        .flex()
        .items_end()
        .justify_end()
        .p(px(1.5))
        .child(div().w(px(4.0)).h(px(2.0)).rounded(px(1.0)).bg(color))
}

/// Custom minimal aspect-ratio frame mark for the New Video format picker.
pub fn aspect_icon_mark(aspect: &str, color: Hsla) -> Div {
    let (w, h) = match aspect {
        "9:16" => (8.0, 12.0),
        "1:1" => (10.0, 10.0),
        "4:5" => (9.0, 11.0),
        _ => (13.0, 9.0),
    };
    div()
        .w(px(14.0))
        .h(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(w))
                .h(px(h))
                .rounded(px(2.0))
                .border_1()
                .border_color(color),
        )
}

/// Custom crisp geometric starter glyph (no Lucide/Phosphor stock icons).
pub fn starter_icon_mark(index: usize, color: Hsla) -> Div {
    let shell = div()
        .w(px(12.0))
        .h(px(12.0))
        .flex()
        .items_center()
        .justify_center();
    match index {
        // 3D scene: nested architectural cube
        0 => shell.child(
            div()
                .w(px(9.0))
                .h(px(9.0))
                .rounded(px(2.0))
                .border_1()
                .border_color(color)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(3.5)).h(px(3.5)).bg(color)),
        ),
        // Hand-drawn: twin diagonal ink strokes
        1 => shell.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().w(px(9.0)).h(px(1.5)).rounded(px(1.0)).bg(color))
                .child(div().w(px(6.0)).h(px(1.5)).rounded(px(1.0)).bg(color)),
        ),
        // Screen recording: nested display frame
        2 => shell.child(
            div()
                .w(px(10.0))
                .h(px(7.5))
                .rounded(px(1.5))
                .border_1()
                .border_color(color)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(3.0)).h(px(3.0)).rounded(px(1.5)).bg(color)),
        ),
        // Subject cut-out: silhouetted foreground slab
        3 => shell.child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(1.5))
                .child(div().w(px(4.0)).h(px(4.0)).rounded(px(2.0)).bg(color))
                .child(div().w(px(8.0)).h(px(3.5)).rounded(px(1.5)).bg(color)),
        ),
        // Rive animation: three keyframe nodes on a motion rail
        _ => shell.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(1.5))
                .child(div().w(px(2.5)).h(px(2.5)).rounded(px(1.0)).bg(color))
                .child(div().w(px(3.5)).h(px(1.5)).bg(color))
                .child(div().w(px(3.0)).h(px(3.0)).rounded(px(1.0)).bg(color)),
        ),
    }
}

/// Custom minimal downward chevron built from clean geometry (never ASCII "v").
pub fn chevron_down_mark(color: Hsla) -> Div {
    div()
        .w(px(10.0))
        .h(px(10.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(1.0))
        .child(
            div()
                .w(px(6.0))
                .h(px(1.5))
                .rounded(px(1.0))
                .bg(color)
                .opacity(0.85),
        )
        .child(div().w(px(3.0)).h(px(1.5)).rounded(px(1.0)).bg(color))
}

/// Custom optical half-moon theme mark (no nested square blocks).
pub fn theme_half_mark(color: Hsla) -> Div {
    div()
        .w(px(13.0))
        .h(px(13.0))
        .rounded(px(999.0))
        .border_1()
        .border_color(color)
        .overflow_hidden()
        .flex()
        .flex_row()
        .child(div().w(px(6.0)).h_full().bg(color))
}

/// Custom two-track settings sliders mark.
pub fn settings_sliders_mark(color: Hsla) -> Div {
    div()
        .w(px(13.0))
        .h(px(12.0))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(3.0))
        .child(
            div()
                .w_full()
                .h(px(2.0))
                .relative()
                .flex()
                .items_center()
                .child(div().w_full().h(px(1.2)).bg(color).opacity(0.6))
                .child(
                    div()
                        .absolute()
                        .left(px(2.5))
                        .w(px(3.5))
                        .h(px(3.5))
                        .rounded(px(999.0))
                        .bg(color),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(2.0))
                .relative()
                .flex()
                .items_center()
                .child(div().w_full().h(px(1.2)).bg(color).opacity(0.6))
                .child(
                    div()
                        .absolute()
                        .right(px(2.5))
                        .w(px(3.5))
                        .h(px(3.5))
                        .rounded(px(999.0))
                        .bg(color),
                ),
        )
}

/// Five distinct dimensional optical launch CTA buttons for New Video docks.
/// Zero yellow (`#f7d417`), zero flat white, zero arrows/triangles/sparkles.
pub fn optical_cta_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    layout: DockLayout,
    enabled: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let (bg, border, fg, radius, show_slit, show_keycap) = match layout {
        DockLayout::TahoeGlass => (
            theme.cta_sapphire_bg,
            theme.cta_sapphire_border,
            theme.cta_sapphire_fg,
            999.0,
            false,
            false,
        ),
        DockLayout::SplitIslands => (
            theme.cta_mercury_bg,
            theme.cta_mercury_border,
            theme.cta_mercury_fg,
            999.0,
            true,
            false,
        ),
        DockLayout::TwoTierConsole => (
            theme.cta_cobalt_bg,
            theme.cta_cobalt_border,
            theme.cta_cobalt_fg,
            12.0,
            false,
            false,
        ),
        DockLayout::SculptedCradle => (
            theme.cta_obsidian_bg,
            theme.cta_obsidian_border,
            theme.cta_obsidian_fg,
            12.0,
            false,
            true,
        ),
        DockLayout::WhisperRail => (
            theme.cta_slate_bg,
            theme.cta_slate_border,
            theme.cta_slate_fg,
            999.0,
            false,
            true,
        ),
    };

    let mut btn = div()
        .id(id)
        .h(px(Geometry::BTN_PRIMARY_H))
        .px(px(16.0))
        .rounded(px(radius))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_color(fg)
        .text_size(px(Geometry::TEXT_BODY))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(7.0))
        .cursor_pointer();

    if !enabled {
        btn = btn.opacity(0.72);
    } else {
        btn = btn.hover(|s| s.opacity(0.92));
    }

    if show_slit {
        btn = btn.child(
            div()
                .w(px(2.0))
                .h(px(12.0))
                .rounded(px(1.0))
                .bg(fg)
                .opacity(0.75),
        );
    }

    btn = btn.child(label.into());

    if show_keycap {
        btn = btn.child(
            div()
                .px(px(5.0))
                .py(px(1.5))
                .rounded(px(5.0))
                .bg(hsla(0.0, 0.0, 1.0, 0.12))
                .border_1()
                .border_color(hsla(0.0, 0.0, 1.0, 0.16))
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child("⌘↩"),
        );
    }

    btn
}
