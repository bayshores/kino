//! What scans get wrong: triangles that face different ways, and holes.

use rayon::prelude::*;

use super::tree::{Near, V3, along, cross, dot, sub};
use super::{Grid, inside};

/// Turns triangles so that neighbors face the same way, in a file where many do not. A file that is
/// in order already is left as it is.
pub(super) fn face_the_same_way(corners: &mut [[V3; 3]], triangles: &mut [[u32; 3]], longest: f32) {
    // Corners in the same place are one corner, whichever triangle they belong to.
    let key = |p: V3| {
        p.iter().fold(0_u64, |k, n| {
            k << 21 | ((n / longest + 0.5) * 1_048_575.0).round().max(0.0) as u64
        })
    };
    let mut places: Vec<(u64, u32)> = (corners.par_iter().enumerate())
        .flat_map_iter(|(t, c)| (0..3).map(move |k| (key(c[k]), (t * 3 + k) as u32)))
        .collect();
    places.par_sort_unstable();
    let mut welded = vec![[0_u32; 3]; corners.len()];
    let (mut last, mut name) = (u64::MAX, 0);
    for (place, corner) in places {
        if place != last {
            (last, name) = (place, name + 1);
        }
        welded[corner as usize / 3][corner as usize % 3] = name;
    }
    // Each edge with its triangle, and whether it runs up or down there.
    let mut edges: Vec<(u64, u32, bool)> = (welded.par_iter().enumerate())
        .flat_map_iter(|(t, w)| {
            (0..3).map(move |k| {
                let (a, b) = (w[k], w[(k + 1) % 3]);
                (
                    u64::from(a.min(b)) << 32 | u64::from(a.max(b)),
                    t as u32,
                    a < b,
                )
            })
        })
        .collect();
    edges.par_sort_unstable();
    let mut near: Vec<Vec<(u32, bool)>> = Vec::new();
    let (mut shared, mut wrong) = (0, 0);
    let pairs = || {
        edges
            .chunk_by(|a, b| a.0 == b.0)
            .filter(|same| same.len() == 2 && same[0].1 != same[1].1)
    };
    for pair in pairs() {
        shared += 1;
        wrong += usize::from(pair[0].2 == pair[1].2);
    }
    if wrong * 200 <= shared {
        return;
    }
    near.resize(corners.len(), Vec::new());
    for pair in pairs() {
        let turned = pair[0].2 == pair[1].2;
        near[pair[0].1 as usize].push((pair[1].1, turned));
        near[pair[1].1 as usize].push((pair[0].1, turned));
    }
    let mut turn: Vec<Option<bool>> = vec![None; corners.len()];
    let (mut piece, mut open) = (Vec::new(), Vec::new());
    for seed in 0..corners.len() {
        if turn[seed].is_some() {
            continue;
        }
        turn[seed] = Some(false);
        piece.clear();
        open.push(seed);
        while let Some(t) = open.pop() {
            piece.push(t);
            for (other, turned) in &near[t] {
                let other = *other as usize;
                if turn[other].is_none() {
                    turn[other] = Some((turn[t] == Some(true)) != *turned);
                    open.push(other);
                }
            }
        }
        // The room the piece holds, seen from its own middle, says which side of it is outside.
        let middle = piece.iter().fold([0.0; 3], |sum, t| {
            along(sum, corners[*t][0], 1.0 / piece.len() as f32)
        });
        let room: f32 = (piece.iter())
            .map(|t| {
                let [a, b, c] = corners[*t].map(|p| sub(p, middle));
                let six = dot(a, cross(b, c));
                if turn[*t] == Some(true) { -six } else { six }
            })
            .sum();
        for t in &piece {
            if (turn[*t] == Some(true)) != (room < 0.0) {
                corners[*t].swap(1, 2);
                triangles[*t].swap(1, 2);
            }
        }
    }
}

/// The skins that close the holes of a scan. Inside and outside meet there without any surface
/// between them, so the distance would jump; with a skin over the hole it does not.
pub(super) fn over_holes(grid: &Grid, found: &[(Near, f32)]) -> Vec<[V3; 3]> {
    let meets = |a: usize, b: usize| inside(found[a].1) != inside(found[b].1);
    let bare = |a: usize, b: usize| found[a].0.far + found[b].0.far > grid.cell * 1.2;
    // Where the border crosses the way from one cell to the next, as a share of it.
    let crossing = |a: usize, b: usize| {
        let (from, to) = if bare(a, b) {
            let at = |i: usize| (found[i].1.abs() - 0.5).abs();
            (at(a), at(b))
        } else {
            (found[a].0.far, found[b].0.far)
        };
        from / (from + to).max(1e-9)
    };
    // One corner of the skin for each cube of eight cells the border passes through.
    let corner = |cube: [usize; 3]| {
        let (mut sum, mut count) = ([0.0; 3], 0.0);
        for axis in 0..3 {
            for side in 0..4 {
                let mut a = cube;
                a[(axis + 1) % 3] += side & 1;
                a[(axis + 2) % 3] += side >> 1;
                let mut b = a;
                b[axis] += 1;
                let (i, j) = (grid.index(a), grid.index(b));
                if meets(i, j) {
                    let mut p = grid.place(a);
                    p[axis] += crossing(i, j) * grid.cell;
                    sum = along(sum, p, 1.0);
                    count += 1.0;
                }
            }
        }
        sum.map(|n| n / count)
    };
    (0..found.len())
        .into_par_iter()
        .flat_map_iter(|i| {
            let at = grid.of(i);
            (0..3).flat_map(move |axis| {
                let mut next = at;
                next[axis] += 1;
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                let edge = next[axis] < grid.cells[axis]
                    && at[u] > 0
                    && at[v] > 0
                    && at[u] + 1 < grid.cells[u]
                    && at[v] + 1 < grid.cells[v];
                let j = if edge { grid.index(next) } else { i };
                if !(edge && meets(i, j) && bare(i, j)) {
                    return Vec::new();
                }
                let [a, b, c, d] = [(1, 1), (0, 1), (0, 0), (1, 0)].map(|(du, dv)| {
                    let mut cube = at;
                    cube[u] -= du;
                    cube[v] -= dv;
                    corner(cube)
                });
                vec![[a, b, c], [a, c, d]]
            })
        })
        .collect()
}
