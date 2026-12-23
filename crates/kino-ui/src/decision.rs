//! The agent's open question (a decision).
//!
//! Every question is asked in the side panel (`render_panel_question`). Only a blind compare of
//! two takes (`Judge`, `Pick`) is answered on the stage, on the pictures (`render_decision`).

use std::sync::Arc;

use gpui::{
    AnyElement, BorderStyle, Bounds, Corners, Div, Edges, ElementId, FontWeight, ObjectFit,
    PaintQuad, RenderImage, SharedString, canvas, div, img, linear_color_stop, linear_gradient,
    point, prelude::*, px, size, transparent_black,
};

use crate::cinema::{ButtonSize, button};
use crate::components::{
    OpticalMaterial, hairline_divider, optical_surface_backdrop, page_card, paint_optical_surface,
};
use crate::input::render_editable_line;
use crate::reach::Reach;
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{AppState, DecisionKind, DecisionPayload, format_short_time};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode};
/// The fixed sketch colors on this screen lose their blue tint.
fn hex(color: u32) -> gpui::Hsla {
    crate::theme::matte_neutral(crate::theme::hex(color))
}

/// Same as `hex`, for a color with transparency.
fn hexa(color: u32) -> gpui::Hsla {
    crate::theme::matte_neutral(crate::theme::hexa(color))
}

/// Formats a span or shot timestamp, preserving tenths when non-integer so `4.5s`
/// displays as `0:04.5` instead of rounding up to `0:05`.
pub(crate) fn format_precise_short_time(secs: f64) -> String {
    let clamped = secs.max(0.0);
    let tenths = (clamped * 10.0).round() as u64;
    if tenths.is_multiple_of(10) {
        format_short_time((tenths / 10) as f64)
    } else {
        let total_secs = tenths / 10;
        let mins = total_secs / 60;
        let rem_secs = total_secs % 60;
        let frac = tenths % 10;
        format!("{mins}:{rem_secs:02}.{frac}")
    }
}

/// The part of an open question that stands on the stage: two takes side by side. Every other
/// question is asked in the side panel (`render_panel_question`).
pub fn render_decision(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    video_image: Option<Arc<RenderImage>>,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    let Some(decision) = &state.decision else {
        return render_empty_decision_fallback(theme, fonts, stage_w, stage_h, on_event)
            .into_any_element();
    };

    let content_w = stage_w.min(Geometry::DECISION_MAX_W_MEDIA);

    // The side panel asks the question; the stage repeats it only while the panel is shut.
    let header =
        (!state.drawer_open).then(|| render_decision_question(decision, content_w, theme, fonts));
    let span_bar = render_span_indicator(decision, state.project.duration_secs, theme, fonts);

    let body = match decision.kind {
        // These are asked in the side panel, or under the film (`stage_choices`).
        DecisionKind::TrySketch
        | DecisionKind::Variants
        | DecisionKind::TryQuestion
        | DecisionKind::Stop
        | DecisionKind::Approval => div(),
        DecisionKind::Judge | DecisionKind::Pick => render_blind_compare(
            decision,
            content_w,
            stage_h,
            video_image,
            theme,
            fonts,
            on_event,
        ),
    };

    let mut column = div()
        .w(px(content_w))
        .h_full()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .overflow_hidden()
        .children(header)
        .child(
            div()
                .id("decision-body-scroll")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_y_scroll()
                .child(body),
        );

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

/// An open question in the side panel, while the video stays on the stage: the question, then a
/// full width button for every answer.
pub fn render_panel_question(
    decision: &DecisionPayload,
    theme: &KinoTheme,
    note_focused: bool,
    on_event: &StageEventHandler,
) -> Div {
    let ink = crate::cinema::ink(theme);
    let answer = |id: SharedString, label: String, event: StageEvent| {
        let on_event = on_event.clone();
        crate::cinema::button(id, label, theme)
            .answer()
            .on_click(move |_, _, _| on_event(event.clone()))
    };
    let worded = |label: &Option<String>, or: &str| {
        label
            .clone()
            .filter(|words| !words.trim().is_empty())
            .unwrap_or_else(|| or.to_string())
    };

    let mut column = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .text_color(ink)
        .child(
            div()
                .px(px(4.0))
                .pb(px(8.0))
                .text_size(px(24.0))
                .line_height(px(30.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(crate::reach::says(decision.question.clone())),
        );
    let words = |text: String| {
        div()
            .px(px(4.0))
            .pb(px(6.0))
            .text_size(px(16.0))
            .line_height(px(23.0))
            .child(crate::reach::says(text))
    };
    if let (Some(from), Some(to)) = (decision.span_start_secs, decision.span_end_secs) {
        column = column.child(words(format!(
            "From {} to {}",
            format_precise_short_time(from),
            format_precise_short_time(to)
        )));
    }
    if let Some(detail) = decision
        .context_detail
        .clone()
        .filter(|detail| !detail.trim().is_empty())
    {
        column = column.child(words(detail));
    }

    // Answered on the stage, on the pictures themselves: here is only what the agent would pick.
    if matches!(
        decision.kind,
        DecisionKind::TrySketch | DecisionKind::Variants | DecisionKind::Judge | DecisionKind::Pick
    ) {
        let more = (decision.options.iter())
            .filter(|option| !option.recommended && !option.detail.trim().is_empty())
            .map(|option| format!("{}: {}", option.letter, option.detail.trim()));
        column = column.children(agent_pick(decision).into_iter().chain(more).map(words));
        // Two takes are compared on the stage, with their own way out.
        let by_eye = matches!(
            decision.kind,
            DecisionKind::TrySketch | DecisionKind::Variants
        );
        let none = decision
            .reject_label
            .clone()
            .filter(|label| by_eye && !label.trim().is_empty());
        // Long words scroll; the way out under them always shows.
        return div()
            .w_full()
            .flex_shrink(1.0)
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(
                column
                    .id("question-words")
                    .flex_shrink(1.0)
                    .min_h(px(0.0))
                    .overflow_y_scroll(),
            )
            .children(none.map(|label| {
                let on_event = on_event.clone();
                div().w_full().flex_none().pt(px(8.0)).child(
                    crate::cinema::button("decision-reject", label, theme)
                        .wide()
                        .on_click(move |_, _, _| on_event(StageEvent::RejectDecision)),
                )
            }));
    }

    if decision.kind == DecisionKind::TryQuestion {
        for (idx, option) in decision.options.iter().enumerate() {
            column = column.child(answer(
                SharedString::from(format!("decision-answer-{}", option.id)),
                option.title.clone(),
                StageEvent::PickDecisionOption(idx),
            ));
            if !option.detail.trim().is_empty() {
                column = column.child(words(option.detail.clone()).px(px(18.0)));
            }
        }
        // The two ways out share a line, so they never read as answers.
        let way_out = |id: &'static str, label: String, event: StageEvent| {
            let on_event = on_event.clone();
            div().flex_1().min_w(px(0.0)).child(
                crate::cinema::button(id, label, theme)
                    .wide()
                    .on_click(move |_, _, _| on_event(event.clone())),
            )
        };
        let leave = way_out(
            "decision-q-your-call",
            "You decide".to_string(),
            StageEvent::DecisionYourCall,
        );
        let reject = decision
            .reject_label
            .clone()
            .filter(|label| !label.trim().is_empty())
            .map(|label| way_out("decision-q-reject", label, StageEvent::RejectDecision));
        return column.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(leave)
                .children(reject),
        );
    }

    if decision.kind == DecisionKind::Approval {
        return column.child(approval_answers(decision, theme, on_event));
    }

    let primary = worded(&Some(decision.primary_label.clone()), "Approve");
    let second = worded(&decision.secondary_label, "Approve with note");
    let reject = worded(&decision.reject_label, "Redo");
    let on_note = on_event.clone();
    let note = crate::cinema::slab(crate::cinema::SlabTone::Shade, theme)
        .id("decision-note-input")
        .debug_selector(|| "decision-note-input".to_string())
        .w_full()
        .min_h(px(44.0))
        .rounded(px(12.0))
        .px(px(14.0))
        .py(px(11.0))
        .flex()
        .items_center()
        .cursor_text()
        .text_size(px(14.0))
        .on_click(move |_, _, _| on_note(StageEvent::FocusDecisionNote))
        .child(render_editable_line(
            &decision.note_text,
            "Add a note",
            note_focused,
            ink,
            theme,
        ));
    column
        .child(note)
        .child(answer(
            "decision-approve".into(),
            primary,
            StageEvent::ApproveDecision { with_note: false },
        ))
        .child(answer(
            "decision-secondary".into(),
            second,
            StageEvent::ApproveDecision { with_note: true },
        ))
        .child(answer(
            "decision-stop-reject".into(),
            reject,
            StageEvent::RejectDecision,
        ))
}

/// What the yes says when a final goes out with problems kino could not clear.
pub(crate) const EXPORT_ANYWAY: &str = "Export anyway";

/// The answers to a permission question, in the order Tab reaches them: Allow, then Always allow
/// and Deny on one line. There is no note box: the chat explains a no. "Never" is in Settings.
/// A question kino always asks has no Always allow (its `secondary_label` is `None`).
fn approval_answers(
    decision: &DecisionPayload,
    theme: &KinoTheme,
    on_event: &StageEventHandler,
) -> Div {
    let (yes, no) = if decision.primary_label == EXPORT_ANYWAY {
        (EXPORT_ANYWAY, "Don't export")
    } else {
        ("Allow", "Deny")
    };
    let press = |event: StageEvent| {
        let on_event = on_event.clone();
        move |_: &gpui::ClickEvent, _: &mut gpui::Window, _: &mut gpui::App| {
            on_event(event.clone());
        }
    };
    let half = |id: &'static str, label: &'static str, event: StageEvent| {
        let button = crate::cinema::button(id, label, theme).wide();
        div()
            .flex_1()
            .min_w(px(0.0))
            .child(button.on_click(press(event)))
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            crate::cinema::button("decision-approve", yes, theme)
                .answer()
                .on_click(press(StageEvent::ApproveDecision { with_note: false })),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .children(decision.secondary_label.is_some().then(|| {
                    half(
                        "decision-secondary",
                        "Always allow",
                        StageEvent::AlwaysAllowDecision,
                    )
                }))
                .child(half("decision-stop-reject", no, StageEvent::RejectDecision)),
        )
}

/// "I'd pick A. The quiet makes the first hit louder." `None` in a blind compare, or when the
/// agent recommends nothing.
fn agent_pick(decision: &DecisionPayload) -> Option<String> {
    if decision.kind == DecisionKind::Judge {
        return None;
    }
    let pick = decision.options.iter().find(|option| option.recommended)?;
    let why = pick.detail.trim();
    Some(if why.is_empty() {
        format!("I'd pick {}.", pick.letter)
    } else {
        format!("I'd pick {}. {why}", pick.letter)
    })
}

fn render_empty_decision_fallback(
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let cb = on_event.cloned();
    let back_btn = button("decision-back", "Your video", theme)
        .size(ButtonSize::Small)
        .on_click(move |_, _, _| {
            if let Some(handler) = &cb {
                handler(StageEvent::ReturnToYourVideo);
            }
        });

    div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex()
        .items_center()
        .justify_center()
        .child(
            page_card(theme, 18.0)
                .p(px(20.0))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(12.0))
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

/// Renders the decision question first at the top with a crisp sapphire accent bar (zero eyebrow,
/// zero harsh yellow highlight rectangle).
fn render_decision_question(
    decision: &DecisionPayload,
    content_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let headline_size = Geometry::headline_size_for_width(content_w).clamp(20.0, 26.0);

    let question_row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .w(px(3.5))
                .h(px(headline_size))
                .rounded(px(999.0))
                .flex_shrink_0()
                .bg(theme.accent),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .font_family(fonts.display.clone())
                .text_size(px(headline_size))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.fg0)
                .child(crate::reach::says(decision.question.clone())),
        );

    let mut block = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(5.0))
        .child(question_row);

    if let Some(detail) = &decision.context_detail
        && !detail.trim().is_empty()
    {
        block = block.child(
            div()
                .pl(px(13.5))
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg_mid)
                .child(crate::reach::says(detail.clone())),
        );
    }

    block
}

/// Renders the luminous sapphire span indicator marking which part of the video this pick decides.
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
    let theme_copy = *theme;

    Some(
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div().w_full().h(px(6.0)).relative().child(
                    canvas(
                        |_bounds, _window, _cx| (),
                        move |bounds, (), window, _cx| {
                            let w = f32::from(bounds.size.width).max(12.0);
                            let h = f32::from(bounds.size.height).max(4.0);
                            paint_optical_surface(
                                bounds,
                                999.0,
                                OpticalMaterial::BrushedMetal,
                                false,
                                &theme_copy,
                                window,
                            );
                            let sx = w * left_frac;
                            let sw = (w * span_frac).clamp(8.0, (w - sx).max(8.0));
                            let rail_h = (h - 1.0).max(3.0);
                            window.paint_quad(PaintQuad {
                                bounds: Bounds::new(
                                    point(bounds.origin.x + px(sx), bounds.origin.y + px(0.5)),
                                    size(px(sw), px(rail_h)),
                                ),
                                corner_radii: Corners::all(px(rail_h * 0.5)),
                                background: linear_gradient(
                                    90.0,
                                    linear_color_stop(hex(crate::cinema::STEEL), 0.0),
                                    linear_color_stop(hex(crate::cinema::SILVER), 1.0),
                                ),
                                border_widths: Edges::all(px(0.0)),
                                border_color: transparent_black(),
                                border_style: BorderStyle::Solid,
                            });
                        },
                    )
                    .size_full(),
                ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .font_family(fonts.display.clone())
                    .text_size(px(Geometry::TEXT_MONO_CHIP))
                    .text_color(theme.fg1)
                    .child(format!(
                        "Applies to {} to {}",
                        format_precise_short_time(start),
                        format_precise_short_time(end)
                    ))
                    .child(format_precise_short_time(total)),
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
    let mat = if highlighted {
        OpticalMaterial::AuroFlow
    } else {
        OpticalMaterial::LiquidGlass {
            sheet: false,
            over_stage: true,
        }
    };
    let fg = if highlighted {
        theme.sapphire_ink
    } else {
        hex(0xf4f7fc)
    };

    div()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(9.0))
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .font_family(fonts.display.clone())
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::BOLD)
        .text_color(fg)
        .child(optical_surface_backdrop(mat, 9.0, theme))
        .child(label.into())
}

/// Blind side-by-side layout for `Judge` (2 frames) and `Pick` (synced dual videos)
/// with equal frame sizes and clear `1` / `2` / `Same` buttons.
fn render_blind_compare(
    decision: &DecisionPayload,
    content_w: f32,
    stage_h: f32,
    video_image: Option<Arc<RenderImage>>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let is_video_pick = decision.kind == DecisionKind::Pick;
    let frame_w = ((content_w - 14.0) * 0.5).max(180.0);
    // Leave room for the question, the answer buttons and the span bar under the frames.
    let frame_h = (frame_w * 9.0 / 16.0)
        .clamp(150.0, 290.0)
        .min((stage_h - 196.0).max(110.0));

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
        let slot_idx = usize::from(num - 1);
        let active = decision.watched_index == slot_idx;
        let watch_cb = on_event.cloned();
        let slot_id = ElementId::Name(SharedString::from(format!("compare-slot-{num}")));
        let mut frame = div()
            .id(slot_id)
            .control(gpui::Role::RadioButton, format!("Watch {title}"), theme)
            .aria_selected(active)
            .flex_1()
            .min_w(px(0.0))
            .h(px(frame_h))
            .relative()
            .rounded(px(16.0))
            .bg(hex(0x090c12))
            .border_1()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(crate::components::control_wash(16.0, false, theme))
            .hover({
                let hover_rim = theme.sapphire_rim;
                move |s| s.border_color(hover_rim)
            })
            .on_click(move |_ev, _window, _cx| {
                if let Some(handler) = &watch_cb {
                    handler(StageEvent::WatchDecisionOption(slot_idx));
                }
            });

        if let Some(image) = img_opt {
            frame = frame.child(img(image).size_full().object_fit(ObjectFit::Contain));
            if num == 2 {
                // Subtle cool studio grade veil distinguishes Option 2 live preview when sharing
                // the stage render buffer.
                frame = frame.child(div().absolute().inset_0().bg(hexa(0x0c11171a)));
            }
        } else {
            frame = frame.child(
                div()
                    .w(gpui::relative(0.68))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w(gpui::relative(0.74))
                            .h(px(10.0))
                            .rounded(px(3.0))
                            .bg(hex(crate::cinema::SILVER)),
                    )
                    .child(
                        div()
                            .w(gpui::relative(0.48))
                            .h(px(7.0))
                            .rounded(px(3.0))
                            .bg(hexa(0xe4ecf866)),
                    )
                    .child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xf2f0ea))
                            .child(title.clone()),
                    ),
            );
        }

        let frame = frame
            .child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .left(px(10.0))
                    .child(letter_badge(
                        num.to_string(),
                        Geometry::DECISION_BADGE_SKETCH_SIZE,
                        active,
                        theme,
                        fonts,
                    )),
            )
            .child(
                div()
                    .absolute()
                    .left(px(10.0))
                    .bottom(px(10.0))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(999.0))
                    .bg(hexa(0x080c14cc))
                    .border_1()
                    .border_color(hexa(0xffffff24))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hex(0xf4f7fc))
                    .child(title),
            );

        // The watched slot's rim eases over when the watched option changes.
        let idle_rim = if theme.mode == ThemeMode::Dark {
            hexa(0xffffff22)
        } else {
            theme.line
        };
        let lit_rim = theme.sapphire_rim;
        crate::motion::tween_on(
            SharedString::from(format!("compare-slot-tone-{num}")),
            active,
            move |t| frame.border_color(crate::motion::mix(idle_rim, lit_rim, t)),
        )
    };

    let answer = |id: &'static str, label: &'static str, event: StageEvent| {
        let on_event = on_event.cloned();
        button(id, label, theme).on_click(move |_, _, _| {
            if let Some(handler) = &on_event {
                handler(event.clone());
            }
        })
    };
    let small = |id, label, event| answer(id, label, event).size(ButtonSize::Small);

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
                .child(answer("compare-pick-1", "Pick 1", StageEvent::ComparePick(1)).lit(0.5))
                .child(answer("compare-pick-2", "Pick 2", StageEvent::ComparePick(2)).lit(0.5))
                .child(small("compare-same", "Same", StageEvent::CompareSame))
                .child(small(
                    "compare-both-bad",
                    "Neither",
                    StageEvent::JudgeBothBad,
                ))
                .child(small("compare-skip", "Skip", StageEvent::SkipDecision)),
        );

    if is_video_pick {
        action_row = action_row.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(Geometry::GAP))
                .child(small(
                    "compare-solo-1",
                    "Solo 1",
                    StageEvent::CompareSoloAudio(1),
                ))
                .child(small(
                    "compare-solo-2",
                    "Solo 2",
                    StageEvent::CompareSoloAudio(2),
                )),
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
                .child(render_slot(1, left_title, video_image.clone()))
                .child(render_slot(2, right_title, video_image)),
        )
        .child(hairline_divider(false, true, theme))
        .child(action_row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// One question, drawn in the side panel; Tab goes from button to button.
    struct Asked {
        state: AppState,
        on_event: StageEventHandler,
        focus: gpui::FocusHandle,
    }

    impl gpui::Render for Asked {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let theme = KinoTheme::for_mode(ThemeMode::Dark, false);
            let decision = self.state.decision.as_ref().expect("a question");
            let question = render_panel_question(decision, &theme, false, &self.on_event);
            div()
                .size_full()
                .track_focus(&self.focus)
                .on_key_down(|event, window, cx| {
                    if event.keystroke.key == "tab" {
                        window.focus_next(cx);
                    }
                })
                .child(question)
        }
    }

    #[gpui::test]
    fn an_approval_has_three_answers_and_no_note_box(cx: &mut gpui::TestAppContext) {
        for (kind, always) in [
            (DecisionKind::Approval, true),
            // A question kino always asks: no Always allow.
            (DecisionKind::Approval, false),
            (DecisionKind::Stop, false),
        ] {
            let mut state = AppState::demo_populated();
            state.decision = Some(DecisionPayload {
                kind,
                target: Default::default(),
                question: "Allow overwriting reel.mp4 with rev 3?".to_string(),
                context_detail: None,
                options: Vec::new(),
                watched_index: 0,
                span_start_secs: None,
                span_end_secs: None,
                note_text: String::new(),
                primary_label: String::new(),
                secondary_label: always.then(|| "Always allow".to_string()),
                reject_label: None,
                film: None,
            });
            let sent = Arc::new(Mutex::new(Vec::new()));
            let keep = Arc::clone(&sent);
            let on_event: StageEventHandler = Arc::new(move |event| {
                keep.lock().expect("sent").push(event);
            });
            let (view, cx) = cx.add_window_view(|_, cx| Asked {
                state,
                on_event,
                focus: cx.focus_handle(),
            });
            view.update_in(cx, |view, window, cx| window.focus(&view.focus, cx));
            cx.run_until_parked();

            let note_box = cx.debug_bounds("decision-note-input").is_some();
            assert_eq!(note_box, kind == DecisionKind::Stop, "{kind:?}");
            if kind == DecisionKind::Stop {
                continue;
            }
            // Tab reaches each answer, and one more press is back at Allow: there is no Never.
            for _ in 0..if always { 4 } else { 3 } {
                cx.simulate_keystrokes("tab enter");
                cx.simulate_event(gpui::KeyUpEvent {
                    keystroke: gpui::Keystroke::parse("enter").expect("enter"),
                });
            }
            let mut sent = sent.lock().expect("sent");
            if !always {
                assert!(matches!(sent[1], StageEvent::RejectDecision), "{sent:?}");
                sent.insert(1, StageEvent::AlwaysAllowDecision);
            }
            assert!(
                matches!(
                    sent.as_slice(),
                    [
                        StageEvent::ApproveDecision { with_note: false },
                        StageEvent::AlwaysAllowDecision,
                        StageEvent::RejectDecision,
                        StageEvent::ApproveDecision { with_note: false },
                    ]
                ),
                "{sent:?}"
            );
        }
    }
}
