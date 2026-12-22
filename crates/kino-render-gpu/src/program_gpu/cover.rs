//! Covers a letter's ink with a few circles, which is the shape solid letters collide by.
//!
//! The first circles sit in the ink's outermost corners, so a flat foot stays flat; the rest go
//! where they cover the most ink that is still bare and the least emptiness.

use std::hash::{DefaultHasher, Hash, Hasher};

use tiny_skia::{Pixmap, Transform};

use kino_anim::RenderTextUnit;

use crate::raster_cache::draw_text_units;

/// The most circles one letter, word or line has.
pub(super) const MOST_CIRCLES: usize = 24;
/// Pixels the ink box is drawn with here, whatever size the picture is made at, so a preview and a
/// final render pile up the same way.
const MASK_PIXELS: f64 = 3_600.0;
const LONGEST: f64 = 480.0;
/// What a covered empty pixel costs against a covered ink pixel. The next one is tried when too
/// much ink stays bare: a long word needs circles that reach over its gaps.
const CARE: [i32; 4] = [6, 2, 1, 0];
/// In quarters of an ink pixel.
const INK: i32 = 4;

/// Where a letter has ink, on a small grid over its ink box.
#[derive(Hash)]
pub(super) struct Mask {
    size: [usize; 2],
    ink: Vec<bool>,
}

/// One letter as a solid body. Places are shares of its ink box from the middle, lengths are shares
/// of the square root of the box's area.
#[derive(Debug, Clone, Default)]
pub(super) struct Cover {
    /// The middle of its weight.
    pub middle: [f32; 2],
    /// How much of the box is ink, and the mean squared distance of the ink from its middle.
    pub ink: f32,
    pub spread: f32,
    /// x, y, radius.
    pub circles: Vec<[f32; 3]>,
}

impl Mask {
    /// Draws the letter as it is when it is fully shown: how faded or blurred it is now does not
    /// change its shape. `box_` is its ink box in the layer's units: left, top, right, bottom.
    pub(super) fn draw(units: &[RenderTextUnit], box_: [f64; 4]) -> Option<Self> {
        let [x0, y0, x1, y1] = box_;
        let (w, h) = ((x1 - x0).max(0.01), (y1 - y0).max(0.01));
        let scale = (MASK_PIXELS / (w * h)).sqrt().min(LONGEST / w.max(h));
        let side = |v: f64| ((v * scale).round().max(1.0) as u32).min(LONGEST as u32);
        let mut pixels = Pixmap::new(side(w), side(h))?;
        let shown: Vec<_> = units
            .iter()
            .map(|unit| RenderTextUnit {
                opacity: 1.0,
                blur: 0.0,
                clip_polygons: Vec::new(),
                visible: true,
                ..unit.clone()
            })
            .collect();
        let (sx, sy) = (
            f64::from(pixels.width()) / w,
            f64::from(pixels.height()) / h,
        );
        let xf = Transform::from_row(
            sx as f32,
            0.0,
            0.0,
            sy as f32,
            (-x0 * sx) as f32,
            (-y0 * sy) as f32,
        );
        draw_text_units(&mut pixels, &shown, xf, scale as f32);
        let alpha: Vec<u8> = pixels
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[3])
            .collect();
        let solid = alpha.iter().max().copied().unwrap_or(0).div_ceil(2).max(1);
        Some(Self {
            size: [pixels.width() as usize, pixels.height() as usize],
            ink: alpha.into_iter().map(|a| a >= solid).collect(),
        })
    }

    pub(super) fn name(&self) -> u64 {
        let mut hash = DefaultHasher::new();
        self.hash(&mut hash);
        hash.finish()
    }

    fn at(&self, x: i32, y: i32) -> bool {
        let [w, h] = self.size;
        (0..w as i32).contains(&x)
            && (0..h as i32).contains(&y)
            && self.ink[y as usize * w + x as usize]
    }

    /// Every ink pixel with its distance to the nearest edge of the ink.
    fn deep(&self) -> Vec<[f32; 3]> {
        let [w, h] = self.size.map(|v| v as i32);
        let all =
            |from: i32, w: i32, h: i32| (from..h).flat_map(move |y| (from..w).map(move |x| (x, y)));
        let beside = |x: i32, y: i32| {
            self.at(x - 1, y) || self.at(x + 1, y) || self.at(x, y - 1) || self.at(x, y + 1)
        };
        let edge: Vec<_> = all(-1, w + 1, h + 1)
            .filter(|&(x, y)| !self.at(x, y) && beside(x, y))
            .collect();
        all(0, w, h)
            .filter(|&(x, y)| self.at(x, y))
            .map(|(x, y)| {
                let near = edge.iter().map(|(a, b)| (a - x).pow(2) + (b - y).pow(2));
                let near = near.min().unwrap_or(1) as f32;
                [x as f32, y as f32, near.sqrt() - 0.5]
            })
            .collect()
    }

    /// The solid body of this ink.
    pub(super) fn cover(&self) -> Cover {
        let [w, h] = self.size.map(|v| v as f32);
        let deep = self.deep();
        if deep.is_empty() {
            return Cover::default();
        }
        let count = deep.len() as f32;
        let mean = |axis: usize| deep.iter().map(|p| p[axis]).sum::<f32>() / count;
        let (mx, my) = (mean(0), mean(1));
        let far = deep
            .iter()
            .map(|p| (p[0] - mx).powi(2) + (p[1] - my).powi(2));
        let spread = far.sum::<f32>() / count / (w * h);
        let mut circles = Vec::new();
        let mut enough = false;
        for care in CARE {
            let bare;
            (circles, bare) = self.place(&deep, care);
            enough = bare * 8 < deep.len();
            if enough {
                break;
            }
        }
        // A long line needs every circle it can get, so they stand in a row.
        if !enough && w.max(h) > 6.0 * w.min(h) {
            circles = self.row();
        }
        let share = |x: f32, y: f32| [(x + 0.5) / w - 0.5, (y + 0.5) / h - 0.5];
        Cover {
            middle: share(mx, my),
            ink: count / (w * h),
            spread,
            circles: circles
                .into_iter()
                .map(|[x, y, r]| {
                    let [x, y] = share(x, y);
                    [x, y, r / (w * h).sqrt()]
                })
                .collect(),
        }
    }

    /// Circles side by side along the middle, leaving out those with no ink.
    fn row(&self) -> Vec<[f32; 3]> {
        let [w, h] = self.size.map(|v| v as f32);
        let r = w.min(h) * 0.5;
        let step = (w.max(h) - 2.0 * r) / (MOST_CIRCLES - 1) as f32;
        let has_ink = |x: f32, y: f32| {
            let reach = step * 0.5;
            let hit = |i: usize| {
                let (px, py) = ((i % self.size[0]) as f32, (i / self.size[0]) as f32);
                self.ink[i]
                    && if w > h {
                        (px - x).abs() <= reach
                    } else {
                        (py - y).abs() <= reach
                    }
            };
            (0..self.ink.len()).any(hit)
        };
        (0..MOST_CIRCLES)
            .map(|i| r + i as f32 * step - 0.5)
            .map(|at| {
                if w > h {
                    [at, r - 0.5, r]
                } else {
                    [r - 0.5, at, r]
                }
            })
            .filter(|&[x, y, _]| has_ink(x, y))
            .collect()
    }

    /// Circles in pixels, and how many ink pixels stay bare.
    fn place(&self, deep: &[[f32; 3]], care: i32) -> (Vec<[f32; 3]>, usize) {
        let [w, h] = self.size;
        let mut worth: Vec<i32> = self
            .ink
            .iter()
            .map(|ink| if *ink { INK } else { -care })
            .collect();
        // Sums along each row, so a circle is judged by its rows and not by its pixels.
        let mut sums = vec![0_i32; (w + 1) * h];
        let mut out: Vec<[f32; 3]> = Vec::new();
        let rows = |[x, y, r]: [f32; 3]| {
            let top = ((y - r).ceil().max(0.0)) as usize;
            let bottom = ((y + r).floor() as usize).min(h - 1);
            (top..=bottom).map(move |row| {
                let half = (r * r - (row as f32 - y).powi(2)).max(0.0).sqrt();
                let from = (x - half).ceil().max(0.0) as usize;
                let to = ((x + half).floor() as usize + 1).min(w);
                (row, from.min(to), to)
            })
        };
        let mut take = |circle: [f32; 3], worth: &mut Vec<i32>, sums: &mut Vec<i32>| {
            for (row, from, to) in rows(circle) {
                worth[row * w + from..row * w + to].fill(0);
            }
            for row in 0..h {
                for x in 0..w {
                    sums[row * (w + 1) + x + 1] = sums[row * (w + 1) + x] + worth[row * w + x];
                }
            }
            out.push(circle);
        };

        let widest = deep.iter().map(|p| p[2]).fold(0.0, f32::max);
        let mut corners: Vec<[f32; 3]> = Vec::new();
        for step in 0..8 {
            for off in [-0.2_f32, 0.2] {
                let angle = step as f32 * std::f32::consts::FRAC_PI_4 + off;
                let (s, c) = angle.sin_cos();
                let reach = |p: &[f32; 3]| p[0] * c + p[1] * s + p[2];
                let far = deep
                    .iter()
                    .filter(|p| p[2] >= widest * 0.45)
                    .max_by(|a, b| reach(a).total_cmp(&reach(b)));
                let Some(&far) = far else { continue };
                let known = |p: &[f32; 3]| (p[0] - far[0]).hypot(p[1] - far[1]) < far[2] * 0.5;
                if !corners.iter().any(known) {
                    corners.push(far);
                }
            }
        }
        let corner_count = corners.len();
        for corner in corners {
            take(corner, &mut worth, &mut sums);
        }
        let short = w.min(h) as f32;
        for _ in corner_count..MOST_CIRCLES {
            let mut best = (0, [0.0; 3]);
            for &[x, y, r] in deep {
                // Never past the box, which is how far the neighbor search looks.
                let room = (x + 0.5)
                    .min(y + 0.5)
                    .min(w as f32 - x - 0.5)
                    .min(h as f32 - y - 0.5);
                for r in [r, r * 1.2, r * 1.45, short * 0.2, short * 0.35, short * 0.5] {
                    let circle = [x, y, r.min(room).max(0.5)];
                    let gain: i32 = rows(circle)
                        .map(|(row, a, b)| sums[row * (w + 1) + b] - sums[row * (w + 1) + a])
                        .sum();
                    if gain > best.0 {
                        best = (gain, circle);
                    }
                }
            }
            // What is left is not worth a circle.
            if best.0 < (deep.len() / 200) as i32 * INK || best.0 == 0 {
                break;
            }
            take(best.1, &mut worth, &mut sums);
        }
        let bare = worth.iter().filter(|v| **v == INK).count();
        (out, bare)
    }
}

impl Cover {
    /// The numbers dots_passes.wgsl reads of one letter: its weight, then its circles; a radius of
    /// 0 ends them.
    pub(super) fn numbers(&self) -> [[f32; 4]; MOST_CIRCLES + 1] {
        let mut out = [[0.0; 4]; MOST_CIRCLES + 1];
        out[0] = [self.middle[0], self.middle[1], self.ink, self.spread];
        for (slot, [x, y, r]) in out[1..].iter_mut().zip(&self.circles) {
            *slot = [*x, *y, *r, 0.0];
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(size: [usize; 2], ink: impl Fn(f32, f32) -> bool) -> Mask {
        let at = |i: usize| ((i % size[0]) as f32, (i / size[0]) as f32);
        Mask {
            size,
            ink: (0..size[0] * size[1])
                .map(|i| ink(at(i).0, at(i).1))
                .collect(),
        }
    }

    /// How much of the ink the circles cover, and how much emptiness against it.
    fn covered(mask: &Mask, cover: &Cover) -> (f32, f32) {
        let [w, h] = mask.size;
        let (mut on, mut off) = (0, 0);
        for (i, ink) in mask.ink.iter().enumerate() {
            let (x, y) = ((i % w) as f32 + 0.5, (i / w) as f32 + 0.5);
            let inside = cover.circles.iter().any(|c| {
                let (cx, cy) = ((c[0] + 0.5) * w as f32, (c[1] + 0.5) * h as f32);
                (x - cx).hypot(y - cy) <= c[2] * ((w * h) as f32).sqrt()
            });
            on += usize::from(inside && *ink);
            off += usize::from(inside && !*ink);
        }
        let ink = mask.ink.iter().filter(|i| **i).count() as f32;
        (on as f32 / ink, off as f32 / ink)
    }

    #[test]
    fn circles_follow_the_ink_and_stand_on_a_flat_foot() {
        let l = mask([50, 70], |x, y| x < 14.0 || y > 55.0);
        let ring = mask([60, 60], |x, y| {
            (18.0..30.0).contains(&(x - 29.5).hypot(y - 29.5))
        });
        for letter in [&l, &ring] {
            let cover = letter.cover();
            assert!(cover.circles.len() <= MOST_CIRCLES);
            let (ink, empty) = covered(letter, &cover);
            assert!(
                ink > 0.85 && empty < 0.15,
                "{ink} of the ink, {empty} beside"
            );
        }
        // Its weight is down and to the left, and it stands on circles at both ends of its foot.
        let cover = l.cover();
        assert!(cover.middle[0] < -0.05 && cover.middle[1] > 0.05);
        let share = (50.0_f32 * 70.0).sqrt() / 70.0;
        let on_foot = |c: &&[f32; 3]| c[1] + c[2] * share > 0.48;
        let feet: Vec<f32> = cover.circles.iter().filter(on_foot).map(|c| c[0]).collect();
        assert!(feet.iter().any(|x| *x < -0.3) && feet.iter().any(|x| *x > 0.3));
        // A long line is covered too, over the gaps between its letters.
        let line = mask([400, 20], |x, _| x % 9.0 < 5.0);
        let (ink, _) = covered(&line, &line.cover());
        assert!(ink > 0.85, "{ink} of a long line");
    }
}
