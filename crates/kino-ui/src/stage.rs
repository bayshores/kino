//! Morphing Stage ("Your video") dispatcher and Live Stage renderer.
//!
//! Dispatches across all five automatic stage states (`NewVideo`, `Live`, `Decision`,
//! `Reference`, `Storyboard`). Everything beneath the live video frame (voice line and
//! transport row) stays strictly locked to the video frame's left and right edges, with
//! zero controls floating in the side margins.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, BorderStyle, Bounds, Corners, Div, Edges, FontWeight, MouseButton, ObjectFit,
    PaintQuad, PathBuilder, Pixels, RenderImage, canvas, div, img, linear_color_stop,
    linear_gradient, point, prelude::*, px, size, transparent_black,
};

use crate::components::{
    ChipTone, CrystalTone, OpticalMaterial, badge_chip, compact_button, crystal_button,
    liquid_glass_pod, liquid_glass_sheet, lock_clamp_mark, optical_drop_shadows,
    optical_surface_backdrop, paint_optical_surface, play_prism_mark, redo_prism_mark,
    voice_banner,
};
use crate::decision::render_decision_with_focus;
use crate::new_video::render_new_video_with_motion;
use crate::reference::render_reference;
use crate::state::{
    AppState, DockLayout, LayerKind, NewVideoPopover, ReactionKind, StageMode, StepBack,
    StepForward, TogglePlay, UndoTurn, format_short_time, format_timecode,
};
use crate::storyboard::render_storyboard_with_draft;
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Height of the interactive under-stage scrub rail (`BrushedMetal` groove + mini crystal lens).
pub const STAGE_SCRUB_H: f32 = 14.0;

/// Exact vertical height reserved beneath the live video frame (voice line + scrubber + C2 transport).
pub fn live_under_stage_h(compact: bool) -> f32 {
    let voice_h = if compact {
        Geometry::VOICE_MIN_H_COMPACT
    } else {
        Geometry::VOICE_MIN_H
    };
    let transport_row_h = if compact {
        Geometry::TRANSPORT_H_COMPACT + 8.0
    } else {
        Geometry::TRANSPORT_H + 8.0
    };
    voice_h + STAGE_SCRUB_H + transport_row_h + 4.0
}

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
    pub new_video_popover_t: f32,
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
        StageMode::NewVideo => {
            let popover_t = if options.new_video_popover_t > 0.0 {
                options.new_video_popover_t
            } else if state.new_video_popover != NewVideoPopover::None {
                1.0
            } else {
                0.0
            };
            render_new_video_with_motion(
                state,
                theme,
                fonts,
                stage_w,
                stage_h,
                options.ambient_surface,
                false,
                popover_t,
                None,
                options.on_event.as_ref(),
            )
        }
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
    let under_stage_h = live_under_stage_h(options.compact_under_stage);
    let max_frame_h = (stage_h - under_stage_h).max(120.0);
    let (frame_w, frame_h) = compute_video_frame_size(
        stage_w,
        max_frame_h,
        state.project.width,
        state.project.height,
    );

    // Everything under the video locks strictly to the video frame's left and right edges.
    // Only vertical projects (9:16 on a very short window) apply a modest safe floor so
    // transport controls never collapse into unreadable slivers.
    let chrome_w = if state.project.height > state.project.width {
        frame_w.max(stage_w.min(340.0)).min(stage_w)
    } else {
        frame_w.min(stage_w)
    };
    let transport_row_h = if options.compact_under_stage {
        Geometry::TRANSPORT_H_COMPACT + 8.0
    } else {
        Geometry::TRANSPORT_H + 8.0
    };
    let trailing = build_voice_trailing(state, theme, options.on_event.as_ref());
    let redo_open_or_animating = state.redo_popover_open || options.redo_popover_t > 0.02;
    let redo_t = if options.redo_popover_t > 0.0 {
        options.redo_popover_t
    } else if state.redo_popover_open {
        1.0
    } else {
        0.0
    };

    let dismiss_redo_cb = options.on_event.clone();

    div()
        .w(px(stage_w))
        .h(px(stage_h))
        .relative()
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
        .when(state.redo_popover_open, |el| {
            // Click-outside transparent catcher covering the video stage so tapping anywhere
            // outside the anchored Redo popover dismisses it cleanly.
            el.child(
                div()
                    .id("stage-redo-backdrop")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        if let Some(h) = &dismiss_redo_cb {
                            h(StageEvent::ToggleRedoPopover);
                        }
                    }),
            )
        })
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
                .when(redo_open_or_animating, |el| {
                    el.child(render_redo_popover(
                        state,
                        theme,
                        transport_row_h,
                        redo_t,
                        options.on_event.as_ref(),
                    ))
                }),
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
    let canvas_bg = if video_image.is_some() {
        hex(0x000000)
    } else {
        hex(0x0a0d14)
    };
    let rim_color = if theme.mode == ThemeMode::Dark {
        hexa(0xffffff1e)
    } else {
        hexa(0x12161f22)
    };
    let mut frame = div()
        .w(px(frame_w))
        .h(px(frame_h))
        .relative()
        .rounded(px(20.0))
        .bg(canvas_bg)
        .border_1()
        .border_color(rim_color)
        .shadow(optical_drop_shadows(
            OpticalMaterial::LiquidGlass {
                sheet: false,
                over_stage: false,
            },
            true,
            theme,
        ))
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
                .border_color(hexa(0x58b2ff77)),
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
            .border_color(theme.accent);
    }

    let mut container = div().absolute().inset_0();
    for (idx, layer) in active_layers.into_iter().take(4).enumerate() {
        let inset_x = frame_w * (0.08 + idx as f32 * 0.06);
        let inset_y = frame_h * (0.10 + idx as f32 * 0.08);
        let is_selected = layer.selected;
        let border_col = if is_selected {
            theme.accent
        } else {
            theme.accent.opacity(0.60)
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
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded(px(999.0))
                        .bg(theme.sapphire_top)
                        .border_1()
                        .border_color(theme.sapphire_rim)
                        .text_color(theme.sapphire_ink)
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
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(999.0))
                .relative()
                .shadow(optical_drop_shadows(
                    OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                    false,
                    theme,
                ))
                .text_color(theme.sapphire_ink)
                .font_family(fonts.ui_sans.clone())
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(optical_surface_backdrop(
                    OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                    999.0,
                    theme,
                ))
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
    liquid_glass_sheet(theme, 16.0)
        .absolute()
        .right(px(12.0))
        .bottom(px(12.0))
        .px(px(12.0))
        .py(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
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
) -> gpui::Stateful<Div> {
    let dur = state.project.duration_secs.max(0.1);
    let frac = (state.playhead_secs / dur).clamp(0.0, 1.0) as f32;
    let locked_fracs: Vec<f32> = state
        .locked_beats
        .iter()
        .take(24)
        .map(|t| (*t / dur).clamp(0.0, 1.0) as f32)
        .collect();
    let reaction_marks: Vec<(f32, bool)> = state
        .reactions
        .iter()
        .take(24)
        .map(|m| {
            (
                (m.time_secs / dur).clamp(0.0, 1.0) as f32,
                matches!(m.kind, ReactionKind::Good),
            )
        })
        .collect();
    let theme_copy = *theme;

    let last_bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
    let paint_bounds = Rc::clone(&last_bounds);
    let down_bounds = Rc::clone(&last_bounds);
    let move_bounds = Rc::clone(&last_bounds);
    let down_cb = on_event.cloned();
    let move_cb = on_event.cloned();

    div()
        .id("stage-scrub-bar")
        .w(px(width))
        .h(px(STAGE_SCRUB_H))
        .relative()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |event, _window, _cx| {
            if let Some(cb) = &down_cb {
                let f = scrub_fraction(down_bounds.get(), event.position.x, width);
                cb(StageEvent::SeekFraction(f));
            }
        })
        .on_mouse_move(move |event, _window, _cx| {
            if event.dragging()
                && let Some(cb) = &move_cb
            {
                let f = scrub_fraction(move_bounds.get(), event.position.x, width);
                cb(StageEvent::SeekFraction(f));
            }
        })
        .child(
            canvas(
                move |bounds, _window, _cx| {
                    paint_bounds.set(Some(bounds));
                },
                move |bounds, (), window, _cx| {
                    let w = f32::from(bounds.size.width).max(16.0);
                    let h = f32::from(bounds.size.height).max(8.0);
                    let groove_h = 6.0_f32;
                    let groove_y = (h - groove_h) * 0.5;
                    let groove_bounds = Bounds::new(
                        point(bounds.origin.x, bounds.origin.y + px(groove_y)),
                        size(px(w), px(groove_h)),
                    );

                    // 1. 6px BrushedMetal recessed scrub groove
                    paint_optical_surface(
                        groove_bounds,
                        999.0,
                        OpticalMaterial::BrushedMetal,
                        false,
                        &theme_copy,
                        window,
                    );

                    // 2. Luminous sapphire progress rail (zero phantom fill at 0%)
                    if frac > 0.001 {
                        let fill_w = (w * frac).clamp(4.0, w);
                        let rail_bounds = Bounds::new(
                            point(bounds.origin.x + px(0.5), bounds.origin.y + px(groove_y + 0.5)),
                            size(px((fill_w - 1.0).max(2.0)), px(groove_h - 1.0)),
                        );
                        window.paint_quad(PaintQuad {
                            bounds: rail_bounds,
                            corner_radii: Corners::all(px((groove_h - 1.0) * 0.5)),
                            background: linear_gradient(
                                90.0,
                                linear_color_stop(hex(0x286ce0), 0.0),
                                linear_color_stop(hex(0x76c8ff), 1.0),
                            ),
                            border_widths: Edges::all(px(0.0)),
                            border_color: transparent_black(),
                            border_style: BorderStyle::Solid,
                        });
                    }

                    // 3. Reaction ticks
                    for &(m_frac, is_good) in &reaction_marks {
                        let mx = (m_frac * (w - 4.0)).clamp(2.0, w - 4.0);
                        let col = if is_good {
                            theme_copy.ok.opacity(0.85)
                        } else {
                            theme_copy.err.opacity(0.90)
                        };
                        window.paint_quad(PaintQuad {
                            bounds: Bounds::new(
                                point(bounds.origin.x + px(mx), bounds.origin.y + px(groove_y - 1.0)),
                                size(px(3.0), px(groove_h + 2.0)),
                            ),
                            corner_radii: Corners::all(px(1.5)),
                            background: col.into(),
                            border_widths: Edges::all(px(0.0)),
                            border_color: transparent_black(),
                            border_style: BorderStyle::Solid,
                        });
                    }

                    // 4. Sea-glass diamond beat-lock pins
                    let mid_y = bounds.origin.y + px(h * 0.5);
                    for &b_frac in &locked_fracs {
                        let cx_px = bounds.origin.x + px((b_frac * (w - 10.0) + 5.0).clamp(5.0, w - 5.0));
                        let r = px(4.0);
                        let mut pb = PathBuilder::fill();
                        pb.move_to(point(cx_px, mid_y - r));
                        pb.line_to(point(cx_px + r, mid_y));
                        pb.line_to(point(cx_px, mid_y + r));
                        pb.line_to(point(cx_px - r, mid_y));
                        pb.close();
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, theme_copy.ok);
                        }
                    }

                    // 5. Crisp SoftCapLens mini scrub handle
                    let handle_d = 12.0_f32.min(h);
                    let handle_x = ((w - handle_d) * frac).clamp(0.0, (w - handle_d).max(0.0));
                    let handle_y = (h - handle_d) * 0.5;
                    let handle_bounds = Bounds::new(
                        point(bounds.origin.x + px(handle_x), bounds.origin.y + px(handle_y)),
                        size(px(handle_d), px(handle_d)),
                    );
                    paint_optical_surface(
                        handle_bounds,
                        999.0,
                        OpticalMaterial::SoftCapLens { sapphire: false },
                        true,
                        &theme_copy,
                        window,
                    );
                },
            )
            .size_full(),
        )
}

#[inline]
fn scrub_fraction(bounds: Option<Bounds<Pixels>>, pointer_x: Pixels, fallback_w: f32) -> f64 {
    let (origin_x, w) = bounds
        .map(|b| (f32::from(b.origin.x), f32::from(b.size.width).max(1.0)))
        .unwrap_or((0.0, fallback_w.max(1.0)));
    ((f32::from(pointer_x) - origin_x) / w).clamp(0.0, 1.0) as f64
}

/// Renders the under-stage transport row (`TRANSPORT_H`), strictly locked to the video frame's
/// left and right edges. Frame step `<` / `>` sit after the timecode and never in the left margin.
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
        Geometry::TRANSPORT_H_COMPACT + 8.0
    } else {
        Geometry::TRANSPORT_H + 8.0
    };
    let pod_h = if compact { 42.0 } else { 46.0 };
    let play_size = if compact { 34.0 } else { 38.0 };
    let pill_h = if compact { 32.0 } else { 34.0 };
    let tight = width < 490.0;
    let very_tight = width < 405.0;

    let current_tc = format_timecode(state.playhead_secs, state.project.fps);
    let total_tc = format_timecode(state.project.duration_secs, state.project.fps);
    let beat_time_short = format_short_time(state.playhead_secs);
    let beat_locked = state.is_beat_locked_near(state.playhead_secs);

    // C2 convex SoftCapLens(Sapphire) play jewel (38x38)
    let play_cb = on_event.cloned();
    let play_mat = OpticalMaterial::SoftCapLens { sapphire: true };
    let play_btn = div()
        .id("stage-play")
        .w(px(play_size))
        .h(px(play_size))
        .rounded(px(999.0))
        .relative()
        .shadow(optical_drop_shadows(play_mat, false, theme))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.opacity(0.94))
        .active(|s| s.opacity(0.84))
        .on_click(move |_ev, window, cx| {
            if let Some(cb) = &play_cb {
                cb(StageEvent::TogglePlay);
            } else {
                window.dispatch_action(Box::new(TogglePlay), cx);
            }
        })
        .child(optical_surface_backdrop(play_mat, 999.0, theme))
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
        .text_size(px(13.0))
        .text_color(theme.fg1)
        .cursor_pointer()
        .hover(|s| s.bg(theme.dock_pill_hover).text_color(theme.fg0))
        .on_click(move |_ev, window, cx| {
            if let Some(cb) = &step_back_cb {
                cb(StageEvent::StepFrame(-1));
            } else {
                window.dispatch_action(Box::new(StepBack), cx);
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
        .text_size(px(13.0))
        .text_color(theme.fg1)
        .cursor_pointer()
        .hover(|s| s.bg(theme.dock_pill_hover).text_color(theme.fg0))
        .on_click(move |_ev, window, cx| {
            if let Some(cb) = &step_fwd_cb {
                cb(StageEvent::StepFrame(1));
            } else {
                window.dispatch_action(Box::new(StepForward), cx);
            }
        })
        .child("›");

    let mut timecode = div()
        .px(px(if tight { 4.0 } else { 6.0 }))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .font_family(fonts.mono.clone())
        .text_size(px(if very_tight { 11.0 } else { 12.0 }))
        .whitespace_nowrap()
        .child(div().text_color(theme.fg0).child(current_tc));

    if !very_tight {
        timecode = timecode
            .child(div().text_color(theme.fg2).child("/"))
            .child(div().text_color(theme.fg1).child(total_tc));
    }

    // Backlit AuroFlow(SeaGlass) `Lock <time>` / `Locked <time>` crystal pill
    let lock_cb = on_event.cloned();
    let lock_label = if tight {
        if beat_locked {
            "Locked".to_string()
        } else {
            "Lock".to_string()
        }
    } else if beat_locked {
        format!("Locked {beat_time_short}")
    } else {
        format!("Lock {beat_time_short}")
    };
    let lock_mat = OpticalMaterial::AuroFlow(CrystalTone::SeaGlass);
    let lock_btn = div()
        .id("stage-lock-beat")
        .h(px(pill_h))
        .px(px(if tight { 10.0 } else { 13.0 }))
        .rounded(px(999.0))
        .relative()
        .shadow(optical_drop_shadows(lock_mat, false, theme))
        .text_color(theme.lock_ink)
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.94))
        .active(|s| s.opacity(0.84))
        .on_click(move |_ev, _window, _cx| {
            if let Some(cb) = &lock_cb {
                cb(StageEvent::ToggleLockBeat);
            }
        })
        .child(optical_surface_backdrop(lock_mat, 999.0, theme))
        .child(lock_clamp_mark(theme.lock_ink, beat_locked))
        .child(lock_label);

    // Warm AuroFlow(Tungsten) `Redo beat` crystal trigger opening the 1-tap Redo popover
    let redo_cb = on_event.cloned();
    let redo_label = if tight { "Redo" } else { "Redo beat" };
    let redo_mat = OpticalMaterial::AuroFlow(CrystalTone::Amber);
    let redo_btn = div()
        .id("stage-redo-beat")
        .h(px(pill_h))
        .px(px(if tight { 10.0 } else { 13.0 }))
        .rounded(px(999.0))
        .relative()
        .shadow(optical_drop_shadows(redo_mat, false, theme))
        .text_color(theme.redo_ink)
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.94))
        .active(|s| s.opacity(0.84))
        .on_click(move |_ev, _window, _cx| {
            if let Some(cb) = &redo_cb {
                cb(StageEvent::ToggleRedoPopover);
            }
        })
        .child(optical_surface_backdrop(redo_mat, 999.0, theme))
        .child(redo_prism_mark(theme.redo_ink))
        .child(redo_label);

    let mut left_pod = liquid_glass_pod(theme, 999.0)
        .h(px(pod_h))
        .px(px(4.0))
        .pr(px(if tight { 8.0 } else { 12.0 }))
        .gap(px(4.0))
        .child(play_btn)
        .child(timecode);

    if !very_tight {
        left_pod = left_pod.child(step_back_btn).child(step_fwd_btn);
    }

    let right_actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(if tight { 6.0 } else { 8.0 }))
        .child(lock_btn)
        .child(redo_btn);

    div()
        .w(px(width))
        .h(px(row_h))
        .pt(px(4.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(left_pod)
        .child(right_actions)
}

/// 1-Tap Redo Liquid Glass Popover anchored cleanly above `Redo beat` without floating
/// awkwardly inside the middle of the video frame.
fn render_redo_popover(
    state: &AppState,
    theme: &KinoTheme,
    transport_row_h: f32,
    progress: f32,
    on_event: Option<&StageEventHandler>,
) -> gpui::Stateful<Div> {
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
                34.0,
                theme,
            )
            .px(px(12.0))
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
            34.0,
            theme,
        )
        .px(px(13.0))
        .on_click(move |_, _, _| {
            if let Some(h) = &say_cb {
                h(StageEvent::RedoSayWhy);
            }
        }),
    );

    let anchor_bottom = transport_row_h + 6.0 + (1.0 - t) * 6.0;
    let backing = match theme.mode {
        ThemeMode::Dark => hexa(0x080c15fb),
        ThemeMode::Light => hexa(0xf8fafefc),
    };

    liquid_glass_sheet(theme, 20.0)
        .bg(backing)
        .id("stage-redo-popover")
        .w(px(300.0))
        .absolute()
        .right(px(0.0))
        .bottom(px(anchor_bottom))
        .opacity(t)
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            div()
                .text_size(px(12.5))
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
            if let Some(handler) = &confirm_cb {
                handler(StageEvent::ConfirmUndo);
            } else {
                window.dispatch_action(Box::new(UndoTurn), cx);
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
                if let Some(handler) = &cb {
                    handler(StageEvent::Undo);
                } else {
                    window.dispatch_action(Box::new(UndoTurn), cx);
                }
            },
        );
        return Some(undo_btn.into_any_element());
    }

    None
}
