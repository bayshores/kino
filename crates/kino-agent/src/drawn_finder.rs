//! Finds a drawn figure: a model trained on drawn characters looks at each frame ten times (whole
//! at three sizes, then close to the figure with two amounts of room, each also mirrored), and
//! every look is a vote on which pixels are the figure.
//!
//! The model is RTMDet-Ins as trained by dreMaz (AnimeInstanceSegmentation, MIT); how its answers
//! become shapes follows MMDetection's `rtmdet_ins_head.py` (Apache-2.0). See THIRD_PARTY_NOTICES.

use std::path::Path;

use rayon::prelude::*;

use crate::core_model::{Area, Halves, Model, scaled};
use crate::cutout_pick::{pack, unpack};

/// Six looks at the whole picture, then four at the part around the figure.
pub(crate) const LOOKS: usize = 10;
const WHOLE_SIDES: [usize; 3] = [512, 640, 800];
const CLOSE_SIDE: usize = 640;
/// How much wider than the figure the close looks are.
const CLOSE_ROOM: [f64; 2] = [1.25, 1.8];
const SURE: f32 = 0.2;
/// A weak answer counts too when it looks like the figure the other looks saw.
const HARDLY: f32 = 0.03;
/// Two boxes that overlap this much are the same figure.
const SAME_BOX: f32 = 0.6;
const MOST_FIGURES: usize = 20;
/// The color around a picture that does not fill the square, as in training.
const AROUND: u8 = 114;
/// The model gives one row of numbers per place it looked at: how sure it is, how far the figure's
/// box reaches in four directions, and the weights of a tiny network that draws its shape.
const ROW: usize = 174;
/// Shapes come out at an eighth of the square's size, from eight pictures of features.
const CELL: usize = 8;
/// Every fourth pixel both ways is enough to say how much two shapes share.
const SPARSE: usize = 4;

type Size = (usize, usize);

/// What the looks at one frame saw: for each, how sure it is of every pixel (packed), or nothing
/// when it did not see the figure.
#[derive(Default)]
pub(crate) struct Votes(pub [Option<Vec<u8>>; LOOKS]);

impl Votes {
    /// The mean of the looks that `count` picks and that saw the figure, 0 to 1.
    pub fn mean(&self, count: impl Fn(usize) -> bool) -> Option<Vec<f32>> {
        let seen: Vec<&Vec<u8>> = (self.0.iter().enumerate())
            .filter(|(look, _)| count(*look))
            .filter_map(|(_, seen)| seen.as_ref())
            .collect();
        let mut sums: Vec<u16> = Vec::new();
        let mut one = Vec::new();
        for look in &seen {
            unpack(look, &mut one);
            sums.resize(one.len(), 0);
            for (sum, value) in sums.iter_mut().zip(&one) {
                *sum += u16::from(*value);
            }
        }
        let all = seen.len() as f32 * 255.0;
        (!seen.is_empty()).then(|| sums.iter().map(|sum| f32::from(*sum) / all).collect())
    }
}

/// Every fourth pixel both ways of a shape, and how many of those are on.
struct Sparse(Vec<bool>, usize);

impl Sparse {
    fn of((w, h): Size, on: impl Fn(usize, usize) -> bool) -> Self {
        let rows = (0..h).step_by(SPARSE);
        let mask: Vec<bool> = rows
            .flat_map(|y| (0..w).step_by(SPARSE).map(move |x| (x, y)))
            .map(|(x, y)| on(x, y))
            .collect();
        let count = mask.iter().filter(|on| **on).count();
        Self(mask, count)
    }

    fn shared(&self, other: &Self) -> f64 {
        (self.0.iter().zip(&other.0))
            .filter(|(a, b)| **a && **b)
            .count() as f64
    }

    /// How much the two share of all that they cover together.
    fn alike(&self, other: &Self) -> f64 {
        let shared = self.shared(other);
        shared / ((self.1 + other.1) as f64 - shared).max(1.0)
    }

    fn share_in(&self, other: &Self) -> f64 {
        self.shared(other) / self.1.max(1) as f64
    }
}

/// One look: an area of the picture at one working size.
struct Look<'a> {
    picture: &'a [u8],
    full: Size,
    small: Size,
    area: Area,
    side: usize,
}

impl Look<'_> {
    /// The square the model sees, and the same one mirrored.
    fn squares(&self) -> Vec<u8> {
        let row = self.side * 4;
        let mut both = vec![AROUND; 2 * self.side * row];
        let (plain, mirrored) = both.split_at_mut(self.side * row);
        let to = self.area.fitted(self.side);
        scaled::<4>(self.picture, self.full.0, self.area, to, plain, self.side);
        for (plain, mirrored) in plain.chunks_exact(row).zip(mirrored.chunks_exact_mut(row)) {
            mirrored[..to.0 * 4].copy_from_slice(&plain[..to.0 * 4]);
            mirrored[..to.0 * 4].as_chunks_mut::<4>().0.reverse();
        }
        both
    }

    /// Where in a shape's cells each pixel of the small picture lies.
    fn spots(&self, mirrored: bool) -> Spots {
        let to = self.area.fitted(self.side);
        let along = |from: usize, until: usize, content: usize, scale: f64, small: usize, turn| {
            let middle = |i: usize| (i as f64 + 0.5) * scale;
            let inside = |i: &usize| (from as f64..until as f64).contains(&middle(*i));
            let first = (0..small).find(inside).unwrap_or(small);
            let spots = (first..small).take_while(inside).map(|i| {
                let share = (middle(i) - from as f64) / (until - from) as f64;
                let share = if turn { 1.0 - share } else { share };
                let last = (self.side / CELL - 1) as f64;
                let at = (share * content as f64 / CELL as f64 - 0.5).clamp(0.0, last);
                let one = at as usize;
                (one, (one + 1).min(last as usize), at.fract() as f32)
            });
            (first, spots.collect())
        };
        let Area { x0, y0, x1, y1 } = self.area;
        let scale = |full: usize, small: usize| full as f64 / small as f64;
        let (full, small) = (self.full, self.small);
        let across = along(x0, x1, to.0, scale(full.0, small.0), small.0, mirrored);
        let down = along(y0, y1, to.1, scale(full.1, small.1), small.1, false);
        Spots {
            cells: self.side / CELL,
            across,
            down,
        }
    }
}

/// The first pixel inside a look, and for it and the ones after it the two cells beside it and how
/// near it is to the second one.
type Along = (usize, Vec<(usize, usize, f32)>);

struct Spots {
    cells: usize,
    across: Along,
    down: Along,
}

impl Spots {
    /// A shape's value at a pixel of the small picture; far below 0 outside the look.
    fn at(&self, shape: &[f32], x: usize, y: usize) -> f32 {
        let spot = |along: &Along, i: usize| Some(*along.1.get(i.checked_sub(along.0)?)?);
        let (Some((x0, x1, right)), Some((y0, y1, low))) =
            (spot(&self.across, x), spot(&self.down, y))
        else {
            return f32::MIN;
        };
        let row = |y: usize| {
            let row = &shape[y * self.cells..(y + 1) * self.cells];
            row[x0] + (row[x1] - row[x0]) * right
        };
        let top = row(y0);
        top + (row(y1) - top) * low
    }
}

pub(crate) struct Finder {
    model: Model,
    /// The figure as the looks at the whole picture last saw it.
    last: Option<Sparse>,
}

/// What the model said about one look and its mirror.
struct Answer<'a> {
    look: Look<'a>,
    features: Vec<f32>,
    figures: Halves,
}

impl Finder {
    pub fn open(helper: &Path, package: &Path) -> Result<Self, String> {
        let model = Model::open(helper, package)?;
        Ok(Self { model, last: None })
    }

    /// Another shot starts: its figure is another one.
    pub fn forget(&mut self) {
        self.last = None;
    }

    fn ask<'a>(&mut self, look: Look<'a>) -> Result<Answer<'a>, String> {
        let [features, figures] = self.model.ask(look.side, &look.squares())?;
        Ok(Answer {
            look,
            features: features.floats(),
            figures,
        })
    }

    /// How sure the model is that a drawn figure is in the picture, 0 to 1.
    pub fn sure(&mut self, picture: &[u8], full: Size) -> Result<f32, String> {
        let look = Look {
            picture,
            full,
            small: full,
            area: Area::whole(full),
            side: CLOSE_SIDE,
        };
        let figures = self.ask(look)?.figures;
        let rows = figures.len() / ROW / 2;
        Ok((0..rows)
            .map(|row| figures.at(row * ROW))
            .fold(0.0, f32::max))
    }

    /// The votes on a frame, at the `small` size. `shape` is the figure as kino found it, at that
    /// size: only what matches it counts, so other figures in the picture are left out.
    pub fn votes(
        &mut self,
        picture: &[u8],
        full: Size,
        shape: &[u8],
        small: Size,
    ) -> Result<Votes, String> {
        let kino = Sparse::of(small, |x, y| shape[y * small.0 + x] > 127);
        let look = |area: Area, side: usize| Look {
            picture,
            full,
            small,
            area,
            side,
        };
        let mut votes = Votes::default();
        let mut answers = Vec::new();
        for (n, side) in WHOLE_SIDES.into_iter().enumerate() {
            let counts = |one: &Sparse| {
                one.alike(&kino) > 0.5
                    || (one.share_in(&kino) > 0.75 && one.1 as f64 > 0.03 * kino.1 as f64)
            };
            let answer = self.ask(look(Area::whole(full), side))?;
            for mirrored in 0..2 {
                votes.0[2 * n + mirrored] = answer.figure(mirrored, counts);
            }
            answers.push(answer);
        }
        if let Some(mean) = votes.mean(|_| true) {
            self.last = Some(Sparse::of(small, |x, y| mean[y * small.0 + x] > 0.5));
        }
        if let Some(last) = &self.last {
            for (i, vote) in votes.0[..2 * WHOLE_SIDES.len()].iter_mut().enumerate() {
                if vote.is_none() {
                    *vote = answers[i / 2].weak(i % 2, last);
                }
            }
        }
        // Close to the figure as the first looks saw it.
        let first = votes.mean(|_| true);
        let want = |i: usize| match &first {
            Some(mean) => mean[i] > 0.5,
            None => shape[i] > 127,
        };
        let Some(figure) = Area::around((0..shape.len()).map(want), small.0) else {
            return Ok(votes);
        };
        let wanted = Sparse::of(small, |x, y| want(y * small.0 + x));
        // A close look that sees another shape than the first looks did sees something else: on 19
        // test shots the right ones were at least 0.7 alike (mostly above 0.9), the wrong ones less.
        let least = if first.is_some() { 0.7 } else { 0.5 };
        for (n, room) in CLOSE_ROOM.into_iter().enumerate() {
            let answer = self.ask(look(close(figure, room, full, small), CLOSE_SIDE))?;
            for mirrored in 0..2 {
                votes.0[2 * (WHOLE_SIDES.len() + n) + mirrored] =
                    answer.figure(mirrored, |one| one.alike(&wanted) > least);
            }
        }
        Ok(votes)
    }
}

impl Answer<'_> {
    /// The figures it is at least this sure of, each drawn.
    fn shapes(&self, mirrored: usize, sure: f32) -> Vec<Vec<f32>> {
        let cells = self.look.side / CELL;
        let features = &self.features[mirrored * 8 * cells * cells..][..8 * cells * cells];
        let half = self.figures.len() / 2;
        let rows = mirrored * half..(mirrored + 1) * half;
        (figures_in(&self.figures, rows, cells, sure).par_iter())
            .map(|figure| figure.shape(features, cells))
            .collect()
    }

    fn sparse(&self, shape: &[f32], spots: &Spots) -> Sparse {
        Sparse::of(self.look.small, |x, y| spots.at(shape, x, y) > 0.0)
    }

    /// All that it saw of the figures that `counts` picks.
    fn figure(&self, mirrored: usize, counts: impl Fn(&Sparse) -> bool) -> Option<Vec<u8>> {
        let spots = self.look.spots(mirrored == 1);
        let mut shapes = self.shapes(mirrored, SURE);
        shapes.retain(|shape| counts(&self.sparse(shape, &spots)));
        (!shapes.is_empty()).then(|| self.drawn(&shapes, &spots))
    }

    /// The figure it was not sure of that is most like the one seen before.
    fn weak(&self, mirrored: usize, seen: &Sparse) -> Option<Vec<u8>> {
        let spots = self.look.spots(mirrored == 1);
        let shapes = self.shapes(mirrored, HARDLY).into_iter();
        let (alike, best) = shapes
            .map(|shape| (self.sparse(&shape, &spots).alike(seen), shape))
            .max_by(|a, b| a.0.total_cmp(&b.0))?;
        (alike > 0.6).then(|| self.drawn(&[best], &spots))
    }

    /// Shapes as one plane at the small size, packed.
    fn drawn(&self, shapes: &[Vec<f32>], spots: &Spots) -> Vec<u8> {
        let (w, h) = self.look.small;
        let mut plane = vec![0u8; w * h];
        plane
            .par_chunks_exact_mut(w)
            .enumerate()
            .for_each(|(y, row)| {
                for (x, out) in row.iter_mut().enumerate() {
                    let most = (shapes.iter())
                        .fold(f32::MIN, |most, shape| most.max(spots.at(shape, x, y)));
                    *out = (255.0 / (1.0 + (-most).exp())).round() as u8;
                }
            });
        pack(&plane)
    }
}

/// The square around a figure with some room, cut off at the picture's edges.
fn close(figure: Area, room: f64, full: Size, small: Size) -> Area {
    let scale = [
        full.0 as f64 / small.0 as f64,
        full.1 as f64 / small.1 as f64,
    ];
    let (x0, x1) = (figure.x0 as f64 * scale[0], figure.x1 as f64 * scale[0]);
    let (y0, y1) = (figure.y0 as f64 * scale[1], figure.y1 as f64 * scale[1]);
    let reach = ((x1 - x0).max(y1 - y0) / 2.0).max(full.0.max(full.1) as f64 / 30.0) * room;
    let low = |middle: f64| (middle - reach).max(0.0) as usize / 2 * 2;
    let high = |middle: f64, end: usize| (((middle + reach) as usize) / 2 * 2).min(end);
    let (x, y) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    Area {
        x0: low(x),
        y0: low(y),
        x1: high(x, full.0),
        y1: high(y, full.1),
    }
}

/// A figure the model saw: its box, and where and with which weights its shape is drawn.
struct Figure {
    sides: [f32; 4],
    at: [f32; 2],
    reach: f32,
    weights: Vec<f32>,
}

/// The figures in one of the two pictures that the model is this sure of, the surest first.
fn figures_in(
    figures: &Halves,
    range: std::ops::Range<usize>,
    cells: usize,
    sure: f32,
) -> Vec<Figure> {
    // The rows go through the picture in steps of 8, then 16, then 32 pixels.
    let places = [8, 16, 32].into_iter().flat_map(|step| {
        let across = cells * CELL / step;
        (0..across * across).map(move |i| [i % across * step, i / across * step, step])
    });
    let mut found: Vec<(f32, Figure)> = (range.step_by(ROW).zip(places))
        .filter(|(row, _)| figures.at(*row) > sure)
        .map(|(row, place)| {
            let [x, y, step] = place.map(|v| v as f32);
            let far = |i: usize| figures.at(row + 1 + i);
            let figure = Figure {
                sides: [x - far(0), y - far(1), x + far(2), y + far(3)],
                at: [x, y],
                reach: step * CELL as f32,
                weights: (row + 5..row + ROW).map(|i| figures.at(i)).collect(),
            };
            (figures.at(row), figure)
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut kept: Vec<Figure> = Vec::new();
    for (_, figure) in found {
        if kept.len() < MOST_FIGURES
            && kept
                .iter()
                .all(|k| overlap(&k.sides, &figure.sides) < SAME_BOX)
        {
            kept.push(figure);
        }
    }
    kept
}

/// What two boxes share, of all that they cover together.
fn overlap(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let size = |b: &[f32; 4]| (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0);
    let shared = size(&[
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]);
    shared / (size(a) + size(b) - shared + 1e-6)
}

impl Figure {
    /// Its shape: above 0 where the model says figure, one number a cell. Three small layers run
    /// on every cell: ten numbers in, eight, eight, one out.
    fn shape(&self, features: &[f32], cells: usize) -> Vec<f32> {
        let (weights, biases) = self.weights.split_at(152);
        let layer = |weights: &[f32], biases: &[f32], input: &[f32]| -> [f32; 8] {
            std::array::from_fn(|out| {
                let row = weights.get(out * input.len()..(out + 1) * input.len());
                row.map_or(0.0, |row| {
                    let sum: f32 = row.iter().zip(input).map(|(w, v)| w * v).sum();
                    sum + biases[out]
                })
            })
        };
        let bend = |values: [f32; 8]| values.map(|v| v.max(0.0));
        (0..cells * cells)
            .map(|i| {
                let mut input = [0.0; 10];
                input[0] = (self.at[0] - (i % cells * CELL) as f32) / self.reach;
                input[1] = (self.at[1] - (i / cells * CELL) as f32) / self.reach;
                for (n, input) in input[2..].iter_mut().enumerate() {
                    *input = features[n * cells * cells + i];
                }
                let one = bend(layer(&weights[..80], &biases[..8], &input));
                let two = bend(layer(&weights[80..144], &biases[8..16], &one));
                layer(&weights[144..], &biases[16..], &two)[0]
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_figure_seen_twice_counts_once() {
        // Three rows of the coarsest kind of place, 32 pixels apart in a square of 64: how sure,
        // then how far the box reaches left, up, right and down.
        let cells = 64 / CELL;
        let fine = cells * cells + 16;
        let mut rows = vec![0f32; (fine + 4) * ROW];
        for (place, seen) in [
            (0, [0.5, 0.0, 0.0, 30.0, 30.0]),
            (1, [0.9, 32.0, 0.0, 0.0, 30.0]),
            (2, [0.3, 0.0, 0.0, 30.0, 30.0]),
            (3, [0.1, 0.0, 0.0, 30.0, 30.0]),
        ] {
            let row = (fine + place) * ROW;
            rows[row..row + 5].copy_from_slice(&seen);
        }
        let figures = Halves::of(&rows);
        let found = figures_in(&figures, 0..rows.len(), cells, SURE);
        let boxes: Vec<[f32; 4]> = found.iter().map(|figure| figure.sides).collect();
        assert_eq!(boxes, [[0.0, 0.0, 32.0, 30.0], [0.0, 32.0, 30.0, 62.0]]);
        assert_eq!(found[0].weights.len(), ROW - 5);
    }

    #[test]
    fn only_the_looks_that_saw_the_figure_vote() {
        let mut votes = Votes::default();
        votes.0[0] = Some(pack(&[255, 0]));
        votes.0[3] = Some(pack(&[255, 255]));
        votes.0[4] = Some(pack(&[0, 0]));
        assert_eq!(votes.mean(|look| look != 4), Some(vec![1.0, 0.5]));
        assert_eq!(votes.mean(|look| look == 1), None);
    }
}
