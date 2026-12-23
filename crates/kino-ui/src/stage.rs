//! Morphing Stage ("Your video") dispatcher and Live Stage renderer.
//!
//! Dispatches across all five automatic stage states (`NewVideo`, `Live`, `Decision`,
//! `Reference`, `Storyboard`). The `Live` state is one dark rounded panel that the video
//! fills, with a glass transport bar floating inside its bottom edge.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, Div, FontWeight, MouseButton, ObjectFit, Pixels, RenderImage, canvas, div,
    img, prelude::*, px,
};

use crate::components::{
    CrystalTone, OpticalMaterial, compact_button, crystal_button, liquid_glass_sheet,
    optical_drop_shadows, optical_surface_backdrop, voice_banner,
};
use crate::decision::render_decision_with_focus;
use crate::new_video::render_new_video_with_motion;
use crate::reach::Reach;
use crate::reference::render_reference;
use crate::state::{AppState, NewVideoPopover, StageMode, TogglePlay, UndoTurn, format_moment};
use crate::storyboard::render_storyboard_with_draft;
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Height kept under the video for the transport row.
pub const TRANSPORT_BELOW_H: f32 = 64.0;
/// Room the agent's caption leaves at the right of its line for Pause, Stop and Export.
const CAPTION_LEAVES: f32 = 340.0;
/// Room above the video for the window buttons, and what stands on their line.
pub const FILM_TOP: f32 = 62.0;

/// The video's corners in its place are this round; a grown one has none.
pub const FILM_CORNER: f32 = 6.0;

/// Room at the left and right of the video, of the transport row and of the timeline, so their
/// edges stand on one line. The window buttons' pill starts there too.
pub const FILM_SIDE: f32 = 16.0;

/// Interactive events emitted by controls inside the Morphing Stage.
#[derive(Clone, Debug, PartialEq)]
pub enum StageEvent {
    TogglePlay,
    /// Show the film over the whole window.
    FullScreen,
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
    AddFrameNote,
    MarkGoodFrame,
    MarkBadFrame,
    ToggleLockBeat,
    ToggleRedoPopover,
    RedoWithReason(String),
    RedoSayWhy,
    ReturnToYourVideo,
    SubmitNewVideo,
    /// Put this tool (by id) into Home's prompt box, or take it out.
    ToggleHomeTool(String),
    /// Open Home's tools page, or close it when it is open.
    OpenHomeTools,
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
    /// Unified Swarm team editor events inside the Home agent popover.
    Swarm(crate::swarm_sheet::SwarmEvent),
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
    /// Play the whole film once from its first frame.
    PlayFromStart,
    /// Back to the editor from a film that is grown over the window.
    LeaveFilm,
    /// The saved film: show the finished file in Finder.
    RevealDoneRender,
    /// Open the panel that makes share links.
    OpenShare,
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
    /// How far the film has grown from its place over the whole window (0 to 1).
    pub grow: f32,
    /// 1 = the film is the saved one: it stands whole, with its words under it.
    pub saved: f32,
    /// How much of the transport row is gone (0 to 1): the film grew, or is being saved.
    pub row_gone: f32,
    /// The layout draws the transport row itself (`transport_row`): it is wider than the stage.
    pub row_apart: bool,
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
    /// Told where the picture's top left corner sits inside the stage.
    pub frame_place: Rc<Cell<(f32, f32)>>,
    /// The picture is still flying in from its poster (`shell_pages`): its place stays empty.
    pub picture_away: bool,
    /// The picture shown before this one and how much of it is left, while it dissolves.
    pub leaving: Option<(Arc<RenderImage>, f32)>,
    /// The word that plays over the stage while something new begins (`stage_word.rs`).
    pub word: Option<(crate::lettering::Word, crate::lettering::Ink)>,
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
        _ if state.stage_shows_video() => render_live_stage(
            state,
            theme,
            fonts,
            stage_w,
            stage_h,
            window_w,
            video_image,
            &options,
        ),
        StageMode::Live | StageMode::Decision(_) => {
            let pad = mode_panel_pad(&options);
            mode_panel(stage_w, stage_h, pad)
                .child(render_decision_with_focus(
                    state,
                    theme,
                    fonts,
                    stage_w - 2.0 * pad - 2.0,
                    stage_h - pad - MODE_PANEL_TOP - 2.0,
                    video_image,
                    options.decision_note_focused,
                    options.on_event.as_ref(),
                ))
                .into_any_element()
        }
        StageMode::Reference => {
            let pad = mode_panel_pad(&options);
            let inner_w = stage_w - 2.0 * pad - 2.0;
            let inner_h = stage_h - pad - MODE_PANEL_TOP - 2.0;
            let voice_h = if options.compact_under_stage {
                Geometry::VOICE_MIN_H_COMPACT
            } else {
                Geometry::VOICE_MIN_H
            };
            let ref_h = (inner_h - voice_h).max(180.0);
            let trailing = build_voice_trailing(state, theme, options.on_event.as_ref());

            mode_panel(stage_w, stage_h, pad)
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
            let inner_h = stage_h - pad - MODE_PANEL_TOP - 2.0;
            let voice_h = if options.compact_under_stage {
                Geometry::VOICE_MIN_H_COMPACT
            } else {
                Geometry::VOICE_MIN_H
            };
            let board_h = (inner_h - voice_h).max(180.0);
            let trailing = build_voice_trailing(state, theme, options.on_event.as_ref());

            mode_panel(stage_w, stage_h, pad)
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

const MODE_PANEL_TOP: f32 = 56.0;

fn mode_panel_pad(options: &StageOptions) -> f32 {
    if options.compact_under_stage {
        10.0
    } else {
        16.0
    }
}

/// Room for the decision, reference and storyboard views, at the live stage's size, so the page
/// keeps its shape when the stage changes. The light behind the window shows through it. The
/// views start under the window buttons and the row of the panel's title.
fn mode_panel(stage_w: f32, stage_h: f32, pad: f32) -> Div {
    div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex_shrink_0()
        .p(px(pad))
        .pt(px(MODE_PANEL_TOP))
}

/// Where the film sits in the stage: left, top, width and height. In its place it stands whole
/// between the window buttons and the transport row; grown it covers the window when that cuts
/// little, and else sits in the middle. A saved film stands whole over its words and buttons.
pub(crate) fn film_place(
    (stage_w, stage_h): (f32, f32),
    grow: f32,
    saved: f32,
    (project_w, project_h): (u32, u32),
) -> (f32, f32, f32, f32) {
    /// Past this the film would lose too much at its sides, or at its top and bottom.
    const MOST_CUT: f32 = 1.25;
    let aspect = project_w.max(1) as f32 / project_h.max(1) as f32;
    let fit = |w: f32, h: f32| {
        let w = w.max(160.0).min(h.max(90.0) * aspect);
        (w, w / aspect)
    };
    let rest = {
        let room = stage_h - TRANSPORT_BELOW_H - FILM_TOP;
        let (w, h) = fit(stage_w - 2.0 * FILM_SIDE, room);
        // The frame is asked for in whole pixels.
        let (w, h) = (w.floor(), h.floor());
        let y = FILM_TOP + ((room - h) * 0.5).max(0.0);
        [((stage_w - w) * 0.5).round(), y.round(), w, h]
    };
    if grow <= 0.0 {
        let [x, y, w, h] = rest;
        return (x, y, w, h);
    }
    let grown = {
        let (w, h) = fit(stage_w, stage_h);
        let cover = (stage_w / w).max(stage_h / h);
        let scale = if cover <= MOST_CUT { cover } else { 1.0 };
        let (w, h) = (w * scale, h * scale);
        [(stage_w - w) * 0.5, (stage_h - h) * 0.5, w, h]
    };
    let done = {
        let foot = crate::stage_film::saved_foot(stage_w);
        let (w, h) = fit(stage_w - 2.0 * FILM_SIDE, stage_h - FILM_TOP - foot);
        [(stage_w - w) * 0.5, FILM_TOP, w, h]
    };
    let grown: [f32; 4] = std::array::from_fn(|i| grown[i] + (done[i] - grown[i]) * saved);
    let [x, y, w, h] = std::array::from_fn(|i| rest[i] + (grown[i] - rest[i]) * grow);
    (x, y, w, h)
}

/// Renders the `Live` stage: the film from the top edge, and under it the transport row.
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
    let (frame_x, frame_y, frame_w, frame_h) = film_place(
        (stage_w, stage_h),
        options.grow,
        options.saved,
        (state.project.width, state.project.height),
    );
    options.frame_place.set((frame_x, frame_y));

    // Controls over footage stay dark with light ink in both app themes.
    let dark_theme = KinoTheme::for_mode(ThemeMode::Dark, theme.reduce_transparency);
    let dismiss_redo_cb = options.on_event.clone();

    // A video with nothing built yet has nothing to play: no row until the agent's first edit,
    // when it eases in.
    let playable = !state.video_empty();
    let desk_h = if playable {
        (stage_h - TRANSPORT_BELOW_H).max(120.0)
    } else {
        stage_h
    };
    let prep = crate::desk_view::render_desk(state, theme, fonts, stage_w, desk_h);
    let show_prep = prep.is_some();

    let stage_word = options.word;
    let word_on_dark = theme.mode.is_dark() || !show_prep;

    let mut panel = div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex_shrink_0()
        .relative()
        // A growing film is wider than its column on the way to cover the window.
        .when(options.grow <= 0.0, |el| el.overflow_hidden())
        .child(
            div()
                .absolute()
                .left(px(frame_x))
                .top(px(frame_y))
                .when(show_prep, |d| d.opacity(0.0))
                .child(render_video_canvas(
                    state,
                    &dark_theme,
                    fonts,
                    frame_w,
                    frame_h,
                    video_image,
                    options,
                )),
        )
        // Until the first visual layer the desk fills the stage; the first real frame
        // cross-fades in once any visual layer exists.
        .child(crate::motion::presence(
            "stage-material",
            show_prep,
            move |t| {
                let desk = prep.unwrap_or_else(div);
                // What stands on the desk steps back while a word plays over it.
                crate::motion::tween_on("stage-word-dims", stage_word.is_some(), move |word| {
                    let left = t * (1.0 - 0.94 * word);
                    desk.absolute()
                        .top_0()
                        .left_0()
                        .w(px(stage_w))
                        .h(px(desk_h))
                        .overflow_hidden()
                        .when(left < 1.0, |el| el.opacity(left))
                })
                .durations(crate::stage_word::WORD_IN, crate::stage_word::WORD_OUT)
            },
        ))
        .child(
            crate::motion::presence_keep("stage-word-moment", stage_word, move |(word, ink), t| {
                // Over the film it stays inside the film, shade and all.
                let (x, y, w, h) = if show_prep {
                    (0.0, 0.0, stage_w, desk_h)
                } else {
                    (frame_x, frame_y, frame_w, frame_h)
                };
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .overflow_hidden()
                    .child(crate::stage_word::render_stage_word(
                        word,
                        ink,
                        (w, h),
                        word_on_dark,
                        t,
                    ))
            })
            .durations(crate::stage_word::WORD_IN, crate::stage_word::WORD_OUT),
        );

    // Kept in the tree while hidden so the caption can ease in and out. The desk already shows
    // what the agent is doing, so the caption stays out of its way.
    let desk_showing = state.stage_awaiting_visuals() && !state.desk.is_empty();
    let caption = (options.show_voice_caption && !desk_showing && !state.voice.headline.is_empty())
        .then(|| VoiceCaption {
            headline: state.voice.headline.clone().into(),
            working: state.voice.working,
            held: state.held,
        });
    if caption.is_some() {
        crate::ui_rules::claim_control(
            crate::ui_rules::ControlRole::AgentActivityStatus,
            "stage-voice-caption",
        );
    }
    // On the window buttons' line, between the title and what stands at the right.
    let caption_left = Geometry::MAC_LEFT_PAD + crate::topbar::title_w(options.window_w) + 12.0;
    let caption_top = crate::cinema::TRAFFIC_PILL.1 + 6.0;
    let caption_w = options.window_w - caption_left - CAPTION_LEAVES;
    let caption = caption.filter(|_| caption_w >= 120.0);
    panel = panel.child(crate::motion::presence_keep(
        "voice-caption",
        caption,
        move |caption, t| {
            render_voice_caption(
                caption,
                &dark_theme,
                caption_w,
                caption_left,
                caption_top,
                t,
            )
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

    if !options.row_apart {
        panel = panel.children(transport_row(state, theme, stage_w, options));
    }
    panel.into_any_element()
}

/// The transport row at the foot of a box `room_w` wide, with the reasons to redo a shot over it.
/// It uses the options `row_gone`, `redo_popover_t` and `on_event`.
pub fn transport_row(
    state: &AppState,
    theme: &KinoTheme,
    room_w: f32,
    options: &StageOptions,
) -> Option<impl IntoElement + use<>> {
    let row_shown = 1.0 - options.row_gone.clamp(0.0, 1.0);
    if row_shown <= 0.004 {
        return None;
    }
    let redo_t = if options.redo_popover_t > 0.0 {
        options.redo_popover_t
    } else if state.redo_popover_open {
        1.0
    } else {
        0.0
    };
    let row_w = (room_w - 2.0 * FILM_SIDE).max(200.0);
    let mut row = div()
        .absolute()
        .left(px(FILM_SIDE))
        .bottom(px((TRANSPORT_BELOW_H - TRANSPORT_ROW_H) * 0.5))
        .w(px(row_w))
        .h(px(TRANSPORT_ROW_H))
        .child(render_transport_row(
            state,
            theme,
            row_w,
            options.on_event.as_ref(),
        ));
    if state.redo_popover_open || options.redo_popover_t > 0.02 {
        row = row.child(render_redo_popover(
            state,
            theme,
            TRANSPORT_ROW_H,
            redo_t,
            options.on_event.as_ref(),
        ));
    }
    Some(crate::motion::presence(
        "stage-transport",
        !state.video_empty(),
        move |t| row.when(t * row_shown < 1.0, |el| el.opacity(t * row_shown)),
    ))
}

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
    most_w: f32,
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
            .max_w(px(most_w.min(520.0)))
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
                    .child(crate::motion::text_swap("voice-words", headline).spoken()),
            );
    }
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .opacity(t)
        .max_w(px(most_w.min(520.0)))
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
            move || crate::components::status_meter(mode, hex(crate::cinema::SILVER)),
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
                .child(crate::motion::text_swap("voice-words", headline).spoken()),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_video_canvas(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
    video_image: Option<Arc<RenderImage>>,
    options: &StageOptions,
) -> Div {
    options.frame_size.set((frame_w, frame_h));
    let awaiting_visuals = state.stage_awaiting_visuals();
    // There is no frame, box or fill: the whole picture shows, its shadow lies on the light behind
    // the window (`shell_light.rs`), and the first one fades in. While the video has no visual layers built yet, the desk shows
    // what the agent opens.
    let video_image = video_image.filter(|_| !awaiting_visuals);
    let covering = options.grow.clamp(0.0, 1.0) * (1.0 - options.saved.clamp(0.0, 1.0));
    let corner = px(FILM_CORNER * (1.0 - covering));
    // The box has the video's shape to the pixel, so the picture fills it without a gap; a
    // picture of another shape is still shown whole.
    let fit_of = |image: &Arc<RenderImage>| {
        let size = image.size(0);
        let shape = size.width.0 as f32 / size.height.0.max(1) as f32;
        if (shape * frame_h / frame_w.max(1.0) - 1.0).abs() < 0.02 {
            ObjectFit::Fill
        } else {
            ObjectFit::Contain
        }
    };
    let mut frame = div()
        .w(px(frame_w))
        .h(px(frame_h))
        .relative()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center();

    if let Some(image) = video_image {
        let fit = fit_of(&image);
        frame = frame.child(
            crate::motion::entrance(
                "stage-first-frame",
                // The entrance sets its own element's opacity, so this one is a box deeper.
                div().size_full().child(
                    img(image)
                        .size_full()
                        .rounded(corner)
                        .object_fit(fit)
                        .when(options.picture_away, |el| el.opacity(0.0)),
                ),
            )
            .rise(0.0),
        );
    }
    if let Some((old, left)) = &options.leaving {
        let fit = fit_of(old);
        frame = frame.child(
            img(old.clone())
                .absolute()
                .inset_0()
                .size_full()
                .rounded(corner)
                .object_fit(fit)
                .opacity(*left),
        );
    }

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
    // While the first shots arrive, their tiles say which one is on the stage.
    let first_shots = state.scenes.iter().any(|scene| scene.empty);
    if state.scenes.len() > 1 && !first_shots && options.grow < 0.5 && options.row_gone < 0.5 {
        // Only while the film is edited: nothing stands on one that plays large or is saved.
        frame = frame.child(
            render_scene_chip(state, 14.0, theme, options.on_event.clone())
                .opacity(1.0 - options.grow * 2.0),
        );
    }

    frame
}

/// The scene on the stage, top right ("2/3 Intro"). Its words cross-fade when the scene
/// changes; a click shows the next scene.
fn render_scene_chip(
    state: &AppState,
    top: f32,
    theme: &KinoTheme,
    on_event: Option<StageEventHandler>,
) -> gpui::Stateful<Div> {
    let count = state.scenes.len();
    let index = state.active_scene_index.min(count.saturating_sub(1));
    let name = state
        .scenes
        .get(index)
        .map(|scene| scene.name.as_str())
        .unwrap_or_default();
    let label = format!("{}/{count} {name}", index + 1);
    div()
        .id("stage-scene-chip")
        .control(
            gpui::Role::Button,
            format!("Scene {label}, show the next"),
            theme,
        )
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
                .border_color(hexa(0xd6e4f277)),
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

/// Height of the transport row.
const TRANSPORT_ROW_H: f32 = 38.0;

/// Play or Pause, with a mark that folds from one into the other.
pub(crate) fn play_button(
    id: &'static str,
    playing: bool,
    theme: &KinoTheme,
    on_event: Option<&StageEventHandler>,
) -> crate::cinema::Button {
    let on_event = on_event.cloned();
    crate::cinema::button(id, if playing { "Pause" } else { "Play" }, theme)
        .width(96.0)
        .lit(0.6)
        .mark(crate::components::play_morph_mark(
            "play-mark",
            crate::cinema::ink(theme),
            playing,
            13.0,
        ))
        .on_click(move |_, window, cx| match &on_event {
            Some(handler) => handler(StageEvent::TogglePlay),
            None => window.dispatch_action(Box::new(TogglePlay), cx),
        })
}

/// The row under the film: Play, the time, and what the person does about the shot at the
/// playhead. While an undo is asked about, its question takes the right side.
fn render_transport_row(
    state: &AppState,
    theme: &KinoTheme,
    width: f32,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let send = |event: StageEvent| {
        let on_event = on_event.cloned();
        move |_: &gpui::ClickEvent, _: &mut gpui::Window, _: &mut gpui::App| {
            if let Some(handler) = &on_event {
                handler(event.clone());
            }
        }
    };
    let tight = width < 660.0;
    // Beside the open panel of a small window the buttons are small, the lock goes without its
    // drawing, and at the narrowest only the F key fills the window.
    let bare = width < 480.0;
    let pill = |id: &'static str, label: &'static str| {
        crate::cinema::button(id, label, theme).size(if bare {
            crate::cinema::ButtonSize::Small
        } else {
            crate::cinema::ButtonSize::Medium
        })
    };
    let asked = state.voice.inline_confirm_prompt.clone();
    let asking = asked.is_some();
    let right = if let Some(question) = asked {
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .whitespace_nowrap()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(crate::cinema::ink(theme))
                    .child(question),
            )
            .child(
                crate::cinema::button("voice-confirm-undo", "Undo", theme)
                    .glow(theme.err)
                    .lit(0.5)
                    .spoken("Undo the last edit")
                    .on_click(send(StageEvent::ConfirmUndo)),
            )
            .child(
                crate::cinema::button("voice-cancel-undo", "Keep it", theme)
                    .on_click(send(StageEvent::CancelUndo)),
            )
    } else {
        let locked = state.locked_beat_here().is_some();
        let first = if state.voice.active_render.is_some() {
            // An agent's own render runs beside the work: it can be stopped from here.
            Some(
                pill("voice-cancel-render", "Stop saving").on_click(send(StageEvent::CancelRender)),
            )
        } else {
            (state.voice.can_undo && width >= 560.0)
                .then(|| pill("voice-undo", "Undo").on_click(send(StageEvent::Undo)))
        };
        let ink = crate::cinema::ink(theme);
        let lock = pill(
            "stage-lock-beat",
            match (tight, locked) {
                (false, false) => "Lock shot",
                (false, true) => "Shot locked",
                (true, false) => "Lock",
                (true, true) => "Locked",
            },
        )
        .width(match (bare, tight) {
            (true, _) => 54.0,
            (_, true) => 92.0,
            _ => 124.0,
        })
        .glow(theme.ok)
        .lit(if locked { 0.55 } else { 0.0 })
        .spoken(if locked {
            "Unlock this shot"
        } else {
            "Lock this shot, so agents leave it alone"
        })
        .on_click(send(StageEvent::ToggleLockBeat));
        let lock = if bare {
            lock
        } else {
            lock.mark(crate::components::lock_clamp_mark_glide(
                "lock-mark",
                ink,
                theme.ok,
                locked,
            ))
        };
        let redo = pill("stage-redo-beat", if tight { "Redo" } else { "Redo shot" })
            .spoken("Ask for this shot again")
            .on_click(send(StageEvent::ToggleRedoPopover));
        // While the first cut is laid out there is no finished shot to lock or ask for again.
        let laying_out = state.scenes.iter().any(|scene| scene.empty);
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(if tight { 4.0 } else { 8.0 }))
            .children(first)
            .when(!laying_out, |group| group.child(lock).child(redo))
            .children((width >= 420.0).then(|| {
                pill(
                    "stage-full-screen",
                    if tight { "Full" } else { "Full screen" },
                )
                .spoken("Show the film over the whole window")
                .on_click(send(StageEvent::FullScreen))
            }))
    };
    div()
        .w(px(width))
        .h(px(TRANSPORT_ROW_H))
        .flex()
        .items_center()
        .gap(px(if bare { 6.0 } else { 16.0 }))
        .child(play_button("stage-play", state.playing, theme, on_event))
        .child(crate::stage_film::time_words(
            state.playhead_secs,
            state.project.duration_secs,
            theme,
        ))
        .child(div().flex_1())
        .child(crate::motion::key_fade(
            "stage-right",
            asking,
            move |old, _, t| right.when(old.is_some(), |el| el.opacity(t)),
        ))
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
    let ts = format_moment(state.playhead_secs);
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
        ThemeMode::Dark => hexa(0x0c1117fb),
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
    use super::*;

    #[test]
    fn a_film_stands_whole_in_its_place_and_over_the_saved_words() {
        for shape in [(1920, 1080), (1080, 1080), (1080, 1920)] {
            for (w, h) in [(1280.0, 800.0), (900.0, 700.0), (640.0, 520.0)] {
                let foot = crate::stage_film::saved_foot(w);
                for (grow, saved, under) in [(0.0, 0.0, TRANSPORT_BELOW_H), (1.0, 1.0, foot)] {
                    let (x, y, film_w, film_h) = film_place((w, h), grow, saved, shape);
                    assert!(x >= FILM_SIDE - 1.0 && x + film_w <= w - FILM_SIDE + 1.0);
                    assert!(y >= FILM_TOP - 0.01 && y + film_h <= h - under + 0.01);
                    let aspect = shape.0 as f32 / shape.1 as f32;
                    assert!((film_w / film_h - aspect).abs() < 0.02);
                }
            }
        }
    }
}
