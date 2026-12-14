//! Morphing Stage ("Your video") dispatcher and Live Stage renderer.
//!
//! Dispatches across all five automatic stage states (`NewVideo`, `Live`, `Decision`,
//! `Reference`, `Storyboard`). Everything beneath the live video frame (voice line and
//! transport row) stays strictly locked to the video frame's left and right edges, with
//! zero controls floating in the side margins.

use std::sync::Arc;

use gpui::{
    AnyElement, Div, FontWeight, ObjectFit, RenderImage, div, img, prelude::*, px,
};

use crate::components::{
    ChipTone, badge_chip, compact_button, hairline_divider, voice_banner, yellow_button,
};
use crate::decision::render_decision;
use crate::new_video::render_new_video_with_surface;
use crate::reference::render_reference;
use crate::state::{
    AppState, DockLayout, LayerKind, StageMode, StepBack, StepForward, TogglePlay, UndoTurn,
    format_timecode,
};
use crate::storyboard::render_storyboard;
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex, hexa};

/// Interactive events emitted by controls inside the Morphing Stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageEvent {
    TogglePlay,
    StepFrame(i32),
    Undo,
    ConfirmUndo,
    CancelUndo,
    CancelRender,
    AddFrameNote,
    MarkGoodFrame,
    ReturnToYourVideo,
    SubmitNewVideo,
    SelectStarter(String),
    CycleFormat,
    SelectDockLayout(DockLayout),
    AttachFile,
    PickDecisionOption(usize),
    WatchDecisionOption(usize),
    ApproveDecision { with_note: bool },
    RejectDecision,
    ComparePick(u8),
    CompareSame,
    CompareSoloAudio(u8),
    ToggleReferencePreview,
    SelectStoryboardShot(usize),
    AddStoryboardShotNote(usize),
}

/// Optional callback invoked when the user clicks a control in the Morphing Stage.
pub type StageEventHandler = Arc<dyn Fn(StageEvent) + Send + Sync>;

/// Optional stage display overlays and interactive wiring passed from `KinoWorkspaceView`.
#[derive(Default)]
pub struct StageOptions {
    pub window_w: f32,
    pub compact_under_stage: bool,
    pub show_safe_area: bool,
    pub show_grid: bool,
    pub show_bounds: bool,
    pub ambient_surface: Option<AnyElement>,
    pub on_event: Option<StageEventHandler>,
}

/// Computes the largest `(frame_w, frame_h)` fitting a project's aspect ratio inside
/// `(stage_w, max_frame_h)` while keeping crisp integer-rounded pixel dimensions.
pub fn compute_video_frame_size(
    stage_w: f32,
    max_frame_h: f32,
    project_w: u32,
    project_h: u32,
) -> (f32, f32) {
    let safe_w = stage_w.max(160.0);
    let safe_h = max_frame_h.max(90.0);
    let aspect = (project_w.max(1) as f32) / (project_h.max(1) as f32);

    let width_limited_h = safe_w / aspect;
    if width_limited_h <= safe_h {
        (safe_w.floor(), width_limited_h.floor().max(90.0))
    } else {
        let height_limited_w = (safe_h * aspect).min(safe_w);
        (height_limited_w.floor().max(120.0), safe_h.floor())
    }
}

/// Primary Morphing Stage entry point used by `shell.rs` and headless snapshot harnesses.
pub fn render_stage(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    video_image: Option<Arc<RenderImage>>,
) -> AnyElement {
    render_stage_with_options(
        state,
        theme,
        fonts,
        stage_w,
        stage_h,
        video_image,
        StageOptions {
            window_w: stage_w.max(Geometry::BREAKPOINT_WIDE),
            ..StageOptions::default()
        },
    )
}

/// Full Morphing Stage entry point supporting safe-area/grid overlays, live `surface()`
/// ambient backdrops, and interactive `StageEventHandler` callbacks.
pub fn render_stage_with_options(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    video_image: Option<Arc<RenderImage>>,
    options: StageOptions,
) -> AnyElement {
    let window_w = if options.window_w > 0.0 {
        options.window_w
    } else {
        stage_w
    };

    match state.stage_mode {
        StageMode::NewVideo => render_new_video_with_surface(
            state,
            theme,
            fonts,
            stage_w,
            stage_h,
            options.ambient_surface,
            options.on_event.as_ref(),
        ),
        StageMode::Live => render_live_stage(
            state,
            theme,
            fonts,
            stage_w,
            stage_h,
            window_w,
            video_image,
            &options,
        ),
        StageMode::Decision(_) => render_decision(
            state,
            theme,
            fonts,
            stage_w,
            stage_h,
            video_image,
            options.on_event.as_ref(),
        ),
        StageMode::Reference => {
            let voice_h = if options.compact_under_stage {
                Geometry::VOICE_MIN_H_COMPACT
            } else {
                Geometry::VOICE_MIN_H
            };
            let ref_h = (stage_h - voice_h).max(180.0);
            let trailing = build_voice_trailing(state, theme, options.on_event.as_ref());

            div()
                .w(px(stage_w))
                .h(px(stage_h))
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(render_reference(
                    state,
                    theme,
                    fonts,
                    stage_w,
                    ref_h,
                    options.on_event.as_ref(),
                ))
                .child(voice_banner(
                    &state.voice,
                    window_w,
                    options.compact_under_stage,
                    trailing,
                    theme,
                    fonts,
                ))
                .into_any_element()
        }
        StageMode::Storyboard => {
            let voice_h = if options.compact_under_stage {
                Geometry::VOICE_MIN_H_COMPACT
            } else {
                Geometry::VOICE_MIN_H
            };
            let board_h = (stage_h - voice_h).max(180.0);
            let trailing = build_voice_trailing(state, theme, options.on_event.as_ref());

            div()
                .w(px(stage_w))
                .h(px(stage_h))
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(render_storyboard(
                    state,
                    theme,
                    fonts,
                    stage_w,
                    board_h,
                    options.on_event.as_ref(),
                ))
                .child(voice_banner(
                    &state.voice,
                    window_w,
                    options.compact_under_stage,
                    trailing,
                    theme,
                    fonts,
                ))
                .into_any_element()
        }
    }
}

/// Renders the centered `Live` video frame plus the strictly edge-locked Voice line and
/// Stage Transport bar directly underneath.
#[allow(clippy::too_many_arguments)]
pub fn render_live_stage(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    window_w: f32,
    video_image: Option<Arc<RenderImage>>,
    options: &StageOptions,
) -> AnyElement {
    let voice_h = if options.compact_under_stage {
        Geometry::VOICE_MIN_H_COMPACT
    } else {
        Geometry::VOICE_MIN_H
    };
    let transport_h = if options.compact_under_stage {
        Geometry::TRANSPORT_H_COMPACT
    } else {
        Geometry::TRANSPORT_H
    };
    let max_frame_h = (stage_h - voice_h - transport_h - 4.0).max(120.0);
    let (frame_w, frame_h) = compute_video_frame_size(
        stage_w,
        max_frame_h,
        state.project.width,
        state.project.height,
    );

    // Everything under the video locks to the video's two edges. For ultra-narrow vertical
    // projects (e.g. 9:16 on a very short window), enforce a safe minimum chrome width so
    // the transport clock never clips.
    let chrome_w = frame_w.max(stage_w.min(440.0)).min(stage_w);
    let trailing = build_voice_trailing(state, theme, options.on_event.as_ref());

    div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .overflow_hidden()
        .child(
            div()
                .w(px(chrome_w))
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(render_video_canvas(
                    state,
                    theme,
                    fonts,
                    frame_w,
                    frame_h,
                    video_image,
                    options,
                )),
        )
        .child(
            div()
                .w(px(chrome_w))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .child(voice_banner(
                    &state.voice,
                    window_w,
                    options.compact_under_stage,
                    trailing,
                    theme,
                    fonts,
                ))
                .child(render_stage_transport(
                    state,
                    theme,
                    fonts,
                    chrome_w,
                    options.compact_under_stage,
                    options.on_event.as_ref(),
                )),
        )
        .into_any_element()
}

fn render_video_canvas(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
    video_image: Option<Arc<RenderImage>>,
    options: &StageOptions,
) -> Div {
    let canvas_bg = hex(0x0d0d0c);
    let mut frame = div()
        .w(px(frame_w))
        .h(px(frame_h))
        .relative()
        .bg(canvas_bg)
        .border_1()
        .border_color(theme.line)
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center();

    if let Some(image) = video_image {
        frame = frame.child(img(image).size_full().object_fit(ObjectFit::Contain));
    } else {
        frame = frame.child(render_synthetic_preview(state, theme, fonts, frame_w, frame_h));
    }

    if options.show_grid {
        frame = frame.child(render_grid_overlay());
    }
    if options.show_safe_area {
        frame = frame.child(render_safe_area_overlay(frame_w, frame_h));
    }
    if options.show_bounds {
        frame = frame.child(render_bounds_overlay(theme, frame_w, frame_h));
    }

    frame
}

fn render_synthetic_preview(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
) -> Div {
    let active_layers: Vec<_> = state
        .layers
        .iter()
        .filter(|layer| {
            !layer.muted
                && state.playhead_secs >= layer.start_secs
                && state.playhead_secs <= layer.end_secs
        })
        .collect();

    let title_size = (frame_w * 0.052).clamp(20.0, 44.0);
    let pad = (frame_w * 0.06).clamp(16.0, 44.0);

    if state.layers.is_empty() {
        return div()
            .size_full()
            .p(px(pad))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(
                div()
                    .font_family(fonts.display.clone())
                    .text_size(px(title_size.min(28.0)))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hex(0xf2f0ea))
                    .child(state.project.title.clone()),
            )
            .child(
                div()
                    .font_family(fonts.mono.clone())
                    .text_size(px(Geometry::TEXT_MONO_META))
                    .text_color(hex(0xa09d96))
                    .child(format!(
                        "{}, {} fps",
                        state.project.aspect_label, state.project.fps
                    )),
            );
    }

    let headline = active_layers
        .iter()
        .find(|layer| layer.kind == LayerKind::Text)
        .map(|layer| layer.name.clone())
        .unwrap_or_else(|| state.project.title.clone());

    let has_3d = active_layers
        .iter()
        .any(|layer| layer.kind == LayerKind::Scene3D);
    let has_vector = active_layers
        .iter()
        .any(|layer| layer.kind == LayerKind::VectorRig);

    let accent_bar_w = (frame_w * 0.14).clamp(48.0, 120.0);

    let mut stage_art = div()
        .size_full()
        .relative()
        .p(px(pad))
        .bg(hex(0x121210))
        .flex()
        .flex_col()
        .justify_between()
        .overflow_hidden();

    // Subtle tonal depth block when 3D or vector rig layers are live at the playhead.
    if has_3d || has_vector {
        let block_w = (frame_w * 0.34).clamp(120.0, 320.0);
        let block_h = (frame_h * 0.56).clamp(80.0, 260.0);
        stage_art = stage_art.child(
            div()
                .absolute()
                .right(px(pad))
                .top(px((frame_h - block_h) * 0.5))
                .w(px(block_w))
                .h(px(block_h))
                .bg(hexa(0x22221fcc))
                .border_1()
                .border_color(hexa(0xf7d41744))
                .flex()
                .items_end()
                .p(px(12.0))
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                        .text_color(hex(0xc9c6be))
                        .child(if has_3d {
                            "3D scene active"
                        } else {
                            "Animated vector active"
                        }),
                ),
        );
    }

    stage_art
        .child(
            div()
                .w(px(accent_bar_w))
                .h(px(4.0))
                .bg(theme.yellow),
        )
        .child(
            div()
                .max_w(px((frame_w * 0.58).max(180.0)))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(title_size))
                        .font_weight(FontWeight::BOLD)
                        .text_color(hex(0xf2f0ea))
                        .child(headline),
                )
                .child(
                    div()
                        .font_family(fonts.ui_sans.clone())
                        .text_size(px(Geometry::TEXT_BODY))
                        .text_color(hex(0xc9c6be))
                        .child(state.project.title.clone()),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .children(active_layers.into_iter().take(3).map(|layer| {
                    let tone = match layer.active_agent_index {
                        Some(idx) => ChipTone::Agent(idx),
                        None => ChipTone::Neutral,
                    };
                    badge_chip(layer.name.clone(), tone, theme, fonts)
                })),
        )
}

fn render_grid_overlay() -> Div {
    let rule = hexa(0xffffff28);
    div()
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_1()
                .border_b_1()
                .border_color(rule)
                .flex()
                .flex_row()
                .child(div().flex_1().border_r_1().border_color(rule))
                .child(div().flex_1().border_r_1().border_color(rule))
                .child(div().flex_1()),
        )
        .child(
            div()
                .flex_1()
                .border_b_1()
                .border_color(rule)
                .flex()
                .flex_row()
                .child(div().flex_1().border_r_1().border_color(rule))
                .child(div().flex_1().border_r_1().border_color(rule))
                .child(div().flex_1()),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_row()
                .child(div().flex_1().border_r_1().border_color(rule))
                .child(div().flex_1().border_r_1().border_color(rule))
                .child(div().flex_1()),
        )
}

fn render_safe_area_overlay(frame_w: f32, frame_h: f32) -> Div {
    let action_x = frame_w * 0.05;
    let action_y = frame_h * 0.05;
    let title_x = frame_w * 0.10;
    let title_y = frame_h * 0.10;

    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .left(px(action_x))
                .right(px(action_x))
                .top(px(action_y))
                .bottom(px(action_y))
                .border_1()
                .border_color(hexa(0xffffff38)),
        )
        .child(
            div()
                .absolute()
                .left(px(title_x))
                .right(px(title_x))
                .top(px(title_y))
                .bottom(px(title_y))
                .border_1()
                .border_color(hexa(0xf7d41755)),
        )
}

fn render_bounds_overlay(theme: &KinoTheme, frame_w: f32, frame_h: f32) -> Div {
    let pad_x = frame_w * 0.16;
    let pad_y = frame_h * 0.22;
    div()
        .absolute()
        .left(px(pad_x))
        .right(px(pad_x))
        .top(px(pad_y))
        .bottom(px(pad_y))
        .border_1()
        .border_color(theme.yellow)
}

/// Renders the under-stage transport row (`TRANSPORT_H = 40px` / `36px` compact), strictly
/// locked to the video frame's left and right edges. Frame step `<` / `>` sit after the
/// timecode and never in the left margin.
pub fn render_stage_transport(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    compact: bool,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let row_h = if compact {
        Geometry::TRANSPORT_H_COMPACT
    } else {
        Geometry::TRANSPORT_H
    };

    let play_label = if state.playing { "Pause" } else { "Play" };
    let current_tc = format_timecode(state.playhead_secs, state.project.fps);
    let total_tc = format_timecode(state.project.duration_secs, state.project.fps);

    let play_cb = on_event.cloned();
    let play_btn = compact_button("stage-play", play_label, state.playing, theme).on_click(
        move |_ev, window, cx| {
            window.dispatch_action(Box::new(TogglePlay), cx);
            if let Some(cb) = &play_cb {
                cb(StageEvent::TogglePlay);
            }
        },
    );

    let step_back_cb = on_event.cloned();
    let step_back_btn = compact_button("stage-step-back", "<", false, theme).on_click(
        move |_ev, window, cx| {
            window.dispatch_action(Box::new(StepBack), cx);
            if let Some(cb) = &step_back_cb {
                cb(StageEvent::StepFrame(-1));
            }
        },
    );

    let step_fwd_cb = on_event.cloned();
    let step_fwd_btn = compact_button("stage-step-fwd", ">", false, theme).on_click(
        move |_ev, window, cx| {
            window.dispatch_action(Box::new(StepForward), cx);
            if let Some(cb) = &step_fwd_cb {
                cb(StageEvent::StepFrame(1));
            }
        },
    );

    let note_cb = on_event.cloned();
    let note_btn = compact_button("stage-note", "Note", false, theme).on_click(
        move |_ev, _window, _cx| {
            if let Some(cb) = &note_cb {
                cb(StageEvent::AddFrameNote);
            }
        },
    );

    let good_cb = on_event.cloned();
    let good_btn = compact_button("stage-good", "Good", false, theme).on_click(
        move |_ev, _window, _cx| {
            if let Some(cb) = &good_cb {
                cb(StageEvent::MarkGoodFrame);
            }
        },
    );

    let timecode = div()
        .px(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .font_family(fonts.mono.clone())
        .text_size(px(Geometry::TEXT_MONO_CLOCK))
        .whitespace_nowrap()
        .child(div().text_color(theme.fg0).child(current_tc))
        .child(div().text_color(theme.fg2).child("/"))
        .child(div().text_color(theme.fg1).child(total_tc));

    let mut right_cluster = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP))
        .child(note_btn);

    if width >= 420.0 {
        right_cluster = right_cluster.child(good_btn);
    }

    div()
        .w(px(width))
        .h(px(row_h))
        .flex()
        .flex_col()
        .justify_between()
        .child(hairline_divider(false, true, theme))
        .child(
            div()
                .flex_1()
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
                        .gap(px(Geometry::GAP))
                        .child(play_btn)
                        .child(timecode)
                        .child(step_back_btn)
                        .child(step_fwd_btn),
                )
                .child(right_cluster),
        )
}

/// Builds the inline right-edge button(s) inside `voice_banner` (`Cancel` during render,
/// `Undo` / `Cancel` during inline confirm, or quiet `Undo` when undoable).
pub fn build_voice_trailing(
    state: &AppState,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> Option<AnyElement> {
    if state.voice.active_render.is_some() {
        let cb = on_event.cloned();
        let btn = compact_button("voice-cancel-render", "Cancel", false, theme).on_click(
            move |_ev, _window, _cx| {
                if let Some(handler) = &cb {
                    handler(StageEvent::CancelRender);
                }
            },
        );
        return Some(btn.into_any_element());
    }

    if state.voice.inline_confirm_prompt.is_some() {
        let confirm_cb = on_event.cloned();
        let cancel_cb = on_event.cloned();
        let confirm_btn = yellow_button("voice-confirm-undo", "Undo", false, theme).on_click(
            move |_ev, window, cx| {
                window.dispatch_action(Box::new(UndoTurn), cx);
                if let Some(handler) = &confirm_cb {
                    handler(StageEvent::ConfirmUndo);
                }
            },
        );
        let cancel_btn = compact_button("voice-cancel-undo", "Cancel", false, theme).on_click(
            move |_ev, _window, _cx| {
                if let Some(handler) = &cancel_cb {
                    handler(StageEvent::CancelUndo);
                }
            },
        );
        return Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(Geometry::GAP))
                .child(confirm_btn)
                .child(cancel_btn)
                .into_any_element(),
        );
    }

    if state.voice.can_undo {
        let cb = on_event.cloned();
        let undo_btn = compact_button("voice-undo", "Undo", false, theme).on_click(
            move |_ev, window, cx| {
                window.dispatch_action(Box::new(UndoTurn), cx);
                if let Some(handler) = &cb {
                    handler(StageEvent::Undo);
                }
            },
        );
        return Some(undo_btn.into_any_element());
    }

    None
}
