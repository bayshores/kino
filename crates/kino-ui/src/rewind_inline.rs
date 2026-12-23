//! Rewind, in the chat: Esc Esc (or a note's Rewind) swaps the note box for the rewind steps,
//! so the conversation stays in view. Step 1 lists your notes, newest at the bottom next to
//! where you type; step 2 asks what to roll back. The chat above rings the note and fades what
//! the rewind would take away. Neutral tones, like the note box it stands in for.

use gpui::{
    App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use crate::drawer::DrawerEvent;
use crate::live_bridge::without_addresses;
use crate::overlays::{rewind_options_for, rewindable_messages};
use crate::reach::Reach;
use crate::state::AppState;
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Rows of notes shown before the list scrolls.
const ROWS_SHOWN: f32 = 5.0;
const ROW_H: f32 = 32.0;

pub fn render<F>(
    state: &AppState,
    target_message_id: Option<&str>,
    selected: usize,
    direct: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let notes = rewindable_messages(state);
    let target = target_message_id.and_then(|id| notes.iter().copied().find(|m| m.id == id));
    let (title, body, hint, show_back) = match target {
        None => {
            let active = selected.min(notes.len().saturating_sub(1));
            let mut list = div()
                .id("rewind-inline-notes")
                .w_full()
                .max_h(px(ROWS_SHOWN * (ROW_H + 2.0)))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.0));
            // Oldest at the top, newest at the bottom, as the chat reads.
            for (index, msg) in notes.iter().enumerate().rev() {
                let picked = index == active;
                let on_pick = on_event.clone();
                let id = msg.id.clone();
                let video_changed = msg.project_rev.is_some_and(|rev| rev != state.project.rev);
                list = list.child(
                    row(
                        SharedString::from(format!("rewind-note-{}", msg.id)),
                        format!("{}, {}", msg.text, msg.timestamp_label),
                        picked,
                        theme,
                    )
                    .h(px(ROW_H))
                    .flex_shrink_0()
                    .on_click(move |_, window, cx| {
                        on_pick(DrawerEvent::RewindPick(id.clone()), window, cx);
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(Geometry::TEXT_BODY))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg0)
                            .child(without_addresses(&msg.text).replace('\n', " ")),
                    )
                    .when(video_changed, |d| {
                        d.child(meta("video changed", picked, theme, fonts))
                    })
                    .child(meta(&msg.timestamp_label, picked, theme, fonts)),
                );
            }
            (
                "Rewind to",
                list.into_any_element(),
                "Up and Down, Enter",
                false,
            )
        }
        Some(target) => {
            let options = rewind_options_for(target, state.project.rev);
            let active = selected.min(options.len().saturating_sub(1));
            let mut list = div().w_full().flex().flex_col().gap(px(2.0)).child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .pb(px(6.0))
                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                    .text_color(theme.fg1)
                    .line_clamp(1)
                    .child(without_addresses(&target.text).into_owned()),
            );
            for (index, option) in options.iter().enumerate() {
                let picked = index == active;
                let on_confirm = on_event.clone();
                let message_id = target.id.clone();
                let scope = option.scope;
                list = list.child(
                    row(
                        SharedString::from(format!("rewind-scope-{index}")),
                        format!("{}, {}", option.label, option.detail),
                        picked,
                        theme,
                    )
                    .py(px(6.0))
                    .on_click(move |_, window, cx| {
                        on_confirm(
                            DrawerEvent::RewindConfirm {
                                message_id: message_id.clone(),
                                scope,
                            },
                            window,
                            cx,
                        );
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(Geometry::TEXT_BODY))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg0)
                                    .child(option.label),
                            )
                            .child(
                                div()
                                    .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                    .text_color(if picked { theme.fg1 } else { theme.fg2 })
                                    .child(option.detail),
                            ),
                    )
                    .child(meta(
                        &format!("{}", index + 1),
                        picked,
                        theme,
                        fonts,
                    )),
                );
            }
            (
                "Rewind to this note",
                list.into_any_element(),
                "1 to 3, or Enter",
                !direct && notes.len() > 1,
            )
        }
    };

    let on_back = on_event.clone();
    let on_cancel = on_event;
    let header = div()
        .w_full()
        .px(px(10.0))
        .pb(px(4.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .flex_1()
                .font_family(fonts.display.clone())
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg1)
                .child(title),
        )
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg2)
                .child(hint),
        )
        .when(show_back, |d| {
            d.child(chip("rewind-inline-back", "Back", theme, fonts).on_click(
                move |_, window, cx| {
                    on_back(DrawerEvent::RewindBack, window, cx);
                },
            ))
        })
        .child(
            chip("rewind-inline-cancel", "Cancel", theme, fonts)
                .on_click(move |_, window, cx| on_cancel(DrawerEvent::RewindCancel, window, cx)),
        );

    div()
        .w_full()
        .flex_shrink_0()
        .px(px(crate::drawer::COMPOSER_INSET))
        .pt(px(8.0))
        .pb(px(16.0))
        .child(
            div()
                .w_full()
                .p(px(6.0))
                .pt(px(8.0))
                .rounded(px(16.0))
                .bg(theme.well)
                .border_1()
                .border_color(theme.line_soft)
                .flex()
                .flex_col()
                .child(header)
                .child(body),
        )
}

/// One pickable row; the picked one wears the accent fill.
fn row(id: SharedString, name: String, picked: bool, theme: &KinoTheme) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .control(gpui::Role::RadioButton, name, theme)
        .aria_selected(picked)
        .relative()
        .w_full()
        .px(px(10.0))
        .rounded(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .cursor_pointer()
        .when(picked, |d| d.bg(theme.fg0.opacity(0.08)))
        .when(!picked, |d| {
            d.child(crate::components::control_wash(10.0, false, theme))
        })
}

fn meta(words: &str, picked: bool, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    div()
        .flex_shrink_0()
        .font_family(fonts.display.clone())
        .text_size(px(Geometry::TEXT_MONO_CHIP))
        .text_color(if picked { theme.fg1 } else { theme.fg2 })
        .child(words.to_string())
}

fn chip(
    id: &'static str,
    label: &'static str,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .control(gpui::Role::Button, label, theme)
        .px(px(6.0))
        .py(px(1.0))
        .rounded(px(6.0))
        .font_family(fonts.display.clone())
        .text_size(px(Geometry::TEXT_MONO_CHIP))
        .text_color(theme.fg1)
        .cursor_pointer()
        .child(crate::components::control_wash(6.0, false, theme))
        .child(label)
}
