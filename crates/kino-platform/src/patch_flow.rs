//! Where each part of a picture is in another picture, found patch by patch: Dense Inverse Search
//! (Kroeger and others, 2016) at half the pictures' size, with the settings of OpenCV's "medium"
//! preset less its smoothing step. After OpenCV's `modules/video/src/dis_flow.cpp`, Apache-2.0,
//! Copyright (c) the OpenCV authors (`THIRD_PARTY_NOTICES`). It follows flat drawings better than
//! the block matching of [`crate::optical_flow`] and takes a quarter of its time.

use crate::optical_flow::OpticalFlowField;

/// A patch is this many pixels wide and high, and one starts every `STEP` pixels.
const PATCH: usize = 8;
const STEP: usize = 3;
/// How often a patch's move is made better, at most.
const TURNS: usize = 25;
/// How far outside the picture a patch may look, and how many pixels are kept there for it.
const ROOM: usize = 16;

/// A gray picture at one size.
struct Level {
    w: usize,
    h: usize,
    gray: Vec<f32>,
}

impl Level {
    fn half(&self) -> Self {
        let (w, h) = (self.w / 2, self.h / 2);
        let mut gray = Vec::with_capacity(w * h);
        for y in 0..h {
            let (a, b) = (
                &self.gray[y * 2 * self.w..],
                &self.gray[(y * 2 + 1) * self.w..],
            );
            gray.extend((0..w).map(|x| {
                let sum = a[x * 2] + a[x * 2 + 1] + b[x * 2] + b[x * 2 + 1];
                (sum / 4.0).round()
            }));
        }
        Self { w, h, gray }
    }

    /// How the gray changes across and down (Sobel).
    fn slopes(&self) -> (Vec<f32>, Vec<f32>) {
        let (w, h) = (self.w, self.h);
        let (mut across, mut down) = (vec![0.0; w * h], vec![0.0; w * h]);
        for y in 0..h {
            let row = |y: usize| &self.gray[y * w..(y + 1) * w];
            let (a, b, c) = (row(y.saturating_sub(1)), row(y), row((y + 1).min(h - 1)));
            for x in 0..w {
                let (l, r) = (x.saturating_sub(1), (x + 1).min(w - 1));
                across[y * w + x] = a[r] - a[l] + 2.0 * (b[r] - b[l]) + c[r] - c[l];
                down[y * w + x] = c[l] + 2.0 * c[x] + c[r] - a[l] - 2.0 * a[x] - a[r];
            }
        }
        (across, down)
    }

    /// The picture with its edge pixels repeated `ROOM` times around it.
    fn with_room(&self) -> Self {
        let (w, h) = (self.w + ROOM * 2, self.h + ROOM * 2);
        let mut gray = Vec::with_capacity(w * h);
        for y in 0..h {
            let row = y.saturating_sub(ROOM).min(self.h - 1) * self.w;
            let row = &self.gray[row..row + self.w];
            gray.extend(std::iter::repeat_n(row[0], ROOM));
            gray.extend_from_slice(row);
            gray.extend(std::iter::repeat_n(row[self.w - 1], ROOM));
        }
        Self { w, h, gray }
    }
}

/// How a patch differs from the place it is laid on.
struct Off {
    /// The squared difference, with the patch's overall change of light taken out.
    size: f32,
    /// The pull of that difference across and down.
    across: f32,
    down: f32,
}

/// One size of both pictures and the moves of its patches.
struct Search<'a> {
    from: &'a Level,
    /// The other picture, with room around it.
    to: Level,
    across: Vec<f32>,
    down: Vec<f32>,
    /// Patches in a row and in a column.
    columns: usize,
    rows: usize,
    moves: Vec<[f32; 2]>,
}

/// `N` numbers of `values` from `at` on.
fn some<const N: usize>(values: &[f32], at: usize) -> &[f32; N] {
    values[at..at + N].try_into().expect("a row of the patch")
}

impl<'a> Search<'a> {
    fn new(from: &'a Level, to: &Level) -> Self {
        let (across, down) = from.slopes();
        let (columns, rows) = (1 + (from.w - PATCH) / STEP, 1 + (from.h - PATCH) / STEP);
        Self {
            from,
            to: to.with_room(),
            across,
            down,
            columns,
            rows,
            moves: vec![[0.0; 2]; columns * rows],
        }
    }

    /// The patch at (x, y) laid `by` further on the other picture. `sums` are its slopes' sums.
    fn off(&self, x: usize, y: usize, by: [f32; 2], sums: [f32; 2]) -> Off {
        let room = |at: usize, by: f32, side: usize| {
            (at as f32 + by + ROOM as f32)
                .clamp((ROOM - PATCH + 1) as f32, (ROOM + side - 1) as f32)
        };
        let (tx, ty) = (room(x, by[0], self.from.w), room(y, by[1], self.from.h));
        let (left, top) = (tx as usize, ty as usize);
        let (fx, fy) = (tx - left as f32, ty - top as f32);
        let [a, b, c, d] = [
            (1.0 - fx) * (1.0 - fy),
            fx * (1.0 - fy),
            (1.0 - fx) * fy,
            fx * fy,
        ];
        let (mut sum, mut size, mut across, mut down) =
            ([0f32; PATCH], [0f32; PATCH], [0f32; PATCH], [0f32; PATCH]);
        for row in 0..PATCH {
            let at = (y + row) * self.from.w + x;
            let here: &[f32; PATCH] = some(&self.from.gray, at);
            let (sx, sy): (&[f32; PATCH], &[f32; PATCH]) =
                (some(&self.across, at), some(&self.down, at));
            let there = (top + row) * self.to.w + left;
            let upper: &[f32; PATCH + 1] = some(&self.to.gray, there);
            let lower: &[f32; PATCH + 1] = some(&self.to.gray, there + self.to.w);
            for k in 0..PATCH {
                let off =
                    a * upper[k] + b * upper[k + 1] + c * lower[k] + d * lower[k + 1] - here[k];
                sum[k] += off;
                size[k] += off * off;
                across[k] += off * sx[k];
                down[k] += off * sy[k];
            }
        }
        let add = |parts: [f32; PATCH]| parts.iter().sum::<f32>();
        let (sum, count) = (add(sum), (PATCH * PATCH) as f32);
        Off {
            size: add(size) - sum * sum / count,
            across: add(across) - sum * sums[0] / count,
            down: add(down) - sum * sums[1] / count,
        }
    }

    /// The move of one patch: the best of `tries`, then made better step by step.
    fn settle(&self, x: usize, y: usize, tries: &[[f32; 2]]) -> [f32; 2] {
        let (mut sums, mut xx, mut xy, mut yy) = ([0f32; 2], 0f32, 0f32, 0f32);
        for row in 0..PATCH {
            let at = (y + row) * self.from.w + x;
            for (sx, sy) in (self.across[at..at + PATCH].iter()).zip(&self.down[at..at + PATCH]) {
                sums = [sums[0] + sx, sums[1] + sy];
                xx += sx * sx;
                xy += sx * sy;
                yy += sy * sy;
            }
        }
        let count = (PATCH * PATCH) as f32;
        xx -= sums[0] * sums[0] / count;
        yy -= sums[1] * sums[1] / count;
        xy -= sums[0] * sums[1] / count;
        let mut start = tries[0];
        if tries.len() > 1 {
            let mut best = f32::INFINITY;
            for by in tries {
                let size = self.off(x, y, *by, sums).size;
                if size < best {
                    (best, start) = (size, *by);
                }
            }
        }
        let area = xx * yy - xy * xy;
        let area = if area.abs() < 1e-3 { 1e-3 } else { area };
        let (mut by, mut before) = (start, f32::INFINITY);
        for _ in 0..TURNS / 2 {
            let off = self.off(x, y, by, sums);
            by[0] -= (yy * off.across - xy * off.down) / area;
            by[1] -= (xx * off.down - xy * off.across) / area;
            if off.size >= before {
                break;
            }
            before = off.size;
        }
        // One that ran far away lost its way.
        let far = (by[0] - start[0]).hypot(by[1] - start[1]) > PATCH as f32;
        if far { start } else { by }
    }

    /// Finds every patch's move, first down from the top left, then up from the bottom right: each
    /// also tries the moves its neighbors found.
    fn run(&mut self, guess: &OpticalFlowField) {
        for y in 0..self.rows {
            for x in 0..self.columns {
                let middle = (x * STEP + PATCH / 2) as i32;
                let (vx, vy) = guess.get(middle, (y * STEP + PATCH / 2) as i32);
                self.moves[y * self.columns + x] = [vx, vy];
            }
        }
        for down in [true, false] {
            for k in 0..self.moves.len() {
                let at = if down { k } else { self.moves.len() - 1 - k };
                let (x, y) = (at % self.columns, at / self.columns);
                let mut tries = [self.moves[at]; 3];
                if down {
                    tries[1] = self.moves[at - usize::from(x > 0)];
                    tries[2] = self.moves[if y > 0 { at - self.columns } else { at }];
                } else {
                    tries[1] = self.moves[at + usize::from(x + 1 < self.columns)];
                    tries[2] = self.moves[if y + 1 < self.rows {
                        at + self.columns
                    } else {
                        at
                    }];
                }
                self.moves[at] = self.settle(x * STEP, y * STEP, &tries);
            }
        }
    }

    /// Every pixel's move: the moves of the patches over it, the ones that fit it best the most.
    fn every_pixel(&self) -> OpticalFlowField {
        let (w, h) = (self.from.w, self.from.h);
        let mut out = OpticalFlowField::zeros(w as u32, h as u32);
        let over = |at: usize, count: usize| {
            let last = (at / STEP).min(count - 1);
            let first = (at + 1).saturating_sub(PATCH).div_ceil(STEP).min(last);
            first..last + 1
        };
        for y in 0..h {
            let rows = over(y, self.rows);
            for x in 0..w {
                let here = self.from.gray[y * w + x];
                let (mut sum, mut total) = ([0f32; 2], 0f32);
                for row in rows.clone() {
                    for column in over(x, self.columns) {
                        let by = self.moves[row * self.columns + column];
                        let tx = (x as f32 + by[0]).clamp(0.0, (w - 1) as f32) + ROOM as f32;
                        let ty = (y as f32 + by[1]).clamp(0.0, (h - 1) as f32) + ROOM as f32;
                        let (left, top) = (tx as usize, ty as usize);
                        let (fx, fy) = (tx - left as f32, ty - top as f32);
                        let at = top * self.to.w + left;
                        let (upper, lower) = (&self.to.gray[at..], &self.to.gray[at + self.to.w..]);
                        let there = (upper[0] * (1.0 - fx) + upper[1] * fx) * (1.0 - fy)
                            + (lower[0] * (1.0 - fx) + lower[1] * fx) * fy;
                        let weight = 1.0 / (there - here).abs().max(1.0);
                        sum = [sum[0] + by[0] * weight, sum[1] + by[1] * weight];
                        total += weight;
                    }
                }
                out.vx[y * w + x] = sum[0] / total;
                out.vy[y * w + x] = sum[1] / total;
            }
        }
        out
    }
}

/// Where each pixel of `from` is in `to`, both gray and `w` x `h`: a field of half that size, its
/// moves in pixels of that half size ([`OpticalFlowField::resize_scaled`] brings it to another).
#[must_use]
pub fn patch_flow(from: &[u8], to: &[u8], w: usize, h: usize) -> OpticalFlowField {
    let levels = |gray: &[u8]| {
        let whole = Level {
            w,
            h,
            gray: gray.iter().map(|v| f32::from(*v)).collect(),
        };
        // The smallest size still holds a few patches.
        let long = (w.max(h) as f64 / (4 * PATCH) as f64).log2().round();
        let short = ((w.min(h) / PATCH) as f64).log2().floor();
        let mut levels = vec![whole.half()];
        while (levels.len() as f64) < long.min(short) {
            levels.push(levels[levels.len() - 1].half());
        }
        levels
    };
    if w.min(h) < PATCH * 2 {
        return OpticalFlowField::zeros((w / 2) as u32, (h / 2) as u32);
    }
    let (from, to) = (levels(from), levels(to));
    let mut found: Option<OpticalFlowField> = None;
    for (from, to) in from.iter().zip(&to).rev() {
        let (w, h) = (from.w as u32, from.h as u32);
        let guess = found.map_or_else(
            || OpticalFlowField::zeros(w, h),
            |smaller| smaller.resize_scaled(w, h),
        );
        let mut search = Search::new(from, to);
        search.run(&guess);
        found = Some(search.every_pixel());
    }
    found.expect("at least one size")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_a_drawing_that_moves_over_a_still_background() {
        let (w, h) = (160usize, 96usize);
        // A figure of uneven patches over an uneven background; it moves 6 right and 4 down.
        let patch = |x: usize, y: usize| (((x / 6) * 7 + (y / 5) * 13) * 37 % 11) as u8;
        let picture = |x: usize, y: usize| -> Vec<u8> {
            (0..w * h)
                .map(|at| {
                    let (px, py) = (at % w, at / w);
                    let (inside_x, inside_y) = (px.wrapping_sub(x), py.wrapping_sub(y));
                    if inside_x < 48 && inside_y < 40 {
                        140 + 10 * patch(inside_x, inside_y)
                    } else {
                        10 * patch(px / 2 + 5, py / 2 + 3)
                    }
                })
                .collect()
        };
        let flow = patch_flow(&picture(40, 24), &picture(46, 28), w, h);
        assert_eq!((flow.width, flow.height), (80, 48));
        let (vx, vy) = flow.get(32, 22);
        assert!(
            (vx - 3.0).abs() < 0.3 && (vy - 2.0).abs() < 0.3,
            "{vx} {vy}"
        );
        let (vx, vy) = flow.get(8, 40);
        assert!(vx.abs() < 0.3 && vy.abs() < 0.3, "{vx} {vy}");
    }
}
