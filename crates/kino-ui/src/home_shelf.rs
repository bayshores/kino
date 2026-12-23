//! The project pictures of Home. They float at the bottom of the window, or stand in one row that
//! scrolls sideways (`AppState::home_vault_open`). Every picture is one item that moves between
//! the two, so a new click always starts from where the pictures are.

use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Context, Corners, FontWeight, Pixels, Point, RenderImage, Role, Task,
    Window, canvas, div, point, prelude::*, px, size,
};

use crate::cinema::{self, ButtonSize, SlabTone};
use crate::motion::{MotionSpec, SoftValue, lerp};
use crate::projects::ProjectsEvent;
use crate::state::{AppState, ProjectMeta, ProjectsFilter};
use crate::theme::KinoTheme;

/// The window size the numbers below are measured on.
const BASE_W: f32 = 1440.0;
const BASE_H: f32 = 940.0;

/// A picture in the row, and the one under the pointer or the keyboard.
const CARD_W: f32 = 292.0;
const CARD_BIG_W: f32 = 440.0;
const CARD_GAP: f32 = 18.0;
const CARD_RADIUS: f32 = 14.0;
/// Middle of the row, and the top of the line with Find a project.
const ROW_MIDDLE_Y: f32 = 624.0;
const FIND_Y: f32 = 874.0;
const FIND_H: f32 = 42.0;
/// Closest the row's ends come to the window's sides.
const ROW_MARGIN: f32 = 48.0;
/// Closest a name comes to the window's side when its picture is partly outside.
const NAME_MARGIN: f32 = 16.0;

/// The time between one picture leaving and the next.
const STAGGER: Duration = Duration::from_millis(40);
/// Most pictures that wait for each other; the rest leave together with the last of them.
const STAGGER_MAX: u32 = 8;
/// A picture growing under the pointer.
const GROW: Duration = Duration::from_millis(450);

/// Time between redraws when only the drift moves. The fastest picture passes about 8 device
/// pixels a second, and pictures are drawn on whole device pixels, so more would show nothing.
pub(crate) const DRIFT_TICK: Duration = Duration::from_millis(100);

/// The pictures float for this long after they arrive, slower and slower over the last part, and
/// then lie still: a Home that is left open draws nothing.
const DRIFT_SECS: f32 = 9.0;
const DRIFT_OUT_SECS: f32 = 5.0;

/// Where a picture floats: middle x, middle y, width (on `BASE_W` x `BASE_H`), tilt in degrees,
/// and whether it hangs far behind (darker and out of focus).
struct Slot {
    x: f32,
    y: f32,
    w: f32,
    tilt: f32,
    far: bool,
    /// Higher ones cover lower ones.
    above: u8,
    /// Seconds of one swing sideways and one up and down, and where in the swing it starts.
    swing: (f32, f32, f32),
}

/// The newest video takes the first place.
const SLOTS: [Slot; 8] = [
    slot(235.0, 819.0, 284.0, -5.0, false, 5, (17.0, 21.0, 0.0)),
    slot(723.0, 818.0, 335.0, 3.0, false, 7, (19.0, 15.0, 1.9)),
    slot(500.0, 876.0, 228.0, 6.0, false, 4, (22.0, 16.0, 3.1)),
    slot(1015.0, 855.0, 258.0, -3.5, false, 6, (14.0, 18.0, 4.4)),
    slot(1263.0, 841.0, 239.0, 5.0, false, 5, (20.0, 17.0, 5.2)),
    slot(8.0, 866.0, 214.0, 7.0, true, 1, (21.0, 19.0, 2.4)),
    slot(1405.0, 880.0, 220.0, -5.0, true, 1, (18.0, 22.0, 0.8)),
    slot(612.0, 900.0, 206.0, -6.0, true, 1, (22.0, 20.0, 5.9)),
];

const fn slot(
    x: f32,
    y: f32,
    w: f32,
    tilt: f32,
    far: bool,
    above: u8,
    swing: (f32, f32, f32),
) -> Slot {
    Slot {
        x,
        y,
        w,
        tilt,
        far,
        above,
        swing,
    }
}

/// How much bigger or smaller everything is than on the base window.
pub(crate) fn home_scale(w: f32, h: f32) -> f32 {
    (w / BASE_W).min(h / BASE_H).clamp(0.72, 1.25)
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
}

/// Where the picture of `slot` floats after `drift` seconds.
fn float_rect(slot: &Slot, window: (f32, f32), drift: f32) -> Bounds<Pixels> {
    let s = home_scale(window.0, window.1);
    let (side, rise, start) = slot.swing;
    let turn = std::f32::consts::TAU * drift;
    let dx = 8.0 * s * (turn / side + start).sin();
    let dy = 9.0 * s * (turn / rise + start * 1.7).sin();
    let (w, h) = (slot.w * s, slot.w * s * 9.0 / 16.0);
    rect(
        slot.x / BASE_W * window.0 + dx - w * 0.5,
        window.1 - (BASE_H - slot.y) * s + dy - h * 0.5,
        w,
        h,
    )
}

/// One picture's part of the row: how large (0 to 1) and how present (0 to 1) it is.
#[derive(Clone, Copy)]
struct Part {
    big: f32,
    shown: f32,
}

/// The middle x of every picture of the row, with number `anchor` at `anchor_x`.
fn row_middles(parts: &[Part], anchor: usize, anchor_x: f32, s: f32) -> Vec<f32> {
    let mut at = 0.0;
    let mut out: Vec<f32> = parts
        .iter()
        .map(|part| {
            let w = lerp(CARD_W, CARD_BIG_W, part.big) * s * part.shown;
            let middle = at + w * 0.5;
            at += w + CARD_GAP * s * part.shown;
            middle
        })
        .collect();
    let shift = anchor_x - out.get(anchor).copied().unwrap_or(0.0);
    for middle in &mut out {
        *middle += shift;
    }
    out
}

/// Where the row may stand: the middle of picture `anchor` when that one is the large one and the
/// row's ends keep to the window. A row shorter than the window stands in its middle.
fn anchor_limits(count: usize, anchor: usize, window_w: f32, s: f32) -> (f32, f32) {
    let (small, big, gap) = (CARD_W * s, CARD_BIG_W * s, CARD_GAP * s);
    let before = anchor as f32 * (small + gap);
    let after = count.saturating_sub(anchor + 1) as f32 * (small + gap);
    let whole = before + big + after;
    if whole <= window_w - ROW_MARGIN * 2.0 {
        let middle = (window_w - whole) * 0.5 + before + big * 0.5;
        return (middle, middle);
    }
    (
        window_w - ROW_MARGIN - after - big * 0.5,
        ROW_MARGIN + before + big * 0.5,
    )
}

/// Where a picture that becomes the large one by key or on opening comes to rest: near the left,
/// with the one before it still partly in view.
fn resting_x(count: usize, anchor: usize, window_w: f32, s: f32) -> f32 {
    let (low, high) = anchor_limits(count, anchor, window_w, s);
    (window_w * 0.315).clamp(low.min(high), high.max(low))
}

struct Item {
    id: String,
    /// 0 floating, 1 in the row.
    line: SoftValue,
    /// Set until its turn to leave has come: when, and where to.
    due: Option<(Instant, f32)>,
    big: SoftValue,
    /// 0 when the search or the filter leaves it out.
    shown: SoftValue,
    /// Fades in when its picture is first ready.
    ready: SoftValue,
    slot: Option<usize>,
}

/// A picture as it stands in this frame.
#[derive(Clone)]
struct Placed {
    id: String,
    title: String,
    day: String,
    trashed: bool,
    rect: Bounds<Pixels>,
    straight: Option<Arc<RenderImage>>,
    tilted: Option<Arc<RenderImage>>,
    line: f32,
    big: f32,
    alpha: f32,
    focused: bool,
    above: u8,
}

/// What a click, the wheel or the pointer asks of the shelf.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ShelfEvent {
    /// Line the pictures up around this one.
    LineUp(String),
    /// The pointer came over this picture of the row.
    Point(String),
    Scroll(f32),
    Projects(ProjectsEvent),
}

pub(crate) type ShelfHandler = Rc<dyn Fn(ShelfEvent, &mut Window, &mut App)>;

/// The picture of a video with nothing in it yet: a plain dark blue one, made once.
fn empty_picture() -> Option<Arc<RenderImage>> {
    static MADE: std::sync::OnceLock<Option<Arc<RenderImage>>> = std::sync::OnceLock::new();
    MADE.get_or_init(|| {
        let (w, h) = (320, 180);
        // Blue, green, red, alpha: Home's own dark blue.
        crate::shell::bgra_to_render_image(w, h, [58, 32, 18, 255].repeat((w * h) as usize))
    })
    .clone()
}

/// A tilted copy of a poster, under the poster's picture id and the place it was made for.
type TiltKey = (usize, usize);
type Tilt = (TiltKey, Option<Arc<RenderImage>>);

/// Most tilted copies kept: one for every place, and as many again for posters that change.
const TILTS_KEPT: usize = SLOTS.len() * 2;

pub(crate) struct HomeShelf {
    items: Vec<Item>,
    open: bool,
    /// The large picture, and where its middle is.
    focus: Option<String>,
    anchor_x: SoftValue,
    /// Where the pointer was when the row was opened, and until when it changes nothing.
    pointer: Option<(Point<Pixels>, Instant)>,
    placed: Vec<Placed>,
    window: (f32, f32),
    /// Seconds of drift so far, and when it was last counted (`None` while it stands still).
    drift: f32,
    drift_at: Option<Instant>,
    /// Seconds until the pictures lie still.
    drift_left: f32,
    tilts: Vec<Tilt>,
    tilt_job: Option<Task<()>>,
    tilt_done: Arc<Mutex<Option<Tilt>>>,
}

impl HomeShelf {
    pub(crate) fn new() -> Self {
        Self {
            items: Vec::new(),
            open: false,
            focus: None,
            anchor_x: SoftValue::new(0.0, MotionSpec::TRAVEL),
            pointer: None,
            placed: Vec::new(),
            window: (0.0, 0.0),
            drift: 0.0,
            drift_at: None,
            drift_left: DRIFT_SECS,
            tilts: Vec::new(),
            tilt_job: None,
            tilt_done: Arc::default(),
        }
    }

    /// The large picture's id while the pictures are lined up.
    pub(crate) fn focused(&self) -> Option<&str> {
        self.focus.as_deref().filter(|_| self.open)
    }

    /// Where the picture of `id` stands now, if it is on the page.
    pub(crate) fn place_of(&self, id: &str) -> Option<Bounds<Pixels>> {
        self.placed.iter().find(|p| p.id == id).map(|p| p.rect)
    }

    /// Makes `id` the large one from where it stands, so nothing under the pointer jumps.
    pub(crate) fn point_at(&mut self, id: &str, now: Instant) {
        if self.focus.as_deref() == Some(id) || !self.items.iter().any(|item| item.id == id) {
            return;
        }
        if let Some(place) = self.place_of(id) {
            self.anchor_x.snap(f32::from(place.center().x));
        }
        self.focus = Some(id.to_string());
        self.grow_focused(now);
    }

    /// The pointer stands still at `at` while the pictures fly into their row below it.
    pub(crate) fn rest_pointer(&mut self, at: Point<Pixels>, now: Instant) {
        self.pointer = Some((at, now + MotionSpec::TRAVEL));
    }

    /// The pointer moved over picture `id`, which becomes the large one. The picture that was
    /// clicked stays large until the row stands and the pointer has moved. Whether it changed.
    pub(crate) fn pointer_moved(&mut self, id: &str, at: Point<Pixels>, now: Instant) -> bool {
        if self.focus.as_deref() == Some(id)
            || self
                .pointer
                .is_some_and(|(still, until)| still == at || now < until)
        {
            return false;
        }
        self.pointer = None;
        self.point_at(id, now);
        true
    }

    fn grow_focused(&mut self, now: Instant) {
        for item in &mut self.items {
            let large = self.focus.as_deref() == Some(item.id.as_str());
            item.big.set(if large { 1.0 } else { 0.0 }, now);
        }
    }

    fn row(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|item| item.shown.target() > 0.5)
    }

    fn focus_number(&self) -> Option<usize> {
        let focus = self.focus.as_deref()?;
        self.row().position(|item| item.id == focus)
    }

    /// The next picture to the left (-1) or right (1) becomes the large one and comes into view.
    pub(crate) fn step(&mut self, by: i32, now: Instant) {
        let ids: Vec<String> = self.row().map(|item| item.id.clone()).collect();
        let Some(at) = self.focus_number() else {
            return;
        };
        let next = (at as i32 + by).clamp(0, ids.len() as i32 - 1) as usize;
        if next != at {
            self.point_at(&ids[next], now);
            self.rest_focused(now);
        }
    }

    fn rest_focused(&mut self, now: Instant) {
        if let Some(at) = self.focus_number() {
            let s = home_scale(self.window.0, self.window.1);
            let count = self.row().count();
            self.anchor_x
                .set(resting_x(count, at, self.window.0, s), now);
        }
    }

    /// Moves the row by the wheel or two fingers. The picture that comes under the pointer
    /// becomes the large one.
    pub(crate) fn scroll(&mut self, by: f32, pointer: Point<Pixels>, now: Instant) {
        let Some(at) = self.focus_number() else {
            return;
        };
        let s = home_scale(self.window.0, self.window.1);
        let (low, high) = anchor_limits(self.row().count(), at, self.window.0, s);
        // The pointer may hold the row a little past its end (the large one grew there): never
        // pull it back against the wheel.
        let here = self.anchor_x.value_at(now);
        let to = (here + by).clamp(low.min(here), high.max(here));
        self.anchor_x.snap(to);
        for placed in &mut self.placed {
            placed.rect.origin.x += px(to - here);
        }
        let under = self
            .placed
            .iter()
            .find(|p| p.line > 0.5 && p.rect.contains(&pointer))
            .map(|p| p.id.clone());
        if let Some(id) = under {
            self.point_at(&id, now);
        }
    }

    /// Whether `at` is on a picture, its name, or the line with Find a project: a click there is
    /// not a click on the background.
    pub(crate) fn holds(&self, at: Point<Pixels>) -> bool {
        let s = home_scale(self.window.0, self.window.1);
        let find = rect(
            self.window.0 * 0.5 - 330.0,
            FIND_Y / BASE_H * self.window.1 - 8.0,
            660.0,
            FIND_H + 16.0,
        );
        find.contains(&at)
            || self.placed.iter().any(|p| {
                let mut with_name = p.rect;
                with_name.size.height += px(96.0 * s * p.line);
                with_name.contains(&at)
            })
    }

    /// Home was just opened, or the row was closed: the pictures float for a while.
    pub(crate) fn float_again(&mut self) {
        self.drift_left = DRIFT_SECS;
    }

    /// Whether the drift needs its own redraws now.
    pub(crate) fn drifts(&self) -> bool {
        self.drift_at.is_some() && !self.placed.is_empty()
    }

    /// Brings every picture to where it is in this frame. `drifting`: the window is in front and
    /// motion is allowed. `away` 0 to 1 sends the pictures below the window (the tools page).
    pub(crate) fn update<V: 'static>(
        &mut self,
        state: &AppState,
        frame: (f32, f32),
        drifting: bool,
        away: f32,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        let now = crate::motion::now();
        let reduce = crate::motion::motion_reduced(cx);
        self.window = frame;
        let open = state.home_vault_open;
        self.sync_items(state, open, now, reduce);
        if open != self.open {
            self.open = open;
            self.line_up(state, now, reduce);
        }

        // The drift stops where it is and goes on from there.
        if let Some(from) = self.drift_at.take() {
            let passed = now
                .saturating_duration_since(from)
                .min(DRIFT_TICK * 3)
                .as_secs_f32();
            self.drift += passed * (self.drift_left / DRIFT_OUT_SECS).clamp(0.0, 1.0);
            self.drift_left -= passed;
        }
        let floating = self
            .items
            .iter()
            .any(|item| item.slot.is_some() && item.line.value_at(now) < 0.99);
        let drifts = drifting && !reduce && floating && away < 0.99 && self.drift_left > 0.0;
        self.drift_at = drifts.then_some(now);

        let mut moving = false;
        for item in &mut self.items {
            if let Some((when, to)) = item.due {
                if now >= when || reduce {
                    item.line.set(to, now);
                    item.due = None;
                } else {
                    moving = true;
                }
            }
        }

        // The row, from the large picture outward.
        let s = home_scale(frame.0, frame.1);
        let parts: Vec<Part> = self
            .items
            .iter_mut()
            .map(|item| {
                let (big, grows) = item.big.step(now, reduce);
                let (shown, fades) = item.shown.step(now, reduce);
                moving |= grows || fades;
                Part { big, shown }
            })
            .collect();
        let anchor = self
            .focus
            .as_deref()
            .and_then(|id| self.items.iter().position(|item| item.id == id))
            .unwrap_or(0);
        let (anchor_x, slides) = self.anchor_x.step(now, reduce);
        moving |= slides;
        let middles = row_middles(&parts, anchor, anchor_x, s);

        let mut wanted_tilt = None;
        let mut placed = Vec::new();
        for (at, item) in self.items.iter_mut().enumerate() {
            let (line, travels) = item.line.step(now, reduce);
            moving |= travels;
            let Some(project) = state.projects.iter().find(|p| p.id == item.id) else {
                continue;
            };
            let part = parts[at];
            let w = lerp(CARD_W, CARD_BIG_W, part.big) * s;
            let h = w * 9.0 / 16.0;
            let middle_y = ROW_MIDDLE_Y / BASE_H * frame.1;
            let row = rect(middles[at] - w * 0.5, middle_y - h * 0.5, w, h);
            // A video with no place at the bottom comes up from below the window.
            let float = match item.slot {
                Some(slot) => float_rect(&SLOTS[slot], frame, self.drift),
                None => rect(
                    middles[at] - CARD_W * s * 0.5,
                    frame.1 + 40.0,
                    CARD_W * s,
                    CARD_W * s * 9.0 / 16.0,
                ),
            };
            let mut here = crate::motion::grow_window(float, row, line.clamp(0.0, 1.0));
            here.origin.y += px(away * 330.0 * s);
            let (x, right) = (f32::from(here.left()), f32::from(here.right()));
            if right < -60.0
                || x > frame.0 + 60.0
                || f32::from(here.top()) > frame.1 + 30.0
                || part.shown < 0.01
            {
                continue;
            }
            let straight = crate::projects::poster_on_screen(project).or_else(|| {
                crate::projects::has_nothing_to_show(project)
                    .then(empty_picture)
                    .flatten()
            });
            let tilted = item.slot.zip(straight.as_ref()).and_then(|(slot, image)| {
                let key = (image.id.0, slot);
                let kept = self.tilts.iter().find(|(k, _)| *k == key);
                if kept.is_none() && wanted_tilt.is_none() {
                    wanted_tilt = Some((key, image.clone()));
                }
                kept.and_then(|(_, image)| image.clone())
            });
            if tilted.is_some() || (line > 0.5 && straight.is_some()) {
                item.ready.set(1.0, now);
            }
            let (ready, fades) = item.ready.step(now, reduce);
            moving |= fades;
            placed.push(Placed {
                id: item.id.clone(),
                title: project.title.clone(),
                day: day_words(project),
                trashed: project.trashed,
                rect: here,
                straight,
                tilted,
                line,
                big: part.big,
                alpha: part.shown * lerp(ready, 1.0, line) * (1.0 - away),
                focused: at == anchor,
                above: item.slot.map_or(0, |slot| SLOTS[slot].above),
            });
        }
        placed.sort_by_key(|p| p.above);
        self.placed = placed;
        self.items
            .retain(|item| item.shown.target() > 0.0 || item.shown.is_moving());

        self.keep_tilts(wanted_tilt, window, cx);
        if moving {
            window.request_animation_frame();
        }
    }

    /// The items follow the project list, the filter and the search.
    fn sync_items(&mut self, state: &AppState, open: bool, now: Instant, reduce: bool) {
        // The filter and the search belong to the row; what floats is always the newest videos.
        let wanted: Vec<&ProjectMeta> = if open {
            crate::projects::listed_videos(state)
        } else {
            crate::projects::newest_videos(state, usize::MAX)
        };
        for (at, project) in wanted.iter().enumerate() {
            match self.items.iter().position(|item| item.id == project.id) {
                Some(old) => {
                    self.items[old].shown.set(1.0, now);
                    if old > at {
                        let item = self.items.remove(old);
                        self.items.insert(at, item);
                    }
                }
                None => {
                    let line = if self.open { 1.0 } else { 0.0 };
                    let mut shown =
                        SoftValue::fade(if self.open { 0.0 } else { 1.0 }, MotionSpec::TRAVEL / 2);
                    shown.set(1.0, now);
                    self.items.insert(
                        at.min(self.items.len()),
                        Item {
                            id: project.id.clone(),
                            line: SoftValue::new(line, MotionSpec::TRAVEL),
                            due: None,
                            big: SoftValue::new(0.0, GROW),
                            shown,
                            ready: SoftValue::fade(0.0, MotionSpec::TRAVEL / 2),
                            slot: None,
                        },
                    );
                }
            }
        }
        for item in &mut self.items {
            if !wanted.iter().any(|p| p.id == item.id) {
                item.shown.set(0.0, now);
            }
        }
        // Places are handed out while floating only, so a filter does not move pictures around.
        if !open {
            self.hand_out_places(&wanted);
        }
        // The large one left the row (search, trash): the one nearest to it takes over.
        if open && self.open && self.focus_number().is_none() {
            let old = self
                .focus
                .as_deref()
                .and_then(|id| self.items.iter().position(|item| item.id == id))
                .unwrap_or(0);
            let next = self
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.shown.target() > 0.5)
                .min_by_key(|(at, _)| at.abs_diff(old))
                .map(|(_, item)| item.id.clone());
            if let Some(id) = next {
                self.focus = Some(id);
                self.grow_focused(now);
                self.rest_focused(now);
                if reduce {
                    self.anchor_x.snap(self.anchor_x.target());
                }
            }
        }
    }

    /// The newest videos float, those with nothing in them yet only where places are left. Who
    /// floats already keeps its place, so an answer about one picture never moves another.
    fn hand_out_places(&mut self, newest: &[&ProjectMeta]) {
        let mut floats = newest.to_vec();
        floats.sort_by_key(|p| crate::projects::has_nothing_to_show(p));
        floats.truncate(SLOTS.len());
        for item in &mut self.items {
            if !floats.iter().any(|p| p.id == item.id) {
                item.slot = None;
            }
        }
        // An only project floats in the middle.
        let only = (floats.len() == 1).then_some(1);
        for project in floats {
            let mut free = (0..SLOTS.len())
                .filter(|slot| self.items.iter().all(|item| item.slot != Some(*slot)));
            let place = only.or_else(|| free.next());
            if let Some(item) = self.items.iter_mut().find(|item| item.id == project.id)
                && (item.slot.is_none() || only.is_some())
            {
                item.slot = place;
            }
        }
    }

    /// Sends the pictures to the row, or back to floating, one a little after the other.
    fn line_up(&mut self, state: &AppState, now: Instant, reduce: bool) {
        if self.open {
            let known = |id: &str| self.row().any(|item| item.id == id);
            if self.focus.as_deref().is_none_or(|id| !known(id)) {
                self.focus = Some(state.project.id.clone())
                    .filter(|id| known(id))
                    .or_else(|| self.row().next().map(|item| item.id.clone()));
            }
            self.grow_focused(now);
            // The row is built where it will stand; the pictures fly to it.
            self.rest_focused(now);
            self.anchor_x.snap(self.anchor_x.target());
        } else {
            self.float_again();
        }
        let to = if self.open { 1.0 } else { 0.0 };
        let center = self.focus_number().unwrap_or(0);
        for (at, item) in self.items.iter_mut().enumerate() {
            let turn = (at.abs_diff(center) as u32).min(STAGGER_MAX);
            if reduce || turn == 0 {
                item.line.set(to, now);
                item.due = None;
            } else {
                item.due = Some((now + STAGGER * turn, to));
            }
        }
    }

    /// The row stands (or the pictures float) from the first frame of a page that comes in, so a
    /// video's picture flies to a place that keeps still.
    pub(crate) fn settle(&mut self, open: bool) {
        self.open = open;
        for item in &mut self.items {
            item.line.snap(if open { 1.0 } else { 0.0 });
            item.due = None;
        }
    }

    pub(crate) fn focus_on(&mut self, id: &str) {
        self.focus = Some(id.to_string());
    }

    /// Takes in a finished tilted copy, starts the next one, and lets the oldest go.
    fn keep_tilts<V: 'static>(
        &mut self,
        wanted: Option<(TiltKey, Arc<RenderImage>)>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        let done = self
            .tilt_done
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(tilt) = done {
            self.tilt_job = None;
            self.tilts.push(tilt);
            while self.tilts.len() > TILTS_KEPT {
                if let (_, Some(old)) = self.tilts.remove(0) {
                    cx.drop_image(old, Some(window));
                }
            }
            window.request_animation_frame();
        }
        if self.tilt_job.is_some() {
            return;
        }
        let Some((key, image)) = wanted else {
            return;
        };
        let work = cx.background_executor().spawn(async move {
            let slot = &SLOTS[key.1];
            let size = image.size(0);
            let (w, h) = (size.width.0.max(0) as usize, size.height.0.max(0) as usize);
            image
                .as_bytes(0)
                .and_then(|bytes| tilted_copy(bytes, w, h, slot))
                .and_then(|(bgra, w, h)| crate::shell::bgra_to_render_image(w, h, bgra))
        });
        let done = self.tilt_done.clone();
        self.tilt_job = Some(cx.spawn(async move |view, cx| {
            let image = work.await;
            *done.lock().unwrap_or_else(PoisonError::into_inner) = Some((key, image));
            view.update(cx, |_, cx| cx.notify()).ok();
        }));
    }

    /// The pictures as `update` left them. Without `on_event` they take no clicks.
    pub(crate) fn draw(
        &self,
        state: &AppState,
        theme: &KinoTheme,
        search_focused: bool,
        on_event: Option<&ShelfHandler>,
    ) -> AnyElement {
        let s = home_scale(self.window.0, self.window.1);
        let line = self
            .placed
            .iter()
            .map(|p| p.line)
            .fold(if self.open { 0.02 } else { 0.0 }, f32::max);
        let mut layer = div().absolute().inset_0().size_full();
        if let Some(on_event) = on_event.filter(|_| self.open) {
            let on_event = on_event.clone();
            layer = layer.child(
                div()
                    .id("home-row")
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(ROW_MIDDLE_Y / BASE_H * self.window.1 - 134.0 * s))
                    .h(px(330.0 * s))
                    .on_scroll(move |event, window, cx| {
                        let by = event.delta.pixel_delta(px(40.0));
                        let (x, y) = (f32::from(by.x), f32::from(by.y));
                        let by = if x.abs() >= y.abs() { x } else { y };
                        on_event(ShelfEvent::Scroll(by), window, cx);
                        cx.stop_propagation();
                    }),
            );
        }
        for placed in &self.placed {
            layer = layer.child(self.picture(placed, theme, s, on_event));
        }
        // With every project in the trash no picture floats: the way to them stands alone.
        let nothing = self.row().next().is_none() && !state.projects.is_empty();
        let line = if nothing { 1.0 } else { line };
        if line > 0.01 {
            layer = layer.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(FIND_Y / BASE_H * self.window.1))
                    .flex()
                    .justify_center()
                    .opacity(line.clamp(0.0, 1.0))
                    .child(find_line(state, theme, search_focused, on_event)),
            );
            if self.open && self.row().next().is_none() {
                layer = layer.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(ROW_MIDDLE_Y / BASE_H * self.window.1 - 14.0))
                        .flex()
                        .justify_center()
                        .text_size(px(20.0))
                        .text_color(cinema::ink(theme))
                        .child(crate::reach::says(
                            if state.projects_query.trim().is_empty() {
                                "Nothing here"
                            } else {
                                "No project with that name"
                            },
                        )),
                );
            }
        }
        layer.into_any_element()
    }

    fn picture(
        &self,
        placed: &Placed,
        theme: &KinoTheme,
        s: f32,
        on_event: Option<&ShelfHandler>,
    ) -> AnyElement {
        let r = placed.rect;
        let (w, h) = (r.size.width, r.size.height);
        // The straight picture comes in over the tilted one, which then goes: both are never
        // half clear at once, so the picture does not blink on its way.
        let (straight_a, tilted_a) = if placed.tilted.is_some() {
            (
                (placed.line / 0.4).clamp(0.0, 1.0),
                1.0 - ((placed.line - 0.3) / 0.3).clamp(0.0, 1.0),
            )
        } else {
            (if placed.line > 0.0 { 1.0 } else { 0.0 }, 0.0)
        };
        let radius = lerp(10.0, CARD_RADIUS, placed.line);
        // A video opens out of its picture and comes back into it (`shell_pages`).
        let place = crate::projects::card_picture_key(&placed.id);
        let mut frame = div()
            .id(gpui::ElementId::Name(
                format!("home-poster-{}", placed.id).into(),
            ))
            .absolute()
            .left(r.origin.x)
            .top(r.origin.y)
            .w(w)
            .h(h)
            .opacity(placed.alpha.clamp(0.0, 1.0) * crate::motion::place_opacity(&place));
        if placed.straight.is_none() && placed.line > 0.0 {
            frame = frame.child(
                cinema::slab(SlabTone::Shade, theme)
                    .size_full()
                    .opacity(placed.line),
            );
        }
        if let Some(image) = placed.tilted.clone().filter(|_| tilted_a > 0.0) {
            let margin = w * TILT_MARGIN;
            frame = frame.child(
                div()
                    .absolute()
                    .left(-margin)
                    .top(-margin)
                    .w(w + margin * 2.0)
                    .h(h + margin * 2.0)
                    .opacity(tilted_a)
                    .child(paint_picture(image, 0.0)),
            );
        }
        if let Some(image) = placed.straight.clone().filter(|_| straight_a > 0.0) {
            frame = frame.child(
                div()
                    .size_full()
                    .opacity(straight_a)
                    .child(paint_picture(image, radius)),
            );
        }
        if on_event.is_some() {
            frame = frame.child(
                div()
                    .absolute()
                    .inset_0()
                    .child(crate::motion::remember_place(place)),
            );
        }
        if let Some(on_event) = on_event.filter(|_| !placed.trashed) {
            let (open, id) = (self.open, placed.id.clone());
            let click = on_event.clone();
            let ink = cinema::ink(theme);
            frame = frame
                .role(Role::Button)
                .aria_label(if open {
                    format!("Open {}", placed.title)
                } else {
                    format!("Show all projects, {} first", placed.title)
                })
                .tab_index(0)
                .rounded(px(radius))
                .focus_visible(move |f| f.border_2().border_color(ink))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let event = if open {
                        ShelfEvent::Projects(ProjectsEvent::OpenProject(id.clone()))
                    } else {
                        ShelfEvent::LineUp(id.clone())
                    };
                    click(event, window, cx);
                });
        }
        if let Some(on_event) = on_event.filter(|_| self.open) {
            let (point, id) = (on_event.clone(), placed.id.clone());
            frame = frame.on_mouse_move(move |_, window, cx| {
                point(ShelfEvent::Point(id.clone()), window, cx);
            });
        }
        // Names wait until the row almost stands, so none passes over another.
        let named = ((placed.line - 0.92) / 0.08).clamp(0.0, 1.0) * placed.alpha;
        if named < 0.01 {
            return frame.into_any_element();
        }
        div()
            .child(frame)
            .child(self.name(placed, theme, s, named, on_event))
            .into_any_element()
    }

    /// The name and the last opened day under a picture of the row, and what can be done with the
    /// project beside the large one.
    fn name(
        &self,
        placed: &Placed,
        theme: &KinoTheme,
        s: f32,
        alpha: f32,
        on_event: Option<&ShelfHandler>,
    ) -> AnyElement {
        let r = placed.rect;
        let left = f32::from(r.left()).max(NAME_MARGIN);
        let width = (f32::from(r.right()) - left).max(0.0);
        let ink = cinema::ink(theme);
        let (name, day) = (lerp(18.0, 26.0, placed.big), lerp(16.0, 17.0, placed.big));
        let mut line = div()
            .absolute()
            .left(px(left))
            .top(r.bottom() + px(lerp(14.0, 16.0, placed.big) * s.min(1.0)))
            .w(px(width))
            .opacity(alpha)
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(ink)
                    .child(
                        div()
                            .text_size(px(name))
                            .line_height(gpui::relative(1.3))
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(placed.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(day))
                            .line_height(gpui::relative(1.4))
                            .truncate()
                            .child(placed.day.clone()),
                    ),
            );
        if let Some(on_event) = on_event.filter(|_| placed.focused && self.open) {
            let stands = ((placed.line - 0.97) / 0.03).clamp(0.0, 1.0);
            let shown = ((placed.big - 0.5) / 0.5).clamp(0.0, 1.0) * stands;
            if shown > 0.01 {
                line = line.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .gap(px(6.0))
                        .opacity(shown)
                        .children(actions(placed, theme, on_event)),
                );
            }
        }
        line.into_any_element()
    }
}

/// What can be done with a project besides opening it.
fn actions(placed: &Placed, theme: &KinoTheme, on_event: &ShelfHandler) -> Vec<AnyElement> {
    let id = placed.id.clone();
    let list: [(&str, String, ProjectsEvent); 2] = if placed.trashed {
        [
            (
                "Restore",
                format!("Restore {}", placed.title),
                ProjectsEvent::RestoreProject(id.clone()),
            ),
            (
                "Delete forever",
                format!("Delete {} forever", placed.title),
                ProjectsEvent::DeleteProjectForever(id),
            ),
        ]
    } else {
        [
            (
                "Copy",
                format!("Make a copy of {}", placed.title),
                ProjectsEvent::DuplicateProject(id.clone()),
            ),
            (
                "Trash",
                format!("Move {} to the trash", placed.title),
                ProjectsEvent::TrashProject(id),
            ),
        ]
    };
    list.into_iter()
        .map(|(label, spoken, event)| {
            let on_event = on_event.clone();
            cinema::button(
                gpui::ElementId::Name(format!("home-{label}-{}", placed.id).into()),
                label,
                theme,
            )
            .size(ButtonSize::Small)
            .spoken(spoken)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_event(ShelfEvent::Projects(event.clone()), window, cx);
            })
            .into_any_element()
        })
        .collect()
}

/// Whether the search is in use: then it stands where its button was.
fn finding(state: &AppState, search_focused: bool) -> bool {
    search_focused
        || !state.projects_query.trim().is_empty()
        || state.projects_trash_tab
        || state.projects_filter != ProjectsFilter::Mine
}

/// "Find a project", or the search field with the choice of which projects the row shows.
fn find_line(
    state: &AppState,
    theme: &KinoTheme,
    search_focused: bool,
    on_event: Option<&ShelfHandler>,
) -> AnyElement {
    let send: ShelfHandler = match on_event {
        Some(on_event) => on_event.clone(),
        None => Rc::new(|_, _, _| {}),
    };
    if !finding(state, search_focused) {
        return cinema::button("home-find", "Find a project", theme)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                send(ShelfEvent::Projects(ProjectsEvent::FocusSearch), window, cx);
            })
            .into_any_element();
    }
    let ink = cinema::ink(theme);
    let focus = send.clone();
    let field = cinema::slab(SlabTone::Shade, theme)
        .id("home-find-field")
        .role(Role::TextInput)
        .aria_label("Find a project")
        .w(px(280.0))
        .h(px(40.0))
        .px(px(16.0))
        .rounded(px(12.0))
        .flex()
        .items_center()
        .text_size(px(16.0))
        .cursor_text()
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            focus(ShelfEvent::Projects(ProjectsEvent::FocusSearch), window, cx);
        })
        .child(crate::input::render_editable_line(
            &state.projects_query,
            "Find a project",
            search_focused,
            ink,
            theme,
        ));
    let picked = if state.projects_trash_tab {
        ProjectsFilter::Trash
    } else {
        state.projects_filter
    };
    // The projects of kino's own checks get a choice only when there are any.
    let tests = crate::projects::has_test_projects(state) || picked == ProjectsFilter::Tests;
    let choices: Vec<(ProjectsFilter, &str)> = [
        (ProjectsFilter::Mine, "Yours"),
        (ProjectsFilter::Tests, "Tests"),
        (ProjectsFilter::Trash, "Trash"),
    ]
    .into_iter()
    .filter(|(filter, _)| tests || *filter != ProjectsFilter::Tests)
    .collect();
    let labels = choices.iter().map(|(_, label)| *label);
    let at = choices.iter().position(|(filter, _)| *filter == picked);
    let filters: Vec<ProjectsFilter> = choices.iter().map(|(filter, _)| *filter).collect();
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(field)
        .child(
            div().w(px(222.0)).child(
                cinema::choice_row(
                    "home-find-filter",
                    "Which projects",
                    labels,
                    at.unwrap_or(0),
                    theme,
                )
                .compact()
                .on_pick(move |picked, window, cx| {
                    if let Some(filter) = filters.get(picked) {
                        send(
                            ShelfEvent::Projects(ProjectsEvent::SetFilter(*filter)),
                            window,
                            cx,
                        );
                    }
                }),
            ),
        )
        .into_any_element()
}

/// The day a project was last opened, in words, and the folder it is kept in.
fn day_words(project: &ProjectMeta) -> String {
    let day = crate::projects::last_opened_day(&project.updated_label);
    match project.folder.as_deref().map(str::trim) {
        Some(folder) if !folder.is_empty() => format!("{day}, in {folder}"),
        _ => day,
    }
}

/// `image` filling its box, cut to it and rounded.
fn paint_picture(image: Arc<RenderImage>, radius: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let real = image.size(0);
            let whole =
                crate::motion::cover_bounds(bounds, real.width.0 as f32, real.height.0 as f32);
            window
                .paint_image(
                    bounds,
                    whole,
                    Corners::all(px(radius)),
                    image.clone(),
                    0,
                    false,
                )
                .ok();
        },
    )
    .size_full()
}

/// Room around a tilted copy for its corners and its shadow, as a share of the picture's width.
const TILT_MARGIN: f32 = 0.15;

/// The picture of `slot` turned by its tilt, with round smooth corners and a soft shadow on a
/// clear ground. GPUI cannot turn a picture, so this is drawn once. Bytes in and out are BGRA.
fn tilted_copy(bgra: &[u8], w: usize, h: usize, slot: &Slot) -> Option<(Vec<u8>, u32, u32)> {
    if w == 0 || h == 0 || bgra.len() < w * h * 4 {
        return None;
    }
    // One and a half pixels per point: the posters themselves are 320 pixels wide.
    let scale = 1.5;
    let (pw, ph) = (slot.w * scale, slot.w * scale * 9.0 / 16.0);
    let margin = pw * TILT_MARGIN;
    let (ow, oh) = (
        (pw + margin * 2.0).round() as usize,
        (ph + margin * 2.0).round() as usize,
    );
    let (sin, cos) = slot.tilt.to_radians().sin_cos();
    let radius = 10.0 * scale;
    let (blur, light) = if slot.far { (3.0, 0.5) } else { (0.0, 1.0) };
    let cover = (pw / w as f32).max(ph / h as f32);

    let take = |x: f32, y: f32| -> [f32; 3] {
        let (x, y) = (x.clamp(0.0, (w - 1) as f32), y.clamp(0.0, (h - 1) as f32));
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = (x.fract(), y.fract());
        let at = |x: usize, y: usize, c: usize| f32::from(bgra[(y * w + x) * 4 + c]);
        [0, 1, 2].map(|c| {
            lerp(
                lerp(at(x0, y0, c), at(x1, y0, c), fx),
                lerp(at(x0, y1, c), at(x1, y1, c), fx),
                fy,
            )
        })
    };
    // Distance to the edge of the round-cornered picture, inside is below 0.
    let edge = |x: f32, y: f32| -> f32 {
        let (qx, qy) = (x.abs() - (pw * 0.5 - radius), y.abs() - (ph * 0.5 - radius));
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
    };

    let mut out = vec![0; ow * oh * 4];
    for (at, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (at % ow) as f32 + 0.5 - ow as f32 * 0.5;
        let y = (at / ow) as f32 + 0.5 - oh as f32 * 0.5;
        let turn = |x: f32, y: f32| (x * cos + y * sin, y * cos - x * sin);
        let (px_, py) = turn(x, y);
        let inside = (0.5 - edge(px_, py)).clamp(0.0, 1.0);
        let (sx, sy) = turn(x, y - 8.0 * scale);
        let reach = 20.0 * scale;
        let far = ((edge(sx, sy) + reach * 0.4) / reach).clamp(0.0, 1.0);
        let shadow = 0.5 * (1.0 - far) * (1.0 - far);
        let alpha = inside + shadow * (1.0 - inside);
        if alpha <= 0.0 {
            continue;
        }
        if inside > 0.0 {
            let (ix, iy) = (
                px_ / cover + w as f32 * 0.5 - 0.5,
                py / cover + h as f32 * 0.5 - 0.5,
            );
            let color = if blur > 0.0 {
                let mut sum = [0.0; 3];
                for by in -2..=2 {
                    for bx in -2..=2 {
                        let c = take(ix + bx as f32 * blur, iy + by as f32 * blur);
                        for (sum, c) in sum.iter_mut().zip(c) {
                            *sum += c / 25.0;
                        }
                    }
                }
                sum
            } else {
                take(ix, iy)
            };
            for (p, c) in pixel.iter_mut().zip(color) {
                *p = (c * light * inside / alpha).round().min(255.0) as u8;
            }
        }
        pixel[3] = (alpha * 255.0).round() as u8;
    }
    Some((out, ow as u32, oh as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_grows_around_the_large_picture_and_keeps_to_the_window() {
        let small = Part {
            big: 0.0,
            shown: 1.0,
        };
        let mut parts = [small; 4];
        let before = row_middles(&parts, 2, 700.0, 1.0);
        parts[2].big = 1.0;
        let after = row_middles(&parts, 2, 700.0, 1.0);
        assert_eq!((before[2], after[2]), (700.0, 700.0));
        assert!((after[1] - before[1] + (CARD_BIG_W - CARD_W) * 0.5).abs() < 0.01);

        // Left out by the search, a picture leaves no hole.
        parts[1].shown = 0.0;
        let closed = row_middles(&parts, 2, 700.0, 1.0);
        assert!((closed[0] - (700.0 - CARD_BIG_W * 0.5 - CARD_GAP - CARD_W * 0.5)).abs() < 0.01);

        // The first picture never leaves the left margin, two pictures stand in the middle.
        assert_eq!(resting_x(9, 0, 1440.0, 1.0), ROW_MARGIN + CARD_BIG_W * 0.5);
        let (low, high) = anchor_limits(1, 0, 1440.0, 1.0);
        assert_eq!((low, high), (720.0, 720.0));
    }

    #[test]
    fn nothing_floats_without_projects_and_an_only_one_floats_in_the_middle() {
        let mut state = AppState::demo_empty_1s();
        let only = state.projects.clone();
        state.projects.clear();
        let mut shelf = HomeShelf::new();
        shelf.sync_items(&state, false, crate::motion::now(), false);
        assert!(shelf.items.is_empty());
        state.projects = only;
        shelf.sync_items(&state, false, crate::motion::now(), false);
        assert_eq!(shelf.items.len(), 1);
        assert_eq!(shelf.items[0].slot, Some(1));
    }

    #[test]
    fn a_video_with_nothing_in_it_gives_its_place_away_and_moves_no_other() {
        let mut state = AppState::demo_empty_1s();
        let one = state.projects[0].clone();
        state.projects = (0..SLOTS.len() + 1)
            .map(|n| ProjectMeta {
                id: format!("shelf-{n}"),
                title: format!("Video {n}"),
                ..one.clone()
            })
            .collect();
        let mut shelf = HomeShelf::new();
        let places = |shelf: &mut HomeShelf, state: &AppState| {
            shelf.sync_items(state, false, crate::motion::now(), false);
            let mut places: Vec<(String, Option<usize>)> = shelf
                .items
                .iter()
                .map(|item| (item.id.clone(), item.slot))
                .collect();
            places.sort();
            places
        };
        let before = places(&mut shelf, &state);
        let last = before.iter().position(|(_, slot)| slot.is_none()).unwrap();
        let gone = before
            .iter()
            .position(|(_, slot)| *slot == Some(2))
            .unwrap();
        crate::projects::store_poster(&before[gone].0, one.rev, None);
        let mut wanted = before.clone();
        (wanted[last].1, wanted[gone].1) = (Some(2), None);
        assert_eq!(places(&mut shelf, &state), wanted);
    }

    #[test]
    fn a_tilted_copy_has_clear_corners_and_a_whole_middle() {
        let red = [0, 0, 255, 255].repeat(32 * 18);
        let (out, w, h) = tilted_copy(&red, 32, 18, &SLOTS[0]).unwrap();
        assert_eq!(out[3], 0);
        let middle = ((h / 2 * w + w / 2) * 4) as usize;
        assert_eq!(&out[middle..middle + 4], &[0, 0, 255, 255]);
    }
}
