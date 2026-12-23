//! The timeline under the stage: a ruler, the shots with their own pictures, one row each for the
//! captions, the moves and the sounds, and the whole film as a strip at the foot. Folded, only the
//! strip is left.
//!
//! What is seen is listed once a frame and painted by `timeline_paint`; what the pointer meets
//! are clear boxes over it. `timeline_glide` says where everything is while it moves.

use std::rc::Rc;

use gpui::{
    AnyElement, App, BorderStyle, Bounds, Corners, Div, FontWeight, Hsla, MouseButton,
    MouseDownEvent, Pixels, SharedString, Stateful, Window, canvas, div, point, prelude::*, px,
};

use crate::cinema;
use crate::lanes::LaneBlock;
use crate::motion::mix;
use crate::reach::Reach;
use crate::stage_film::{FilmBlocks, film_strip};
use crate::state::{AppState, LayerKind, StoryboardShot, TimelineLayer, format_short_time};
use crate::theme::{BundledFonts, KinoTheme, hexa};
use crate::timeline_glide::TimelineGlide;
use crate::timeline_paint::{Mark, Place, Sheet};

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

/// Transient interactive overlay state passed into `render_timeline`.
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

impl TimelineHitBox {
    fn of(layer_id: Option<String>, shot_idx: Option<usize>, place: Place) -> Self {
        Self {
            layer_id,
            shot_idx,
            local_left: place.x,
            local_top: place.y,
            local_right: place.x + place.w,
            local_bottom: place.y + place.h,
        }
    }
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

pub(crate) fn preview_shot_spans(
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

/// What a person does in the timeline, open or folded.
#[derive(Clone, Debug, PartialEq)]
pub enum TimelineEvent {
    SeekTo(f64),
    /// The dragged playhead is at `secs`; it rests on a cut or a locked beat within `reach`
    /// seconds of it, unless `free`.
    DragPlayhead {
        secs: f64,
        reach: f64,
        free: bool,
    },
    ZoomBy(f32),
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
        view_dur: f64,
    },
    StartMarquee {
        start_x: f32,
        start_y: f32,
        additive: bool,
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
}

/// How far the pointer moves along the ruler before a press becomes a range (px).
const RANGE_DRAG_PX: f32 = 4.0;

thread_local! {
    /// Where the left button went down on the ruler, while it is held.
    static RULER_PRESS: std::cell::Cell<Option<RulerPress>> = const { std::cell::Cell::new(None) };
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

/// Seconds of the film in view: 64 px for each second at zoom 1, never more than the film.
pub(crate) fn view_length(duration: f64, zoom: f32, track_w: f32) -> f64 {
    let at_rest = f64::from(track_w.max(120.0) / PX_PER_SEC);
    (at_rest / f64::from(zoom.max(1e-3))).clamp(0.5, duration.max(0.5))
}

/// The zoom at which the whole film is in view; it does not go lower.
pub(crate) fn zoom_floor(duration: f64, track_w: f32) -> f32 {
    ((f64::from(track_w.max(120.0) / PX_PER_SEC) / duration.max(0.1)) as f32).min(1.0)
}

/// `(first second, seconds)` in view around `center`, kept inside the film.
pub fn visible_time_window(duration: f64, center: f64, seconds: f64) -> (f64, f64) {
    let start = (center - seconds * 0.5).clamp(0.0, (duration - seconds).max(0.0));
    (start, seconds)
}

const PX_PER_SEC: f32 = 64.0;
const RULER_H: f32 = 24.0;
/// The whole film at the foot, with the room above and below it.
const OVERVIEW_H: f32 = 21.0;
const OVERVIEW_GAP: f32 = 7.0;
/// Space the overview keeps at both ends.
const SIDE: f32 = crate::stage::FILM_SIDE;

/// Row sizes for one density step, roomiest first:
/// `(film, lane, sound, gap between groups, gap between lanes)`.
const DENSITY: [(f32, f32, f32, f32, f32); 5] = [
    (82.0, 22.0, 42.0, 6.0, 5.0),
    (68.0, 22.0, 34.0, 6.0, 4.0),
    (58.0, 20.0, 30.0, 5.0, 4.0),
    (48.0, 20.0, 26.0, 4.0, 3.0),
    (40.0, 20.0, 22.0, 3.0, 2.0),
];

#[derive(Clone, Copy, Debug, PartialEq)]
struct RowPlan {
    film_h: f32,
    lane_h: f32,
    sound_h: f32,
    group_gap: f32,
    lane_gap: f32,
}

/// One group of rows: the shots, `n` lanes of words (captions, moves, voice, agents) or `n` lanes
/// of sound.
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
    let steps = DENSITY.map(|(film_h, lane_h, sound_h, group_gap, lane_gap)| RowPlan {
        film_h,
        lane_h,
        sound_h,
        group_gap,
        lane_gap,
    });
    steps
        .iter()
        .copied()
        .find(|plan| plan.total(groups) <= avail_h)
        .unwrap_or(steps[steps.len() - 1])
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

/// Which seconds the timeline shows, and how wide it is.
#[derive(Clone, Copy)]
struct Track {
    width: f32,
    start: f64,
    seconds: f64,
}

impl Track {
    fn px_per_sec(self) -> f32 {
        (f64::from(self.width) / self.seconds) as f32
    }

    fn x(self, secs: f64) -> f32 {
        ((secs - self.start) / self.seconds) as f32 * self.width
    }

    /// Left edge and width of a stretch that is in view. It may begin left of the window, so what
    /// is drawn there slides past the edge.
    fn span(self, start: f64, end: f64) -> Option<(f32, f32)> {
        let (left, right) = (self.x(start), self.x(end));
        let right = right.max(left + 6.0);
        (right > 0.0 && left < self.width).then_some((left, right - left))
    }
}

/// The colors of the timeline's boxes: faint ones rest, a lit one is at the playhead or picked.
#[derive(Clone, Copy)]
struct Shades {
    ink: Hsla,
    rest: Hsla,
    here: Hsla,
}

impl Shades {
    fn of(theme: &KinoTheme) -> Self {
        let dark = theme.mode.is_dark();
        Self {
            ink: cinema::ink(theme),
            rest: if dark {
                hexa(0xc9d8e817)
            } else {
                hexa(0x22334517)
            },
            here: if dark {
                hexa(0xc9d8e83d)
            } else {
                hexa(0x2233453d)
            },
        }
    }
}

/// What the timeline draws and how large it is.
#[derive(Clone, Copy)]
pub struct TimelineFrame<'a> {
    pub state: &'a AppState,
    pub theme: &'a KinoTheme,
    pub fonts: &'a BundledFonts,
    pub glide: &'a TimelineGlide,
    pub width: f32,
    /// 1 = open, 0 = folded into the strip, between while one dissolves into the other.
    pub open: f32,
    /// Height of the open timeline: the room the layout gives it.
    pub height: f32,
    pub zoom: f32,
    pub edit: TimelineEditUi<'a>,
}

/// The open timeline, or the film as one strip while it is folded.
pub fn render_timeline<F>(frame: TimelineFrame<'_>, on_event: F) -> AnyElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    // One view dissolves into the other while the shell glides the height; both stand at the top.
    let open = frame.open.clamp(0.0, 1.0);
    let folded = (open < 0.996).then(|| {
        // Off before the rows are readable, so the two never read as one.
        let left = 1.0 - (open * 1.6).min(1.0);
        div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .opacity(left)
            .child(view_of(frame, false, on_event.clone()))
    });
    let rows = (open > 0.004).then(|| {
        div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(frame.height))
            .opacity(((open - 0.25) / 0.75).max(0.0))
            .child(view_of(frame, true, on_event))
    });
    let views = div().relative().size_full();
    // The one that stays is on top and takes the clicks.
    if frame.state.timeline_open {
        views.children(folded).children(rows).into_any_element()
    } else {
        views.children(rows).children(folded).into_any_element()
    }
}

/// The open timeline or the strip. The one that leaves counts as no control.
fn view_of<F>(frame: TimelineFrame<'_>, open: bool, on_event: F) -> AnyElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let build = || {
        if open {
            render_open_timeline(frame, on_event).into_any_element()
        } else {
            render_folded(frame, on_event).into_any_element()
        }
    };
    if open == frame.state.timeline_open {
        build()
    } else {
        crate::ui_rules::without_claims(build)
    }
}

/// The whole film as blocks that move the playhead.
fn overview<F>(
    id: &'static str,
    frame: TimelineFrame<'_>,
    window: Option<(f32, f32)>,
    height: f32,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut blocks = FilmBlocks::of(frame.state, frame.theme);
    if window.is_some() {
        // The rows above already mark the locked beats.
        blocks.marks = Rc::from([]);
    }
    blocks.window = window;
    let length = frame.state.project.duration_secs.max(0.1);
    film_strip(
        id,
        blocks,
        height,
        frame.theme,
        Rc::new(move |share, window, cx| {
            on_event(TimelineEvent::SeekTo(share * length), window, cx);
        }),
    )
}

/// The folded timeline: the film as one strip.
fn render_folded<F>(frame: TimelineFrame<'_>, on_event: F) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    div().w_full().px(px(SIDE)).py(px(8.0)).child(overview(
        "timeline-folded",
        frame,
        None,
        34.0,
        on_event,
    ))
}

/// A row being filled: its marks, and what the pointer meets.
struct Rows {
    sheet: Sheet,
    hits: Vec<AnyElement>,
    boxes: Vec<TimelineHitBox>,
}

fn render_open_timeline<F>(frame: TimelineFrame<'_>, on_event: F) -> Stateful<Div>
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let TimelineFrame {
        state,
        theme,
        glide,
        edit,
        ..
    } = frame;
    let now = crate::motion::now();
    let width = frame.width.floor().max(120.0);
    let duration = state.project.duration_secs.max(0.1);
    let (start, seconds) = glide.view(duration, frame.zoom, now);
    let track = Track {
        width,
        start,
        seconds,
    };
    let playhead_x = track
        .x(glide.playhead(now).clamp(0.0, duration))
        .clamp(1.0, width - 1.0);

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
    let packed = |layers: Vec<&TimelineLayer>| -> Vec<Vec<TimelineLayer>> {
        let spans: Vec<(f64, f64)> = layers.iter().map(|l| (l.start_secs, l.end_secs)).collect();
        pack_lanes(&spans)
            .into_iter()
            .map(|lane| lane.into_iter().map(|i| layers[i].clone()).collect())
            .collect()
    };
    let (visual, music, sound) = (packed(visual), packed(audio(true)), packed(audio(false)));

    // A lane with nothing in it is not shown.
    let groups: Vec<RowGroup> = [
        RowGroup::Lanes(lanes.agents.len()),
        RowGroup::Film,
        RowGroup::Lanes(usize::from(!lanes.captions.is_empty())),
        RowGroup::Lanes(visual.len()),
        RowGroup::Lanes(usize::from(!lanes.voice.is_empty())),
        RowGroup::Sounds(music.len()),
        RowGroup::Sounds(sound.len()),
    ]
    .into_iter()
    .filter(|group| match group {
        RowGroup::Film => !state.storyboard.is_empty(),
        RowGroup::Lanes(n) | RowGroup::Sounds(n) => *n > 0,
    })
    .collect();
    let rows_h = (frame.height - RULER_H - OVERVIEW_H - 2.0 * OVERVIEW_GAP).max(40.0);
    let plan = plan_rows(rows_h, &groups);
    let content_h = plan.total(&groups).max(rows_h);

    let mut rows = Rows {
        sheet: Sheet::default(),
        hits: Vec::new(),
        boxes: Vec::new(),
    };
    let shades = Shades::of(theme);
    let at = state.playhead_secs;
    let mut y = 0.0_f32;
    let blocks_row =
        |rows: &mut Rows, y: f32, id: &str, blocks: &[LaneBlock], who: Option<&str>| {
            for (index, block) in blocks.iter().enumerate() {
                let Some((left, w)) = track.span(block.start, block.end) else {
                    continue;
                };
                let place = Place::new(left, y, (w - 3.0).max(3.0), plan.lane_h);
                let here = who.is_some() || (at >= block.start && at < block.end);
                let words = who.unwrap_or(&block.text).to_string();
                block_marks(
                    &mut rows.sheet,
                    place,
                    &words,
                    if here { 1.0 } else { 0.0 },
                    shades,
                );
                if who.is_some() {
                    rows.sheet.add(
                        1.0,
                        Mark::Box {
                            place: Place::new(left + 5.0, y + plan.lane_h - 2.0, w - 13.0, 2.0),
                            radius: 1.0,
                            fill: theme.accent,
                            line: None,
                        },
                    );
                }
                let (to, on_block) = (block.start, on_event.clone());
                let on_key = on_event.clone();
                rows.hits.push(
                    over(place)
                        .id(SharedString::from(format!("{id}-{index}")))
                        .cursor_pointer()
                        .role(gpui::Role::Button)
                        .aria_label(words)
                        .also_by_key(move |window, cx| {
                            on_key(TimelineEvent::SeekTo(to), window, cx);
                        })
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            on_block(TimelineEvent::SeekTo(to), window, cx);
                            cx.stop_propagation();
                        })
                        .into_any_element(),
                );
            }
        };

    for agent in &lanes.agents {
        let id = format!("timeline-agent-{}", agent.name);
        blocks_row(&mut rows, y, &id, &agent.blocks, Some(&agent.name));
        y += plan.lane_h + plan.lane_gap;
    }
    if !lanes.agents.is_empty() {
        y += plan.group_gap - plan.lane_gap;
    }
    if !state.storyboard.is_empty() {
        film_row(
            &mut rows,
            y,
            plan.film_h,
            track,
            now,
            frame,
            on_event.clone(),
        );
        y += plan.film_h + plan.group_gap;
    }
    if !lanes.captions.is_empty() {
        blocks_row(&mut rows, y, "timeline-caption", &lanes.captions, None);
        y += plan.lane_h + plan.group_gap;
    }
    let shown = |layer: &TimelineLayer| if layer.muted { 0.42 } else { 1.0 };
    let clip_hits = |rows: &mut Rows, layer: &TimelineLayer, span: (f64, f64), place: Place| {
        rows.boxes
            .push(TimelineHitBox::of(Some(layer.id.clone()), None, place));
        rows.hits.push(
            clip_drag_handles(
                layer,
                span,
                place,
                track,
                edit.show_selection_bar,
                on_event.clone(),
            )
            .into_any_element(),
        );
        if layer.changed {
            // The agent changed this clip since the person looked: a line along its foot.
            rows.sheet.add(
                1.0,
                Mark::Box {
                    place: Place::new(
                        place.x + 5.0,
                        place.y + place.h - 2.0,
                        (place.w - 10.0).max(2.0),
                        2.0,
                    ),
                    radius: 1.0,
                    fill: theme.accent,
                    line: None,
                },
            );
        }
    };
    for lane in &visual {
        for layer in lane {
            let (from, to) = preview_layer_span(layer, edit.preview);
            let Some((left, w)) = track.span(from, to) else {
                continue;
            };
            let place = Place::new(left, y, (w - 3.0).max(3.0), plan.lane_h);
            let picked = glide.picked(&layer.id, now);
            let here = if at >= from && at < to { 1.0 } else { picked };
            let mut own = Sheet::default();
            block_marks(&mut own, place, &layer.name, here, shades);
            own.add(1.0, outline(place, 6.0, picked, shades.ink));
            rows.sheet.join(own, shown(layer));
            clip_hits(&mut rows, layer, (from, to), place);
        }
        y += plan.lane_h + plan.lane_gap;
    }
    if !visual.is_empty() {
        y += plan.group_gap - plan.lane_gap;
    }
    if !lanes.voice.is_empty() {
        blocks_row(&mut rows, y, "timeline-voice", &lanes.voice, None);
        y += plan.lane_h + plan.group_gap;
    }
    for (group, is_music) in [(&music, true), (&sound, false)] {
        for lane in group {
            for layer in lane {
                let (from, to) = preview_layer_span(layer, edit.preview);
                let Some((left, w)) = track.span(from, to) else {
                    continue;
                };
                let place = Place::new(left, y, (w - 2.0).max(3.0), plan.sound_h);
                let picked = glide.picked(&layer.id, now);
                let mut own = Sheet::default();
                let wave = lanes.waves.get(&layer.id).filter(|wave| !wave.is_empty());
                match wave {
                    // Loud stretches of a song stand on the light; a short sound gets its box.
                    Some(wave) => {
                        if !is_music {
                            own.add(0.6, plain(place, 6.0, shades.rest));
                        }
                        wave_marks(&mut own, wave, place, track, playhead_x, shades.ink);
                    }
                    // Its loudness is not measured yet: its name, no drawing of a sound.
                    None => block_marks(&mut own, place, &layer.name, 0.0, shades),
                }
                own.add(1.0, outline(place, 6.0, picked, shades.ink));
                rows.sheet.join(own, shown(layer));
                clip_hits(&mut rows, layer, (from, to), place);
            }
            if is_music {
                beat_marks(&mut rows.sheet, state, track, y, theme);
            }
            y += plan.sound_h + plan.lane_gap;
        }
        if !group.is_empty() {
            y += plan.group_gap - plan.lane_gap;
        }
    }

    let Rows { sheet, hits, boxes } = rows;
    MARQUEE_BOXES.with(|slot| *slot.borrow_mut() = boxes);
    let place_rows = canvas(
        |bounds, _, _| {
            MARQUEE_ORIGIN
                .with(|c| c.set((f32::from(bounds.origin.x), f32::from(bounds.origin.y))));
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();
    let content = div()
        .relative()
        .w_full()
        .h(px(content_h))
        .child(place_rows)
        .child(seek_catcher(track, on_event.clone()))
        .children(sheet.draw(width, content_h))
        .children(hits);

    let marquee = edit.marquee.map(|rect| {
        let (fill, line) = (theme.accent.opacity(0.14), theme.accent.opacity(0.65));
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let bounds = Bounds::from_corners(
                    point(px(rect.left), px(rect.top)),
                    point(
                        px(rect.right.max(rect.left + 1.0)),
                        px(rect.bottom.max(rect.top + 1.0)),
                    ),
                );
                window.paint_quad(gpui::quad(
                    bounds,
                    Corners::all(px(3.0)),
                    fill,
                    px(1.0),
                    line,
                    BorderStyle::Solid,
                ));
            },
        )
        .absolute()
        .inset_0()
    });

    let selected =
        state.layers.iter().any(|l| l.selected) || state.storyboard.iter().any(|s| s.selected);
    let selection_bar = (edit.show_selection_bar
        && selected
        && state.pointed_range.is_none()
        && edit.preview.is_none()
        && edit.marquee.is_none()
        && edit.context_menu.is_none())
    .then(|| render_selection_bar(state, 0.0, width, theme, on_event.clone()));
    let pointed = state.pointed_range.map(|(from, to)| {
        render_pointed_range(from, to, start, seconds, width, theme, on_event.clone())
    });
    let window_share = (
        (start / duration) as f32,
        ((start + seconds) / duration) as f32,
    );
    let on_wheel = on_event.clone();
    let px_per_sec = f64::from(track.px_per_sec());

    div()
        .id("timeline")
        .role(gpui::Role::Group)
        .aria_label("Timeline")
        .relative()
        .w_full()
        .h(px(frame.height))
        .flex_shrink_0()
        .overflow_hidden()
        // Two fingers sideways move the film under the playhead; with Command they zoom.
        .on_scroll(move |event, window, cx| {
            let by = event.delta.pixel_delta(px(16.0));
            let (x, y) = (f32::from(by.x), f32::from(by.y));
            if event.modifiers.platform {
                on_wheel(TimelineEvent::ZoomBy((y * 0.01).exp()), window, cx);
            } else if x.abs() > y.abs() {
                on_wheel(TimelineEvent::PanBy(-f64::from(x) / px_per_sec), window, cx);
            } else {
                return;
            }
            cx.stop_propagation();
        })
        .child(ruler_catcher(track, playhead_x, on_event.clone()))
        .child(
            div()
                .absolute()
                .left_0()
                .top(px(RULER_H))
                .w_full()
                .h(px(rows_h))
                .overflow_hidden()
                .child(
                    div()
                        .id("timeline-rows-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .child(content),
                )
                // Clips that go on past the left edge fade out there; none do at the film's start.
                .child(crate::light_field::soft_edge(
                    crate::light_field::Edge::Left,
                    44.0,
                    (track.start as f32 * track.px_per_sec() / 44.0).clamp(0.0, 1.0),
                )),
        )
        .child(over_rows(frame, track, playhead_x, rows_h))
        .child(
            div()
                .absolute()
                .left(px(SIDE))
                .right(px(SIDE))
                .bottom(px(OVERVIEW_GAP))
                .child(overview(
                    "timeline-overview",
                    frame,
                    Some(window_share),
                    OVERVIEW_H,
                    on_event.clone(),
                )),
        )
        .children(marquee)
        .children(pointed)
        .children(selection_bar)
        .child(new_changes_chip(state, theme, on_event))
}

fn over(place: Place) -> Div {
    div()
        .absolute()
        .left(px(place.x))
        .top(px(place.y))
        .w(px(place.w))
        .h(px(place.h))
}

fn plain(place: Place, radius: f32, fill: Hsla) -> Mark {
    Mark::Box {
        place,
        radius,
        fill,
        line: None,
    }
}

/// The light line around a picked clip.
fn outline(place: Place, radius: f32, picked: f32, ink: Hsla) -> Mark {
    Mark::Box {
        place,
        radius,
        fill: gpui::transparent_black(),
        line: Some((if picked > 0.01 { 1.5 } else { 0.0 }, ink.opacity(picked))),
    }
}

/// A box with its words on one line. The words stay in view when the box begins left of it.
fn block_marks(sheet: &mut Sheet, place: Place, words: &str, here: f32, shades: Shades) {
    let radius = (place.h * 0.27).min(6.0);
    sheet.add(
        1.0,
        plain(place, radius, mix(shades.rest, shades.here, here)),
    );
    let left = place.x.max(0.0) + 8.0;
    let room = place.x + place.w - 6.0 - left;
    if room >= 18.0 && !words.is_empty() {
        sheet.add(
            1.0,
            Mark::Words {
                place: Place::new(left, place.y, room, place.h),
                text: one_line(words),
                size: 12.5,
                weight: FontWeight::MEDIUM,
                color: shades.ink,
            },
        );
    }
}

fn one_line(words: &str) -> SharedString {
    if words.contains('\n') {
        words.replace('\n', " ").into()
    } else {
        words.to_string().into()
    }
}

/// The loudness of a sound as bars around its middle. Every bar belongs to a moment of the film,
/// so the bars slide with it. The played part is at full strength.
fn wave_marks(
    sheet: &mut Sheet,
    wave: &[f32],
    place: Place,
    track: Track,
    playhead_x: f32,
    ink: Hsla,
) {
    const STEP: f32 = 4.0;
    let count = (place.w / STEP).ceil().max(1.0) as usize;
    let first = ((-place.x / STEP).floor().max(0.0)) as usize;
    let last = (((track.width - place.x) / STEP).ceil().max(0.0) as usize).min(count);
    let middle = place.y + place.h * 0.55;
    for index in first..last {
        let level = crate::sound_waves::bar_level(wave, index, count);
        let h = (level * place.h * 0.86).max(2.0);
        let x = place.x + index as f32 * STEP;
        let played = x < playhead_x;
        sheet.add(
            1.0,
            Mark::Box {
                place: Place::new(x, middle - h * 0.5, 2.0, h),
                radius: 1.0,
                fill: ink.opacity(if played { 1.0 } else { 0.3 }),
                line: None,
            },
        );
    }
}

/// The least points between two beat marks; a wide view shows every second or fourth beat.
const BEAT_GAP: f32 = 9.0;

/// The song's beats: a short mark each over its wave, the locked ones in color.
fn beat_marks(sheet: &mut Sheet, state: &AppState, track: Track, y: f32, theme: &KinoTheme) {
    let beats = &state.lanes.beats;
    let gap = match beats.as_slice() {
        [first, .., last] => {
            ((last - first) / (beats.len() - 1) as f64) as f32 * track.px_per_sec()
        }
        _ => BEAT_GAP,
    };
    let every = ((BEAT_GAP / gap.max(0.01)).ceil().max(1.0) as usize).next_power_of_two();
    let ink = cinema::ink(theme).opacity(0.6);
    for &beat in beats.iter().step_by(every) {
        let x = track.x(beat);
        if x > 0.0 && x < track.width {
            sheet.add(1.0, plain(Place::new(x - 1.0, y - 1.0, 2.0, 5.0), 0.0, ink));
        }
    }
    for &beat in &state.locked_beats {
        let x = track.x(beat);
        if x > 0.0 && x < track.width {
            let place = Place::new(x - 1.0, y - 1.0, 2.0, 5.0);
            sheet.add(1.0, plain(place, 0.0, theme.ok));
        }
    }
}

/// The shots, each filled with its own pictures, its name at the foot.
fn film_row<F>(
    rows: &mut Rows,
    y: f32,
    height: f32,
    track: Track,
    now: std::time::Instant,
    frame: TimelineFrame<'_>,
    on_event: F,
) where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let TimelineFrame {
        state,
        theme,
        glide,
        edit,
        ..
    } = frame;
    let shades = Shades::of(theme);
    let spans = preview_shot_spans(state, edit.preview);
    let reorder_to = edit.preview.and_then(|p| match &p.kind {
        ClipDragKind::ReorderShot { .. } => p.target_shot_index,
        _ => None,
    });
    for &(index, start, end) in &spans {
        let shot = &state.storyboard[index];
        let Some(moving) = glide.shot(&shot.id) else {
            continue;
        };
        let from = f64::from(moving.start.value_at(now));
        let to = from + f64::from(moving.length.value_at(now));
        let Some((left, w)) = track.span(from, to) else {
            continue;
        };
        let place = Place::new(left, y, (w - 3.0).max(4.0), height);
        let shown = moving.shown.value_at(now);
        let picked = moving.picked.value_at(now);
        let locked = state
            .locked_beats
            .iter()
            .any(|&beat| beat >= start && beat < end);
        film_card(
            rows,
            shot,
            place,
            (start, end),
            (shown, picked),
            |slot| (moving.pictures.get(slot)).map_or(0.0, |shown| shown.value_at(now)),
            locked,
            frame,
            shades,
        );
        // Where the pointer picks it, is where it is going.
        rows.boxes
            .push(TimelineHitBox::of(None, Some(index), place));
        let cut_before = index.checked_sub(1).map(|i| &state.storyboard[i]);
        rows.hits.push(shot_handles(
            shot,
            cut_before,
            index,
            start,
            place,
            track,
            edit.show_selection_bar,
            on_event.clone(),
        ));
    }
    if let Some(to) = reorder_to {
        let cut = spans
            .get(to)
            .map(|&(_, start, _)| start)
            .or_else(|| spans.last().map(|&(_, _, end)| end));
        if let Some(cut) = cut {
            let place = Place::new(track.x(cut) - 3.0, y, 3.0, height);
            rows.sheet.add(1.0, plain(place, 1.5, shades.ink));
        }
    }
}

/// How round a shot's card is.
const CARD_ROUND: f32 = 6.0;
/// The height of the line with a shot's name, at the foot of its card.
const CARD_FOOT: f32 = 22.0;

/// How much of a stretch is lit at the moment `at`: whole while the playhead is in it. At a cut the
/// light goes over from one shot to the next.
fn lit_at(at: f64, start: f64, end: f64, last: bool) -> f32 {
    const OVER: f64 = 0.15;
    let rise = ((at - start) / OVER + 1.0).clamp(0.0, 1.0);
    let fall = if last {
        1.0
    } else {
        ((end - at) / OVER).clamp(0.0, 1.0)
    };
    rise.min(fall) as f32
}

#[allow(clippy::too_many_arguments)]
fn film_card(
    rows: &mut Rows,
    shot: &StoryboardShot,
    place: Place,
    (start, end): (f64, f64),
    (shown, picked): (f32, f32),
    picture_shown: impl Fn(usize) -> f32,
    locked: bool,
    frame: TimelineFrame<'_>,
    shades: Shades,
) {
    let sheet = &mut rows.sheet;
    let at = frame.state.playhead_secs;
    let project = &frame.state.project;
    let aspect = project.width.max(1) as f32 / project.height.max(1) as f32;
    let tile_w = place.h * aspect;
    // A film built as one scene is parted at its cuts, so its pictures start where they do.
    let mut parts = vec![(0.0, 1.0)];
    if frame.state.storyboard.len() == 1 {
        let length = shot.duration_secs.max(0.1);
        parts = (frame.state.shot_spans().iter())
            .map(|(from, to)| ((from / length) as f32, (to / length) as f32))
            .collect();
    }
    let mut pictured = 0.0_f32;
    let mut lit = 0.0_f32;
    let count = parts.len();
    for (index, (from, to)) in parts.into_iter().enumerate() {
        let left = place.x + from * place.w;
        // Two pixels between shots, none after the last.
        let gap = if index + 1 < count { 2.0 } else { 0.0 };
        let right = place.x + to * place.w - gap;
        if right <= 0.0 || left >= frame.width || right - left < 1.0 {
            continue;
        }
        let round = (
            if index == 0 { CARD_ROUND } else { 1.0 },
            if index + 1 == count { CARD_ROUND } else { 1.0 },
        );
        let whole = Place::new(left, place.y, right - left, place.h);
        let length = end - start;
        let here = lit_at(
            at,
            start + f64::from(from) * length,
            start + f64::from(to) * length,
            index + 1 == count && end >= project.duration_secs - 0.01,
        )
        .max(picked);
        lit = lit.max(here);
        sheet.add(
            shown,
            Mark::Shade {
                place: whole,
                round,
                angle: 180.0,
                colors: (mix(shades.rest, shades.here, here), shades.rest),
            },
        );
        let mut part_pictured = 0.0_f32;
        let first = (-left / tile_w).floor().max(0.0) as usize;
        for tile in first..first + 64 {
            let x = left + tile as f32 * tile_w;
            if x >= right || x >= frame.width || place.h < 12.0 {
                break;
            }
            let middle = (x + tile_w * 0.5).min((x + right) * 0.5);
            let slot = crate::shot_pictures::place_at(&shot.id, (middle - place.x) / place.w);
            if let Some(image) = crate::shot_pictures::get(&shot.id, slot) {
                let seen_w = (right - x).min(tile_w);
                let strength = picture_shown(slot);
                part_pictured = part_pictured.max(strength);
                sheet.add(
                    shown * strength,
                    Mark::Picture {
                        place: Place::new(x, place.y, tile_w, place.h),
                        within: Place::new(x, place.y, seen_w, place.h),
                        round: (
                            if tile == 0 { round.0 } else { 0.0 },
                            if x + tile_w >= right { round.1 } else { 0.0 },
                        ),
                        image,
                    },
                );
            }
        }
        // The shots the playhead is not in step back.
        let dim = if frame.theme.mode.is_dark() {
            0.52
        } else {
            0.34
        };
        let dim = gpui::black().opacity(dim * (1.0 - here) * part_pictured);
        sheet.add(
            shown,
            Mark::Shade {
                place: whole,
                round,
                angle: 180.0,
                colors: (dim, dim),
            },
        );
        pictured = pictured.max(part_pictured);
    }

    // The name stays in view while its card slides out on the left.
    let mut left = place.x.max(0.0) + 8.0;
    let right = place.x + place.w - 6.0;
    let foot = place.y + place.h - CARD_FOOT;
    // Over a picture the name is white in both themes, on a shade that comes up from the foot.
    let words = mix(shades.ink, gpui::white(), pictured);
    if right - left >= 18.0 && pictured > 0.0 {
        let high = (CARD_FOOT * 1.9).min(place.h);
        sheet.add(
            shown * pictured,
            Mark::Shade {
                place: Place::new(place.x, place.y + place.h - high, place.w, high),
                round: (CARD_ROUND, CARD_ROUND),
                angle: 180.0,
                colors: (gpui::black().opacity(0.0), gpui::black().opacity(0.78)),
            },
        );
    }
    if locked && right - left >= 14.0 {
        lock_marks(sheet, shown, left, foot + 4.0, words);
        left += 16.0;
    }
    if right - left >= 18.0 {
        sheet.add(
            shown,
            Mark::Words {
                place: Place::new(left, foot, right - left, CARD_FOOT - 2.0),
                text: one_line(&shot.title),
                size: 13.0,
                weight: FontWeight::SEMIBOLD,
                color: words.opacity(0.86 + 0.14 * lit),
            },
        );
    }
    if picked > 0.01 {
        // Its pictures are lit; without room for the grips at its ends, a line rounds it.
        if place.w < 40.0 {
            sheet.add(
                shown,
                Mark::Box {
                    place,
                    radius: CARD_ROUND,
                    fill: gpui::transparent_black(),
                    line: Some((1.5, words.opacity(picked))),
                },
            );
        } else {
            let grip_h = (place.h * 0.32).max(12.0);
            let grip_y = place.y + (place.h - grip_h) * 0.5;
            // The first shot begins with the film, so only its end moves.
            let starts = (frame.state.storyboard.first().map(|s| &s.id) != Some(&shot.id))
                .then_some(place.x + 5.0);
            for x in starts.into_iter().chain([place.x + place.w - 8.0]) {
                let grip = Place::new(x, grip_y, 3.0, grip_h);
                sheet.add(shown, plain(grip, 1.5, words.opacity(picked)));
            }
        }
    }
}

/// A closed lock, 10 by 13 px.
fn lock_marks(sheet: &mut Sheet, shown: f32, x: f32, y: f32, color: Hsla) {
    sheet.add(
        shown,
        Mark::Box {
            place: Place::new(x + 2.0, y, 7.0, 10.0),
            radius: 3.5,
            fill: gpui::transparent_black(),
            line: Some((1.5, color)),
        },
    );
    sheet.add(shown, plain(Place::new(x, y + 5.5, 11.0, 7.5), 2.0, color));
}

/// What the pointer meets on a shot: its body picks and moves it, its ends move the cut there.
#[allow(clippy::too_many_arguments)]
fn shot_handles<F>(
    shot: &StoryboardShot,
    before: Option<&StoryboardShot>,
    index: usize,
    start: f64,
    place: Place,
    track: Track,
    selection_active: bool,
    on_event: F,
) -> AnyElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let edge_w = 8.0_f32.min((place.w * 0.25).max(4.0));
    let picked = shot.selected;
    let id = shot.id.clone();
    let (on_body, on_menu) = (on_event.clone(), on_event.clone());
    let on_key = on_event.clone();
    let cut = |name: String, moved: &StoryboardShot| {
        let on_trim = on_event.clone();
        let kind = ClipDragKind::TrimShot {
            shot_id: moved.id.clone(),
            orig_dur: moved.duration_secs.max(0.2),
        };
        div()
            .id(SharedString::from(name))
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(edge_w))
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                on_trim(track.drag(kind.clone(), ev), window, cx);
                cx.stop_propagation();
            })
            .on_drag(TimelineClipDrag, |_, _, _, cx| cx.new(|_| gpui::Empty))
    };
    over(place)
        .child(
            div()
                .id(SharedString::from(format!("film-drag-{}", shot.id)))
                .size_full()
                .cursor_pointer()
                .role(gpui::Role::Button)
                .aria_label(format!("Shot {}, {}", index + 1, shot.title))
                .aria_selected(picked)
                .also_by_key(move |window, cx| {
                    let pick = TimelineEvent::SelectShot {
                        idx: index,
                        toggle: false,
                        range: false,
                    };
                    on_key(pick, window, cx);
                    on_key(TimelineEvent::SeekTo(start), window, cx);
                })
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    let toggle = ev.modifiers.platform || ev.modifiers.control;
                    let range = ev.modifiers.shift;
                    if !picked || !selection_active || toggle || range {
                        let pick = TimelineEvent::SelectShot {
                            idx: index,
                            toggle,
                            range,
                        };
                        on_body(pick, window, cx);
                    }
                    if !toggle && !range {
                        on_body(TimelineEvent::SeekTo(start), window, cx);
                    }
                    let kind = ClipDragKind::ReorderShot {
                        shot_id: id.clone(),
                        orig_idx: index,
                    };
                    on_body(track.drag(kind, ev), window, cx);
                    cx.stop_propagation();
                })
                .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                    if !picked || !selection_active {
                        let pick = TimelineEvent::SelectShot {
                            idx: index,
                            toggle: false,
                            range: false,
                        };
                        on_menu(pick, window, cx);
                    }
                    let menu = TimelineEvent::OpenContextMenu {
                        pos_x: f32::from(ev.position.x),
                        pos_y: f32::from(ev.position.y),
                        target_layer: None,
                        target_shot: Some(index),
                    };
                    on_menu(menu, window, cx);
                    cx.stop_propagation();
                })
                .on_drag(TimelineClipDrag, |_, _, _, cx| cx.new(|_| gpui::Empty)),
        )
        .children(before.map(|before| cut(format!("film-trim-l-{}", shot.id), before).left_0()))
        .child(cut(format!("film-trim-r-{}", shot.id), shot).right_0())
        .into_any_element()
}

impl Track {
    fn drag(self, kind: ClipDragKind, ev: &MouseDownEvent) -> TimelineEvent {
        TimelineEvent::StartClipDrag {
            kind,
            start_pointer_x: f32::from(ev.position.x),
            track_w: self.width,
            view_dur: self.seconds,
        }
    }
}

/// Behind the clips: a click moves the playhead there, a drag marks clips.
fn seek_catcher<F>(track: Track, on_event: F) -> Stateful<Div>
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let place: PlaceSlot = Rc::default();
    let at = place.clone();
    let on_menu = on_event.clone();
    div()
        .id("timeline-seek-catcher")
        .absolute()
        .inset_0()
        // reach: allow (the ruler does the same)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let additive = ev.modifiers.platform || ev.modifiers.control || ev.modifiers.shift;
            if !additive {
                on_event(TimelineEvent::ClearSelection, window, cx);
            }
            let secs = track.time_at(ev.position.x, at.get());
            on_event(TimelineEvent::SeekTo(secs), window, cx);
            let marquee = TimelineEvent::StartMarquee {
                start_x: f32::from(ev.position.x),
                start_y: f32::from(ev.position.y),
                additive,
            };
            on_event(marquee, window, cx);
        })
        .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
            let menu = TimelineEvent::OpenContextMenu {
                pos_x: f32::from(ev.position.x),
                pos_y: f32::from(ev.position.y),
                target_layer: None,
                target_shot: None,
            };
            on_menu(menu, window, cx);
            cx.stop_propagation();
        })
        .on_drag(TimelineMarqueeDrag, |_, _, _, cx| cx.new(|_| gpui::Empty))
        .child(remember_place(place))
}

type PlaceSlot = Rc<std::cell::Cell<Bounds<Pixels>>>;

fn remember_place(slot: PlaceSlot) -> impl IntoElement {
    canvas(move |bounds, _, _| slot.set(bounds), |_, (), _, _| {})
        .absolute()
        .inset_0()
}

impl Track {
    /// The second of the film at a window position, for a row that fills `bounds`.
    fn time_at(self, x: Pixels, bounds: Bounds<Pixels>) -> f64 {
        let share = f32::from(x - bounds.origin.x) / self.width;
        self.start + f64::from(share.clamp(0.0, 1.0)) * self.seconds
    }
}

/// How near the playhead's cap a press takes hold of it (px).
const CAP_GRAB: f32 = 11.0;

/// A press on the ruler that is still held.
#[derive(Clone, Copy)]
struct RulerPress {
    x: f32,
    secs: f64,
    /// It took hold of the playhead; else a drag points at a stretch of time.
    playhead: bool,
}

/// Whether the mouse is down on the ruler.
pub(crate) fn ruler_held() -> bool {
    RULER_PRESS.with(|press| press.get()).is_some()
}

/// The ruler: a click moves the playhead there, a drag of the playhead's cap takes it along, and a
/// drag anywhere else points at a stretch of time for a note.
fn ruler_catcher<F>(track: Track, playhead_x: f32, on_event: F) -> Stateful<Div>
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let place: PlaceSlot = Rc::default();
    let at = place.clone();
    let on_press = on_event.clone();
    let follow = canvas(
        move |bounds, _, _| place.set(bounds),
        move |bounds, (), window, _| {
            // Heard from the whole window while the press is held, so a drag may leave the ruler.
            if !ruler_held() {
                return;
            }
            window.on_mouse_event(move |ev: &gpui::MouseMoveEvent, phase, window, cx| {
                let Some(press) = RULER_PRESS.with(|press| press.get()) else {
                    return;
                };
                if !phase.bubble() {
                    return;
                }
                if ev.pressed_button != Some(MouseButton::Left) {
                    RULER_PRESS.with(|press| press.set(None));
                    window.refresh();
                    return;
                }
                let secs = track.time_at(ev.position.x, bounds);
                if press.playhead {
                    let event = TimelineEvent::DragPlayhead {
                        secs,
                        reach: f64::from(SNAP_PX / track.px_per_sec()),
                        free: ev.modifiers.alt,
                    };
                    on_event(event, window, cx);
                } else if let Some((start, end)) =
                    dragged_range((press.x, press.secs), f32::from(ev.position.x), secs)
                {
                    on_event(TimelineEvent::PointRange(start, end), window, cx);
                }
            });
            window.on_mouse_event(|_: &gpui::MouseUpEvent, phase, window, _| {
                if phase.bubble() && RULER_PRESS.with(|press| press.take()).is_some() {
                    window.refresh();
                }
            });
        },
    )
    .absolute()
    .inset_0();
    let now = track.start + f64::from(playhead_x / track.px_per_sec());
    let on_step = on_press.clone();
    let ruler = crate::reach::slider(
        div().id("timeline-ruler"),
        "Playhead",
        crate::decision::format_precise_short_time(now),
        move |up, window, cx| {
            let to = if up { now + 1.0 } else { now - 1.0 };
            on_step(TimelineEvent::SeekTo(to.max(0.0)), window, cx);
        },
    );
    ruler
        .absolute()
        .left_0()
        .top_0()
        .w_full()
        .h(px(RULER_H))
        // reach: allow (a slider)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let secs = track.time_at(ev.position.x, at.get());
            let x = f32::from(ev.position.x);
            let playhead =
                (f32::from(ev.position.x - at.get().origin.x) - playhead_x).abs() <= CAP_GRAB;
            RULER_PRESS.with(|press| press.set(Some(RulerPress { x, secs, playhead })));
            if !playhead {
                on_press(TimelineEvent::SeekTo(secs), window, cx);
            }
            window.refresh();
        })
        .child(follow)
        .child(
            div()
                .absolute()
                .left(px(playhead_x - CAP_GRAB))
                .top_0()
                .w(px(2.0 * CAP_GRAB))
                .h_full()
                .cursor(gpui::CursorStyle::ResizeLeftRight),
        )
}

/// How near a cut a dragged playhead comes to rest on it (px).
const SNAP_PX: f32 = 7.0;

/// How far the playhead's light reaches to each side.
const PLAYHEAD_LIGHT: f32 = 26.0;

/// The ruler's times and ticks, the line a drag snaps to, and the playhead over every row.
fn over_rows(
    frame: TimelineFrame<'_>,
    track: Track,
    playhead_x: f32,
    rows_h: f32,
) -> impl IntoElement + use<> {
    let TimelineFrame {
        state, theme, edit, ..
    } = frame;
    let ink = cinema::ink(theme);
    let width = track.width;
    let step = choose_tick_step(track.seconds, width);
    // The right edge fades out as the rows do.
    let fade = move |x: f32| {
        let share = ((width - x) / crate::timeline_paint::EDGE_FADE).clamp(0.0, 1.0);
        share * share * (3.0 - 2.0 * share)
    };
    let mut marks: Vec<Mark> = Vec::new();
    let half = step * 0.5;
    let mut tick = (track.start / half).ceil() * half;
    while tick <= track.start + track.seconds + 1e-6 {
        let x = track.x(tick);
        let named = ((tick / step).round() * step - tick).abs() < 1e-6;
        let h = if named { 6.0 } else { 4.0 };
        marks.push(plain(
            Place::new(x - 0.5, 20.0 - h, 1.0, h),
            0.0,
            ink.opacity(0.6 * fade(x)),
        ));
        // No time runs under the button for new changes (`new_changes_chip`).
        let covered = state.unread_changes_count > 0 && x > width - 130.0;
        if named && !covered {
            let words = format_ruler_tick(tick, step);
            let room = 40.0;
            // Centered on its tick, and inside the window at the film's start. A time gives way
            // to the playhead's cap.
            let left = (x - 13.0).max(SIDE * 0.25);
            let clear = ((x - playhead_x).abs() - 14.0).clamp(0.0, 14.0) / 14.0;
            marks.push(Mark::Words {
                place: Place::new(left, -2.0, room, 16.0),
                text: words.into(),
                size: 12.5,
                weight: FontWeight::MEDIUM,
                color: ink.opacity(fade(x + 13.0) * clear),
            });
        }
        tick += half;
    }
    // Frames the agent looked at: a short tick at the foot of the ruler.
    for &secs in state.looked_times.iter() {
        let x = track.x(secs);
        if x > 0.0 && x < width {
            marks.push(plain(
                Place::new(x - 1.0, 14.0, 2.0, 7.0),
                1.0,
                theme.accent.opacity(fade(x)),
            ));
        }
    }
    if let Some((left, w)) = active_decision_span(state, track.start, track.seconds, width) {
        marks.push(plain(
            Place::new(left, RULER_H - 3.0, w, 3.0),
            1.5,
            theme.accent,
        ));
    }
    let foot = RULER_H + rows_h;
    let glow = cinema::rest_glow(theme);
    if let Some(secs) = edit.preview.and_then(|p| p.snap_time) {
        marks.push(plain(
            Place::new(track.x(secs) - 0.75, RULER_H, 1.5, rows_h),
            0.0,
            theme.accent,
        ));
    }
    // A soft light falls to both sides of the playhead.
    let (none, some) = (glow.opacity(0.0), glow.opacity(0.19));
    for (x, colors) in [
        (playhead_x - PLAYHEAD_LIGHT, (none, some)),
        (playhead_x, (some, none)),
    ] {
        marks.push(Mark::Shade {
            place: Place::new(x, RULER_H, PLAYHEAD_LIGHT, rows_h),
            round: (0.0, 0.0),
            angle: 90.0,
            colors,
        });
    }
    marks.push(plain(
        Place::new(playhead_x - 1.0, 14.0, 2.0, foot - 14.0),
        1.0,
        ink,
    ));
    marks.push(plain(
        Place::new(playhead_x - 7.0, 0.0, 14.0, 16.0),
        5.0,
        ink,
    ));
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            for mark in &marks {
                mark.paint(bounds.origin, window, cx);
            }
        },
    )
    .absolute()
    .inset_0()
}

/// "3 new": the agent changed clips since the person looked; a click marks them seen.
fn new_changes_chip<F>(state: &AppState, theme: &KinoTheme, on_event: F) -> impl IntoElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let unread = state.unread_changes_count;
    let theme = *theme;
    crate::motion::presence_keep(
        "timeline-new-chip",
        (unread > 0).then_some(unread),
        move |unread, t| {
            div().absolute().right(px(SIDE)).top_0().opacity(t).child(
                cinema::button("timeline-mark-seen", format!("{unread} new"), &theme)
                    .spoken(format!("Mark {unread} changes as seen"))
                    .on_click(move |_, window, cx| {
                        on_event(TimelineEvent::MarkSeen, window, cx);
                    }),
            )
        },
    )
}

/// Invisible left/right 8px trim edge strips plus a body to pick, move and open the menu on.
fn clip_drag_handles<F>(
    layer: &TimelineLayer,
    (start_secs, end_secs): (f64, f64),
    place: Place,
    track: Track,
    selection_active: bool,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let edge_w = 8.0_f32.min((place.w * 0.25).max(4.0));
    let (layer_id, already_selected) = (layer.id.clone(), layer.selected);
    let id_body = layer_id.clone();
    let (id_key, on_key) = (layer_id.clone(), on_event.clone());
    let id_body_r = layer_id.clone();
    let id_left = layer_id.clone();
    let id_right = layer_id.clone();
    let on_body = on_event.clone();
    let on_body_r = on_event.clone();
    let on_left = on_event.clone();
    let on_right = on_event;

    over(place)
        .child(
            div()
                .id(SharedString::from(format!("clip-body-{layer_id}")))
                .size_full()
                .cursor_pointer()
                .role(gpui::Role::Button)
                .aria_label(layer.name.clone())
                .aria_selected(already_selected)
                .also_by_key(move |window, cx| {
                    let pick = TimelineEvent::SelectLayer {
                        id: id_key.clone(),
                        toggle: false,
                        range: false,
                    };
                    on_key(pick, window, cx);
                })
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
                    on_body(track.drag(ClipDragKind::MoveSelectedLayers, ev), window, cx);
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
                        track.drag(
                            ClipDragKind::TrimLayer {
                                layer_id: id_left.clone(),
                                edge: kino_agent::timeline_edit::TrimEdge::Start,
                                orig_start: start_secs,
                                orig_end: end_secs,
                            },
                            ev,
                        ),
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
                        track.drag(
                            ClipDragKind::TrimLayer {
                                layer_id: id_right.clone(),
                                edge: kino_agent::timeline_edit::TrimEdge::End,
                                orig_start: start_secs,
                                orig_end: end_secs,
                            },
                            ev,
                        ),
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                })
                .on_drag(TimelineClipDrag, |_, _, _, cx| cx.new(|_| gpui::Empty)),
        )
}

/// Quiet floating pill shown near the top-center of the timeline when items are actively selected.
fn render_selection_bar<F>(
    state: &AppState,
    track_left: f32,
    track_w: f32,
    theme: &KinoTheme,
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
            .control(gpui::Role::Button, words, theme)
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
        .text_size(px(13.0))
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
            .control(gpui::Role::MenuItem, words, theme)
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
            .control(gpui::Role::Button, words, theme)
            .child(crate::components::control_wash(999.0, false, theme))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(words)
    };
    let band = div()
        .absolute()
        .left(px(left))
        .top(px(18.0))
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
        .text_size(px(13.0))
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

/// The box of what stands over the rows. It hides what is under it, so its words stay readable.
fn liquid_chip(theme: &KinoTheme) -> Div {
    div().rounded(px(10.0)).bg(if theme.mode.is_dark() {
        hexa(0x000000dd)
    } else {
        hexa(0xfffffff2)
    })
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
        let usual = [Film, Lanes(1), Lanes(1), Sounds(1)];
        assert_eq!(plan_rows(187.0, &usual).film_h, 82.0);
        // The tightest step still shows a film row, four layer lanes and the sound row.
        let tight = plan_rows(187.0, &[Film, Lanes(4), Sounds(1)]);
        assert!(tight.total(&[Film, Lanes(4), Sounds(1)]) <= 187.0);
    }

    #[test]
    fn the_view_shows_64_px_a_second_and_never_more_than_the_film() {
        assert!((view_length(46.0, 1.0, 1120.0) - 17.5).abs() < 1e-3);
        assert_eq!(view_length(8.0, 1.0, 1120.0), 8.0);
        // Zoomed all the way out, a long film is in view whole.
        let floor = zoom_floor(46.0, 1120.0);
        assert!((view_length(46.0, floor, 1120.0) - 46.0).abs() < 0.01);
        // Around the middle, and never past either end.
        assert_eq!(visible_time_window(46.0, 24.0, 10.0), (19.0, 10.0));
        assert_eq!(visible_time_window(46.0, 1.0, 10.0), (0.0, 10.0));
        assert_eq!(visible_time_window(46.0, 45.0, 10.0), (36.0, 10.0));
    }
}
