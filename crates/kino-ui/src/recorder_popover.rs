//! Unified Screen Recorder topbar pod (`topbar-record`) and anchored controls popover.
//!
//! Replaces the old stop-only crimson pill with one steady control that works when idle, paused,
//! and recording, including macOS permission guidance, target selection, audio toggles, live
//! mark entry, and a saved-recording quick action.

use gpui::{
    App, Div, FontWeight, MouseButton, SharedString, Stateful, Window, deferred, div, prelude::*,
    px,
};

use crate::components::{
    OpticalMaterial, control_wash, optical_drop_shadows, optical_surface_backdrop, page_shelter,
};
use crate::input::render_editable_line;
use crate::state::{AppState, RecorderTargetMode};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Standard floating topbar pod height matching `topbar.rs`.
pub const RECORD_POD_H: f32 = 38.0;

/// Uniform height of every selectable window/display target row.
pub const TARGET_ROW_H: f32 = 36.0;

/// Interactive events emitted by the topbar Record pod and its anchored popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecorderEvent {
    TogglePopover,
    ClosePopover,
    RecheckPermissions,
    OpenScreenSettings,
    SetTargetMode(RecorderTargetMode),
    SelectTarget(u64),
    ToggleSystemAudio,
    ToggleMic,
    StartRecording,
    FocusMarkInput,
    SendMark,
    PauseResume { pause: bool },
    StopRecording,
    UseLastInChat,
    DismissLastSaved,
}

/// Formats elapsed recording seconds as `MM:SS`.
pub fn format_clock(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins:02}:{rem:02}")
}

/// Shortens a target label cleanly so the topbar capsule stays compact.
pub fn short_target_label(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let count = trimmed.chars().count();
    if count <= max_chars || max_chars <= 3 {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(max_chars - 3).collect();
    format!("{head}...")
}

/// Single steady topbar pod (`topbar-record`) on `Your Video`.
pub fn render_topbar_record_pod<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(RecorderEvent, &mut Window, &mut App) + Clone + 'static,
{
    crate::ui_rules::claim_control(
        crate::ui_rules::ControlRole::ScreenRecorder,
        "topbar-record",
    );
    let snap = &state.recorder_snapshot;
    let active = snap.active || state.recording;
    let paused = snap.paused;
    let elapsed = if snap.active {
        snap.elapsed_secs
    } else {
        state.recording_elapsed_secs
    };

    if active {
        let dark = theme.mode == ThemeMode::Dark;
        let bg = if paused {
            if dark { hex(0xc2610c) } else { hex(0xb45309) }
        } else {
            if dark { hex(0xc9251c) } else { hex(0xb91c1c) }
        };
        let state_word = if paused { "PAUSED" } else { "REC" };
        let short_target = short_target_label(&snap.target_label, 16);
        return div()
            .id("topbar-record")
            .h(px(RECORD_POD_H))
            .px(px(13.0))
            .rounded(px(999.0))
            .bg(bg)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .font_family(fonts.display.clone())
            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hex(0xffffff))
            .whitespace_nowrap()
            .on_click(move |_, window, cx| on_event(RecorderEvent::TogglePopover, window, cx))
            .child(state_word)
            .child(
                div()
                    .font_family(fonts.mono.clone())
                    .min_w(px(40.0))
                    .flex()
                    .justify_center()
                    .child(format_clock(elapsed)),
            )
            .when(!short_target.is_empty(), |d| {
                d.child(
                    div()
                        .max_w(px(110.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(short_target),
                )
            });
    }

    let idle_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };
    let open = state.recorder_popover_open;
    div()
        .id("topbar-record")
        .relative()
        .h(px(RECORD_POD_H))
        .px(px(13.0))
        .rounded(px(999.0))
        .shadow(optical_drop_shadows(idle_mat, false, theme))
        .text_color(theme.fg0)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(crate::theme::matte_look(), |d| {
            d.child(page_shelter(theme, 999.0))
        })
        .when(!crate::theme::matte_look(), |d| {
            d.child(optical_surface_backdrop(idle_mat, 999.0, theme))
        })
        .when(open, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(999.0))
                    .bg(theme.fg0.opacity(0.08)),
            )
        })
        .child(control_wash(999.0, false, theme))
        .on_click(move |_, window, cx| on_event(RecorderEvent::TogglePopover, window, cx))
        .child("Record")
}

/// Renders the anchored Screen Recorder popover under `topbar-record`.
pub fn render_recorder_popover<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    mark_focused: bool,
    on_event: F,
) -> Option<gpui::AnyElement>
where
    F: Fn(RecorderEvent, &mut Window, &mut App) + Clone + 'static,
{
    if !state.recorder_popover_open {
        return None;
    }
    let dark = theme.mode == ThemeMode::Dark;
    let snap = &state.recorder_snapshot;
    let pop_w = (window_w - 24.0).clamp(290.0, 352.0);
    let right_edge = (Geometry::gutter_for_width(window_w).max(Geometry::POPOVER_EDGE) + 136.0)
        .min((window_w - pop_w - Geometry::POPOVER_EDGE).max(Geometry::POPOVER_EDGE));

    let surface_bg = if dark { hex(0x181a1f) } else { hex(0xfafbfc) };
    let border_col = if dark {
        hexa(0xffffff1c)
    } else {
        hexa(0x12161f18)
    };
    let well_bg = if dark {
        hexa(0xffffff08)
    } else {
        hexa(0x12161f08)
    };
    let selected_bg = if dark {
        hexa(0x3a82f62e)
    } else {
        hexa(0x2563eb1c)
    };

    let mut content = div().w_full().flex().flex_col().gap(px(10.0));

    // Inline error line when a probe or start failed.
    if let Some(err) = state.recorder_error.as_deref()
        && !err.trim().is_empty()
    {
        content = content.child(
            div()
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(9.0))
                .bg(theme.err.opacity(0.14))
                .text_size(px(12.0))
                .text_color(theme.err)
                .child(err.to_string()),
        );
    }

    if snap.active || state.recording {
        let elapsed = if snap.active {
            snap.elapsed_secs
        } else {
            state.recording_elapsed_secs
        };
        let state_word = if snap.paused { "Paused" } else { "Recording" };
        let state_color = if snap.paused {
            theme.needs_orange
        } else {
            if dark { hex(0xff8a80) } else { hex(0xb42318) }
        };
        let target_text = if snap.target_label.trim().is_empty() {
            "Current capture".to_string()
        } else {
            snap.target_label.clone()
        };
        let marks_text = if snap.marks == 1 {
            "1 mark".to_string()
        } else {
            format!("{} marks", snap.marks)
        };

        let on_mark_focus = on_event.clone();
        let on_mark_send = on_event.clone();
        let on_pause = on_event.clone();
        let on_stop = on_event.clone();
        let paused = snap.paused;

        content = content
            .child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(10.0))
                    .bg(well_bg)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(state_color)
                                    .child(state_word),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(px(12.0))
                                    .text_color(theme.fg_mid)
                                    .child(target_text),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .font_family(fonts.mono.clone())
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg0)
                                    .min_w(px(50.0))
                                    .flex()
                                    .justify_end()
                                    .child(format_clock(elapsed)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.fg2)
                                    .child(marks_text),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("rec-mark-input")
                            .flex_1()
                            .min_w(px(0.0))
                            .h(px(Geometry::BTN_COMPACT_H))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .bg(if dark {
                                hexa(0x0f111688)
                            } else {
                                hex(0xffffff)
                            })
                            .flex()
                            .items_center()
                            .cursor_text()
                            .on_click(move |_, window, cx| {
                                on_mark_focus(RecorderEvent::FocusMarkInput, window, cx);
                            })
                            .child(render_editable_line(
                                &state.recorder_mark_draft,
                                "Mark moment...",
                                mark_focused,
                                theme.fg2,
                                theme,
                            )),
                    )
                    .child(
                        div()
                            .id("rec-mark-send")
                            .h(px(Geometry::BTN_COMPACT_H))
                            .px(px(12.0))
                            .rounded(px(8.0))
                            .bg(theme.fg0.opacity(0.11))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg0)
                            .whitespace_nowrap()
                            .child(control_wash(8.0, false, theme))
                            .on_click(move |_, window, cx| {
                                on_mark_send(RecorderEvent::SendMark, window, cx);
                            })
                            .child("Mark"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("rec-pause-resume")
                            .flex_1()
                            .h(px(36.0))
                            .px(px(12.0))
                            .rounded(px(9.0))
                            .bg(if paused {
                                if dark { hex(0xc2610c) } else { hex(0xb45309) }
                            } else {
                                theme.fg0.opacity(if dark { 0.12 } else { 0.08 })
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if paused { hex(0xffffff) } else { theme.fg0 })
                            .child(control_wash(9.0, paused, theme))
                            .on_click(move |_, window, cx| {
                                on_pause(RecorderEvent::PauseResume { pause: !paused }, window, cx);
                            })
                            .child(if paused { "Resume" } else { "Pause" }),
                    )
                    .child(
                        div()
                            .id("rec-stop-save")
                            .flex_1()
                            .h(px(36.0))
                            .px(px(12.0))
                            .rounded(px(9.0))
                            .bg(if dark { hex(0xc9251c) } else { hex(0xb91c1c) })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xffffff))
                            .child(control_wash(9.0, true, theme))
                            .on_click(move |_, window, cx| {
                                on_stop(RecorderEvent::StopRecording, window, cx);
                            })
                            .child("Stop & save"),
                    ),
            );
    } else if state.recorder_permission_screen == Some(false) {
        let on_open_sys = on_event.clone();
        let on_recheck = on_event.clone();
        content = content
            .child(
                div()
                    .w_full()
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(well_bg)
                    .text_size(px(12.5))
                    .text_color(theme.fg_mid)
                    .line_height(px(17.0))
                    .child("Allow Screen Recording for kino in System Settings to capture a window or display."),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("rec-open-settings")
                            .flex_1()
                            .h(px(36.0))
                            .px(px(12.0))
                            .rounded(px(9.0))
                            .bg(hex(0x2563eb))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xffffff))
                            .child(control_wash(9.0, true, theme))
                            .on_click(move |_, window, cx| {
                                on_open_sys(RecorderEvent::OpenScreenSettings, window, cx);
                            })
                            .child("Open System Settings"),
                    )
                    .child(
                        div()
                            .id("rec-recheck")
                            .h(px(36.0))
                            .px(px(12.0))
                            .rounded(px(9.0))
                            .bg(theme.fg0.opacity(if dark { 0.12 } else { 0.08 }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg0)
                            .child(control_wash(9.0, false, theme))
                            .on_click(move |_, window, cx| {
                                on_recheck(RecorderEvent::RecheckPermissions, window, cx);
                            })
                            .child("Recheck"),
                    ),
            );
    } else {
        // Idle setup state: Window | Display switch, scrollable 36px target list, audio toggles,
        // full-width Start recording button, and optional last-saved notice.
        let mode = state.recorder_target_mode;
        let on_win = on_event.clone();
        let on_disp = on_event.clone();
        let seg = div()
            .w_full()
            .p(px(3.0))
            .rounded(px(10.0))
            .bg(well_bg)
            .flex()
            .flex_row()
            .gap(px(2.0))
            .child(
                div()
                    .id("rec-mode-window")
                    .flex_1()
                    .h(px(Geometry::BTN_COMPACT_H))
                    .rounded(px(8.0))
                    .bg(if mode == RecorderTargetMode::Window {
                        theme.fg0.opacity(if dark { 0.14 } else { 0.10 })
                    } else {
                        gpui::hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if mode == RecorderTargetMode::Window {
                        theme.fg0
                    } else {
                        theme.fg_mid
                    })
                    .on_click(move |_, window, cx| {
                        on_win(
                            RecorderEvent::SetTargetMode(RecorderTargetMode::Window),
                            window,
                            cx,
                        );
                    })
                    .child("Window"),
            )
            .child(
                div()
                    .id("rec-mode-display")
                    .flex_1()
                    .h(px(Geometry::BTN_COMPACT_H))
                    .rounded(px(8.0))
                    .bg(if mode == RecorderTargetMode::Display {
                        theme.fg0.opacity(if dark { 0.14 } else { 0.10 })
                    } else {
                        gpui::hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if mode == RecorderTargetMode::Display {
                        theme.fg0
                    } else {
                        theme.fg_mid
                    })
                    .on_click(move |_, window, cx| {
                        on_disp(
                            RecorderEvent::SetTargetMode(RecorderTargetMode::Display),
                            window,
                            cx,
                        );
                    })
                    .child("Display"),
            );
        content = content.child(seg);

        let targets = match mode {
            RecorderTargetMode::Window => &state.recorder_windows,
            RecorderTargetMode::Display => &state.recorder_displays,
        };
        if targets.is_empty() {
            let empty_msg = if state.recorder_loading {
                "Looking for windows and displays..."
            } else {
                match mode {
                    RecorderTargetMode::Window => "No open windows found.",
                    RecorderTargetMode::Display => "No displays found.",
                }
            };
            content = content.child(
                div()
                    .w_full()
                    .h(px(TARGET_ROW_H))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(well_bg)
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .text_color(theme.fg2)
                    .child(empty_msg),
            );
        } else {
            let mut list = div()
                .id("rec-target-scroll")
                .w_full()
                .max_h(px(184.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.0));
            for target in targets {
                let picked = state.recorder_selected_target_id == Some(target.id);
                let target_id = target.id;
                let on_pick = on_event.clone();
                let tag = if target.is_display { "disp" } else { "win" };
                list = list.child(
                    div()
                        .id(SharedString::from(format!("rec-target-{tag}-{target_id}")))
                        .w_full()
                        .h(px(TARGET_ROW_H))
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(if picked {
                            selected_bg
                        } else {
                            gpui::hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .child(control_wash(8.0, false, theme))
                        .on_click(move |_, window, cx| {
                            on_pick(RecorderEvent::SelectTarget(target_id), window, cx);
                        })
                        .child(
                            div()
                                .min_w(px(0.0))
                                .flex_1()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if picked { theme.fg0 } else { theme.fg_mid })
                                .child(target.title.clone()),
                        )
                        .when(!target.subtitle.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .text_color(theme.fg2)
                                    .whitespace_nowrap()
                                    .child(target.subtitle.clone()),
                            )
                        }),
                );
            }
            content = content.child(list);
        }

        // System audio & Mic toggles on one row.
        let on_sys_audio = on_event.clone();
        let on_mic = on_event.clone();
        let sys_on = state.recorder_system_audio;
        let mic_on = state.recorder_mic;
        content = content.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("rec-toggle-sys-audio")
                        .flex_1()
                        .h(px(Geometry::BTN_COMPACT_H))
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(if sys_on { selected_bg } else { well_bg })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if sys_on { theme.fg0 } else { theme.fg_mid })
                        .on_click(move |_, window, cx| {
                            on_sys_audio(RecorderEvent::ToggleSystemAudio, window, cx);
                        })
                        .child("System audio"),
                )
                .child(
                    div()
                        .id("rec-toggle-mic")
                        .flex_1()
                        .h(px(Geometry::BTN_COMPACT_H))
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(if mic_on { selected_bg } else { well_bg })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if mic_on { theme.fg0 } else { theme.fg_mid })
                        .on_click(move |_, window, cx| {
                            on_mic(RecorderEvent::ToggleMic, window, cx);
                        })
                        .child("Mic"),
                ),
        );

        let on_start = on_event.clone();
        content = content.child(
            div()
                .id("rec-start")
                .w_full()
                .h(px(36.0))
                .px(px(14.0))
                .rounded(px(9.0))
                .bg(if dark { hex(0xc9251c) } else { hex(0xb91c1c) })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hex(0xffffff))
                .child(control_wash(9.0, true, theme))
                .on_click(move |_, window, cx| on_start(RecorderEvent::StartRecording, window, cx))
                .child("Start recording"),
        );

        if let Some(saved_name) = snap.last_saved_name.as_deref()
            && !saved_name.trim().is_empty()
        {
            let on_use = on_event.clone();
            let on_dismiss = on_event.clone();
            content = content.child(
                div()
                    .w_full()
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(theme.ok.opacity(0.11))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.fg0)
                            .child(format!("Saved \"{}\" to Media", saved_name.trim())),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("rec-use-in-chat")
                                    .h(px(Geometry::BTN_COMPACT_H))
                                    .px(px(12.0))
                                    .rounded(px(8.0))
                                    .bg(if dark { hex(0x0f766e) } else { hex(0x167a56) })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hex(0xffffff))
                                    .child(control_wash(8.0, true, theme))
                                    .on_click(move |_, window, cx| {
                                        on_use(RecorderEvent::UseLastInChat, window, cx);
                                    })
                                    .child("Use in chat"),
                            )
                            .child(
                                div()
                                    .id("rec-dismiss-saved")
                                    .h(px(Geometry::BTN_COMPACT_H))
                                    .px(px(10.0))
                                    .rounded(px(8.0))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .text_color(theme.fg_mid)
                                    .child(control_wash(8.0, false, theme))
                                    .on_click(move |_, window, cx| {
                                        on_dismiss(RecorderEvent::DismissLastSaved, window, cx);
                                    })
                                    .child("Dismiss"),
                            ),
                    ),
            );
        }
    }

    let on_close = on_event.clone();
    let on_backdrop = on_event;
    let backdrop = div()
        .absolute()
        .inset_0()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(RecorderEvent::ClosePopover, window, cx);
        })
        .child(
            div()
                .id("rec-popover")
                .absolute()
                .top(px(Geometry::TOPBAR_H + Geometry::POPOVER_GAP))
                .right(px(right_edge))
                .w(px(pop_w))
                .p(px(14.0))
                .rounded(px(16.0))
                .bg(surface_bg)
                .border_1()
                .border_color(border_col)
                .shadow(vec![gpui::BoxShadow {
                    color: hexa(if dark { 0x00000080 } else { 0x10182828 }),
                    offset: gpui::point(px(0.0), px(12.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(-4.0),
                    inset: false,
                }])
                .flex()
                .flex_col()
                .gap(px(10.0))
                .font_family(fonts.ui_sans.clone())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .child("Screen recorder"),
                        )
                        .child(
                            div()
                                .id("rec-close")
                                .h(px(26.0))
                                .px(px(8.0))
                                .rounded(px(7.0))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(theme.fg_mid)
                                .child(control_wash(7.0, false, theme))
                                .on_click(move |_, window, cx| {
                                    on_close(RecorderEvent::ClosePopover, window, cx);
                                })
                                .child("Close"),
                        ),
                )
                .child(content),
        );

    Some(deferred(backdrop).with_priority(3).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_and_short_target_format_cleanly() {
        assert_eq!(format_clock(0), "00:00");
        assert_eq!(format_clock(14), "00:14");
        assert_eq!(format_clock(125), "02:05");
        assert_eq!(short_target_label("", 16), "");
        assert_eq!(short_target_label("Display 1", 16), "Display 1");
        assert_eq!(
            short_target_label("Very Long Browser Window Title", 16),
            "Very Long Bro..."
        );
    }

    #[test]
    fn target_mode_enum_defaults_to_window() {
        assert_eq!(RecorderTargetMode::default(), RecorderTargetMode::Window);
    }
}
