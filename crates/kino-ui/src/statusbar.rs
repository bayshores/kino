//! Status toast: the short confirmation ("Created and copied share link.") that floats at the
//! bottom of the window for a moment after an action, then fades. It replaces the old bottom
//! status band; project facts and checks live in Director notes.

use gpui::{AnyElement, FontWeight, div, prelude::*, px};

use crate::components::{OpticalMaterial, optical_drop_shadows, optical_surface_backdrop};
use crate::theme::KinoTheme;

/// Renders `text` centered near the bottom edge at the given opacity: a flat block in the
/// inverse of the window color in the matte look (no pill, shadow or halo), a glass pill in
/// the glass look. It rises a few pixels as it fades in.
/// `bottom` is the gap under the toast: more on Home, where the "Your video" button sits there.
pub fn render_status_toast(text: &str, alpha: f32, bottom: f32, theme: &KinoTheme) -> AnyElement {
    let mat = OpticalMaterial::LiquidGlass {
        sheet: true,
        over_stage: false,
    };
    if crate::theme::matte_look() {
        return div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(bottom - (1.0 - alpha) * 6.0))
            .flex()
            .flex_row()
            .justify_center()
            .opacity(alpha)
            .child(
                div()
                    .max_w(px(520.0))
                    .h(px(32.0))
                    .px(px(12.0))
                    .rounded(px(7.0))
                    .bg(theme.fg0)
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.bg0)
                            .child(text.to_string()),
                    ),
            )
            .into_any_element();
    }
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(bottom))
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
                        .child(text.to_string()),
                ),
        )
        .into_any_element()
}
