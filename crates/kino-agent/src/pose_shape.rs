//! Which part of a figure follows which bone or pin (`pose`). Nearness is measured along the
//! figure's own shape, not straight across: a hand that hangs beside a leg is a long way from it.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::pose_rig::{P, dot, length, sub};

/// How solid the figure is, 0..1, over the whole box of its layer; `step` is one pixel's side.
pub struct Shape {
    pub wide: usize,
    pub tall: usize,
    pub solid: Vec<f32>,
    /// Pixels a height of the box.
    pub scale: f64,
}

/// Three handles a cell and how much each counts.
pub type Cell = ([usize; 3], [f64; 3]);

pub struct Cells {
    /// The figure's part of the box: left, top, width, height, in heights of the box.
    pub part: [f64; 4],
    pub across: usize,
    pub down: usize,
    pub cells: Vec<Cell>,
}

/// From here on a pixel belongs to the figure.
const SOLID: f32 = 0.3;
/// How fast a handle's pull fades with distance.
const FADE: f64 = 4.0;

impl Shape {
    /// The pixels the figure is in: left, top, right, bottom.
    pub fn ink(&self) -> Option<[usize; 4]> {
        let mut ink: Option<[usize; 4]> = None;
        for y in 0..self.tall {
            for x in 0..self.wide {
                if self.solid[y * self.wide + x] > 0.02 {
                    let [l, t, r, b] = ink.unwrap_or([x, y, x, y]);
                    ink = Some([l.min(x), t.min(y), r.max(x), b.max(y)]);
                }
            }
        }
        ink
    }

    fn is(&self, x: usize, y: usize) -> bool {
        self.solid[y * self.wide + x] > SOLID
    }

    fn pixel(&self, p: P) -> (usize, usize) {
        let at = |v: f64, most: usize| (v * self.scale).floor().clamp(0.0, most as f64 - 1.0);
        (at(p[0], self.wide) as usize, at(p[1], self.tall) as usize)
    }

    /// The figure's pixel nearest to `p`, and how far off that is.
    pub fn nearest(&self, p: P) -> Option<((usize, usize), f64)> {
        let (x, y) = self.pixel(p);
        if self.is(x, y) {
            return Some(((x, y), 0.0));
        }
        let mut best: Option<((usize, usize), f64)> = None;
        for v in 0..self.tall {
            for u in 0..self.wide {
                let far = (u as f64 - x as f64).hypot(v as f64 - y as f64) / self.scale;
                if self.is(u, v) && best.is_none_or(|(_, b)| far < b) {
                    best = Some(((u, v), far));
                }
            }
        }
        best
    }

    /// How far every pixel of the figure is from a line on it, going only through the figure.
    fn along(&self, line: [P; 2]) -> Vec<f64> {
        let mut far = vec![f64::INFINITY; self.solid.len()];
        let mut open = BinaryHeap::new();
        let mut start = |x: usize, y: usize, far: &mut Vec<f64>| {
            far[y * self.wide + x] = 0.0;
            open.push((Reverse(0u64), x, y));
        };
        let steps = (length(sub(line[1], line[0])) * self.scale * 2.0).ceil() as usize;
        let mut any = false;
        for i in 0..=steps {
            let u = i as f64 / steps.max(1) as f64;
            let (x, y) = self.pixel([
                line[0][0] + (line[1][0] - line[0][0]) * u,
                line[0][1] + (line[1][1] - line[0][1]) * u,
            ]);
            if self.is(x, y) {
                start(x, y, &mut far);
                any = true;
            }
        }
        if !any && let Some(((x, y), _)) = self.nearest(line[0]) {
            start(x, y, &mut far);
        }
        // Whole numbers sort without a wrapper: a thousandth of a pixel each.
        const FINE: f64 = 1_000.0;
        while let Some((Reverse(d), x, y)) = open.pop() {
            let here = far[y * self.wide + x];
            if d as f64 > here * FINE + 1.0 {
                continue;
            }
            for (dx, dy) in STEPS {
                let (u, v) = (x as isize + dx, y as isize + dy);
                if u < 0 || v < 0 || u >= self.wide as isize || v >= self.tall as isize {
                    continue;
                }
                let (u, v) = (u as usize, v as usize);
                let next = here + (dx as f64).hypot(dy as f64);
                if self.is(u, v) && next + 1e-9 < far[v * self.wide + u] {
                    far[v * self.wide + u] = next;
                    open.push((Reverse((next * FINE) as u64), u, v));
                }
            }
        }
        far
    }
}

/// To the eight neighbors and the eight a knight's move away: distances within 3% of true.
const STEPS: [(isize, isize); 16] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
    (2, 1),
    (2, -1),
    (-2, 1),
    (-2, -1),
    (1, 2),
    (1, -2),
    (-1, 2),
    (-1, -2),
];

fn straight(line: [P; 2], p: P) -> f64 {
    let d = sub(line[1], line[0]);
    let long = dot(d, d);
    let u = if long < 1e-12 {
        0.0
    } else {
        (dot(sub(p, line[0]), d) / long).clamp(0.0, 1.0)
    };
    length(sub(p, [line[0][0] + d[0] * u, line[0][1] + d[1] * u]))
}

/// The weights over the figure, in at most `most` cells. `lines` are the handles at rest.
pub fn weigh(shape: &Shape, lines: &[[P; 2]], most: usize) -> Option<Cells> {
    let [left, top, right, bottom] = shape.ink()?;
    let room = 2.0;
    let part = [
        (left as f64 - room) / shape.scale,
        (top as f64 - room) / shape.scale,
        ((right - left) as f64 + 1.0 + 2.0 * room) / shape.scale,
        ((bottom - top) as f64 + 1.0 + 2.0 * room) / shape.scale,
    ];
    let side = (part[2] * part[3] / most as f64).sqrt();
    let across = ((part[2] / side).floor() as usize).clamp(2, most / 2);
    let down = ((part[3] / side).floor() as usize).clamp(2, most / across);

    let many = lines.len();
    let near = 0.01f64;
    let mut sum = vec![0.0f64; across * down * many];
    let mut inked = vec![0.0f64; across * down];
    let far: Vec<Vec<f64>> = lines.iter().map(|line| shape.along(*line)).collect();
    let mut pull = vec![0.0; many];
    for y in top..=bottom {
        for x in left..=right {
            if !shape.is(x, y) {
                continue;
            }
            let at = [
                (x as f64 + 0.5) / shape.scale,
                (y as f64 + 0.5) / shape.scale,
            ];
            let i = y * shape.wide + x;
            // A part no handle reaches (a hat that floats) goes by straight distance.
            let island = far.iter().all(|f| f[i].is_infinite());
            for (h, pull) in pull.iter_mut().enumerate() {
                let d = if island {
                    straight(lines[h], at)
                } else {
                    far[h][i] / shape.scale
                };
                *pull = (d * d + near * near).powf(-FADE / 2.0);
            }
            let all: f64 = pull.iter().sum();
            let cx = (((at[0] - part[0]) / part[2] * across as f64) as usize).min(across - 1);
            let cy = (((at[1] - part[1]) / part[3] * down as f64) as usize).min(down - 1);
            let cell = cy * across + cx;
            inked[cell] += 1.0;
            for (h, pull) in pull.iter().enumerate() {
                sum[cell * many + h] += pull / all;
            }
        }
    }
    let mut known: Vec<bool> = inked.iter().map(|n| *n > 0.0).collect();
    for (cell, n) in inked.iter().enumerate() {
        for w in &mut sum[cell * many..(cell + 1) * many] {
            *w /= n.max(1.0);
        }
    }
    let beside = |cell: usize| {
        let (x, y) = (cell % across, cell / across);
        [
            (x > 0).then(|| cell - 1),
            (x + 1 < across).then(|| cell + 1),
            (y > 0).then(|| cell - across),
            (y + 1 < down).then(|| cell + across),
        ]
        .into_iter()
        .flatten()
    };
    let mean = |sum: &[f64], known: &[bool], cell: usize, own: f64| {
        let mut out: Vec<f64> = sum[cell * many..(cell + 1) * many]
            .iter()
            .map(|w| w * own)
            .collect();
        let mut n = own;
        for other in beside(cell).filter(|c| known[*c]) {
            for (w, add) in out.iter_mut().zip(&sum[other * many..]) {
                *w += add;
            }
            n += 1.0;
        }
        out.iter_mut().for_each(|w| *w /= n);
        out
    };
    // Smooth inside the figure, then on into the empty cells around it.
    for _ in 0..2 {
        let old = sum.clone();
        for cell in (0..across * down).filter(|c| known[*c]) {
            sum[cell * many..(cell + 1) * many].copy_from_slice(&mean(&old, &known, cell, 2.0));
        }
    }
    while known.iter().any(|k| !k) {
        let edge: Vec<(usize, Vec<f64>)> = (0..across * down)
            .filter(|c| !known[*c] && beside(*c).any(|o| known[o]))
            .map(|c| (c, mean(&sum, &known, c, 0.0)))
            .collect();
        for (cell, weights) in edge {
            sum[cell * many..(cell + 1) * many].copy_from_slice(&weights);
            known[cell] = true;
        }
    }
    let cells = (0..across * down)
        .map(|c| strongest(&sum[c * many..(c + 1) * many]))
        .collect();
    Some(Cells {
        part,
        across,
        down,
        cells,
    })
}

/// The three that count most, less what the fourth has: so one that drops out has reached 0.
fn strongest(weights: &[f64]) -> Cell {
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by(|a, b| weights[*b].total_cmp(&weights[*a]));
    let fourth = order.get(3).map_or(0.0, |i| weights[*i]);
    let mut out = ([order[0]; 3], [0.0; 3]);
    for (n, i) in order.iter().take(3).enumerate() {
        out.0[n] = *i;
        out.1[n] = weights[*i] - fourth;
    }
    let all: f64 = out.1.iter().sum();
    if all > 1e-9 {
        out.1.iter_mut().for_each(|w| *w /= all);
    } else {
        out.1 = [1.0, 0.0, 0.0];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An arm that hangs beside a body, joined to it only at the shoulder.
    #[test]
    fn an_arm_beside_the_body_does_not_pull_at_it() {
        let (wide, tall) = (100, 100);
        let mut solid = vec![0.0; wide * tall];
        for y in 10..95 {
            for x in 20..70 {
                // The gap between them is two pixels.
                let gap = (56..58).contains(&x) && y > 20;
                solid[y * wide + x] = if gap { 0.0 } else { 1.0 };
            }
        }
        let shape = Shape {
            wide,
            tall,
            solid,
            scale: 100.0,
        };
        let body = [[0.38, 0.2], [0.38, 0.9]];
        let arm = [[0.6, 0.18], [0.63, 0.88]];
        let cells = weigh(&shape, &[body, arm], 2_500).expect("weights");
        let arm_at = |p: P| {
            let at = |n: usize, many: usize| {
                ((p[n] - cells.part[n]) / cells.part[n + 2] * many as f64) as usize
            };
            let (ids, shares) = cells.cells[at(1, cells.down) * cells.across + at(0, cells.across)];
            (ids.iter().zip(shares).filter(|(i, _)| **i == 1))
                .map(|(_, w)| w)
                .sum::<f64>()
        };
        // Straight across, this place is nearer to the arm than to the body's middle.
        assert!(arm_at([0.53, 0.7]) < 0.1, "{}", arm_at([0.53, 0.7]));
        assert!(arm_at([0.62, 0.7]) > 0.95, "{}", arm_at([0.62, 0.7]));
    }
}
