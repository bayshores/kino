//! Bottom StatusBar (`STATUSBAR_H = 30px`) for kino's consolidated GPUI workspace.
//!
//! Displays quiet comma-separated project format specs on the left (never duplicating the
//! transport playback timecode and never dot-separated), an optional brief status flash in
//! the center, and a refined frosted crystal check badge plus a calm signal mark (`"Ready"`,
//! `"Working"`, or `"Paused"`) on the right.

use gpui::{AnyElement, Div, FontWeight, div, prelude::*, px};

use crate::components::{
    ChipTone, CrystalTone, OpticalMaterial, agent_signal_mark, badge_chip,
    optical_surface_backdrop,
};
use crate::state::{AppState, CheckSeverity};
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Renders the fixed-height (`30px`) quiet bottom status band.
pub fn render_statusbar(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
) -> AnyElement {
    let gutter = Geometry::gutter_for_width(window_w);
    let narrow = window_w < Geometry::BREAKPOINT_MEDIUM;
    let show_flash = window_w >= Geometry::BREAKPOINT_COMPACT_TOPBAR;

    // Transport bar above already owns the live playback timecode; keep the statusbar focused
    // on quiet technical format specs so the clock is never duplicated across chrome.
    let specs = if narrow {
        format!("{}p, {} fps", state.project.height, state.project.fps)
    } else {
        format!(
            "{}x{}, {} fps",
            state.project.width, state.project.height, state.project.fps
        )
    };

    let left = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .flex_shrink_0()
        .child(
            div()
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg1)
                .whitespace_nowrap()
                .child(specs),
        );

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
        .bg(theme.bg0)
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
        let label = if open_checks == 1 {
            "1 check".to_string()
        } else {
            format!("{open_checks} checks")
        };
        right = right.child(render_check_crystal_badge(label, has_error, theme, fonts));
    }

    if state.recording {
        right = right.child(badge_chip("REC", ChipTone::Rec, theme, fonts));
    }

    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);
    let (dot_color, status_word, text_color) = if state.held {
        (theme.needs_orange, "Paused", theme.fg0)
    } else if any_working {
        (theme.accent, "Working", theme.fg0)
    } else {
        (theme.ok, "Ready", theme.fg1)
    };

    right.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(Geometry::GAP))
            .child(agent_signal_mark(dot_color))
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

/// Refined frosted crystal check pill (quiet LiquidGlass or AuroFlow Crimson on error,
/// never a muddy flat tan rectangle).
fn render_check_crystal_badge(
    label: String,
    has_error: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let (mat, dot_color, fg) = if has_error {
        (
            OpticalMaterial::AuroFlow(CrystalTone::Crimson),
            theme.on_rec,
            theme.on_rec,
        )
    } else {
        (
            OpticalMaterial::LiquidGlass {
                sheet: false,
                over_stage: false,
            },
            theme.needs_orange,
            theme.fg_mid,
        )
    };

    div()
        .relative()
        .h(px(21.0))
        .px(px(9.0))
        .rounded(px(999.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .font_family(fonts.mono.clone())
        .text_size(px(Geometry::TEXT_MONO_CHIP))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .child(optical_surface_backdrop(mat, 999.0, theme))
        .child(
            div()
                .w(px(5.0))
                .h(px(5.0))
                .rounded(px(999.0))
                .bg(dot_color),
        )
        .child(label)
}
