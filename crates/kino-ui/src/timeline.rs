//! The timeline panel under the stage, and the folded shot strip.
//!
//! Open: one ruler over three kinds of rows. "Film" holds the shots, "Layers" holds picture
//! layers packed into as few lanes as fit, "Sound" holds audio as bars around a center line.
//! Locked beats run through every row as sea-glass guides; the playhead carries a timecode pill.

use std::sync::{Arc, Mutex};

use gpui::{
    AnyElement, App, BorderStyle, Bounds, Corners, Div, Edges, FontWeight, Hsla, MouseButton,
    MouseDownEvent, PaintQuad, PathBuilder, Pixels, SharedString, Stateful, Window, canvas, div,
    linear_color_stop, linear_gradient, point, prelude::*, px, size, transparent_black,
};

use crate::components::{
    CrystalTone, OpticalMaterial, lock_clamp_mark, machined_well, optical_surface_backdrop,
    paint_optical_surface,
};
use crate::lanes::LaneBlock;
use crate::motion::{Tween, lerp, mix};
use crate::state::{AppState, LayerKind, TimelineLayer, format_short_time, format_timecode};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Empty GPUI drag payload for moving/trimming timeline clips and shots.
#[derive(Clone, Debug, Default)]
pub struct TimelineClipDrag;

/// Empty GPUI drag payload for marquee highlight-box selection on empty track space.
#[derive(Clone, Debug, Default)]
pub struct TimelineMarqueeDrag;

/// Kind of active drag on a timeline clip, sound bar, or Film card.
#[derive(Clone, Debug, PartialEq)]
pub enum ClipDragKind {
    MoveSelectedLayers,
    TrimLayer {
        layer_id: String,
        edge: kino_agent::timeline_edit::TrimEdge,
        orig_start: f64,
        orig_end: f64,
    },
    TrimShot {
        shot_id: String,
        orig_dur: f64,
    },
    ReorderShot {
        shot_id: String,
        orig_idx: usize,
    },
}

/// Live preview state painted while dragging a clip/shot in time.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineDragPreview {
    pub kind: ClipDragKind,
    pub delta_secs: f64,
    pub snap_time: Option<f64>,
    pub target_shot_index: Option<usize>,
}

/// Live marquee rectangle in timeline rows-container coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimelineMarqueeRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// Right-click context menu anchor over the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineContextMenu {
    pub pos_x: f32,
    pub pos_y: f32,
    pub target_layer: Option<String>,
    pub target_shot: Option<usize>,
}

/// Transient interactive overlay state passed into `render_timeline_interactive_edit`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TimelineEditUi<'a> {
    pub preview: Option<&'a TimelineDragPreview>,
    pub marquee: Option<TimelineMarqueeRect>,
    pub context_menu: Option<&'a TimelineContextMenu>,
    /// True only after the user actively selects something on the timeline.
    pub show_selection_bar: bool,
}

/// Recorded window-space hit box for a layer/sound clip or Film shot (used by marquee selection).
#[derive(Clone, Debug)]
struct TimelineHitBox {
    layer_id: Option<String>,
    shot_idx: Option<usize>,
    local_left: f32,
    local_top: f32,
    local_right: f32,
    local_bottom: f32,
}

thread_local! {
    static MARQUEE_ORIGIN: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((0.0, 0.0)) };
    static MARQUEE_BOXES: std::cell::RefCell<Vec<TimelineHitBox>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Returns `(layer_ids, shot_indices)` whose rendered clip rects intersect `rect` (window coords).
pub fn timeline_items_in_marquee(rect: TimelineMarqueeRect) -> (Vec<String>, Vec<usize>) {
    let (ox, oy) = MARQUEE_ORIGIN.with(|c| c.get());
    let mut layer_ids = Vec::new();
    let mut shot_indices = Vec::new();
    MARQUEE_BOXES.with(|boxes| {
        for b in boxes.borrow().iter() {
            let l = ox + b.local_left;
            let r = ox + b.local_right;
            let t = oy + b.local_top;
            let bot = oy + b.local_bottom;
            let overlaps = r >= rect.left && l <= rect.right && bot >= rect.top && t <= rect.bottom;
            if overlaps {
                if let Some(id) = &b.layer_id {
                    layer_ids.push(id.clone());
                }
                if let Some(idx) = b.shot_idx {
                    shot_indices.push(idx);
                }
            }
        }
    });
    (layer_ids, shot_indices)
}

fn preview_layer_span(layer: &TimelineLayer, preview: Option<&TimelineDragPreview>) -> (f64, f64) {
    let Some(p) = preview else {
        return (layer.start_secs, layer.end_secs);
    };
    match &p.kind {
        ClipDragKind::MoveSelectedLayers if layer.selected => {
            let dur = (layer.end_secs - layer.start_secs).max(0.1);
            let s = (layer.start_secs + p.delta_secs).max(0.0);
            (s, s + dur)
        }
        ClipDragKind::TrimLayer {
            layer_id,
            edge,
            orig_start,
            orig_end,
        } if layer.id == *layer_id => match edge {
            kino_agent::timeline_edit::TrimEdge::Start => {
                let s = (*orig_start + p.delta_secs).clamp(0.0, (*orig_end - 0.1).max(0.0));
                (s, *orig_end)
            }
            kino_agent::timeline_edit::TrimEdge::End => {
                let e = (*orig_end + p.delta_secs).max(*orig_start + 0.1);
                (*orig_start, e)
            }
        },
        _ => (layer.start_secs, layer.end_secs),
    }
}

fn preview_shot_spans(
    state: &AppState,
    preview: Option<&TimelineDragPreview>,
) -> Vec<(usize, f64, f64)> {
    let mut spans = Vec::with_capacity(state.storyboard.len());
    let mut cursor = 0.0_f64;
    for (idx, shot) in state.storyboard.iter().enumerate() {
        let mut dur = shot.duration_secs.max(0.2);
        if let Some(p) = preview
            && let ClipDragKind::TrimShot { shot_id, orig_dur } = &p.kind
            && shot.id == *shot_id
        {
            dur = (*orig_dur + p.delta_secs).clamp(0.2, 600.0);
        }
        let start = cursor;
        cursor += dur;
        spans.push((idx, start, cursor));
    }
    spans
}

/// Interactive events emitted by the TimelineDock and folded ShotStrip.
#[derive(Clone, Debug, PartialEq)]
pub enum TimelineEvent {
    SeekTo(f64),
    ZoomIn,
    ZoomOut,
    ZoomFit,
    PanBy(f64),
    SelectLayer {
        id: String,
        toggle: bool,
        range: bool,
    },
    SelectShot {
        idx: usize,
        toggle: bool,
        range: bool,
    },
    SelectMarquee {
        layer_ids: Vec<String>,
        shot_indices: Vec<usize>,
        additive: bool,
    },
    ClearSelection,
    StartClipDrag {
        kind: ClipDragKind,
        start_pointer_x: f32,
        track_w: f32,
        view_start: f64,
        view_dur: f64,
    },
    StartMarquee {
        start_x: f32,
        start_y: f32,
        additive: bool,
        track_w: f32,
        view_start: f64,
        view_dur: f64,
    },
    OpenContextMenu {
        pos_x: f32,
        pos_y: f32,
        target_layer: Option<String>,
        target_shot: Option<usize>,
    },
    CloseContextMenu,
    DeleteSelected,
    SplitSelected,
    DuplicateSelected,
    ToggleMuteSelected,
    AskAgentAboutSelected,
    MarkSeen,
    /// A drag along the ruler points at a stretch of time (start, end seconds).
    PointRange(f64, f64),
    /// Write a note about the pointed range.
    NoteRange,
    /// Clear the pointed range.
    ClearRange,
    /// Pointer went down on the track-label column splitter.
    StartLabelResize {
        start_pointer: f32,
        start_size: f32,
    },
    /// Double-click on the track-label column splitter resets it to the default width.
    ResetLabelCol,
}

/// How far the pointer moves along the ruler before a press becomes a range (px).
const RANGE_DRAG_PX: f32 = 4.0;

thread_local! {
    /// Where the left button went down on the ruler (x in px, time in seconds), while held.
    static RULER_PRESS: std::cell::Cell<Option<(f32, f64)>> = const { std::cell::Cell::new(None) };
}

/// The range a drag from `press` to `x_now` points at, once it moved far enough.
fn dragged_range(press: (f32, f64), x_now: f32, t_now: f64) -> Option<(f64, f64)> {
    let (x0, t0) = press;
    if (x_now - x0).abs() < RANGE_DRAG_PX || (t_now - t0).abs() < 1e-3 {
        return None;
    }
    Some((t0.min(t_now), t0.max(t_now)))
}

/// "2.1 to 3.4 s": the words on the pointed range and on the note box's chip.
pub fn range_label(start: f64, end: f64) -> String {
    format!("{start:.1} to {end:.1} s")
}

/// Renders the expanded `G10` timeline when `state.timeline_open` is true,
/// or the compact folded shot strip otherwise (default `1.0x` zoom, no callbacks).
pub fn render_timeline(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    window_w: f32,
    window_h: f32,
) -> AnyElement {
    render_timeline_with(
        state,
        theme,
        fonts,
        available_w,
        window_w,
        Geometry::timeline_height_for_window(window_h),
        1.0,
        |_, _, _| {},
    )
}

/// Renders the expanded `G10` timeline or folded shot strip with scrubbing and zoom controls.
/// `panel_h` is the height of the open timeline: the room the layout gives it.
#[allow(clippy::too_many_arguments)]
pub fn render_timeline_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    window_w: f32,
    panel_h: f32,
    zoom: f32,
    on_event: F,
) -> AnyElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    render_timeline_with_label_width(
        state,
        theme,
        fonts,
        available_w,
        window_w,
        panel_h,
        zoom,
        state.panel_sizes.timeline_label_width,
        false,
        on_event,
    )
}

/// Renders the expanded timeline or folded shot strip with an explicit track-label column width
/// override and active-resize highlight flag.
#[allow(clippy::too_many_arguments)]
pub fn render_timeline_with_label_width<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    window_w: f32,
    panel_h: f32,
    zoom: f32,
    label_width_override: Option<f32>,
    resizing_label: bool,
    on_event: F,
) -> AnyElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    render_timeline_interactive_edit(
        state,
        theme,
        fonts,
        available_w,
        window_w,
        panel_h,
        zoom,
        label_width_override,
        resizing_label,
        TimelineEditUi::default(),
        on_event,
    )
}

/// Renders the timeline with full multi-select, drag/trim previews, marquee selection,
/// floating selection bar, and right-click context menu.
#[allow(clippy::too_many_arguments)]
pub fn render_timeline_interactive_edit<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    window_w: f32,
    panel_h: f32,
    zoom: f32,
    label_width_override: Option<f32>,
    resizing_label: bool,
    edit_ui: TimelineEditUi<'_>,
    on_event: F,
) -> AnyElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    // Each view eases in smoothly when the timeline opens or folds, while the shell glides its height.
    if state.timeline_open {
        crate::motion::entrance(
            "timeline-open-body",
            render_open_timeline(
                state,
                theme,
                fonts,
                available_w,
                window_w,
                panel_h,
                zoom.clamp(1.0, 32.0),
                label_width_override,
                resizing_label,
                edit_ui,
                on_event,
            ),
        )
        .rise(4.0)
        .duration(crate::motion::MotionSpec::PANEL_GLIDE)
        .into_any_element()
    } else {
        crate::motion::entrance(
            "timeline-strip-body",
            render_shot_strip(state, theme, fonts, available_w, on_event),
        )
        .rise(0.0)
        .duration(crate::motion::MotionSpec::ITEM_ENTER)
        .into_any_element()
    }
}

/// Visible `(window_start_secs, window_duration_secs)` for the given zoom factor centered on playhead.
pub fn visible_time_window(duration: f64, playhead_secs: f64, zoom: f32) -> (f64, f64) {
    let safe_dur = duration.max(0.1);
    let z = (zoom.clamp(1.0, 32.0)) as f64;
    if z <= 1.001 {
        return (0.0, safe_dur);
    }
    let visible = (safe_dur / z).max(0.1);
    let half = visible * 0.5;
    let start = (playhead_secs - half).clamp(0.0, (safe_dur - visible).max(0.0));
    (start, visible)
}

fn scrub_time_from_click(
    ev: &MouseDownEvent,
    bounds_slot: &Arc<Mutex<Option<Bounds<Pixels>>>>,
    view_start: f64,
    view_dur: f64,
    fallback_w: f32,
) -> f64 {
    time_at_x(
        f32::from(ev.position.x),
        bounds_slot,
        view_start,
        view_dur,
        fallback_w,
    )
}

fn time_at_x(
    window_x: f32,
    bounds_slot: &Arc<Mutex<Option<Bounds<Pixels>>>>,
    view_start: f64,
    view_dur: f64,
    fallback_w: f32,
) -> f64 {
    let (origin_x, width) = bounds_slot
        .lock()
        .ok()
        .and_then(|g| *g)
        .map(|b| (f32::from(b.origin.x), f32::from(b.size.width).max(1.0)))
        .unwrap_or((0.0, fallback_w.max(1.0)));
    let local_x = window_x - origin_x;
    let ratio = (local_x / width).clamp(0.0, 1.0) as f64;
    (view_start + ratio * view_dur).max(0.0)
}

fn bounds_tracker(slot: Arc<Mutex<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    canvas(
        move |bounds, _window, _cx| {
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(bounds);
            }
        },
        |_bounds, _state, _window, _cx| {},
    )
    .absolute()
    .inset_0()
}

// ============================================================================
// Open timeline: one ruler over the Film, Layers and Sound rows
// ============================================================================

const RULER_H: f32 = 56.0;
const ROWS_BOTTOM_PAD: f32 = 16.0;

/// Row sizes for one density step, roomiest first:
/// `(film, lane, sound, gap between groups, gap between lanes)`.
const DENSITY: [(f32, f32, f32, f32, f32); 5] = [
    (72.0, 44.0, 56.0, 16.0, 6.0),
    (56.0, 36.0, 44.0, 12.0, 5.0),
    (44.0, 30.0, 36.0, 8.0, 4.0),
    (40.0, 28.0, 32.0, 6.0, 3.0),
    // Four layer lanes and the sound row fit a 1280 x 800 window at this step.
    (36.0, 24.0, 28.0, 5.0, 3.0),
];

#[derive(Clone, Copy, Debug, PartialEq)]
struct RowPlan {
    film_h: f32,
    lane_h: f32,
    sound_h: f32,
    group_gap: f32,
    lane_gap: f32,
}

/// One labeled group of rows: the Film row, `n` lanes of the layer height (layers, voice,
/// captions, agents) or `n` lanes of the sound height (music, sound).
#[derive(Clone, Copy, Debug, PartialEq)]
enum RowGroup {
    Film,
    Lanes(usize),
    Sounds(usize),
}

impl RowPlan {
    fn group_h(&self, group: RowGroup) -> f32 {
        let stack = |n: usize, h: f32| {
            if n == 0 {
                0.0
            } else {
                n as f32 * h + (n - 1) as f32 * self.lane_gap
            }
        };
        match group {
            RowGroup::Film => self.film_h,
            RowGroup::Lanes(n) => stack(n, self.lane_h),
            RowGroup::Sounds(n) => stack(n, self.sound_h),
        }
    }

    fn total(&self, groups: &[RowGroup]) -> f32 {
        let gaps = groups.len().saturating_sub(1) as f32 * self.group_gap;
        groups.iter().map(|g| self.group_h(*g)).sum::<f32>() + gaps
    }
}

/// Picks the roomiest row sizes that fit `avail_h`; the tightest step when none fits (rows scroll).
fn plan_rows(avail_h: f32, groups: &[RowGroup]) -> RowPlan {
    let mut plan = RowPlan {
        film_h: 0.0,
        lane_h: 0.0,
        sound_h: 0.0,
        group_gap: 0.0,
        lane_gap: 0.0,
    };
    for (film_h, lane_h, sound_h, group_gap, lane_gap) in DENSITY {
        plan = RowPlan {
            film_h,
            lane_h,
            sound_h,
            group_gap,
            lane_gap,
        };
        if plan.total(groups) <= avail_h {
            break;
        }
    }
    plan
}

/// Packs `(start, end)` spans into as few lanes as possible, keeping the given order.
/// Returns, per lane, the indexes of the spans it holds.
fn pack_lanes(spans: &[(f64, f64)]) -> Vec<Vec<usize>> {
    let mut lanes: Vec<Vec<usize>> = Vec::new();
    for (idx, &(start, end)) in spans.iter().enumerate() {
        let free = lanes.iter().position(|lane| {
            lane.iter().all(|&other| {
                let (o_start, o_end) = spans[other];
                end <= o_start + 1e-6 || start >= o_end - 1e-6
            })
        });
        match free {
            Some(lane_idx) => lanes[lane_idx].push(idx),
            None => lanes.push(vec![idx]),
        }
    }
    lanes
}

/// What a click inside a lane lands on.
#[derive(Clone)]
enum LaneHit {
    Layer(String, f64, f64),
    Shot(usize, f64, f64),
    /// A sentence, caption page or held stretch: the playhead goes to its start.
    Block(f64, f64),
}

fn panel_fill(theme: &KinoTheme) -> Hsla {
    if crate::theme::matte_look() {
        theme.well
    } else {
        crate::theme::panel_base(theme)
    }
}

/// Quiet borderless tonal surface for a timeline lane bed (Film, Layers, Voice, Sound).
/// Separates lanes through subtle tonal shifts and open space instead of 1px grid hairlines.
fn lane_track_fill(theme: &KinoTheme) -> Hsla {
    if crate::theme::matte_look() {
        if theme.mode == ThemeMode::Dark {
            theme.fg0.opacity(0.025)
        } else {
            theme.bg1.opacity(0.72)
        }
    } else if theme.mode == ThemeMode::Dark {
        hexa(0xffffff07)
    } else {
        hexa(0x12161f06)
    }
}

fn panel_stroke(theme: &KinoTheme) -> Hsla {
    if theme.mode == ThemeMode::Dark {
        hexa(0xffffff20)
    } else {
        hexa(0x12161f1f)
    }
}

fn quiet_label_color(theme: &KinoTheme) -> Hsla {
    if theme.mode == ThemeMode::Dark {
        hex(0x8593a8)
    } else {
        theme.fg2
    }
}

#[allow(clippy::too_many_arguments)]
fn render_open_timeline<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    _window_w: f32,
    total_h: f32,
    zoom: f32,
    label_width_override: Option<f32>,
    resizing_label: bool,
    edit_ui: TimelineEditUi<'_>,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let compact = available_w < 620.0;
    let pad = if compact { 12.0_f32 } else { 20.0 };
    let default_track_left = if compact { 76.0_f32 } else { 88.0 };
    let track_left =
        Geometry::clamp_timeline_label_width(label_width_override, available_w, default_track_left);
    let label_max_w = (track_left - pad - 10.0).max(36.0);
    let track_w = (available_w - track_left - pad).max(120.0);

    let duration = state.project.duration_secs.max(0.1);
    let (view_start, view_dur) = visible_time_window(duration, state.playhead_secs, zoom);
    let view_end = view_start + view_dur;
    let playhead_ratio = ((state.playhead_secs - view_start) / view_dur).clamp(0.0, 1.0) as f32;
    let playhead_x = (playhead_ratio * track_w).clamp(1.0, (track_w - 2.0).max(1.0));
    let decision_span = active_decision_span(state, view_start, view_dur, track_w);

    let ruler = render_timeline_ruler(
        state,
        pad,
        track_left,
        track_w,
        view_start,
        view_dur,
        playhead_x,
        decision_span,
        zoom,
        theme,
        fonts,
        on_event.clone(),
    );

    // Rows: shots, picture layers packed into lanes, voice, captions, music, then other sound.
    let lanes = &state.lanes;
    let visual: Vec<&TimelineLayer> = state
        .layers
        .iter()
        .filter(|l| l.kind != LayerKind::Audio && !lanes.caption_ids.contains(&l.id))
        .collect();
    // Sound splits into the voice lane (drawn from its sentences), music and the other sounds.
    let audio = |music: bool| -> Vec<&TimelineLayer> {
        state
            .layers
            .iter()
            .filter(|l| {
                l.kind == LayerKind::Audio
                    && !lanes.voice_ids.contains(&l.id)
                    && lanes.music_ids.contains(&l.id) == music
            })
            .collect()
    };
    let (music, sound) = (audio(true), audio(false));
    let spans_of = |layers: &[&TimelineLayer]| -> Vec<(f64, f64)> {
        layers.iter().map(|l| (l.start_secs, l.end_secs)).collect()
    };
    let visual_lanes = pack_lanes(&spans_of(&visual));
    let music_lanes = pack_lanes(&spans_of(&music));
    let sound_lanes = pack_lanes(&spans_of(&sound));
    let has_film = !state.storyboard.is_empty();
    let n_visual = visual_lanes.len().max(1);
    let n_agents = lanes.agents.len();
    // The groups in the scrolling rows; a lane with nothing in it is not shown.
    let mut groups = Vec::new();
    if has_film {
        groups.push(RowGroup::Film);
    }
    groups.push(RowGroup::Lanes(n_visual));
    for shown in [!lanes.voice.is_empty(), !lanes.captions.is_empty()] {
        if shown {
            groups.push(RowGroup::Lanes(1));
        }
    }
    for packed in [&music_lanes, &sound_lanes] {
        if !packed.is_empty() {
            groups.push(RowGroup::Sounds(packed.len()));
        }
    }
    // The agents' lanes are pinned under the ruler: they share the room but never scroll away.
    let mut planned = groups.clone();
    if n_agents > 0 {
        planned.insert(0, RowGroup::Lanes(n_agents));
    }
    let room = (total_h - RULER_H - ROWS_BOTTOM_PAD).max(60.0);
    let plan = plan_rows(room, &planned);
    let pinned_h = if n_agents > 0 {
        plan.group_h(RowGroup::Lanes(n_agents)) + plan.group_gap
    } else {
        0.0
    };
    let avail_h = (room - pinned_h).max(40.0);
    let content_h = plan.total(&groups);
    // Rows spill into the bottom padding or past the fold as soon as content exceeds avail_h.
    let rows_overflow = content_h > avail_h + 1.0;
    let track = Track {
        left: track_left,
        width: track_w,
        view_start,
        view_dur,
    };

    let lock_xs: Vec<f32> = state
        .locked_beats
        .iter()
        .filter(|&&bt| bt >= view_start && bt <= view_end)
        .map(|&bt| (((bt - view_start) / view_dur) as f32 * track_w).clamp(1.0, track_w - 1.0))
        .collect();

    // Clicking or dragging empty track space seeks (on click) or starts marquee highlight (on drag).
    let catcher_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let catcher_click = Arc::clone(&catcher_bounds);
    let catcher_right = Arc::clone(&catcher_bounds);
    let on_catch = on_event.clone();
    let on_catch_right = on_event.clone();
    let mut content = div()
        .relative()
        .w_full()
        .h(px(content_h.max(avail_h) + ROWS_BOTTOM_PAD))
        .child(
            div()
                .id("timeline-seek-catcher")
                .absolute()
                .left(px(track_left))
                .top(px(0.0))
                .bottom(px(0.0))
                .w(px(track_w))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    let t =
                        scrub_time_from_click(ev, &catcher_click, view_start, view_dur, track_w);
                    let additive =
                        ev.modifiers.platform || ev.modifiers.control || ev.modifiers.shift;
                    if !additive {
                        on_catch(TimelineEvent::ClearSelection, window, cx);
                    }
                    on_catch(TimelineEvent::SeekTo(t), window, cx);
                    on_catch(
                        TimelineEvent::StartMarquee {
                            start_x: f32::from(ev.position.x),
                            start_y: f32::from(ev.position.y),
                            additive,
                            track_w,
                            view_start,
                            view_dur,
                        },
                        window,
                        cx,
                    );
                })
                .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                    let _ = catcher_right;
                    on_catch_right(
                        TimelineEvent::OpenContextMenu {
                            pos_x: f32::from(ev.position.x),
                            pos_y: f32::from(ev.position.y),
                            target_layer: None,
                            target_shot: None,
                        },
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                })
                .on_drag(TimelineMarqueeDrag, |_, _, _, cx| cx.new(|_| gpui::Empty))
                .child(bounds_tracker(catcher_bounds)),
        );

    let mut recorded_boxes: Vec<TimelineHitBox> = Vec::new();
    let mut y = 0.0_f32;
    let selection_active = edit_ui.show_selection_bar;
    if has_film {
        for (idx, start, end) in preview_shot_spans(state, edit_ui.preview) {
            if let Some((left, width)) = clip_span(start, end, view_start, view_dur, track_w) {
                recorded_boxes.push(TimelineHitBox {
                    layer_id: None,
                    shot_idx: Some(idx),
                    local_left: track_left + left,
                    local_top: y,
                    local_right: track_left + left + width,
                    local_bottom: y + plan.film_h,
                });
            }
        }
        content = content
            .child(row_label(
                "Film",
                y,
                plan.film_h,
                pad,
                label_max_w,
                theme,
                fonts,
            ))
            .child(render_film_lane(
                state,
                y,
                plan.film_h,
                track_left,
                track_w,
                view_start,
                view_dur,
                selection_active,
                edit_ui.preview,
                theme,
                fonts,
                on_event.clone(),
            ));
        y += plan.film_h + plan.group_gap;
    }

    // Anchor the group label to its first lane so it stays visible even when many lanes scroll.
    content = content.child(row_label(
        "Layers",
        y,
        plan.lane_h,
        pad,
        label_max_w,
        theme,
        fonts,
    ));
    let show_plan_slots =
        visual.is_empty() && !has_film && state.plan_progress.as_ref().is_some_and(|p| p.total > 0);
    if show_plan_slots && let Some(plan_prog) = state.plan_progress.as_ref().filter(|p| p.total > 0)
    {
        let total = plan_prog.total.max(1);
        let working = (state.voice.working || state.crew.iter().any(|c| c.working))
            && !state.held
            && !state.settings.reduce_motion;
        let active_idx = plan_prog.steps.iter().position(|s| !s.done);
        let draft = plan_prog.awaiting_approval;
        let ok = theme.ok;
        let amber = theme.needs_orange;
        let slot_bg = if theme.mode == ThemeMode::Dark {
            theme.fg0.opacity(0.055)
        } else {
            theme.bg1.opacity(0.92)
        };
        let gap = 6.0_f32;
        let slot_w = ((track_w - gap * (total.saturating_sub(1) as f32)) / total as f32).max(16.0);
        let mut slot_lane = div()
            .id("timeline-plan-slots")
            .absolute()
            .left(px(track_left))
            .top(px(y))
            .w(px(track_w))
            .h(px(plan.lane_h))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(gap));
        for idx in 0..total {
            let is_done = plan_prog.steps.get(idx).is_some_and(|s| s.done);
            let is_active = active_idx == Some(idx);
            let label = plan_prog
                .steps
                .get(idx)
                .map(|s| s.text.clone())
                .unwrap_or_else(|| format!("Step {}", idx + 1));
            let base = if is_done {
                ok.opacity(0.14)
            } else if draft && is_active {
                amber.opacity(0.14)
            } else if is_active {
                ok.opacity(0.14)
            } else {
                slot_bg
            };
            let accent_bar = if is_done {
                Some(ok.opacity(0.75))
            } else if draft && is_active {
                Some(amber)
            } else if is_active {
                Some(ok)
            } else {
                None
            };
            let mut slot = div()
                .w(px(slot_w))
                .h(px(plan.lane_h))
                .rounded(px(6.0))
                .bg(base)
                .overflow_hidden()
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .pl(px(if accent_bar.is_some() { 6.0 } else { 10.0 }))
                .pr(px(10.0));
            if is_active && working && !draft {
                slot = slot.child(div().absolute().inset_0().child(
                    crate::desk_view::breathing_fill(
                        SharedString::from(format!("timeline-slot-pulse-{label}")),
                        true,
                        ok,
                        0.05,
                        0.10,
                        0.18,
                    ),
                ));
            }
            if let Some(bar_col) = accent_bar {
                slot = slot.child(
                    div()
                        .relative()
                        .flex_shrink_0()
                        .w(px(3.0))
                        .h(px((plan.lane_h - 14.0).max(12.0)))
                        .rounded(px(1.5))
                        .bg(bar_col),
                );
            }
            slot = slot.child(
                div()
                    .relative()
                    .min_w(px(0.0))
                    .flex_1()
                    .font_family(fonts.display.clone())
                    .text_size(px(12.0))
                    .text_color(if is_active || is_done {
                        theme.fg0
                    } else {
                        theme.fg_mid
                    })
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(format!("{}  {label}", idx + 1)),
            );
            slot_lane = slot_lane.child(slot);
        }
        content = content.child(
            crate::motion::entrance("timeline-plan-slots-in", slot_lane)
                .rise(3.0)
                .duration(crate::motion::MotionSpec::ITEM_ENTER),
        );
        y += plan.lane_h + plan.lane_gap;
    } else {
        for lane_idx in 0..n_visual {
            let members: Vec<&TimelineLayer> = visual_lanes
                .get(lane_idx)
                .map(|lane| lane.iter().map(|&i| visual[i]).collect())
                .unwrap_or_default();
            let hits = members
                .iter()
                .map(|l| {
                    let (s, e) = preview_layer_span(l, edit_ui.preview);
                    LaneHit::Layer(l.id.clone(), s, e)
                })
                .collect();
            let mut lane = lane_shell(
                SharedString::from(format!("timeline-lane-{lane_idx}")),
                y,
                plan.lane_h,
                track_left,
                track_w,
                view_start,
                view_dur,
                hits,
                theme,
                on_event.clone(),
            );
            for layer in members {
                let (s, e) = preview_layer_span(layer, edit_ui.preview);
                if let Some((left, width)) = clip_span(s, e, view_start, view_dur, track_w) {
                    recorded_boxes.push(TimelineHitBox {
                        layer_id: Some(layer.id.clone()),
                        shot_idx: None,
                        local_left: track_left + left,
                        local_top: y,
                        local_right: track_left + left + width,
                        local_bottom: y + plan.lane_h,
                    });
                    lane = lane.child(render_layer_clip(
                        layer,
                        left,
                        width,
                        plan.lane_h,
                        theme,
                        fonts,
                    ));
                    lane = lane.child(clip_drag_handles(
                        layer.id.clone(),
                        s,
                        e,
                        left,
                        width,
                        plan.lane_h,
                        track_w,
                        view_start,
                        view_dur,
                        layer.selected,
                        selection_active,
                        on_event.clone(),
                    ));
                    lane = lane.child(change_mark(layer, left, width, theme));
                }
            }
            content = content.child(lane);
            y += plan.lane_h + plan.lane_gap;
        }
    }
    y += plan.group_gap - plan.lane_gap;

    for (label, id, blocks) in [
        ("Voice", "timeline-voice", &lanes.voice),
        ("Captions", "timeline-captions", &lanes.captions),
    ] {
        if blocks.is_empty() {
            continue;
        }
        content = content
            .child(row_label(
                label,
                y,
                plan.lane_h,
                pad,
                label_max_w,
                theme,
                fonts,
            ))
            .child(block_lane(
                SharedString::from(id),
                blocks,
                y,
                plan.lane_h,
                track,
                false,
                theme,
                fonts,
                on_event.clone(),
            ));
        y += plan.lane_h + plan.group_gap;
    }

    for (label, id, layers, packed) in [
        ("Music", "timeline-music", &music, &music_lanes),
        ("Sound", "timeline-sound", &sound, &sound_lanes),
    ] {
        if packed.is_empty() {
            continue;
        }
        content = content.child(row_label(
            label,
            y,
            plan.sound_h,
            pad,
            label_max_w,
            theme,
            fonts,
        ));
        for (lane_idx, lane_members) in packed.iter().enumerate() {
            let members: Vec<&TimelineLayer> = lane_members.iter().map(|&i| layers[i]).collect();
            let hits = members
                .iter()
                .map(|l| {
                    let (s, e) = preview_layer_span(l, edit_ui.preview);
                    LaneHit::Layer(l.id.clone(), s, e)
                })
                .collect();
            let mut lane = lane_shell(
                SharedString::from(format!("{id}-{lane_idx}")),
                y,
                plan.sound_h,
                track_left,
                track_w,
                view_start,
                view_dur,
                hits,
                theme,
                on_event.clone(),
            );
            for layer in members {
                let (s, e) = preview_layer_span(layer, edit_ui.preview);
                if let Some((left, width)) = clip_span(s, e, view_start, view_dur, track_w) {
                    recorded_boxes.push(TimelineHitBox {
                        layer_id: Some(layer.id.clone()),
                        shot_idx: None,
                        local_left: track_left + left,
                        local_top: y,
                        local_right: track_left + left + width,
                        local_bottom: y + plan.sound_h,
                    });
                    let local_locks: Vec<f32> = lock_xs.iter().map(|&x| x - left).collect();
                    // The file's real loudness over the part of the clip the window shows.
                    let wave = state.lanes.waves.get(&layer.id).map(|wave| {
                        crate::sound_waves::visible_part(
                            wave,
                            layer.start_secs,
                            layer.end_secs,
                            view_start,
                            view_end,
                        )
                        .to_vec()
                    });
                    lane = lane.child(render_sound_clip(
                        layer,
                        SoundClipBox {
                            left_px: left,
                            width_px: width,
                            height: plan.sound_h,
                        },
                        playhead_x - left,
                        local_locks,
                        wave,
                        theme,
                    ));
                    lane = lane.child(clip_drag_handles(
                        layer.id.clone(),
                        s,
                        e,
                        left,
                        width,
                        plan.sound_h,
                        track_w,
                        view_start,
                        view_dur,
                        layer.selected,
                        selection_active,
                        on_event.clone(),
                    ));
                    lane = lane.child(change_mark(layer, left, width, theme));
                }
            }
            content = content.child(lane);
            y += plan.sound_h + plan.lane_gap;
        }
        y += plan.group_gap - plan.lane_gap;
    }
    MARQUEE_BOXES.with(|slot| *slot.borrow_mut() = recorded_boxes);
    content = content.child(
        canvas(
            move |bounds, _window, _cx| {
                MARQUEE_ORIGIN
                    .with(|c| c.set((f32::from(bounds.origin.x), f32::from(bounds.origin.y))));
            },
            |_bounds, _state, _window, _cx| {},
        )
        .absolute()
        .inset_0(),
    );

    // The agents' lanes, pinned between the ruler and the scrolling rows.
    let pinned = (n_agents > 0).then(|| {
        let mut strip = div().relative().w_full().h(px(pinned_h)).flex_shrink_0();
        let mut agent_y = 0.0_f32;
        for (idx, agent) in lanes.agents.iter().enumerate() {
            strip = strip
                .child(row_label(
                    agent.name.clone(),
                    agent_y,
                    plan.lane_h,
                    pad,
                    label_max_w,
                    theme,
                    fonts,
                ))
                .child(
                    block_lane(
                        SharedString::from(format!("timeline-agent-{idx}")),
                        &agent.blocks,
                        agent_y,
                        plan.lane_h,
                        track,
                        true,
                        theme,
                        fonts,
                        on_event.clone(),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(playhead_x))
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .w(px(1.5))
                            .bg(row_needle_color(theme)),
                    ),
                );
            agent_y += plan.lane_h + plan.lane_gap;
        }
        strip
    });

    // Lock guides and the playhead needle run through every row in one overlay.
    let dark = theme.mode == ThemeMode::Dark;
    let needle_color = row_needle_color(theme);
    let beat_guide_color = if dark {
        hexa(0x52e0b077)
    } else {
        hexa(0x13885c66)
    };
    let snap_x = edit_ui
        .preview
        .and_then(|p| p.snap_time)
        .filter(|&t| t >= view_start && t <= view_end)
        .map(|t| (((t - view_start) / view_dur) as f32 * track_w).clamp(1.0, track_w - 1.0));
    let snap_guide_color = theme.accent.opacity(0.8);
    let overlay_guides = canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            let top_y = bounds.origin.y;
            let bot_y = bounds.origin.y + bounds.size.height;
            let base_x = bounds.origin.x + px(track_left);
            if !lock_xs.is_empty() {
                let mut guides = PathBuilder::stroke(px(1.5));
                for &bx in &lock_xs {
                    let x = base_x + px(bx);
                    guides.move_to(point(x, top_y));
                    guides.line_to(point(x, bot_y));
                }
                if let Ok(path) = guides.build() {
                    window.paint_path(path, beat_guide_color);
                }
            }
            if let Some(sx) = snap_x {
                let mut snap = PathBuilder::stroke(px(1.5));
                let x = base_x + px(sx);
                snap.move_to(point(x, top_y));
                snap.line_to(point(x, bot_y));
                if let Ok(path) = snap.build() {
                    window.paint_path(path, snap_guide_color);
                }
            }
            let mut needle = PathBuilder::stroke(px(1.5));
            let nx = base_x + px(playhead_x);
            needle.move_to(point(nx, top_y));
            needle.line_to(point(nx, bot_y));
            if let Ok(path) = needle.build() {
                window.paint_path(path, needle_color);
            }
        },
    )
    .absolute()
    .inset_0();

    let marquee_overlay = edit_ui.marquee.map(|rect| {
        let fill = theme.accent.opacity(0.14);
        let stroke = theme.accent.opacity(0.65);
        canvas(
            |_bounds, _window, _cx| (),
            move |bounds, (), window, _cx| {
                let x = px(rect.left) - bounds.origin.x;
                let y = px(rect.top) - bounds.origin.y;
                let w = (rect.right - rect.left).max(1.0);
                let h = (rect.bottom - rect.top).max(1.0);
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(
                        point(bounds.origin.x + x, bounds.origin.y + y),
                        size(px(w), px(h)),
                    ),
                    corner_radii: Corners::all(px(3.0)),
                    background: fill.into(),
                    border_widths: Edges::all(px(1.0)),
                    border_color: stroke,
                    border_style: BorderStyle::Solid,
                });
            },
        )
        .absolute()
        .inset_0()
    });

    let selected_layers_count = state.layers.iter().filter(|l| l.selected).count();
    let selected_shots_count = state.storyboard.iter().filter(|s| s.selected).count();
    let show_selection_bar = edit_ui.show_selection_bar
        && (selected_layers_count + selected_shots_count) > 0
        && state.pointed_range.is_none()
        && edit_ui.preview.is_none()
        && edit_ui.marquee.is_none()
        && edit_ui.context_menu.is_none();
    let selection_bar = show_selection_bar
        .then(|| render_selection_bar(state, track_left, track_w, theme, fonts, on_event.clone()));

    let rows_container = div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .relative()
        .overflow_hidden()
        .child(
            div()
                .id("timeline-rows-scroll")
                .size_full()
                .overflow_y_scroll()
                .child(content),
        )
        .child(overlay_guides)
        .children(marquee_overlay)
        .when(rows_overflow, |el| {
            // More rows below: the last visible one fades into the panel instead of being cut.
            let fill = panel_fill(theme);
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(ROWS_BOTTOM_PAD + 12.0))
                    .bg(linear_gradient(
                        180.0,
                        linear_color_stop(fill.opacity(0.0), 0.0),
                        linear_color_stop(fill, 1.0),
                    )),
            )
        });

    // Invisible 10px resize handle between track names and lanes (no 1px vertical hairline box).
    // Reveals a soft 2px bar only while hovered or dragging, and avoids overlapping ruler buttons.
    let corner_pl = (pad - 6.0).max(6.0);
    let corner_btns_w = if zoom > 1.05 { 68.0 } else { 67.0 };
    let hit_half = Geometry::SPLITTER_HIT_PX * 0.5;
    let hit_top = if track_left - hit_half >= corner_pl + corner_btns_w + 4.0 {
        0.0
    } else {
        RULER_H
    };
    let on_resize = on_event.clone();
    let label_splitter = div()
        .id("timeline-label-splitter")
        .group("timeline-label-splitter")
        .absolute()
        .left(px(track_left - hit_half))
        .top(px(hit_top))
        .bottom_0()
        .w(px(Geometry::SPLITTER_HIT_PX))
        .flex()
        .items_center()
        .justify_center()
        .cursor(gpui::CursorStyle::ResizeLeftRight)
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            if event.click_count == 2 {
                on_resize(TimelineEvent::ResetLabelCol, window, cx);
            } else {
                on_resize(
                    TimelineEvent::StartLabelResize {
                        start_pointer: f32::from(event.position.x),
                        start_size: track_left,
                    },
                    window,
                    cx,
                );
            }
            cx.stop_propagation();
        })
        .on_drag(
            crate::shell::PanelResizeDrag {
                kind: crate::shell::PanelResizeKind::TimelineLabelWidth,
                start_pointer: 0.0,
                start_size: 0.0,
            },
            |_, _, _, cx| cx.new(|_| gpui::Empty),
        )
        .child(
            div()
                .w(px(2.0))
                .h_full()
                .bg(if resizing_label {
                    theme.accent.opacity(0.8)
                } else {
                    theme.fg1.opacity(0.35)
                })
                .opacity(if resizing_label { 1.0 } else { 0.0 })
                .group_hover("timeline-label-splitter", |s| s.opacity(1.0)),
        );

    div()
        .relative()
        .w_full()
        .h(px(total_h))
        .flex_shrink_0()
        .rounded(px(crate::theme::panel_radius()))
        .bg(panel_fill(theme))
        .border_1()
        .border_color(panel_stroke(theme))
        .when(crate::theme::matte_look(), |d| d.border_0())
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(ruler)
        .children(pinned)
        .child(rows_container)
        .child(label_splitter)
        .children(selection_bar)
}

/// `(left, width)` in track pixels for the part of a span inside the visible window.
fn clip_span(
    start: f64,
    end: f64,
    view_start: f64,
    view_dur: f64,
    track_w: f32,
) -> Option<(f32, f32)> {
    if end <= view_start || start >= view_start + view_dur {
        return None;
    }
    let left = (((start - view_start) / view_dur).clamp(0.0, 1.0) as f32) * track_w;
    let right = (((end - view_start) / view_dur).clamp(0.0, 1.0) as f32) * track_w;
    Some((left, (right - left).max(28.0).min(track_w - left)))
}

/// The playhead needle's color where it runs through the rows.
fn row_needle_color(theme: &KinoTheme) -> Hsla {
    if theme.mode == ThemeMode::Dark {
        hexa(0xffffffdd)
    } else {
        hexa(0x1b5698ee)
    }
}

/// Where the track sits in the panel and which seconds it shows.
#[derive(Clone, Copy)]
struct Track {
    left: f32,
    width: f32,
    view_start: f64,
    view_dur: f64,
}

/// One lane of plain blocks (sentences, caption pages or the stretches an agent holds), drawn
/// like layer clips with their words; a click moves the playhead to the block's start.
#[allow(clippy::too_many_arguments)]
fn block_lane<F>(
    id: SharedString,
    blocks: &[LaneBlock],
    top: f32,
    height: f32,
    track: Track,
    held: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let hits = blocks
        .iter()
        .map(|b| LaneHit::Block(b.start, b.end))
        .collect();
    let mut lane = lane_shell(
        id,
        top,
        height,
        track.left,
        track.width,
        track.view_start,
        track.view_dur,
        hits,
        theme,
        on_event,
    );
    for block in blocks {
        if let Some((left, width)) = clip_span(
            block.start,
            block.end,
            track.view_start,
            track.view_dur,
            track.width,
        ) {
            lane = lane.child(block_clip(block, left, width, height, held, theme, fonts));
        }
    }
    lane
}

/// A block: the quiet layer-clip body with its words, and for a held part the accent foot line.
fn block_clip(
    block: &LaneBlock,
    left_px: f32,
    width_px: f32,
    height: f32,
    held: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let theme_copy = *theme;
    let dark = theme.mode == ThemeMode::Dark;
    let matte = crate::theme::matte_look();
    let radius = if matte {
        5.0
    } else if height >= 36.0 {
        9.0_f32
    } else {
        8.0
    };
    let body = canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            let w = f32::from(bounds.size.width);
            if w <= 4.0 {
                return;
            }
            if matte {
                window.paint_quad(PaintQuad {
                    bounds,
                    corner_radii: Corners::all(px(radius)),
                    background: theme_copy.fg0.opacity(0.07).into(),
                    border_widths: Edges::all(px(0.0)),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
                return;
            }
            paint_optical_surface(
                bounds,
                radius,
                OpticalMaterial::LiquidGlass {
                    sheet: false,
                    over_stage: false,
                },
                false,
                &theme_copy,
                window,
            );
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(
                    point(bounds.origin.x + px(6.0), bounds.origin.y + px(0.5)),
                    size(px((w - 12.0).max(2.0)), px(1.5)),
                ),
                corner_radii: Corners::all(px(1.0)),
                background: if dark {
                    hexa(0xffffff40)
                } else {
                    hexa(0xffffffcc)
                }
                .into(),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });
        },
    )
    .absolute()
    .inset_0();
    // Words only where they have room; a narrow block stays a quiet shape.
    let words = (width_px >= 40.0 && !held).then(|| {
        div()
            .flex_1()
            .min_w(px(0.0))
            .font_family(fonts.display.clone())
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if dark { hex(0xd3dcea) } else { theme.fg_mid })
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .child(block.text.clone())
    });
    // Keep a gap between neighbors so back-to-back sentences read as separate blocks.
    let width = (width_px - 2.0).max(4.0);
    div()
        .absolute()
        .top(px(0.0))
        .left(px(left_px.max(0.0)))
        .w(px(width))
        .h(px(height))
        .rounded(px(radius))
        .pl(px(12.0))
        .pr(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .child(body)
        .children(words)
        .when(held, |el| {
            el.child(
                div()
                    .absolute()
                    .left(px(4.0))
                    .bottom(px(1.0))
                    .w(px((width - 8.0).max(2.0)))
                    .h(px(2.0))
                    .rounded(px(1.0))
                    .bg(theme.accent),
            )
        })
}

fn row_label(
    text: impl Into<SharedString>,
    top: f32,
    height: f32,
    pad: f32,
    max_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    div()
        .absolute()
        .left(px(pad))
        .top(px(top))
        .h(px(height))
        .flex()
        .items_center()
        .font_family(fonts.display.clone())
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(quiet_label_color(theme))
        .max_w(px(max_w))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text.into())
}

/// Invisible left/right 8px trim edge strips plus center drag/select/context-menu overlay.
#[allow(clippy::too_many_arguments)]
fn clip_drag_handles<F>(
    layer_id: String,
    start_secs: f64,
    end_secs: f64,
    left_px: f32,
    width_px: f32,
    height: f32,
    track_w: f32,
    view_start: f64,
    view_dur: f64,
    already_selected: bool,
    selection_active: bool,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let edge_w = 8.0_f32.min((width_px * 0.25).max(4.0));
    let id_body = layer_id.clone();
    let id_body_r = layer_id.clone();
    let id_left = layer_id.clone();
    let id_right = layer_id.clone();
    let on_body = on_event.clone();
    let on_body_r = on_event.clone();
    let on_left = on_event.clone();
    let on_right = on_event;

    div()
        .absolute()
        .top(px(0.0))
        .left(px(left_px.max(0.0)))
        .w(px(width_px))
        .h(px(height))
        .child(
            div()
                .id(SharedString::from(format!("clip-body-{layer_id}")))
                .size_full()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    let toggle = ev.modifiers.platform || ev.modifiers.control;
                    let range = ev.modifiers.shift;
                    if !already_selected || !selection_active || toggle || range {
                        on_body(
                            TimelineEvent::SelectLayer {
                                id: id_body.clone(),
                                toggle,
                                range,
                            },
                            window,
                            cx,
                        );
                    }
                    on_body(
                        TimelineEvent::StartClipDrag {
                            kind: ClipDragKind::MoveSelectedLayers,
                            start_pointer_x: f32::from(ev.position.x),
                            track_w,
                            view_start,
                            view_dur,
                        },
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                })
                .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                    if !already_selected || !selection_active {
                        on_body_r(
                            TimelineEvent::SelectLayer {
                                id: id_body_r.clone(),
                                toggle: false,
                                range: false,
                            },
                            window,
                            cx,
                        );
                    }
                    on_body_r(
                        TimelineEvent::OpenContextMenu {
                            pos_x: f32::from(ev.position.x),
                            pos_y: f32::from(ev.position.y),
                            target_layer: Some(id_body_r.clone()),
                            target_shot: None,
                        },
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                })
                .on_drag(TimelineClipDrag, |_, _, _, cx| cx.new(|_| gpui::Empty)),
        )
        .child(
            div()
                .id(SharedString::from(format!("clip-trim-l-{layer_id}")))
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(edge_w))
                .cursor(gpui::CursorStyle::ResizeLeftRight)
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    on_left(
                        TimelineEvent::StartClipDrag {
                            kind: ClipDragKind::TrimLayer {
                                layer_id: id_left.clone(),
                                edge: kino_agent::timeline_edit::TrimEdge::Start,
                                orig_start: start_secs,
                                orig_end: end_secs,
                            },
                            start_pointer_x: f32::from(ev.position.x),
                            track_w,
                            view_start,
                            view_dur,
                        },
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                })
                .on_drag(TimelineClipDrag, |_, _, _, cx| cx.new(|_| gpui::Empty)),
        )
        .child(
            div()
                .id(SharedString::from(format!("clip-trim-r-{layer_id}")))
                .absolute()
                .right_0()
                .top_0()
                .bottom_0()
                .w(px(edge_w))
                .cursor(gpui::CursorStyle::ResizeLeftRight)
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    on_right(
                        TimelineEvent::StartClipDrag {
                            kind: ClipDragKind::TrimLayer {
                                layer_id: id_right.clone(),
                                edge: kino_agent::timeline_edit::TrimEdge::End,
                                orig_start: start_secs,
                                orig_end: end_secs,
                            },
                            start_pointer_x: f32::from(ev.position.x),
                            track_w,
                            view_start,
                            view_dur,
                        },
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                })
                .on_drag(TimelineClipDrag, |_, _, _, cx| cx.new(|_| gpui::Empty)),
        )
}

/// One clickable lane: a click on a clip selects it, any click moves the playhead.
#[allow(clippy::too_many_arguments)]
fn lane_shell<F>(
    id: SharedString,
    top: f32,
    height: f32,
    track_left: f32,
    track_w: f32,
    view_start: f64,
    view_dur: f64,
    hits: Vec<LaneHit>,
    theme: &KinoTheme,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let lane_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let lane_bounds_click = Arc::clone(&lane_bounds);
    let lane_bounds_right = Arc::clone(&lane_bounds);
    let hits_right = hits.clone();
    let on_right = on_event.clone();
    div()
        .id(id)
        .absolute()
        .left(px(track_left))
        .top(px(top))
        .w(px(track_w))
        .h(px(height))
        .rounded(px(6.0))
        .bg(lane_track_fill(theme))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let t = scrub_time_from_click(ev, &lane_bounds_click, view_start, view_dur, track_w);
            let toggle = ev.modifiers.platform || ev.modifiers.control;
            let range = ev.modifiers.shift;
            for hit in &hits {
                match hit {
                    LaneHit::Layer(layer_id, start, end) if t >= *start && t <= *end => {
                        on_event(
                            TimelineEvent::SelectLayer {
                                id: layer_id.clone(),
                                toggle,
                                range,
                            },
                            window,
                            cx,
                        );
                        if !toggle && !range {
                            on_event(TimelineEvent::SeekTo(t), window, cx);
                        }
                        return;
                    }
                    LaneHit::Shot(idx, start, end) if t >= *start && t < *end => {
                        on_event(
                            TimelineEvent::SelectShot {
                                idx: *idx,
                                toggle,
                                range,
                            },
                            window,
                            cx,
                        );
                        if !toggle && !range {
                            on_event(TimelineEvent::SeekTo(*start), window, cx);
                        }
                        return;
                    }
                    LaneHit::Block(start, end) if t >= *start && t <= *end => {
                        on_event(TimelineEvent::SeekTo(*start), window, cx);
                        return;
                    }
                    _ => {}
                }
            }
            if !toggle && !range {
                on_event(TimelineEvent::ClearSelection, window, cx);
            }
            on_event(TimelineEvent::SeekTo(t), window, cx);
            on_event(
                TimelineEvent::StartMarquee {
                    start_x: f32::from(ev.position.x),
                    start_y: f32::from(ev.position.y),
                    additive: toggle || range,
                    track_w,
                    view_start,
                    view_dur,
                },
                window,
                cx,
            );
        })
        .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
            let t = scrub_time_from_click(ev, &lane_bounds_right, view_start, view_dur, track_w);
            let mut target_layer = None;
            let mut target_shot = None;
            for hit in &hits_right {
                match hit {
                    LaneHit::Layer(layer_id, start, end) if t >= *start && t <= *end => {
                        target_layer = Some(layer_id.clone());
                        break;
                    }
                    LaneHit::Shot(idx, start, end) if t >= *start && t < *end => {
                        target_shot = Some(*idx);
                        break;
                    }
                    _ => {}
                }
            }
            on_right(
                TimelineEvent::OpenContextMenu {
                    pos_x: f32::from(ev.position.x),
                    pos_y: f32::from(ev.position.y),
                    target_layer,
                    target_shot,
                },
                window,
                cx,
            );
            cx.stop_propagation();
        })
        .on_drag(TimelineMarqueeDrag, |_, _, _, cx| cx.new(|_| gpui::Empty))
        .child(bounds_tracker(lane_bounds))
}

/// The Film row: one card per shot, in project time.
#[allow(clippy::too_many_arguments)]
fn render_film_lane<F>(
    state: &AppState,
    top: f32,
    height: f32,
    track_left: f32,
    track_w: f32,
    view_start: f64,
    view_dur: f64,
    selection_active: bool,
    preview: Option<&TimelineDragPreview>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let spans = preview_shot_spans(state, preview);
    let hits = spans
        .iter()
        .map(|&(idx, start, end)| LaneHit::Shot(idx, start, end))
        .collect();
    let mut lane = lane_shell(
        SharedString::from("timeline-film"),
        top,
        height,
        track_left,
        track_w,
        view_start,
        view_dur,
        hits,
        theme,
        on_event.clone(),
    );

    let tall = height >= 56.0;
    let mut insert_x: Option<f32> = None;
    let reorder_target = preview.and_then(|p| match &p.kind {
        ClipDragKind::ReorderShot { .. } => p.target_shot_index,
        _ => None,
    });
    for &(idx, start, end) in &spans {
        let shot = &state.storyboard[idx];
        let Some((left, width)) = clip_span(start, end, view_start, view_dur, track_w) else {
            continue;
        };
        if reorder_target == Some(idx) {
            insert_x = Some(left);
        }
        let card_w = (width - 2.0).max(8.0);
        let dur_shown = (end - start).max(0.2);
        let card = FilmCard {
            idx,
            title: shot.title.clone().into(),
            duration_secs: dur_shown,
            left,
            card_w,
            height,
            tall,
            theme: *theme,
            display: fonts.display.clone(),
        };
        let shot_key = shot.id.clone();
        lane = lane.child(crate::motion::tween_on(
            SharedString::from(format!("film-sel-{shot_key}")),
            shot.selected,
            move |sel| {
                crate::motion::entrance(
                    SharedString::from(format!("film-in-{shot_key}")),
                    card.build(sel),
                )
                .rise(0.0)
                .duration(crate::motion::MotionSpec::ITEM_ENTER)
            },
        ));
        let edge_w = 8.0_f32.min((card_w * 0.25).max(4.0));
        let shot_id_body = shot.id.clone();
        let shot_id_trim = shot.id.clone();
        let already_sel = shot.selected;
        let orig_dur = shot.duration_secs.max(0.2);
        let on_card = on_event.clone();
        let on_card_r = on_event.clone();
        let on_trim = on_event.clone();
        lane = lane.child(
            div()
                .absolute()
                .left(px(left))
                .top(px(0.0))
                .w(px(card_w))
                .h(px(height))
                .child(
                    div()
                        .id(SharedString::from(format!("film-drag-{idx}")))
                        .size_full()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                            let toggle = ev.modifiers.platform || ev.modifiers.control;
                            let range = ev.modifiers.shift;
                            if !already_sel || !selection_active || toggle || range {
                                on_card(
                                    TimelineEvent::SelectShot { idx, toggle, range },
                                    window,
                                    cx,
                                );
                            }
                            if !toggle && !range {
                                on_card(TimelineEvent::SeekTo(start), window, cx);
                            }
                            on_card(
                                TimelineEvent::StartClipDrag {
                                    kind: ClipDragKind::ReorderShot {
                                        shot_id: shot_id_body.clone(),
                                        orig_idx: idx,
                                    },
                                    start_pointer_x: f32::from(ev.position.x),
                                    track_w,
                                    view_start,
                                    view_dur,
                                },
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        })
                        .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                            if !already_sel || !selection_active {
                                on_card_r(
                                    TimelineEvent::SelectShot {
                                        idx,
                                        toggle: false,
                                        range: false,
                                    },
                                    window,
                                    cx,
                                );
                            }
                            on_card_r(
                                TimelineEvent::OpenContextMenu {
                                    pos_x: f32::from(ev.position.x),
                                    pos_y: f32::from(ev.position.y),
                                    target_layer: None,
                                    target_shot: Some(idx),
                                },
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        })
                        .on_drag(TimelineClipDrag, |_, _, _, cx| cx.new(|_| gpui::Empty)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("film-trim-r-{idx}")))
                        .absolute()
                        .right_0()
                        .top_0()
                        .bottom_0()
                        .w(px(edge_w))
                        .cursor(gpui::CursorStyle::ResizeLeftRight)
                        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                            on_trim(
                                TimelineEvent::StartClipDrag {
                                    kind: ClipDragKind::TrimShot {
                                        shot_id: shot_id_trim.clone(),
                                        orig_dur,
                                    },
                                    start_pointer_x: f32::from(ev.position.x),
                                    track_w,
                                    view_start,
                                    view_dur,
                                },
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        })
                        .on_drag(TimelineClipDrag, |_, _, _, cx| cx.new(|_| gpui::Empty)),
                ),
        );
    }
    if let Some(target_idx) = reorder_target {
        let bar_x = insert_x.unwrap_or_else(|| {
            if target_idx >= spans.len() {
                spans
                    .last()
                    .and_then(|&(_, s, e)| clip_span(s, e, view_start, view_dur, track_w))
                    .map(|(l, w)| (l + w).min(track_w - 2.0))
                    .unwrap_or(0.0)
            } else {
                0.0
            }
        });
        lane = lane.child(
            div()
                .absolute()
                .left(px(bar_x))
                .top(px(0.0))
                .w(px(2.0))
                .h(px(height))
                .rounded(px(1.0))
                .bg(theme.accent),
        );
    }
    lane
}

/// What one Film card needs to be drawn at any selection amount.
struct FilmCard {
    idx: usize,
    title: SharedString,
    duration_secs: f64,
    left: f32,
    card_w: f32,
    height: f32,
    tall: bool,
    theme: KinoTheme,
    display: SharedString,
}

impl FilmCard {
    /// The card at selection amount `sel` (0 = not selected, 1 = selected).
    fn build(self, sel: f32) -> Div {
        let FilmCard {
            idx,
            title,
            duration_secs,
            left,
            card_w,
            height,
            tall,
            theme,
            display,
        } = self;
        let theme = &theme;
        let dark = theme.mode == ThemeMode::Dark;
        let matte = crate::theme::matte_look();
        let mut card = div()
            .absolute()
            .left(px(left))
            .top(px(0.0))
            .w(px(card_w))
            .h(px(height))
            .rounded(px(if matte { 6.0 } else { 10.0 }))
            .bg(if matte {
                mix(theme.fg0.opacity(0.065), theme.fg0.opacity(0.16), sel)
            } else if dark {
                hex(0x0a0d14)
            } else {
                theme.bg0
            })
            .when(!matte, |d| {
                let (rest, picked) = if dark {
                    (hexa(0xffffff28), hexa(0x84ccffbb))
                } else {
                    (hexa(0x12161f24), theme.sapphire_rim)
                };
                d.border_1().border_color(mix(rest, picked, sel))
            })
            .overflow_hidden();

        if sel > 0.001 && card_w >= 40.0 {
            let bar = if matte {
                theme.fg0.opacity(0.7)
            } else if dark {
                hexa(0x7cc6ffcc)
            } else {
                theme.sapphire_rim
            };
            let bar = fade(bar, sel);
            for at_left in [true, false] {
                let mut end_bar = div()
                    .absolute()
                    .top(px(height * 0.22))
                    .bottom(px(height * 0.22))
                    .w(px(3.0))
                    .rounded(px(2.0))
                    .bg(bar);
                end_bar = if at_left {
                    end_bar.left(px(3.0))
                } else {
                    end_bar.right(px(3.0))
                };
                card = card.child(end_bar);
            }
        }

        if card_w >= 52.0 {
            let tag_h = 20.0_f32;
            let tag_top = if tall {
                7.0
            } else {
                ((height - tag_h) * 0.5).max(2.0)
            };
            card = card.child(
                div()
                    .absolute()
                    .left(px(lerp(7.0, 11.0, sel)))
                    .top(px(tag_top))
                    .h(px(tag_h))
                    .max_w(px((card_w - 16.0).max(24.0)))
                    .px(px(6.0))
                    .rounded(px(5.0))
                    .when(!matte, |d| {
                        d.bg(if dark {
                            hexa(0x06080dc8)
                        } else {
                            hexa(0xffffffd8)
                        })
                        .border_1()
                        .border_color(if dark {
                            hexa(0xffffff20)
                        } else {
                            hexa(0x12161f1c)
                        })
                    })
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .font_family(display.clone())
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color({
                        let picked = if dark { hex(0xf2f6fc) } else { theme.fg0 };
                        if matte {
                            mix(theme.fg_mid, picked, sel)
                        } else {
                            picked
                        }
                    })
                    .child(format!("{:02}  {}", idx + 1, title)),
            );
        }
        if tall && card_w >= 96.0 {
            card = card.child(
                div()
                    .absolute()
                    .right(px(10.0))
                    .bottom(px(7.0))
                    .font_family(display)
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(quiet_label_color(theme))
                    .child(format!("{:.1}s", duration_secs)),
            );
        }
        card
    }
}

/// `color` with its alpha scaled by `amount`.
fn fade(color: Hsla, amount: f32) -> Hsla {
    if amount >= 1.0 {
        return color;
    }
    Hsla {
        a: color.a * amount.clamp(0.0, 1.0),
        ..color
    }
}

/// A picture layer clip: glass body, top highlight, trim grips, name and length.
/// The rim, grips and name ease when the clip is picked or let go.
/// The agent changed this clip since the person looked (or in the turn under review): an accent
/// line along its foot that eases in, and out once seen.
fn change_mark(layer: &TimelineLayer, left_px: f32, width_px: f32, theme: &KinoTheme) -> Tween {
    let accent = theme.accent;
    crate::motion::presence(
        SharedString::from(format!("layer-changed-{}", layer.id)),
        layer.changed,
        move |t| {
            div()
                .absolute()
                .left(px(left_px + 4.0))
                .bottom(px(1.0))
                .w(px((width_px - 8.0).max(2.0)))
                .h(px(2.0))
                .rounded(px(1.0))
                .opacity(t)
                .bg(accent)
        },
    )
}

fn render_layer_clip(
    layer: &TimelineLayer,
    left_px: f32,
    width_px: f32,
    height: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> impl IntoElement {
    let (layer, theme, fonts) = (layer.clone(), *theme, fonts.clone());
    let layer_id = layer.id.clone();
    crate::motion::tween_on(
        SharedString::from(format!("layer-sel-{layer_id}")),
        layer.selected,
        move |sel| {
            crate::motion::entrance(
                SharedString::from(format!("layer-in-{layer_id}")),
                layer_clip_at(&layer, left_px, width_px, height, &theme, &fonts, sel),
            )
            .rise(0.0)
            .duration(crate::motion::MotionSpec::ITEM_ENTER)
        },
    )
}

/// A picture layer clip at selection amount `sel` (0 = not selected, 1 = selected).
fn layer_clip_at(
    layer: &TimelineLayer,
    left_px: f32,
    width_px: f32,
    height: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    sel: f32,
) -> Div {
    let theme_copy = *theme;
    let dark = theme.mode == ThemeMode::Dark;
    let dur_secs = (layer.end_secs - layer.start_secs).max(0.1);
    let dur_label = format!("{dur_secs:.1}s");
    let matte = crate::theme::matte_look();
    let radius = if matte {
        5.0
    } else if height >= 36.0 {
        9.0_f32
    } else {
        8.0
    };

    let clip_canvas = canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 4.0 || h <= 4.0 {
                return;
            }
            if matte {
                // Flat clip: a quiet fill, brighter when selected, grips only when selected.
                let fill = mix(
                    theme_copy.fg0.opacity(0.07),
                    theme_copy.fg0.opacity(0.16),
                    sel,
                );
                window.paint_quad(PaintQuad {
                    bounds,
                    corner_radii: Corners::all(px(radius)),
                    background: fill.into(),
                    border_widths: Edges::all(px(0.0)),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
                if sel > 0.001 {
                    let grip_h = 12.0_f32.min(h - 10.0);
                    let grip_y = bounds.origin.y + px((h - grip_h) * 0.5);
                    for gx in [5.0_f32, (w - 7.0).max(5.0)] {
                        window.paint_quad(PaintQuad {
                            bounds: Bounds::new(
                                point(bounds.origin.x + px(gx), grip_y),
                                size(px(2.0), px(grip_h)),
                            ),
                            corner_radii: Corners::all(px(1.0)),
                            background: fade(theme_copy.fg0.opacity(0.7), sel).into(),
                            border_widths: Edges::all(px(0.0)),
                            border_color: transparent_black(),
                            border_style: BorderStyle::Solid,
                        });
                    }
                }
                return;
            }
            paint_optical_surface(
                bounds,
                radius,
                OpticalMaterial::LiquidGlass {
                    sheet: false,
                    over_stage: false,
                },
                false,
                &theme_copy,
                window,
            );
            // Top highlight
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(
                    point(bounds.origin.x + px(6.0), bounds.origin.y + px(0.5)),
                    size(px((w - 12.0).max(2.0)), px(1.5)),
                ),
                corner_radii: Corners::all(px(1.0)),
                background: if dark {
                    hexa(0xffffff40)
                } else {
                    hexa(0xffffffcc)
                }
                .into(),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });
            if sel > 0.001 {
                let rim = if dark {
                    hexa(0x84ccffcc)
                } else {
                    theme_copy.sapphire_rim
                };
                window.paint_quad(PaintQuad {
                    bounds,
                    corner_radii: Corners::all(px(radius)),
                    background: transparent_black().into(),
                    border_widths: Edges::all(px(1.3)),
                    border_color: fade(rim, sel),
                    border_style: BorderStyle::Solid,
                });
            }
            // Trim grips
            let (grip_rest, grip_picked) = if dark {
                (hexa(0xffffff34), hexa(0x9ed0ffcc))
            } else {
                (hexa(0x12161f3a), theme_copy.sapphire_rim)
            };
            let grip_col = mix(grip_rest, grip_picked, sel);
            let grip_h = 12.0_f32.min(h - 10.0);
            let grip_y = bounds.origin.y + px((h - grip_h) * 0.5);
            for gx in [5.0_f32, (w - 6.5).max(5.0)] {
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(
                        point(bounds.origin.x + px(gx), grip_y),
                        size(px(1.5), px(grip_h)),
                    ),
                    corner_radii: Corners::all(px(1.0)),
                    background: grip_col.into(),
                    border_widths: Edges::all(px(0.0)),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }
        },
    )
    .absolute()
    .inset_0();

    let mut clip = div()
        .absolute()
        .top(px(0.0))
        .left(px(left_px.max(0.0)))
        .w(px(width_px))
        .h(px(height))
        .rounded(px(radius))
        .pl(px(15.0))
        .pr(px(14.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .overflow_hidden()
        .when(layer.muted, |el| el.opacity(0.42))
        .child(clip_canvas)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .font_family(fonts.display.clone())
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(mix(
                    if dark { hex(0xd3dcea) } else { theme.fg_mid },
                    theme.fg0,
                    sel,
                ))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(layer.name.clone()),
        );

    if width_px >= 120.0 {
        clip = clip.child(
            div()
                .flex_shrink_0()
                .font_family(fonts.display.clone())
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(quiet_label_color(theme))
                .whitespace_nowrap()
                .child(dur_label),
        );
    }

    clip
}

/// Where a sound clip sits in its lane, in pixels.
#[derive(Clone, Copy)]
struct SoundClipBox {
    left_px: f32,
    width_px: f32,
    height: f32,
}

/// A sound clip: bars around a center line, colored by played, unplayed and locked beats. The
/// bars follow `wave` (the file's loudness over the shown part) once its peaks are kept.
fn render_sound_clip(
    layer: &TimelineLayer,
    clip: SoundClipBox,
    local_playhead_x: f32,
    local_lock_xs: Vec<f32>,
    wave: Option<Vec<f32>>,
    theme: &KinoTheme,
) -> impl IntoElement {
    let (layer, theme) = (layer.clone(), *theme);
    let layer_id = layer.id.clone();
    crate::motion::tween_on(
        SharedString::from(format!("sound-sel-{layer_id}")),
        layer.selected,
        move |sel| {
            crate::motion::entrance(
                SharedString::from(format!("sound-in-{layer_id}")),
                sound_clip_at(
                    &layer,
                    clip,
                    local_playhead_x,
                    local_lock_xs,
                    wave,
                    &theme,
                    sel,
                ),
            )
            .rise(0.0)
            .duration(crate::motion::MotionSpec::ITEM_ENTER)
        },
    )
}

/// A sound clip at selection amount `sel` (0 = not selected, 1 = selected).
fn sound_clip_at(
    layer: &TimelineLayer,
    SoundClipBox {
        left_px,
        width_px,
        height,
    }: SoundClipBox,
    local_playhead_x: f32,
    local_lock_xs: Vec<f32>,
    wave: Option<Vec<f32>>,
    theme: &KinoTheme,
    sel: f32,
) -> Div {
    let seed: u64 = layer.id.bytes().fold(0x9e37_79b9_u64, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(b as u64)
    });
    let dark = theme.mode == ThemeMode::Dark;

    let played_col: Hsla = if dark {
        hexa(0xe2eaf6aa)
    } else {
        hexa(0x1e2a3daa)
    };
    let unplayed_col: Hsla = if dark {
        hexa(0x6b788e55)
    } else {
        hexa(0x6b788e66)
    };
    let locked_peak_col: Hsla = if dark {
        hexa(0x58e4b5dd)
    } else {
        hexa(0x13885cdd)
    };
    let baseline_col: Hsla = if dark {
        hexa(0xffffff14)
    } else {
        hexa(0x12161f16)
    };
    let selected_bg: Hsla = if dark {
        hexa(0x84ccff12)
    } else {
        hexa(0x1b569810)
    };

    div()
        .absolute()
        .top(px(0.0))
        .left(px(left_px.max(0.0)))
        .w(px(width_px))
        .h(px(height))
        .rounded(px(9.0))
        .when(sel > 0.001, |el| el.bg(fade(selected_bg, sel)))
        .when(layer.muted, |el| el.opacity(0.38))
        .child(
            canvas(
                |_bounds, _window, _cx| (),
                move |bounds, (), window, _cx| {
                    let w = f32::from(bounds.size.width).max(8.0);
                    let h = f32::from(bounds.size.height).max(8.0);
                    let mid_y = bounds.origin.y + px(h * 0.5);

                    let mut base_pb = PathBuilder::stroke(px(1.0));
                    base_pb.move_to(point(bounds.origin.x, mid_y));
                    base_pb.line_to(point(bounds.origin.x + px(w), mid_y));
                    if let Ok(path) = base_pb.build() {
                        window.paint_path(path, baseline_col);
                    }

                    let step = 5.0_f32;
                    let count = ((w - 4.0) / step).clamp(4.0, 480.0) as usize;
                    let mut pb_played = PathBuilder::stroke(px(1.8));
                    let mut pb_unplayed = PathBuilder::stroke(px(1.8));
                    let mut pb_locked = PathBuilder::stroke(px(1.8));
                    let mut has_played = false;
                    let mut has_unplayed = false;
                    let mut has_locked = false;

                    for i in 0..count {
                        let local_x = 2.0 + i as f32 * step;
                        let x = bounds.origin.x + px(local_x);
                        let t = i as f32 / (count.max(1) as f32);
                        let pseudo = match &wave {
                            Some(wave) => crate::sound_waves::bar_level(wave, i, count),
                            None => {
                                let s = (seed.wrapping_add((i as u64).wrapping_mul(2654435761))
                                    >> 16) as f32;
                                ((s * 0.017).sin() * 0.5 + 0.5)
                                    * ((t * 19.0).sin().abs() * 0.65 + 0.35)
                            }
                        };
                        let near_lock = local_lock_xs.iter().any(|&lx| (lx - local_x).abs() <= 5.0);
                        let amp = if near_lock {
                            ((pseudo * 1.18).min(1.0) * (h * 0.34)).clamp(2.5, h * 0.36)
                        } else {
                            (pseudo * (h * 0.30)).clamp(1.5, h * 0.32)
                        };

                        if near_lock {
                            pb_locked.move_to(point(x, mid_y - px(amp)));
                            pb_locked.line_to(point(x, mid_y + px(amp)));
                            has_locked = true;
                        } else if local_x <= local_playhead_x {
                            pb_played.move_to(point(x, mid_y - px(amp)));
                            pb_played.line_to(point(x, mid_y + px(amp)));
                            has_played = true;
                        } else {
                            pb_unplayed.move_to(point(x, mid_y - px(amp)));
                            pb_unplayed.line_to(point(x, mid_y + px(amp)));
                            has_unplayed = true;
                        }
                    }

                    if has_unplayed && let Ok(path) = pb_unplayed.build() {
                        window.paint_path(path, unplayed_col);
                    }
                    if has_played && let Ok(path) = pb_played.build() {
                        window.paint_path(path, played_col);
                    }
                    if has_locked && let Ok(path) = pb_locked.build() {
                        window.paint_path(path, locked_peak_col);
                    }
                },
            )
            .size_full(),
        )
}

/// Small round control in the ruler's left corner (zoom and pan).
fn ruler_button(
    id: &'static str,
    label: &'static str,
    width: f32,
    height: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let dark = theme.mode == ThemeMode::Dark;
    let (bg, stroke) = if dark {
        (hexa(0xffffff0c), hexa(0xffffff1c))
    } else {
        (hexa(0x12161f0a), hexa(0x12161f1c))
    };
    let matte = crate::theme::matte_look();
    let (bg, stroke) = if matte {
        (transparent_black(), transparent_black())
    } else {
        (bg, stroke)
    };
    div()
        .id(id)
        .w(px(width))
        .h(px(height))
        .rounded(px(if matte { 6.0 } else { 999.0 }))
        .bg(bg)
        .border_1()
        .border_color(stroke)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(if matte { 14.0 } else { 12.0 }))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if matte { theme.fg1 } else { theme.fg_mid })
        .cursor_pointer()
        .child(crate::components::control_wash(999.0, false, theme))
        .child(label)
}

/// Quiet floating pill shown near the top-center of the timeline when items are actively selected.
fn render_selection_bar<F>(
    state: &AppState,
    track_left: f32,
    track_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> impl IntoElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let sel_layers: Vec<&TimelineLayer> = state.layers.iter().filter(|l| l.selected).collect();
    let sel_shots: Vec<_> = state.storyboard.iter().filter(|s| s.selected).collect();
    let total = sel_layers.len() + sel_shots.len();
    let label = if total == 1 {
        let raw = sel_layers
            .first()
            .map(|l| l.name.as_str())
            .or_else(|| sel_shots.first().map(|s| s.title.as_str()))
            .unwrap_or("1 selected");
        if raw.chars().count() > 18 {
            let head: String = raw.chars().take(17).collect();
            format!("{head}...")
        } else {
            raw.to_string()
        }
    } else {
        format!("{total} selected")
    };

    let t = state.playhead_secs;
    let can_split = sel_layers
        .iter()
        .any(|l| t > l.start_secs + 0.05 && t < l.end_secs - 0.05);
    let has_layers = !sel_layers.is_empty();
    let all_audio = has_layers && sel_layers.iter().all(|l| l.kind == LayerKind::Audio);
    let any_unmuted = sel_layers.iter().any(|l| !l.muted);
    let mute_label = match (all_audio, any_unmuted) {
        (true, true) => "Mute",
        (true, false) => "Unmute",
        (false, true) => "Hide",
        (false, false) => "Show",
    };

    let action = |id: &'static str, words: &'static str, ev: TimelineEvent, on_ev: F| {
        div()
            .id(id)
            .h(px(32.0))
            .px(px(9.0))
            .rounded(px(999.0))
            .flex()
            .items_center()
            .cursor_pointer()
            .text_color(theme.fg0)
            .whitespace_nowrap()
            .role(gpui::Role::Button)
            .aria_label(words)
            .child(crate::components::control_wash(999.0, false, theme))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| on_ev(ev.clone(), window, cx))
            .child(words)
    };

    let mut chip = liquid_chip(theme)
        .id("timeline-selection-bar")
        .role(gpui::Role::Group)
        .aria_label(format!("Timeline selection: {label}"))
        .h(px(32.0))
        .px(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .font_family(fonts.display.clone())
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg0)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(div().whitespace_nowrap().mr(px(2.0)).child(label));

    if can_split {
        chip = chip.child(action(
            "tl-sel-split",
            "Split",
            TimelineEvent::SplitSelected,
            on_event.clone(),
        ));
    }
    if has_layers {
        chip = chip.child(action(
            "tl-sel-mute",
            mute_label,
            TimelineEvent::ToggleMuteSelected,
            on_event.clone(),
        ));
    }
    chip = chip
        .child(action(
            "tl-sel-dup",
            "Duplicate",
            TimelineEvent::DuplicateSelected,
            on_event.clone(),
        ))
        .child(action(
            "tl-sel-ask",
            "Ask Agent",
            TimelineEvent::AskAgentAboutSelected,
            on_event.clone(),
        ))
        .child(action(
            "tl-sel-delete",
            "Delete",
            TimelineEvent::DeleteSelected,
            on_event.clone(),
        ))
        .child(action(
            "tl-sel-clear",
            "Clear",
            TimelineEvent::ClearSelection,
            on_event,
        ));

    let wrap = div()
        .absolute()
        .left(px(track_left))
        .top(px(2.0))
        .w(px(track_w))
        .flex()
        .justify_center()
        .child(chip);
    crate::motion::entrance("timeline-selection-bar-in", wrap)
        .rise(0.0)
        .duration(crate::motion::MotionSpec::ITEM_ENTER)
}

/// Compact floating right-click context menu anchored in window coordinates.
pub fn render_timeline_context_menu<F>(
    state: &AppState,
    menu: &TimelineContextMenu,
    window_w: f32,
    window_h: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> impl IntoElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let sel_layers: Vec<&TimelineLayer> = state.layers.iter().filter(|l| l.selected).collect();
    let has_layers = !sel_layers.is_empty();
    let has_shots = state.storyboard.iter().any(|s| s.selected);
    let any_selected = has_layers || has_shots;
    let t = state.playhead_secs;
    let can_split = sel_layers
        .iter()
        .any(|l| t > l.start_secs + 0.05 && t < l.end_secs - 0.05);
    let all_audio = has_layers && sel_layers.iter().all(|l| l.kind == LayerKind::Audio);
    let any_unmuted = sel_layers.iter().any(|l| !l.muted);
    let mute_label = match (all_audio, any_unmuted) {
        (true, true) => "Mute",
        (true, false) => "Unmute",
        (false, true) => "Hide",
        (false, false) => "Show",
    };

    let item_count = if any_selected {
        3 + usize::from(can_split) + usize::from(has_layers)
    } else {
        1
    };
    let menu_w = 188.0_f32;
    let menu_h = (item_count as f32) * 34.0 + 8.0;
    let left = menu.pos_x.clamp(8.0, (window_w - menu_w - 8.0).max(8.0));
    let top = if menu.pos_y + menu_h + 8.0 > window_h {
        (menu.pos_y - menu_h).max(8.0)
    } else {
        menu.pos_y.max(8.0)
    };

    let item = |id: &'static str,
                words: &'static str,
                hint: &'static str,
                color: Hsla,
                ev: TimelineEvent,
                on_ev: F| {
        div()
            .id(id)
            .relative()
            .w_full()
            .h(px(32.0))
            .px(px(10.0))
            .rounded(px(6.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .font_family(fonts.display.clone())
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color)
            .child(crate::components::control_wash(6.0, false, theme))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| on_ev(ev.clone(), window, cx))
            .child(words)
            .child(
                div()
                    .font_family(fonts.mono.clone())
                    .text_size(px(12.0))
                    .text_color(theme.fg2)
                    .child(hint),
            )
    };

    let mut panel = crate::components::liquid_glass_sheet(theme, 10.0)
        .id("timeline-context-menu")
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(menu_w))
        .p(px(4.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

    if any_selected {
        if can_split {
            panel = panel.child(item(
                "tl-ctx-split",
                "Split",
                "S",
                theme.fg0,
                TimelineEvent::SplitSelected,
                on_event.clone(),
            ));
        }
        if has_layers {
            panel = panel.child(item(
                "tl-ctx-mute",
                mute_label,
                "M",
                theme.fg0,
                TimelineEvent::ToggleMuteSelected,
                on_event.clone(),
            ));
        }
        panel = panel
            .child(item(
                "tl-ctx-dup",
                "Duplicate",
                "Cmd+D",
                theme.fg0,
                TimelineEvent::DuplicateSelected,
                on_event.clone(),
            ))
            .child(item(
                "tl-ctx-ask",
                "Ask Agent",
                "",
                theme.fg0,
                TimelineEvent::AskAgentAboutSelected,
                on_event.clone(),
            ))
            .child(item(
                "tl-ctx-del",
                "Delete",
                "Del",
                theme.err,
                TimelineEvent::DeleteSelected,
                on_event.clone(),
            ));
    } else {
        panel = panel.child(
            div()
                .relative()
                .px(px(10.0))
                .py(px(6.0))
                .text_size(px(12.0))
                .text_color(theme.fg2)
                .child("No clip selected"),
        );
    }

    let on_close_l = on_event.clone();
    let on_close_r = on_event;
    div()
        .id("timeline-context-menu-scrim")
        .absolute()
        .inset_0()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_close_l(TimelineEvent::CloseContextMenu, window, cx);
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
            on_close_r(TimelineEvent::CloseContextMenu, window, cx);
            cx.stop_propagation();
        })
        .child(panel)
}

const POINTED_RANGE_CHIP_W: f32 = 224.0;

/// The pointed range on the ruler: a tinted band over the stretch, and a chip with its times,
/// Note and Clear.
#[allow(clippy::too_many_arguments)]
fn render_pointed_range<F>(
    start: f64,
    end: f64,
    view_start: f64,
    view_dur: f64,
    track_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> impl IntoElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let to_x = |t: f64| (((t - view_start) / view_dur) as f32 * track_w).clamp(0.0, track_w);
    let (left, right) = (to_x(start), to_x(end));
    let width = (right - left).max(2.0);
    let label = range_label(start, end);
    let chip_w = POINTED_RANGE_CHIP_W;
    let chip_left = ((left + right) * 0.5 - chip_w * 0.5).clamp(0.0, (track_w - chip_w).max(0.0));
    let on_note = on_event.clone();
    let on_clear = on_event;
    let action = |id: &'static str, words: &'static str| {
        div()
            .id(id)
            .h(px(32.0))
            .px(px(9.0))
            .rounded(px(999.0))
            .flex()
            .items_center()
            .cursor_pointer()
            .text_color(theme.fg0)
            .role(gpui::Role::Button)
            .aria_label(words)
            .child(crate::components::control_wash(999.0, false, theme))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(words)
    };
    let band = div()
        .absolute()
        .left(px(left))
        .top(px(34.0))
        .bottom(px(0.0))
        .w(px(width))
        .bg(theme.accent.opacity(0.16))
        .border_l_1()
        .border_r_1()
        .border_color(theme.accent.opacity(0.7));
    let chip = liquid_chip(theme)
        .id("timeline-pointed-range")
        .role(gpui::Role::Group)
        .aria_label(format!("Selected range {label}"))
        .absolute()
        .left(px(chip_left))
        .top(px(2.0))
        .h(px(32.0))
        .px(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .font_family(fonts.display.clone())
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg0)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(div().whitespace_nowrap().mr(px(2.0)).child(label))
        .child(
            action("timeline-range-note", "Note").on_click(move |_, window, cx| {
                on_note(TimelineEvent::NoteRange, window, cx);
            }),
        )
        .child(
            action("timeline-range-clear", "Clear").on_click(move |_, window, cx| {
                on_clear(TimelineEvent::ClearRange, window, cx);
            }),
        );
    crate::motion::entrance(
        "timeline-pointed-range-in",
        div().absolute().inset_0().child(band).child(chip),
    )
    .rise(0.0)
    .duration(crate::motion::MotionSpec::ITEM_ENTER)
}

/// The solid opaque pill the pointed range and selection bar sit on.
fn liquid_chip(theme: &KinoTheme) -> Div {
    let fill = if crate::theme::matte_look() {
        theme.bg2
    } else {
        theme.bg1
    };
    div()
        .rounded(px(999.0))
        .bg(fill)
        .shadow_sm()
        .border_1()
        .border_color(theme.accent.opacity(0.62))
}

#[allow(clippy::too_many_arguments)]
fn render_timeline_ruler<F>(
    state: &AppState,
    pad: f32,
    track_left: f32,
    track_w: f32,
    view_start: f64,
    view_dur: f64,
    playhead_x: f32,
    decision_span: Option<(f32, f32)>,
    zoom: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let dark = theme.mode == ThemeMode::Dark;
    let step = choose_tick_step(view_dur, track_w);
    let view_end = view_start + view_dur;
    let ruler_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let ruler_bounds_click = Arc::clone(&ruler_bounds);
    let ruler_bounds_drag = Arc::clone(&ruler_bounds);
    let on_seek = on_event.clone();
    let on_point = on_event.clone();

    // Matte look: the playhead is a small solid head, the time is read in the play bar.
    let matte = crate::theme::matte_look();
    let pill_w = if matte { 11.0_f32 } else { 72.0 };
    let pill_left = (playhead_x - pill_w * 0.5).clamp(0.0, (track_w - pill_w).max(0.0));
    let pill_right = pill_left + pill_w;

    let mut lane = div()
        .id("timeline-ruler-lane")
        .w(px(track_w))
        .h_full()
        .flex_shrink_0()
        .relative()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let t = scrub_time_from_click(ev, &ruler_bounds_click, view_start, view_dur, track_w);
            RULER_PRESS.with(|press| press.set(Some((f32::from(ev.position.x), t))));
            on_seek(TimelineEvent::SeekTo(t), window, cx);
        })
        // Dragging along the ruler points at a stretch of time for a note.
        .on_mouse_move(move |ev, window, cx| {
            let Some(press) = RULER_PRESS.with(|press| press.get()) else {
                return;
            };
            if ev.pressed_button != Some(MouseButton::Left) {
                RULER_PRESS.with(|press| press.set(None));
                return;
            }
            let x = f32::from(ev.position.x);
            let t = time_at_x(x, &ruler_bounds_drag, view_start, view_dur, track_w);
            if let Some((start, end)) = dragged_range(press, x, t) {
                on_point(TimelineEvent::PointRange(start, end), window, cx);
            }
        })
        .on_mouse_up(MouseButton::Left, |_, _, _| {
            RULER_PRESS.with(|press| press.set(None));
        })
        .child(bounds_tracker(ruler_bounds));

    // "N new" and zoomed pan/Fit controls sit at the right end; tick labels under them fade.
    let zoomed = zoom > 1.05;
    let unread = state.unread_changes_count;
    let new_chip_w = if unread > 0 { 66.0_f32 } else { 0.0 };
    let pan_controls_w = if zoomed { 112.0_f32 } else { 0.0 };
    let right_reserved_w =
        new_chip_w + if unread > 0 && zoomed { 8.0 } else { 0.0 } + pan_controls_w;
    let range_chip_span = state.pointed_range.map(|(rs, re)| {
        let to_x =
            |time: f64| (((time - view_start) / view_dur) as f32 * track_w).clamp(0.0, track_w);
        let (rl, rr) = (to_x(rs), to_x(re));
        let cl = ((rl + rr) * 0.5 - POINTED_RANGE_CHIP_W * 0.5)
            .clamp(0.0, (track_w - POINTED_RANGE_CHIP_W).max(0.0));
        (cl, cl + POINTED_RANGE_CHIP_W)
    });

    let label_color = if dark { hex(0x7c8aa2) } else { theme.fg2 };
    let major_tick = if dark {
        hexa(0xffffff30)
    } else {
        hexa(0x12161f38)
    };
    let minor_tick = if dark {
        hexa(0xffffff14)
    } else {
        hexa(0x12161f1c)
    };

    let half = step * 0.5;
    let mut t = (view_start / half).ceil() * half;
    let mut last_label_right = -100.0_f32;
    while t <= view_end + 1e-6 {
        let x = (((t - view_start) / view_dur) as f32 * track_w).clamp(0.0, track_w - 1.0);
        let is_major = ((t / step).round() * step - t).abs() < 1e-6;
        lane = lane.child(
            div()
                .absolute()
                .left(px(x))
                .top(px(34.0))
                .w(px(1.0))
                .h(px(if is_major { 6.0 } else { 3.0 }))
                .bg(if is_major { major_tick } else { minor_tick }),
        );
        if is_major {
            let label = format_ruler_tick(t, step);
            let label_w_est = if step < 0.5 {
                44.0_f32
            } else if step < 1.0 {
                38.0_f32
            } else {
                34.0_f32
            };
            let flush_right = x + label_w_est > track_w;
            let label_left = if flush_right {
                (track_w - label_w_est).max(0.0)
            } else {
                x
            };
            let label_right = label_left + label_w_est;
            // Omit a right-edge timestamp if it would crowd the previous timestamp (< 44px gap),
            // and never overlap two regular timestamps.
            let min_gap = if flush_right { 44.0 } else { 12.0 };
            if label_left - last_label_right >= min_gap {
                // In the matte look the playhead head sits below the tick numbers, so no label hides.
                // A label fades out as the playhead pill, right-side chips, or pointed-range chip
                // come within 12 px, instead of popping away abruptly.
                let from_pill = if matte {
                    12.0
                } else {
                    (label_left - (pill_right + 6.0)).max((pill_left - 6.0) - label_right)
                };
                let from_right = if right_reserved_w > 0.0 {
                    (track_w - right_reserved_w - 8.0) - label_right
                } else {
                    12.0
                };
                let from_range = match range_chip_span {
                    Some((rl, rr)) => (label_left - (rr + 6.0)).max((rl - 6.0) - label_right),
                    None => 12.0,
                };
                let shown = (from_pill.min(from_right).min(from_range) / 12.0).clamp(0.0, 1.0);
                if shown > 0.01 {
                    let mut el = div()
                        .absolute()
                        .opacity(shown)
                        .top(px(5.0))
                        .font_family(fonts.display.clone())
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(label_color)
                        .whitespace_nowrap()
                        .child(label);
                    el = if flush_right {
                        el.right(px(0.0))
                    } else {
                        el.left(px(label_left))
                    };
                    lane = lane.child(el);
                    last_label_right = label_right;
                }
            }
        }
        t += half;
    }

    // Locked beats: a pill per beat at the foot of the ruler, over its guide line.
    let lock_w = if matte { 14.0_f32 } else { 62.0 };
    let mut lock_spans: Vec<(f32, f32)> = Vec::new();
    for (bidx, &beat_t) in state.locked_beats.iter().enumerate() {
        if beat_t < view_start || beat_t > view_end {
            continue;
        }
        let bx = ((beat_t - view_start) / view_dur) as f32 * track_w;
        let left = (bx - lock_w * 0.5).clamp(0.0, (track_w - lock_w).max(0.0));
        if lock_spans
            .iter()
            .any(|&(l, r)| left < r + 3.0 && left + lock_w > l - 3.0)
        {
            continue;
        }
        lock_spans.push((left, left + lock_w));
        // A newly locked beat (or one scrolled into view) fades in, keyed by its time.
        let arrive = ("ruler-lock-in", (beat_t * 1000.0).round().max(0.0) as usize);
        if matte {
            // A locked beat is its mark on the guide line: no pill, the ruler gives the time.
            lane = lane.child(
                crate::motion::entrance(
                    arrive,
                    div()
                        .id(("ruler-lock-pill", bidx))
                        .absolute()
                        .left(px(left))
                        .top(px(36.0))
                        .w(px(lock_w))
                        .h(px(14.0))
                        .bg(panel_fill(theme))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(lock_clamp_mark(theme.ok, true)),
                )
                .rise(0.0)
                .duration(crate::motion::MotionSpec::ITEM_ENTER),
            );
            continue;
        }
        lane = lane.child(
            crate::motion::entrance(
                arrive,
                div()
                    .id(("ruler-lock-pill", bidx))
                    .absolute()
                    .left(px(left))
                    .top(px(33.0))
                    .w(px(lock_w))
                    .h(px(20.0))
                    .rounded(px(999.0))
                    .bg(if dark {
                        hexa(0x0e3328e6)
                    } else {
                        hex(0xd9f5ea)
                    })
                    .border_1()
                    .border_color(if dark {
                        hexa(0x5ce8b9aa)
                    } else {
                        hexa(0x13885c88)
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(3.0))
                    .font_family(fonts.display.clone())
                    .text_size(px(12.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if dark { hex(0xebfff8) } else { hex(0x0b5c3e) })
                    .child(lock_clamp_mark(
                        if dark { hex(0xebfff8) } else { hex(0x0b5c3e) },
                        true,
                    ))
                    .child(format_short_time(beat_t)),
            )
            .rise(0.0)
            .duration(crate::motion::MotionSpec::ITEM_ENTER),
        );
    }

    // Frames the agent rendered to look at: a short tick at the foot of the ruler.
    for &look_t in &state.looked_times {
        if look_t < view_start || look_t > view_end {
            continue;
        }
        let lx = ((look_t - view_start) / view_dur) as f32 * track_w;
        lane = lane.child(
            crate::motion::entrance(
                ("ruler-look-in", (look_t * 1000.0).round().max(0.0) as usize),
                div()
                    .absolute()
                    .left(px((lx - 1.0).max(0.0)))
                    .bottom(px(0.0))
                    .w(px(2.0))
                    .h(px(8.0))
                    .rounded(px(1.0))
                    .bg(theme.fg2),
            )
            .rise(0.0)
            .duration(crate::motion::MotionSpec::ITEM_ENTER),
        );
    }

    if let Some((span_left, span_w)) = decision_span {
        lane = lane.child(
            div()
                .absolute()
                .left(px(span_left))
                .bottom(px(0.0))
                .w(px(span_w))
                .h(px(3.0))
                .rounded(px(2.0))
                .bg(theme.accent),
        );
    }

    // Kept in the tree at zero so the chip can ease in and out.
    let on_seen = on_event.clone();
    let chip_theme = *theme;
    let chip_font = fonts.display.clone();
    lane = lane.child(crate::motion::presence_keep(
        "timeline-new-chip",
        (unread > 0).then_some(unread),
        move |unread, t| {
            let theme = &chip_theme;
            let mat = OpticalMaterial::AuroFlow(CrystalTone::Sapphire);
            div()
                .id("timeline-mark-seen")
                .absolute()
                .right(px(0.0))
                .top(px(7.0))
                .opacity(t)
                .h(px(24.0))
                .px(px(10.0))
                .rounded(px(999.0))
                .font_family(chip_font)
                .text_color(theme.sapphire_ink)
                .text_size(px(12.0))
                .font_weight(FontWeight::BOLD)
                .flex()
                .items_center()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    on_seen(TimelineEvent::MarkSeen, window, cx);
                })
                .when(!matte, |d| {
                    d.child(optical_surface_backdrop(mat, 999.0, theme))
                })
                .when(matte, |d| d.text_color(theme.accent))
                .child(crate::components::control_wash(999.0, !matte, theme))
                .child(crate::motion::text_swap(
                    "timeline-new-words",
                    format!("{unread} new"),
                ))
        },
    ));

    // Playhead: needle below the pill, timecode pill on top.
    // Hide the matte playhead cap when covered by the pointed-range chip so they never collide.
    let needle = if dark {
        hexa(0xffffffdd)
    } else {
        hexa(0x1b5698ee)
    };
    let tc_text = format_timecode(state.playhead_secs, state.project.fps);
    let needle = if matte { theme.fg0 } else { needle };
    let cap_covered_by_range =
        range_chip_span.is_some_and(|(rl, rr)| playhead_x >= rl - 8.0 && playhead_x <= rr + 8.0);
    let needle_top = if !matte || cap_covered_by_range {
        34.0
    } else {
        30.0
    };
    lane = lane.child(
        div()
            .absolute()
            .left(px(playhead_x))
            .top(px(needle_top))
            .bottom(px(0.0))
            .w(px(1.5))
            .bg(needle),
    );
    if matte {
        if !cap_covered_by_range {
            lane = lane.child(
                div()
                    .absolute()
                    .left(px(playhead_x + 0.75 - pill_w * 0.5))
                    .top(px(23.0))
                    .w(px(pill_w))
                    .h(px(10.0))
                    .rounded(px(3.0))
                    .bg(theme.fg0),
            );
        }
    } else {
        lane = lane.child(
            div()
                .absolute()
                .left(px(pill_left))
                .top(px(11.0))
                .w(px(pill_w))
                .h(px(23.0))
                .rounded(px(999.0))
                .bg(if dark { hex(0x2458a0) } else { hex(0x1b5698) })
                .border_1()
                .border_color(if dark {
                    hexa(0xc6e6ffee)
                } else {
                    hexa(0xffffffaa)
                })
                .flex()
                .items_center()
                .justify_center()
                .font_family(fonts.display.clone())
                .text_size(px(12.0))
                .font_weight(FontWeight::BOLD)
                .text_color(hex(0xffffff))
                .whitespace_nowrap()
                .child(tc_text),
        );
    }

    // The pointed range sits over the ticks and the playhead, so its chip stays readable.
    if let Some((start, end)) = state.pointed_range {
        lane = lane.child(render_pointed_range(
            start,
            end,
            view_start,
            view_dur,
            track_w,
            theme,
            fonts,
            on_event.clone(),
        ));
    }

    // Pan and Fit appear at full 32px height on the right of the ruler while zoomed in.
    {
        let on_pan_l = on_event.clone();
        let on_pan_r = on_event.clone();
        let on_fit = on_event.clone();
        let pan_step = (state.project.duration_secs / (zoom.max(1.0) as f64) * 0.35).max(0.25);
        let theme = *theme;
        let pan_right = if unread > 0 { new_chip_w + 8.0 } else { 0.0 };
        lane = lane.child(crate::motion::presence(
            "timeline-pan-row",
            zoomed,
            move |t| {
                let theme = &theme;
                div()
                    .absolute()
                    .right(px(pan_right))
                    .top(px(2.0))
                    .h(px(32.0))
                    .opacity(t)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        ruler_button("timeline-pan-left", "‹", 32.0, 32.0, theme).on_click(
                            move |_, window, cx| {
                                on_pan_l(TimelineEvent::PanBy(-pan_step), window, cx);
                            },
                        ),
                    )
                    .child(
                        ruler_button("timeline-zoom-fit", "Fit", 42.0, 32.0, theme).on_click(
                            move |_, window, cx| {
                                on_fit(TimelineEvent::ZoomFit, window, cx);
                            },
                        ),
                    )
                    .child(
                        ruler_button("timeline-pan-right", "›", 32.0, 32.0, theme).on_click(
                            move |_, window, cx| {
                                on_pan_r(TimelineEvent::PanBy(pan_step), window, cx);
                            },
                        ),
                    )
            },
        ));
    }

    // Left corner: zoom controls aligned with the ruler timestamp baseline.
    let on_out = on_event.clone();
    let on_in = on_event;
    let corner = div()
        .w(px(track_left))
        .h_full()
        .flex_shrink_0()
        .pl(px((pad - 6.0).max(6.0)))
        .pt(px(0.0))
        .flex()
        .flex_row()
        .items_start()
        .gap(px(3.0))
        .child({
            let theme = *theme;
            crate::motion::tween_on("timeline-zoom-out-dim", zoomed, move |t| {
                ruler_button("timeline-zoom-out", "-", 32.0, 32.0, &theme)
                    .when(t < 1.0, |el| el.opacity(lerp(0.45, 1.0, t)))
                    .on_click(move |_, window, cx| {
                        on_out(TimelineEvent::ZoomOut, window, cx);
                    })
            })
        })
        .child(
            ruler_button("timeline-zoom-in", "+", 32.0, 32.0, theme).on_click(
                move |_, window, cx| {
                    on_in(TimelineEvent::ZoomIn, window, cx);
                },
            ),
        );

    div()
        .w_full()
        .h(px(RULER_H))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .child(corner)
        .child(lane)
}

// ============================================================================
// Folded compact shot strip mode (when full timeline is collapsed)
// ============================================================================

fn render_shot_strip<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let duration = state.project.duration_secs.max(0.1);
    let inner_w = (available_w - 2.0).max(120.0);
    let playhead_ratio = (state.playhead_secs / duration).clamp(0.0, 1.0) as f32;
    let playhead_x = (playhead_ratio * inner_w).clamp(0.0, (inner_w - 2.0).max(0.0));
    let decision_span = active_decision_span(state, 0.0, duration, inner_w);

    let mut shots_row = div()
        .w_full()
        .h(px(28.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(3.0))
        .px(px(3.0))
        .overflow_hidden();

    let clip_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };

    if state.storyboard.is_empty() {
        let empty_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
        let empty_bounds_click = Arc::clone(&empty_bounds);
        let on_empty = on_event.clone();
        shots_row = shots_row.child(
            div()
                .id("shot-strip-empty-row")
                .flex_1()
                .h(px(24.0))
                .px(px(10.0))
                .rounded(px(7.0))
                .relative()
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(theme.fg_mid)
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    let t = scrub_time_from_click(ev, &empty_bounds_click, 0.0, duration, inner_w);
                    on_empty(TimelineEvent::SeekTo(t), window, cx);
                })
                .child(bounds_tracker(empty_bounds))
                .child(optical_surface_backdrop(clip_mat, 7.0, theme))
                .child(state.project.title.clone())
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(12.0))
                        .text_color(theme.fg1)
                        .child(format_short_time(state.project.duration_secs)),
                ),
        );
    } else {
        let total_secs: f64 = state
            .storyboard
            .iter()
            .map(|s| s.duration_secs.max(0.1))
            .sum::<f64>()
            .max(0.1);

        let mut cursor = 0.0_f64;
        for (idx, shot) in state.storyboard.iter().enumerate() {
            let seg_w = ((shot.duration_secs.max(0.1) / total_secs) as f32 * inner_w).max(36.0);
            let selected = shot.selected;
            let shot_start = cursor;
            cursor += shot.duration_secs.max(0.1);
            let on_shot = on_event.clone();
            let shot_id = shot.id.clone();
            let title = shot.title.clone();
            let theme = *theme;
            let matte = crate::theme::matte_look();

            shots_row = shots_row.child(crate::motion::tween_on(
                SharedString::from(format!("shot-strip-sel-{}", shot.id)),
                selected,
                move |sel| {
                    let theme = &theme;
                    div()
                        .id(SharedString::from(format!("shot-strip-{shot_id}")))
                        .w(px(seg_w))
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(7.0))
                        .relative()
                        // The rim is always drawn over the chip and fades in, so picking a
                        // shot never shifts its words by a border's width.
                        .when(!matte, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(fade(theme.sapphire_rim, sel)),
                            )
                        })
                        .when(sel > 0.001 && matte, |el| {
                            el.rounded(px(5.0)).bg(theme.fg0.opacity(0.15 * sel))
                        })
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .cursor_pointer()
                        .on_click(move |ev, window, cx| {
                            on_shot(
                                TimelineEvent::SelectShot {
                                    idx,
                                    toggle: ev.modifiers().platform || ev.modifiers().control,
                                    range: ev.modifiers().shift,
                                },
                                window,
                                cx,
                            );
                            on_shot(TimelineEvent::SeekTo(shot_start.min(duration)), window, cx);
                        })
                        .child(optical_surface_backdrop(clip_mat, 7.0, theme))
                        .child(crate::components::control_wash(7.0, true, theme))
                        .child(
                            div()
                                .w_full()
                                .text_size(px(12.0))
                                .text_color(mix(theme.fg_mid, theme.fg0, sel))
                                .child(crate::components::steady_weight(
                                    crate::components::picked_weight(
                                        sel,
                                        (FontWeight::MEDIUM, FontWeight::SEMIBOLD),
                                    ),
                                    FontWeight::SEMIBOLD,
                                    move || {
                                        div()
                                            .w_full()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(title.clone())
                                    },
                                )),
                        )
                },
            ));
        }
    }

    // Scrubbing lives on the audio waveform lane only (NOT the parent of shot buttons) so
    // clicking a shot cleanly jumps once to `shot_start` with zero double-jump.
    let audio_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let audio_bounds_click = Arc::clone(&audio_bounds);

    let played_col = match theme.mode {
        ThemeMode::Dark => hexa(0xe2eaf6aa),
        ThemeMode::Light => hexa(0x1e2a3daa),
    };
    let unplayed_col = match theme.mode {
        ThemeMode::Dark => hexa(0x6b788e55),
        ThemeMode::Light => hexa(0x6b788e66),
    };
    let audio_lane = div()
        .id("shot-strip-audio-scrub")
        .w_full()
        .h(px(18.0))
        .relative()
        .overflow_hidden()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let t = scrub_time_from_click(ev, &audio_bounds_click, 0.0, duration, inner_w);
            on_event(TimelineEvent::SeekTo(t), window, cx);
        })
        .child(bounds_tracker(audio_bounds))
        .child(
            canvas(
                |_bounds, _window, _cx| (),
                move |bounds, (), window, _cx| {
                    let w = f32::from(bounds.size.width).max(16.0);
                    let h = f32::from(bounds.size.height).max(8.0);
                    let mid_y = bounds.origin.y + px(h * 0.5);
                    let span = (w - 8.0).max(8.0);
                    let count = (span / 3.0).clamp(10.0, 640.0) as usize;
                    let step = span / (count.max(1) as f32);
                    let mut pb_played = PathBuilder::stroke(px(1.5));
                    let mut pb_unplayed = PathBuilder::stroke(px(1.5));
                    let mut has_p = false;
                    let mut has_u = false;
                    for i in 0..count {
                        let lx = 4.0 + i as f32 * step;
                        let x = bounds.origin.x + px(lx);
                        let t = i as f32 / (count.max(1) as f32);
                        let amp = (((t * 23.0).sin().abs() * 0.7 + 0.3) * (h * 0.34))
                            .clamp(1.2, h * 0.38);
                        if lx <= playhead_x {
                            pb_played.move_to(point(x, mid_y - px(amp)));
                            pb_played.line_to(point(x, mid_y + px(amp)));
                            has_p = true;
                        } else {
                            pb_unplayed.move_to(point(x, mid_y - px(amp)));
                            pb_unplayed.line_to(point(x, mid_y + px(amp)));
                            has_u = true;
                        }
                    }
                    if has_u && let Ok(path) = pb_unplayed.build() {
                        window.paint_path(path, unplayed_col);
                    }
                    if has_p && let Ok(path) = pb_played.build() {
                        window.paint_path(path, played_col);
                    }
                },
            )
            .size_full(),
        );

    let mut strip = machined_well(theme, 14.0)
        .w_full()
        .py(px(2.0))
        .relative()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(shots_row)
        .child(audio_lane);

    if let Some((span_left, span_w)) = decision_span {
        strip = strip.child(
            div()
                .absolute()
                .left(px(span_left))
                .top(px(0.0))
                .w(px(span_w))
                .h(px(3.0))
                .bg(theme.accent),
        );
    }

    strip.child(playhead_line(playhead_x, theme))
}

fn playhead_line(playhead_x: f32, theme: &KinoTheme) -> Div {
    let needle = if crate::theme::matte_look() {
        theme.fg0
    } else if theme.mode == ThemeMode::Dark {
        hexa(0xffffffdd)
    } else {
        hexa(0x1b5698ee)
    };
    div()
        .absolute()
        .left(px(playhead_x))
        .top(px(0.0))
        .bottom(px(0.0))
        .w(px(1.5))
        .bg(needle)
}

fn active_decision_span(
    state: &AppState,
    view_start: f64,
    view_dur: f64,
    track_w: f32,
) -> Option<(f32, f32)> {
    let decision = state.decision.as_ref()?;
    let start = decision.span_start_secs?;
    let end = decision.span_end_secs?;
    if end <= start {
        return None;
    }
    let left = (((start - view_start) / view_dur).clamp(0.0, 1.0) as f32) * track_w;
    let right = (((end - view_start) / view_dur).clamp(0.0, 1.0) as f32) * track_w;
    Some((left, (right - left).max(6.0)))
}

fn choose_tick_step(duration: f64, track_w: f32) -> f64 {
    let target_ticks = (track_w / 78.0).clamp(2.0, 12.0) as f64;
    let raw_step = duration / target_ticks;
    const CANDIDATES: [f64; 10] = [0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0];
    CANDIDATES
        .iter()
        .copied()
        .find(|&step| step >= raw_step)
        .unwrap_or(120.0)
}

/// Formats a major ruler tick label without rounding distinct sub-second ticks onto the same text.
fn format_ruler_tick(t: f64, step: f64) -> String {
    if step < 1.0 {
        if (step * 10.0).fract().abs() > 1e-6 {
            format!("{t:.2}s")
        } else {
            format!("{t:.1}s")
        }
    } else {
        format_short_time(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsecond_ruler_ticks_never_emit_duplicate_labels() {
        for (dur, track_w) in [
            (1.0, 600.0),
            (3.0, 620.0),
            (3.0, 900.0),
            (4.0, 700.0),
            (5.0, 900.0),
            (18.0, 700.0),
        ] {
            let step = choose_tick_step(dur, track_w);
            let mut labels = Vec::new();
            let mut t = 0.0_f64;
            while t <= dur + 1e-6 {
                labels.push(format_ruler_tick(t, step));
                t += step;
            }
            let unique: std::collections::HashSet<&str> =
                labels.iter().map(String::as_str).collect();
            assert_eq!(
                unique.len(),
                labels.len(),
                "duplicate ruler tick labels for dur={dur} step={step}: {labels:?}"
            );
        }
        assert_eq!(format_ruler_tick(0.5, 0.5), "0.5s");
        assert_eq!(format_ruler_tick(0.25, 0.25), "0.25s");
        assert_eq!(format_ruler_tick(4.0, 2.0), "0:04");
    }

    #[test]
    fn a_ruler_drag_points_at_a_range_and_a_click_does_not() {
        // A few pixels is still a click (it seeks); farther is a range, in either direction.
        assert_eq!(dragged_range((100.0, 2.0), 102.0, 2.1), None);
        assert_eq!(dragged_range((100.0, 3.4), 40.0, 2.1), Some((2.1, 3.4)));
        assert_eq!(range_label(2.1, 3.4), "2.1 to 3.4 s");
    }

    #[test]
    fn tick_step_and_decision_span_math() {
        assert_eq!(choose_tick_step(1.0, 600.0), 0.25);
        assert_eq!(choose_tick_step(18.0, 600.0), 5.0);
        assert_eq!(choose_tick_step(120.0, 600.0), 30.0);

        let state = AppState::demo_decision_try();
        let (left, width) = active_decision_span(&state, 0.0, 18.0, 720.0).expect("span present");
        assert!((left - 0.0).abs() < 1e-3);
        assert!((width - 180.0).abs() < 1e-3);

        // Overlapping layers go to separate lanes; a later layer takes the first lane that is free.
        let lanes = pack_lanes(&[(0.0, 4.5), (2.0, 8.5), (4.0, 14.5), (9.0, 18.0)]);
        assert_eq!(lanes, vec![vec![0, 3], vec![1], vec![2]]);
        // Rows shrink a density step at a time until they fit.
        use RowGroup::{Film, Lanes, Sounds};
        assert_eq!(plan_rows(216.0, &[Film, Lanes(1), Sounds(1)]).lane_h, 44.0);
        assert_eq!(plan_rows(216.0, &[Lanes(4), Sounds(1)]).lane_h, 36.0);
        // The tightest step still shows a film row, four layer lanes and the sound row.
        let tight = plan_rows(184.0, &[Film, Lanes(4), Sounds(1)]);
        assert_eq!(tight.lane_h, 24.0);
        assert!(tight.total(&[Film, Lanes(4), Sounds(1)]) <= 184.0);
        // Voice, captions and music rows take room only when they are shown.
        let more = [Film, Lanes(1), Lanes(1), Lanes(1), Sounds(1), Sounds(1)];
        assert!(plan_rows(216.0, &more).lane_h < 44.0);

        let (start, dur) = visible_time_window(20.0, 10.0, 2.0);
        assert!((start - 5.0).abs() < 1e-6);
        assert!((dur - 10.0).abs() < 1e-6);
    }
}
