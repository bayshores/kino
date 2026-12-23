//! Where a run of pictures flashes, by the photosensitivity guidance (WCAG 2.3.1, general flash):
//! a flash is a pair of opposite changes of a tenth of full brightness or more, and an area
//! flashes when a quarter of any 341 x 256 px block of a 1024 x 768 screen makes more than three
//! together in one second.
//!
//! Each picture is averaged down to [`Cells`] about 21 px wide first, and a cell counts only where
//! the light of the patch around it goes up and down too. A strobe keeps its swing in both;
//! texture that moves (wool, grain, small type) averages out.

use std::sync::LazyLock;

use crate::check_view::luminance;
use crate::pixels::{MAX_FLASHES, RgbaFrame, luminance_transitions};

/// Cells across the 1024 px screen the guidance measures on.
const SCREEN: (f64, f64) = (1024.0, 768.0);
const CELL: f64 = SCREEN.0 / 48.0;
/// The guidance's block in cells, a patch of a quarter of it, and how many cells that is.
const BLOCK: (usize, usize) = (16, 12);
const PATCH: (usize, usize) = (8, 6);
const QUARTER: usize = PATCH.0 * PATCH.1;
/// A cell's change belongs to its patch's when it is this close, in seconds.
const TOGETHER: f64 = 0.1;
/// Changes of brightness in the fewest flashes that are too many.
const TOO_MANY: usize = (MAX_FLASHES + 1) * 2;

/// The mean light (relative luminance) of each cell of one picture.
#[derive(Debug, Clone)]
pub(crate) struct Cells {
    pub cols: usize,
    pub rows: usize,
    pub light: Vec<f32>,
}

impl Cells {
    pub(crate) fn of(frame: &RgbaFrame) -> Self {
        static LINEAR: LazyLock<[f32; 256]> =
            LazyLock::new(|| std::array::from_fn(|v| luminance([v as u8; 3]) as f32));
        let (width, height) = (frame.width.max(1) as usize, frame.height.max(1) as usize);
        let fit = (SCREEN.0 / width as f64).min(SCREEN.1 / height as f64);
        let across = |size: usize| ((size as f64 * fit / CELL).round() as usize).clamp(1, size);
        let (cols, rows) = (across(width), across(height));
        let mut sums = vec![(0.0_f32, 0_u32); cols * rows];
        let line = frame.pixels.chunks_exact(width * 4);
        for (y, pixels) in line.enumerate().take(height) {
            let row = &mut sums[y * rows / height * cols..][..cols];
            for (x, p) in pixels.as_chunks::<4>().0.iter().enumerate() {
                let cell = &mut row[x * cols / width];
                cell.0 += 0.2126 * LINEAR[p[0] as usize]
                    + 0.7152 * LINEAR[p[1] as usize]
                    + 0.0722 * LINEAR[p[2] as usize];
                cell.1 += 1;
            }
        }
        let light = sums.into_iter().map(|(sum, n)| sum / n.max(1) as f32);
        Self {
            cols,
            rows,
            light: light.collect(),
        }
    }
}

/// One stretch of frames that flashes, in ticks of the frames' clock.
#[derive(Debug, Clone)]
pub(crate) struct Flashes {
    /// The first and last change in it.
    pub from: usize,
    pub to: usize,
    /// The middle of the second most of the picture flashes in, and that second's first change.
    pub peak: usize,
    pub second: usize,
    /// The most flashes a patch makes in that second.
    pub worst: usize,
    /// The share of the picture flashing in it.
    pub share: f64,
    /// The box around that part: left, top, right and bottom as shares of the picture.
    pub place: [f64; 4],
}

/// Sums of `value(cell)` from the top left, to add up any block at once.
struct Sums {
    cols: usize,
    sums: Vec<f64>,
}

impl Sums {
    fn of(cols: usize, rows: usize, value: impl Fn(usize) -> f64) -> Self {
        let mut sums = vec![0.0; (cols + 1) * (rows + 1)];
        for y in 0..rows {
            let mut row = 0.0;
            for x in 0..cols {
                row += value(y * cols + x);
                sums[(y + 1) * (cols + 1) + x + 1] = row + sums[y * (cols + 1) + x + 1];
            }
        }
        Self { cols, sums }
    }

    fn block(&self, (x, y): (usize, usize), size: (usize, usize)) -> f64 {
        let at = |x: usize, y: usize| self.sums[y * (self.cols + 1) + x];
        at(x + size.0, y + size.1) + at(x, y) - at(x + size.0, y) - at(x, y + size.1)
    }
}

/// How many of the sorted `ticks` are in a range, ends included.
fn held(ticks: &[usize], from: usize, to: usize) -> usize {
    ticks.partition_point(|&at| at <= to) - ticks.partition_point(|&at| at < from)
}

/// Every left top corner of a block of `size` in the picture.
fn corners(cols: usize, rows: usize, size: (usize, usize)) -> impl Iterator<Item = (usize, usize)> {
    (0..=rows - size.1).flat_map(move |y| (0..=cols - size.0).map(move |x| (x, y)))
}

/// Every stretch where a quarter of some block makes more than [`MAX_FLASHES`] flashes together
/// inside one second. Each picture comes with its place on a clock of `rate` ticks a second.
pub(crate) fn flashes_in(frames: &[(usize, Cells)], rate: f64) -> Vec<Flashes> {
    let Some((_, first)) = frames.first() else {
        return Vec::new();
    };
    let (cols, rows) = (first.cols, first.rows);
    let second = rate as usize;
    let near = (TOGETHER * rate).round() as usize;
    let too_many = |ticks: &[usize]| {
        ticks
            .windows(TOO_MANY)
            .any(|run| run[TOO_MANY - 1] - run[0] <= second)
    };
    let ticks_of = |values: &[f64]| -> Vec<usize> {
        let changes = luminance_transitions(values);
        changes.into_iter().map(|at| frames[at].0).collect()
    };

    let mut values = vec![0.0_f64; frames.len()];
    let mut cells: Vec<Vec<usize>> = Vec::with_capacity(cols * rows);
    for cell in 0..cols * rows {
        for (value, (_, frame)) in values.iter_mut().zip(frames) {
            *value = f64::from(frame.light[cell]);
        }
        let ticks = ticks_of(&values);
        cells.push(if too_many(&ticks) { ticks } else { Vec::new() });
    }
    if cells.iter().filter(|ticks| !ticks.is_empty()).count() < QUARTER.min(cells.len()) {
        return Vec::new();
    }

    // The patches whose light goes up and down too often, and when.
    let size = (PATCH.0.min(cols), PATCH.1.min(rows));
    let light: Vec<Sums> = frames
        .iter()
        .map(|(_, frame)| Sums::of(cols, rows, |cell| f64::from(frame.light[cell])))
        .collect();
    let mut patches: Vec<((usize, usize), Vec<usize>)> = Vec::new();
    for corner in corners(cols, rows, size) {
        for (value, sums) in values.iter_mut().zip(&light) {
            *value = sums.block(corner, size) / (size.0 * size.1) as f64;
        }
        let ticks = ticks_of(&values);
        if too_many(&ticks) {
            patches.push((corner, ticks));
        }
    }

    // Each second that starts with a change: what flashes together in it.
    let mut starts: Vec<usize> = patches.iter().flat_map(|patch| &patch.1).copied().collect();
    starts.sort_unstable();
    starts.dedup();
    let block = (BLOCK.0.min(cols), BLOCK.1.min(rows));
    let mut out: Vec<Flashes> = Vec::new();
    for from in starts {
        let end = from + second;
        let mut lit = vec![false; cols * rows];
        let (mut worst, mut to) = (0, from);
        for ((left, top), ticks) in &patches {
            let count = held(ticks, from, end);
            if count < TOO_MANY {
                continue;
            }
            worst = worst.max(count / 2);
            to = to.max(ticks[ticks.partition_point(|&at| at <= end) - 1]);
            for y in *top..top + size.1 {
                for x in *left..left + size.0 {
                    let cell = y * cols + x;
                    lit[cell] |=
                        held(&cells[cell], from.saturating_sub(near), end + near) >= TOO_MANY;
                }
            }
        }
        if worst == 0 {
            continue;
        }
        let sums = Sums::of(cols, rows, |cell| f64::from(u8::from(lit[cell])));
        let mut seen = vec![false; cols * rows];
        for (left, top) in corners(cols, rows, block) {
            if sums.block((left, top), block) as usize >= QUARTER.min(cells.len()) {
                for y in top..top + block.1 {
                    seen[y * cols + left..][..block.0].fill(true);
                }
            }
        }
        let flashing = (0..cells.len()).filter(|&cell| lit[cell] && seen[cell]);
        let mut place = [cols, rows, 0, 0];
        let mut count = 0;
        for (x, y) in flashing.map(|cell| (cell % cols, cell / cols)) {
            count += 1;
            place = [
                place[0].min(x),
                place[1].min(y),
                place[2].max(x + 1),
                place[3].max(y + 1),
            ];
        }
        if count == 0 {
            continue;
        }
        let across = |at: usize, all: usize| at as f64 / all as f64;
        let now = Flashes {
            from,
            to,
            peak: usize::midpoint(from, to),
            second: from,
            worst,
            share: across(count, cells.len()),
            place: [
                across(place[0], cols),
                across(place[1], rows),
                across(place[2], cols),
                across(place[3], rows),
            ],
        };
        match out.last_mut().filter(|last| from <= last.to) {
            None => out.push(now),
            Some(last) => {
                let to = last.to.max(to);
                if (now.share, now.worst) > (last.share, last.worst) {
                    *last = Flashes {
                        from: last.from,
                        ..now
                    };
                }
                last.to = to;
            }
        }
    }
    out
}

/// How much the light goes up and down inside `place` (shares of the picture): every change of
/// each patch in it, added up. Fine texture that moves averages out, as in [`flashes_in`].
pub(crate) fn swing(frames: &[(usize, Cells)], place: [f64; 4]) -> f64 {
    let Some((_, first)) = frames.first() else {
        return 0.0;
    };
    let (cols, rows) = (first.cols, first.rows);
    let at = |share: f64, all: usize| (share * all as f64).round() as usize;
    let (left, top) = (at(place[0], cols), at(place[1], rows));
    let (right, bottom) = (at(place[2], cols), at(place[3], rows));
    let size = (
        PATCH.0.min(right.saturating_sub(left)),
        PATCH.1.min(bottom.saturating_sub(top)),
    );
    let light: Vec<Sums> = (frames.iter())
        .map(|(_, frame)| Sums::of(cols, rows, |cell| f64::from(frame.light[cell])))
        .collect();
    (corners(right - left, bottom - top, size))
        .map(|(x, y)| (left + x, top + y))
        .map(|corner| {
            (light.windows(2))
                .map(|two| (two[1].block(corner, size) - two[0].block(corner, size)).abs())
                .sum::<f64>()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 72 pictures at 30 a second, 512 x 288, each pixel's gray from `level(tick, x, y)`.
    fn read(level: impl Fn(usize, usize, usize) -> u8) -> Vec<Flashes> {
        let frames: Vec<(usize, Cells)> = (0..72)
            .map(|tick| {
                let mut frame = RgbaFrame::solid(512, 288, [0, 0, 0, 255]);
                for (at, p) in frame.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    p[..3].fill(level(tick, at % 512, at / 512));
                }
                (tick, Cells::of(&frame))
            })
            .collect();
        flashes_in(&frames, 30.0)
    }

    #[test]
    fn a_strobe_is_found_and_told_from_moving_texture() {
        // On and off every 3 frames (5 flashes a second) in the top right corner.
        let on = |tick: usize| tick / 3 % 2 == 1;
        let corner = read(|tick, x, y| u8::from(on(tick) && x >= 384 && y < 96) * 255);
        assert_eq!(corner.len(), 1);
        let place = corner[0].place.map(|v| (v * 100.0).round());
        assert_eq!((corner[0].worst, place), (5, [75.0, 0.0, 100.0, 33.0]));
        assert!((corner[0].share - 1.0 / 12.0).abs() < 0.005);
        // Halves that trade places flash too: brightness moves, the mean of the whole does not.
        let halves = read(|tick, x, _| u8::from(on(tick) == (x < 256)) * 255);
        assert_eq!(halves.len(), 1);
        // A strobe swings all of its place, and a still picture none of it.
        let swings = |blinks: bool| {
            let frame = |tick: usize| {
                let gray = u8::from(blinks && on(tick)) * 255;
                Cells::of(&RgbaFrame::solid(512, 288, [gray, gray, gray, 255]))
            };
            let frames: Vec<(usize, Cells)> = (0..30).map(|tick| (tick, frame(tick))).collect();
            swing(&frames, [0.25, 0.0, 0.75, 1.0])
        };
        assert!(swings(true) > 100.0 && swings(false) == 0.0);

        // Black and white stitches of 3 px sliding sideways: each pixel turns 10 times a second.
        let wool = |tick: usize, x: usize, y: usize| {
            u8::from(((x + tick * 2) / 3 + y / 3).is_multiple_of(2)) * 255
        };
        assert!(read(wool).is_empty(), "moving texture");
        // Wider stripes sliding by turn every cell, but the light around it stays the same.
        let stripes =
            |tick: usize, x: usize, _| u8::from(((x + tick * 3) / 10).is_multiple_of(2)) * 255;
        assert!(read(stripes).is_empty(), "sliding stripes");
        // A small lamp blinking is under a quarter of a block.
        let lamp = |tick: usize, x: usize, y: usize| u8::from(on(tick) && x < 50 && y < 50) * 255;
        assert!(read(lamp).is_empty(), "a small lamp");
        // Two such lamps count together only when they blink in the same second.
        let lamps = |right_from: usize| {
            read(move |tick, x, y| {
                let lit = |left: usize, from: usize| {
                    (left..left + 64).contains(&x)
                        && y < 64
                        && (from..from + 33).contains(&tick)
                        && (tick - from) / 4 % 2 == 1
                };
                u8::from(lit(0, 0) || lit(85, right_from)) * 255
            })
        };
        assert!(lamps(36).is_empty(), "one after the other");
        let together = lamps(0);
        assert_eq!((together[0].worst, together[0].from), (4, 4));
    }
}
