//! Slim 3-View Drawer (`Chat`, `Activity`, `Project`) plus quiet `36px` idle edge rail.
//!
//! Consolidates the old 7-tab drawer into three calm surfaces while obeying every design rule:
//! - Plain agent labels (`"Agent"` / `"Agent 1"`), never invented names.
//! - Automatic `Crew` control strip inside `Activity` only when 2 or more agents run.
//! - Strictly omits every empty section inside `Project` (never draws a heading over empty text).
//! - No duplicate Render button inside `Project`.

use gpui::{
    AnyElement, App, Div, FontWeight, SharedString, Window, div, linear_color_stop,
    linear_gradient, prelude::*, px,
};

use crate::components::{
    ChipTone, CrystalTone, badge_chip, compact_button, crystal_button, glass_shadows,
    hairline_divider, liquid_glass_sheet, machined_well, segment_item, segmented_control,
};
use crate::input::render_editable_multiline;
use crate::state::{
    ActivityTurn, AppState, ChatMessage, CheckSeverity, CrewMember, DrawerTab, InspectedFrame,
    MediaItem, NeedsItem, QualityCheck, RenderRecord, StopCheckpoint, ToggleDrawer, ToolCallItem,
    UndoTurn, ViewerComment, format_agent_label, format_short_time,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode};

/// Live interactive composer state passed into `render_drawer_with`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DrawerInputState<'a> {
    pub composer_text: &'a str,
    pub composer_focused: bool,
    pub comment_on_frame: bool,
}

/// Interactive events emitted by controls inside the 3-View Drawer.
#[derive(Clone, Debug, PartialEq)]
pub enum DrawerEvent {
    ExpandRail,
    SelectTab(DrawerTab),
    SetChatNotesOnly(bool),
    FocusComposer,
    SendChat,
    ToggleCommentOnFrame,
    ToggleStudioPicker,
    InsertStudioPrompt(String),
    OpenStudio,
    OpenNeedsItem(String),
    AskToFixCheck(String),
    ReopenStop(String),
    SendCommentToAgent(String),
    StopAgent,
    ToggleRawCalls,
    UndoTurn,
    SeeCall(String),
    CrewWatch(String),
    CrewHold(String),
    CrewStop(String),
    AddFiles,
    MessageAgent,
    SeekToTime(f64),
    RevealRender(String),
}

/// Renders the 3-view drawer or its slim `36px` idle-folded edge rail with default action dispatch.
pub fn render_drawer(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
) -> AnyElement {
    render_drawer_with(
        state,
        theme,
        fonts,
        width,
        DrawerInputState::default(),
        |event, window, cx| match event {
            DrawerEvent::ExpandRail => window.dispatch_action(Box::new(ToggleDrawer), cx),
            DrawerEvent::UndoTurn => window.dispatch_action(Box::new(UndoTurn), cx),
            _ => {}
        },
    )
}

/// Renders the 3-view drawer or its slim `36px` idle-folded edge rail, routing every click through `on_event`.
pub fn render_drawer_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    input: DrawerInputState<'_>,
    on_event: F,
) -> AnyElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    if (state.drawer_idle_rail && !state.drawer_pinned) || width <= Geometry::DRAWER_RAIL_W + 4.0 {
        return render_drawer_rail_with(state, theme, fonts, on_event);
    }

    let body = match state.drawer_tab {
        DrawerTab::Chat => render_chat_view(state, theme, fonts, input, on_event.clone()),
        DrawerTab::Activity => render_activity_view(state, theme, fonts, on_event.clone()),
        DrawerTab::Project => render_project_view(state, theme, fonts, on_event.clone()),
    };

    let mut shell = liquid_glass_sheet(theme, 20.0)
        .w_full()
        .h_full()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(render_tab_bar(state, theme, fonts, on_event.clone()));

    if let Some(first_need) = state.needs_items.first() {
        shell = shell.child(render_needs_you_card(
            first_need,
            state.needs_items.len(),
            theme,
            fonts,
            on_event,
        ));
    }

    shell.child(body).into_any_element()
}

fn render_needs_you_card<F>(
    item: &NeedsItem,
    total_count: usize,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let id = item.id.clone();
    let count_badge = if total_count > 1 {
        format!("{total_count} waiting")
    } else {
        "Needs you".to_string()
    };

    div()
        .w_full()
        .flex_shrink_0()
        .px(px(Geometry::INSET))
        .py(px(8.0))
        .bg(theme.well)
        .border_b_1()
        .border_color(theme.needs_orange)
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
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded(px(Geometry::RADIUS_PILL))
                                .bg(theme.needs_orange)
                                .text_color(theme.on_needs_orange)
                                .font_family(fonts.mono.clone())
                                .text_size(px(Geometry::TEXT_MONO_CHIP))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(count_badge),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .child(item.label.clone()),
                        ),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .text_color(theme.fg1)
                        .child(item.detail.clone()),
                ),
        )
        .child(
            compact_button("drawer-needs-open", "Open", false, theme).on_click(
                move |_, window, cx| {
                    on_event(DrawerEvent::OpenNeedsItem(id.clone()), window, cx);
                },
            ),
        )
}

/// Renders the quiet `DRAWER_RAIL_W` (`36px`) idle edge rail when the drawer is auto-folded.
pub fn render_drawer_rail(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> AnyElement {
    render_drawer_rail_with(state, theme, fonts, |_, window, cx| {
        window.dispatch_action(Box::new(ToggleDrawer), cx);
    })
}

fn render_drawer_rail_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> AnyElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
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
        .rounded(px(Geometry::RADIUS_CARD))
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
        .on_click(move |_, window, cx| on_event(DrawerEvent::ExpandRail, window, cx))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_end()
                        .gap(px(2.0))
                        .h(px(10.0))
                        .child(div().w(px(2.0)).h(px(5.0)).rounded(px(1.0)).bg(dot_color))
                        .child(div().w(px(2.0)).h(px(10.0)).rounded(px(1.0)).bg(dot_color))
                        .child(div().w(px(2.0)).h(px(7.0)).rounded(px(1.0)).bg(dot_color)),
                )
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

fn render_tab_bar<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let open_checks = state.open_check_count();
    let has_error = state
        .checks
        .iter()
        .any(|c| c.severity == CheckSeverity::Error);

    let mut bar = div()
        .w_full()
        .h(px(44.0))
        .flex_shrink_0()
        .px(px(12.0))
        .pt(px(8.0))
        .pb(px(4.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between();

    let mut seg_well = machined_well(theme, 999.0)
        .w_full()
        .h(px(32.0))
        .p(px(3.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0));

    for tab in DrawerTab::ALL {
        let active = state.drawer_tab == tab;
        let fg = if active { theme.fg0 } else { theme.fg1 };
        let on_tab = on_event.clone();

        let mut chip = div()
            .id(SharedString::from(format!("drawer-tab-{}", tab.label())))
            .flex_1()
            .h_full()
            .px(px(10.0))
            .rounded(px(999.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(Geometry::GAP))
            .text_color(fg)
            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .whitespace_nowrap()
            .cursor_pointer()
            .when(active, |el| {
                el.bg(linear_gradient(
                    180.0,
                    linear_color_stop(theme.glass_top, 0.0),
                    linear_color_stop(theme.glass_bottom, 1.0),
                ))
                .border_1()
                .border_color(theme.glass_rim)
                .shadow(glass_shadows(Some(theme.sapphire_glow.opacity(0.4)), false, theme))
            })
            .when(!active, |el| {
                let hover_bg = theme.dock_pill_bg;
                el.hover(move |s| s.bg(hover_bg))
            })
            .on_click(move |_, window, cx| on_tab(DrawerEvent::SelectTab(tab), window, cx))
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

        seg_well = seg_well.child(chip);
    }

    bar = bar.child(seg_well);
    bar
}

// ============================================================================
// View 1: Chat (messages + inline frame-pinned notes + composer)
// ============================================================================

fn render_chat_view<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    input: DrawerInputState<'_>,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);
    let agent_label = format_agent_label(0, state.crew.len().max(1));

    let status_chip = if state.held {
        badge_chip("Paused", ChipTone::Yellow, theme, fonts)
    } else if any_working {
        badge_chip("Working", ChipTone::Neutral, theme, fonts)
    } else {
        badge_chip("Ready", ChipTone::Ok, theme, fonts)
    };

    let on_all = on_event.clone();
    let on_notes = on_event.clone();
    let filter = segmented_control(
        vec![
            segment_item("chat-filter-all", "All", !state.chat_notes_only, theme).on_click(
                move |_, window, cx| on_all(DrawerEvent::SetChatNotesOnly(false), window, cx),
            ),
            segment_item(
                "chat-filter-notes",
                "Frame notes",
                state.chat_notes_only,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_notes(DrawerEvent::SetChatNotesOnly(true), window, cx);
            }),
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
        let on_stop = on_event.clone();
        header_right = header_right.child(
            compact_button("chat-stop-agent", "Stop", false, theme)
                .on_click(move |_, window, cx| on_stop(DrawerEvent::StopAgent, window, cx)),
        );
    }

    let header = div()
        .w_full()
        .flex_shrink_0()
        .px(px(Geometry::INSET))
        .py(px(8.0))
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
            list = list.child(render_chat_message(
                msg,
                state.crew.len(),
                theme,
                fonts,
                on_event.clone(),
            ));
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
        .child(render_chat_composer(state, theme, fonts, input, on_event))
}

fn render_chat_message<F>(
    msg: &ChatMessage,
    crew_total: usize,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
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
        let on_seek = on_event;
        let chip = if msg.is_frame_note {
            div()
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(Geometry::RADIUS_PILL))
                .bg(theme.sapphire_glow.opacity(0.65))
                .border_1()
                .border_color(theme.sapphire_rim)
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if theme.mode == ThemeMode::Dark {
                    theme.sapphire_ink
                } else {
                    theme.accent
                })
                .whitespace_nowrap()
                .child(format_short_time(secs))
        } else {
            badge_chip(format_short_time(secs), ChipTone::Neutral, theme, fonts)
        };
        left_meta = left_meta.child(
            div()
                .id(SharedString::from(format!("chat-time-{}", msg.id)))
                .cursor_pointer()
                .on_click(move |_, window, cx| on_seek(DrawerEvent::SeekToTime(secs), window, cx))
                .child(chip),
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

    // Non-ChatGPT Director Notes turn (F4 luminous sapphire bar for user, F9 cue-sheet for agent)
    let mut inner = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(meta_row)
        .child(
            div()
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(if msg.is_user { theme.fg0 } else { theme.fg_mid })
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
            .mt(px(4.0))
            .p(px(10.0))
            .rounded(px(12.0))
            .bg(theme.metal_top.opacity(0.65))
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg1)
                    .child(summary),
            );

        for step in &msg.work_steps {
            let bar_col = if step.done { theme.ok } else { theme.accent };
            steps_box = steps_box.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .child(div().w(px(10.0)).h(px(2.5)).rounded(px(999.0)).bg(bar_col))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(12.0))
                            .text_color(theme.fg_mid)
                            .child(step.summary.clone()),
                    ),
            );
        }

        inner = inner.child(steps_box);
    }

    if msg.is_user {
        div()
            .w_full()
            .py(px(6.0))
            .flex()
            .flex_row()
            .items_stretch()
            .gap(px(10.0))
            .child(
                div()
                    .w(px(2.5))
                    .rounded(px(999.0))
                    .bg(theme.accent)
                    .flex_shrink_0(),
            )
            .child(inner)
    } else {
        div()
            .w_full()
            .py(px(6.0))
            .flex()
            .flex_col()
            .child(inner)
    }
}

fn render_chat_composer<F>(
    state: &AppState,
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    input: DrawerInputState<'_>,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let frame_label = format_short_time(state.playhead_secs);
    let on_focus = on_event.clone();
    let on_toggle_picker = on_event.clone();
    let on_open_studio = on_event.clone();
    let on_comment = on_event.clone();
    let on_send = on_event.clone();

    let mut composer = div()
        .w_full()
        .flex_shrink_0()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if state.studio_picker_open {
        const QUICK_TOOLS: [(&str, &str); 8] = [
            ("3D scene", "Add a 3D scene or product hero"),
            ("Hand-drawn", "Add a hand-drawn ink illustration or sketch"),
            ("Screen rec", "Frame a screen recording with zoom and callouts"),
            ("Cut-out", "Cut out the subject and put typography behind them"),
            ("Vector motion", "Add an interactive animated vector graphic (.riv)"),
            ("Color grade", "Apply a film color grade (.cube LUT)"),
            ("Kinetic text", "Add kinetic typography titles synced to the beat"),
            ("Sound bed", "Add a music bed and punchy sound effects"),
        ];
        let mut grid = div()
            .w_full()
            .p(px(8.0))
            .rounded(px(10.0))
            .bg(theme.bg0)
            .border_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child("Quick studio tools"),
                    )
                    .child(
                        compact_button("chat-studio-open-all", "Browse all", false, theme)
                            .on_click(move |_, window, cx| {
                                on_open_studio(DrawerEvent::OpenStudio, window, cx);
                            }),
                    ),
            );
        for chunk in QUICK_TOOLS.chunks(2) {
            let mut row = div().w_full().flex().flex_row().gap(px(6.0));
            for (label, prompt) in chunk {
                let prompt_s = (*prompt).to_string();
                let on_pick = on_event.clone();
                row = row.child(
                    compact_button(
                        SharedString::from(format!("studio-quick-{label}")),
                        *label,
                        false,
                        theme,
                    )
                    .flex_1()
                    .justify_start()
                    .on_click(move |_, window, cx| {
                        on_pick(DrawerEvent::InsertStudioPrompt(prompt_s.clone()), window, cx);
                    }),
                );
            }
            grid = grid.child(row);
        }
        composer = composer.child(grid);
    }

    // D5 Machined brushed-metal chat composer cradle
    composer.child(
        machined_well(theme, 16.0)
            .w_full()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .id("chat-composer-input")
                    .w_full()
                    .min_h(px(46.0))
                    .max_h(px(136.0))
                    .px(px(4.0))
                    .py(px(2.0))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .cursor_text()
                    .on_click(move |_, window, cx| on_focus(DrawerEvent::FocusComposer, window, cx))
                    .child(render_editable_multiline(
                        input.composer_text,
                        "Direct the next edit, or tag a beat...",
                        input.composer_focused,
                        theme.fg2,
                        theme.fg0,
                        theme,
                    )),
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
                            .child(
                                compact_button(
                                    "chat-studio-picker",
                                    "Studio",
                                    state.studio_picker_open,
                                    theme,
                                )
                                .h(px(28.0))
                                .px(px(10.0))
                                .on_click(move |_, window, cx| {
                                    on_toggle_picker(DrawerEvent::ToggleStudioPicker, window, cx);
                                }),
                            )
                            .child(
                                compact_button(
                                    "chat-comment-frame",
                                    format!("At {frame_label}"),
                                    input.comment_on_frame,
                                    theme,
                                )
                                .h(px(28.0))
                                .px(px(10.0))
                                .on_click(move |_, window, cx| {
                                    on_comment(DrawerEvent::ToggleCommentOnFrame, window, cx);
                                }),
                            ),
                    )
                    .child(
                        crystal_button(
                            "chat-send",
                            "Send",
                            CrystalTone::Sapphire,
                            30.0,
                            theme,
                        )
                        .px(px(14.0))
                        .on_click(move |_, window, cx| {
                            on_send(DrawerEvent::SendChat, window, cx);
                        }),
                    ),
            ),
    )
}

// ============================================================================
// View 2: Activity (automatic multi-agent Crew strip + turns + inline diff)
// ============================================================================

fn render_activity_view<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let count_text = match state.activity_turns.len() {
        0 => "No edits yet".to_string(),
        1 => "1 edit".to_string(),
        n => format!("{n} edits"),
    };

    let on_raw = on_event.clone();
    let controls_header = div()
        .w_full()
        .flex_shrink_0()
        .px(px(Geometry::INSET))
        .py(px(8.0))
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
        .child(
            compact_button(
                "activity-raw-toggle",
                "Raw calls",
                state.activity_raw_calls,
                theme,
            )
            .on_click(move |_, window, cx| on_raw(DrawerEvent::ToggleRawCalls, window, cx)),
        );

    let mut container = div().flex_1().min_h(px(0.0)).w_full().flex().flex_col();

    if state.show_crew_bar() {
        container = container.child(render_crew_strip(
            &state.crew,
            theme,
            fonts,
            on_event.clone(),
        ));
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
                on_event.clone(),
            ));
        }
    }

    container.child(list)
}

fn render_crew_strip<F>(
    crew: &[CrewMember],
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let total = crew.len();
    let mut strip = div()
        .w_full()
        .flex_shrink_0()
        .px(px(12.0))
        .pt(px(8.0))
        .pb(px(4.0))
        .flex()
        .flex_col()
        .gap(px(6.0));

    for member in crew {
        let label = format_agent_label(member.index, total);
        let hold_id = SharedString::from(format!("crew-hold-{}", member.id));
        let member_id_hold = member.id.clone();
        let on_hold = on_event.clone();
        let hold_btn = if member.held {
            crystal_button(hold_id, "Paused", CrystalTone::Amber, Geometry::BTN_COMPACT_H, theme)
                .px(px(10.0))
        } else {
            compact_button(hold_id, "Pause", false, theme)
        }
        .on_click(move |_, window, cx| {
            on_hold(DrawerEvent::CrewHold(member_id_hold.clone()), window, cx);
        });

        let member_id_watch = member.id.clone();
        let on_watch = on_event.clone();
        let mut actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(Geometry::GAP))
            .flex_shrink_0()
            .child(
                compact_button(
                    SharedString::from(format!("crew-watch-{}", member.id)),
                    "Watch",
                    member.watched,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_watch(DrawerEvent::CrewWatch(member_id_watch.clone()), window, cx);
                }),
            )
            .child(hold_btn);

        if member.working {
            let member_id_stop = member.id.clone();
            let on_stop = on_event.clone();
            actions = actions.child(
                compact_button(
                    SharedString::from(format!("crew-stop-{}", member.id)),
                    "Stop",
                    false,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_stop(DrawerEvent::CrewStop(member_id_stop.clone()), window, cx);
                }),
            );
        }

        let row = machined_well(theme, 12.0)
            .w_full()
            .min_h(px(Geometry::ACTIVITY_ROW_MIN_H))
            .px(px(10.0))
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

        strip = strip.child(row);
    }

    strip
}

fn render_activity_turn<F>(
    turn: &ActivityTurn,
    raw_calls: bool,
    multi_agent: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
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
        let on_undo = on_event.clone();
        header_right = header_right.child(
            compact_button(
                SharedString::from(format!("turn-undo-{}", turn.id)),
                "Undo",
                false,
                theme,
            )
            .on_click(move |_, window, cx| on_undo(DrawerEvent::UndoTurn, window, cx)),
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
                on_event.clone(),
            ));
        }
    }

    section
}

#[allow(clippy::too_many_arguments)]
fn render_tool_call<F>(
    call: &ToolCallItem,
    raw_calls: bool,
    multi_agent: bool,
    show_call_undo: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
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
        let on_see = on_event.clone();
        let call_id = call.id.clone();
        trailing = trailing.child(
            compact_button(
                SharedString::from(format!("call-see-{}", call.id)),
                "See",
                false,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_see(DrawerEvent::SeeCall(call_id.clone()), window, cx);
            }),
        );
    }

    if show_call_undo && call.can_undo {
        let on_undo = on_event.clone();
        trailing = trailing.child(
            compact_button(
                SharedString::from(format!("call-undo-{}", call.id)),
                "Undo",
                false,
                theme,
            )
            .on_click(move |_, window, cx| on_undo(DrawerEvent::UndoTurn, window, cx)),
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
        .child(div().w(px(8.0)).h(px(3.0)).rounded(px(999.0)).flex_shrink_0().bg(dot_color))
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
            on_event,
        ));
    }

    wrapper
}

fn render_inspected_frames<F>(
    frames: &[InspectedFrame],
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut strip = div()
        .w_full()
        .px(px(Geometry::INSET))
        .pb(px(10.0))
        .flex()
        .flex_row()
        .gap(px(8.0));

    for (idx, frame) in frames.iter().enumerate() {
        let secs = frame.time_secs;
        let on_seek = on_event.clone();
        strip = strip.child(
            div()
                .id(SharedString::from(format!("inspected-frame-{idx}")))
                .flex_1()
                .min_w(px(0.0))
                .p(px(8.0))
                .rounded(px(10.0))
                .bg(theme.bg1)
                .border_1()
                .border_color(theme.line_soft)
                .flex()
                .flex_col()
                .gap(px(4.0))
                .cursor_pointer()
                .hover(|s| s.bg(theme.bg2))
                .on_click(move |_, window, cx| on_seek(DrawerEvent::SeekToTime(secs), window, cx))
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

fn render_project_view<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let facts_line = format!(
        "{}, {} fps, {}",
        state.project.aspect_label,
        state.project.fps,
        format_short_time(state.project.duration_secs)
    );

    let on_add_files = on_event.clone();
    let on_msg_agent = on_event.clone();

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
                        .child(
                            compact_button("project-add-files", "Add files", false, theme)
                                .on_click(move |_, window, cx| {
                                    on_add_files(DrawerEvent::AddFiles, window, cx);
                                }),
                        )
                        .child(
                            compact_button("project-message-agent", "Message agent", false, theme)
                                .on_click(move |_, window, cx| {
                                    on_msg_agent(DrawerEvent::MessageAgent, window, cx);
                                }),
                        ),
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
                acc.child(render_check_row(chk, theme, fonts, on_event.clone()))
            });
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Checks", chip, theme).child(col));
    }

    if !state.stops.is_empty() {
        let col = state.stops.iter().fold(
            div().w_full().flex().flex_col().gap(px(6.0)),
            |acc, stop| acc.child(render_stop_row(stop, theme, fonts, on_event.clone())),
        );
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Stops", None, theme).child(col));
    }

    if !state.viewer_comments.is_empty() {
        let count_chip = Some(badge_chip(
            state.viewer_comments.len().to_string(),
            ChipTone::Neutral,
            theme,
            fonts,
        ));
        let col = state.viewer_comments.iter().fold(
            div().w_full().flex().flex_col().gap(px(6.0)),
            |acc, c| acc.child(render_viewer_comment_row(c, theme, fonts, on_event.clone())),
        );
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Viewer comments", count_chip, theme).child(col));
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
                acc.child(render_record_row(rec, theme, fonts, on_event.clone()))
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

fn render_check_row<F>(
    chk: &QualityCheck,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (tone, label) = match chk.severity {
        CheckSeverity::Ok => (ChipTone::Ok, "Pass"),
        CheckSeverity::Warning => (ChipTone::Yellow, "Warning"),
        CheckSeverity::Error => (ChipTone::Error, "Issue"),
    };
    let secs = chk.frame_time_secs;
    let chk_id = chk.id.clone();
    let on_seek = on_event.clone();
    let on_fix = on_event;
    let can_fix = chk.severity != CheckSeverity::Ok;

    let mut card = div()
        .w_full()
        .p(px(10.0))
        .rounded(px(10.0))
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
                .child(
                    div()
                        .id(SharedString::from(format!("check-time-{}", chk.id)))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            on_seek(DrawerEvent::SeekToTime(secs), window, cx);
                        })
                        .child(badge_chip(
                            format_short_time(chk.frame_time_secs),
                            ChipTone::Neutral,
                            theme,
                            fonts,
                        )),
                ),
        )
        .child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .text_color(theme.fg1)
                .child(chk.detail.clone()),
        );

    if can_fix {
        card = card.child(
            div()
                .w_full()
                .pt(px(2.0))
                .flex()
                .justify_end()
                .child(
                    compact_button(
                        SharedString::from(format!("check-fix-{chk_id}")),
                        "Ask to fix",
                        false,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_fix(DrawerEvent::AskToFixCheck(chk_id.clone()), window, cx);
                    }),
                ),
        );
    }

    card
}

fn render_stop_row<F>(
    stop: &StopCheckpoint,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (tone, label) = if stop.reached {
        (ChipTone::Ok, "Done")
    } else if stop.enabled {
        (ChipTone::Yellow, "On")
    } else {
        (ChipTone::Neutral, "Off")
    };

    let mut trailing = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(badge_chip(label, tone, theme, fonts));

    if stop.reached {
        let stop_id = stop.id.clone();
        trailing = trailing.child(
            compact_button(
                SharedString::from(format!("stop-reopen-{stop_id}")),
                "Reopen",
                false,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_event(DrawerEvent::ReopenStop(stop_id.clone()), window, cx);
            }),
        );
    }

    div()
        .w_full()
        .min_h(px(Geometry::BTN_COMPACT_H))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(10.0))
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
        .child(trailing)
}

fn render_viewer_comment_row<F>(
    comment: &ViewerComment,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_seek = on_event.clone();
    let on_send = on_event;
    let cid = comment.id.clone();
    let secs = comment.time_secs;

    let mut header = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child(comment.author.clone()),
        );

    if secs >= 0.0 {
        header = header.child(
            div()
                .id(SharedString::from(format!("comment-time-{}", comment.id)))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    on_seek(DrawerEvent::SeekToTime(secs), window, cx);
                })
                .child(badge_chip(format_short_time(secs), ChipTone::Yellow, theme, fonts)),
        );
    }

    div()
        .w_full()
        .p(px(10.0))
        .rounded(px(10.0))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(header)
        .child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .text_color(theme.fg_mid)
                .child(comment.text.clone()),
        )
        .child(
            div()
                .w_full()
                .flex()
                .justify_end()
                .child(
                    compact_button(
                        SharedString::from(format!("comment-send-{cid}")),
                        "Send to agent",
                        false,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_send(DrawerEvent::SendCommentToAgent(cid.clone()), window, cx);
                    }),
                ),
        )
}

fn render_media_row(item: &MediaItem, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let meta = format!(
        "{}, {}, {}",
        item.kind_label, item.duration_label, item.size_label
    );
    div()
        .w_full()
        .p(px(10.0))
        .rounded(px(10.0))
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

fn render_record_row<F>(
    rec: &RenderRecord,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (tone, status) = if rec.succeeded {
        (ChipTone::Ok, "Saved")
    } else {
        (ChipTone::Error, "Failed")
    };
    let meta = format!("{}, {}", rec.size_label, rec.created_label);

    let mut row = div()
        .w_full()
        .p(px(10.0))
        .rounded(px(10.0))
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
        let out_path = rec.output_path.clone();
        row = row.child(
            compact_button(
                SharedString::from(format!("render-reveal-{}", rec.id)),
                "Show in Finder",
                false,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_event(DrawerEvent::RevealRender(out_path.clone()), window, cx);
            }),
        );
    }

    row
}
