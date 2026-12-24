//! One steady rough shape of a drawn figure for a whole shot, from the finder's votes on each
//! frame and the shape kino found. A frame's neighbors vote too, moved along with the picture;
//! then colors and whole parts settle what is still unsure. Everything here works on small
//! pictures (`SMALL` on the long side).

use std::collections::VecDeque;
use std::sync::LazyLock;

use kino_platform::optical_flow::OpticalFlowField;
use kino_platform::patch_flow::patch_flow;
use rayon::prelude::*;

use crate::cutout_matte::{box_blur, luma_from_bgra};
use crate::drawn_finder::{LOOKS, Votes};
use crate::mask_parts::{Parts, narrow, widen};

/// The long side of the small pictures.
pub(crate) const SMALL: usize = 960;
/// How many frames are weighed together, and how many of those only help the ones before them.
const WINDOW: usize = 64;
const AHEAD: usize = 24;
/// What the finder's votes count next to the shape kino found.
const VOTES: f32 = 0.6;
/// How much of a vote is left one frame further.
const KEEP: f32 = 0.95;
/// Sums of votes are kept as whole numbers of this size (they stay below 1 / (1 - KEEP)).
const FINE: f32 = 3000.0;
/// Surely the figure, and surely not, once the neighbors have voted.
const SURE: f32 = 0.72;
const UNSURE: f32 = 0.3;

/// Parts are told apart where the bridge between them is thinner than two of these (5.5 joined a
/// ribbon to the hair behind it; 6 to 9 all keep them apart).
const WIDE: f64 = 7.0;
/// How much more than half of the votes a part needs that kino's shape has nothing of: the finder
/// alone also takes a wall along (0.51 to 0.54 there, 0.58 for a sleeve that kino missed).
const ALONE: f32 = 0.05;

type Size = (usize, usize);

/// Where each pixel was (or will be) in the frame beside this one, and how much its votes count
/// there: nothing where the moved picture does not match.
struct Motion {
    flow: OpticalFlowField,
    alike: Vec<u8>,
}

struct Frame {
    votes: Votes,
    /// The shape kino found.
    shape: Vec<u8>,
    colors: Vec<u16>,
    back: Option<Motion>,
    ahead: Option<Motion>,
}

/// A frame that is ready.
pub(crate) struct Settled {
    /// The rough shape; none when no drawn figure was seen anywhere near this frame.
    pub shape: Option<Vec<u8>>,
    /// The shape kino found.
    pub kino: Vec<u8>,
}

/// Votes so far: their sum and their weight at every pixel.
#[derive(Clone)]
struct Tally {
    sum: Vec<f32>,
    weight: Vec<f32>,
}

/// One shot's frames on their way through.
pub(crate) struct Shapes {
    size: Size,
    last: Option<(Vec<u8>, Vec<u8>)>,
    waiting: VecDeque<Frame>,
    tally: Tally,
    counts: [Vec<f32>; 2],
    /// The parts that were decided as one in the last frame that went out.
    decided: Option<Vec<f32>>,
}

/// What two frames beside each other say about each other's pixels.
pub(crate) struct Pair {
    small: Vec<u8>,
    gray: Vec<u8>,
    back: Option<Motion>,
    ahead: Option<Motion>,
}

impl Shapes {
    pub fn new(size: Size) -> Self {
        let none = vec![0.0; size.0 * size.1];
        Self {
            size,
            last: None,
            waiting: VecDeque::new(),
            tally: Tally {
                sum: none.clone(),
                weight: none,
            },
            counts: [vec![0.0; BINS.pow(3)], vec![0.0; BINS.pow(3)]],
            decided: None,
        }
    }

    /// How the picture moved since the last frame, both ways.
    pub fn compare(&self, small: Vec<u8>) -> Pair {
        let gray = luma_from_bgra(&small);
        let (back, ahead) = match &self.last {
            None => (None, None),
            Some((before, gray_before)) => {
                let size = self.size;
                let (back, ahead) = rayon::join(
                    || motion((&small, &gray), (before, gray_before), size),
                    || motion((before, gray_before), (&small, &gray), size),
                );
                (Some(back), Some(ahead))
            }
        };
        Pair {
            small,
            gray,
            back,
            ahead,
        }
    }

    pub fn push(&mut self, pair: Pair, shape: Vec<u8>, votes: Votes) {
        if let Some(before) = self.waiting.back_mut() {
            before.ahead = pair.ahead;
        }
        self.waiting.push_back(Frame {
            votes,
            shape,
            colors: colors(&pair.small),
            back: pair.back,
            ahead: None,
        });
        self.last = Some((pair.small, pair.gray));
    }

    /// The frames that are ready (all of them when the shot is over).
    pub fn settle(&mut self, over: bool) -> Vec<Settled> {
        let all = self.waiting.len();
        let out = match (over, all >= WINDOW) {
            (true, _) => all,
            (false, true) => WINDOW - AHEAD,
            (false, false) => return Vec::new(),
        };
        // A look counts when it saw the figure in at least half of the frames.
        let steady: Vec<bool> = (0..LOOKS)
            .map(|look| {
                let seen = self.waiting.iter().filter(|f| f.votes.0[look].is_some());
                2 * seen.count() >= all
            })
            .collect();
        let mixed = |frame: &Frame| {
            let mut mean = frame.votes.mean(|look| steady[look])?;
            for (mean, shape) in mean.iter_mut().zip(&frame.shape) {
                *mean = VOTES * *mean + (1.0 - VOTES) * f32::from(*shape) / 255.0;
            }
            Some(mean)
        };
        let shapes = match self.carry(out, mixed) {
            None => vec![None; out],
            Some(voted) => {
                let tinted = self.tint(out, &voted);
                let whole = self.decide(out, &tinted);
                (whole.into_par_iter())
                    .zip(voted.par_iter().zip(&tinted))
                    .map(|(whole, (voted, tinted))| Some(attached(whole, voted, tinted, self.size)))
                    .collect()
            }
        };
        (shapes.into_iter().zip(self.waiting.drain(..out)))
            .map(|(shape, frame)| Settled {
                shape,
                kino: frame.shape,
            })
            .collect()
    }

    /// Each frame's own vote with those of the frames before and after it, moved along with the
    /// picture. None when there is no vote at all.
    fn carry(
        &mut self,
        out: usize,
        mixed: impl Fn(&Frame) -> Option<Vec<f32>>,
    ) -> Option<Vec<Vec<u8>>> {
        let size = self.size;
        let any = self.tally.weight.iter().any(|w| *w > 0.0);
        let mut tally = self.tally.clone();
        let mut before: Vec<Vec<[u16; 2]>> = Vec::new();
        let mut voted = any;
        for (i, frame) in self.waiting.iter().enumerate() {
            if let Some(motion) = &frame.back {
                tally = tally.moved(motion, size);
            }
            before.push(tally.kept());
            if let Some(mix) = mixed(frame) {
                voted = true;
                tally.add(&mix);
            }
            if i + 1 == out {
                self.tally = tally.clone();
            }
        }
        if !voted {
            return None;
        }
        let none = vec![0.0; size.0 * size.1];
        let mut tally = Tally {
            sum: none.clone(),
            weight: none,
        };
        let mut means = Vec::new();
        for (frame, before) in self.waiting.iter().zip(before).rev() {
            if let Some(motion) = &frame.ahead {
                tally = tally.moved(motion, size);
            }
            if let Some(mix) = mixed(frame) {
                tally.add(&mix);
            }
            means.push(tally.mean_with(&before));
        }
        means.reverse();
        Some(means)
    }

    /// Unsure pixels lean to where their color is found: in the sure figure, or outside it.
    fn tint(&mut self, out: usize, voted: &[Vec<u8>]) -> Vec<Vec<u8>> {
        const FIGURE: u8 = (0.75 * 255.0) as u8;
        const REST: u8 = (0.12 * 255.0) as u8;
        let mut counts = self.counts.clone();
        for (i, (frame, voted)) in self.waiting.iter().zip(voted).enumerate() {
            for (color, vote) in frame.colors.iter().zip(voted) {
                let bin = usize::from(color & !DARK);
                counts[0][bin] += f32::from(u8::from(*vote > FIGURE));
                counts[1][bin] += f32::from(u8::from(*vote <= REST));
            }
            if i + 1 == out {
                self.counts = counts.clone();
            }
        }
        let [figure, rest] = counts.map(smooth_counts);
        let like: Vec<f32> = (figure.iter().zip(&rest))
            .map(|(f, r)| if f + r > 2e-6 { f / (f + r) } else { 0.5 })
            .collect();
        let (w, h) = self.size;
        (self.waiting.par_iter().zip(voted))
            .map(|(frame, voted)| {
                // Dark lines are drawn on everything: their color says little.
                let mut lean: Vec<f32> = (frame.colors.iter())
                    .map(|color| {
                        let counts = if color & DARK == 0 { 1.0 } else { 0.15 };
                        (like[usize::from(color & !DARK)] - 0.5) * counts
                    })
                    .collect();
                box_blur(&mut lean, &mut vec![0.0; w * h], w, h, 5);
                (voted.iter().zip(&lean))
                    .map(|(vote, lean)| {
                        let vote = f32::from(*vote) / 255.0;
                        let up = ((vote - 0.2) / 0.12).clamp(0.0, 1.0);
                        let down = ((0.8 - vote) / 0.12).clamp(0.0, 1.0);
                        byte(vote + 0.4 * lean * up * down)
                    })
                    .collect()
            })
            .collect()
    }

    /// A wide part that the votes are unsure about goes in or out as one, through all the frames
    /// it is in. One that is bigger than the sure figure is several things and stays as it is.
    fn decide(&mut self, out: usize, tinted: &[Vec<u8>]) -> Vec<Vec<f32>> {
        let (w, h) = self.size;
        let (low, high) = (UNSURE * 255.0, SURE * 255.0);
        let first = usize::from(self.decided.is_some());
        let mut wide: Vec<bool> = match &self.decided {
            Some(decided) => decided.iter().map(|v| *v > 0.0).collect(),
            None => Vec::new(),
        };
        let found: Vec<Vec<bool>> = (tinted.par_iter())
            .map(|tinted| {
                let unsure = |v: &u8| f32::from(*v) > low && f32::from(*v) < high;
                let band: Vec<bool> = tinted.iter().map(unsure).collect();
                let mut wide = widen(&narrow(&band, w, h, WIDE), w, h, WIDE);
                wide = widen(&wide, w, h, 2.3);
                wide.iter_mut()
                    .zip(&band)
                    .for_each(|(wide, on)| *wide &= on);
                wide
            })
            .collect();
        wide.extend(found.into_iter().flatten());
        let parts = Parts::find(&wide, w, h);
        let sure = |v: &&u8| f32::from(**v) > high;
        let figure: usize = tinted.iter().map(|t| t.iter().filter(sure).count()).sum();
        let mean = |of: &dyn Fn(usize) -> f32| {
            parts.means(|i| i.checked_sub(first * w * h).map_or(0.0, of) / 255.0)
        };
        let votes = mean(&|i| f32::from(tinted[i / (w * h)][i % (w * h)]));
        let kino = mean(&|i| f32::from(self.waiting[i / (w * h)].shape[i % (w * h)]));
        let mut values: Vec<Option<f32>> = (votes.iter().zip(&kino).zip(&parts.sizes))
            .map(|((votes, kino), size)| {
                let least = 0.5 + ALONE * (1.0 - kino);
                (*size < figure).then(|| ((votes - least) * 4.0 + 0.5).clamp(0.1, 0.9))
            })
            .collect();
        // What was decided in the frames that went out stays so.
        if let Some(decided) = &self.decided {
            for run in parts.runs.iter().take_while(|run| run.start < w * h) {
                values[run.part] = Some(decided[run.start]);
            }
        }
        let mut whole: Vec<Vec<f32>> = (tinted.iter())
            .map(|t| t.iter().map(|v| f32::from(*v) / 255.0).collect())
            .collect();
        let mut decided = vec![0.0; w * h];
        for run in &parts.runs {
            let (Some(value), Some(start)) =
                (values[run.part], run.start.checked_sub(first * w * h))
            else {
                continue;
            };
            let (frame, start) = (start / (w * h), start % (w * h));
            let pixels = start..start + run.end - run.start;
            whole[frame][pixels.clone()].fill(value);
            if frame + 1 == out {
                decided[pixels].fill(value);
            }
        }
        self.decided = Some(decided);
        whole.truncate(out);
        whole
    }
}

fn byte(value: f32) -> u8 {
    (value * 255.0).round() as u8
}

impl Tally {
    fn add(&mut self, mix: &[f32]) {
        for ((sum, weight), mix) in self.sum.iter_mut().zip(&mut self.weight).zip(mix) {
            *sum += mix;
            *weight += 1.0;
        }
    }

    /// Small enough to keep for every frame of the window.
    fn kept(&self) -> Vec<[u16; 2]> {
        (self.sum.iter().zip(&self.weight))
            .map(|(sum, weight)| [(sum * FINE) as u16, (weight * FINE) as u16])
            .collect()
    }

    fn mean_with(&self, kept: &[[u16; 2]]) -> Vec<u8> {
        (self.sum.iter().zip(&self.weight).zip(kept))
            .map(|((sum, weight), kept)| {
                let sum = sum + f32::from(kept[0]) / FINE;
                byte(sum / (weight + f32::from(kept[1]) / FINE).max(1e-3))
            })
            .collect()
    }

    /// The votes where the picture is one frame on, worth less the less the pictures match.
    fn moved(&self, motion: &Motion, size: Size) -> Self {
        let (w, h) = size;
        let mut both = vec![[0f32; 2]; w * h];
        (both.par_chunks_exact_mut(w).enumerate()).for_each(|(y, row)| {
            for (x, out) in row.iter_mut().enumerate() {
                let worth = f32::from(motion.alike[y * w + x]) / 255.0;
                if worth > 0.0 {
                    let spot = Spot::of(&motion.flow, x, y, size);
                    let at = |values: &[f32]| spot.mean(|i| values[i]) * worth;
                    *out = [at(&self.sum), at(&self.weight)];
                }
            }
        });
        Self {
            sum: both.iter().map(|b| b[0]).collect(),
            weight: both.iter().map(|b| b[1]).collect(),
        }
    }
}

/// The four pixels around the place a pixel moved to, and how near it is to the later ones.
struct Spot {
    at: [usize; 4],
    right: f32,
    low: f32,
}

impl Spot {
    fn of(flow: &OpticalFlowField, x: usize, y: usize, (w, h): Size) -> Self {
        // The flow is half as large as the small picture, and so are its steps.
        let middle = |v: usize| (v as f32 + 0.5) / 2.0 - 0.5;
        let (vx, vy) = flow.sample_bilinear(middle(x), middle(y));
        let to_x = (x as f32 + 2.0 * vx).clamp(0.0, (w - 1) as f32);
        let to_y = (y as f32 + 2.0 * vy).clamp(0.0, (h - 1) as f32);
        let (x0, y0) = (to_x as usize, to_y as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        Self {
            at: [y0 * w + x0, y0 * w + x1, y1 * w + x0, y1 * w + x1],
            right: to_x.fract(),
            low: to_y.fract(),
        }
    }

    fn mean(&self, value: impl Fn(usize) -> f32) -> f32 {
        let [a, b, c, d] = self.at.map(value);
        let (top, bottom) = (a + (b - a) * self.right, c + (d - c) * self.right);
        top + (bottom - top) * self.low
    }
}

/// How one picture (with its gray copy) moved to get to the other.
fn motion(here: (&[u8], &[u8]), there: (&[u8], &[u8]), size: Size) -> Motion {
    let (w, h) = size;
    let flow = patch_flow(here.1, there.1, w, h);
    let mut off = vec![0f32; w * h];
    (off.par_chunks_exact_mut(w).enumerate()).for_each(|(y, row)| {
        for (x, off) in row.iter_mut().enumerate() {
            let spot = Spot::of(&flow, x, y, size);
            let gap = |c: usize| {
                let moved = spot.mean(|i| f32::from(there.0[4 * i + c]));
                (moved - f32::from(here.0[4 * (y * w + x) + c])).abs()
            };
            *off = (gap(0) + gap(1) + gap(2)) / 3.0;
        }
    });
    box_blur(&mut off, &mut vec![0.0; w * h], w, h, 4);
    let alike = |off: &f32| byte(KEEP * (1.5 - off / 12.0).clamp(0.0, 1.0));
    Motion {
        flow,
        alike: off.iter().map(alike).collect(),
    }
}

/// Colors are counted in this many steps of lightness, green to red and blue to yellow (CIELAB).
const BINS: usize = 32;
/// Set on the bin of a pixel that is nearly black.
const DARK: u16 = 1 << 15;

/// The bin of every color, for six bits of blue, green and red.
static BIN: LazyLock<Vec<u16>> = LazyLock::new(|| {
    let light = |v: usize| {
        let v = (v * 4 + 2) as f32 / 255.0;
        if v > 0.04045 {
            ((v + 0.055) / 1.055).powf(2.4)
        } else {
            v / 12.92
        }
    };
    let bend = |v: f32| {
        if v > 0.008856 {
            v.cbrt()
        } else {
            7.787 * v + 16.0 / 116.0
        }
    };
    (0..1 << 18)
        .map(|i| {
            let [b, g, r] = [i >> 12, i >> 6 & 63, i & 63].map(light);
            let x = bend((0.412453 * r + 0.357580 * g + 0.180423 * b) / 0.950456);
            let y = bend(0.212671 * r + 0.715160 * g + 0.072169 * b);
            let z = bend((0.019334 * r + 0.119193 * g + 0.950227 * b) / 1.088754);
            let lightness = (116.0 * y - 16.0) * 2.55;
            let bins = [lightness, 500.0 * (x - y) + 128.0, 200.0 * (y - z) + 128.0]
                .map(|v| (v.clamp(0.0, 255.0) as usize * BINS / 256) as u16);
            let bin = (bins[0] * BINS as u16 + bins[1]) * BINS as u16 + bins[2];
            if lightness < 50.0 { bin | DARK } else { bin }
        })
        .collect()
});

fn colors(small: &[u8]) -> Vec<u16> {
    (small.as_chunks::<4>().0.iter())
        .map(|p| {
            let six = |v: u8| usize::from(v >> 2);
            BIN[six(p[0]) << 12 | six(p[1]) << 6 | six(p[2])]
        })
        .collect()
}

/// Counts of colors as shares of all, a little of each going to the colors beside it.
fn smooth_counts(mut counts: Vec<f32>) -> Vec<f32> {
    for (step, wide) in [(BINS * BINS, 1.2f32), (BINS, 0.7), (1, 0.7)] {
        let reach = (4.0 * wide + 0.5) as isize;
        let share = |d: isize| (-0.5 * (d as f32 / wide).powi(2)).exp();
        let all: f32 = (-reach..=reach).map(share).sum();
        let bin = |i: usize, d: isize| {
            let at = (i / step % BINS) as isize;
            // Past the first and last bin it starts to go back.
            let to = (at + d).rem_euclid(2 * BINS as isize);
            let to = to.min(2 * BINS as isize - 1 - to);
            (i as isize + (to - at) * step as isize) as usize
        };
        counts = (0..counts.len())
            .map(|i| {
                (-reach..=reach)
                    .map(|d| counts[bin(i, d)] * share(d))
                    .sum::<f32>()
                    / all
            })
            .collect();
    }
    let all: f32 = counts.iter().sum::<f32>() + 1e-6;
    counts.iter_mut().for_each(|c| *c /= all);
    counts
}

/// An unsure part stays when the sure figure holds it, or when votes and color together are
/// clearly for it. Thin weak strokes go.
fn attached(mut whole: Vec<f32>, voted: &[u8], tinted: &[u8], (w, h): Size) -> Vec<u8> {
    let sure = |v: u8| f32::from(v) > SURE * 255.0;
    let core: Vec<bool> = voted.iter().map(|v| sure(*v)).collect();
    let new: Vec<bool> = (whole.iter().zip(&core))
        .map(|(v, core)| *v > 0.5 && !core)
        .collect();
    let parts = Parts::find(&new, w, h);
    if !parts.sizes.is_empty() {
        let near = widen(&core, w, h, 2.3);
        // Of each part's edge pixels: all of them, and those the sure figure touches.
        let mut rims = vec![[0usize; 2]; parts.sizes.len()];
        for run in &parts.runs {
            for i in run.start..run.end {
                let (x, y) = (i % w, i / w);
                let inside = (x > 0 && new[i - 1])
                    && (x + 1 < w && new[i + 1])
                    && (y > 0 && new[i - w])
                    && (y + 1 < h && new[i + w]);
                if !inside {
                    rims[run.part][0] += 1;
                    rims[run.part][1] += usize::from(near[i]);
                }
            }
        }
        let means = parts.means(|i| f32::from(tinted[i]) / 255.0);
        let loose = |part: usize| (rims[part][1] as f32) < 0.18 * rims[part][0] as f32;
        parts.paint(&mut whole, |part| {
            (loose(part) && means[part] < 0.57).then_some(0.1)
        });
    }
    let on: Vec<bool> = whole.iter().map(|v| *v > 0.5).collect();
    let body = widen(&widen(&narrow(&on, w, h, 3.3), w, h, 3.3), w, h, 2.3);
    (whole.iter().zip(&on).zip(&body))
        .map(|((v, on), body)| {
            let v = if *on && !body && *v < 0.64 { 0.2 } else { *v };
            byte(((v - 0.5) * 3.0 + 0.5).clamp(0.0, 1.0))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cutout_pick::pack;

    #[test]
    fn frames_beside_each_other_mend_a_shape_that_lost_a_part() {
        let size @ (w, h) = (160, 96);
        // An orange figure on blue goes right by two pixels a frame.
        let on = |frame: usize, i: usize| {
            let (x, y) = (i % w, i / w);
            (40 + 2 * frame..80 + 2 * frame).contains(&x) && (20..80).contains(&y)
        };
        let mut shapes = Shapes::new(size);
        let frames = 9;
        for frame in 0..frames {
            // Every look and kino lose its lower half in the fifth frame.
            let shape: Vec<u8> = (0..w * h)
                .map(|i| u8::from(on(frame, i) && !(frame == 4 && i / w >= 50)) * 255)
                .collect();
            let picture = (0..w * h).flat_map(|i| {
                let dots = 20 * u8::from((i % w / 5 + i / w / 5).is_multiple_of(2));
                match on(frame, i) {
                    true => [20 + dots, 140, 230, 255],
                    false => [200, 90 + dots, 20, 255],
                }
            });
            let pair = shapes.compare(picture.collect());
            let votes = Votes(std::array::from_fn(|_| Some(pack(&shape))));
            shapes.push(pair, shape, votes);
            assert!(shapes.settle(false).is_empty());
        }
        let settled = shapes.settle(true);
        assert_eq!(settled.len(), frames);
        for (frame, settled) in settled.iter().enumerate() {
            let shape = settled.shape.as_ref().expect("a figure");
            let wrong = (0..w * h).filter(|i| (shape[*i] >= 128) != on(frame, *i));
            assert!(wrong.count() < 120, "frame {frame}");
        }
    }

    #[test]
    fn a_part_that_kino_did_not_find_needs_more_votes() {
        let size @ (w, h) = (200, 100);
        let square =
            |x: usize, i: usize| (x..x + 24).contains(&(i % w)) && (40..64).contains(&(i / w));
        // The sure figure, then three wide parts: what they were voted, and whether kino has them.
        let parts = [(0.52, false), (0.58, false), (0.52, true)];
        let on = |i: usize| {
            parts
                .iter()
                .enumerate()
                .find(|(k, _)| square(80 + 40 * k, i))
        };
        let mut shapes = Shapes::new(size);
        shapes.waiting.push_back(Frame {
            votes: Votes::default(),
            shape: (0..w * h)
                .map(|i| u8::from(i % w < 40 || on(i).is_some_and(|(_, part)| part.1)) * 255)
                .collect(),
            colors: Vec::new(),
            back: None,
            ahead: None,
        });
        let votes = |i: usize| on(i).map_or(f32::from(u8::from(i % w < 40)), |(_, part)| part.0);
        let whole = shapes.decide(1, &[(0..w * h).map(|i| byte(votes(i))).collect()]);
        let stays = [92, 132, 172].map(|x| whole[0][52 * w + x] > 0.5);
        assert_eq!(stays, [false, true, true]);
    }
}
