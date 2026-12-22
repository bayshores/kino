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
    AnyElement, BorderStyle, Bounds, Corners, Div, Edges, ElementId, FontWeight, ObjectFit,
    PaintQuad, RenderImage, SharedString, Stateful, canvas, div, img, linear_color_stop,
    linear_gradient, point, prelude::*, px, relative, size, transparent_black,
};

use crate::components::{
    ChipTone, CrystalTone, OpticalMaterial, badge_chip, compact_button, crystal_button,
    hairline_divider, machined_well, optical_drop_shadows, optical_surface_backdrop, page_card,
    paint_optical_surface,
};
use crate::input::{input_border_color, render_editable_line};
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{AppState, DecisionKind, DecisionOption, DecisionPayload, format_short_time};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode};
/// Matte look: the fixed sketch colors on this screen lose their blue tint.
fn hex(color: u32) -> gpui::Hsla {
    crate::theme::matte_neutral(crate::theme::hex(color))
}

/// Same as `hex`, for a color with transparency.
fn hexa(color: u32) -> gpui::Hsla {
    crate::theme::matte_neutral(crate::theme::hexa(color))
}

/// Formats a span or shot timestamp, preserving tenths when non-integer so `4.5s`
/// displays as `0:04.5` instead of rounding up to `0:05`.
fn format_precise_short_time(secs: f64) -> String {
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

    // The side panel asks the question; the stage repeats it only while the panel is shut.
    let panel_shut = !state.drawer_open || (state.drawer_idle_rail && !state.drawer_pinned);
    let header = panel_shut.then(|| render_decision_question(decision, content_w, theme, fonts));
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
            .glow(crate::lettering::Ink::wait().accent)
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
                .child(decision.question.clone()),
        );
    let words = |text: String| {
        div()
            .px(px(4.0))
            .pb(px(6.0))
            .text_size(px(16.0))
            .line_height(px(23.0))
            .child(text)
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
        return column.children(agent_pick(decision).map(words));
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

    let approval = decision.kind == DecisionKind::Approval;
    let primary = Some(decision.primary_label.clone());
    let primary = worded(&primary, if approval { "Allow once" } else { "Approve" });
    let second = worded(
        &decision.secondary_label,
        if approval {
            "Always allow"
        } else {
            "Approve with note"
        },
    );
    let reject = worded(
        &decision.reject_label,
        if approval { "Not yet" } else { "Redo" },
    );
    let on_note = on_event.clone();
    let note = crate::cinema::slab(crate::cinema::SlabTone::Shade, theme)
        .id("decision-note-input")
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
    column = column
        .child(note)
        .child(answer(
            "decision-approve".into(),
            primary,
            StageEvent::ApproveDecision { with_note: false },
        ))
        .child(answer(
            "decision-secondary".into(),
            second,
            if approval {
                StageEvent::AlwaysAllowDecision
            } else {
                StageEvent::ApproveDecision { with_note: true }
            },
        ))
        .child(answer(
            "decision-stop-reject".into(),
            reject,
            StageEvent::RejectDecision,
        ));
    if approval {
        column = column.child(answer(
            "decision-never".into(),
            "Never".to_string(),
            StageEvent::NeverAllowDecision,
        ));
    }
    column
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
                .child(decision.question.clone()),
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
                .child(detail.clone()),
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
                                    linear_color_stop(hex(0x286ce0), 0.0),
                                    linear_color_stop(hex(0x76c8ff), 1.0),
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
        OpticalMaterial::AuroFlow(CrystalTone::Sapphire)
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
        .shadow(optical_drop_shadows(mat, false, theme))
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
    let h = if primary {
        Geometry::BTN_H
    } else {
        Geometry::BTN_COMPACT_H
    };
    let tone = if highlighted {
        CrystalTone::Sapphire
    } else {
        CrystalTone::Neutral
    };

    crystal_button(id, label, tone, h, theme)
        .px(px(14.0))
        .on_click(move |_ev, _window, _cx| {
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
        0 => hex(0x0a0d14),
        1 => hex(0x0d121c),
        _ => hex(0x0b1019),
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
        // Distinct non-text motion composition cues inset away from the top-left badge
        // so bars NEVER collide with [A]/[B]/[C] and zero flat yellow appears.
        let cue = match idx % 3 {
            0 => div()
                .w(gpui::relative(0.58))
                .pl(px(28.0))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .w(gpui::relative(0.76))
                        .h(px(12.0))
                        .rounded(px(3.0))
                        .bg(hex(0xe8eef8)),
                )
                .child(
                    div()
                        .w(gpui::relative(0.48))
                        .h(px(8.0))
                        .rounded(px(3.0))
                        .bg(hexa(0xc2cee077)),
                )
                .child(
                    div()
                        .w(gpui::relative(0.56))
                        .h(px(4.0))
                        .rounded(px(999.0))
                        .bg(hex(0x58b2ff)),
                ),
            1 => div()
                .w(gpui::relative(0.62))
                .pl(px(32.0))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(6.0))
                .child(
                    div()
                        .w(gpui::relative(0.82))
                        .h(px(9.0))
                        .rounded(px(3.0))
                        .bg(hex(0x6ec0ff)),
                )
                .child(
                    div()
                        .w(gpui::relative(0.54))
                        .h(px(6.0))
                        .rounded(px(3.0))
                        .bg(hexa(0xe4ecf877)),
                ),
            _ => div()
                .w(gpui::relative(0.64))
                .pl(px(36.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .h(px(7.0))
                        .rounded(px(3.0))
                        .bg(hexa(0xe4ecf8aa)),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(7.0))
                        .rounded(px(3.0))
                        .bg(hexa(0x58b2ffaa)),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(7.0))
                        .rounded(px(3.0))
                        .bg(hexa(0xe4ecf899)),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(7.0))
                        .rounded(px(3.0))
                        .bg(hexa(0xe4ecf855)),
                ),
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
                28.0,
                watched || option.recommended,
                theme,
                fonts,
            )),
    )
}

/// Round 4 sketch / variant layout: watched option big on the left, other options stacked
/// on the right, each inside a sculpted Liquid Glass choice card with AuroFlow Sapphire Pick pills.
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
    // Every option keeps its place in the list; the watched one is marked with a rim, so
    // choosing what to watch never reorders the cards.
    let others: Vec<(usize, &DecisionOption)> = decision.options.iter().enumerate().collect();

    let narrow = content_w < 680.0 || decision.options.len() < 2;
    let left_w = if narrow {
        content_w
    } else {
        (content_w * 0.5).floor()
    };
    let right_w = if narrow {
        content_w
    } else {
        (content_w - left_w - 14.0).max(240.0)
    };
    let has_reject = decision
        .reject_label
        .as_ref()
        .is_some_and(|s| !s.trim().is_empty());
    // Question, gaps, span bar and the card's own text row; plus the reject row when present.
    let reserved_vertical = if has_reject { 250.0 } else { 206.0 };
    let main_preview_h = if narrow {
        (stage_h * 0.22).clamp(100.0, 156.0)
    } else {
        ((left_w - 20.0) * 9.0 / 16.0).min((stage_h - reserved_vertical).clamp(112.0, 186.0))
    };

    // Watched option in a crisp LiquidGlass choice card with sapphire active rim.
    let watched_col = page_card(theme, 18.0)
        .w(px(left_w))
        .p(px(12.0))
        .when(!crate::theme::matte_look(), |el| {
            el.border_1().border_color(theme.sapphire_rim)
        })
        .flex()
        .flex_col()
        .gap(px(10.0))
        // A newly watched option's picture and words fade in over the card, which stays put.
        .child(
            crate::motion::entrance(
                ("sketch-watched-preview", watched_idx),
                div()
                    .w_full()
                    .h(px(main_preview_h))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(if crate::theme::matte_look() {
                        gpui::transparent_black()
                    } else if theme.mode == ThemeMode::Dark {
                        hexa(0xffffff22)
                    } else {
                        hexa(0x12161f1e)
                    })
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
            .duration(crate::motion::MotionSpec::ITEM_ENTER)
            .rise(0.0),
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
                    crate::motion::entrance(
                        ("sketch-watched-words", watched_idx),
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .font_family(fonts.display.clone())
                                    .text_size(px(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg0)
                                    .child(watched.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.fg1)
                                    .child(watched.detail.clone()),
                            ),
                    )
                    .duration(crate::motion::MotionSpec::ITEM_ENTER)
                    .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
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

    // Other options stacked on the right: a small preview, the text, then the pick button.
    let right_col = div()
        .w(px(right_w))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .children(others.into_iter().map(|(idx, opt)| {
            let watch_cb = on_event.cloned();
            let preview_id = ElementId::Name(SharedString::from(format!("decision-watch-{idx}")));
            let rim_radius = if crate::theme::matte_look() {
                10.0
            } else {
                16.0
            };
            page_card(theme, 16.0)
                .w_full()
                .p(px(9.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(crate::components::steady_rim(
                    SharedString::from(format!("sketch-rim-{}", opt.id)),
                    idx == watched_idx,
                    rim_radius,
                    theme.sapphire_rim,
                ))
                .child(
                    div()
                        .id(preview_id)
                        .w(px(104.0))
                        .h(px(60.0))
                        .flex_shrink_0()
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(if crate::theme::matte_look() {
                            gpui::transparent_black()
                        } else if theme.mode == ThemeMode::Dark {
                            hexa(0xffffff1e)
                        } else {
                            hexa(0x12161f1e)
                        })
                        .overflow_hidden()
                        .cursor_pointer()
                        .child(crate::components::control_wash(10.0, false, theme))
                        .hover({
                            let border = theme.accent;
                            move |s| s.border_color(border)
                        })
                        .on_click(move |_ev, _window, _cx| {
                            if let Some(handler) = &watch_cb {
                                handler(StageEvent::WatchDecisionOption(idx));
                            }
                        })
                        .bg(if theme.mode == ThemeMode::Dark {
                            hex(0x0b0f17)
                        } else {
                            hex(0xe9edf3)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(letter_badge(
                            opt.letter.to_string(),
                            28.0,
                            opt.recommended,
                            theme,
                            fonts,
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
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
                                        .text_size(px(14.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg0)
                                        .child(opt.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme.fg1)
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
            .gap(px(14.0))
            .child(watched_col)
            .child(right_col)
    };

    // At least as tall as the stage (so the reject button sits at the bottom), taller when the
    // options need it (then the stage scrolls).
    let mut wrapper = div()
        .w_full()
        .min_h(relative(1.0))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(6.0))
        .child(main_grid);

    if let Some(reject_label) = &decision.reject_label
        && !reject_label.trim().is_empty()
    {
        let cb = on_event.cloned();
        let reject_btn = crystal_button(
            "decision-reject",
            reject_label.clone(),
            CrystalTone::Neutral,
            Geometry::BTN_COMPACT_H,
            theme,
        )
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

/// Text question round (`TryQuestion`): crisp `LiquidGlass` choice rows (`min_h = 78px`) with
/// `38x38` letter badges, title, detail, and individual `"Pick A"` crystal buttons.
fn render_question_round(
    decision: &DecisionPayload,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let mut list = div().w_full().flex().flex_col().gap(px(10.0)).children(
        decision.options.iter().enumerate().map(|(idx, opt)| {
            page_card(theme, 16.0)
                .w_full()
                .min_h(px(Geometry::DECISION_CHOICE_MIN_H))
                .px(px(16.0))
                .py(px(12.0))
                .child(crate::components::steady_rim(
                    SharedString::from(format!("question-rim-{}", opt.id)),
                    opt.recommended && !crate::theme::matte_look(),
                    16.0,
                    theme.sapphire_rim,
                ))
                .when(opt.recommended && crate::theme::matte_look(), |el| {
                    el.bg(theme.fg0.opacity(0.09))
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
        }),
    );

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
            crystal_button(
                "decision-q-your-call",
                "Let Agent decide",
                CrystalTone::Neutral,
                Geometry::BTN_H,
                theme,
            )
            .on_click(move |_ev, _window, _cx| {
                if let Some(handler) = &your_call_cb {
                    handler(StageEvent::DecisionYourCall);
                }
            }),
        );

    if let Some(reject_label) = &decision.reject_label
        && !reject_label.trim().is_empty()
    {
        let cb = on_event.cloned();
        footer = footer.child(
            crystal_button(
                "decision-q-reject",
                reject_label.clone(),
                CrystalTone::Neutral,
                Geometry::BTN_H,
                theme,
            )
            .on_click(move |_ev, _window, _cx| {
                if let Some(handler) = &cb {
                    handler(StageEvent::RejectDecision);
                }
            }),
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

    let mut context = page_card(theme, 18.0)
        .w_full()
        .p(px(16.0))
        .flex()
        .flex_col()
        .gap(px(12.0));

    if !is_approval && !state.storyboard.is_empty() {
        context = context.child(div().w_full().flex().flex_row().gap(px(8.0)).children(
            state.storyboard.iter().map(|shot| {
                let mat = OpticalMaterial::LiquidGlass {
                    sheet: false,
                    over_stage: false,
                };
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .p(px(10.0))
                    .rounded(px(12.0))
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(optical_surface_backdrop(mat, 12.0, theme))
                    .child(crate::components::steady_rim(
                        SharedString::from(format!("shot-rim-{}", shot.index)),
                        shot.selected,
                        12.0,
                        theme.sapphire_rim,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(badge_chip(
                                format!("Shot {}", shot.index),
                                if shot.selected {
                                    ChipTone::Ok
                                } else {
                                    ChipTone::Neutral
                                },
                                theme,
                                fonts,
                            ))
                            .child(
                                div()
                                    .font_family(fonts.display.clone())
                                    .text_size(px(Geometry::TEXT_MONO_CHIP))
                                    .text_color(theme.fg1)
                                    .child(format_precise_short_time(shot.duration_secs)),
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
            }),
        ));
    }

    let note_cb = on_event.cloned();
    context = context.child(
        machined_well(theme, 12.0)
            .id("decision-note-input")
            .w_full()
            .min_h(px(44.0))
            .px(px(12.0))
            .py(px(10.0))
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
    let approve_btn = crystal_button(
        "decision-approve",
        primary_label,
        CrystalTone::Sapphire,
        Geometry::BTN_PRIMARY_H,
        theme,
    )
    .px(px(16.0))
    .on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &approve_cb {
            handler(StageEvent::ApproveDecision { with_note: false });
        }
    });

    let secondary_cb = on_event.cloned();
    let secondary_btn = crystal_button(
        "decision-secondary",
        secondary_label,
        CrystalTone::Neutral,
        Geometry::BTN_H,
        theme,
    )
    .on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &secondary_cb {
            if is_approval {
                handler(StageEvent::AlwaysAllowDecision);
            } else {
                handler(StageEvent::ApproveDecision { with_note: true });
            }
        }
    });

    let reject_cb = on_event.cloned();
    let reject_btn = crystal_button(
        "decision-stop-reject",
        reject_label,
        CrystalTone::Neutral,
        Geometry::BTN_H,
        theme,
    )
    .on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &reject_cb {
            handler(StageEvent::RejectDecision);
        }
    });

    let mut right_actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(reject_btn);

    if is_approval {
        let never_cb = on_event.cloned();
        right_actions = right_actions.child(
            crystal_button(
                "decision-never",
                "Never",
                CrystalTone::Neutral,
                Geometry::BTN_H,
                theme,
            )
            .on_click(move |_ev, _window, _cx| {
                if let Some(handler) = &never_cb {
                    handler(StageEvent::NeverAllowDecision);
                }
            }),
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
                frame = frame.child(div().absolute().inset_0().bg(hexa(0x1644881a)));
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
                            .bg(hex(0x58b2ff)),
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

        // The watched slot's rim and lift ease over when the watched option changes.
        let idle_rim = if theme.mode == ThemeMode::Dark {
            hexa(0xffffff22)
        } else {
            theme.line
        };
        let lit_rim = theme.sapphire_rim;
        let slot_shadow = |lifted| {
            optical_drop_shadows(
                OpticalMaterial::LiquidGlass {
                    sheet: false,
                    over_stage: false,
                },
                lifted,
                theme,
            )
        };
        let (flat, lifted) = (slot_shadow(false), slot_shadow(true));
        crate::motion::tween_on(
            SharedString::from(format!("compare-slot-tone-{num}")),
            active,
            move |t| {
                frame
                    .border_color(crate::motion::mix(idle_rim, lit_rim, t))
                    .shadow(crate::motion::mix_shadows(&flat, &lifted, t))
            },
        )
    };

    let pick1_cb = on_event.cloned();
    let pick1_btn = crystal_button(
        "compare-pick-1",
        "Pick 1",
        CrystalTone::Sapphire,
        Geometry::BTN_PRIMARY_H,
        theme,
    )
    .px(px(16.0))
    .on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &pick1_cb {
            handler(StageEvent::ComparePick(1));
        }
    });

    let pick2_cb = on_event.cloned();
    let pick2_btn = crystal_button(
        "compare-pick-2",
        "Pick 2",
        CrystalTone::Sapphire,
        Geometry::BTN_PRIMARY_H,
        theme,
    )
    .px(px(16.0))
    .on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &pick2_cb {
            handler(StageEvent::ComparePick(2));
        }
    });

    let same_cb = on_event.cloned();
    let same_btn = crystal_button(
        "compare-same",
        "Same",
        CrystalTone::Neutral,
        Geometry::BTN_H,
        theme,
    )
    .on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &same_cb {
            handler(StageEvent::CompareSame);
        }
    });

    let both_bad_cb = on_event.cloned();
    let both_bad_btn = crystal_button(
        "compare-both-bad",
        "Neither",
        CrystalTone::Neutral,
        Geometry::BTN_H,
        theme,
    )
    .on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &both_bad_cb {
            handler(StageEvent::JudgeBothBad);
        }
    });

    let skip_cb = on_event.cloned();
    let skip_btn =
        compact_button("compare-skip", "Skip", false, theme).on_click(move |_ev, _window, _cx| {
            if let Some(handler) = &skip_cb {
                handler(StageEvent::SkipDecision);
            }
        });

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
                .child(render_slot(1, left_title, video_image.clone()))
                .child(render_slot(2, right_title, video_image)),
        )
        .child(hairline_divider(false, true, theme))
        .child(action_row)
}
