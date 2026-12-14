//! Bottom StatusBar (`STATUSBAR_H = 30px`) for kino's consolidated GPUI workspace.
//!
//! Displays the `DM Mono` playback clock and comma-separated resolution/fps on the left
//! (never dot-separated), an optional brief status flash in the center, and open quality
//! checks plus a calm ready dot (`"Ready"`, `"Working"`, or `"Held"`) on the right.

use gpui::{AnyElement, Div, FontWeight, div, prelude::*, px};

use crate::components::{ChipTone, badge_chip};
use crate::state::{AppState, CheckSeverity, format_timecode};
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Renders the fixed-height (`30px`) bottom status band.
pub fn render_statusbar(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
) -> AnyElement {
    let gutter = Geometry::gutter_for_width(window_w);
    let narrow = window_w < Geometry::BREAKPOINT_MEDIUM;
    let show_flash = window_w >= Geometry::BREAKPOINT_COMPACT_TOPBAR;

    let clock = format!(
        "{} / {}",
        format_timecode(state.playhead_secs, state.project.fps),
        format_timecode(state.project.duration_secs, state.project.fps)
    );
    let specs = format!(
        "{}x{}, {} fps",
        state.project.width, state.project.height, state.project.fps
    );

    let mut left = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .flex_shrink_0()
        .child(
            div()
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_META))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg_mid)
                .whitespace_nowrap()
                .child(clock),
        );

    if !narrow {
        left = left.child(
            div()
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg1)
                .whitespace_nowrap()
                .child(specs),
        );
    }

    let center = if show_flash
        && let Some(flash) = &state.status_flash
        && !flash.is_empty()
    {
        Some(
            div()
                .flex_1()
                .min_w(px(0.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(
                    div()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(Geometry::TEXT_MONO_META))
                        .text_color(theme.fg_mid)
                        .child(flash.clone()),
                ),
        )
    } else {
        None
    };

    let right = render_right_status(state, theme, fonts);

    let mut bar = div()
        .w_full()
        .h(px(Geometry::STATUSBAR_H))
        .flex_shrink_0()
        .px(px(gutter))
        .bg(theme.well)
        .border_t_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .overflow_hidden()
        .child(left);

    if let Some(center_el) = center {
        bar = bar.child(center_el);
    }

    bar.child(right).into_any_element()
}

fn render_right_status(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let mut right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .flex_shrink_0();

    let open_checks = state.open_check_count();
    if open_checks > 0 {
        let has_error = state
            .checks
            .iter()
            .any(|c| c.severity == CheckSeverity::Error);
        let tone = if has_error {
            ChipTone::Error
        } else {
            ChipTone::Yellow
        };
        let label = if open_checks == 1 {
            "1 check".to_string()
        } else {
            format!("{open_checks} checks")
        };
        right = right.child(badge_chip(label, tone, theme, fonts));
    }

    if state.recording {
        right = right.child(badge_chip("REC", ChipTone::Rec, theme, fonts));
    }

    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);
    let (dot_color, status_word, text_color) = if state.held {
        (theme.yellow, "Held", theme.fg0)
    } else if any_working {
        (theme.yellow, "Working", theme.fg0)
    } else {
        (theme.ok, "Ready", theme.fg1)
    };

    right.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(Geometry::GAP))
            .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(dot_color))
            .child(
                div()
                    .font_family(fonts.mono.clone())
                    .text_size(px(Geometry::TEXT_MONO_CHIP))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(text_color)
                    .whitespace_nowrap()
                    .child(status_word),
            ),
    )
}
