//! Point-selected object isolation for `cut_out`: keep only the objects an agent pointed at. The
//! helper (kino-cutout --instances) gives each frame a label plane (0 = nothing, n = Vision's
//! instance n). At the chosen frame the labels under `points` are kept and those under `exclude`
//! dropped; every other frame keeps the instances that overlap most with what was kept in the
//! nearest frame that had it, so the same object is followed forward and back in time.

use std::collections::{BTreeSet, HashMap};

/// Labels are compared on a small grid: at most GRID cells on the long side.
const GRID: usize = 160;
/// A point on no object takes the nearest one within this share of the picture's long side.
const REACH: f64 = 0.05;
/// A frame is weak when the kept area falls under SHRINK or grows past GROW times that of the
/// last sound frame, or its middle moves more than JUMP times the object's size since the frame
/// before.
const SHRINK: f64 = 0.5;
const GROW: f64 = 1.5;
const JUMP: f64 = 0.5;
/// An object of fewer grid cells is too small to judge a change of size by.
const MIN_CELLS: usize = 8;

pub type Keep = BTreeSet<u8>;

/// The grid step for a picture: every `step`-th pixel across and down.
pub fn grid_step(width: usize, height: usize) -> usize {
    width.max(height).div_ceil(GRID).max(1)
}

/// A label plane sampled on the grid.
pub fn grid_labels(labels: &[u8], width: usize, height: usize, step: usize) -> Vec<u8> {
    let (gw, gh) = (width.div_ceil(step), height.div_ceil(step));
    let mut out = Vec::with_capacity(gw * gh);
    for y in 0..gh {
        for x in 0..gw {
            out.push(labels[y * step * width + x * step]);
        }
    }
    out
}

/// The same grid of a followed selection, whose labels are 1 (picked) and 2 (the others): 1 where
/// any pixel of a cell is picked, so that no small thing falls between the samples.
pub fn followed_grid(labels: &[u8], width: usize, height: usize, step: usize) -> Vec<u8> {
    let mut out = grid_labels(labels, width, height, step);
    let columns = width.div_ceil(step);
    for (y, row) in labels.chunks(width).enumerate() {
        for (x, _) in row.iter().enumerate().filter(|(_, label)| **label == 1) {
            out[y / step * columns + x / step] = 1;
        }
    }
    out
}

/// The label under [x%, y%], or the nearest one within `share` of the long side; 0 when none.
fn label_at(labels: &[u8], width: usize, height: usize, point: [f64; 2], share: f64) -> u8 {
    let cx = ((point[0] / 100.0 * width as f64).floor().max(0.0) as usize).min(width - 1);
    let cy = ((point[1] / 100.0 * height as f64).floor().max(0.0) as usize).min(height - 1);
    let under = labels[cy * width + cx];
    if under != 0 || share <= 0.0 {
        return under;
    }
    let reach = (share * width.max(height) as f64).ceil() as usize;
    let (mut best, mut best_distance) = (0u8, usize::MAX);
    for y in cy.saturating_sub(reach)..=(cy + reach).min(height - 1) {
        for x in cx.saturating_sub(reach)..=(cx + reach).min(width - 1) {
            let label = labels[y * width + x];
            if label == 0 {
                continue;
            }
            let distance = x.abs_diff(cx).pow(2) + y.abs_diff(cy).pow(2);
            if distance < best_distance && distance <= reach * reach {
                best = label;
                best_distance = distance;
            }
        }
    }
    best
}

/// The labels to keep at the chosen frame: under points, not under exclude. An exclude point drops
/// only the object right under it, so one on background near a pointed object keeps it.
pub fn picked_labels(
    labels: &[u8],
    width: usize,
    height: usize,
    points: &[[f64; 2]],
    exclude: &[[f64; 2]],
) -> Keep {
    let mut keep: Keep = points
        .iter()
        .map(|p| label_at(labels, width, height, *p, REACH))
        .filter(|l| *l != 0)
        .collect();
    for point in exclude {
        keep.remove(&label_at(labels, width, height, *point, 0.0));
    }
    keep
}

/// Which labels of `grid` follow the kept ones of the reference: each instance goes to the
/// reference instance it overlaps most (background does not count), kept if that one was kept.
fn follow(grid: &[u8], reference: &[u8], kept: &Keep) -> Keep {
    let mut votes: HashMap<u8, HashMap<u8, usize>> = HashMap::new();
    for (label, before) in grid.iter().zip(reference) {
        if *label == 0 || *before == 0 {
            continue;
        }
        *votes.entry(*label).or_default().entry(*before).or_default() += 1;
    }
    let mut keep = Keep::new();
    for (label, row) in votes {
        let (mut with, mut other) = (0, 0);
        for (before, count) in row {
            if kept.contains(&before) {
                with += count;
            } else {
                other = other.max(count);
            }
        }
        if with > 0 && with >= other {
            keep.insert(label);
        }
    }
    keep
}

/// The labels to keep in every frame: `grids` holds each frame's grid labels, `at` the chosen
/// frame and `keep` its labels. A frame where nothing follows keeps nothing, and the frames after
/// it are compared with the last frame that had the object.
pub fn follow_picked(grids: &[Vec<u8>], at: usize, keep: &Keep) -> Vec<Keep> {
    let mut out = vec![Keep::new(); grids.len()];
    out[at] = keep.clone();
    for forward in [true, false] {
        let mut reference = at;
        let mut n = at;
        loop {
            n = match (forward, n) {
                (true, n) if n + 1 < grids.len() => n + 1,
                (false, n) if n > 0 => n - 1,
                _ => break,
            };
            out[n] = follow(&grids[n], &grids[reference], &out[reference]);
            if !out[n].is_empty() {
                reference = n;
            }
        }
    }
    out
}

/// The matte with every pixel outside the kept labels cleared.
pub fn keep_labels(matte: &[u8], labels: &[u8], keep: &Keep) -> Vec<u8> {
    let mut table = [false; 256];
    for label in keep {
        table[usize::from(*label)] = true;
    }
    matte
        .iter()
        .zip(labels)
        .map(|(m, l)| if table[usize::from(*l)] { *m } else { 0 })
        .collect()
}

/// The matte of the objects that were not picked.
pub fn other_objects(matte: &[u8], labels: &[u8], keep: &Keep) -> Vec<u8> {
    let others = (1..=255).filter(|label| !keep.contains(label)).collect();
    keep_labels(matte, labels, &others)
}

#[derive(Clone, Copy, Default)]
struct Kept {
    area: usize,
    x: f64,
    y: f64,
    edge: bool,
}

/// Kept cells of each frame, their middle (in cells) and whether they touch the picture's edge.
fn kept_stats(grids: &[Vec<u8>], keeps: &[Keep], columns: usize) -> Vec<Kept> {
    grids
        .iter()
        .zip(keeps)
        .map(|(grid, keep)| {
            let rows = grid.len() / columns.max(1);
            let mut kept = Kept::default();
            let (mut sx, mut sy) = (0.0, 0.0);
            for (i, label) in grid.iter().enumerate() {
                if !keep.contains(label) {
                    continue;
                }
                let (x, y) = (i % columns, i / columns);
                kept.area += 1;
                sx += x as f64;
                sy += y as f64;
                kept.edge |= x == 0 || y == 0 || x + 1 == columns || y + 1 == rows;
            }
            if kept.area > 0 {
                kept.x = sx / kept.area as f64;
                kept.y = sy / kept.area as f64;
            }
            kept
        })
        .collect()
}

/// [first, end) runs of frames whose state is `kind`.
fn runs_of(states: &[u8], kind: u8) -> Vec<[usize; 2]> {
    let mut runs: Vec<[usize; 2]> = Vec::new();
    for (n, state) in states.iter().enumerate() {
        if *state != kind {
            continue;
        }
        match runs.last_mut() {
            Some(last) if last[1] == n => last[1] = n + 1,
            _ => runs.push([n, n + 1]),
        }
    }
    runs
}

/// Where following the picked object went wrong (`followReport`): (lost, weak) as [first, end)
/// frame runs. lost: nothing kept. weak: the kept area fell under half or grew past 1.5 times
/// that of the last sound frame, or jumped more than half its size in one frame. An object cut by
/// the picture's edge is partly out, so its size and middle are not judged there.
pub fn follow_report(
    grids: &[Vec<u8>],
    keeps: &[Keep],
    at: usize,
    columns: usize,
) -> (Vec<[usize; 2]>, Vec<[usize; 2]>) {
    const LOST: u8 = 1;
    const WEAK: u8 = 2;
    let stats = kept_stats(grids, keeps, columns);
    let mut states = vec![0u8; grids.len()];
    for forward in [true, false] {
        let mut sound = (!stats[at].edge).then_some(stats[at]);
        let mut before = stats[at];
        let mut back = false;
        let mut n = at;
        loop {
            n = match (forward, n) {
                (true, n) if n + 1 < grids.len() => n + 1,
                (false, n) if n > 0 => n - 1,
                _ => break,
            };
            let now = stats[n];
            if now.area == 0 {
                states[n] = LOST;
                back = true;
                continue;
            }
            if now.edge {
                sound = None;
                before = now;
                back = false;
                continue;
            }
            let sized = sound.is_some_and(|s| {
                s.area >= MIN_CELLS
                    && ((now.area as f64) < SHRINK * s.area as f64
                        || now.area as f64 > GROW * s.area as f64)
            });
            let jumped = !back
                && !before.edge
                && before.area >= MIN_CELLS
                && (now.x - before.x).hypot(now.y - before.y) > JUMP * (before.area as f64).sqrt();
            if sized || jumped {
                states[n] = WEAK;
            } else {
                sound = Some(now);
            }
            before = now;
            back = false;
        }
    }
    (runs_of(&states, LOST), runs_of(&states, WEAK))
}

/// A frame's planes kept small in memory between the two passes: (value, run) byte pairs. A matte
/// and its labels are mostly long runs of one value.
pub fn pack(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let value = bytes[i];
        let mut run = 1;
        while run < 255 && i + run < bytes.len() && bytes[i + run] == value {
            run += 1;
        }
        out.extend([value, run as u8]);
        i += run;
    }
    out
}

/// The bytes `pack` kept, into `out` (cleared first).
pub fn unpack(packed: &[u8], out: &mut Vec<u8>) {
    out.clear();
    for pair in packed.as_chunks::<2>().0 {
        out.extend(std::iter::repeat_n(pair[0], usize::from(pair[1])));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointed_object_is_kept_and_followed_through_the_frames() {
        // Two objects on a 40x20 picture; the left one (label 1) moves right a pixel a frame and
        // is gone in the last frame, the right one (label 2) stays.
        let (w, h) = (40, 20);
        let frame = |shift: usize, left: bool| {
            let mut labels = vec![0u8; w * h];
            for y in 5..15 {
                if left {
                    for x in (2 + shift)..(12 + shift) {
                        labels[y * w + x] = 1;
                    }
                }
                for x in 28..38 {
                    labels[y * w + x] = 2;
                }
            }
            labels
        };
        let frames = [
            frame(0, true),
            frame(1, true),
            frame(2, true),
            frame(0, false),
        ];
        // A point just off the left object reaches it; exclude on background drops nothing.
        let keep = picked_labels(&frames[0], w, h, &[[1.0, 50.0]], &[[50.0, 10.0]]);
        assert_eq!(keep, Keep::from([1]));
        assert!(picked_labels(&frames[0], w, h, &[[50.0, 50.0]], &[]).is_empty());
        let step = grid_step(w, h);
        let grids: Vec<Vec<u8>> = frames.iter().map(|f| grid_labels(f, w, h, step)).collect();
        let keeps = follow_picked(&grids, 0, &keep);
        assert_eq!(keeps[2], Keep::from([1]));
        assert!(keeps[3].is_empty());
        let (lost, weak) = follow_report(&grids, &keeps, 0, w.div_ceil(step));
        assert_eq!((lost, weak), (vec![[3, 4]], vec![]));
        let matte = vec![255u8; w * h];
        let kept = keep_labels(&matte, &frames[1], &keeps[1]);
        assert_eq!((kept[10 * w + 5], kept[10 * w + 30]), (255, 0));
        let others = other_objects(&matte, &frames[1], &keeps[1]);
        assert_eq!((others[10 * w + 5], others[10 * w + 30]), (0, 255));
        let mut back = Vec::new();
        unpack(&pack(&frames[1]), &mut back);
        assert_eq!(back, frames[1]);
    }
}
