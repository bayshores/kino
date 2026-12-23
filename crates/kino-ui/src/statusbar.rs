//! Status toast: the short confirmation ("Created and copied share link.") that floats at the
//! bottom of the window for a moment after an action, then fades. It replaces the old bottom
//! status band; project facts and checks live in Director notes.

use gpui::{AnyElement, App, ClickEvent, FontWeight, Role, Window, div, prelude::*, px};

use crate::components::{OpticalMaterial, optical_drop_shadows, optical_surface_backdrop};
use crate::theme::KinoTheme;

/// Renders `text` centered near the bottom edge at the given opacity: a flat block in the
/// inverse of the window color in the matte look (no pill, shadow or halo), a glass pill in
/// the glass look. It rises a few pixels as it fades in.
/// `bottom` is the gap under the toast: more on Home, where the "Your video" button sits there.
pub fn render_status_toast(text: &str, alpha: f32, bottom: f32, theme: &KinoTheme) -> AnyElement {
    render_status_toast_in(text, alpha, 0.0, 0.0, bottom, theme)
}

/// Same as `render_status_toast`, centered between `left` and `right` window insets so the toast
/// centers over the stage column instead of drifting toward the side drawer.
pub fn render_status_toast_in(
    text: &str,
    alpha: f32,
    left: f32,
    right: f32,
    bottom: f32,
    theme: &KinoTheme,
) -> AnyElement {
    let mat = OpticalMaterial::LiquidGlass {
        sheet: true,
        over_stage: false,
    };
    // The caller's fade is linear in time; curve it so the toast settles in and drifts out.
    let alpha = toast_ease(alpha);
    // It rises a few points into place, and sinks the same way as it fades out.
    let rise = (1.0 - alpha) * TOAST_TRAVEL_PX;
    if crate::theme::matte_look() {
        return div()
            .absolute()
            .left(px(left))
            .right(px(right))
            .bottom(px(bottom - rise))
            .flex()
            .flex_row()
            .justify_center()
            .opacity(alpha)
            .child(
                div()
                    .max_w(px(520.0))
                    .h(px(38.0))
                    .px(px(18.0))
                    .rounded(px(19.0))
                    .bg(crate::overlays::sheet_fill(theme))
                    .shadow(optical_drop_shadows(mat, true, theme))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg0)
                            .child(crate::motion::text_swap("toast-words", text.to_string())),
                    ),
            )
            .into_any_element();
    }
    div()
        .absolute()
        .left(px(left))
        .right(px(right))
        .bottom(px(bottom - rise))
        .flex()
        .flex_row()
        .justify_center()
        .opacity(alpha)
        .child(
            div()
                .relative()
                .max_w(px(520.0))
                .h(px(38.0))
                .px(px(16.0))
                .rounded(px(999.0))
                .shadow(optical_drop_shadows(mat, true, theme))
                .flex()
                .items_center()
                .child(optical_surface_backdrop(mat, 999.0, theme))
                .child(
                    div()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .child(crate::motion::text_swap("toast-words", text.to_string())),
                ),
        )
        .into_any_element()
}

/// The words of the notice shown at the launch after a crash (kino closed, or a background
/// worker stopped).
pub const CRASH_NOTICE_TEXT: &str = "kino ran into an error last time.";

/// The launch notice after a crash: the toast's look, held until the person clicks "Show log"
/// (the log in Finder) or the close mark. `bottom` is the same gap the toast uses.
pub fn render_crash_notice(
    bottom: f32,
    theme: &KinoTheme,
    on_show: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let matte = crate::theme::matte_look();
    let (paper, ink) = if matte {
        (theme.fg0, theme.bg0)
    } else {
        (theme.bg0, theme.fg0)
    };
    let action = |id: &'static str, label: &'static str, name: &'static str, strong: bool| {
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(name)
            .px(px(6.0))
            .h(px(24.0))
            .flex()
            .items_center()
            .rounded(px(5.0))
            .cursor_pointer()
            .text_size(px(12.5))
            // steady-layout: allow `strong` is fixed per button (Show log vs close), not a state
            .font_weight(if strong {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(ink)
            .opacity(if strong { 1.0 } else { 0.7 })
            .hover(move |style| style.bg(ink.opacity(0.12)))
            .child(label)
    };
    let block = div()
        .relative()
        .max_w(px(520.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0));
    // The glass backdrop goes in first so the words and buttons draw over it.
    let block = if matte {
        block
            .h(px(32.0))
            .pl(px(12.0))
            .pr(px(4.0))
            .rounded(px(7.0))
            .bg(paper)
    } else {
        let mat = OpticalMaterial::LiquidGlass {
            sheet: true,
            over_stage: false,
        };
        block
            .h(px(38.0))
            .pl(px(16.0))
            .pr(px(8.0))
            .rounded(px(999.0))
            .shadow(optical_drop_shadows(mat, true, theme))
            .child(optical_surface_backdrop(mat, 999.0, theme))
    };
    let block = block
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink)
                .child(crate::reach::says(CRASH_NOTICE_TEXT)),
        )
        .child(
            action(
                "crash-notice-show",
                "Show log",
                "Show the crash log in Finder",
                true,
            )
            .on_click(on_show),
        )
        .child(action("crash-notice-dismiss", "×", "Dismiss", false).on_click(on_dismiss));
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(bottom))
        .flex()
        .flex_row()
        .justify_center()
        .child(block)
        .into_any_element()
}

/// Curves a linear fade amount: quick to arrive, slow to start leaving. The same mapping works
/// both ways because the fade out runs the amount backward (ease out in, ease in out).
/// How far the toast rises as it arrives (and sinks as it leaves).
const TOAST_TRAVEL_PX: f32 = 10.0;

fn toast_ease(alpha: f32) -> f32 {
    let alpha = alpha.clamp(0.0, 1.0);
    1.0 - crate::motion::EASE_IN.sample(1.0 - alpha)
}
