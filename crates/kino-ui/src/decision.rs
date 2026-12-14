//! Unified Decision Overlay for the Morphing Stage.
//!
//! Handles every decision kind (`Stop`, `Approval`, `TrySketch`, `TryQuestion`, `Variants`,
//! `Judge`, `Pick`) in one consistent stage frame:
//! - Question is always first at the top in the agent's yellow voice treatment (zero eyebrow).
//! - `TrySketch` and `Variants` preserve the Round 4 layout verbatim: watched sketch large
//!   on the left, other options stacked cleanly on the right, each with a letter badge and
//!   its own worded `"Pick A"` / `"Pick B"` / `"Pick C"` button.
//! - Fixed contrast ink (`theme.on_yellow = #121212`) is always paired with `#f7d417` fills.

use std::sync::Arc;

use gpui::{
    AnyElement, Div, ElementId, FontWeight, ObjectFit, RenderImage, SharedString, Stateful, div,
    img, prelude::*, px,
};

use crate::components::{
    ChipTone, badge_chip, card_panel, compact_button, hairline_divider, top_button, yellow_button,
};
use crate::input::{input_border_color, render_editable_line};
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{
    AppState, DecisionKind, DecisionOption, DecisionPayload, format_short_time,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Renders the Unified Decision Overlay for the active `DecisionPayload`.
pub fn render_decision(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    video_image: Option<Arc<RenderImage>>,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    render_decision_with_focus(
        state,
        theme,
        fonts,
        stage_w,
        stage_h,
        video_image,
        false,
        on_event,
    )
}

/// Renders the Unified Decision Overlay with live focus state for the optional decision note field.
#[allow(clippy::too_many_arguments)]
pub fn render_decision_with_focus(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    video_image: Option<Arc<RenderImage>>,
    note_focused: bool,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    let Some(decision) = &state.decision else {
        return render_empty_decision_fallback(theme, fonts, stage_w, stage_h, on_event)
            .into_any_element();
    };

    let max_w = if decision.kind.uses_media_width() {
        Geometry::DECISION_MAX_W_MEDIA
    } else {
        Geometry::DECISION_MAX_W_TEXT
    };
    let content_w = stage_w.min(max_w);

    let header = render_decision_question(decision, content_w, theme, fonts);
    let span_bar = render_span_indicator(decision, state.project.duration_secs, theme, fonts);

    let body = match decision.kind {
        DecisionKind::TrySketch | DecisionKind::Variants => render_sketch_round(
            decision,
            content_w,
            stage_h,
            video_image,
            theme,
            fonts,
            on_event,
        ),
        DecisionKind::TryQuestion => render_question_round(decision, theme, fonts, on_event),
        DecisionKind::Stop | DecisionKind::Approval => {
            render_stop_or_approval(state, decision, note_focused, theme, fonts, on_event)
        }
        DecisionKind::Judge | DecisionKind::Pick => {
            render_blind_compare(decision, content_w, video_image, theme, fonts, on_event)
        }
    };

    let mut column = div()
        .w(px(content_w))
        .h_full()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .overflow_hidden()
        .child(header)
        .child(div().flex_1().min_h(px(0.0)).w_full().overflow_hidden().child(body));

    if let Some(span) = span_bar {
        column = column.child(span);
    }

    div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex()
        .flex_col()
        .items_center()
        .overflow_hidden()
        .child(column)
        .into_any_element()
}

fn render_empty_decision_fallback(
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let cb = on_event.cloned();
    let back_btn = compact_button("decision-back", "Your video", false, theme).on_click(
        move |_ev, _window, _cx| {
            if let Some(handler) = &cb {
                handler(StageEvent::ReturnToYourVideo);
            }
        },
    );

    div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex()
        .items_center()
        .justify_center()
        .child(
            card_panel(theme, false)
                .flex()
                .flex_col()
                .items_start()
                .gap(px(10.0))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child("No open question right now."),
                )
                .child(back_btn),
        )
}

/// Renders the decision question first at the top in the agent's yellow voice treatment.
/// Never places an eyebrow or kicker label above the headline.
fn render_decision_question(
    decision: &DecisionPayload,
    content_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let headline_size = Geometry::headline_size_for_width(content_w).min(28.0);

    let mut question_line = div()
        .font_family(fonts.display.clone())
        .text_size(px(headline_size))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.voice)
        .bg(theme.voice_bg);

    if theme.mode == ThemeMode::Light {
        question_line = question_line.px(px(10.0)).py(px(3.0)).rounded(px(8.0));
    }

    let mut block = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(question_line.child(decision.question.clone()));

    if let Some(detail) = &decision.context_detail
        && !detail.trim().is_empty()
    {
        block = block.child(
            div()
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg_mid)
                .child(detail.clone()),
        );
    }

    block
}

/// Renders the yellow span indicator marking which part of the video this pick decides.
fn render_span_indicator(
    decision: &DecisionPayload,
    duration_secs: f64,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Option<Div> {
    let (start, end) = (decision.span_start_secs?, decision.span_end_secs?);
    let total = duration_secs.max(0.1);
    let left_frac = (start / total).clamp(0.0, 1.0) as f32;
    let right_frac = (end / total).clamp(f64::from(left_frac), 1.0) as f32;
    let span_frac = (right_frac - left_frac).max(0.04);

    Some(
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .w_full()
                    .h(px(4.0))
                    .rounded(px(999.0))
                    .bg(theme.well)
                    .relative()
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .left(gpui::relative(left_frac))
                            .w(gpui::relative(span_frac))
                            .rounded(px(999.0))
                            .bg(theme.yellow),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .font_family(fonts.mono.clone())
                    .text_size(px(Geometry::TEXT_MONO_CHIP))
                    .text_color(theme.fg1)
                    .child(format!(
                        "Decides {} to {}",
                        format_short_time(start),
                        format_short_time(end)
                    ))
                    .child(format_short_time(total)),
            ),
    )
}

fn letter_badge(
    label: impl Into<SharedString>,
    size_px: f32,
    highlighted: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let (bg, fg, border) = if highlighted {
        (theme.yellow, theme.on_yellow, theme.yellow)
    } else {
        (theme.bg2, theme.fg0, theme.line)
    };

    div()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(8.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .font_family(fonts.mono.clone())
        .text_size(px(Geometry::TEXT_BODY))
        .font_weight(FontWeight::BOLD)
        .text_color(fg)
        .child(label.into())
}

fn pick_option_button(
    idx: usize,
    option: &DecisionOption,
    highlighted: bool,
    primary: bool,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Stateful<Div> {
    let id = ElementId::Name(SharedString::from(format!("decision-pick-{idx}")));
    let label = if option.pick_label.trim().is_empty() {
        format!("Pick {}", option.letter)
    } else {
        option.pick_label.clone()
    };
    let cb = on_event.cloned();

    let btn = if highlighted {
        yellow_button(id, label, primary, theme)
    } else {
        top_button(id, label, false, theme)
    };

    btn.on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &cb {
            handler(StageEvent::PickDecisionOption(idx));
        }
    })
}

fn sketch_preview_surface(
    option: &DecisionOption,
    idx: usize,
    watched: bool,
    video_image: Option<Arc<RenderImage>>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let tone_bg = match idx % 3 {
        0 => hex(0x0e1118),
        1 => hex(0x121620),
        _ => hex(0x0d121a),
    };

    let mut surface = div()
        .size_full()
        .relative()
        .bg(tone_bg)
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center();

    if watched && let Some(image) = video_image {
        surface = surface.child(img(image).size_full().object_fit(ObjectFit::Contain));
    } else {
        // Distinct non-text motion composition cue so option titles never appear twice.
        let cue = match idx % 3 {
            0 => div()
                .w(gpui::relative(0.62))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(div().w(gpui::relative(0.72)).h(px(14.0)).bg(hex(0xf2f0ea)))
                .child(div().w(gpui::relative(0.46)).h(px(10.0)).bg(hexa(0xf2f0ea77)))
                .child(div().w(gpui::relative(0.55)).h(px(5.0)).bg(theme.yellow)),
            1 => div()
                .w(gpui::relative(0.68))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .child(div().w(gpui::relative(0.84)).h(px(10.0)).bg(theme.yellow))
                .child(div().w(gpui::relative(0.52)).h(px(7.0)).bg(hexa(0xf2f0ea88))),
            _ => div()
                .w(gpui::relative(0.72))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(div().flex_1().h(px(8.0)).bg(hexa(0xf2f0ea99)))
                .child(div().flex_1().h(px(8.0)).bg(hexa(0xf2f0ea66)))
                .child(div().flex_1().h(px(8.0)).bg(hexa(0xf2f0ea99)))
                .child(div().flex_1().h(px(8.0)).bg(hexa(0xf2f0ea66))),
        };
        surface = surface.child(cue);
    }

    // Letter badge anchored cleanly at top-left of the frame.
    surface.child(
        div()
            .absolute()
            .top(px(8.0))
            .left(px(8.0))
            .child(letter_badge(
                option.letter.to_string(),
                Geometry::DECISION_BADGE_SKETCH_SIZE,
                watched || option.recommended,
                theme,
                fonts,
            )),
    )
}

/// Round 4 sketch / variant layout: watched option big on the left, other options stacked
/// on the right, each lettered A/B/C with its own `"Pick A"` button.
fn render_sketch_round(
    decision: &DecisionPayload,
    content_w: f32,
    stage_h: f32,
    video_image: Option<Arc<RenderImage>>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    if decision.options.is_empty() {
        return div().size_full();
    }

    let watched_idx = decision.watched_index.min(decision.options.len() - 1);
    let watched = &decision.options[watched_idx];
    let others: Vec<(usize, &DecisionOption)> = decision
        .options
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx != watched_idx)
        .collect();

    let narrow = content_w < 680.0 || others.is_empty();
    let left_w = if narrow {
        content_w
    } else {
        (content_w * 0.60).floor()
    };
    let right_w = if narrow {
        content_w
    } else {
        (content_w - left_w - 16.0).max(200.0)
    };
    let has_reject = decision
        .reject_label
        .as_ref()
        .is_some_and(|s| !s.trim().is_empty());
    let reserved_vertical = if has_reject { 256.0 } else { 184.0 };
    let main_preview_h = if narrow {
        (stage_h * 0.28).clamp(112.0, 188.0)
    } else {
        (left_w * 9.0 / 16.0).min((stage_h - reserved_vertical).max(132.0))
    };

    // Watched option (large left frame, no heavy tile chrome around it).
    let watched_col = div()
        .w(px(left_w))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .w_full()
                .h(px(main_preview_h))
                .rounded(px(12.0))
                .border_1()
                .border_color(theme.yellow)
                .overflow_hidden()
                .child(sketch_preview_surface(
                    watched,
                    watched_idx,
                    true,
                    video_image,
                    theme,
                    fonts,
                )),
        )
        .child(
            div()
                .w_full()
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
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .truncate()
                                .child(watched.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .text_color(theme.fg1)
                                .truncate()
                                .child(watched.detail.clone()),
                        ),
                )
                .child(pick_option_button(
                    watched_idx,
                    watched,
                    true,
                    true,
                    theme,
                    on_event,
                )),
        );

    // Other options stacked cleanly on the right, matching the left column's bottom baseline.
    let other_preview_h = if others.len() <= 2 {
        ((main_preview_h - 54.0) * 0.5).clamp(56.0, 108.0)
    } else {
        56.0
    };

    let right_col = div()
        .w(px(right_w))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .children(others.into_iter().map(|(idx, opt)| {
            let watch_cb = on_event.cloned();
            let preview_id =
                ElementId::Name(SharedString::from(format!("decision-watch-{idx}")));
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .id(preview_id)
                        .w_full()
                        .h(px(other_preview_h))
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(theme.line)
                        .overflow_hidden()
                        .cursor_pointer()
                        .hover({
                            let border = theme.accent;
                            move |s| s.border_color(border)
                        })
                        .on_click(move |_ev, _window, _cx| {
                            if let Some(handler) = &watch_cb {
                                handler(StageEvent::WatchDecisionOption(idx));
                            }
                        })
                        .child(sketch_preview_surface(opt, idx, false, None, theme, fonts)),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .font_family(fonts.display.clone())
                                        .text_size(px(Geometry::TEXT_ROW_TITLE))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg0)
                                        .truncate()
                                        .child(opt.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                        .text_color(theme.fg1)
                                        .truncate()
                                        .child(opt.detail.clone()),
                                ),
                        )
                        .child(pick_option_button(
                            idx,
                            opt,
                            opt.recommended,
                            false,
                            theme,
                            on_event,
                        )),
                )
        }));

    let main_grid = if narrow {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(watched_col)
            .child(right_col)
    } else {
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(16.0))
            .child(watched_col)
            .child(right_col)
    };

    let mut wrapper = div()
        .size_full()
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(10.0))
        .child(main_grid);

    if let Some(reject_label) = &decision.reject_label
        && !reject_label.trim().is_empty()
    {
        let cb = on_event.cloned();
        let reject_btn = top_button("decision-reject", reject_label.clone(), false, theme)
            .on_click(move |_ev, _window, _cx| {
                if let Some(handler) = &cb {
                    handler(StageEvent::RejectDecision);
                }
            });
        wrapper = wrapper.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .child(reject_btn),
        );
    }

    wrapper
}

/// Text question round (`TryQuestion`): crisp rows (`min_h = 78px`) with `38x38` letter
/// badges, title, detail, and individual `"Pick A"` buttons.
fn render_question_round(
    decision: &DecisionPayload,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let mut list = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .children(decision.options.iter().enumerate().map(|(idx, opt)| {
            div()
                .w_full()
                .min_h(px(Geometry::DECISION_CHOICE_MIN_H))
                .px(px(Geometry::INSET))
                .py(px(12.0))
                .rounded(px(12.0))
                .bg(theme.bg1)
                .border_1()
                .border_color(if opt.recommended {
                    theme.yellow
                } else {
                    theme.line
                })
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(14.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(14.0))
                        .child(letter_badge(
                            opt.letter.to_string(),
                            Geometry::DECISION_BADGE_SIZE,
                            opt.recommended,
                            theme,
                            fonts,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    div()
                                        .font_family(fonts.display.clone())
                                        .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg0)
                                        .child(opt.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(Geometry::TEXT_BODY))
                                        .text_color(theme.fg1)
                                        .child(opt.detail.clone()),
                                ),
                        ),
                )
                .child(pick_option_button(
                    idx,
                    opt,
                    opt.recommended,
                    opt.recommended,
                    theme,
                    on_event,
                ))
        }));

    let your_call_cb = on_event.cloned();
    let mut footer = div()
        .w_full()
        .pt(px(4.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(8.0))
        .child(
            top_button("decision-q-your-call", "Your call", false, theme).on_click(
                move |_ev, _window, _cx| {
                    if let Some(handler) = &your_call_cb {
                        handler(StageEvent::DecisionYourCall);
                    }
                },
            ),
        );

    if let Some(reject_label) = &decision.reject_label
        && !reject_label.trim().is_empty()
    {
        let cb = on_event.cloned();
        footer = footer.child(
            top_button("decision-q-reject", reject_label.clone(), false, theme).on_click(
                move |_ev, _window, _cx| {
                    if let Some(handler) = &cb {
                        handler(StageEvent::RejectDecision);
                    }
                },
            ),
        );
    }

    list = list.child(footer);

    list
}

/// Checkpoint `Stop` or action `Approval`: context card, optional storyboard strip,
/// note well, and clear worded action buttons.
fn render_stop_or_approval(
    state: &AppState,
    decision: &DecisionPayload,
    note_focused: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let is_approval = decision.kind == DecisionKind::Approval;

    let primary_label = if !decision.primary_label.trim().is_empty() {
        decision.primary_label.clone()
    } else if is_approval {
        "Allow once".to_string()
    } else {
        "Approve".to_string()
    };

    let secondary_label = decision
        .secondary_label
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if is_approval {
                "Always allow".to_string()
            } else {
                "Approve with note".to_string()
            }
        });

    let reject_label = decision
        .reject_label
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if is_approval {
                "Not yet".to_string()
            } else {
                "Redo".to_string()
            }
        });

    let mut context = card_panel(theme, false)
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.0));

    if !is_approval && !state.storyboard.is_empty() {
        context = context.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .children(state.storyboard.iter().map(|shot| {
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .p(px(10.0))
                        .rounded(px(10.0))
                        .bg(theme.well)
                        .border_1()
                        .border_color(if shot.selected {
                            theme.yellow
                        } else {
                            theme.line_soft
                        })
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(badge_chip(
                                    format!("Shot {}", shot.index),
                                    if shot.selected {
                                        ChipTone::Yellow
                                    } else {
                                        ChipTone::Neutral
                                    },
                                    theme,
                                    fonts,
                                ))
                                .child(
                                    div()
                                        .font_family(fonts.mono.clone())
                                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                                        .text_color(theme.fg1)
                                        .child(format_short_time(shot.duration_secs)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_BODY))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.fg0)
                                .truncate()
                                .child(shot.title.clone()),
                        )
                })),
        );
    }

    let note_cb = on_event.cloned();
    context = context.child(
        div()
            .id("decision-note-input")
            .w_full()
            .min_h(px(44.0))
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(10.0))
            .bg(theme.well)
            .border_1()
            .border_color(input_border_color(note_focused, theme))
            .flex()
            .flex_row()
            .items_center()
            .cursor_text()
            .on_click(move |_ev, _window, _cx| {
                if let Some(handler) = &note_cb {
                    handler(StageEvent::FocusDecisionNote);
                }
            })
            .child(render_editable_line(
                &decision.note_text,
                "Optional note for Agent before continuing...",
                note_focused,
                theme.fg1,
                theme,
            )),
    );

    let approve_cb = on_event.cloned();
    let approve_btn =
        yellow_button("decision-approve", primary_label, true, theme).on_click(
            move |_ev, _window, _cx| {
                if let Some(handler) = &approve_cb {
                    handler(StageEvent::ApproveDecision { with_note: false });
                }
            },
        );

    let secondary_cb = on_event.cloned();
    let secondary_btn =
        top_button("decision-secondary", secondary_label, false, theme).on_click(
            move |_ev, _window, _cx| {
                if let Some(handler) = &secondary_cb {
                    if is_approval {
                        handler(StageEvent::AlwaysAllowDecision);
                    } else {
                        handler(StageEvent::ApproveDecision { with_note: true });
                    }
                }
            },
        );

    let reject_cb = on_event.cloned();
    let reject_btn =
        top_button("decision-stop-reject", reject_label, false, theme).on_click(
            move |_ev, _window, _cx| {
                if let Some(handler) = &reject_cb {
                    handler(StageEvent::RejectDecision);
                }
            },
        );

    let mut right_actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(reject_btn);

    if is_approval {
        let never_cb = on_event.cloned();
        right_actions = right_actions.child(
            top_button("decision-never", "Never", false, theme).on_click(
                move |_ev, _window, _cx| {
                    if let Some(handler) = &never_cb {
                        handler(StageEvent::NeverAllowDecision);
                    }
                },
            ),
        );
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(context)
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(approve_btn)
                        .child(secondary_btn),
                )
                .child(right_actions),
        )
}

/// Blind side-by-side layout for `Judge` (2 frames) and `Pick` (synced dual videos)
/// with equal frame sizes and clear `1` / `2` / `Same` buttons.
fn render_blind_compare(
    decision: &DecisionPayload,
    content_w: f32,
    video_image: Option<Arc<RenderImage>>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let is_video_pick = decision.kind == DecisionKind::Pick;
    let frame_w = ((content_w - 14.0) * 0.5).max(180.0);
    let frame_h = (frame_w * 9.0 / 16.0).clamp(150.0, 290.0);

    let left_title = decision
        .options
        .first()
        .map(|o| o.title.clone())
        .unwrap_or_else(|| "Option 1".to_string());
    let right_title = decision
        .options
        .get(1)
        .map(|o| o.title.clone())
        .unwrap_or_else(|| "Option 2".to_string());

    let render_slot = |num: u8, title: String, img_opt: Option<Arc<RenderImage>>| {
        let active = decision.watched_index == usize::from(num - 1);
        let mut frame = div()
            .flex_1()
            .min_w(px(0.0))
            .h(px(frame_h))
            .relative()
            .rounded(px(12.0))
            .bg(hex(0x0d1017))
            .border_1()
            .border_color(if active { theme.yellow } else { theme.line })
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center();

        if let Some(image) = img_opt {
            frame = frame.child(img(image).size_full().object_fit(ObjectFit::Contain));
        } else {
            frame = frame.child(
                div()
                    .w(gpui::relative(0.68))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(div().w(gpui::relative(0.74)).h(px(12.0)).bg(theme.yellow))
                    .child(div().w(gpui::relative(0.48)).h(px(8.0)).bg(hexa(0xf2f0ea66)))
                    .child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xf2f0ea))
                            .child(title),
                    ),
            );
        }

        frame.child(
            div()
                .absolute()
                .top(px(8.0))
                .left(px(8.0))
                .child(letter_badge(
                    num.to_string(),
                    Geometry::DECISION_BADGE_SKETCH_SIZE,
                    active,
                    theme,
                    fonts,
                )),
        )
    };

    let pick1_cb = on_event.cloned();
    let pick1_btn = yellow_button("compare-pick-1", "Pick 1", true, theme).on_click(
        move |_ev, _window, _cx| {
            if let Some(handler) = &pick1_cb {
                handler(StageEvent::ComparePick(1));
            }
        },
    );

    let pick2_cb = on_event.cloned();
    let pick2_btn = yellow_button("compare-pick-2", "Pick 2", true, theme).on_click(
        move |_ev, _window, _cx| {
            if let Some(handler) = &pick2_cb {
                handler(StageEvent::ComparePick(2));
            }
        },
    );

    let same_cb = on_event.cloned();
    let same_btn = top_button("compare-same", "Same", false, theme).on_click(
        move |_ev, _window, _cx| {
            if let Some(handler) = &same_cb {
                handler(StageEvent::CompareSame);
            }
        },
    );

    let both_bad_cb = on_event.cloned();
    let both_bad_btn = top_button("compare-both-bad", "Both bad", false, theme).on_click(
        move |_ev, _window, _cx| {
            if let Some(handler) = &both_bad_cb {
                handler(StageEvent::JudgeBothBad);
            }
        },
    );

    let skip_cb = on_event.cloned();
    let skip_btn = compact_button("compare-skip", "Skip", false, theme).on_click(
        move |_ev, _window, _cx| {
            if let Some(handler) = &skip_cb {
                handler(StageEvent::SkipDecision);
            }
        },
    );

    let mut action_row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(pick1_btn)
                .child(pick2_btn)
                .child(same_btn)
                .child(both_bad_btn)
                .child(skip_btn),
        );

    if is_video_pick {
        let solo1_cb = on_event.cloned();
        let solo2_cb = on_event.cloned();
        action_row = action_row.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(Geometry::GAP))
                .child(
                    compact_button("compare-solo-1", "Solo 1", false, theme).on_click(
                        move |_ev, _window, _cx| {
                            if let Some(handler) = &solo1_cb {
                                handler(StageEvent::CompareSoloAudio(1));
                            }
                        },
                    ),
                )
                .child(
                    compact_button("compare-solo-2", "Solo 2", false, theme).on_click(
                        move |_ev, _window, _cx| {
                            if let Some(handler) = &solo2_cb {
                                handler(StageEvent::CompareSoloAudio(2));
                            }
                        },
                    ),
                ),
        );
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(px(14.0))
                .child(render_slot(1, left_title, video_image))
                .child(render_slot(2, right_title, None)),
        )
        .child(hairline_divider(false, true, theme))
        .child(action_row)
}
