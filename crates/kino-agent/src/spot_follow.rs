//! Follows many small spots of a clip from frame to frame, for `track {camera}`. Each spot is a
//! patch with detail in both directions. It is looked for in the next frame from small pictures to
//! large ones, then followed back again. A spot that does not come home (a blur, somebody walking
//! past) is remembered and looked for a little longer where it should be by now.

use std::sync::Arc;

use kino_geom::solve::Spot;
use rayon::prelude::*;

/// Half the side of a patch, in pixels.
const HALF: i32 = 7;
const LEVELS: usize = 4;
/// A spot must come home this close, in pixels.
const HOME: f32 = 0.6;
/// A patch may differ this much (gray levels a pixel) from how it looked a frame ago.
pub(crate) const DIFFERS: f32 = 14.0;
/// A patch may differ this much from how it looked at its start, or it has slid onto something else.
const DRIFTED: f32 = 26.0;
/// New spots are looked for in each of the cells that has fewer than `PER_CELL`.
const CELLS: (usize, usize) = (16, 9);
const PER_CELL: usize = 5;
/// A spot seen in no more frames than this says nothing about the camera.
const SHORT: usize = 5;
/// The way things move at a place is the middle way of this many spots around it.
const AROUND: usize = 9;
/// A lost spot is looked for in this many frames, this close to where it should be.
const MEMORY: usize = 14;
const STRAY: f32 = 24.0;

/// One gray picture.
pub(crate) struct Gray {
    w: usize,
    h: usize,
    px: Vec<f32>,
}

impl Gray {
    fn at(&self, x: f32, y: f32) -> f32 {
        let (x, y) = (
            x.clamp(0.0, self.w as f32 - 1.001),
            y.clamp(0.0, self.h as f32 - 1.001),
        );
        let (i, j) = (x as usize, y as usize);
        let (u, v) = (x - i as f32, y - j as f32);
        let row = j * self.w + i;
        let top = self.px[row] * (1.0 - u) + self.px[row + 1] * u;
        let low = self.px[row + self.w] * (1.0 - u) + self.px[row + self.w + 1] * u;
        top * (1.0 - v) + low * v
    }

    fn half(&self) -> Self {
        let (w, h) = (self.w / 2, self.h / 2);
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let at = 2 * y * self.w + 2 * x;
                px.push(
                    (self.px[at]
                        + self.px[at + 1]
                        + self.px[at + self.w]
                        + self.px[at + self.w + 1])
                        / 4.0,
                );
            }
        }
        Self { w, h, px }
    }
}

/// A picture and its halves.
pub(crate) struct Steps(pub(crate) Vec<Gray>);

impl Steps {
    pub(crate) fn new(gray: &[u8], (w, h): (usize, usize)) -> Self {
        // A light blur keeps noise from pulling the spots about.
        let mut px = vec![0.0; w * h];
        for y in 0..h {
            let (up, down) = (y.saturating_sub(1) * w, (y + 1).min(h - 1) * w);
            for x in 0..w {
                let (l, r) = (x.saturating_sub(1), (x + 1).min(w - 1));
                let row = |at: usize| {
                    f32::from(gray[at + l])
                        + 2.0 * f32::from(gray[at + x])
                        + f32::from(gray[at + r])
                };
                px[y * w + x] = (row(up) + 2.0 * row(y * w) + row(down)) / 16.0;
            }
        }
        let mut all = vec![Gray { w, h, px }];
        for _ in 1..LEVELS {
            all.push(all[all.len() - 1].half());
        }
        Self(all)
    }
}

const PATCH: usize = ((2 * HALF + 1) * (2 * HALF + 1)) as usize;
pub(crate) type Patch = [f32; PATCH];

pub(crate) fn patch(gray: &Gray, at: [f32; 2]) -> Patch {
    let side = 2 * HALF + 1;
    std::array::from_fn(|i| {
        let i = i as i32;
        gray.at(
            at[0] + (i % side - HALF) as f32,
            at[1] + (i / side - HALF) as f32,
        )
    })
}

/// How far two patches are apart, a pixel, when their brightness is made alike.
pub(crate) fn apart(a: &Patch, b: &Patch) -> f32 {
    let mean = |p: &Patch| p.iter().sum::<f32>() / p.len() as f32;
    let (ma, mb) = (mean(a), mean(b));
    a.iter()
        .zip(b)
        .map(|(x, y)| ((x - ma) - (y - mb)).abs())
        .sum::<f32>()
        / a.len() as f32
}

/// Where the patch at `from` in `a` is in `b`, looked for around `guess`.
pub(crate) fn find(a: &Steps, b: &Steps, from: [f32; 2], guess: [f32; 2]) -> Option<[f32; 2]> {
    let small = |v: f32, level: usize| (v + 0.5) / (1 << level) as f32 - 0.5;
    let mut shift = [guess[0] - from[0], guess[1] - from[1]].map(|v| v / (1 << LEVELS) as f32);
    for level in (0..LEVELS).rev() {
        shift = shift.map(|v| v * 2.0);
        let (one, two) = (&a.0[level], &b.0[level]);
        let at = [small(from[0], level), small(from[1], level)];
        let was = patch(one, at);
        let right = patch(one, [at[0] + 0.5, at[1]]);
        let left = patch(one, [at[0] - 0.5, at[1]]);
        let down = patch(one, [at[0], at[1] + 0.5]);
        let up = patch(one, [at[0], at[1] - 0.5]);
        let (mut xx, mut xy, mut yy) = (0.0f32, 0.0f32, 0.0f32);
        for i in 0..was.len() {
            let (gx, gy) = (right[i] - left[i], down[i] - up[i]);
            (xx, xy, yy) = (xx + gx * gx, xy + gx * gy, yy + gy * gy);
        }
        let det = xx * yy - xy * xy;
        if det < 1.0 {
            if level == 0 {
                return None;
            }
            continue;
        }
        for _ in 0..12 {
            let now = patch(two, [at[0] + shift[0], at[1] + shift[1]]);
            let light = (now.iter().sum::<f32>() - was.iter().sum::<f32>()) / was.len() as f32;
            let (mut bx, mut by) = (0.0f32, 0.0f32);
            for i in 0..was.len() {
                let d = was[i] + light - now[i];
                bx += d * (right[i] - left[i]);
                by += d * (down[i] - up[i]);
            }
            let step = [(yy * bx - xy * by) / det, (xx * by - xy * bx) / det];
            shift = [shift[0] + step[0], shift[1] + step[1]];
            if step[0].hypot(step[1]) < 0.01 {
                break;
            }
        }
    }
    let to = [from[0] + shift[0], from[1] + shift[1]];
    let edge = HALF as f32 + 1.0;
    let full = &b.0[0];
    let inside = to[0] > edge
        && to[1] > edge
        && to[0] < full.w as f32 - edge
        && to[1] < full.h as f32 - edge;
    inside.then_some(to)
}

/// The best new spots where the picture has too few: `held` are the places of those it has.
fn fresh(gray: &Gray, held: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let (w, h) = (gray.w, gray.h);
    let mut slopes = vec![[0.0f32; 3]; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let at = y * w + x;
            let (gx, gy) = (
                gray.px[at + 1] - gray.px[at - 1],
                gray.px[at + w] - gray.px[at - w],
            );
            slopes[at] = [gx * gx, gx * gy, gy * gy];
        }
    }
    let edge = (HALF + 3) as usize;
    let (cw, ch) = (w / CELLS.0, h / CELLS.1);
    let mut count = vec![0usize; CELLS.0 * CELLS.1];
    let cell = |x: usize, y: usize| (y / ch).min(CELLS.1 - 1) * CELLS.0 + (x / cw).min(CELLS.0 - 1);
    for p in held {
        count[cell(p[0] as usize, p[1] as usize)] += 1;
    }
    let mut good = Vec::new();
    for y in (edge..h - edge).step_by(2) {
        for x in (edge..w - edge).step_by(2) {
            if count[cell(x, y)] >= PER_CELL {
                continue;
            }
            let mut s = [0.0f32; 3];
            for j in y - 3..=y + 3 {
                for i in x - 3..=x + 3 {
                    let one = slopes[j * w + i];
                    s = [s[0] + one[0], s[1] + one[1], s[2] + one[2]];
                }
            }
            // The weaker of its two directions: a plain edge can slide along itself.
            let weak = (s[0] + s[2]) / 2.0 - (((s[0] - s[2]) / 2.0).powi(2) + s[1] * s[1]).sqrt();
            if weak > 900.0 {
                good.push((weak, [x as f32, y as f32]));
            }
        }
    }
    good.sort_by(|a, b| b.0.total_cmp(&a.0));
    let gap = (w as f32 / 90.0).max(8.0);
    let mut out: Vec<[f32; 2]> = Vec::new();
    for (_, p) in good {
        let c = cell(p[0] as usize, p[1] as usize);
        let free = |q: &[f32; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) > gap;
        if count[c] < PER_CELL && held.iter().all(free) && out.iter().all(free) {
            count[c] += 1;
            out.push(p);
        }
    }
    out
}

struct Live {
    spot: usize,
    at: [f32; 2],
    way: [f32; 2],
    first: Box<Patch>,
}

/// A spot that was lost in a blur or behind something: where it was last seen, and where it should
/// be by the way everything around it has moved since.
struct Lost {
    one: Live,
    seen_in: Arc<Steps>,
    since: usize,
    now: [f32; 2],
}

/// How things moved between two frames: where they were and by how much.
struct Moves(Vec<([f32; 2], [f32; 2])>);

impl Moves {
    /// The middle of the moves nearest to `at`.
    fn around(&self, at: [f32; 2]) -> Option<[f32; 2]> {
        let far = |p: &[f32; 2]| (p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2);
        let mut near: Vec<&([f32; 2], [f32; 2])> = self.0.iter().collect();
        if near.len() > AROUND {
            near.select_nth_unstable_by(AROUND, |a, b| far(&a.0).total_cmp(&far(&b.0)));
            near.truncate(AROUND);
        }
        let middle = |k: usize| {
            let mut all: Vec<f32> = near.iter().map(|m| m.1[k]).collect();
            all.sort_by(f32::total_cmp);
            all.get(all.len() / 2).copied()
        };
        Some([middle(0)?, middle(1)?])
    }
}

/// Where a spot went from `was` to `now`, if it also finds its way home. A fast move blurs, so
/// it may come home less exactly.
fn went(was: &Steps, now: &Steps, at: [f32; 2], guess: [f32; 2]) -> Option<[f32; 2]> {
    let to = find(was, now, at, guess)?;
    let moved = [to[0] - at[0], to[1] - at[1]];
    let back = [guess[0] - at[0], guess[1] - at[1]];
    let home = find(now, was, to, [to[0] - back[0], to[1] - back[1]])?;
    let near = HOME + 0.03 * moved[0].hypot(moved[1]);
    ((home[0] - at[0]).hypot(home[1] - at[1]) < near
        && apart(&patch(&was.0[0], at), &patch(&now.0[0], to)) < DIFFERS)
        .then_some(to)
}

/// Follows `live` into the next frame: first each by its own way, then those that failed by the
/// way things around them went. Gives those still held, those lost, and the moves.
fn step(was: &Steps, now: &Steps, live: Vec<Live>) -> (Vec<Live>, Vec<Live>, Moves) {
    let own = |one: &Live| {
        let guess = [one.at[0] + one.way[0], one.at[1] + one.way[1]];
        went(was, now, one.at, guess)
    };
    let mut to: Vec<Option<[f32; 2]>> = live.par_iter().map(own).collect();
    let moves = |to: &[Option<[f32; 2]>]| {
        let one = |(l, to): (&Live, &Option<[f32; 2]>)| {
            to.map(|to| (l.at, [to[0] - l.at[0], to[1] - l.at[1]]))
        };
        Moves(live.iter().zip(to).filter_map(one).collect())
    };
    let first = moves(&to);
    let again = |(one, to): (&Live, &mut Option<[f32; 2]>)| {
        if to.is_none() {
            *to = first
                .around(one.at)
                .and_then(|m| went(was, now, one.at, [one.at[0] + m[0], one.at[1] + m[1]]));
        }
    };
    live.par_iter().zip(to.par_iter_mut()).for_each(again);
    let moves = moves(&to);
    let (mut held, mut lost) = (Vec::with_capacity(live.len()), Vec::new());
    for (mut one, to) in live.into_iter().zip(to) {
        match to {
            Some(to) if apart(&one.first, &patch(&now.0[0], to)) < DRIFTED => {
                one.way = [to[0] - one.at[0], to[1] - one.at[1]];
                one.at = to;
                held.push(one);
            }
            _ => lost.push(one),
        }
    }
    (held, lost, moves)
}

/// Looks for lost spots again. Those found are held on, those lost too long are forgotten.
fn found_again(lost: Vec<Lost>, moves: &Moves, now: &Steps, live: &mut Vec<Live>) -> Vec<Lost> {
    let look = |mut l: Lost| -> Result<Live, Option<Lost>> {
        l.since += 1;
        let Some(m) = moves.around(l.now) else {
            return Err((l.since < MEMORY).then_some(l));
        };
        l.now = [l.now[0] + m[0], l.now[1] + m[1]];
        match went(&l.seen_in, now, l.one.at, l.now) {
            Some(to) if (to[0] - l.now[0]).hypot(to[1] - l.now[1]) < STRAY => {
                l.one.at = to;
                l.one.way = m;
                Ok(l.one)
            }
            _ => Err((l.since < MEMORY).then_some(l)),
        }
    };
    let looked: Vec<_> = lost.into_par_iter().map(look).collect();
    let mut still = Vec::new();
    for one in looked {
        match one {
            Ok(found) => {
                let free = |l: &Live| (l.at[0] - found.at[0]).hypot(l.at[1] - found.at[1]) > 4.0;
                if live.iter().all(free) {
                    live.push(found);
                }
            }
            Err(lost) => still.extend(lost),
        }
    }
    still
}

/// The spots of a clip whose small gray `frames` are `w` by `h` pixels: only those seen in more
/// than `SHORT` frames. Those on people and cars move by themselves; the solver finds that they
/// do not fit and leaves them out.
pub(crate) fn follow(frames: &[Vec<u8>], (w, h): (usize, usize)) -> Vec<Spot> {
    let share = |p: [f32; 2]| {
        let mid = [(w as f64 - 1.0) / 2.0, (h as f64 - 1.0) / 2.0];
        [
            (f64::from(p[0]) - mid[0]) / w as f64,
            (f64::from(p[1]) - mid[1]) / w as f64,
        ]
    };
    let mut spots: Vec<Spot> = Vec::new();
    let (mut live, mut lost): (Vec<Live>, Vec<Lost>) = (Vec::new(), Vec::new());
    let mut before: Option<Arc<Steps>> = None;
    for (frame, gray) in frames.iter().enumerate() {
        let now = Arc::new(Steps::new(gray, (w, h)));
        let mut usual = None;
        if let Some(was) = &before {
            let (held, gone, moves) = step(was, &now, live);
            live = held;
            lost = found_again(lost, &moves, &now, &mut live);
            lost.extend(gone.into_iter().map(|one| {
                Lost {
                    now: moves
                        .around(one.at)
                        .map_or(one.at, |m| [one.at[0] + m[0], one.at[1] + m[1]]),
                    one,
                    seen_in: was.clone(),
                    since: 0,
                }
            }));
            usual = Some(moves);
        }
        let held: Vec<[f32; 2]> = live.iter().map(|l| l.at).collect();
        for at in fresh(&now.0[0], &held) {
            live.push(Live {
                spot: spots.len(),
                at,
                way: (usual.as_ref())
                    .and_then(|m| m.around(at))
                    .unwrap_or([0.0; 2]),
                first: Box::new(patch(&now.0[0], at)),
            });
            spots.push(Spot::default());
        }
        for one in &live {
            spots[one.spot].seen.push((frame, share(one.at)));
        }
        before = Some(now);
    }
    spots.retain(|s| s.seen.len() > SHORT);
    spots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spot_hidden_for_a_moment_is_found_again() {
        let (w, h) = (240, 160);
        // Blocks of different grays that move 2 pixels a frame; a plain bar covers the left half
        // of the picture in frames 6 to 9.
        let frame = |f: usize| -> Vec<u8> {
            let gray = |x: usize, y: usize| {
                if (6..10).contains(&f) && x < w / 2 {
                    return 128;
                }
                let (i, j) = ((x + 2 * f) / 9, y / 9);
                (40 + (i * 7919 + j * 104_729 + i * j * 31) % 170) as u8
            };
            (0..h)
                .flat_map(|y| (0..w).map(move |x| gray(x, y)))
                .collect()
        };
        let frames: Vec<Vec<u8>> = (0..16).map(frame).collect();
        let spots = follow(&frames, (w, h));
        let again = |s: &&Spot| {
            let seen = |f: usize| s.seen.iter().find(|one| one.0 == f).map(|one| one.1);
            let (Some(a), None, Some(b)) = (seen(5), seen(7), seen(12)) else {
                return false;
            };
            ((b[0] - a[0]) * w as f64 + 14.0).abs() < 0.5
        };
        assert!(spots.iter().filter(again).count() > 10);
    }
}
