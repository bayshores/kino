//! Matching cuts: pairs of moments from different clips where one shot carries into the next, so
//! the eye does not start over at the cut. Three things can carry it, each scored from 0 to 1 on
//! its own scale:
//!
//! - outline: the two subjects laid over each other cover the same part of the frame (a wheel
//!   becomes a moon). Without a subject, the lines of the two pictures may line up instead.
//! - place: the two subjects sit at the same spot at the same size.
//! - movement: what the eye follows (else the camera) moves the same way at a like speed.
//!
//! The incoming shot may be zoomed up to `ZOOM_MOST` and shifted to line up, never so far that an
//! edge of the clip shows. Everything here is math on measured numbers; `kino-agent` measures.

use serde::{Deserialize, Serialize};

/// The most a correction enlarges the incoming shot.
pub const ZOOM_MOST: f64 = 1.35;
/// The grid a subject's outline is kept on: columns and rows over the whole picture.
pub const OUTLINE_GRID: (usize, usize) = (48, 27);
/// The grid the picture's lines are kept on.
pub const LINES_GRID: (usize, usize) = (24, 14);
/// What an outgoing shot needs before the cut and an incoming one after it, in seconds.
pub const ROOM_BEFORE: f64 = 0.5;
pub const ROOM_AFTER: f64 = 0.8;
/// A pair scoring less is not worth showing.
pub const SCORE_LEAST: f64 = 0.45;
/// The most moments compared in one go, over all clips: more are thinned out evenly.
const MOMENTS_MOST: usize = 900;
/// Pairs of two clips that get the slow outline score, per way of being picked.
const FINALISTS: usize = 16;

/// A subject: its box as shares of the picture [x, y, w, h], and its outline as one number a row
/// of `OUTLINE_GRID`, the leftmost cell in the highest bit. No rows: only the box is known.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Subject {
    pub rect: [f64; 4],
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<u64>,
}

/// How the picture moves, as shares of its width and height a second (right and down are plus).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Movement {
    /// The subject on screen, camera included: what the eye follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<[f64; 2]>,
    /// Everything around the subject.
    pub camera: [f64; 2],
}

/// What was measured at one moment of a clip.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Moment {
    /// Seconds in the file.
    pub t: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<Subject>,
    /// How strong the edges are in each cell of `LINES_GRID`, 0 to 15.
    pub lines: Vec<u8>,
    /// The movement that leads into this moment, and the one that follows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Movement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Movement>,
    /// Mean light, 0 to 1, and mean red, green and blue.
    pub light: f64,
    pub color: [f64; 3],
    /// Seconds of the same shot before and after this moment.
    pub room: [f64; 2],
}

/// One clip's moments; `aspect` is its width over its height.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipMoments {
    pub aspect: f64,
    pub moments: Vec<Moment>,
}

/// How the incoming shot is enlarged about the frame's middle and then shifted (shares of the
/// frame's width and height).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Correction {
    pub zoom: f64,
    pub shift: [f64; 2],
}

impl Correction {
    pub const NONE: Self = Self {
        zoom: 1.0,
        shift: [0.0, 0.0],
    };

    /// Whether the incoming shot has to move at all to line up.
    pub fn is_needed(&self) -> bool {
        self.zoom > 1.015 || self.shift.iter().any(|s| s.abs() > 0.008)
    }
}

/// What carries the eye over the cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Outline,
    Lines,
    Place,
    Movement,
}

/// Two moments compared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Match {
    pub score: f64,
    pub reason: Reason,
    pub outline: f64,
    pub lines: f64,
    pub place: f64,
    pub movement: f64,
    pub correction: Correction,
}

/// A pair of moments: `from` and `to` are (clip, moment) numbers in the lists given.
#[derive(Debug, Clone, PartialEq)]
pub struct Pair {
    pub from: (usize, usize),
    pub to: (usize, usize),
    pub found: Match,
}

/// 0 at `low` or less, 1 at `high` or more, a straight line between.
fn ramp(value: f64, low: f64, high: f64) -> f64 {
    ((value - low) / (high - low)).clamp(0.0, 1.0)
}

/// Where a clip's whole picture sits in the frame: its size and its middle, as shares of the frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub size: [f64; 2],
    pub middle: [f64; 2],
}

impl View {
    /// A clip filling a frame of another shape, cropped evenly on both sides.
    pub fn cover(clip: f64, frame: f64) -> Self {
        Self {
            size: [(clip / frame).max(1.0), (frame / clip).max(1.0)],
            middle: [0.5, 0.5],
        }
    }

    /// Whether the clip reaches every edge of the frame.
    pub fn fills(&self) -> bool {
        (0..2).all(|axis| {
            let (low, high) = self.reach(axis);
            low <= -0.499 && high >= 0.499
        })
    }

    /// The clip's two edges on an axis, from the middle of the frame.
    fn reach(&self, axis: usize) -> (f64, f64) {
        let middle = self.middle[axis] - 0.5;
        (
            middle - self.size[axis] / 2.0,
            middle + self.size[axis] / 2.0,
        )
    }
}

/// A subject as it stands in the frame: its middle and size as shares of the frame.
#[derive(Debug, Clone, Copy)]
struct Placed {
    middle: [f64; 2],
    size: [f64; 2],
    /// How much of it the frame shows: 1 whole or cut by one edge (a person's legs), less when
    /// two or more edges cut it, since it is then more a backdrop than a shape.
    whole: f64,
}

fn placed(subject: &Subject, view: &View) -> Option<Placed> {
    let mut middle = [0.0; 2];
    let mut size = [0.0; 2];
    let mut edges = 0;
    for axis in 0..2 {
        let at = |share: f64| ((share - 0.5) * view.size[axis] + view.middle[axis]).clamp(0.0, 1.0);
        let start = at(subject.rect[axis]);
        let end = at(subject.rect[axis] + subject.rect[axis + 2]);
        if end - start < 0.01 {
            return None;
        }
        middle[axis] = (start + end) / 2.0;
        size[axis] = end - start;
        edges += usize::from(start < 0.012) + usize::from(end > 0.988);
    }
    // A subject filling the whole frame says nothing about where to look.
    (size[0] * size[1] <= 0.85).then_some(Placed {
        middle,
        size,
        whole: [1.0, 1.0, 0.9, 0.35, 0.1][edges],
    })
}

/// The zoom and shift that lay `to` over `from`, as far as the clip's own picture reaches.
fn line_up(from: &Placed, to: &Placed, view: &View) -> Correction {
    if !view.fills() {
        return Correction::NONE;
    }
    let wanted = ((from.size[0] * from.size[1]) / (to.size[0] * to.size[1])).sqrt();
    // The zoom at which the clip still reaches both edges with the two middles lined up.
    let zoom_least = |axis: usize| {
        let (goal, own) = (from.middle[axis] - 0.5, to.middle[axis] - 0.5);
        let (low, high) = view.reach(axis);
        ((goal + 0.5) / (own - low).max(0.05)).max((0.5 - goal) / (high - own).max(0.05))
    };
    // Lining up the middles may take a little more zoom than the size alone asks for.
    let zoom = wanted
        .max((wanted * 1.12).min(zoom_least(0).max(zoom_least(1))))
        .clamp(1.0, ZOOM_MOST);
    let mut shift = [0.0; 2];
    for axis in 0..2 {
        let (low, high) = view.reach(axis);
        let (least, most) = (0.5 - high * zoom, -0.5 - low * zoom);
        let wanted = from.middle[axis] - 0.5 - (to.middle[axis] - 0.5) * zoom;
        shift[axis] = wanted.clamp(least.min(0.0), most.max(0.0));
    }
    Correction { zoom, shift }
}

fn corrected(to: &Placed, fix: &Correction) -> Placed {
    let mut out = *to;
    for axis in 0..2 {
        out.middle[axis] = (to.middle[axis] - 0.5) * fix.zoom + 0.5 + fix.shift[axis];
        out.size[axis] = to.size[axis] * fix.zoom;
    }
    out
}

/// How well two placed subjects sit on each other: middle, width and height.
fn place_score(from: &Placed, to: &Placed, frame: f64) -> f64 {
    let away = ((from.middle[0] - to.middle[0]) * frame).hypot(from.middle[1] - to.middle[1]);
    let near = (-(away / 0.1).powi(2)).exp();
    let alike = |axis: usize| {
        let (a, b) = (from.size[axis], to.size[axis]);
        a.min(b) / a.max(b)
    };
    let size = ramp((alike(0) * alike(1)).sqrt(), 0.45, 0.95);
    // A speck in the same place barely holds the eye.
    let seen = ramp((from.size[0] * from.size[1]).sqrt(), 0.08, 0.22);
    near * size * seen * from.whole.min(to.whole)
}

/// Whether the outline fills the cell at `point`, a share of the clip's own picture.
fn filled(rows: &[u64], point: [f64; 2]) -> bool {
    if !point.iter().all(|share| (0.0..1.0).contains(share)) {
        return false;
    }
    let (columns, count) = OUTLINE_GRID;
    let x = (point[0] * columns as f64) as usize;
    let y = (point[1] * count as f64) as usize;
    rows.get(y)
        .is_some_and(|row| (row >> (columns - 1 - x)) & 1 == 1)
}

/// The share of the frame both outlines cover over the share either covers.
fn overlap(from: (&Subject, &View), to: (&Subject, &View), fix: &Correction) -> f64 {
    let (columns, rows) = OUTLINE_GRID;
    let own = |view: &View, point: [f64; 2]| {
        [0, 1].map(|axis| (point[axis] - view.middle[axis]) / view.size[axis] + 0.5)
    };
    let (mut both, mut either) = (0u32, 0u32);
    for y in 0..rows {
        for x in 0..columns {
            let point = [
                (x as f64 + 0.5) / columns as f64,
                (y as f64 + 0.5) / rows as f64,
            ];
            let back = [0, 1].map(|axis| (point[axis] - 0.5 - fix.shift[axis]) / fix.zoom + 0.5);
            let a = filled(&from.0.rows, own(from.1, point));
            let b = filled(&to.0.rows, own(to.1, back));
            both += u32::from(a && b);
            either += u32::from(a || b);
        }
    }
    if either == 0 {
        0.0
    } else {
        f64::from(both) / f64::from(either)
    }
}

/// How alike two movements are: direction, speed, and enough of it to see.
fn movement_score(a: [f64; 2], b: [f64; 2]) -> f64 {
    let (fast, slow) = {
        let (a, b) = (a[0].hypot(a[1]), b[0].hypot(b[1]));
        (a.max(b), a.min(b))
    };
    if slow < 0.05 {
        return 0.0;
    }
    let turn = (a[0] * b[0] + a[1] * b[1]) / (fast * slow);
    ramp(turn, 0.75, 0.98) * ramp(slow, 0.05, 0.25) * (slow / fast).sqrt()
}

/// The movement in frame heights a second, once the clip fills the frame and is zoomed.
fn on_screen(movement: [f64; 2], view: &View, zoom: f64, frame: f64) -> [f64; 2] {
    [
        movement[0] * view.size[0] * zoom * frame,
        movement[1] * view.size[1] * zoom,
    ]
}

/// Edge cells of a picture as they fall in the frame, with their mean taken off, length 1.
fn lines_in_frame(lines: &[u8], view: &View) -> Vec<f32> {
    let (columns, rows) = LINES_GRID;
    if lines.len() != columns * rows {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(lines.len());
    for y in 0..rows {
        for x in 0..columns {
            let share = |at: usize, cells: usize, axis: usize| {
                let point = (at as f64 + 0.5) / cells as f64;
                let own = ((point - view.middle[axis]) / view.size[axis] + 0.5).clamp(0.0, 0.999);
                (own * cells as f64) as usize
            };
            out.push(f32::from(
                lines[share(y, rows, 1) * columns + share(x, columns, 0)],
            ));
        }
    }
    let mean = out.iter().sum::<f32>() / out.len() as f32;
    out.iter_mut().for_each(|v| *v -= mean);
    let length = out.iter().map(|v| v * v).sum::<f32>().sqrt();
    if length < 1.0 {
        return Vec::new();
    }
    out.iter_mut().for_each(|v| *v /= length);
    out
}

/// A moment with what the comparisons need worked out once.
struct Ready<'a> {
    at: (usize, usize),
    moment: &'a Moment,
    view: View,
    placed: Option<Placed>,
    lines: Vec<f32>,
}

impl<'a> Ready<'a> {
    fn new(at: (usize, usize), moment: &'a Moment, view: View) -> Self {
        Self {
            at,
            moment,
            placed: moment.subject.as_ref().and_then(|s| placed(s, &view)),
            lines: lines_in_frame(&moment.lines, &view),
            view,
        }
    }
}

/// Compares two moments; `outlines` false leaves out the slow outline score.
fn compare(a: &Ready, b: &Ready, frame: f64, outlines: bool) -> Match {
    let (mut fix, mut place) = (Correction::NONE, 0.0);
    if let (Some(from), Some(to)) = (&a.placed, &b.placed) {
        let wanted = line_up(from, to, &b.view);
        place = place_score(from, &corrected(to, &wanted), frame);
        fix = wanted;
    }
    let mut outline = 0.0;
    if outlines
        && place > 0.15
        && let (Some(from), Some(to)) = (&a.moment.subject, &b.moment.subject)
        && !from.rows.is_empty()
        && !to.rows.is_empty()
    {
        let whole = a
            .placed
            .zip(b.placed)
            .map_or(1.0, |(a, b)| a.whole.min(b.whole));
        outline = whole * ramp(overlap((from, &a.view), (to, &b.view), &fix), 0.5, 0.85);
    }
    let lines = if a.lines.len() == b.lines.len() {
        let alike: f32 = a.lines.iter().zip(&b.lines).map(|(x, y)| x * y).sum();
        ramp(f64::from(alike), 0.35, 0.85)
    } else {
        0.0
    };

    let (mut movement, mut clash) = (0.0, 0.0);
    if let (Some(before), Some(after)) = (&a.moment.before, &b.moment.after) {
        let score = |zoom: f64| {
            let from = |v| on_screen(v, &a.view, 1.0, frame);
            let to = |v| on_screen(v, &b.view, zoom, frame);
            let camera = movement_score(from(before.camera), to(after.camera));
            let eye = (
                from(before.subject.unwrap_or(before.camera)),
                to(after.subject.unwrap_or(after.camera)),
            );
            let subject = movement_score(eye.0, eye.1);
            (
                subject.max(camera * 0.9),
                movement_score(eye.0, eye.1.map(|v| -v)),
            )
        };
        (movement, clash) = score(fix.zoom);
        // A correction only for a poor place match would cost sharpness for nothing.
        if place < 0.3 && movement > 0.0 {
            fix = Correction::NONE;
            (movement, clash) = score(1.0);
        }
    }
    if place < 0.3 && movement <= 0.0 {
        fix = Correction::NONE;
    }

    let scores = [
        (outline, Reason::Outline),
        (place * 0.8, Reason::Place),
        (movement * 0.85, Reason::Movement),
        (lines * 0.8, Reason::Lines),
    ];
    let mut order = scores;
    order.sort_by(|x, y| y.0.total_cmp(&x.0));
    let light = (a.moment.light - b.moment.light).abs();
    let color = (0..3)
        .map(|c| (a.moment.color[c] - b.moment.color[c]).abs())
        .fold(0.0, f64::max);
    let score = (order[0].0 * 0.6 + order[1].0 * 0.25 + order[2].0 * 0.15)
        * (1.0 - 0.25 * ramp(light, 0.1, 0.6))
        * (1.0 - 0.1 * ramp(color, 0.15, 0.6))
        * (1.0 - 0.4 * clash)
        // Enlarging costs sharpness, so a pair that lines up by itself comes first.
        * (1.0 - 0.15 * ramp(fix.zoom, 1.1, ZOOM_MOST));
    Match {
        score,
        reason: order[0].1,
        outline,
        lines,
        place,
        movement,
        correction: fix,
    }
}

/// Compares one outgoing with one incoming moment in a frame `frame` wide over high.
pub fn match_moments(from: (&Moment, View), to: (&Moment, View), frame: f64) -> Match {
    let a = Ready::new((0, 0), from.0, from.1);
    let b = Ready::new((1, 0), to.0, to.1);
    compare(&a, &b, frame, true)
}

/// A clip's moments with room to end (`side` 0) or start (`side` 1) a shot, at most `most` of
/// them.
fn ready(clip: usize, own: &ClipMoments, view: View, side: usize, most: usize) -> Vec<Ready<'_>> {
    let least = [ROOM_BEFORE, ROOM_AFTER][side];
    let fit: Vec<usize> = (0..own.moments.len())
        .filter(|m| own.moments[*m].room[side] >= least)
        .collect();
    let step = fit.len().div_ceil(most).max(1);
    fit.into_iter()
        .step_by(step)
        .map(|m| Ready::new((clip, m), &own.moments[m], view))
        .collect()
}

/// Like `ready`, but a clip whose moments all lack the room gives every one it has.
fn ready_or_all(at: usize, (own, view): (&ClipMoments, View)) -> Vec<Ready<'_>> {
    let fit = ready(at, own, view, at, MOMENTS_MOST);
    if !fit.is_empty() {
        return fit;
    }
    let all = own.moments.iter().enumerate().take(MOMENTS_MOST);
    all.map(|(m, moment)| Ready::new((at, m), moment, view))
        .collect()
}

/// The pairs of two clips worth a full comparison: the best by score and the best by place.
fn finalists(from: &[Ready], to: &[Ready], frame: f64) -> Vec<Pair> {
    let mut quick: Vec<(Match, &Ready, &Ready)> = from
        .iter()
        .flat_map(|a| to.iter().map(move |b| (compare(a, b, frame, false), a, b)))
        .collect();
    let mut found = Vec::new();
    for pick in [|m: &Match| m.score, |m: &Match| m.place] {
        quick.sort_by(|x, y| pick(&y.0).total_cmp(&pick(&x.0)));
        found.extend(quick.iter().take(FINALISTS).map(|(_, a, b)| Pair {
            from: a.at,
            to: b.at,
            found: compare(a, b, frame, true),
        }));
    }
    found
}

/// The best cut from one clip to another as they are framed, however good it is; `from` and `to`
/// of the pair are clips 0 and 1. A clip with no moment with room for a shot gives all it has.
pub fn best_between(
    from: (&ClipMoments, View),
    to: (&ClipMoments, View),
    frame: f64,
) -> Option<Pair> {
    let (out, into) = (ready_or_all(0, from), ready_or_all(1, to));
    finalists(&out, &into, frame)
        .into_iter()
        .max_by(|a, b| a.found.score.total_cmp(&b.found.score))
}

/// The best `most` pairs between different clips, the best first. A clip is on each side of a cut
/// once before it is used again, and two clips meet once unless there are too few of them.
pub fn best_pairs(clips: &[ClipMoments], frame: f64, most: usize) -> Vec<Pair> {
    let each = (MOMENTS_MOST / clips.len().max(1)).max(12);
    let side = |side: usize| -> Vec<Vec<Ready>> {
        clips
            .iter()
            .enumerate()
            .map(|(at, clip)| ready(at, clip, View::cover(clip.aspect, frame), side, each))
            .collect()
    };
    let (out, into) = (side(0), side(1));
    let mut found: Vec<Pair> = Vec::new();
    for (i, from) in out.iter().enumerate() {
        for (_, to) in into.iter().enumerate().filter(|(j, _)| *j != i) {
            found.extend(finalists(from, to, frame));
        }
    }
    found.retain(|pair| pair.found.score >= SCORE_LEAST);
    found.sort_by(|a, b| b.found.score.total_cmp(&a.found.score));
    varied(clips, found, most)
}

/// Picks from `found` (the best first) so that one good clip does not fill the list.
fn varied(clips: &[ClipMoments], found: Vec<Pair>, most: usize) -> Vec<Pair> {
    let mut picked: Vec<Pair> = Vec::new();
    // (times a clip may be used, times two clips may meet, least score), looser each round:
    // every clip once while that costs little, then twice.
    let close = found.first().map_or(0.0, |best| best.found.score * 0.7);
    for (uses, meets, least) in [
        (1, 1, close),
        (2, 1, 0.0),
        (3, 1, 0.0),
        (4, 2, 0.0),
        (most, 3, 0.0),
    ] {
        for pair in found.iter().filter(|pair| pair.found.score >= least) {
            if picked.len() >= most {
                break;
            }
            let count = |clip: usize| {
                let used = |p: &&Pair| p.from.0 == clip || p.to.0 == clip;
                picked.iter().filter(used).count()
            };
            let met = picked
                .iter()
                .filter(|p| {
                    (p.from.0, p.to.0) == (pair.from.0, pair.to.0)
                        || (p.to.0, p.from.0) == (pair.from.0, pair.to.0)
                })
                .count();
            // The same second of a clip twice would be the same shot again.
            let time = |at: (usize, usize)| clips[at.0].moments[at.1].t;
            let again = picked.iter().any(|p| {
                [p.from, p.to].iter().any(|used| {
                    [pair.from, pair.to]
                        .iter()
                        .any(|new| used.0 == new.0 && (time(*used) - time(*new)).abs() < 1.0)
                })
            });
            if count(pair.from.0) < uses && count(pair.to.0) < uses && met < meets && !again {
                picked.push(pair.clone());
            }
        }
    }
    picked.sort_by(|a, b| b.found.score.total_cmp(&a.found.score));
    picked
}

/// The movement of the subject and of everything around it from a grid of arrows (`u` right, `v`
/// down, in shares of the picture a second), each the middle value of its cells.
pub fn movement_of(
    (columns, rows): (usize, usize),
    u: &[f64],
    v: &[f64],
    subject: Option<&Subject>,
) -> Option<Movement> {
    if columns * rows == 0 || u.len() != columns * rows || v.len() != u.len() {
        return None;
    }
    let inside = |cell: usize| {
        let point = [
            ((cell % columns) as f64 + 0.5) / columns as f64,
            ((cell / columns) as f64 + 0.5) / rows as f64,
        ];
        subject.is_some_and(|s| {
            let boxed = (0..2)
                .all(|axis| (s.rect[axis]..s.rect[axis] + s.rect[axis + 2]).contains(&point[axis]));
            boxed && (s.rows.is_empty() || filled(&s.rows, point))
        })
    };
    let middle = |cells: &[usize]| {
        let of = |list: &[f64]| {
            let mut values: Vec<f64> = cells.iter().map(|c| list[*c]).collect();
            values.sort_by(f64::total_cmp);
            values.get(values.len() / 2).copied().unwrap_or(0.0)
        };
        [of(u), of(v)]
    };
    let (on, around): (Vec<usize>, Vec<usize>) = (0..u.len()).partition(|cell| inside(*cell));
    Some(Movement {
        subject: (!on.is_empty()).then(|| middle(&on)),
        camera: middle(if around.is_empty() { &on } else { &around }),
    })
}

/// How strong the edges are in each cell of `LINES_GRID`, 0 to 15, from a gray picture.
pub fn lines_of(gray: &[u8], width: usize, height: usize) -> Vec<u8> {
    let (columns, rows) = LINES_GRID;
    let mut sums = vec![0.0f64; columns * rows];
    let mut counts = vec![0.0f64; columns * rows];
    if width < 2 || height < 2 || gray.len() < width * height {
        return vec![0; columns * rows];
    }
    for y in 0..height - 1 {
        for x in 0..width - 1 {
            let at = y * width + x;
            let here = f64::from(gray[at]);
            let edge =
                (f64::from(gray[at + 1]) - here).abs() + (f64::from(gray[at + width]) - here).abs();
            let cell = (y * rows / height) * columns + x * columns / width;
            sums[cell] += edge;
            counts[cell] += 1.0;
        }
    }
    let means: Vec<f64> = sums
        .iter()
        .zip(&counts)
        .map(|(sum, count)| sum / f64::max(*count, 1.0))
        .collect();
    let most = means.iter().copied().fold(2.0, f64::max);
    means
        .iter()
        .map(|mean| (15.0 * mean / most).round() as u8)
        .collect()
}

/// Which way a movement goes on screen, in plain words.
pub fn direction_word(movement: [f64; 2]) -> &'static str {
    let [x, y] = movement;
    let (wide, tall) = (x.abs(), y.abs());
    match (wide > tall * 2.0, tall > wide * 2.0) {
        (true, _) => ["left", "right"][usize::from(x > 0.0)],
        (_, true) => ["up", "down"][usize::from(y > 0.0)],
        _ => match (x > 0.0, y > 0.0) {
            (true, true) => "down and right",
            (true, false) => "up and right",
            (false, true) => "down and left",
            (false, false) => "up and left",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: f64 = 16.0 / 9.0;
    const FULL: View = View {
        size: [1.0, 1.0],
        middle: [0.5, 0.5],
    };

    /// A filled circle: middle and radius as shares of the width and of the height.
    fn round(x: f64, y: f64, r: f64) -> Subject {
        let (columns, rows) = OUTLINE_GRID;
        let mut bits = vec![0u64; rows];
        for (row, line) in bits.iter_mut().enumerate() {
            for column in 0..columns {
                let dx = ((column as f64 + 0.5) / columns as f64 - x) * WIDE;
                let dy = (row as f64 + 0.5) / rows as f64 - y;
                if dx.hypot(dy) <= r {
                    *line |= 1 << (columns - 1 - column);
                }
            }
        }
        Subject {
            rect: [x - r / WIDE, y - r, 2.0 * r / WIDE, 2.0 * r],
            rows: bits,
        }
    }

    fn at(t: f64, subject: Option<Subject>) -> Moment {
        Moment {
            t,
            subject,
            light: 0.5,
            room: [3.0, 3.0],
            ..Moment::default()
        }
    }

    fn moving(t: f64, x: f64) -> Moment {
        let movement = Some(Movement {
            subject: None,
            camera: [x, 0.0],
        });
        Moment {
            before: movement,
            after: movement,
            ..at(t, None)
        }
    }

    #[test]
    fn a_wheel_lines_up_with_a_smaller_moon_and_no_clip_edge_shows() {
        let wheel = at(1.0, Some(round(0.55, 0.5, 0.3)));
        let moon = at(2.0, Some(round(0.5, 0.47, 0.25)));
        let found = match_moments((&wheel, FULL), (&moon, FULL), WIDE);
        assert_eq!(found.reason, Reason::Outline, "{found:?}");
        assert!(found.score > 0.75, "{found:?}");
        let Correction { zoom, shift } = found.correction;
        assert!((zoom - 1.2).abs() < 0.03, "{zoom}");
        assert!(shift.iter().all(|s| s.abs() <= (zoom - 1.0) / 2.0 + 1e-9));
        // Far apart and far too small, the same circle is no match, and the zoom stays small.
        let far = at(2.0, Some(round(0.1, 0.2, 0.08)));
        let missed = match_moments((&wheel, FULL), (&far, FULL), WIDE);
        assert!(missed.score < SCORE_LEAST, "{missed:?}");
        assert!(missed.correction.zoom <= ZOOM_MOST);
    }

    #[test]
    fn movement_carries_only_the_same_way() {
        let score =
            |a: f64, b: f64| match_moments((&moving(1.0, a), FULL), (&moving(1.0, b), FULL), WIDE);
        let same = score(0.4, 0.35);
        assert_eq!(same.reason, Reason::Movement);
        assert!(same.score > SCORE_LEAST, "{same:?}");
        assert!(!same.correction.is_needed());
        assert_eq!(score(0.4, -0.35).movement, 0.0);
        assert_eq!(score(0.4, 0.01).movement, 0.0);
    }

    #[test]
    fn the_best_pairs_use_different_clips() {
        // Three clips with the same circle, one with nothing: no clip meets itself, none is in
        // more than two of the first three pairs, and the empty clip is left out.
        let ring = |t: f64| at(t, Some(round(0.5, 0.5, 0.3)));
        let clip = |moments: Vec<Moment>| ClipMoments {
            aspect: WIDE,
            moments,
        };
        let circles = || clip((0..8).map(|t| ring(f64::from(t))).collect());
        let clips = [circles(), circles(), circles(), clip(vec![at(0.0, None)])];
        let pairs = best_pairs(&clips, WIDE, 3);
        assert_eq!(pairs.len(), 3);
        for pair in &pairs {
            assert_ne!(pair.from.0, pair.to.0);
            assert!(pair.from.0 != 3 && pair.to.0 != 3);
        }
        for clip in 0..3 {
            let uses = pairs.iter().filter(|p| p.from.0 == clip || p.to.0 == clip);
            assert_eq!(uses.count(), 2);
        }
        // A moment with no room after it is never the incoming one.
        let mut short = ring(0.0);
        short.room = [3.0, 0.2];
        let pairs = best_pairs(&[circles(), clip(vec![short])], WIDE, 3);
        assert!(!pairs.is_empty() && pairs.iter().all(|p| p.from.0 == 1));
    }

    #[test]
    fn the_subject_and_the_camera_move_apart() {
        let subject = Subject {
            rect: [0.0, 0.0, 0.5, 1.0],
            rows: Vec::new(),
        };
        let u = [0.5, 0.5, -0.1, -0.1];
        let found = movement_of((4, 1), &u, &[0.0; 4], Some(&subject)).expect("moves");
        assert_eq!(found.subject, Some([0.5, 0.0]));
        assert_eq!(found.camera, [-0.1, 0.0]);
        assert_eq!(direction_word([0.5, 0.1]), "right");
        assert_eq!(direction_word([-0.3, -0.3]), "up and left");
    }

    #[test]
    fn lines_are_strongest_where_the_picture_has_an_edge() {
        let (width, height) = (96, 56);
        let gray: Vec<u8> = (0..width * height)
            .map(|i| if i % width < 48 { 0 } else { 255 })
            .collect();
        let lines = lines_of(&gray, width, height);
        assert_eq!(lines[11], 15);
        assert_eq!(lines[3], 0);
    }
}
