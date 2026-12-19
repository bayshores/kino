//! Morphing Stage ("Your video") dispatcher and Live Stage renderer.
//!
//! Dispatches across all five automatic stage states (`NewVideo`, `Live`, `Decision`,
//! `Reference`, `Storyboard`). The `Live` state is one dark rounded panel that the video
//! fills, with a glass transport bar floating inside its bottom edge.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, BorderStyle, Bounds, Corners, Div, Edges, FontWeight, MouseButton, ObjectFit,
    PaintQuad, PathBuilder, Pixels, RenderImage, canvas, div, img, linear_color_stop,
    linear_gradient, point, prelude::*, px, size, transparent_black,
};

use crate::components::{
    CrystalTone, OpticalMaterial, compact_button, crystal_button, liquid_glass_sheet,
    optical_drop_shadows, optical_surface_backdrop, paint_optical_surface, redo_prism_mark,
    voice_banner,
};
use crate::decision::render_decision_with_focus;
use crate::new_video::render_new_video_with_motion;
use crate::reference::render_reference;
use crate::state::{
    AppState, NewVideoPopover, ReactionKind, RenderDoneCard, StageMode, TogglePlay, UndoTurn,
    format_short_time, format_timecode,
};
use crate::storyboard::render_storyboard_with_draft;
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Height of the scrub rail inside the stage transport bar.
pub const STAGE_SCRUB_H: f32 = 14.0;

/// Height kept under the video for the transport bar on narrow windows, where the bar sits
/// below the picture (`44px` bar plus `10px` above and below) and not over it.
pub const TRANSPORT_BELOW_H: f32 = 64.0;

/// Corner radius of the stage panel.
fn stage_panel_radius() -> f32 {
    crate::theme::panel_radius()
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
    AttachFile,
    RemoveAttachment(usize),
    ToggleNewVideoPopover(NewVideoPopover),
    SelectAspect(String),
    SelectResolution(String),
    SelectFps(u32),
    SelectNewVideoAgent(String),
    /// Show this agent app's models beside the agent menu now (from the keyboard).
    ShowAgentModels(String),
    /// The pointer came to rest on this agent app's row: show its models once it stays there
    /// for `AGENT_HOVER_REST`, so passing over a row on the way does not swap the list.
    PointAgentModels(String),
    /// Start this agent app with this model (`None`: the app's default).
    SelectAgentModel {
        app: String,
        model: Option<String>,
    },
    /// Start this agent app at this effort level (`None`: the app's own).
    SelectAgentEffort {
        app: String,
        effort: Option<String>,
    },
    OpenMcpSettings,
    DismissUnlockBanner,
    PickDecisionOption(usize),
    WatchDecisionOption(usize),
    ApproveDecision {
        with_note: bool,
    },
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
    /// The scene chip: show the next scene, wrapping around (`}`).
    NextScene,
    /// "Open when done" on the running render.
    ToggleOpenWhenDone,
    /// The done card: open the finished file.
    OpenDoneRender,
    /// The done card: show the finished file in Finder.
    RevealDoneRender,
    /// The done card: put it away.
    DismissRenderDone,
    /// While a frame note is written, a click on the picture pins it there (0..1 of the
    /// picture's width and height).
    PinSpot(f32, f32),
}

/// Optional callback invoked when the user clicks a control in the Morphing Stage.
pub type StageEventHandler = Arc<dyn Fn(StageEvent) + Send + Sync>;

/// Optional stage display overlays and interactive wiring passed from `KinoWorkspaceView`.
#[derive(Default)]
pub struct StageOptions {
    pub window_w: f32,
    pub compact_under_stage: bool,
    /// Narrow windows: keep the transport bar under the picture and not over it.
    pub transport_below_video: bool,
    /// Show the agent's current line as a caption on the stage (used when Director notes,
    /// which normally carries it, is closed).
    pub show_voice_caption: bool,
    pub show_safe_area: bool,
    pub show_grid: bool,
    pub show_bounds: bool,
    /// A frame note is being written: a click on the picture pins it to that spot.
    pub pin_armed: bool,
    pub shot_note_draft: Option<String>,
    pub shot_note_focused: bool,
    pub decision_note_focused: bool,
    pub redo_popover_t: f32,
    pub new_video_popover_t: f32,
    pub ambient_surface: Option<AnyElement>,
    /// Told the size the picture is laid out at, so the frame is drawn that sharp.
    pub frame_size: Rc<Cell<(f32, f32)>>,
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

/// Where the picture sits inside a `frame_w` x `frame_h` frame (it is fitted whole, centered):
/// left, top, width, height.
pub fn picture_rect(
    frame_w: f32,
    frame_h: f32,
    project_w: u32,
    project_h: u32,
) -> (f32, f32, f32, f32) {
    let aspect = (project_w.max(1) as f32) / (project_h.max(1) as f32);
    let (w, h) = if frame_w / frame_h.max(1.0) > aspect {
        (frame_h * aspect, frame_h)
    } else {
        (frame_w, frame_w / aspect)
    };
    ((frame_w - w) / 2.0, (frame_h - h) / 2.0, w, h)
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
        StageMode::Decision(_) => {
            let pad = mode_panel_pad(&options);
            mode_panel(theme, stage_w, stage_h, pad)
                .child(render_decision_with_focus(
                    state,
                    theme,
                    fonts,
                    stage_w - 2.0 * pad - 2.0,
                    stage_h - 2.0 * pad - 2.0,
                    video_image,
                    options.decision_note_focused,
                    options.on_event.as_ref(),
                ))
                .into_any_element()
        }
        StageMode::Reference => {
            let pad = mode_panel_pad(&options);
            let inner_w = stage_w - 2.0 * pad - 2.0;
            let inner_h = stage_h - 2.0 * pad - 2.0;
            let voice_h = if options.compact_under_stage {
                Geometry::VOICE_MIN_H_COMPACT
            } else {
                Geometry::VOICE_MIN_H
            };
            let ref_h = (inner_h - voice_h).max(180.0);
            let trailing = build_voice_trailing(state, theme, options.on_event.as_ref());

            mode_panel(theme, stage_w, stage_h, pad)
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(render_reference(
                    state,
                    theme,
                    fonts,
                    inner_w,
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
            let pad = mode_panel_pad(&options);
            let inner_w = stage_w - 2.0 * pad - 2.0;
            let inner_h = stage_h - 2.0 * pad - 2.0;
            let voice_h = if options.compact_under_stage {
                Geometry::VOICE_MIN_H_COMPACT
            } else {
                Geometry::VOICE_MIN_H
            };
            let board_h = (inner_h - voice_h).max(180.0);
            let trailing = build_voice_trailing(state, theme, options.on_event.as_ref());

            mode_panel(theme, stage_w, stage_h, pad)
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(render_storyboard_with_draft(
                    state,
                    theme,
                    fonts,
                    inner_w,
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

fn mode_panel_pad(options: &StageOptions) -> f32 {
    if options.compact_under_stage {
        10.0
    } else {
        16.0
    }
}

/// The rounded panel around the decision, reference and storyboard views. It has the size and
/// corner of the live stage panel, so the page keeps its shape when the stage changes.
fn mode_panel(theme: &KinoTheme, stage_w: f32, stage_h: f32, pad: f32) -> Div {
    let dark = theme.mode == ThemeMode::Dark;
    div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex_shrink_0()
        .rounded(px(stage_panel_radius()))
        .bg(crate::theme::panel_base(theme))
        .border_1()
        .border_color(if dark {
            hexa(0xffffff1e)
        } else {
            hexa(0x12161f1f)
        })
        .when(crate::theme::matte_look(), |d| d.border_0())
        .p(px(pad))
}

/// Renders the `Live` stage panel: the video fills one dark rounded panel, and a glass
/// transport bar (play, timecode, scrub rail, `Lock`, `Redo beat`) floats inside its bottom
/// edge. On narrow windows the bar sits under the picture.
#[allow(clippy::too_many_arguments)]
pub fn render_live_stage(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    _window_w: f32,
    video_image: Option<Arc<RenderImage>>,
    options: &StageOptions,
) -> AnyElement {
    let matte = crate::theme::matte_look();
    let compact = options.compact_under_stage || matte;
    let below = options.transport_below_video || matte;
    let inset = if compact { 10.0 } else { 18.0 };
    let bar_h = if compact { 44.0 } else { 52.0 };
    let video_area_h = if below {
        (stage_h - TRANSPORT_BELOW_H).max(120.0)
    } else {
        stage_h
    };
    let (frame_w, frame_h) = compute_video_frame_size(
        stage_w,
        video_area_h,
        state.project.width,
        state.project.height,
    );
    let bar_w = if matte {
        stage_w.max(200.0)
    } else {
        (stage_w - 2.0 * inset).max(200.0)
    };

    // Controls over footage stay dark with light ink in both app themes. Under the picture
    // (matte look) the bar sits on the window, so it follows the app theme.
    let dark_theme = KinoTheme::for_mode(ThemeMode::Dark, theme.reduce_transparency);
    let bar_theme = if matte { *theme } else { dark_theme };

    let redo_open_or_animating = state.redo_popover_open || options.redo_popover_t > 0.02;
    let redo_t = if options.redo_popover_t > 0.0 {
        options.redo_popover_t
    } else if state.redo_popover_open {
        1.0
    } else {
        0.0
    };
    let dismiss_redo_cb = options.on_event.clone();

    let rim_color = if theme.mode == ThemeMode::Dark {
        hexa(0xffffff1e)
    } else {
        hexa(0x12161f2e)
    };
    // The picture reaches the panel's corners only when both shapes match; round it then.
    let fills_panel = (stage_w - frame_w) < 14.0 && (video_area_h - frame_h) < 14.0;
    let frame_radius = if matte {
        10.0
    } else if fills_panel {
        stage_panel_radius() - 1.0
    } else {
        8.0
    };
    let frame_x = ((stage_w - frame_w) * 0.5).max(0.0);
    let frame_y = ((video_area_h - frame_h) * 0.5).max(0.0);

    let mut panel = div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex_shrink_0()
        .relative()
        .rounded(px(stage_panel_radius()))
        .when(!matte, |d| {
            d.bg(hex(0x040508))
                .border_1()
                .border_color(rim_color)
                .overflow_hidden()
        })
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(px(stage_w))
                .h(px(video_area_h))
                .flex()
                .items_center()
                .justify_center()
                .child(render_video_canvas(
                    state,
                    theme,
                    &dark_theme,
                    fonts,
                    frame_w,
                    frame_h,
                    frame_radius,
                    video_image,
                    options,
                )),
        );

    // A video with nothing built yet has nothing to play: no bar, no scrim, until the agent's
    // first edit, when both ease in.
    let playable = !state.video_empty();
    if !below && playable {
        // Soft scrim so the glass bar reads over bright footage.
        panel = panel.child(
            div()
                .absolute()
                .left_0()
                .bottom_0()
                .w(px(stage_w))
                .h(px((bar_h + inset * 2.0 + 14.0).min(stage_h)))
                .rounded_b(px(stage_panel_radius()))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hexa(0x00000000), 0.0),
                    linear_color_stop(hexa(0x00000099), 1.0),
                )),
        );
    }

    // Kept in the tree while hidden so the caption can ease in and out.
    let caption =
        (options.show_voice_caption && !state.voice.headline.is_empty()).then(|| VoiceCaption {
            headline: state.voice.headline.clone().into(),
            working: state.voice.working,
            held: state.held,
        });
    let caption_left = frame_x + inset;
    let caption_top = frame_y + inset;
    panel = panel.child(crate::motion::presence_keep(
        "voice-caption",
        caption,
        move |caption, t| {
            render_voice_caption(caption, &dark_theme, frame_w, caption_left, caption_top, t)
        },
    ));

    if state.redo_popover_open {
        // Click-outside catcher: tapping anywhere outside the Redo popover closes it.
        panel = panel.child(
            div()
                .id("stage-redo-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    if let Some(h) = &dismiss_redo_cb {
                        h(StageEvent::ToggleRedoPopover);
                    }
                }),
        );
    }

    let mut bar_slot = div()
        .absolute()
        .left(px(if matte { 0.0 } else { inset }))
        .bottom(px(if matte {
            (TRANSPORT_BELOW_H - bar_h) * 0.5 - 4.0
        } else {
            inset
        }))
        .w(px(bar_w))
        .h(px(bar_h))
        .child(render_stage_transport_with_options(
            state,
            &bar_theme,
            fonts,
            bar_w,
            compact,
            options.show_safe_area,
            options.show_grid,
            options.show_bounds,
            options.on_event.as_ref(),
        ));
    if redo_open_or_animating {
        bar_slot = bar_slot.child(render_redo_popover(
            state,
            theme,
            bar_h,
            redo_t,
            options.on_event.as_ref(),
        ));
    }

    panel
        .child(crate::motion::presence(
            "stage-transport",
            playable,
            move |t| bar_slot.when(t < 1.0, |el| el.opacity(t)),
        ))
        .into_any_element()
}

/// The agent's current line in the stage's top-left corner: plain text on a flat dark block
/// with the working meter in the matte look, a glass caption in the glass look.
/// What the voice caption shows; kept while the caption fades out.
#[derive(Clone)]
struct VoiceCaption {
    headline: gpui::SharedString,
    working: bool,
    held: bool,
}

/// A mark at the start of the caption that eases in and out, taking its room and the row gap
/// with it so the words slide over instead of jumping.
fn caption_mark(
    id: &'static str,
    shown: bool,
    mark_w: f32,
    mark: impl FnOnce() -> Div + 'static,
) -> impl IntoElement {
    crate::motion::presence(id, shown, move |t| {
        div()
            .flex_shrink_0()
            .w(px(mark_w * t))
            .mr(px(-8.0 * (1.0 - t)))
            .overflow_hidden()
            .opacity(t)
            .child(mark())
    })
}

fn render_voice_caption(
    caption: VoiceCaption,
    theme: &KinoTheme,
    frame_w: f32,
    left: f32,
    top_base: f32,
    t: f32,
) -> Div {
    let VoiceCaption {
        headline,
        working,
        held,
    } = caption;
    let mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: true,
    };
    // Eases in with a small drop from above and leaves the same way.
    let top = top_base - crate::motion::MotionSpec::ITEM_RISE_PX * (1.0 - t);
    let mode = if held {
        crate::components::MeterMode::Paused
    } else {
        crate::components::MeterMode::Working
    };
    if crate::theme::matte_look() {
        return div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .opacity(t)
            .max_w(px((frame_w * 0.62).max(180.0)))
            .h(px(26.0))
            .px(px(9.0))
            .rounded(px(6.0))
            .bg(hexa(0x00000099))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(caption_mark("voice-meter", working, 14.0, move || {
                crate::components::status_meter(mode, hex(0xf3f5f9))
            }))
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hexa(0xf3f5f9d9))
                    .child(crate::motion::text_swap("voice-words", headline)),
            );
    }
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .opacity(t)
        .max_w(px((frame_w * 0.62).max(180.0)))
        .h(px(34.0))
        .px(px(13.0))
        .rounded(px(999.0))
        .shadow(optical_drop_shadows(mat, false, theme))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(optical_surface_backdrop(mat, 999.0, theme))
        .child(caption_mark(
            "voice-meter-glass",
            working,
            14.0,
            move || crate::components::status_meter(mode, hex(0x80c8ff)),
        ))
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hex(0xe5ecf6))
                .child(crate::motion::text_swap("voice-words", headline)),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_video_canvas(
    state: &AppState,
    app_theme: &KinoTheme,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
    radius: f32,
    video_image: Option<Arc<RenderImage>>,
    options: &StageOptions,
) -> Div {
    options.frame_size.set((frame_w, frame_h));
    let dark = app_theme.mode == ThemeMode::Dark;
    let awaiting_visuals = state.stage_awaiting_visuals();
    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);
    // The first real frame fades in once over the stand-in, which fades out on top of it.
    // While the video has no visual layers built yet, keep the animated preparation canvas
    // rather than an empty black frame.
    let video_image = video_image.filter(|_| !awaiting_visuals);
    let has_image = video_image.is_some();
    let frame_rim = if dark {
        hexa(0xffffff1a)
    } else {
        hexa(0x12161f1f)
    };
    let mut frame = div()
        .w(px(frame_w))
        .h(px(frame_h))
        .relative()
        .rounded(px(radius))
        .border_1()
        .border_color(frame_rim)
        .bg(if !has_image && !dark {
            hex(0xeef1f6)
        } else {
            hex(0x07090e)
        })
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center();

    if let Some(image) = video_image {
        frame = frame.child(
            crate::motion::entrance(
                "stage-first-frame",
                img(image)
                    .size_full()
                    .rounded(px(radius))
                    .object_fit(ObjectFit::Contain),
            )
            .rise(0.0),
        );
    }
    let has_materials = !state.studying.saved.is_empty()
        || !state.studying.found.is_empty()
        || !state.media.is_empty();
    let hide_top_corners = (awaiting_visuals && has_materials)
        || (options.show_voice_caption && !state.voice.headline.is_empty());
    let stand_in = render_waiting_field(
        radius,
        app_theme,
        any_working,
        state.held,
        state.settings.reduce_motion,
        hide_top_corners,
    );
    frame = frame.child(crate::motion::presence(
        "stage-stand-in",
        !has_image,
        move |t| {
            let stand_in = if has_image {
                stand_in.absolute().inset_0()
            } else {
                stand_in
            };
            stand_in.when(t < 1.0, |el| el.opacity(t))
        },
    ));

    // While awaiting the first visual layer, show either the incoming material board or the
    // calm animated startup status centerpiece; the first real frame cross-fades over it.
    let prep = render_startup_overlay(state, app_theme, fonts, frame_w, frame_h);
    let show_prep = prep.is_some();
    frame = frame.child(crate::motion::presence(
        "stage-material",
        show_prep,
        move |t| {
            prep.unwrap_or_else(div)
                .absolute()
                .inset_0()
                .when(t < 1.0, |el| el.opacity(t))
        },
    ));

    // Guides ease in and out when switched; each is built while hidden so it can leave.
    let grid = render_grid_overlay();
    frame = frame.child(crate::motion::presence(
        "stage-grid",
        options.show_grid,
        move |t| grid.when(t < 1.0, |el| el.opacity(t)),
    ));
    let safe_area = render_safe_area_overlay(frame_w, frame_h);
    frame = frame.child(crate::motion::presence(
        "stage-safe-area",
        options.show_safe_area,
        move |t| safe_area.when(t < 1.0, |el| el.opacity(t)),
    ));
    let bounds = render_bounds_overlay(state, theme, fonts, frame_w, frame_h);
    frame = frame.child(crate::motion::presence(
        "stage-bounds",
        options.show_bounds,
        move |t| bounds.when(t < 1.0, |el| el.opacity(t)),
    ));
    if !state.stage_notes.is_empty() {
        frame = frame.child(render_pinned_notes_overlay(
            state, theme, fonts, frame_w, frame_h,
        ));
    }
    if options.pin_armed || state.pointed_spot.is_some() {
        frame = frame.child(render_pin_spot_overlay(
            state, theme, frame_w, frame_h, options,
        ));
    }
    let dock = state.voice.active_render.as_ref().map(|render| {
        (
            render.format_label.clone(),
            render.progress_pct,
            state.render_open_when_done,
        )
    });
    let (dock_theme, dock_fonts) = (*theme, fonts.clone());
    let dock_cb = options.on_event.clone();
    frame = frame.child(crate::motion::presence_keep(
        "stage-render-dock",
        dock,
        move |(label, pct, open_when_done), t| {
            render_stage_render_dock(
                &label,
                pct,
                open_when_done,
                &dock_theme,
                &dock_fonts,
                dock_cb.as_ref(),
            )
            .when(t < 1.0, |el| el.opacity(t))
        },
    ));
    // The finished render's card takes the dock's place once the dock is gone.
    let done = state
        .render_done
        .clone()
        .filter(|_| state.voice.active_render.is_none());
    let (done_theme, done_fonts) = (*theme, fonts.clone());
    let done_cb = options.on_event.clone();
    frame = frame.child(crate::motion::presence_keep(
        "stage-render-done",
        done,
        move |card, t| {
            render_stage_render_done(&card, &done_theme, &done_fonts, done_cb.as_ref())
                .when(t < 1.0, |el| el.opacity(t))
        },
    ));
    if state.scenes.len() > 1 {
        let below_dock = state.voice.active_render.is_some() || state.render_done.is_some();
        frame = frame.child(render_scene_chip(
            state,
            below_dock,
            options.on_event.clone(),
        ));
    }

    frame
}

/// The scene on the stage, top right ("2/3 Intro"). Its words cross-fade when the scene
/// changes; a click shows the next scene.
fn render_scene_chip(
    state: &AppState,
    below_dock: bool,
    on_event: Option<StageEventHandler>,
) -> impl IntoElement {
    let count = state.scenes.len();
    let index = state.active_scene_index.min(count.saturating_sub(1));
    let name = state
        .scenes
        .get(index)
        .map(|scene| scene.name.as_str())
        .unwrap_or_default();
    let label = format!("{}/{count} {name}", index + 1);
    // The chip glides down when the render dock or card takes the top corner, and back up.
    crate::motion::tween_on("stage-scene-chip-drop", below_dock, move |drop| {
        scene_chip(label, 14.0 + 48.0 * drop, on_event)
    })
}

/// The chip itself, `top` pixels from the picture's top edge.
fn scene_chip(label: String, top: f32, on_event: Option<StageEventHandler>) -> gpui::Stateful<Div> {
    div()
        .id("stage-scene-chip")
        .absolute()
        .right(px(14.0))
        .top(px(top))
        .max_w(px(220.0))
        .h(px(26.0))
        .px(px(9.0))
        .rounded(px(6.0))
        .bg(hexa(0x00000099))
        .flex()
        .items_center()
        .cursor_pointer()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hexa(0xf3f5f9d9))
        .child(crate::motion::text_swap("stage-scene-words", label))
        .on_click(move |_, _, _| {
            if let Some(handler) = &on_event {
                handler(StageEvent::NextScene);
            }
        })
}

/// The dark field shown until the first frame of the video is drawn.
/// One thing the agent works with, as a card on the empty stage.
struct MaterialCard {
    title: String,
    detail: String,
    strip: Option<String>,
}

/// Cards on the empty stage at most: three rows of three.
const MATERIAL_SHOWN: usize = 9;

/// True when the running step's reason names this card (its title without the file ending).
fn material_in_use(title: &str, reason: &str) -> bool {
    let stem = title
        .rsplit_once('.')
        .filter(|(_, ext)| ext.len() <= 4)
        .map_or(title, |(stem, _)| stem)
        .trim()
        .to_lowercase();
    stem.chars().count() >= 3 && reason.to_lowercase().contains(&stem)
}

/// Live action title + optional detail while the canvas awaits its first visual layer.
fn startup_phase_copy(state: &AppState) -> (String, String) {
    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);
    if state.held {
        return (
            "Agent paused".to_string(),
            "Resume when you are ready to continue.".to_string(),
        );
    }
    if !any_working {
        return (
            "Ready for your first scene".to_string(),
            "Send a note to start building.".to_string(),
        );
    }
    if let Some(running) = state.live_steps.iter().rev().find(|s| !s.done) {
        let detail = if !running.detail.trim().is_empty() {
            running.detail.clone()
        } else if let Some(plan) = state
            .plan_progress
            .as_ref()
            .filter(|p| !p.current.is_empty())
        {
            plan.current.clone()
        } else {
            String::new()
        };
        return (running.summary.clone(), detail);
    }
    let primary = if !state.voice.work_phase.trim().is_empty() {
        state.voice.work_phase.clone()
    } else {
        let h = state.voice.headline.trim().trim_end_matches("...");
        if h.is_empty() || h == "Ready when you are." {
            "Preparing workspace".to_string()
        } else {
            h.to_string()
        }
    };
    let detail = state
        .plan_progress
        .as_ref()
        .filter(|p| !p.current.is_empty())
        .map(|p| p.current.clone())
        .or_else(|| {
            state.live_steps.iter().rev().find(|s| s.done).map(|s| {
                if s.result.is_empty() {
                    s.summary.clone()
                } else {
                    format!("{}: {}", s.summary, s.result)
                }
            })
        })
        .unwrap_or_default();
    (primary, detail)
}

/// Sleek animated kinetic rail: eases smoothly to real plan progress when a plan exists, or
/// glides continuously as a soft cinema shuttle while the agent is starting up.
fn render_kinetic_rail(
    plan: Option<&crate::state::PlanProgress>,
    working: bool,
    held: bool,
    reduce_motion: bool,
    theme: &KinoTheme,
    width: f32,
) -> Div {
    let dark = theme.mode == ThemeMode::Dark;
    let track_bg = if dark {
        hexa(0xffffff14)
    } else {
        hexa(0x12161f14)
    };
    let accent = if held { theme.needs_orange } else { theme.ok };
    let target_frac = plan
        .filter(|p| p.total > 0)
        .map(|p| ((p.done as f32 + 0.35) / p.total as f32).clamp(0.08, 1.0));
    let sheen_color = if dark {
        hexa(0xffffff55)
    } else {
        hexa(0xffffffaa)
    };

    if let Some(frac) = target_frac {
        let animate = working && !held && !reduce_motion;
        return div().child(
            crate::motion::tween("stage-plan-progress-rail", frac, move |eased| {
                let fill_w = (width * eased.clamp(0.0, 1.0)).max(6.0);
                div()
                    .w(px(width))
                    .h(px(3.0))
                    .rounded(px(999.0))
                    .bg(track_bg)
                    .overflow_hidden()
                    .relative()
                    .child(div().h_full().w(px(fill_w)).rounded(px(999.0)).bg(accent))
                    .when(animate, |d| {
                        d.child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, _| {
                                    let t = crate::components::animation_clock_secs();
                                    let cycle = (t / 1.9).fract();
                                    let eased_x = cycle * cycle * (3.0 - 2.0 * cycle);
                                    let glow_w = (fill_w * 0.48).clamp(24.0, 68.0);
                                    let half = glow_w * 0.5;
                                    let cx = -half + (fill_w + glow_w) * eased_x;
                                    window.paint_quad(PaintQuad {
                                        bounds: Bounds::new(
                                            point(bounds.origin.x + px(cx - half), bounds.origin.y),
                                            size(px(half), bounds.size.height),
                                        ),
                                        corner_radii: Corners::all(px(0.0)),
                                        background: linear_gradient(
                                            90.0,
                                            linear_color_stop(sheen_color.opacity(0.0), 0.0),
                                            linear_color_stop(sheen_color, 1.0),
                                        ),
                                        border_widths: Edges::all(px(0.0)),
                                        border_color: transparent_black(),
                                        border_style: BorderStyle::Solid,
                                    });
                                    window.paint_quad(PaintQuad {
                                        bounds: Bounds::new(
                                            point(bounds.origin.x + px(cx), bounds.origin.y),
                                            size(px(half), bounds.size.height),
                                        ),
                                        corner_radii: Corners::all(px(0.0)),
                                        background: linear_gradient(
                                            90.0,
                                            linear_color_stop(sheen_color, 0.0),
                                            linear_color_stop(sheen_color.opacity(0.0), 1.0),
                                        ),
                                        border_widths: Edges::all(px(0.0)),
                                        border_color: transparent_black(),
                                        border_style: BorderStyle::Solid,
                                    });
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                    })
            })
            .duration(crate::motion::MotionSpec::PANEL_GLIDE),
        );
    }

    let animate = working && !held && !reduce_motion;
    div()
        .w(px(width))
        .h(px(3.0))
        .rounded(px(999.0))
        .bg(track_bg)
        .overflow_hidden()
        .relative()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let bar_w = (width * 0.34).clamp(40.0, 88.0);
                    let pos = if animate {
                        let phase = crate::components::animation_clock_secs() * 1.45;
                        0.5 - 0.5 * phase.cos()
                    } else {
                        0.5
                    };
                    let x = pos * (width - bar_w).max(0.0);
                    let fill = if animate {
                        accent.opacity(0.9)
                    } else {
                        accent.opacity(0.38)
                    };
                    window.paint_quad(PaintQuad {
                        bounds: Bounds::new(
                            point(bounds.origin.x + px(x), bounds.origin.y),
                            size(px(bar_w), bounds.size.height),
                        ),
                        corner_radii: Corners::all(bounds.size.height * 0.5),
                        background: fill.into(),
                        border_widths: Edges::all(px(0.0)),
                        border_color: transparent_black(),
                        border_style: BorderStyle::Solid,
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
}

/// Live preparation view shown inside the video frame while the project has no visual layers
/// built yet: either incoming material cards with a live header strip, or a calm animated
/// status centerpiece so the user always sees what the agent is doing from second 0.
fn render_startup_overlay(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
) -> Option<Div> {
    if !state.stage_awaiting_visuals() {
        return None;
    }

    let dark = theme.mode == ThemeMode::Dark;
    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);
    let meter_mode = if state.held {
        crate::components::MeterMode::Paused
    } else if any_working {
        crate::components::MeterMode::Working
    } else {
        crate::components::MeterMode::Ready
    };
    let meter_color = if state.held {
        theme.needs_orange
    } else if any_working {
        theme.ok
    } else {
        theme.fg2
    };
    let (primary, detail) = startup_phase_copy(state);

    let mut cards: Vec<MaterialCard> = Vec::new();
    for saved in &state.studying.saved {
        cards.push(MaterialCard {
            title: saved.title.clone(),
            detail: saved.take.clone(),
            strip: saved.strip_path.clone(),
        });
    }
    for found in &state.studying.found {
        let card_detail = [found.maker.as_str(), found.length_label.as_str()]
            .iter()
            .filter(|w| !w.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
        cards.push(MaterialCard {
            title: found.title.clone(),
            detail: card_detail,
            strip: None,
        });
    }
    for media in &state.media {
        let card_detail = [media.kind_label.as_str(), media.duration_label.as_str()]
            .iter()
            .filter(|w| !w.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
        cards.push(MaterialCard {
            title: media.name.clone(),
            detail: card_detail,
            strip: None,
        });
    }

    if !cards.is_empty() {
        cards.truncate(MATERIAL_SHOWN);
        let reason = state
            .live_steps
            .iter()
            .rev()
            .find(|s| !s.done)
            .map(|s| s.detail.clone())
            .unwrap_or_default();

        let pad = (frame_w * 0.05).clamp(18.0, 38.0);
        let gap = 10.0;
        let columns = if frame_w < 520.0 { 2.0 } else { 3.0 };
        let card_w = ((frame_w - pad * 2.0 - gap * (columns - 1.0)) / columns).max(80.0);
        let strip_h = (card_w / 6.0 * 1.6).min(frame_h * 0.16);
        let tile_bg = if dark {
            hexa(0xffffff0b)
        } else {
            hexa(0x12161f09)
        };
        let tile_rim = if dark {
            hexa(0xffffff16)
        } else {
            hexa(0x12161f16)
        };
        let mut grid = div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_center()
            .gap(px(gap));
        for (ix, card) in cards.iter().enumerate() {
            let in_use = !reason.is_empty() && material_in_use(&card.title, &reason);
            let mut tile = div()
                .w(px(card_w))
                .p(px(10.0))
                .rounded(px(10.0))
                .bg(tile_bg)
                .border_1()
                .border_color(if in_use { theme.ok } else { tile_rim })
                .flex()
                .flex_col()
                .gap(px(6.0))
                .overflow_hidden();
            if let Some(picture) = card.strip.as_deref().and_then(crate::drawer::strip_picture) {
                tile = tile.child(
                    img(picture)
                        .w_full()
                        .h(px(strip_h))
                        .rounded(px(6.0))
                        .object_fit(ObjectFit::Cover),
                );
            }
            tile = tile.child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg0)
                    .child(card.title.clone()),
            );
            if !card.detail.is_empty() {
                tile = tile.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(fonts.display.clone())
                        .text_size(px(11.5))
                        .text_color(theme.fg1)
                        .child(card.detail.clone()),
                );
            }
            grid = grid.child(
                crate::motion::entrance(gpui::SharedString::from(format!("material-{ix}")), tile)
                    .duration(crate::motion::MotionSpec::ITEM_ENTER)
                    .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
            );
        }

        let live_bar = div()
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
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(crate::components::status_meter(meter_mode, meter_color))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(fonts.display.clone())
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg0)
                            .child(crate::motion::text_swap("stage-prep-bar-title", primary)),
                    ),
            )
            .child(render_kinetic_rail(
                state.plan_progress.as_ref(),
                any_working,
                state.held,
                state.settings.reduce_motion,
                theme,
                120.0,
            ));

        return Some(
            div()
                .size_full()
                .p(px(pad))
                .flex()
                .flex_col()
                .items_center()
                .justify_between()
                .gap(px(16.0))
                .child(live_bar)
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(grid),
                ),
        );
    }

    let rail_w = (frame_w * 0.34).clamp(160.0, 240.0);
    let mut center = div()
        .max_w(px((frame_w - 64.0).clamp(220.0, 440.0)))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(crate::components::status_meter(meter_mode, meter_color))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(17.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child(crate::motion::text_swap("stage-prep-headline", primary)),
                ),
        );

    if !detail.is_empty() {
        center = center.child(
            div()
                .w_full()
                .text_center()
                .text_size(px(13.0))
                .text_color(theme.fg1)
                .child(detail),
        );
    }

    if any_working || state.held || state.plan_progress.is_some() {
        center = center.child(div().pt(px(2.0)).child(render_kinetic_rail(
            state.plan_progress.as_ref(),
            any_working,
            state.held,
            state.settings.reduce_motion,
            theme,
            rail_w,
        )));
    }

    if let Some(plan) = state.plan_progress.as_ref().filter(|p| p.total > 0) {
        let step_no = (plan.done + 1).min(plan.total);
        center = center.child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg1)
                .child(crate::motion::text_swap(
                    "stage-prep-step-count",
                    format!("Step {step_no} of {}", plan.total),
                )),
        );
    }

    // Show up to 2 recent finished actions as a quiet live heartbeat on the canvas.
    let recent_done: Vec<&crate::state::WorkStep> = state
        .live_steps
        .iter()
        .rev()
        .filter(|s| s.done)
        .take(2)
        .collect();
    if any_working && !recent_done.is_empty() {
        let mut trail = div()
            .pt(px(6.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(5.0));
        for step in recent_done.into_iter().rev() {
            let line = if step.result.is_empty() {
                step.summary.clone()
            } else {
                format!("{}: {}", step.summary, step.result)
            };
            let mark_col = if step.failed {
                theme.needs_orange
            } else {
                theme.ok
            };
            trail = trail.child(
                crate::motion::entrance(
                    gpui::SharedString::from(format!("stage-trail-{}", line)),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().w(px(10.0)).h(px(2.0)).rounded(px(999.0)).bg(mark_col))
                        .child(div().text_size(px(12.0)).text_color(theme.fg2).child(line)),
                )
                .duration(crate::motion::MotionSpec::ITEM_ENTER)
                .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
            );
        }
        center = center.child(trail);
    }

    Some(
        div()
            .size_full()
            .p(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .child(center),
    )
}

fn render_waiting_field(
    radius: f32,
    theme: &KinoTheme,
    working: bool,
    held: bool,
    reduce_motion: bool,
    hide_top_corners: bool,
) -> Div {
    let dark = theme.mode == ThemeMode::Dark;
    let animate = working && !held && !reduce_motion;
    let (top_col, bot_col) = if dark {
        (hex(0x0f121a), hex(0x090b10))
    } else {
        (hex(0xf4f6fa), hex(0xe8ecf3))
    };
    let gate_base = if dark { hex(0xf3f5f9) } else { hex(0x1a2030) };
    let sheen_base = if dark { hex(0xdbe8ff) } else { hex(0xffffff) };

    div()
        .size_full()
        .relative()
        .rounded(px(radius))
        .bg(linear_gradient(
            155.0,
            linear_color_stop(top_col, 0.0),
            linear_color_stop(bot_col, 1.0),
        ))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let w = f32::from(bounds.size.width);
                    let h = f32::from(bounds.size.height);
                    let t = if animate {
                        crate::components::animation_clock_secs()
                    } else {
                        0.0
                    };

                    // Seamless studio light sweep gliding softly across the frame while working.
                    if animate && w > 80.0 && h > 60.0 {
                        let cycle = (t / 4.2).fract();
                        let eased = cycle * cycle * (3.0 - 2.0 * cycle);
                        let half_w = (w * 0.22).clamp(64.0, 180.0);
                        let cx = -half_w * 2.0 + (w + half_w * 4.0) * eased;
                        let peak_alpha = if dark { 0.036 } else { 0.24 };
                        let peak = sheen_base.opacity(peak_alpha);
                        let clear = sheen_base.opacity(0.0);
                        window.paint_quad(PaintQuad {
                            bounds: Bounds::new(
                                point(bounds.origin.x + px(cx - half_w), bounds.origin.y),
                                size(px(half_w), bounds.size.height),
                            ),
                            corner_radii: Corners::all(px(0.0)),
                            background: linear_gradient(
                                90.0,
                                linear_color_stop(clear, 0.0),
                                linear_color_stop(peak, 1.0),
                            ),
                            border_widths: Edges::all(px(0.0)),
                            border_color: transparent_black(),
                            border_style: BorderStyle::Solid,
                        });
                        window.paint_quad(PaintQuad {
                            bounds: Bounds::new(
                                point(bounds.origin.x + px(cx), bounds.origin.y),
                                size(px(half_w), bounds.size.height),
                            ),
                            corner_radii: Corners::all(px(0.0)),
                            background: linear_gradient(
                                90.0,
                                linear_color_stop(peak, 0.0),
                                linear_color_stop(clear, 1.0),
                            ),
                            border_widths: Edges::all(px(0.0)),
                            border_color: transparent_black(),
                            border_style: BorderStyle::Solid,
                        });
                    }

                    // Crisp cinema aperture corner brackets grounding the frame aspect ratio.
                    if w > 120.0 && h > 90.0 {
                        let inset = 18.0_f32;
                        let arm = 14.0_f32;
                        let thick = 1.25_f32;
                        let alpha = if animate {
                            0.14 + 0.08 * (0.5 + 0.5 * (t * 1.6).sin())
                        } else {
                            0.12
                        };
                        let col = gate_base.opacity(alpha);
                        let paint_bar =
                            |window: &mut gpui::Window, x: f32, y: f32, bw: f32, bh: f32| {
                                window.paint_quad(PaintQuad {
                                    bounds: Bounds::new(
                                        point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                                        size(px(bw), px(bh)),
                                    ),
                                    corner_radii: Corners::all(px(1.0)),
                                    background: col.into(),
                                    border_widths: Edges::all(px(0.0)),
                                    border_color: transparent_black(),
                                    border_style: BorderStyle::Solid,
                                });
                            };
                        if !hide_top_corners {
                            // Top-left
                            paint_bar(window, inset, inset, arm, thick);
                            paint_bar(window, inset, inset, thick, arm);
                            // Top-right
                            paint_bar(window, w - inset - arm, inset, arm, thick);
                            paint_bar(window, w - inset - thick, inset, thick, arm);
                        }
                        // Bottom-left
                        paint_bar(window, inset, h - inset - thick, arm, thick);
                        paint_bar(window, inset, h - inset - arm, thick, arm);
                        // Bottom-right
                        paint_bar(window, w - inset - arm, h - inset - thick, arm, thick);
                        paint_bar(window, w - inset - thick, h - inset - arm, thick, arm);
                    }
                },
            )
            .absolute()
            .inset_0(),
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

/// Most layer boxes the bounds view draws at once.
const MAX_BOUNDS_BOXES: usize = 12;

fn render_bounds_overlay(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
) -> Div {
    // Each layer on screen at the playhead, drawn where it sits; what the agent changed (or the
    // person picked) is lit and named, the rest is a quiet outline. Grouped children and sound
    // have no box of their own and are left out.
    let mut on_screen: Vec<(&crate::state::TimelineLayer, [f32; 4])> = state
        .layers
        .iter()
        .filter(|l| {
            !l.muted && state.playhead_secs >= l.start_secs && state.playhead_secs <= l.end_secs
        })
        .filter_map(|l| l.frame_box.map(|b| (l, b)))
        .collect();
    on_screen.sort_by_key(|(l, _)| !(l.changed || l.selected));
    on_screen.truncate(MAX_BOUNDS_BOXES);

    let mut container = div().absolute().inset_0();
    for (layer, [bx, by, bw, bh]) in on_screen {
        let lit = layer.changed || layer.selected;
        let border_col = if lit {
            theme.accent
        } else {
            theme.fg2.opacity(0.5)
        };
        let left = (bx * frame_w).clamp(-frame_w, frame_w * 2.0);
        let top = (by * frame_h).clamp(-frame_h, frame_h * 2.0);
        let boxed = div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px((bw * frame_w).max(1.0)))
            .h(px((bh * frame_h).max(1.0)))
            .border_1()
            .border_color(border_col);
        if !lit {
            container = container.child(boxed);
            continue;
        }
        container = container.child(
            boxed.child(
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
                    .font_family(fonts.display.clone())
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
    // Every note stays in the tree so it can fade in and out as the playhead passes; the first
    // six near the playhead are shown, numbered in order.
    let mut shown_count = 0usize;
    for (note_idx, note) in state.stage_notes.iter().enumerate() {
        let near = (note.time_secs - state.playhead_secs).abs() <= 1.2 && shown_count < 6;
        let pin = near.then(|| {
            shown_count += 1;
            (shown_count - 1, note.text.clone())
        });
        // The note's spot is in the picture, which may sit letterboxed inside the frame. A
        // chip on the right half ends at its spot so it stays inside the picture.
        let (pic_x, pic_y, pic_w, pic_h) =
            picture_rect(frame_w, frame_h, state.project.width, state.project.height);
        let spot_x = pic_x + note.x_norm.clamp(0.0, 1.0) * pic_w;
        let top_px = (pic_y + note.y_norm.clamp(0.04, 0.92) * pic_h).round();
        let on_right = note.x_norm > 0.55;
        let max_chip_w = (pic_w * 0.45).max(120.0);
        let (theme, ui_sans) = (*theme, fonts.ui_sans.clone());
        container = container.child(crate::motion::presence_keep(
            ("stage-pin-in", note_idx),
            pin,
            move |(idx, text), t| {
                let theme = &theme;
                div()
                    .id(("stage-pin", idx))
                    .absolute()
                    .when(on_right, |el| el.right(px((frame_w - spot_x).round())))
                    .when(!on_right, |el| el.left(px(spot_x.round())))
                    .top(px(top_px))
                    .when(t < 1.0, |el| el.opacity(t))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(999.0))
                    .shadow(optical_drop_shadows(
                        OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                        false,
                        theme,
                    ))
                    .text_color(theme.sapphire_ink)
                    .font_family(ui_sans)
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(optical_surface_backdrop(
                        OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                        999.0,
                        theme,
                    ))
                    .max_w(px(max_chip_w))
                    .child(
                        div()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(format!("{} {}", idx + 1, text)),
                    )
            },
        ));
    }
    container
}

/// While a frame note is written, the picture takes a click to pin the note to a spot, and
/// the chosen spot shows as a ring that eases in and out.
fn render_pin_spot_overlay(
    state: &AppState,
    theme: &KinoTheme,
    frame_w: f32,
    frame_h: f32,
    options: &StageOptions,
) -> impl IntoElement {
    let last_bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
    let paint_bounds = Rc::clone(&last_bounds);
    let click_cb = options.on_event.clone();
    let (project_w, project_h) = (state.project.width, state.project.height);
    let (pic_x, pic_y, pic_w, pic_h) = picture_rect(frame_w, frame_h, project_w, project_h);
    let ring_at = state.pointed_spot.map(|(x, y)| {
        (
            (pic_x + x.clamp(0.0, 1.0) * pic_w).round(),
            (pic_y + y.clamp(0.0, 1.0) * pic_h).round(),
        )
    });
    let ring_color = theme.sapphire_ink;
    let catcher = div()
        .id("stage-pin-catcher")
        .absolute()
        .inset_0()
        .cursor_crosshair()
        .aria_label(if state.pointed_spot.is_some() {
            "Pinned spot. Click again to clear, or click elsewhere to move.".to_string()
        } else {
            "Click the frame to pin this note".to_string()
        })
        .on_mouse_down(MouseButton::Left, move |event, _window, cx| {
            let Some(bounds) = last_bounds.get() else {
                return;
            };
            let (fw, fh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let (px0, py0, pw, ph) = picture_rect(fw, fh, project_w, project_h);
            let x = (f32::from(event.position.x - bounds.origin.x) - px0) / pw.max(1.0);
            let y = (f32::from(event.position.y - bounds.origin.y) - py0) / ph.max(1.0);
            // A click on the bars beside the picture pins nothing.
            if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
                return;
            }
            if let Some(cb) = &click_cb {
                cb(StageEvent::PinSpot(x, y));
            }
            cx.stop_propagation();
        })
        .child(
            canvas(
                move |bounds, _window, _cx| paint_bounds.set(Some(bounds)),
                |_, (), _, _| {},
            )
            .size_full(),
        );
    catcher.child(crate::motion::presence_keep(
        "stage-pin-spot",
        ring_at,
        move |(left, top), t| {
            let d = 18.0;
            div()
                .absolute()
                .left(px(left - d / 2.0))
                .top(px(top - d / 2.0))
                .size(px(d))
                .rounded(px(999.0))
                .border_2()
                .border_color(ring_color)
                .bg(ring_color.opacity(0.25))
                .when(t < 1.0, |el| el.opacity(t))
        },
    ))
}

fn render_stage_render_dock(
    label: &str,
    pct: u8,
    open_when_done: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let cancel_cb = on_event.cloned();
    let open_cb = on_event.cloned();
    let toggle_cb = on_event.cloned();
    let pct_clamped = pct.min(100);
    liquid_glass_sheet(theme, 16.0)
        .absolute()
        .right(px(14.0))
        .top(px(14.0))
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
                .child(crate::components::control_wash(999.0, false, theme))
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
                        .flex()
                        .flex_row()
                        .font_family(fonts.display.clone())
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .whitespace_nowrap()
                        .child(format!("{label}, "))
                        // The percent ticks: its box fits "100%", so the dock keeps its width.
                        .child(
                            div()
                                .w(px(time_room("100", 11.5) + 11.5 * 0.9))
                                .child(format!("{pct_clamped}%")),
                        ),
                )
                .child(
                    div()
                        .w(px(120.0))
                        .h(px(4.0))
                        .rounded(px(999.0))
                        .bg(theme.bg2)
                        .overflow_hidden()
                        .child({
                            // The fill glides between progress steps instead of jumping.
                            let accent = theme.accent;
                            crate::motion::tween(
                                "stage-render-dock-fill",
                                pct_clamped as f32 / 100.0,
                                move |done| {
                                    div()
                                        .h_full()
                                        .rounded(px(999.0))
                                        .w(px(120.0 * done))
                                        .bg(accent)
                                },
                            )
                            .duration(crate::motion::MotionSpec::STATE_TONE)
                        }),
                ),
        )
        .child(
            compact_button(
                "stage-render-dock-open-when-done",
                "Open when done",
                open_when_done,
                theme,
            )
            .role(gpui::Role::Switch)
            .aria_label("Open when done")
            .aria_toggled(if open_when_done {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .on_click(move |_ev, _window, _cx| {
                if let Some(h) = &toggle_cb {
                    h(StageEvent::ToggleOpenWhenDone);
                }
            }),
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

/// The card a finished render leaves at the top right: the file's name, its length and size as
/// chips, Open, Show in Finder and a close mark.
fn render_stage_render_done(
    card: &RenderDoneCard,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> gpui::Stateful<Div> {
    let open_cb = on_event.cloned();
    let reveal_cb = on_event.cloned();
    let dismiss_cb = on_event.cloned();
    let fact = |words: &str| {
        div()
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(999.0))
            .bg(theme.bg2)
            .text_size(px(11.0))
            .text_color(theme.fg1)
            .whitespace_nowrap()
            .child(words.to_string())
    };
    let mut facts = div().flex().flex_row().gap(px(6.0));
    for words in [&card.length_label, &card.size_label] {
        if !words.is_empty() {
            facts = facts.child(fact(words));
        }
    }
    let spoken = [card.file_name(), &card.length_label, &card.size_label]
        .iter()
        .filter(|w| !w.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    liquid_glass_sheet(theme, 16.0)
        .id("stage-render-done")
        .role(gpui::Role::Status)
        .aria_label(format!("Render done: {spoken}"))
        .absolute()
        .right(px(14.0))
        .top(px(14.0))
        .px(px(12.0))
        .py(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .max_w(px(220.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .font_family(fonts.display.clone())
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child(card.file_name().to_string()),
                )
                .child(facts),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(
                    compact_button("stage-render-done-open", "Open", true, theme)
                        .aria_label(format!("Open {}", card.file_name()))
                        .on_click(move |_ev, _window, _cx| {
                            if let Some(h) = &open_cb {
                                h(StageEvent::OpenDoneRender);
                            }
                        }),
                )
                .child(
                    compact_button("stage-render-done-reveal", "Show in Finder", false, theme)
                        .on_click(move |_ev, _window, _cx| {
                            if let Some(h) = &reveal_cb {
                                h(StageEvent::RevealDoneRender);
                            }
                        }),
                )
                .child(
                    compact_button("stage-render-done-dismiss", "Close", false, theme).on_click(
                        move |_ev, _window, _cx| {
                            if let Some(h) = &dismiss_cb {
                                h(StageEvent::DismissRenderDone);
                            }
                        },
                    ),
                ),
        )
}

/// Scrub rail that stretches across the free middle of the transport bar: a thin groove, a
/// light progress fill, sea-glass diamonds on locked beats and a small round handle.
fn render_stage_scrub_bar(
    state: &AppState,
    theme: &KinoTheme,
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
    // Marks are in scene time: only the shown scene's marks (or ones with no scene) are ticked.
    let shown_scene = state
        .scenes
        .get(state.active_scene_index)
        .map(|s| s.id.as_str());
    let reaction_marks: Vec<(f32, bool)> = state
        .reactions
        .iter()
        .filter(|m| m.scene_id.is_empty() || Some(m.scene_id.as_str()) == shown_scene)
        .rev()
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
        .flex_1()
        .min_w(px(36.0))
        .h(px(26.0))
        .relative()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |event, _window, _cx| {
            if let Some(cb) = &down_cb {
                let f = scrub_fraction(down_bounds.get(), event.position.x, 1.0);
                cb(StageEvent::SeekFraction(f));
            }
        })
        .on_mouse_move(move |event, _window, _cx| {
            if event.dragging()
                && let Some(cb) = &move_cb
            {
                let f = scrub_fraction(move_bounds.get(), event.position.x, 1.0);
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
                    let groove_h = 4.0_f32;
                    let groove_y = (h - groove_h) * 0.5;
                    let quad =
                        |x: f32, y: f32, qw: f32, qh: f32, r: f32, color: gpui::Hsla| PaintQuad {
                            bounds: Bounds::new(
                                point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                                size(px(qw), px(qh)),
                            ),
                            corner_radii: Corners::all(px(r)),
                            background: color.into(),
                            border_widths: Edges::all(px(0.0)),
                            border_color: transparent_black(),
                            border_style: BorderStyle::Solid,
                        };

                    // 1. Groove
                    window.paint_quad(quad(
                        0.0,
                        groove_y,
                        w,
                        groove_h,
                        groove_h * 0.5,
                        theme_copy.fg0.opacity(0.14),
                    ));

                    // 2. Played part (nothing painted at 0%)
                    if frac > 0.001 {
                        let fill_w = (w * frac).clamp(groove_h, w);
                        window.paint_quad(quad(
                            0.0,
                            groove_y,
                            fill_w,
                            groove_h,
                            groove_h * 0.5,
                            theme_copy.fg0.opacity(0.9),
                        ));
                    }

                    // 3. Reaction ticks
                    for &(m_frac, is_good) in &reaction_marks {
                        let mx = (m_frac * (w - 3.0)).clamp(0.0, w - 3.0);
                        let col = if is_good {
                            theme_copy.ok.opacity(0.9)
                        } else {
                            theme_copy.err.opacity(0.9)
                        };
                        window.paint_quad(quad(mx, groove_y - 3.0, 3.0, groove_h + 6.0, 1.5, col));
                    }

                    // 4. Sea-glass diamonds on locked beats
                    let mid_y = bounds.origin.y + px(h * 0.5);
                    for &b_frac in &locked_fracs {
                        let cx_px = bounds.origin.x + px((b_frac * w).clamp(4.0, w - 4.0));
                        let r = px(4.0);
                        let mut pb = PathBuilder::fill();
                        pb.move_to(point(cx_px, mid_y - r));
                        pb.line_to(point(cx_px + r, mid_y));
                        pb.line_to(point(cx_px, mid_y + r));
                        pb.line_to(point(cx_px - r, mid_y));
                        pb.close();
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, hex(0x58e4b5));
                        }
                    }

                    // 5. Handle
                    let handle_d = 12.0_f32.min(h);
                    let handle_x = ((w - handle_d) * frac).clamp(0.0, (w - handle_d).max(0.0));
                    let handle_bounds = Bounds::new(
                        point(
                            bounds.origin.x + px(handle_x),
                            bounds.origin.y + px((h - handle_d) * 0.5),
                        ),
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

/// Renders the stage transport bar at `width` with no overlay toggles.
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

/// Renders the glass transport bar that floats inside the stage panel: play jewel and
/// timecode on the left, the scrub rail across the middle, then `Undo` (when there is
/// something to undo), `Lock <time>` and `Redo beat` on the right.
/// Frame stepping stays on the Left and Right arrow keys.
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
    let bar_h = if compact { 44.0 } else { 52.0 };
    let play_size = if compact { 32.0 } else { 38.0 };
    let pill_h = if compact { 30.0 } else { 34.0 };
    let tight = width < 520.0;
    let very_tight = width < 405.0;

    let current_tc = format_timecode(state.playhead_secs, state.project.fps);
    let total_tc = format_timecode(state.project.duration_secs, state.project.fps);
    let beat_time_short = format_short_time(state.playhead_secs);
    let beat_locked = state.is_beat_locked_near(state.playhead_secs);

    let matte = crate::theme::matte_look();
    let ink = if matte { theme.fg0 } else { hex(0xffffff) };
    let ink_quiet = if matte { theme.fg1 } else { hex(0x8c9bb4) };
    let play_cb = on_event.cloned();
    let play_mat = OpticalMaterial::SoftCapLens { sapphire: true };
    let play_btn = div()
        .id("stage-play")
        .w(px(play_size))
        .h(px(play_size))
        .flex_shrink_0()
        .rounded(px(999.0))
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .on_click(move |_ev, window, cx| {
            if let Some(cb) = &play_cb {
                cb(StageEvent::TogglePlay);
            } else {
                window.dispatch_action(Box::new(TogglePlay), cx);
            }
        });
    // Matte look: no disc. The mark itself is the button, and it folds between play and pause.
    let play_btn = if matte {
        play_btn
            .child(crate::components::control_wash(999.0, false, theme))
            .child(crate::components::play_morph_mark(
                "stage-play-mark",
                ink,
                state.playing,
                16.0,
            ))
    } else {
        play_btn
            .shadow(optical_drop_shadows(play_mat, false, theme))
            .child(optical_surface_backdrop(play_mat, 999.0, theme))
            .child(crate::components::control_wash(999.0, true, theme))
            .child(crate::components::play_morph_mark(
                "stage-play-mark",
                theme.sapphire_ink,
                state.playing,
                14.0,
            ))
    };

    // The current time has a fixed width so the scrub rail does not shift while playing.
    let tc_size = if compact { 13.5 } else { 15.0 };
    // The room fits the project's length (the longest the clock reads), so it never changes.
    let tc_room = time_room(&total_tc, tc_size);
    let mut timecode = div()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_end()
        .gap(px(6.0))
        .font_family(fonts.display.clone())
        .whitespace_nowrap()
        .child(
            div()
                .w(px(tc_room))
                .text_size(px(tc_size))
                .font_weight(FontWeight::BOLD)
                .text_color(ink)
                .child(current_tc),
        );
    if !very_tight {
        timecode = timecode.child(
            div()
                .pb(px(1.0))
                .text_size(px(tc_size - 2.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink_quiet)
                .child(format!("/ {total_tc}")),
        );
    }

    let lock_cb = on_event.cloned();
    let lock_label = if beat_locked { "Locked" } else { "Lock" };
    // The time ticks while playing: it sits in a box as wide as the longest time, so the pill
    // keeps its width.
    let lock_time_room = time_room(&format_short_time(state.project.duration_secs), 12.5);
    let lock_mat = OpticalMaterial::AuroFlow(CrystalTone::SeaGlass);
    let (lock_ink_off, lock_ink_on) = if matte {
        (theme.fg_mid, theme.ok)
    } else {
        (hex(0xf4fffb), hex(0xf4fffb))
    };
    let lock_ink = if beat_locked {
        lock_ink_on
    } else {
        lock_ink_off
    };
    let redo_ink = if matte { theme.fg_mid } else { hex(0xfff8ef) };
    let lock_btn = div()
        .id("stage-lock-beat")
        .h(px(pill_h))
        .px(px(if tight { 10.0 } else { 13.0 }))
        .flex_shrink_0()
        .rounded(px(999.0))
        .relative()
        .text_color(lock_ink)
        .font_family(fonts.display.clone())
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .on_click(move |_ev, _window, _cx| {
            if let Some(cb) = &lock_cb {
                cb(StageEvent::ToggleLockBeat);
            }
        })
        .child(optical_surface_backdrop(lock_mat, 999.0, theme))
        .child(crate::components::control_wash(999.0, true, theme))
        .child(crate::components::lock_clamp_mark_glide(
            "lock-mark",
            lock_ink_off,
            lock_ink_on,
            beat_locked,
        ))
        .child(crate::motion::tween_on("lock-ink", beat_locked, move |t| {
            let words = div()
                .flex()
                .flex_row()
                .gap(px(4.0))
                .child(crate::motion::text_swap("lock-label", lock_label))
                .when(!tight, |d| {
                    d.child(div().w(px(lock_time_room)).child(beat_time_short))
                });
            if t > 0.001 && t < 0.999 {
                words.text_color(crate::motion::mix(lock_ink_off, lock_ink_on, t))
            } else {
                words
            }
        }));

    let redo_cb = on_event.cloned();
    let redo_label = if tight { "Redo" } else { "Redo beat" };
    let redo_mat = OpticalMaterial::AuroFlow(CrystalTone::Amber);
    let redo_btn = div()
        .id("stage-redo-beat")
        .h(px(pill_h))
        .px(px(if tight { 10.0 } else { 13.0 }))
        .flex_shrink_0()
        .rounded(px(999.0))
        .relative()
        .text_color(redo_ink)
        .font_family(fonts.display.clone())
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .on_click(move |_ev, _window, _cx| {
            if let Some(cb) = &redo_cb {
                cb(StageEvent::ToggleRedoPopover);
            }
        })
        .child(optical_surface_backdrop(redo_mat, 999.0, theme))
        .child(crate::components::control_wash(999.0, true, theme))
        .child(redo_prism_mark(redo_ink))
        .child(redo_label);

    // While an undo confirmation is open, its question takes the scrub rail's place.
    let middle: AnyElement = if let Some(prompt) = &state.voice.inline_confirm_prompt {
        div()
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if matte { theme.fg0 } else { hex(0xe5ecf6) })
            .child(prompt.clone())
            .into_any_element()
    } else {
        render_stage_scrub_bar(state, theme, on_event).into_any_element()
    };

    let bar_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: true,
    };
    let bar = div()
        .w(px(width))
        .h(px(bar_h))
        .rounded(px(999.0))
        .relative()
        .when(!matte, |d| {
            d.shadow(optical_drop_shadows(bar_mat, false, theme))
                .pl(px((bar_h - play_size) * 0.5))
                .pr(px((bar_h - pill_h) * 0.5))
                .child(optical_surface_backdrop(bar_mat, 999.0, theme))
        })
        .flex()
        .flex_row()
        .items_center()
        .gap(px(if tight { 8.0 } else { 12.0 }))
        .child(play_btn)
        .child(timecode)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .px(px(if tight { 2.0 } else { 6.0 }))
                .flex()
                .flex_row()
                .items_center()
                // The undo question and the scrub rail fade in when they trade places.
                .child(crate::motion::key_fade(
                    "stage-middle",
                    state.voice.inline_confirm_prompt.is_some(),
                    move |old, _, t| {
                        if old.is_some() {
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .opacity(t)
                                .child(middle)
                                .into_any_element()
                        } else {
                            middle
                        }
                    },
                )),
        );

    // The render dock on the picture owns Cancel while a render runs.
    let quiet_undo = state.voice.can_undo && state.voice.inline_confirm_prompt.is_none();
    let trailing = if state.voice.active_render.is_some()
        || (tight && state.voice.inline_confirm_prompt.is_none())
    {
        None
    } else if quiet_undo {
        // Undo wears the same pill as Locked and Redo beat, so the three read as one group.
        let undo_cb = on_event.cloned();
        Some(
            div()
                .id("voice-undo")
                .h(px(pill_h))
                .px(px(13.0))
                .flex_shrink_0()
                .rounded(px(999.0))
                .relative()
                .text_color(redo_ink)
                .font_family(fonts.display.clone())
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .on_click(move |_ev, window, cx| {
                    if let Some(handler) = &undo_cb {
                        handler(StageEvent::Undo);
                    } else {
                        window.dispatch_action(Box::new(UndoTurn), cx);
                    }
                })
                .when(!matte, |d| {
                    d.child(optical_surface_backdrop(bar_mat, 999.0, theme))
                })
                .child(crate::components::control_wash(999.0, true, theme))
                .child(crate::components::undo_prism_mark(redo_ink))
                .child("Undo")
                .into_any_element(),
        )
    } else {
        build_voice_trailing(state, theme, on_event)
    };
    let kind = trailing.as_ref().map(|_| trailing_kind(state));
    let ghost_theme = *theme;
    // New buttons fade in; buttons that go away fade out as a quiet copy.
    // Their room grows and shrinks with the fade, so Lock and Redo glide instead of jumping.
    let trailing_fade = crate::motion::key_fade("voice-trailing", kind, move |old, _, t| {
        match (trailing, old.flatten()) {
            (Some(trailing), before) => {
                let room = if before.is_none() { t } else { 1.0 };
                crate::motion::ease_size(
                    "voice-trailing-room",
                    crate::motion::SizeAxis::Width,
                    room,
                    div().flex_shrink_0().pr(px(8.0)).opacity(t).child(trailing),
                )
                .into_any_element()
            }
            (None, Some(old)) if t < 1.0 => crate::motion::ease_size(
                "voice-trailing-room",
                crate::motion::SizeAxis::Width,
                1.0 - t,
                div()
                    .flex_shrink_0()
                    .pr(px(8.0))
                    .opacity(1.0 - t)
                    .child(trailing_ghost(old, &ghost_theme)),
            )
            .into_any_element(),
            // Out of the flow, so the bar's gap does not count it.
            _ => div().absolute().into_any_element(),
        }
    });

    // Undo, Locked and Redo beat sit together at the right end with one even gap.
    bar.child(
        div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            // The gap after the trailing buttons lives inside their eased room.
            .child(trailing_fade)
            .child(lock_btn.mr(px(8.0)))
            .child(redo_btn),
    )
}

/// The width a clock reading like `longest` takes at `size`, for a box that must not change width
/// while the digits tick: digits count 0.68 em and the colon or dot 0.34 em.
fn time_room(longest: &str, size: f32) -> f32 {
    longest
        .chars()
        .map(|c| if c.is_ascii_digit() { 0.68 } else { 0.34 })
        .sum::<f32>()
        * size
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
    let reasons = ["Off beat", "Too slow", "Wrong feel", "New take"];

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
            "Write a note...",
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

    let anchor_bottom = transport_row_h + 10.0 + (1.0 - t) * 6.0;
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

/// Which right-edge buttons the transport shows (see `build_voice_trailing`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum TrailingKind {
    CancelRender,
    ConfirmUndo,
    Undo,
}

fn trailing_kind(state: &AppState) -> TrailingKind {
    if state.voice.active_render.is_some() {
        TrailingKind::CancelRender
    } else if state.voice.inline_confirm_prompt.is_some() {
        TrailingKind::ConfirmUndo
    } else {
        TrailingKind::Undo
    }
}

/// A copy of right-edge buttons that are going away, drawn while they fade out (no clicks).
fn trailing_ghost(kind: TrailingKind, theme: &KinoTheme) -> AnyElement {
    let h = Geometry::BTN_COMPACT_H;
    match kind {
        TrailingKind::CancelRender => {
            compact_button("voice-ghost", "Cancel", false, theme).into_any_element()
        }
        TrailingKind::ConfirmUndo => div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(Geometry::GAP))
            .child(crystal_button(
                "voice-ghost",
                "Undo",
                CrystalTone::Amber,
                h,
                theme,
            ))
            .child(compact_button("voice-ghost-cancel", "Cancel", false, theme))
            .into_any_element(),
        TrailingKind::Undo => {
            compact_button("voice-ghost", "Undo", false, theme).into_any_element()
        }
    }
}

/// Builds the inline right-edge button(s) inside `voice_banner` (`Cancel` during render,
/// `Undo` / `Cancel` during inline confirm, or quiet `Undo`). Resume lives in the top bar
/// so pausing never duplicates the button or hides Undo.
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
        let undo_btn =
            compact_button("voice-undo", "Undo", false, theme).on_click(move |_ev, window, cx| {
                if let Some(handler) = &cb {
                    handler(StageEvent::Undo);
                } else {
                    window.dispatch_action(Box::new(UndoTurn), cx);
                }
            });
        return Some(undo_btn.into_any_element());
    }

    None
}

#[cfg(test)]
mod tests {
    use super::material_in_use;

    #[test]
    fn material_in_use_matches_the_name_without_its_ending() {
        assert!(material_in_use(
            "scorned.mp3",
            "beats of Scorned for the cuts"
        ));
        assert!(!material_in_use("city-rain.mp4", "beats of scorned"));
        // Too short a name never rings.
        assert!(!material_in_use("a.mp4", "a cut"));
    }
}
