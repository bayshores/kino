//! Where a run of pictures flashes, by the photosensitivity guidance (WCAG 2.3.1): a flash is a
//! pair of opposite changes of a tenth of full brightness or more (general flash), or a pair to and
//! from a strong red (red flash). An area flashes when a quarter of any 341 x 256 px block of a
//! 1024 x 768 screen makes more than three of one kind together in one second.
//!
//! Each picture is averaged down to [`Cells`] about 21 px wide first, and a cell counts only where
//! the light of the patch around it goes up and down too. A strobe keeps its swing in both;
//! texture that moves (wool, grain, small type) averages out.

use std::array::from_fn;
use std::sync::LazyLock;

use crate::check_view::luminance;
use crate::pixels::{MAX_FLASHES, RgbaFrame};

/// Cells across the 1024 px screen the guidance measures on.
const SCREEN: (f64, f64) = (1024.0, 768.0);
const CELL: f64 = SCREEN.0 / 48.0;
/// The guidance's block in cells, how many cells a quarter of it is, and patches of that size.
/// Stripes that fit a whole number of times into a patch keep its light the same however fast they
/// pass, so there are three shapes: no pair of black and white stripes over 90 px (at 1080p) does
/// that in all of them.
const BLOCK: (usize, usize) = (16, 12);
const QUARTER: usize = 48;
const PATCHES: [(usize, usize); 3] = [(8, 6), (7, 7), (6, 8)];
/// A cell's change belongs to its patch's when it is this close, in seconds.
const TOGETHER: f64 = 0.1;
/// Changes in the fewest flashes that are too many.
const TOO_MANY: usize = (MAX_FLASHES + 1) * 2;
/// The least change of brightness that counts, and what the darker side stays under.
const STEP: f64 = 0.1;
const BRIGHT: f64 = 0.8;
/// The share of red in a color from which it is a strong red, and how far away in the CIE 1976
/// u'v' chart the other color lies.
const STRONG_RED: f64 = 0.8;
const RED_STEP: f64 = 0.2;
/// A little white light on every color, as a screen has: what is nearly black counts as gray, and
/// its noise does not jump from one color to another.
const ROOM_LIGHT: f64 = 0.003;
/// What red, green and blue give to the brightness.
const LUMA: [f64; 3] = [0.2126, 0.7152, 0.0722];

/// Follows a brightness and says when it has turned, `true` for brighter: a tenth up after down,
/// or down after up, the darker side under 0.8.
#[derive(Debug, Clone, Default)]
pub(crate) struct LightTurns {
    /// The last turn: brighter or darker, or none yet.
    way: Option<bool>,
    low: f64,
    high: f64,
    begun: bool,
}

impl LightTurns {
    pub(crate) fn step(&mut self, now: f64) -> Option<bool> {
        if !self.begun {
            (self.begun, self.low, self.high) = (true, now, now);
            return None;
        }
        // Before the first turn both ends are open; after one only the end it left from moves on.
        if self.way != Some(true) {
            self.low = self.low.min(now);
        }
        if self.way != Some(false) {
            self.high = self.high.max(now);
        }
        let up = self.way != Some(true) && now - self.low >= STEP && self.low < BRIGHT;
        let down = !up && self.way != Some(false) && self.high - now >= STEP && now < BRIGHT;
        (up || down).then(|| {
            self.way = Some(up);
            (self.low, self.high) = (now, now);
            up
        })
    }
}

/// Counts opposite luminance transitions of `>= 0.10` where the darker side is `< 0.80` (WCAG 2.3.1).
pub fn luminance_transitions(values: &[f64]) -> Vec<usize> {
    let mut turns = LightTurns::default();
    let turned = |at: &usize| turns.step(values[*at]).is_some();
    (0..values.len()).filter(turned).collect()
}

/// A color by its share of red and its place in the u'v' chart.
#[derive(Debug, Clone, Copy)]
struct Hue {
    red: f64,
    at: [f64; 2],
}

impl Hue {
    /// Of linear red, green and blue.
    fn of(color: [f64; 3]) -> Self {
        let [red, green, blue] = color.map(|one| one + ROOM_LIGHT);
        let x = 0.4124 * red + 0.3576 * green + 0.1805 * blue;
        let y = light_of([red, green, blue]);
        let z = 0.0193 * red + 0.1192 * green + 0.9505 * blue;
        let all = x + 15.0 * y + 3.0 * z;
        Self {
            red: red / (red + green + blue),
            at: [4.0 * x / all, 9.0 * y / all],
        }
    }
}

/// Follows a color and says when it has turned to a strong red (`true`), or back.
#[derive(Debug, Clone, Default)]
pub(crate) struct RedTurns {
    red: bool,
    /// The least red color since the last turn, or the reddest one while it is red.
    from: Option<Hue>,
}

impl RedTurns {
    pub(crate) fn step(&mut self, color: [f64; 3]) -> Option<bool> {
        let now = Hue::of(color);
        let Some(from) = self.from else {
            (self.red, self.from) = (now.red >= STRONG_RED, Some(now));
            return None;
        };
        let far = (now.at[0] - from.at[0]).hypot(now.at[1] - from.at[1]) > RED_STEP;
        let turned = far && (now.red >= STRONG_RED) != self.red;
        if turned {
            self.red = !self.red;
        }
        if turned || (now.red > from.red) == self.red {
            self.from = Some(now);
        }
        turned.then_some(self.red)
    }
}

/// The mean light (relative luminance) of each cell of one picture, and its color.
#[derive(Debug, Clone)]
pub(crate) struct Cells {
    pub cols: usize,
    pub rows: usize,
    pub light: Vec<f32>,
    /// The mean linear red and blue of each cell; green is what they leave of the light.
    pub tint: Vec<[f32; 2]>,
}

impl Cells {
    pub(crate) fn of(frame: &RgbaFrame) -> Self {
        let linear = linear();
        let (width, height) = (frame.width.max(1) as usize, frame.height.max(1) as usize);
        let fit = (SCREEN.0 / width as f64).min(SCREEN.1 / height as f64);
        let across = |size: usize| ((size as f64 * fit / CELL).round() as usize).clamp(1, size);
        let (cols, rows) = (across(width), across(height));
        let mut sums = vec![([0.0_f32; 3], 0_u32); cols * rows];
        let line = frame.pixels.chunks_exact(width * 4);
        for (y, pixels) in line.enumerate().take(height) {
            let row = &mut sums[y * rows / height * cols..][..cols];
            for (x, p) in pixels.as_chunks::<4>().0.iter().enumerate() {
                let cell = &mut row[x * cols / width];
                for (sum, level) in cell.0.iter_mut().zip(p) {
                    *sum += linear[*level as usize];
                }
                cell.1 += 1;
            }
        }
        let mean = |(sum, n): ([f32; 3], u32)| sum.map(|one| one / n.max(1) as f32);
        let colors: Vec<[f32; 3]> = sums.into_iter().map(mean).collect();
        let light = |color: &[f32; 3]| light_of(color.map(f64::from)) as f32;
        Self {
            cols,
            rows,
            light: colors.iter().map(light).collect(),
            tint: colors.iter().map(|c| [c[0], c[2]]).collect(),
        }
    }

    /// Light, linear red and linear blue of a cell. A part of a picture has the means of its cells.
    fn color(&self, cell: usize) -> [f64; 3] {
        let [red, blue] = self.tint.get(cell).copied().unwrap_or_default();
        [self.light[cell], red, blue].map(f64::from)
    }

    fn has_strong_red(&self) -> bool {
        (0..self.light.len()).any(|cell| Hue::of(rgb(self.color(cell))).red >= STRONG_RED)
    }
}

/// The linear value of each of the 256 levels.
pub(crate) fn linear() -> &'static [f32; 256] {
    static LINEAR: LazyLock<[f32; 256]> =
        LazyLock::new(|| from_fn(|v| luminance([v as u8; 3]) as f32));
    &LINEAR
}

/// The brightness of linear red, green and blue.
pub(crate) fn light_of(color: [f64; 3]) -> f64 {
    LUMA.iter().zip(color).map(|(k, one)| k * one).sum()
}

/// Red, green and blue of a color kept as light, red and blue.
fn rgb([light, red, blue]: [f64; 3]) -> [f64; 3] {
    let green = (light - LUMA[0] * red - LUMA[2] * blue) / LUMA[1];
    [red, green.max(0.0), blue]
}

/// What flashes: the brightness, or a strong red.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Light,
    Red,
}

impl Kind {
    /// How many numbers of [`Cells::color`] it reads.
    fn reads(self) -> usize {
        match self {
            Self::Light => 1,
            Self::Red => 3,
        }
    }

    /// How bright, or how red, a color (light, red, blue) is.
    fn level(self, color: [f64; 3]) -> f64 {
        match (self, rgb(color)) {
            (Self::Light, _) => color[0],
            (Self::Red, [red, green, blue]) => red - (green + blue) / 2.0,
        }
    }

    /// Where a run of colors (light, red, blue) turns.
    fn turns(self, colors: &[[f64; 3]]) -> Vec<usize> {
        let all = 0..colors.len();
        match self {
            Self::Light => {
                let mut turns = LightTurns::default();
                (all.filter(|&at| turns.step(colors[at][0]).is_some())).collect()
            }
            Self::Red => {
                let mut turns = RedTurns::default();
                (all.filter(|&at| turns.step(rgb(colors[at])).is_some())).collect()
            }
        }
    }
}

/// One stretch of frames that flashes, in ticks of the frames' clock.
#[derive(Debug, Clone)]
pub(crate) struct Flashes {
    pub kind: Kind,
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
    let mut found = stretches_of(frames, rate, Kind::Light);
    if frames.iter().any(|(_, cells)| cells.has_strong_red()) {
        found.extend(stretches_of(frames, rate, Kind::Red));
        found.sort_by_key(|flash| flash.from);
    }
    let mut out = Vec::new();
    found.into_iter().for_each(|flash| join(&mut out, flash));
    out
}

/// Adds the next stretch, or makes it one with the last when they overlap: the worse of the two
/// speaks for both.
fn join(out: &mut Vec<Flashes>, now: Flashes) {
    let Some(last) = out.last_mut().filter(|last| now.from <= last.to) else {
        out.push(now);
        return;
    };
    let to = last.to.max(now.to);
    if (now.share, now.worst) > (last.share, last.worst) {
        *last = Flashes {
            from: last.from,
            ..now
        };
    }
    last.to = to;
}

/// A patch whose light goes back and forth too often: its left top cell, its cells across and down,
/// and when it turns.
struct Restless {
    corner: (usize, usize),
    size: (usize, usize),
    ticks: Vec<usize>,
}

fn stretches_of(frames: &[(usize, Cells)], rate: f64, kind: Kind) -> Vec<Flashes> {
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
    let ticks_of = |colors: &[[f64; 3]]| -> Vec<usize> {
        let changes = kind.turns(colors);
        changes.into_iter().map(|at| frames[at].0).collect()
    };

    let mut colors = vec![[0.0_f64; 3]; frames.len()];
    let mut cells: Vec<Vec<usize>> = Vec::with_capacity(cols * rows);
    for cell in 0..cols * rows {
        for (color, (_, frame)) in colors.iter_mut().zip(frames) {
            *color = frame.color(cell);
        }
        let ticks = ticks_of(&colors);
        cells.push(if too_many(&ticks) { ticks } else { Vec::new() });
    }
    if cells.iter().filter(|ticks| !ticks.is_empty()).count() < QUARTER.min(cells.len()) {
        return Vec::new();
    }

    // The patches whose light or color goes back and forth too often, and when.
    let sizes = PATCHES.map(|size| (size.0.min(cols), size.1.min(rows)));
    let sums: Vec<Vec<Sums>> = (frames.iter())
        .map(|(_, frame)| {
            (0..kind.reads())
                .map(|k| Sums::of(cols, rows, |cell| frame.color(cell)[k]))
                .collect()
        })
        .collect();
    let mut patches: Vec<Restless> = Vec::new();
    let every = |size| corners(cols, rows, size).map(move |corner| (corner, size));
    for (corner, size) in sizes.into_iter().flat_map(every) {
        for (color, sums) in colors.iter_mut().zip(&sums) {
            for (one, sum) in color.iter_mut().zip(sums) {
                *one = sum.block(corner, size) / (size.0 * size.1) as f64;
            }
        }
        let ticks = ticks_of(&colors);
        if too_many(&ticks) {
            patches.push(Restless {
                corner,
                size,
                ticks,
            });
        }
    }

    // Each second that starts with a change: what flashes together in it.
    let mut starts: Vec<usize> = patches
        .iter()
        .flat_map(|patch| &patch.ticks)
        .copied()
        .collect();
    starts.sort_unstable();
    starts.dedup();
    let block = (BLOCK.0.min(cols), BLOCK.1.min(rows));
    let mut out: Vec<Flashes> = Vec::new();
    for from in starts {
        let end = from + second;
        let mut lit = vec![false; cols * rows];
        let (mut worst, mut to) = (0, from);
        for patch in &patches {
            let ((left, top), size, ticks) = (patch.corner, patch.size, &patch.ticks);
            let count = held(ticks, from, end);
            if count < TOO_MANY {
                continue;
            }
            worst = worst.max(count / 2);
            to = to.max(ticks[ticks.partition_point(|&at| at <= end) - 1]);
            for y in top..top + size.1 {
                for x in left..left + size.0 {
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
            kind,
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
        join(&mut out, now);
    }
    out
}

/// How much the light (or the red) goes up and down inside `place` (shares of the picture): every
/// change of each patch in it, added up. Fine texture that moves averages out, as in [`flashes_in`].
pub(crate) fn swing(frames: &[(usize, Cells)], place: [f64; 4], kind: Kind) -> f64 {
    let Some((_, first)) = frames.first() else {
        return 0.0;
    };
    let (cols, rows) = (first.cols, first.rows);
    let at = |share: f64, all: usize| (share * all as f64).round() as usize;
    let (left, top) = (at(place[0], cols), at(place[1], rows));
    let (right, bottom) = (at(place[2], cols), at(place[3], rows));
    let (wide, high) = (right.saturating_sub(left), bottom.saturating_sub(top));
    let every = |(w, h): (usize, usize)| {
        let size = (w.min(wide), h.min(high));
        corners(wide, high, size).map(move |(x, y)| ((left + x, top + y), size))
    };
    let sums: Vec<Sums> = (frames.iter())
        .map(|(_, frame)| Sums::of(cols, rows, |cell| kind.level(frame.color(cell))))
        .collect();
    (PATCHES.into_iter().flat_map(every))
        .map(|(corner, size)| {
            (sums.windows(2))
                .map(|two| (two[1].block(corner, size) - two[0].block(corner, size)).abs())
                .sum::<f64>()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 72 pictures at 30 a second, 512 x 288, each pixel's color from `color(tick, x, y)`.
    fn read_colors(color: impl Fn(usize, usize, usize) -> [u8; 3]) -> Vec<Flashes> {
        let frames: Vec<(usize, Cells)> = (0..72)
            .map(|tick| {
                let mut frame = RgbaFrame::solid(512, 288, [0, 0, 0, 255]);
                for (at, p) in frame.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    p[..3].copy_from_slice(&color(tick, at % 512, at / 512));
                }
                (tick, Cells::of(&frame))
            })
            .collect();
        flashes_in(&frames, 30.0)
    }

    /// The same with a gray of `level(tick, x, y)`.
    fn read(level: impl Fn(usize, usize, usize) -> u8) -> Vec<Flashes> {
        read_colors(|tick, x, y| [level(tick, x, y); 3])
    }

    #[test]
    fn strong_red_flashes_at_the_same_brightness() {
        // Red and a gray just as bright, changing places every `hold` pictures.
        let blink = |hold: usize, red: [u8; 3], gray: u8| {
            read_colors(move |tick, _, _| match tick / hold % 2 {
                0 => [gray; 3],
                _ => red,
            })
        };
        let found = blink(3, [255, 0, 0], 127);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].worst, found[0].share), (5, 1.0));
        assert!(blink(8, [255, 0, 0], 127).is_empty(), "2 a second");
        // Neither a dull red nor a blue is a red flash.
        assert!(blink(3, [200, 110, 110], 133).is_empty(), "a dull red");
        assert!(blink(3, [0, 0, 255], 76).is_empty(), "blue");
        // A red part under a quarter of a block is too small.
        let lamp = |tick: usize, x: usize, y: usize| match tick / 3 % 2 {
            1 if x < 50 && y < 50 => [255, 0, 0],
            _ => [127; 3],
        };
        assert!(read_colors(lamp).is_empty(), "a small red lamp");
        // Black and red change brightness too: one stretch, not two.
        assert_eq!(blink(3, [255, 0, 0], 0).len(), 1);
    }

    #[test]
    fn stripes_that_rush_past_flash_whatever_their_width() {
        // Black and white, 8 pairs a second past each place, by the width of a pair in a picture
        // 1920 px wide. Each of these (nearly) fits a whole number of times into one of the patches.
        let worst = |pair: f64, across: bool| {
            let pair = pair * 512.0 / 1920.0;
            let found = read(|tick, x, y| {
                let along = if across { x } else { y } as f64;
                let at = along + 0.5 + tick as f64 * pair * 8.0 / 30.0;
                u8::from((at / pair).fract() < 0.5) * 255
            });
            found.iter().map(|flash| flash.worst).max()
        };
        assert_eq!(worst(110.0, true), Some(8));
        assert_eq!(worst(240.0, false), Some(8));
        assert_eq!(worst(320.0, true), Some(8));
        assert_eq!(worst(320.0, false), Some(8));
        assert_eq!(worst(40.0, true), None, "fine texture");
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
            swing(&frames, [0.25, 0.0, 0.75, 1.0], Kind::Light)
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
