//! Cuts a GPU program draws: the picture becomes another one from one frame to the next, inside
//! one layer, so no layer's timing says so. Read from the program probe's tiny frames.

use kino_schema::LayerType;
use std::collections::BTreeSet;

use crate::check_view::{CheckView, ViewItem, never_shown};
use crate::pixels::RgbaFrame;
use crate::programs::{MOVED_LEVELS, apart, on_item, over, see_through};

/// A cut changes at least this share of the picture.
const CUT_SHARE: f64 = 0.25;
/// And at least this many times what the frames around it change: fast motion changes them all.
const CUT_LEAP: f64 = 2.0;
/// Frames on each side that are the frames around it.
const AROUND: usize = 3;
/// Two pictures alike in light and dark by this much are one picture, lit or moved.
const SAME_PICTURE: f64 = 0.6;
/// A picture that is back within this many seconds was interrupted by a flash, not cut.
const FLASH_SECONDS: f64 = 0.5;
/// Frames drawn between the sparse ones of a long film, in all.
pub(crate) const MOST_FILLED: usize = 300;
/// A layer that shows or hides on this share of the frame has its own timing.
const LAYER_SHARE: f64 = 0.25;

type Frames = [(usize, RgbaFrame)];

/// The share of the pixels that differ between two pictures.
pub(crate) fn changed(a: &RgbaFrame, b: &RgbaFrame) -> f64 {
    apart(a, b, MOVED_LEVELS).len() as f64 * 4.0 / a.pixels.len().max(4) as f64
}

/// The mean difference between two pictures, in levels.
fn difference(a: &RgbaFrame, b: &RgbaFrame) -> f64 {
    let sum: u64 = (a.pixels.iter().zip(&b.pixels))
        .map(|(p, q)| u64::from(p.abs_diff(*q)))
        .sum();
    sum as f64 / a.pixels.len().max(1) as f64
}

/// How alike the light and dark parts of two pictures lie: 1 is the same picture, however bright.
fn alike(a: &RgbaFrame, b: &RgbaFrame) -> f64 {
    let gray = |frame: &RgbaFrame| -> Vec<f64> {
        let light = (frame.pixels.as_chunks::<4>().0.iter())
            .map(|p| f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2]));
        let light: Vec<f64> = light.collect();
        let mean = light.iter().sum::<f64>() / light.len().max(1) as f64;
        light.into_iter().map(|v| v - mean).collect()
    };
    let (a, b) = (gray(a), gray(b));
    let dot = |x: &[f64], y: &[f64]| x.iter().zip(y).map(|(x, y)| x * y).sum::<f64>();
    let size = (dot(&a, &a) * dot(&b, &b)).sqrt();
    if size > 0.0 { dot(&a, &b) / size } else { 0.0 }
}

fn another_picture(a: &RgbaFrame, b: &RgbaFrame) -> bool {
    changed(a, b) >= CUT_SHARE && alike(a, b) < SAME_PICTURE
}

/// When a clip, a picture or a layer without a program shows or hides at once on a good part of the
/// frame.
fn layer_edges(view: &CheckView) -> Vec<f64> {
    let mut found = Vec::new();
    for item in &view.items {
        if item.is_mask || item.kind == LayerType::Group || never_shown(item) {
            continue;
        }
        let shown = |index: usize| item.samples.opacity[index] >= 0.5;
        for index in 1..view.times.len() {
            if shown(index) == shown(index - 1) {
                continue;
            }
            let on = if shown(index) { index } else { index - 1 };
            if view.frame_share(view.visible_box_at(item, on)) >= LAYER_SHARE
                && (is_clip(item) || !over(view, item, on))
            {
                found.push(view.times[index]);
            }
        }
    }
    found
}

fn is_clip(item: &ViewItem) -> bool {
    matches!(item.kind, LayerType::Video | LayerType::Image)
}

/// The samples at which a program draws a picture of its own. On a clip it is a look, and one that
/// shows the clips under it, or a group of them, changes when they do: their timing says when.
pub(crate) fn drawn_at(view: &CheckView) -> Vec<bool> {
    let clip_shown = |index: usize| {
        view.items.iter().any(|item| {
            is_clip(item)
                && item.samples.opacity[index] >= 0.5
                && view.frame_share(view.visible_box_at(item, index)) >= LAYER_SHARE
        })
    };
    let own = |item: &ViewItem, index: usize| {
        !is_clip(item)
            && item.samples.opacity[index] > 0.02
            && on_item(view, item, index)
            && !((item.kind == LayerType::Group || see_through(view, item, index))
                && clip_shown(index))
    };
    (0..view.times.len())
        .map(|index| view.items.iter().any(|item| own(item, index)))
        .collect()
}

/// What the layers' own timing says of the picture's changes.
struct Timing<'a> {
    view: &'a CheckView,
    edges: Vec<f64>,
    drawn: Vec<bool>,
}

impl<'a> Timing<'a> {
    fn of(view: &'a CheckView) -> Self {
        let (edges, drawn) = (layer_edges(view), drawn_at(view));
        Self { view, edges, drawn }
    }

    /// Whether it explains a change between two times.
    fn explains(&self, from: f64, to: f64) -> bool {
        let near = 1.5 / self.view.fps.max(1.0);
        let drawn = |time: f64| self.drawn[self.view.frame_at(time)];
        !(drawn(from) || drawn(to))
            || (self.edges.iter()).any(|&edge| edge >= from - near && edge <= to + near)
    }
}

/// The next frames to draw before cuts can be read, about `room` at most: the middle between two frames
/// that show different pictures, the most different first, and the frames around two neighbors that
/// do. Asked again until it is empty: halving finds a cut in a few frames and drops a smooth move.
pub(crate) fn missing(
    view: &CheckView,
    frames: &Frames,
    rate: f64,
    room: usize,
) -> BTreeSet<usize> {
    let timing = Timing::of(view);
    let end = (view.duration * rate).round() as usize;
    let mut pairs: Vec<(f64, usize, usize)> = (frames.windows(2))
        .filter(|pair| another_picture(&pair[0].1, &pair[1].1))
        .map(|pair| (changed(&pair[0].1, &pair[1].1), pair[0].0, pair[1].0))
        .filter(|&(_, from, to)| !timing.explains(from as f64 / rate, to as f64 / rate))
        .collect();
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let drawn: BTreeSet<usize> = frames.iter().map(|frame| frame.0).collect();
    let mut found = BTreeSet::new();
    for (_, from, to) in pairs {
        if found.len() >= room {
            break;
        }
        let wanted = if to > from + 1 {
            let middle = usize::midpoint(from, to);
            middle..middle + 1
        } else {
            from.saturating_sub(AROUND)..(to + AROUND + 1).min(end)
        };
        found.extend(wanted.filter(|tick| !drawn.contains(tick)));
    }
    found
}

/// The times of the cuts in `frames`, in order, without those a layer's own timing makes.
pub(crate) fn cuts_in(view: &CheckView, frames: &Frames, rate: f64) -> Vec<f64> {
    let steps: Vec<(usize, f64)> = (frames.windows(2).enumerate())
        .filter(|(_, pair)| pair[1].0 == pair[0].0 + 1)
        .map(|(at, pair)| (at, difference(&pair[0].1, &pair[1].1)))
        .collect();
    let timing = Timing::of(view);
    // Where each cut's last frame of the old picture lies in `frames`.
    let mut found: Vec<usize> = Vec::new();
    for (index, &(at, size)) in steps.iter().enumerate() {
        let tick = frames[at].0;
        let around = &steps[index.saturating_sub(AROUND)..(index + AROUND + 1).min(steps.len())];
        let most = (around.iter())
            .filter(|step| step.0 != at && frames[step.0].0.abs_diff(tick) <= AROUND)
            .map(|step| step.1)
            .reduce(f64::max);
        let time = (tick + 1) as f64 / rate;
        if most.is_some_and(|most| size >= CUT_LEAP * most)
            && another_picture(&frames[at].1, &frames[at + 1].1)
            && !timing.explains(tick as f64 / rate, time)
        {
            found.push(at);
        }
    }
    // A picture that comes back at once was flashed over.
    let mut cuts = Vec::new();
    let mut at = 0;
    while at < found.len() {
        let old = &frames[found[at]];
        let back = found[at + 1..].iter().position(|&next| {
            let new = &frames[next + 1];
            (new.0 - old.0) as f64 <= FLASH_SECONDS * rate && !another_picture(&old.1, &new.1)
        });
        if let Some(skip) = back {
            at += skip + 2;
            continue;
        }
        cuts.push((old.0 + 1) as f64 / rate);
        at += 1;
    }
    cuts
}

/// `times` with the drawn cuts that lie at least `apart` seconds from each of them, in order.
pub(crate) fn with_drawn(view: &CheckView, times: &mut Vec<f64>, apart: f64) {
    let Some(report) = &view.programs else {
        return;
    };
    for &cut in &report.cuts {
        if times.iter().all(|time| (time - cut).abs() >= apart) {
            times.push(cut);
        }
    }
    times.sort_by(f64::total_cmp);
}
