//! Morphing Stage ("Your video") dispatcher and Live Stage renderer.
//!
//! Dispatches across all five automatic stage states (`NewVideo`, `Live`, `Decision`,
//! `Reference`, `Storyboard`). Everything beneath the live video frame (voice line and
//! transport row) stays strictly locked to the video frame's left and right edges, with
//! zero controls floating in the side margins.

use std::sync::Arc;

use gpui::{
    AnyElement, Div, FontWeight, ObjectFit, RenderImage, div, img, linear_color_stop,
    linear_gradient, prelude::*, px,
};

use crate::components::{
    ChipTone, CrystalTone, badge_chip, compact_button, crystal_button, glass_shadows,
    liquid_glass_pod, liquid_glass_sheet, lock_clamp_mark, play_prism_mark, redo_prism_mark,
    voice_banner,
};
use crate::decision::render_decision_with_focus;
use crate::new_video::render_new_video_with_surface;
use crate::reference::render_reference;
use crate::state::{
    AppState, DockLayout, LayerKind, NewVideoPopover, ReactionKind, StageMode, StepBack,
    StepForward, TogglePlay, UndoTurn, format_short_time, format_timecode,
};
use crate::storyboard::render_storyboard_with_draft;
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex, hexa};

/// Interactive events emitted by controls inside the Morphing Stage.
#[derive(Clone, Debug, PartialEq)]
pub enum StageEvent {
    TogglePlay,
    StepFrame(i32),
    SeekFraction(f64),
    ToggleLoop,
    ToggleSafeArea,
    ToggleGrid,
    ToggleBounds,
    Undo,
    ConfirmUndo,
    CancelUndo,
    CancelRender,
    ReleaseHold,
    OpenRenders,
    AddFrameNote,
    MarkGoodFrame,
    MarkBadFrame,
    ToggleLockBeat,
    ToggleRedoPopover,
    RedoWithReason(String),
    RedoSayWhy,
    ToggleHomeVault,
    ReturnToYourVideo,
    SubmitNewVideo,
    SelectStarter(String),
    CycleFormat,
    SelectDockLayout(DockLayout),
    AttachFile,
    RemoveAttachment(usize),
    ToggleNewVideoPopover(NewVideoPopover),
    SelectAspect(String),
    SelectResolution(String),
    SelectFps(u32),
    SelectNewVideoAgent(String),
    OpenMcpSettings,
    DismissUnlockBanner,
    PickDecisionOption(usize),
    WatchDecisionOption(usize),
    ApproveDecision { with_note: bool },
    AlwaysAllowDecision,
    NeverAllowDecision,
    RejectDecision,
    JudgeBothBad,
    SkipDecision,
    DecisionYourCall,
    FocusDecisionNote,
    ComparePick(u8),
    CompareSame,
    CompareSoloAudio(u8),
    ToggleReferencePreview,
    SelectStoryboardShot(usize),
    AddStoryboardShotNote(usize),
    FocusStoryboardNote,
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
    pub shot_note_draft: Option<String>,
    pub shot_note_focused: bool,
    pub decision_note_focused: bool,
    pub redo_popover_t: f32,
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
        StageMode::Decision(_) => render_decision_with_focus(
            state,
            theme,
            fonts,
            stage_w,
            stage_h,
            video_image,
            options.decision_note_focused,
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
                .child(render_storyboard_with_draft(
                    state,
                    theme,
                    fonts,
                    stage_w,
                    board_h,
                    options.shot_note_draft.as_deref(),
                    options.shot_note_focused,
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
    let scrub_h = 10.0;
    let max_frame_h = (stage_h - voice_h - transport_h - scrub_h - 4.0).max(120.0);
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
                .relative()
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
                .child(render_stage_scrub_bar(
                    state,
                    theme,
                    chrome_w,
                    options.on_event.as_ref(),
                ))
                .child(render_stage_transport_with_options(
                    state,
                    theme,
                    fonts,
                    chrome_w,
                    options.compact_under_stage,
                    options.show_safe_area,
                    options.show_grid,
                    options.show_bounds,
                    options.on_event.as_ref(),
                ))
                .when(
                    state.redo_popover_open || options.redo_popover_t > 0.02,
                    |el| {
                        let t = if options.redo_popover_t > 0.0 {
                            options.redo_popover_t
                        } else if state.redo_popover_open {
                            1.0
                        } else {
                            0.0
                        };
                        el.child(render_redo_popover(
                            state,
                            theme,
                            t,
                            options.on_event.as_ref(),
                        ))
                    },
                ),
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
    let canvas_bg = hex(0x0b0e14);
    let mut frame = div()
        .w(px(frame_w))
        .h(px(frame_h))
        .relative()
        .rounded(px(Geometry::RADIUS_CARD))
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
        frame = frame.child(render_bounds_overlay(state, theme, fonts, frame_w, frame_h));
    }
    if !state.stage_notes.is_empty() {
        frame = frame.child(render_pinned_notes_overlay(state, theme, fonts, frame_w, frame_h));
    }
    if let Some(active_render) = &state.voice.active_render {
        frame = frame.child(render_stage_render_dock(
            active_render.format_label.as_str(),
            active_render.progress_pct,
            theme,
            fonts,
            options.on_event.as_ref(),
        ));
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
        .bg(hex(0x0d1017))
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
                .rounded(px(12.0))
                .bg(hexa(0x161d2bcc))
                .border_1()
                .border_color(theme.cta_sapphire_border)
                .flex()
                .items_end()
                .p(px(12.0))
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                        .text_color(hex(0xc2c8d4))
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
                .rounded(px(999.0))
                .bg(theme.accent),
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

fn render_bounds_overlay(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
) -> Div {
    let active_layers: Vec<_> = state
        .layers
        .iter()
        .filter(|l| {
            !l.muted && state.playhead_secs >= l.start_secs && state.playhead_secs <= l.end_secs
        })
        .collect();

    if active_layers.is_empty() {
        let pad_x = frame_w * 0.16;
        let pad_y = frame_h * 0.22;
        return div()
            .absolute()
            .left(px(pad_x))
            .right(px(pad_x))
            .top(px(pad_y))
            .bottom(px(pad_y))
            .border_1()
            .border_color(theme.yellow);
    }

    let mut container = div().absolute().inset_0();
    for (idx, layer) in active_layers.into_iter().take(4).enumerate() {
        let inset_x = frame_w * (0.08 + idx as f32 * 0.06);
        let inset_y = frame_h * (0.10 + idx as f32 * 0.08);
        let is_selected = layer.selected;
        let border_col = if is_selected {
            theme.yellow
        } else {
            hexa(0xf7d41799)
        };
        container = container.child(
            div()
                .absolute()
                .left(px(inset_x))
                .right(px(inset_x))
                .top(px(inset_y))
                .bottom(px(inset_y))
                .border_1()
                .border_color(border_col)
                .child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(-16.0))
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(theme.yellow)
                        .text_color(theme.on_yellow)
                        .font_family(fonts.mono.clone())
                        .text_size(px(9.5))
                        .child(layer.name.clone()),
                ),
        );
    }
    container
}

fn render_pinned_notes_overlay(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
) -> Div {
    let mut container = div().absolute().inset_0();
    for (idx, note) in state
        .stage_notes
        .iter()
        .filter(|n| (n.time_secs - state.playhead_secs).abs() <= 1.2)
        .take(6)
        .enumerate()
    {
        let left_px = (note.x_norm.clamp(0.05, 0.92) * frame_w).round();
        let top_px = (note.y_norm.clamp(0.08, 0.90) * frame_h).round();
        container = container.child(
            div()
                .id(("stage-pin", idx))
                .absolute()
                .left(px(left_px))
                .top(px(top_px))
                .px(px(7.0))
                .py(px(3.0))
                .rounded(px(999.0))
                .bg(theme.yellow)
                .text_color(theme.on_yellow)
                .font_family(fonts.ui_sans.clone())
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("{} {}", idx + 1, note.text)),
        );
    }
    container
}

fn render_stage_render_dock(
    label: &str,
    pct: u8,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let cancel_cb = on_event.cloned();
    let open_cb = on_event.cloned();
    let pct_clamped = pct.min(100);
    div()
        .absolute()
        .right(px(12.0))
        .bottom(px(12.0))
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(12.0))
        .bg(theme.glass_surface_strong)
        .border_1()
        .border_color(theme.glass_border)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .id("stage-render-dock-open")
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .on_click(move |_ev, _window, _cx| {
                    if let Some(h) = &open_cb {
                        h(StageEvent::OpenRenders);
                    }
                })
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(11.0))
                        .text_color(theme.fg0)
                        .whitespace_nowrap()
                        .child(format!("{label}, {pct_clamped}%")),
                )
                .child(
                    div()
                        .w(px(120.0))
                        .h(px(4.0))
                        .rounded(px(999.0))
                        .bg(theme.bg2)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .rounded(px(999.0))
                                .w(px(120.0 * (pct_clamped as f32 / 100.0)))
                                .bg(theme.accent),
                        ),
                ),
        )
        .child(
            compact_button("stage-render-dock-cancel", "Cancel", false, theme).on_click(
                move |_ev, _window, _cx| {
                    if let Some(h) = &cancel_cb {
                        h(StageEvent::CancelRender);
                    }
                },
            ),
        )
}

fn render_stage_scrub_bar(
    state: &AppState,
    theme: &KinoTheme,
    width: f32,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let dur = state.project.duration_secs.max(0.1);
    let frac = (state.playhead_secs / dur).clamp(0.0, 1.0) as f32;
    let fill_w = (width * frac).round();
    let segments = 24usize;
    let seg_w = width / (segments as f32);

    let mut bar = div()
        .w(px(width))
        .h(px(10.0))
        .relative()
        .flex()
        .items_center()
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(3.0))
                .h(px(4.0))
                .rounded(px(999.0))
                .bg(theme.bg2)
                .overflow_hidden()
                .child(div().h_full().rounded(px(999.0)).w(px(fill_w)).bg(theme.accent)),
        );

    for (idx, beat_t) in state.locked_beats.iter().take(24).enumerate() {
        let m_frac = (*beat_t / dur).clamp(0.0, 1.0) as f32;
        let mark_x = (m_frac * (width - 6.0)).round();
        bar = bar.child(
            div()
                .id(("stage-scrub-lock", idx))
                .absolute()
                .left(px(mark_x))
                .top(px(1.0))
                .w(px(5.0))
                .h(px(8.0))
                .rounded(px(2.0))
                .bg(theme.ok),
        );
    }

    for (idx, mark) in state.reactions.iter().take(24).enumerate() {
        let m_frac = (mark.time_secs / dur).clamp(0.0, 1.0) as f32;
        let mark_x = (m_frac * (width - 4.0)).round();
        let col = match mark.kind {
            ReactionKind::Good => theme.ok,
            ReactionKind::Bad => theme.err,
        };
        bar = bar.child(
            div()
                .id(("stage-scrub-mark", idx))
                .absolute()
                .left(px(mark_x))
                .top(px(2.0))
                .w(px(4.0))
                .h(px(6.0))
                .rounded(px(2.0))
                .bg(col),
        );
    }

    let mut hit_row = div().absolute().inset_0().flex().flex_row();
    for seg in 0..segments {
        let cb = on_event.cloned();
        let target_frac = (seg as f64 + 0.5) / (segments as f64);
        hit_row = hit_row.child(
            div()
                .id(("stage-scrub-seg", seg))
                .w(px(seg_w))
                .h_full()
                .cursor_pointer()
                .on_click(move |_ev, _window, _cx| {
                    if let Some(h) = &cb {
                        h(StageEvent::SeekFraction(target_frac));
                    }
                }),
        );
    }

    bar.child(hit_row)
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
    render_stage_transport_with_options(
        state, theme, fonts, width, compact, false, false, false, on_event,
    )
}

/// Renders the floating refractive Transport + `Lock <time>` / `Redo beat` bar (`C2`),
/// strictly locked to the video frame's left and right edges with zero thin 1px dividers.
#[allow(clippy::too_many_arguments)]
pub fn render_stage_transport_with_options(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    compact: bool,
    _show_safe_area: bool,
    _show_grid: bool,
    _show_bounds: bool,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let row_h = if compact {
        Geometry::TRANSPORT_H_COMPACT + 6.0
    } else {
        Geometry::TRANSPORT_H + 6.0
    };

    let current_tc = format_timecode(state.playhead_secs, state.project.fps);
    let total_tc = format_timecode(state.project.duration_secs, state.project.fps);
    let beat_time_short = format_short_time(state.playhead_secs);
    let beat_locked = state.is_beat_locked_near(state.playhead_secs);

    // C2 convex sapphire play jewel
    let play_cb = on_event.cloned();
    let play_btn = div()
        .id("stage-play")
        .w(px(34.0))
        .h(px(34.0))
        .rounded(px(999.0))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(theme.sapphire_top, 0.0),
            linear_color_stop(theme.sapphire_bottom, 1.0),
        ))
        .border_1()
        .border_color(theme.sapphire_rim)
        .shadow(glass_shadows(Some(theme.sapphire_glow), false, theme))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.opacity(0.94))
        .active(|s| s.opacity(0.82))
        .on_click(move |_ev, window, cx| {
            window.dispatch_action(Box::new(TogglePlay), cx);
            if let Some(cb) = &play_cb {
                cb(StageEvent::TogglePlay);
            }
        })
        .child(play_prism_mark(theme.sapphire_ink, state.playing));

    let step_back_cb = on_event.cloned();
    let step_back_btn = div()
        .id("stage-step-back")
        .w(px(26.0))
        .h(px(26.0))
        .rounded(px(999.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .text_color(theme.fg1)
        .cursor_pointer()
        .hover(|s| s.bg(theme.dock_pill_hover))
        .on_click(move |_ev, window, cx| {
            window.dispatch_action(Box::new(StepBack), cx);
            if let Some(cb) = &step_back_cb {
                cb(StageEvent::StepFrame(-1));
            }
        })
        .child("‹");

    let step_fwd_cb = on_event.cloned();
    let step_fwd_btn = div()
        .id("stage-step-fwd")
        .w(px(26.0))
        .h(px(26.0))
        .rounded(px(999.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .text_color(theme.fg1)
        .cursor_pointer()
        .hover(|s| s.bg(theme.dock_pill_hover))
        .on_click(move |_ev, window, cx| {
            window.dispatch_action(Box::new(StepForward), cx);
            if let Some(cb) = &step_fwd_cb {
                cb(StageEvent::StepFrame(1));
            }
        })
        .child("›");

    let timecode = div()
        .px(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .font_family(fonts.mono.clone())
        .text_size(px(12.0))
        .whitespace_nowrap()
        .child(div().text_color(theme.fg0).child(current_tc))
        .child(div().text_color(theme.fg2).child("/"))
        .child(div().text_color(theme.fg1).child(total_tc));

    // Backlit sea-glass `Lock <time>` / `Locked <time>` crystal action
    let lock_cb = on_event.cloned();
    let lock_label = if beat_locked {
        format!("Locked {beat_time_short}")
    } else {
        format!("Lock {beat_time_short}")
    };
    let lock_btn = div()
        .id("stage-lock-beat")
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(999.0))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(
                if beat_locked {
                    theme.lock_top
                } else {
                    theme.glass_top
                },
                0.0,
            ),
            linear_color_stop(
                if beat_locked {
                    theme.lock_bottom
                } else {
                    theme.glass_bottom
                },
                1.0,
            ),
        ))
        .border_1()
        .border_color(if beat_locked {
            theme.lock_rim
        } else {
            theme.glass_rim
        })
        .shadow(glass_shadows(
            Some(if beat_locked {
                theme.lock_glow
            } else {
                theme.lock_glow.opacity(0.35)
            }),
            false,
            theme,
        ))
        .text_color(if beat_locked {
            theme.lock_ink
        } else {
            theme.fg0
        })
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.94))
        .active(|s| s.opacity(0.82))
        .on_click(move |_ev, _window, _cx| {
            if let Some(cb) = &lock_cb {
                cb(StageEvent::ToggleLockBeat);
            }
        })
        .child(lock_clamp_mark(
            if beat_locked {
                theme.lock_ink
            } else {
                theme.ok
            },
            beat_locked,
        ))
        .child(lock_label);

    // Warm tungsten `Redo beat` crystal trigger opening the 1-tap Redo popover
    let redo_cb = on_event.cloned();
    let redo_open = state.redo_popover_open;
    let redo_btn = div()
        .id("stage-redo-beat")
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(999.0))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(
                if redo_open {
                    theme.redo_top
                } else {
                    theme.glass_top
                },
                0.0,
            ),
            linear_color_stop(
                if redo_open {
                    theme.redo_bottom
                } else {
                    theme.glass_bottom
                },
                1.0,
            ),
        ))
        .border_1()
        .border_color(if redo_open {
            theme.redo_rim
        } else {
            theme.glass_rim
        })
        .shadow(glass_shadows(
            Some(if redo_open {
                theme.redo_glow
            } else {
                theme.redo_glow.opacity(0.32)
            }),
            false,
            theme,
        ))
        .text_color(if redo_open {
            theme.redo_ink
        } else {
            theme.fg0
        })
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.94))
        .active(|s| s.opacity(0.82))
        .on_click(move |_ev, _window, _cx| {
            if let Some(cb) = &redo_cb {
                cb(StageEvent::ToggleRedoPopover);
            }
        })
        .child(redo_prism_mark(if redo_open {
            theme.redo_ink
        } else {
            theme.needs_orange
        }))
        .child("Redo beat");

    let left_pod = liquid_glass_pod(theme, 999.0)
        .h(px(40.0))
        .px(px(4.0))
        .pr(px(10.0))
        .gap(px(4.0))
        .child(play_btn)
        .child(timecode)
        .child(step_back_btn)
        .child(step_fwd_btn);

    let mut right_actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0));

    if width >= 460.0 {
        right_actions = right_actions.child(lock_btn).child(redo_btn);
    }

    div()
        .w(px(width))
        .h(px(row_h))
        .pt(px(4.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(left_pod)
        .child(right_actions)
}

/// 1-Tap Redo Liquid Glass Popover rising smoothly above `Redo beat`.
fn render_redo_popover(
    state: &AppState,
    theme: &KinoTheme,
    progress: f32,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let t = progress.clamp(0.0, 1.0);
    let ts = format_short_time(state.playhead_secs);
    let reasons = ["Off beat", "Too slow", "Wrong vibe", "New take"];

    let mut chips = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0));

    for (idx, reason) in reasons.iter().enumerate() {
        let cb = on_event.cloned();
        let text = (*reason).to_string();
        chips = chips.child(
            crystal_button(
                ("stage-redo-reason", idx),
                *reason,
                CrystalTone::Neutral,
                30.0,
                theme,
            )
            .px(px(11.0))
            .on_click(move |_, _, _| {
                if let Some(h) = &cb {
                    h(StageEvent::RedoWithReason(text.clone()));
                }
            }),
        );
    }

    let say_cb = on_event.cloned();
    chips = chips.child(
        crystal_button(
            "stage-redo-say-why",
            "Say why...",
            CrystalTone::Amber,
            30.0,
            theme,
        )
        .px(px(12.0))
        .on_click(move |_, _, _| {
            if let Some(h) = &say_cb {
                h(StageEvent::RedoSayWhy);
            }
        }),
    );

    liquid_glass_sheet(theme, 18.0)
        .absolute()
        .right(px(0.0))
        .bottom(px(94.0 + (1.0 - t) * 8.0))
        .opacity(t)
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child(format!("Redo around {ts}")),
        )
        .child(chips)
}

/// Builds the inline right-edge button(s) inside `voice_banner` (`Cancel` during render,
/// `Resume` during pause, `Undo` / `Cancel` during inline confirm, or quiet `Undo`).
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

    if state.held {
        let cb = on_event.cloned();
        let btn = crystal_button(
            "voice-release-hold",
            "Resume agent",
            CrystalTone::Amber,
            Geometry::BTN_COMPACT_H,
            theme,
        )
        .on_click(move |_ev, _window, _cx| {
            if let Some(handler) = &cb {
                handler(StageEvent::ReleaseHold);
            }
        });
        return Some(btn.into_any_element());
    }

    if state.voice.inline_confirm_prompt.is_some() {
        let confirm_cb = on_event.cloned();
        let cancel_cb = on_event.cloned();
        let confirm_btn = crystal_button(
            "voice-confirm-undo",
            "Undo",
            CrystalTone::Amber,
            Geometry::BTN_COMPACT_H,
            theme,
        )
        .on_click(move |_ev, window, cx| {
            window.dispatch_action(Box::new(UndoTurn), cx);
            if let Some(handler) = &confirm_cb {
                handler(StageEvent::ConfirmUndo);
            }
        });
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
