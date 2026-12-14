//! In-stage proportional Storyboard filmstrip for `StageMode::Storyboard`.
//!
//! Displays every shot proportionally to its duration inside the stage frame, with shot
//! index badges, a yellow highlight on the selected shot, and an inline shot note bar
//! locked strictly to the stage's left and right edges.

use gpui::{AnyElement, Div, ElementId, FontWeight, SharedString, div, prelude::*, px};

use crate::components::{ChipTone, badge_chip, compact_button, hairline_divider};
use crate::input::{input_border_color, render_editable_line};
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{AppState, GoYourVideo, StoryboardShot, format_short_time};
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex, hexa};

/// Renders the in-stage Storyboard filmstrip and inline shot note area inside `(stage_w, stage_h)`.
pub fn render_storyboard(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    render_storyboard_with_draft(state, theme, fonts, stage_w, stage_h, None, false, on_event)
}

/// Renders the in-stage Storyboard with an optional active note draft and focus indicator.
#[allow(clippy::too_many_arguments)]
pub fn render_storyboard_with_draft(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    shot_note_draft: Option<&str>,
    note_focused: bool,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    let return_cb = on_event.cloned();
    let return_btn = compact_button("board-return", "Your video", false, theme).on_click(
        move |_ev, window, cx| {
            window.dispatch_action(Box::new(GoYourVideo), cx);
            if let Some(handler) = &return_cb {
                handler(StageEvent::ReturnToYourVideo);
            }
        },
    );

    if state.storyboard.is_empty() {
        return div()
            .w(px(stage_w))
            .h(px(stage_h))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(return_btn)
                    .child(
                        div()
                            .text_size(px(Geometry::TEXT_BODY))
                            .text_color(theme.fg_mid)
                            .child("Storyboard"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .rounded(px(Geometry::RADIUS_CARD))
                    .bg(theme.well)
                    .border_1()
                    .border_color(theme.line)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                            .text_color(theme.fg1)
                            .child("Ask Agent to sketch a storyboard for this video."),
                    ),
            )
            .into_any_element();
    }

    let total_secs: f64 = state
        .storyboard
        .iter()
        .map(|s| s.duration_secs.max(0.2))
        .sum::<f64>()
        .max(0.2);

    let selected_pos = state
        .storyboard
        .iter()
        .position(|s| s.selected)
        .unwrap_or(0);
    let selected_shot = &state.storyboard[selected_pos];
    let shot_count = state.storyboard.len();

    let summary_text = format!(
        "{shot_count} {}, {} total",
        if shot_count == 1 { "shot" } else { "shots" },
        format_short_time(total_secs)
    );

    let header = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(return_btn)
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(Geometry::TEXT_MONO_META))
                        .text_color(theme.fg_mid)
                        .child(summary_text),
                ),
        )
        .child(badge_chip(
            format!("Shot {} of {shot_count}", selected_shot.index),
            ChipTone::Yellow,
            theme,
            fonts,
        ));

    let strip_gap = 8.0;
    let total_gaps = strip_gap * (shot_count.saturating_sub(1) as f32);
    let min_strip_w = (shot_count as f32) * 144.0 + total_gaps;
    let inner_w = (stage_w - 24.0 - total_gaps).max(min_strip_w - total_gaps).max(200.0);
    let widths = compute_proportional_widths(&state.storyboard, total_secs, inner_w);
    let preview_h = (stage_h - 210.0).clamp(92.0, 210.0);

    let filmstrip = div()
        .id("storyboard-filmstrip")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .rounded(px(Geometry::RADIUS_CARD))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line)
        .p(px(12.0))
        .flex()
        .flex_row()
        .items_stretch()
        .gap(px(strip_gap))
        .overflow_x_scroll()
        .children(
            state
                .storyboard
                .iter()
                .enumerate()
                .map(|(idx, shot)| {
                    render_shot_card(
                        idx,
                        shot,
                        widths[idx],
                        preview_h,
                        theme,
                        fonts,
                        on_event,
                    )
                }),
        );

    let note_bar = render_inline_shot_note(
        selected_pos,
        selected_shot,
        shot_note_draft,
        note_focused,
        theme,
        fonts,
        on_event,
    );

    div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .overflow_hidden()
        .child(header)
        .child(filmstrip)
        .child(note_bar)
        .into_any_element()
}

fn compute_proportional_widths(shots: &[StoryboardShot], total_secs: f64, avail_w: f32) -> Vec<f32> {
    let min_w = (avail_w / (shots.len().max(1) as f32)).min(110.0);
    let raw: Vec<f32> = shots
        .iter()
        .map(|s| ((s.duration_secs.max(0.2) / total_secs) as f32 * avail_w).max(min_w))
        .collect();
    let sum: f32 = raw.iter().sum::<f32>().max(1.0);
    raw.into_iter().map(|w| (w / sum) * avail_w).collect()
}

fn render_shot_card(
    idx: usize,
    shot: &StoryboardShot,
    width: f32,
    preview_h: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let select_cb = on_event.cloned();
    let card_id = ElementId::Name(SharedString::from(format!("board-shot-{idx}")));
    let border_color = if shot.selected {
        theme.yellow
    } else {
        theme.line
    };

    let preview_bg = match idx % 3 {
        0 => hex(0x0e1118),
        1 => hex(0x121620),
        _ => hex(0x0d121a),
    };

    let mut meta_row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(
            div()
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_META))
                .text_color(theme.fg1)
                .child(format_short_time(shot.duration_secs)),
        );

    if shot.note.is_some() {
        meta_row = meta_row.child(badge_chip("Note", ChipTone::Neutral, theme, fonts));
    }

    div()
        .w(px(width))
        .h_full()
        .flex()
        .flex_col()
        .child(
            div()
                .id(card_id)
                .size_full()
                .rounded(px(10.0))
                .bg(if shot.selected { theme.bg2 } else { theme.bg1 })
                .border_1()
                .border_color(border_color)
                .flex()
                .flex_col()
                .overflow_hidden()
                .cursor_pointer()
                .hover({
                    let hover_border = theme.accent;
                    move |s| s.border_color(hover_border)
                })
                .on_click(move |_ev, _window, _cx| {
                    if let Some(handler) = &select_cb {
                        handler(StageEvent::SelectStoryboardShot(idx));
                    }
                })
                // Top yellow bar on the selected shot
                .child(div().w_full().h(px(3.0)).bg(if shot.selected {
                    theme.yellow
                } else {
                    hexa(0x00000000)
                }))
                // Visual frame tile
                .child(
                    div()
                        .w_full()
                        .h(px(preview_h))
                        .relative()
                        .bg(preview_bg)
                        .border_b_1()
                        .border_color(theme.line_soft)
                        .overflow_hidden()
                        .flex()
                        .items_end()
                        .p(px(10.0))
                        .child(
                            div()
                                .absolute()
                                .top(px(8.0))
                                .left(px(8.0))
                                .w(px(26.0))
                                .h(px(26.0))
                                .rounded(px(7.0))
                                .bg(if shot.selected { theme.yellow } else { theme.bg2 })
                                .border_1()
                                .border_color(if shot.selected {
                                    theme.yellow
                                } else {
                                    theme.line
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(fonts.mono.clone())
                                .text_size(px(Geometry::TEXT_MONO_META))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if shot.selected {
                                    theme.on_yellow
                                } else {
                                    theme.fg0
                                })
                                .child(shot.index.to_string()),
                        )
                        .child(
                            div()
                                .w(px((width * 0.35).clamp(24.0, 80.0)))
                                .h(px(3.0))
                                .rounded(px(999.0))
                                .bg(if shot.selected {
                                    theme.yellow
                                } else {
                                    hexa(0xf2f0ea44)
                                }),
                        ),
                )
                // Shot title and duration
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .p(px(10.0))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .gap(px(4.0))
                        .overflow_hidden()
                        .child(
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(Geometry::TEXT_ROW_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .truncate()
                                .child(shot.title.clone()),
                        )
                        .child(meta_row),
                ),
        )
}

fn render_inline_shot_note(
    selected_idx: usize,
    shot: &StoryboardShot,
    draft: Option<&str>,
    note_focused: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let note_cb = on_event.cloned();
    let focus_cb = on_event.cloned();
    let active_value = if note_focused {
        draft.unwrap_or("")
    } else if let Some(d) = draft.filter(|s| !s.is_empty()) {
        d
    } else {
        shot.note.as_deref().unwrap_or("")
    };
    let placeholder = format!("Write a note for Shot {} ({})...", shot.index, shot.title);
    let note_btn_label = if !active_value.trim().is_empty() {
        "Save note"
    } else {
        "Add note"
    };
    let note_btn = compact_button("board-shot-note", note_btn_label, note_focused, theme).on_click(
        move |_ev, _window, _cx| {
            if let Some(handler) = &note_cb {
                handler(StageEvent::AddStoryboardShotNote(selected_idx));
            }
        },
    );

    div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .child(hairline_divider(false, true, theme))
        .child(
            div()
                .w_full()
                .min_h(px(44.0))
                .py(px(6.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(badge_chip(
                    format!("Shot {}", shot.index),
                    ChipTone::Neutral,
                    theme,
                    fonts,
                ))
                .child(
                    div()
                        .id("board-shot-note-input")
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(Geometry::BTN_H))
                        .px(px(10.0))
                        .rounded(px(10.0))
                        .bg(theme.well)
                        .border_1()
                        .border_color(input_border_color(note_focused, theme))
                        .flex()
                        .flex_row()
                        .items_center()
                        .cursor_text()
                        .on_click(move |_ev, _window, _cx| {
                            if let Some(handler) = &focus_cb {
                                handler(StageEvent::FocusStoryboardNote);
                            }
                        })
                        .child(render_editable_line(
                            active_value,
                            &placeholder,
                            note_focused,
                            theme.fg1,
                            theme,
                        )),
                )
                .child(note_btn),
        )
}
