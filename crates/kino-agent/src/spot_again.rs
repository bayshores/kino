//! A second look for the spots of a solved clip. Where a spot was lost and the camera comes back
//! to it later, the solution says where it should be: it is looked for there, so that the start
//! and the end of a clip hang together.

use kino_geom::solve::{Solved, Spot, key_frames};
use rayon::prelude::*;

use crate::spot_follow::{DIFFERS, Steps, apart, find, patch};

/// Not looked for this close, in frames, to where it was followed.
const APART: usize = 12;
/// A spot looks too different from more than this many degrees aside, or this much nearer.
const ASIDE: f64 = 25.0;
const NEARER: f64 = 1.45;
/// It must be this close to where it should be, in shares of the picture's width.
const STRAY: f32 = 0.045;
const HOME: f32 = 0.8;

/// Adds to `spots` the key frames in which they are found again; says how many there were.
pub(crate) fn look_again(
    frames: &[Vec<u8>],
    (w, h): (usize, usize),
    spots: &mut [Spot],
    solved: &Solved,
) -> usize {
    let keys = key_frames(spots, frames.len());
    let steps: Vec<Steps> = (keys.par_iter())
        .map(|k| Steps::new(&frames[*k], (w, h)))
        .collect();
    let mid = [(w as f64 - 1.0) / 2.0, (h as f64 - 1.0) / 2.0];
    let pixel =
        |at: [f64; 2]| -> [f32; 2] { std::array::from_fn(|i| (at[i] * w as f64 + mid[i]) as f32) };
    let look = |spot: &Spot, p: [f64; 3]| -> Vec<(usize, [f64; 2])> {
        // The key frames that show it already, and how it is seen from each.
        let known: Vec<(usize, [f64; 2])> = (keys.iter().enumerate())
            .filter_map(|(k, frame)| {
                let at = spot.seen.binary_search_by_key(frame, |s| s.0).ok()?;
                Some((k, spot.seen[at].1))
            })
            .collect();
        let way = |k: usize| {
            let eye = solved.views[keys[k]].eye();
            let d: [f64; 3] = std::array::from_fn(|i| p[i] - eye[i]);
            let far = d.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-9);
            (d.map(|v| v / far), far)
        };
        let mut found = Vec::new();
        for (k, &frame) in keys.iter().enumerate().step_by(2) {
            let next = spot.seen.partition_point(|s| s.0 < frame);
            let around = spot.seen[next.saturating_sub(1)..(next + 1).min(spot.seen.len())].iter();
            if around.map(|s| s.0.abs_diff(frame)).min() < Some(APART) {
                continue;
            }
            let Some(at) = solved.views[frame].shows(p, solved.focal) else {
                continue;
            };
            let guess = pixel(at);
            if guess[0] < 8.0
                || guess[1] < 8.0
                || guess[0] > w as f32 - 9.0
                || guess[1] > h as f32 - 9.0
            {
                continue;
            }
            let here = way(k);
            let like = |k: usize| {
                let there = way(k);
                let dot: f64 = (0..3).map(|i| here.0[i] * there.0[i]).sum();
                let nearer = (here.1 / there.1).max(there.1 / here.1);
                (dot.clamp(-1.0, 1.0).acos().to_degrees(), nearer)
            };
            let from = (known.iter())
                .map(|(k, at)| (like(*k), *k, *at))
                .filter(|(like, _, _)| like.0 < ASIDE && like.1 < NEARER)
                .min_by(|a, b| (a.0.0 * a.0.1).total_cmp(&(b.0.0 * b.0.1)));
            let Some((_, from, at)) = from else { continue };
            let start = pixel(at);
            let Some(to) = find(&steps[from], &steps[k], start, guess) else {
                continue;
            };
            let Some(home) = find(&steps[k], &steps[from], to, start) else {
                continue;
            };
            let same = apart(&patch(&steps[from].0[0], start), &patch(&steps[k].0[0], to));
            if (to[0] - guess[0]).hypot(to[1] - guess[1]) < STRAY * w as f32
                && (home[0] - start[0]).hypot(home[1] - start[1]) < HOME
                && same < DIFFERS
            {
                found.push((
                    frame,
                    std::array::from_fn(|i| (f64::from(to[i]) - mid[i]) / w as f64),
                ));
            }
        }
        found
    };
    let found: Vec<Vec<(usize, [f64; 2])>> = (spots.par_iter().zip(&solved.points))
        .map(|(spot, p)| p.map_or(Vec::new(), |p| look(spot, p)))
        .collect();
    let mut count = 0;
    for (spot, new) in spots.iter_mut().zip(found) {
        count += new.len();
        spot.seen.extend(new);
        spot.seen.sort_by_key(|s| s.0);
    }
    count
}
