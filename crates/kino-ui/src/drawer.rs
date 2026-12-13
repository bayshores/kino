//! Slim 3-View Drawer (`Chat`, `Activity`, `Project`) plus quiet `36px` idle edge rail.
//!
//! Consolidates the old 7-tab drawer into three calm surfaces while obeying every design rule:
//! - Plain agent labels (`"Agent"` / `"Agent 1"`), never invented names.
//! - Automatic `Crew` control strip inside `Activity` only when 2 or more agents run.
//! - Strictly omits every empty section inside `Project` (never draws a heading over empty text).
//! - No duplicate Render button inside `Project`.

use gpui::{AnyElement, Div, FontWeight, SharedString, div, hsla, prelude::*, px};

use crate::components::{
    ChipTone, badge_chip, compact_button, hairline_divider, segment_item, segmented_control,
    solid_button,
};
use crate::state::{
    ActivityTurn, AppState, ChatMessage, CheckSeverity, CrewMember, DrawerTab, InspectedFrame,
    MediaItem, QualityCheck, RenderRecord, StopCheckpoint, ToggleDrawer, ToolCallItem, UndoTurn,
    format_agent_label, format_short_time,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Renders the 3-view drawer or its slim `36px` idle-folded edge rail.
pub fn render_drawer(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
) -> AnyElement {
    if (state.drawer_idle_rail && !state.drawer_pinned) || width <= Geometry::DRAWER_RAIL_W + 4.0 {
        return render_drawer_rail(state, theme, fonts);
    }

    let body = match state.drawer_tab {
        DrawerTab::Chat => render_chat_view(state, theme, fonts),
        DrawerTab::Activity => render_activity_view(state, theme, fonts),
        DrawerTab::Project => render_project_view(state, theme, fonts),
    };

    div()
        .w_full()
        .h_full()
        .min_h(px(0.0))
        .bg(theme.bg0)
        .border_1()
        .border_color(theme.line)
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(render_tab_bar(state, theme, fonts))
        .child(body)
        .into_any_element()
}

/// Renders the quiet `DRAWER_RAIL_W` (`36px`) idle edge rail when the drawer is auto-folded.
pub fn render_drawer_rail(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> AnyElement {
    let open_checks = state.open_check_count();
    let dot_color = if state.held || state.voice.working {
        theme.yellow
    } else {
        theme.ok
    };

    let mut rail = div()
        .id("drawer-idle-rail")
        .w(px(Geometry::DRAWER_RAIL_W))
        .h_full()
        .flex_shrink_0()
        .bg(theme.well)
        .border_1()
        .border_color(theme.line)
        .py(px(10.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .cursor_pointer()
        .hover(|s| s.bg(theme.bg1))
        .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleDrawer), cx))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(dot_color))
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                        .text_color(theme.fg_mid)
                        .child("‹"),
                ),
        );

    if open_checks > 0 {
        rail = rail.child(badge_chip(
            open_checks.to_string(),
            ChipTone::Yellow,
            theme,
            fonts,
        ));
    }

    rail.into_any_element()
}

fn render_tab_bar(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let open_checks = state.open_check_count();
    let has_error = state
        .checks
        .iter()
        .any(|c| c.severity == CheckSeverity::Error);

    let mut bar = div()
        .w_full()
        .h(px(Geometry::DRAWER_TAB_BAR_H))
        .flex_shrink_0()
        .px(px(4.0))
        .bg(theme.well)
        .border_b_1()
        .border_color(theme.line)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0));

    for tab in DrawerTab::ALL {
        let active = state.drawer_tab == tab;
        let bg = if active {
            theme.solid
        } else {
            hsla(0.0, 0.0, 0.0, 0.0)
        };
        let fg = if active { theme.on_solid } else { theme.fg_mid };
        let hover_bg = if active { theme.solid } else { theme.bg1 };

        let mut chip = div()
            .id(SharedString::from(format!("drawer-tab-{}", tab.label())))
            .h(px(Geometry::DRAWER_TAB_CHIP_H))
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(Geometry::GAP))
            .bg(bg)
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
            .child(tab.label());

        if tab == DrawerTab::Project && open_checks > 0 {
            let tone = if has_error {
                ChipTone::Error
            } else {
                ChipTone::Yellow
            };
            chip = chip.child(badge_chip(open_checks.to_string(), tone, theme, fonts));
        } else if tab == DrawerTab::Activity && state.show_crew_bar() {
            chip = chip.child(badge_chip(
                state.crew.len().to_string(),
                ChipTone::Neutral,
                theme,
                fonts,
            ));
        }

        bar = bar.child(chip);
    }

    bar
}

// ============================================================================
// View 1: Chat (messages + inline frame-pinned notes + composer)
// ============================================================================

fn render_chat_view(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);
    let agent_label = format_agent_label(0, state.crew.len().max(1));

    let status_chip = if state.held {
        badge_chip("Held", ChipTone::Yellow, theme, fonts)
    } else if any_working {
        badge_chip("Working", ChipTone::Yellow, theme, fonts)
    } else {
        badge_chip("Ready", ChipTone::Ok, theme, fonts)
    };

    let filter = segmented_control(
        vec![
            segment_item("chat-filter-all", "All", !state.chat_notes_only, theme),
            segment_item(
                "chat-filter-notes",
                "Frame notes",
                state.chat_notes_only,
                theme,
            ),
        ],
        theme,
    );

    let mut header_right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP))
        .child(filter);
    if any_working {
        header_right = header_right.child(compact_button("chat-stop-agent", "Stop", false, theme));
    }

    let header = div()
        .w_full()
        .flex_shrink_0()
        .px(px(Geometry::INSET))
        .py(px(8.0))
        .border_b_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(Geometry::GAP))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_BODY))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .whitespace_nowrap()
                        .child(agent_label),
                )
                .child(status_chip),
        )
        .child(header_right);

    let visible: Vec<&ChatMessage> = state
        .chat_messages
        .iter()
        .filter(|m| !state.chat_notes_only || m.is_frame_note)
        .collect();

    let mut list = div()
        .id("drawer-chat-scroll")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .px(px(Geometry::INSET))
        .py(px(12.0))
        .flex()
        .flex_col()
        .gap(px(12.0));

    if visible.is_empty() {
        let empty_copy = if state.chat_notes_only {
            "No frame notes on this cut yet."
        } else {
            "Ask for a cut, drop a file, or leave a note on any frame."
        };
        list = list.child(
            div()
                .py(px(12.0))
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg1)
                .child(empty_copy),
        );
    } else {
        for msg in visible {
            list = list.child(render_chat_message(msg, state.crew.len(), theme, fonts));
        }
    }

    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .child(header)
        .child(list)
        .child(render_chat_composer(state, theme, fonts))
}

fn render_chat_message(
    msg: &ChatMessage,
    crew_total: usize,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let sender = if msg.is_user {
        "You".to_string()
    } else {
        format_agent_label(0, crew_total.max(1))
    };

    let mut left_meta = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP))
        .child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if msg.is_user { theme.fg0 } else { theme.fg_mid })
                .child(sender),
        );

    if let Some(secs) = msg.frame_time_secs {
        let tone = if msg.is_frame_note {
            ChipTone::Yellow
        } else {
            ChipTone::Neutral
        };
        left_meta = left_meta.child(
            div()
                .id(SharedString::from(format!("chat-time-{}", msg.id)))
                .cursor_pointer()
                .child(badge_chip(format_short_time(secs), tone, theme, fonts)),
        );
    }

    let meta_row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(Geometry::GAP))
        .child(left_meta)
        .child(
            div()
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg2)
                .child(msg.timestamp_label.clone()),
        );

    let mut card = div()
        .w_full()
        .pb(px(10.0))
        .border_b_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(meta_row)
        .child(
            div()
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg0)
                .child(msg.text.clone()),
        );

    if !msg.work_steps.is_empty() {
        let done = msg.work_steps.iter().filter(|s| s.done).count();
        let total = msg.work_steps.len();
        let summary = if done == total {
            format!("{total} {} done", if total == 1 { "step" } else { "steps" })
        } else {
            format!("{done} of {total} steps")
        };

        let mut steps_box = div()
            .w_full()
            .mt(px(2.0))
            .pl(px(10.0))
            .py(px(4.0))
            .border_l_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .font_family(fonts.mono.clone())
                    .text_size(px(Geometry::TEXT_MONO_CHIP))
                    .text_color(theme.fg1)
                    .child(summary),
            );

        for step in &msg.work_steps {
            let dot = if step.done { theme.ok } else { theme.yellow };
            steps_box = steps_box.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(Geometry::GAP))
                    .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(dot))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                            .text_color(theme.fg_mid)
                            .child(step.summary.clone()),
                    ),
            );
        }

        card = card.child(steps_box);
    }

    card
}

fn render_chat_composer(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let frame_label = format_short_time(state.playhead_secs);

    div()
        .w_full()
        .flex_shrink_0()
        .p(px(10.0))
        .bg(theme.well)
        .border_t_1()
        .border_color(theme.line)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .min_h(px(42.0))
                .px(px(10.0))
                .py(px(8.0))
                .bg(theme.bg0)
                .border_1()
                .border_color(theme.line)
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg2)
                .child("Tell the agent what to change..."),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(Geometry::GAP))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(Geometry::GAP))
                        .child(compact_button(
                            "chat-studio-picker",
                            "+ Studio",
                            false,
                            theme,
                        ))
                        .child(
                            compact_button("chat-comment-frame", "Comment on frame", false, theme)
                                .child(badge_chip(frame_label, ChipTone::Neutral, theme, fonts)),
                        ),
                )
                .child(
                    solid_button("chat-send", "Send", false, theme).h(px(Geometry::BTN_COMPACT_H)),
                ),
        )
}

// ============================================================================
// View 2: Activity (automatic multi-agent Crew strip + turns + inline diff)
// ============================================================================

fn render_activity_view(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let count_text = match state.activity_turns.len() {
        0 => "No edits yet".to_string(),
        1 => "1 edit".to_string(),
        n => format!("{n} edits"),
    };

    let controls_header = div()
        .w_full()
        .flex_shrink_0()
        .px(px(Geometry::INSET))
        .py(px(8.0))
        .border_b_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(Geometry::GAP))
        .child(
            div()
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_META))
                .text_color(theme.fg1)
                .child(count_text),
        )
        .child(compact_button(
            "activity-raw-toggle",
            "Raw calls",
            state.activity_raw_calls,
            theme,
        ));

    let mut container = div().flex_1().min_h(px(0.0)).w_full().flex().flex_col();

    if state.show_crew_bar() {
        container = container.child(render_crew_strip(&state.crew, theme, fonts));
    }

    container = container.child(controls_header);

    let mut list = div()
        .id("drawer-activity-scroll")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .flex()
        .flex_col();

    if state.activity_turns.is_empty() {
        list = list.child(
            div()
                .p(px(Geometry::INSET))
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg1)
                .child("Edits and frame checks appear here as the agent works."),
        );
    } else {
        for turn in &state.activity_turns {
            list = list.child(render_activity_turn(
                turn,
                state.activity_raw_calls,
                state.show_crew_bar(),
                theme,
                fonts,
            ));
        }
    }

    container.child(list)
}

fn render_crew_strip(crew: &[CrewMember], theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let total = crew.len();
    let mut strip = div()
        .w_full()
        .flex_shrink_0()
        .bg(theme.well)
        .border_b_1()
        .border_color(theme.line)
        .flex()
        .flex_col();

    for (idx, member) in crew.iter().enumerate() {
        let label = format_agent_label(member.index, total);
        let hold_id = SharedString::from(format!("crew-hold-{}", member.id));
        let hold_btn = if member.held {
            div()
                .id(hold_id)
                .h(px(Geometry::BTN_COMPACT_H))
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.yellow)
                .border_1()
                .border_color(theme.yellow)
                .text_color(theme.on_yellow)
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .child("Hold")
        } else {
            compact_button(hold_id, "Hold", false, theme)
        };

        let mut actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(Geometry::GAP))
            .flex_shrink_0()
            .child(compact_button(
                SharedString::from(format!("crew-watch-{}", member.id)),
                "Watch",
                member.watched,
                theme,
            ))
            .child(hold_btn);

        if member.working {
            actions = actions.child(compact_button(
                SharedString::from(format!("crew-stop-{}", member.id)),
                "Stop",
                false,
                theme,
            ));
        }

        let mut row = div()
            .w_full()
            .min_h(px(Geometry::ACTIVITY_ROW_MIN_H))
            .px(px(Geometry::INSET))
            .py(px(6.0))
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
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(badge_chip(
                        label,
                        ChipTone::Agent(member.index),
                        theme,
                        fonts,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                            .text_color(theme.fg_mid)
                            .child(member.status.clone()),
                    ),
            )
            .child(actions);

        if idx + 1 < total {
            row = row.border_b_1().border_color(theme.line_soft);
        }

        strip = strip.child(row);
    }

    strip
}

fn render_activity_turn(
    turn: &ActivityTurn,
    raw_calls: bool,
    multi_agent: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let mut header_right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .flex_shrink_0()
        .child(
            div()
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg2)
                .child(turn.timestamp_label.clone()),
        );

    if turn.can_undo {
        header_right = header_right.child(
            compact_button(
                SharedString::from(format!("turn-undo-{}", turn.id)),
                "Undo",
                false,
                theme,
            )
            .on_click(|_, window, cx| window.dispatch_action(Box::new(UndoTurn), cx)),
        );
    }

    let turn_header = div()
        .w_full()
        .min_h(px(Geometry::ACTIVITY_ROW_MIN_H))
        .px(px(Geometry::INSET))
        .py(px(6.0))
        .bg(theme.well)
        .border_b_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(Geometry::TEXT_BODY))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg0)
                .child(turn.summary.clone()),
        )
        .child(header_right);

    let mut section = div().w_full().flex().flex_col().child(turn_header);

    if turn.expanded {
        for call in &turn.calls {
            section = section.child(render_tool_call(
                call,
                raw_calls,
                multi_agent,
                !turn.can_undo,
                theme,
                fonts,
            ));
        }
    }

    section
}

fn render_tool_call(
    call: &ToolCallItem,
    raw_calls: bool,
    multi_agent: bool,
    show_call_undo: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let dot_color = if multi_agent {
        theme.agent_color(call.agent_index)
    } else {
        theme.fg2
    };

    let mut content = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .text_color(theme.fg0)
                .child(call.summary.clone()),
        );

    if raw_calls {
        content = content.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(Geometry::GAP))
                .child(badge_chip(
                    call.tool_name.clone(),
                    ChipTone::Neutral,
                    theme,
                    fonts,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .font_family(fonts.mono.clone())
                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                        .text_color(theme.fg1)
                        .child(call.detail.clone()),
                ),
        );
    }

    let mut trailing = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP))
        .flex_shrink_0()
        .child(
            div()
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg2)
                .child(call.duration_label.clone()),
        );

    if call.can_see {
        trailing = trailing.child(compact_button(
            SharedString::from(format!("call-see-{}", call.id)),
            "See",
            false,
            theme,
        ));
    }

    if show_call_undo && call.can_undo {
        trailing = trailing.child(
            compact_button(
                SharedString::from(format!("call-undo-{}", call.id)),
                "Undo",
                false,
                theme,
            )
            .on_click(|_, window, cx| window.dispatch_action(Box::new(UndoTurn), cx)),
        );
    }

    let top_row = div()
        .w_full()
        .min_h(px(Geometry::ACTIVITY_ROW_MIN_H))
        .px(px(Geometry::INSET))
        .py(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(div().w(px(6.0)).h(px(6.0)).flex_shrink_0().bg(dot_color))
        .child(content)
        .child(trailing);

    let mut wrapper = div()
        .w_full()
        .border_b_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_col()
        .child(top_row);

    if !call.inspected_frames.is_empty() {
        wrapper = wrapper.child(render_inspected_frames(
            &call.inspected_frames,
            theme,
            fonts,
        ));
    }

    wrapper
}

fn render_inspected_frames(
    frames: &[InspectedFrame],
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let mut strip = div()
        .w_full()
        .px(px(Geometry::INSET))
        .pb(px(10.0))
        .flex()
        .flex_row()
        .gap(px(8.0));

    for frame in frames {
        strip = strip.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .p(px(8.0))
                .bg(theme.bg1)
                .border_1()
                .border_color(theme.line_soft)
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(Geometry::GAP))
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .child(frame.label.clone()),
                        )
                        .child(badge_chip(
                            format_short_time(frame.time_secs),
                            ChipTone::Neutral,
                            theme,
                            fonts,
                        )),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .text_color(theme.fg1)
                        .child(frame.note.clone()),
                ),
        );
    }

    strip
}

// ============================================================================
// View 3: Project (Brief, Plan, Checks, Stops, Media, Renders - omits empty!)
// ============================================================================

fn render_project_view(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let facts_line = format!(
        "{}, {} fps, {}",
        state.project.aspect_label,
        state.project.fps,
        format_short_time(state.project.duration_secs)
    );

    let facts_header = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_SECTION))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.fg0)
                .child(state.project.title.clone()),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(Geometry::TEXT_MONO_META))
                        .text_color(theme.fg1)
                        .child(facts_line),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(Geometry::GAP))
                        .child(compact_button(
                            "project-add-files",
                            "Add files",
                            false,
                            theme,
                        ))
                        .child(compact_button(
                            "project-message-agent",
                            "Message agent",
                            false,
                            theme,
                        )),
                ),
        );

    let mut scroll = div()
        .id("drawer-project-scroll")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .p(px(Geometry::INSET))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(facts_header);

    // CRITICAL: strictly omit every section that has no items!
    if !state.brief_summary.trim().is_empty() {
        scroll = scroll.child(hairline_divider(false, true, theme)).child(
            project_section("Brief", None, theme).child(
                div()
                    .text_size(px(Geometry::TEXT_BODY))
                    .text_color(theme.fg_mid)
                    .child(state.brief_summary.clone()),
            ),
        );
    }

    if !state.plan_steps.is_empty() {
        let mut plan_list = div().w_full().flex().flex_col().gap(px(6.0));
        for (idx, step) in state.plan_steps.iter().enumerate() {
            plan_list = plan_list.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(8.0))
                    .child(
                        div()
                            .font_family(fonts.mono.clone())
                            .text_size(px(Geometry::TEXT_MONO_META))
                            .text_color(theme.fg1)
                            .child(format!("{}.", idx + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(Geometry::TEXT_BODY))
                            .text_color(theme.fg0)
                            .child(step.clone()),
                    ),
            );
        }
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Plan", None, theme).child(plan_list));
    }

    if !state.checks.is_empty() {
        let open = state.open_check_count();
        let chip =
            (open > 0).then(|| badge_chip(format!("{open} open"), ChipTone::Yellow, theme, fonts));
        let col = state
            .checks
            .iter()
            .fold(div().w_full().flex().flex_col().gap(px(8.0)), |acc, chk| {
                acc.child(render_check_row(chk, theme, fonts))
            });
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Checks", chip, theme).child(col));
    }

    if !state.stops.is_empty() {
        let col = state.stops.iter().fold(
            div().w_full().flex().flex_col().gap(px(6.0)),
            |acc, stop| acc.child(render_stop_row(stop, theme, fonts)),
        );
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Stops", None, theme).child(col));
    }

    if !state.media.is_empty() {
        let col = state.media.iter().fold(
            div().w_full().flex().flex_col().gap(px(6.0)),
            |acc, item| acc.child(render_media_row(item, theme, fonts)),
        );
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Media", None, theme).child(col));
    }

    if !state.renders.is_empty() {
        let col = state
            .renders
            .iter()
            .fold(div().w_full().flex().flex_col().gap(px(8.0)), |acc, rec| {
                acc.child(render_record_row(rec, theme, fonts))
            });
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Renders", None, theme).child(col));
    }

    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .child(scroll)
}

fn project_section(title: &'static str, trailing: Option<Div>, theme: &KinoTheme) -> Div {
    let mut heading = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(Geometry::GAP))
        .child(
            div()
                .text_size(px(Geometry::TEXT_ROW_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child(title),
        );
    if let Some(chip) = trailing {
        heading = heading.child(chip);
    }
    div().w_full().flex().flex_col().gap(px(8.0)).child(heading)
}

fn render_check_row(chk: &QualityCheck, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let (tone, label) = match chk.severity {
        CheckSeverity::Ok => (ChipTone::Ok, "Pass"),
        CheckSeverity::Warning => (ChipTone::Yellow, "Warning"),
        CheckSeverity::Error => (ChipTone::Error, "Issue"),
    };

    div()
        .w_full()
        .p(px(8.0))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(Geometry::GAP))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(Geometry::GAP))
                        .child(badge_chip(label, tone, theme, fonts))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.fg0)
                                .child(chk.title.clone()),
                        ),
                )
                .child(badge_chip(
                    format_short_time(chk.frame_time_secs),
                    ChipTone::Neutral,
                    theme,
                    fonts,
                )),
        )
        .child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .text_color(theme.fg1)
                .child(chk.detail.clone()),
        )
}

fn render_stop_row(stop: &StopCheckpoint, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let (tone, label) = if stop.reached {
        (ChipTone::Ok, "Done")
    } else if stop.enabled {
        (ChipTone::Yellow, "On")
    } else {
        (ChipTone::Neutral, "Off")
    };

    div()
        .w_full()
        .min_h(px(Geometry::BTN_COMPACT_H))
        .px(px(8.0))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(Geometry::GAP))
        .child(
            div()
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg0)
                .child(stop.label.clone()),
        )
        .child(badge_chip(label, tone, theme, fonts))
}

fn render_media_row(item: &MediaItem, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let meta = format!(
        "{}, {}, {}",
        item.kind_label, item.duration_label, item.size_label
    );
    div()
        .w_full()
        .p(px(8.0))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .w_full()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg0)
                .child(item.name.clone()),
        )
        .child(
            div()
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg1)
                .child(meta),
        )
}

fn render_record_row(rec: &RenderRecord, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let (tone, status) = if rec.succeeded {
        (ChipTone::Ok, "Saved")
    } else {
        (ChipTone::Error, "Failed")
    };
    let meta = format!("{}, {}", rec.size_label, rec.created_label);

    let mut row = div()
        .w_full()
        .p(px(8.0))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line_soft)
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
                .gap(px(3.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(Geometry::GAP))
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.fg0)
                                .child(rec.format_label.clone()),
                        )
                        .child(badge_chip(status, tone, theme, fonts)),
                )
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                        .text_color(theme.fg1)
                        .child(meta),
                ),
        );

    if rec.succeeded {
        row = row.child(compact_button(
            SharedString::from(format!("render-reveal-{}", rec.id)),
            "Show in Finder",
            false,
            theme,
        ));
    }

    row
}
